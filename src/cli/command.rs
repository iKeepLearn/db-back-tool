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
    // 0. Ensure 7z (p7zip-full) is installed
    compression::ensure_7z_installed().await?;

    // 1. Back up the database
    let backup_file = db.backup(database_name, back_dir).await?;
    info!("Database backup created: {:?}", backup_file);

    // 2. Compress and encrypt
    let compressed = compression::compress_and_encrypt(&backup_file, password).await;

    // 3. Remove the plaintext SQL file even if compression fails
    if let Err(e) = tokio::fs::remove_file(&backup_file).await {
        error!("Failed to remove temporary SQL file: {}", e);
    }
    info!("Backup compressed: {:?}", compressed?);

    if let Some(notify) = notify {
        notify
            .send_or_log(format!("Database {} backup succeeded", database_name))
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
    info!(
        "Upload target: provider={:?}, prefix={:?}",
        config.cos_provider, config.cos_path
    );

    if let Some(file_path) = file {
        // Upload a single file
        let path = PathBuf::from(&file_path);
        if !path.exists() {
            return Err(Error::FileNotFound(path));
        }
        let size = tokio::fs::metadata(&path).await?.len();
        info!("Uploading single file: {} ({} bytes)", path.display(), size);
        storage
            .upload(&path, &config.cos_path)
            .await
            .map_err(|e| Error::StorageUpload {
                path,
                message: e.to_string(),
            })?;
        if let Some(notify) = notify {
            notify
                .send_or_log(format!("{} uploaded successfully", file_path))
                .await;
        }
        info!("File uploaded successfully: {}", file_path);
    } else if all {
        // Upload all backup files
        info!(
            "Uploading all backup files from {}",
            config.get_backup_dir().display()
        );
        utils::upload_all_backups(&config.get_backup_dir(), storage, &config.cos_path).await?;
        if let Some(notify) = notify {
            notify
                .send_or_log("All backup files uploaded successfully")
                .await;
        }
        info!("All backups uploaded successfully");
    } else {
        return Err(Error::CommandExecution(
            "Please specify either --file or --all flag".to_string(),
        ));
    }

    Ok(())
}

/// `delete` command.
///
/// `local_dir` is the local backup directory before upload; pass None for the
/// local provider, because storage itself is the backup directory.
pub async fn delete_from_cos(
    key: Option<String>,
    all: bool,
    storage: &dyn Storage,
    prefix: &str,
    local_dir: Option<&Path>,
) -> Result<()> {
    if let Some(key_str) = key {
        // Delete only the specified key and do no other cleanup
        storage
            .delete(&key_str)
            .await
            .map_err(|e| Error::StorageDelete {
                key: key_str.clone(),
                message: e.to_string(),
            })?;
        info!("File deleted successfully: {}", key_str);
    } else if all {
        // List remote first: if listing fails, delete nothing locally or remotely
        let files = storage
            .list(prefix)
            .await
            .map_err(|e| Error::StorageList(e.to_string()))?;

        if let Some(dir) = local_dir {
            utils::cleanup_old_backups(dir, &files).await?;
        }

        // Empty files are broken backups and do not count toward retention,
        // but they are still cleaned up after they expire
        let names = files.iter().filter(|f| f.size > 0).map(|f| f.key.as_str());
        let mut expired = utils::expired_backups(names);
        expired.extend(
            files
                .iter()
                .filter(|f| {
                    f.size == 0
                        && f.key
                            .rsplit('/')
                            .next()
                            .is_some_and(utils::is_expired_backup)
                })
                .map(|f| f.key.as_str()),
        );
        for key in expired {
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

    /// Regression test: `delete --key` used to delete every local *.7z file.
    #[tokio::test]
    async fn test_delete_key_removes_only_that_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("app_20200101_000000.7z");
        let other = dir.path().join("app_20200102_000000.7z");
        fs::write(&target, "a").unwrap();
        fs::write(&other, "b").unwrap();
        let storage = LocalStorage::new(dir.path().to_str().unwrap())
            .await
            .unwrap();

        let key = Some("app_20200101_000000.7z".to_string());
        delete_from_cos(key, false, &storage, "db/", None)
            .await
            .unwrap();

        assert!(!target.exists());
        assert!(other.exists());
    }

    #[tokio::test]
    async fn test_delete_all_removes_old_empty_backup() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("app_20200101_000000.7z");
        let good = dir.path().join("app_20200102_000000.7z");
        fs::write(&empty, b"").unwrap();
        fs::write(&good, "data").unwrap();
        let storage = LocalStorage::new(dir.path().to_str().unwrap())
            .await
            .unwrap();

        delete_from_cos(None, true, &storage, "*.7z", None)
            .await
            .unwrap();

        assert!(!empty.exists());
        assert!(good.exists());
    }
}
