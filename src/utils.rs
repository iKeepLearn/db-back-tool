use crate::error::{Error, Result};
use crate::storage::{CosItem, Storage};
use chrono::{DateTime, NaiveDateTime, Utc};
use glob::glob;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tabled::Table;
use tracing::{error, info, warn};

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

pub fn is_yesterday_before(date: DateTime<Utc>) -> bool {
    let today = Utc::now().date_naive();
    let yesterday = today.pred_opt();
    match yesterday {
        Some(yest) => date.date_naive() < yest,
        None => false,
    }
}

/// 串行上传全部备份。单个失败不中断其余文件，但最后必须返回错误，
/// 让 cron 和 webhook 知道备份没有全部上云。
pub async fn upload_all_backups(
    backup_dir: &Path,
    storage: Arc<dyn Storage>,
    cos_path: &str,
) -> Result<()> {
    let mut failed = Vec::new();
    // 串行：同一时间只有一个备份文件在内存里
    for file in local_backups(backup_dir)? {
        if let Err(e) = storage.upload(&file, cos_path).await {
            error!("上传失败 {}: {}", file.display(), e);
            failed.push(format!("{} ({})", file.display(), e));
        }
    }

    if failed.is_empty() {
        Ok(())
    } else {
        Err(Error::Storage(format!("上传失败: {}", failed.join(", "))))
    }
}

fn local_backups(backup_dir: &Path) -> Result<Vec<PathBuf>> {
    let pattern = backup_dir.join("*.7z").to_string_lossy().to_string();
    let files = glob(&pattern).map_err(|e| Error::PathResolution(e.to_string()))?;
    // 目录读取出错要报出来，不能当作“没有文件”
    files
        .map(|f| f.map_err(|e| Error::PathResolution(e.to_string())))
        .collect()
}

/// 每个数据库至少保留最近这么多份备份，不管有多旧。
pub const KEEP_LATEST: usize = 3;

/// 解析 `{数据库名}_{YYYYmmdd}_{HHMMSS}.7z`。不符合格式的返回 None。
fn parse_backup_name(name: &str) -> Option<(&str, DateTime<Utc>)> {
    let stem = name.strip_suffix(".7z")?;
    // 数据库名本身可能带下划线，所以从右边切
    let mut parts = stem.rsplitn(3, '_');
    let (time, date, db) = (parts.next()?, parts.next()?, parts.next()?);
    let taken_at = NaiveDateTime::parse_from_str(&format!("{date}{time}"), "%Y%m%d%H%M%S").ok()?;
    Some((db, taken_at.and_utc()))
}

/// 从文件名列表里挑出可以删除的过期备份。
///
/// - 只处理本工具命名格式的文件，其他文件永远不删
/// - 时间取自文件名，重复上传不会让旧备份“变新”
/// - 按数据库分组，各自保留最近 `KEEP_LATEST` 份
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
        backups.sort_by(|a, b| b.cmp(a)); // 新的在前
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

/// 清理本地过期备份，但只删远端已确认存在（同名且大小一致）的文件。
pub async fn cleanup_old_backups(backup_dir: &Path, remote: &[CosItem]) -> Result<()> {
    let files = local_backups(backup_dir)?;
    let names: Vec<&str> = files
        .iter()
        .filter_map(|p| p.file_name()?.to_str())
        .collect();

    for name in expired_backups(names) {
        let path = backup_dir.join(name);
        let size = tokio::fs::metadata(&path).await?.len();
        let uploaded = remote
            .iter()
            .any(|item| item.key.rsplit('/').next() == Some(name) && item.size == size);

        if !uploaded {
            warn!("远端没有确认到该备份，本地保留: {}", path.display());
            continue;
        }
        tokio::fs::remove_file(&path).await?;
        info!("Removed old backup: {}", path.display());
    }
    Ok(())
}

pub fn list_table(files: Vec<CosItem>) -> Result<()> {
    let table = Table::new(&files).to_string();
    println!("=== COS 文件列表 ===");
    println!("{}", table);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::fs::File;
    use tempfile::tempdir;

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
            // 另一个库很久没备份成功了，仅有的一份不能删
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
        // 过期的是第 1、2 份；远端只有第 1 份是完整的，第 2 份大小不对
        let item = |name: &str, size| CosItem {
            key: format!("db/{name}"),
            last_modified: Utc::now(),
            size,
        };
        let remote = [item(&names[0], 4), item(&names[1], 1)];

        cleanup_old_backups(dir.path(), &remote).await.unwrap();

        assert!(!dir.path().join(&names[0]).exists());
        for name in &names[1..] {
            assert!(dir.path().join(name).exists(), "{name} 不应被删");
        }
    }

    /// 上传总是失败的存储。
    struct FailingStorage;

    #[async_trait::async_trait]
    impl Storage for FailingStorage {
        async fn upload(&self, _: &Path, _: &str) -> Result<()> {
            Err(Error::Storage("boom".to_string()))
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
}
