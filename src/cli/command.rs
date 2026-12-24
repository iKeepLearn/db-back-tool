use crate::config::{AllConfig, AppConfig};
use crate::crypt::aes::{
    EncryptedPackage, decrypt_data, encrypt_data, generate_key_from_password, generate_salt,
};
use crate::database::Database;
use crate::error::{Error, Result};
use crate::notify::webhook::WebHookNotify;
use crate::storage::Storage;
use crate::{compression, utils};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{error, info};

pub async fn backup_database(
    db: &dyn Database,
    database_name: &str,
    back_dir: &Path,
    password: &str,
    notify: Option<WebHookNotify>,
) -> Result<()> {
    // 0. 检查并按需自动安装 7z (p7zip-full)
    compression::ensure_7z_installed().await?;

    // 1. 备份数据库
    let backup_file = db.backup(database_name, back_dir).await?;
    info!("Database backup created: {:?}", backup_file);

    // 2. 压缩并加密
    let compressed = compression::compress_and_encrypt(&backup_file, password).await;

    // 3. 无论压缩成败都删除明文 SQL
    if let Err(e) = tokio::fs::remove_file(&backup_file).await {
        error!("Failed to remove temporary SQL file: {}", e);
    }
    info!("Backup compressed: {:?}", compressed?);

    if let Some(notify) = notify {
        notify
            .send_or_log(format!("数据库 {} 备份成功", database_name))
            .await;
    }

    info!(
        "Backup completed successfully for database: {}",
        database_name
    );
    Ok(())
}

pub async fn upload_to_cos(
    file: Option<String>,
    all: bool,
    config: &AppConfig,
    storage: Arc<dyn Storage>,
    notify: Option<WebHookNotify>,
) -> Result<()> {
    if let Some(file_path) = file {
        // 上传单个文件
        let path = PathBuf::from(&file_path);
        if !path.exists() {
            return Err(Error::FileNotFound(path));
        }
        storage
            .upload(&path, &config.cos_path)
            .await
            .map_err(|e| Error::StorageUpload {
                path,
                message: e.to_string(),
            })?;
        if let Some(notify) = notify {
            notify.send_or_log(format!("{} 上传成功", file_path)).await;
        }
        info!("File uploaded successfully: {}", file_path);
    } else if all {
        // 上传所有备份文件
        utils::upload_all_backups(&config.get_backup_dir(), storage, &config.cos_path).await?;
        if let Some(notify) = notify {
            notify.send_or_log("所有备份文件上传成功").await;
        }
        info!("All backups uploaded successfully");
    } else {
        return Err(Error::CommandExecution(
            "Please specify either --file or --all flag".to_string(),
        ));
    }

    Ok(())
}

/// `delete` 命令。
///
/// `local_dir` 是上传前的本地备份目录；provider 为 local 时传 None，
/// 因为那时 storage 本身就是备份目录。
pub async fn delete_from_cos(
    key: Option<String>,
    all: bool,
    storage: &dyn Storage,
    prefix: &str,
    local_dir: Option<&Path>,
) -> Result<()> {
    if let Some(key_str) = key {
        // 只删指定的这一个，不做任何其他清理
        storage
            .delete(&key_str)
            .await
            .map_err(|e| Error::StorageDelete {
                key: key_str.clone(),
                message: e.to_string(),
            })?;
        info!("File deleted successfully: {}", key_str);
    } else if all {
        // 先列远端：列表失败时本地和远端都不删
        let files = storage
            .list(prefix)
            .await
            .map_err(|e| Error::StorageList(e.to_string()))?;

        if let Some(dir) = local_dir {
            utils::cleanup_old_backups(dir, &files).await?;
        }

        // 空文件是坏备份，不计入保留份数
        let names = files.iter().filter(|f| f.size > 0).map(|f| f.key.as_str());
        for key in utils::expired_backups(names) {
            storage
                .delete(key)
                .await
                .map_err(|e| Error::StorageDelete {
                    key: key.to_string(),
                    message: e.to_string(),
                })?;
        }

        info!("Expired backups deleted successfully");
    } else {
        return Err(Error::CommandExecution(
            "Please specify either --key or --all flag".to_string(),
        ));
    }

    Ok(())
}

pub fn encrypt_yaml_file(source: &PathBuf, destination: &PathBuf, password: &str) -> Result<()> {
    // Read the source yaml file
    let toml_content = fs::read_to_string(source).map_err(Error::Io)?;

    // Parse yaml to validate it's valid
    let _config: AllConfig = serde_norway::from_str(&toml_content).map_err(Error::Yaml)?;

    // Generate a salt and derive a key from the password
    let salt = generate_salt();
    let key = generate_key_from_password(password.as_bytes(), &salt)?;

    // Encrypt the data
    let encrypted_data = encrypt_data(toml_content.as_bytes(), &key)?;

    // Prepare the encrypted package with salt
    let encrypted_package = EncryptedPackage {
        salt: salt.to_vec(),
        ciphertext: encrypted_data,
    };

    // Serialize and save
    let serialized = serde_json::to_string(&encrypted_package).map_err(Error::Json)?;

    fs::write(destination, serialized).map_err(Error::Io)?;

    info!(
        "File encrypted successfully: {} -> {}",
        source.display(),
        destination.display()
    );

    Ok(())
}

pub fn decrypt_yaml_file(encrypted_file: &PathBuf, password: &str) -> Result<AllConfig> {
    // Read the encrypted file
    let encrypted_content = fs::read_to_string(encrypted_file).map_err(Error::Io)?;

    // Parse the encrypted package
    let encrypted_package: EncryptedPackage =
        serde_json::from_str(&encrypted_content).map_err(Error::Json)?;

    // Derive the key from the password and salt
    let key = generate_key_from_password(password.as_bytes(), &encrypted_package.salt)?;

    // Decrypt the data
    let decrypted_data = decrypt_data(&encrypted_package.ciphertext, &key)?;

    // Parse the decrypted yaml to validate it's valid
    let decrypted_str = String::from_utf8(decrypted_data)
        .map_err(|_| Error::Decryption("Decrypted data is not valid UTF-8".to_string()))?;

    let config: AllConfig = serde_norway::from_str(&decrypted_str).map_err(Error::Yaml)?;

    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::local_storage::LocalStorage;

    /// 回归测试：`delete --key` 曾经会顺带删光本地所有 *.7z。
    #[tokio::test]
    async fn test_delete_key_removes_only_that_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("app_20200101_000000.7z");
        let other = dir.path().join("app_20200102_000000.7z");
        fs::write(&target, "a").unwrap();
        fs::write(&other, "b").unwrap();
        let storage = LocalStorage::new(dir.path().to_str().unwrap()).await;

        let key = Some("app_20200101_000000.7z".to_string());
        delete_from_cos(key, false, &storage, "db/", None)
            .await
            .unwrap();

        assert!(!target.exists());
        assert!(other.exists());
    }
}
