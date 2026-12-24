//! Re-encrypt legacy unencrypted backups in place.

use crate::compression;
use crate::error::{Error, Result};
use crate::storage::{CosItem, Storage};
use crate::utils;
use std::path::Path;
use tracing::{error, info, warn};

/// Check all backups under `prefix`. When `apply` is false, only report and modify nothing.
///
/// `work_dir` holds the extracted plaintext, with permissions 0700, and is
/// removed afterwards. Preview mode also downloads archives (including legacy
/// unencrypted archives) into `work_dir` temporarily.
pub async fn reencrypt(
    storage: &dyn Storage,
    prefix: &str,
    password: &str,
    work_dir: &Path,
    apply: bool,
) -> Result<()> {
    cleanup_work_dir(work_dir).await?;
    compression::validate_password(password)?;
    compression::ensure_7z_installed().await?;
    let items = storage.list(prefix).await?;

    let mut backups = Vec::new();
    for item in &items {
        if !item.key.ends_with(".7z") {
            continue;
        }
        let name = item.key.rsplit('/').next().unwrap_or(&item.key);
        if utils::parse_backup_name(name).is_some() {
            backups.push(item);
        } else {
            warn!("Skipping .7z with a non-backup name: {}", item.key);
        }
    }

    let (mut plaintext, mut failed) = (0, 0);
    for item in backups {
        let mut builder = tokio::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(work_dir).await?;

        let result = process(storage, item, password, work_dir, apply).await;
        if let Err(e) = cleanup_work_dir(work_dir).await {
            if let Err(process_error) = &result {
                error!("Failed to process {}: {}", item.key, process_error);
            }
            return Err(e);
        }

        match result {
            Ok(true) => plaintext += 1,
            Ok(false) => {}
            Err(e) => {
                error!("Failed to process {}: {}", item.key, e);
                failed += 1;
            }
        }
    }

    cleanup_work_dir(work_dir).await?;

    let verb = if apply {
        "Re-encrypted"
    } else {
        "Plaintext found (not modified)"
    };
    info!("{}: {}, failed: {}", verb, plaintext, failed);
    if failed > 0 {
        return Err(Error::CommandExecution(format!(
            "{failed} backup(s) failed"
        )));
    }
    Ok(())
}

async fn cleanup_work_dir(path: &Path) -> Result<()> {
    match tokio::fs::remove_dir_all(path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            error!(
                "Failed to clean temporary directory {}: {}",
                path.display(),
                e
            );
            Err(e.into())
        }
    }
}

/// Returns true when the backup was plaintext.
async fn process(
    storage: &dyn Storage,
    item: &CosItem,
    password: &str,
    work_dir: &Path,
    apply: bool,
) -> Result<bool> {
    if item.size == 0 {
        warn!("Skipping empty backup: {}", item.key);
        return Ok(false);
    }
    let (parent, name) = item.key.rsplit_once('/').unwrap_or(("", &item.key));
    let original = work_dir.join(name);
    storage.download(&item.key, &original).await?;
    if tokio::fs::metadata(&original).await?.len() != item.size {
        return Err(Error::Storage(
            "Downloaded file size does not match".to_string(),
        ));
    }

    if !compression::is_plaintext(&original, password).await? {
        return Ok(false);
    }
    warn!("Not encrypted: {}", item.key);
    if !apply {
        return Ok(true);
    }

    let extracted = compression::extract_single(&original, password, &work_dir.join("x")).await?;
    let encrypted = compression::compress_and_encrypt(&extracted, password).await?;
    // Restore the original file name so upload overwrites the same object
    let out_dir = work_dir.join("out");
    tokio::fs::create_dir(&out_dir).await?;
    let replacement = out_dir.join(name);
    tokio::fs::rename(&encrypted, &replacement).await?;
    storage.upload(&replacement, parent).await?;
    info!("Replaced: {}", item.key);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::local_storage::LocalStorage;

    fn make_plaintext_archive(
        dir: &Path,
        archive_name: &str,
        file_name: &str,
        data: &str,
    ) -> std::path::PathBuf {
        let sql = dir.join(file_name);
        std::fs::write(&sql, data).unwrap();
        let archive = dir.join(archive_name);
        let status = std::process::Command::new("7z")
            .arg("a")
            .arg(&archive)
            .arg(&sql)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::remove_file(&sql).unwrap();
        archive
    }

    #[tokio::test]
    async fn test_reencrypt_plaintext_backup() {
        let dir = tempfile::tempdir().unwrap();
        compression::ensure_7z_installed().await.unwrap();
        // Create a plaintext archive produced by an old version
        let archive =
            make_plaintext_archive(dir.path(), "app_20200101_000000.7z", "a.sql", "SECRET");
        let storage = LocalStorage::new(dir.path().to_str().unwrap())
            .await
            .unwrap();
        let work = dir.path().join(".work");

        // Preview does not modify files
        let before = std::fs::read(&archive).unwrap();
        reencrypt(&storage, "*.7z", "pw", &work, false)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&archive).unwrap(), before);

        reencrypt(&storage, "*.7z", "pw", &work, true)
            .await
            .unwrap();

        assert!(!compression::is_plaintext(&archive, "pw").await.unwrap());
        let out = compression::extract_single(&archive, "pw", &work)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"SECRET");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&out).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[tokio::test]
    async fn test_reencrypt_skips_non_backup_7z() {
        let dir = tempfile::tempdir().unwrap();
        compression::ensure_7z_installed().await.unwrap();
        let archive = make_plaintext_archive(dir.path(), "manual.7z", "data.txt", "other");
        let before = std::fs::read(&archive).unwrap();
        let storage = LocalStorage::new(dir.path().to_str().unwrap())
            .await
            .unwrap();
        let work = dir.path().join(".work");

        reencrypt(&storage, "*.7z", "pw", &work, true)
            .await
            .unwrap();

        assert_eq!(std::fs::read(&archive).unwrap(), before);
        assert!(compression::is_plaintext(&archive, "pw").await.unwrap());
    }

    #[tokio::test]
    async fn test_reencrypt_skips_empty_backup() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("app_20200101_000000.7z");
        std::fs::write(&empty, []).unwrap();
        let storage = LocalStorage::new(dir.path().to_str().unwrap())
            .await
            .unwrap();
        let work = dir.path().join(".work");

        reencrypt(&storage, "*.7z", "pw", &work, true)
            .await
            .unwrap();

        assert_eq!(std::fs::metadata(&empty).unwrap().len(), 0);
    }

    #[tokio::test]
    async fn test_reencrypt_cleans_stale_work_dir_without_backups() {
        let dir = tempfile::tempdir().unwrap();
        let storage = LocalStorage::new(dir.path().to_str().unwrap())
            .await
            .unwrap();
        let work = dir.path().join(".work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("secret.sql"), "SECRET").unwrap();

        reencrypt(&storage, "*.7z", "pw", &work, false)
            .await
            .unwrap();

        assert!(!work.exists());
    }

    #[tokio::test]
    async fn test_reencrypt_rejects_invalid_password() {
        let dir = tempfile::tempdir().unwrap();
        let storage = LocalStorage::new(dir.path().to_str().unwrap())
            .await
            .unwrap();
        let work = dir.path().join(".work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("secret.sql"), "SECRET").unwrap();

        let result = reencrypt(&storage, "*.7z", "", &work, true).await;

        assert!(matches!(result, Err(Error::InvalidConfig(_))));
        assert!(!work.exists());
    }
}
