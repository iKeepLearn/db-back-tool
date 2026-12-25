use crate::error::{Error, Result};
use crate::storage::{CosItem, Storage};
use chrono::{DateTime, NaiveDateTime, Utc};
use glob::glob;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use tabled::Table;
use tracing::{error, info, warn};

/// How often a pending child process is checked again.
const CHILD_RECHECK: std::time::Duration = std::time::Duration::from_millis(500);

/// Await a future that waits for a child process, polling it again periodically.
///
/// Outside Linux, tokio learns that a child exited from SIGCHLD. A lost
/// notification leaves the child a zombie and the wait pending forever (seen on
/// FreeBSD). Every poll also checks the child directly, so polling again
/// recovers. This is not a timeout: long-running dumps are never interrupted.
pub async fn await_child<F: std::future::Future>(future: F) -> F::Output {
    tokio::pin!(future);
    loop {
        if let Ok(output) = tokio::time::timeout(CHILD_RECHECK, &mut future).await {
            return output;
        }
    }
}

pub fn resolve_path(path_str: &str) -> Result<PathBuf> {
    let resolved_path = if path_str.starts_with("~") {
        let expanded_str = shellexpand::tilde(path_str);
        PathBuf::from(expanded_str.to_string())
    } else {
        PathBuf::from(path_str)
    };

    if resolved_path.exists() {
        std::fs::canonicalize(&resolved_path)
            .map_err(|e| Error::PathResolution(format!("Could not canonicalize path: {}", e)))
    } else {
        Ok(resolved_path)
    }
}

/// Create the backup directory. On Unix new directories use 0700, and existing
/// directories are also tightened to 0700.
pub async fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path).await?;

    let metadata = tokio::fs::metadata(path).await?;
    if !metadata.is_dir() {
        return Err(std::io::Error::other(format!(
            "Backup path is not a directory: {}",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode() & 0o777;
        if mode != 0o700 {
            let mut permissions = metadata.permissions();
            permissions.set_mode(0o700);
            tokio::fs::set_permissions(path, permissions).await?;
        }
    }
    Ok(())
}

pub fn is_yesterday_before(date: DateTime<Utc>) -> bool {
    let today = Utc::now().date_naive();
    let yesterday = today.pred_opt();
    match yesterday {
        Some(yest) => date.date_naive() < yest,
        None => false,
    }
}

/// Upload all backups sequentially. A single failure does not stop the
/// remaining files, but an error is returned at the end so cron and webhook
/// know that not all backups were uploaded.
pub async fn upload_all_backups(
    backup_dir: &Path,
    storage: Arc<dyn Storage>,
    cos_path: &str,
) -> Result<()> {
    let files = local_backups(backup_dir)?;
    let total = files.len();
    let mut total_bytes = 0u64;
    let mut entries = Vec::with_capacity(total);
    for file in files {
        let size = tokio::fs::metadata(&file).await?.len();
        total_bytes += size;
        entries.push((file, size));
    }
    info!(
        "Found {} backup file(s), {} bytes total, in {}",
        total,
        total_bytes,
        backup_dir.display()
    );
    if entries.is_empty() {
        return Ok(());
    }

    let started = Instant::now();
    let mut uploaded = 0usize;
    let mut failed = Vec::new();
    // Sequential: only one backup file is in memory at a time
    for (index, (file, size)) in entries.into_iter().enumerate() {
        info!(
            "Uploading {}/{}: {} ({} bytes)",
            index + 1,
            total,
            file.display(),
            size
        );
        match storage.upload(&file, cos_path).await {
            Ok(()) => {
                uploaded += 1;
                info!("Uploaded {}/{}: {}", index + 1, total, file.display());
            }
            Err(e) => {
                error!(
                    "Upload failed {}/{} {}: {}",
                    index + 1,
                    total,
                    file.display(),
                    e
                );
                failed.push(format!("{} ({})", file.display(), e));
            }
        }
    }

    info!(
        "Upload finished: {} uploaded, {} failed, {:.2}s elapsed",
        uploaded,
        failed.len(),
        started.elapsed().as_secs_f64()
    );

    if failed.is_empty() {
        Ok(())
    } else {
        Err(Error::Storage(format!(
            "Upload failed: {}",
            failed.join(", ")
        )))
    }
}

fn local_backups(backup_dir: &Path) -> Result<Vec<PathBuf>> {
    if !std::fs::metadata(backup_dir)?.is_dir() {
        return Err(Error::InvalidConfig(format!(
            "Backup directory does not exist or is not a directory: {}",
            backup_dir.display()
        )));
    }
    let pattern = backup_dir.join("*.7z").to_string_lossy().to_string();
    let files = glob(&pattern).map_err(|e| Error::PathResolution(e.to_string()))?;
    // Report directory read errors instead of treating them as "no files"
    files
        .map(|f| f.map_err(|e| Error::PathResolution(e.to_string())))
        .collect()
}

/// Minimum number of recent backups to keep per database, regardless of age.
pub const KEEP_LATEST: usize = 3;

/// Parse `{database}_{YYYYmmdd}_{HHMMSS}.7z`. Returns None if the name does not match.
pub fn parse_backup_name(name: &str) -> Option<(&str, DateTime<Utc>)> {
    let stem = name.strip_suffix(".7z")?;
    // The database name itself may contain underscores, so split from the right
    let mut parts = stem.rsplitn(3, '_');
    let (time, date, db) = (parts.next()?, parts.next()?, parts.next()?);
    let taken_at = NaiveDateTime::parse_from_str(&format!("{date}{time}"), "%Y%m%d%H%M%S").ok()?;
    Some((db, taken_at.and_utc()))
}

/// Whether this is a backup named by this tool and its timestamp is before yesterday.
pub fn is_expired_backup(name: &str) -> bool {
    parse_backup_name(name).is_some_and(|(_, taken_at)| is_yesterday_before(taken_at))
}

/// Choose expired backups from a list of file names.
///
/// - Only files matching this tool's naming format are considered; other files are never deleted
/// - Timestamps come from the file name, so re-uploading does not make an old backup look new
/// - Group by database and keep the latest `KEEP_LATEST` backups for each
pub fn expired_backups<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut by_db: HashMap<&str, Vec<(DateTime<Utc>, &str)>> = HashMap::new();
    for name in names {
        let file_name = name.rsplit('/').next().unwrap_or(name);
        if let Some((db, taken_at)) = parse_backup_name(file_name) {
            by_db.entry(db).or_default().push((taken_at, name));
        }
    }

    let mut expired = Vec::new();
    for mut backups in by_db.into_values() {
        backups.sort_by(|a, b| b.cmp(a)); // Newest first
        expired.extend(
            backups
                .into_iter()
                .skip(KEEP_LATEST)
                .filter(|(taken_at, _)| is_yesterday_before(*taken_at))
                .map(|(_, name)| name),
        );
    }
    expired
}

/// Remove expired local backups, but only when the remote copy is confirmed to
/// exist (same name and size).
pub async fn cleanup_old_backups(backup_dir: &Path, remote: &[CosItem]) -> Result<()> {
    let files = local_backups(backup_dir)?;
    let mut entries = Vec::new();
    for path in files {
        let size = tokio::fs::metadata(&path).await?.len();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        entries.push((path, name, size));
    }

    // Empty files are broken backups and do not count toward "keep the latest N";
    // they are still cleaned up after they expire.
    let non_empty: Vec<&str> = entries
        .iter()
        .filter(|(_, _, size)| *size > 0)
        .map(|(_, name, _)| name.as_str())
        .collect();
    let expired = expired_backups(non_empty);

    for (path, name, size) in &entries {
        let should_delete = if *size > 0 {
            expired.contains(&name.as_str())
        } else {
            is_expired_backup(name)
        };
        if !should_delete {
            continue;
        }
        let uploaded = remote
            .iter()
            .any(|item| item.key.rsplit('/').next() == Some(name.as_str()) && item.size == *size);

        if !uploaded {
            warn!(
                "Remote copy not confirmed, keeping local file: {}",
                path.display()
            );
            continue;
        }
        tokio::fs::remove_file(path).await?;
        info!("Removed old backup: {}", path.display());
    }
    Ok(())
}

pub fn list_table(files: Vec<CosItem>) -> Result<()> {
    let table = Table::new(&files).to_string();
    println!("=== Object file list ===");
    println!("{}", table);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::fs::File;
    use tempfile::tempdir;

    /// A wake-up that never arrives must not leave the wait pending forever.
    #[tokio::test]
    async fn test_await_child_recovers_from_lost_wakeup() {
        let mut polls = 0;
        // Ready on the second poll, but never wakes the task itself
        let lost = std::future::poll_fn(|_| {
            polls += 1;
            if polls < 2 {
                std::task::Poll::Pending
            } else {
                std::task::Poll::Ready(())
            }
        });

        tokio::time::timeout(std::time::Duration::from_secs(5), await_child(lost))
            .await
            .expect("await_child did not poll again");
    }

    #[test]
    fn test_resolve_path_existing() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("testfile.txt");
        File::create(&file_path).unwrap();

        let resolved = resolve_path(file_path.to_str().unwrap()).unwrap();
        assert!(resolved.is_absolute());
        assert!(resolved.ends_with("testfile.txt"));
    }

    #[test]
    fn test_resolve_path_non_existing() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("not_exist.txt");

        let resolved = resolve_path(file_path.to_str().unwrap()).unwrap();
        assert_eq!(resolved, file_path);
    }

    #[test]
    fn test_resolve_path_with_tilde() {
        let home = env::var("HOME").unwrap();
        let test_path = "~/testfile";
        let resolved = resolve_path(test_path).unwrap();
        assert!(resolved.starts_with(&home));
        assert!(resolved.ends_with("testfile"));
    }

    #[test]
    fn test_expired_keeps_latest_per_database() {
        let names = [
            "db/app_20200101_000000.7z",
            "db/app_20200102_000000.7z",
            "db/app_20200103_000000.7z",
            "db/app_20200104_000000.7z",
            // Another database has not had a successful backup for a long time;
            // keep its only copy
            "db/my_shop_20190101_000000.7z",
            "db/config.yaml",
            "db/manual.7z",
        ];
        assert_eq!(expired_backups(names), vec!["db/app_20200101_000000.7z"]);
    }

    #[tokio::test]
    async fn test_cleanup_only_removes_uploaded_files() {
        let dir = tempdir().unwrap();
        let names: Vec<String> = (1..=5)
            .map(|d| format!("app_2020010{d}_000000.7z"))
            .collect();
        for name in &names {
            std::fs::write(dir.path().join(name), "data").unwrap();
        }
        // The first two backups are expired; only the first is complete remotely,
        // and the second has a different size
        let item = |name: &str, size| CosItem {
            key: format!("db/{name}"),
            last_modified: Utc::now(),
            size,
        };
        let remote = [item(&names[0], 4), item(&names[1], 1)];

        cleanup_old_backups(dir.path(), &remote).await.unwrap();

        assert!(!dir.path().join(&names[0]).exists());
        for name in &names[1..] {
            assert!(
                dir.path().join(name).exists(),
                "{name} should not be deleted"
            );
        }
    }

    /// Storage whose upload always fails.
    struct FailingStorage;

    #[async_trait::async_trait]
    impl Storage for FailingStorage {
        async fn upload(&self, _: &Path, _: &str) -> Result<()> {
            Err(Error::Storage("boom".to_string()))
        }
        async fn download(&self, _: &str, _: &Path) -> Result<()> {
            Ok(())
        }
        async fn list(&self, _: &str) -> Result<Vec<CosItem>> {
            Ok(vec![])
        }
        async fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_upload_all_reports_failure() {
        let dir = tempdir().unwrap();
        File::create(dir.path().join("app_20200101_000000.7z")).unwrap();

        let result = upload_all_backups(dir.path(), Arc::new(FailingStorage), "db/").await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_upload_all_missing_dir_is_error() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("missing");

        let result = upload_all_backups(&missing, Arc::new(FailingStorage), "db/").await;

        assert!(result.is_err());
    }
}
