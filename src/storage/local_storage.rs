use super::CosItem;
use crate::error::{Error, Result};
use crate::storage::Storage;
use crate::utils::{create_private_dir, resolve_path};
use chrono::{DateTime, Utc};
use glob::glob;
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tracing::{error, info};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct LocalStorageItem {
    pub key: String,
    pub last_modified: DateTime<Utc>,
    pub size: u64,
}

impl From<LocalStorageItem> for CosItem {
    fn from(item: LocalStorageItem) -> Self {
        CosItem {
            key: item.key,
            last_modified: item.last_modified,
            size: item.size,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LocalStorage {
    pub base_path: PathBuf,
}

fn safe_join(base: &Path, key: &str) -> Result<PathBuf> {
    let key_path = Path::new(key);
    if key.is_empty()
        || key_path.is_absolute()
        || key_path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(Error::InvalidConfig(format!(
            "Invalid local storage key: {key}"
        )));
    }
    Ok(base.join(key_path))
}

#[async_trait::async_trait]
impl Storage for LocalStorage {
    /// Do nothing when the backup is already in the directory; atomically
    /// replace the same file when uploading from somewhere else.
    async fn upload(&self, file_path: &Path, _cos_path: &str) -> Result<()> {
        let name = file_path
            .file_name()
            .ok_or_else(|| Error::FileNotFound(file_path.to_path_buf()))?;
        let target = self.base_path.join(name);
        let size = fs::metadata(file_path).await?.len();
        let started = Instant::now();
        info!(
            "Local storage upload started: source={}, target={}, size={} bytes",
            file_path.display(),
            target.display(),
            size
        );
        if fs::canonicalize(file_path).await? == fs::canonicalize(&target).await.unwrap_or_default()
        {
            info!(
                "Local storage already contains target: {}",
                target.display()
            );
            return Ok(());
        }
        let partial = target.with_extension("7z.partial");
        let result: Result<()> = async {
            fs::copy(file_path, &partial).await?;
            fs::rename(&partial, &target).await?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => {
                info!(
                    "Local storage upload completed: target={}, size={} bytes, {:.2}s",
                    target.display(),
                    size,
                    started.elapsed().as_secs_f64()
                );
                Ok(())
            }
            Err(e) => {
                error!(
                    "Local storage upload failed: target={}, error={}",
                    target.display(),
                    e
                );
                let _ = fs::remove_file(&partial).await;
                Err(e)
            }
        }
    }

    async fn download(&self, key: &str, dest: &Path) -> Result<()> {
        let source = safe_join(&self.base_path, key)?;
        let mut source = fs::File::open(&source).await?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut destination = options.open(dest).await?;

        let result: Result<()> = async {
            tokio::io::copy(&mut source, &mut destination).await?;
            destination.flush().await?;
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_file(dest).await;
        }
        result
    }

    async fn list(&self, key: &str) -> Result<Vec<CosItem>> {
        let pattern = safe_join(&self.base_path, key)?
            .to_string_lossy()
            .to_string();
        let mut items = Vec::new();

        let files = glob(&pattern).map_err(|e| Error::StorageList(e.to_string()))?;

        for path in files.flatten() {
            let metadata = fs::metadata(&path)
                .await
                .map_err(|e| Error::StorageList(e.to_string()))?;
            if metadata.is_file() {
                let last_modified: DateTime<Utc> = metadata
                    .modified()
                    .map_err(|e| {
                        Error::StorageList(format!("Failed to get modification time: {}", e))
                    })?
                    .into();

                let file_name = path
                    .file_name()
                    .ok_or_else(|| {
                        Error::StorageList(format!("Invalid file path: {}", path.display()))
                    })?
                    .to_string_lossy();

                items.push(LocalStorageItem {
                    key: file_name.to_string(),
                    last_modified,
                    size: metadata.len(),
                });
            }
        }

        items.sort_by_key(|a| std::cmp::Reverse(a.last_modified));
        Ok(items.into_iter().map(CosItem::from).collect())
    }

    async fn delete(&self, key: &str) -> Result<()> {
        let target_path = safe_join(&self.base_path, key)?;

        if !target_path.exists() {
            return Err(Error::FileNotFound(target_path));
        }

        fs::remove_file(&target_path)
            .await
            .map_err(|e| Error::StorageDelete {
                key: key.to_string(),
                message: e.to_string(),
            })?;

        info!("Successfully deleted: {}", target_path.display());
        Ok(())
    }
}

impl LocalStorage {
    pub async fn new(base_path: &str) -> Result<Self> {
        let backup_path = resolve_path(base_path)?;
        create_private_dir(&backup_path).await?;
        Ok(LocalStorage {
            base_path: backup_path,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tokio::fs::File;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn test_local_storage_upload() {
        let temp_dir = tempdir().unwrap();
        let storage = LocalStorage::new(temp_dir.path().to_str().unwrap())
            .await
            .unwrap();

        let test_file = temp_dir.path().join("test.txt");
        let mut file = File::create(&test_file).await.unwrap();
        file.write_all(b"test content").await.unwrap();

        let result = storage.upload(&test_file, "uploads/").await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_local_storage_list() {
        let temp_dir = tempdir().unwrap();
        let storage = LocalStorage::new(temp_dir.path().to_str().unwrap())
            .await
            .unwrap();

        let test_file = temp_dir.path().join("test.txt");
        let mut file = File::create(&test_file).await.unwrap();
        file.write_all(b"test content").await.unwrap();

        let items = storage.list("*.txt").await.unwrap();
        assert!(!items.is_empty());
        assert_eq!(items[0].key, "test.txt");
    }

    #[tokio::test]
    async fn test_local_storage_delete() {
        let temp_dir = tempdir().unwrap();
        let storage = LocalStorage::new(temp_dir.path().to_str().unwrap())
            .await
            .unwrap();

        let test_file = temp_dir.path().join("test.txt");
        let mut file = File::create(&test_file).await.unwrap();
        file.write_all(b"test content").await.unwrap();

        let result = storage.delete("test.txt").await;
        assert!(result.is_ok());
        assert!(!test_file.exists());
    }

    #[tokio::test]
    async fn test_local_storage_rejects_parent_keys() {
        let temp_dir = tempdir().unwrap();
        let base = temp_dir.path().join("base");
        let storage = LocalStorage::new(base.to_str().unwrap()).await.unwrap();
        let victim = temp_dir.path().join("victim");
        std::fs::write(&victim, "x").unwrap();

        assert!(storage.delete("../victim").await.is_err());
        assert!(
            storage
                .download("../victim", &temp_dir.path().join("copy"))
                .await
                .is_err()
        );
        assert!(storage.list("../*").await.is_err());
        assert!(victim.exists());
    }
}
