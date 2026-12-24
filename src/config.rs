use crate::cli::command::decrypt_yaml_file;
use crate::database::Database;
use crate::database::{mysql::MySql, postgresql::PostgreSql};
use crate::error::{Error, Result};
use crate::notify::webhook::WebHookNotify;
use crate::storage::Storage;
use crate::storage::local_storage::LocalStorage;
use crate::storage::object::ObjectStorage;
use crate::utils::create_private_dir;
use config::{Config, File};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Deserialize, Clone)]
pub struct AllConfig {
    pub app: AppConfig,
    pub tencent_cos: TencentCosConfig,
    pub postgresql: PostgreSqlConfig,
    pub mysql: MySqlConfig,
    pub aliyun_oss: AliyunOssConfig,
    pub s3: S3OssConfig,
    pub webhook: Option<WebHookConfig>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct AppConfig {
    pub backup_dir: PathBuf,
    pub db_type: DbType,
    pub cos_provider: CosProvider,
    pub cos_path: String,
    pub compress_password: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct TencentCosConfig {
    pub secret_id: String,
    pub secret_key: String,
    pub region: String,
    pub bucket: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct AliyunOssConfig {
    pub secret_id: String,
    pub secret_key: String,
    pub end_point: String,
    pub bucket: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct S3OssConfig {
    pub secret_id: String,
    pub secret_key: String,
    pub end_point: Option<String>,
    pub bucket: String,
    pub region: Option<String>,
    /// Set to true for services such as MinIO that only support path-style access
    #[serde(default)]
    pub path_style: bool,
}

#[derive(Debug, Deserialize, Clone)]
pub struct PostgreSqlConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct MySqlConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct WebHookConfig {
    pub url: String,
    pub token: Option<String>,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
pub enum DbType {
    #[serde(rename = "postgresql")]
    Postgresql,
    #[serde(rename = "mysql")]
    MySql,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
pub enum CosProvider {
    #[serde(rename = "tencent_cos")]
    TencentCos,
    #[serde(rename = "aliyun_oss")]
    AliyunOss,
    #[serde(rename = "local")]
    LocalStorage,
    #[serde(rename = "s3")]
    S3,
}

impl Default for AppConfig {
    fn default() -> Self {
        let backup_dir = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("~"))
            .join(".dbbackup");

        AppConfig {
            backup_dir,
            db_type: DbType::Postgresql,
            cos_provider: CosProvider::TencentCos,
            cos_path: "db/".into(),
            compress_password: "dbbackuppassword".into(),
        }
    }
}

impl AppConfig {
    pub async fn confirm_backup_dir(&self) -> Result<()> {
        create_private_dir(&self.backup_dir).await?;
        Ok(())
    }

    pub fn get_backup_dir(&self) -> PathBuf {
        self.backup_dir.clone()
    }

    pub fn database(&self, config: &AllConfig) -> Box<dyn Database> {
        match self.db_type {
            DbType::Postgresql => {
                let postgresql = PostgreSql::new(&config.postgresql);
                Box::new(postgresql)
            }
            DbType::MySql => {
                let mysql = MySql::new(&config.mysql);
                Box::new(mysql)
            }
        }
    }
    pub async fn storage(&self, config: &AllConfig) -> Result<Arc<dyn Storage>> {
        Ok(match self.cos_provider {
            CosProvider::TencentCos => Arc::new(ObjectStorage::tencent(&config.tencent_cos)?),
            CosProvider::AliyunOss => Arc::new(ObjectStorage::aliyun(&config.aliyun_oss)?),
            CosProvider::S3 => Arc::new(ObjectStorage::s3(&config.s3)?),
            CosProvider::LocalStorage => {
                let path = &config.app.get_backup_dir();
                Arc::new(LocalStorage::new(&path.to_string_lossy()).await?)
            }
        })
    }
}

pub fn get_all_config(config_path: &str, password: Option<String>) -> Result<AllConfig> {
    if let Some(pwd) = password {
        // If a password was provided, try to decrypt the config file
        let encrypted_path = PathBuf::from(config_path);
        let config = decrypt_yaml_file(&encrypted_path, &pwd).map_err(|_e| {
            Error::Config(config::ConfigError::NotFound(
                "yaml file decrypt failed".to_string(),
            ))
        })?;
        return Ok(config);
    }
    let config_builder = Config::builder()
        // Load the config file
        .add_source(File::with_name(config_path))
        .build()?;

    let config = config_builder.try_deserialize()?;
    Ok(config)
}

pub fn get_webhook(config: &AllConfig) -> Result<Option<WebHookNotify>> {
    config
        .webhook
        .as_ref()
        .map(|webhook_config| {
            WebHookNotify::new(webhook_config.url.clone(), webhook_config.token.clone())
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File as StdFile;
    use std::io::Write;
    use tempfile::tempdir;

    #[cfg(unix)]
    #[tokio::test]
    async fn test_new_backup_dir_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("backups");

        create_private_dir(&path).await.unwrap();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_existing_backup_dir_permissions_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("backups");
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();

        create_private_dir(&path).await.unwrap();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[tokio::test]
    async fn test_confirm_backup_dir_reports_error() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("not_a_dir");
        std::fs::write(&file, "x").unwrap();
        let app = AppConfig {
            backup_dir: file.join("backups"),
            ..AppConfig::default()
        };

        assert!(app.confirm_backup_dir().await.is_err());
    }

    /// After switching YAML libraries, encrypted config must still round-trip.
    #[test]
    fn test_encrypted_config_roundtrip() {
        let dir = tempdir().unwrap();
        let encrypted = dir.path().join("encrypted.yaml");
        let source = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/config.yaml"));

        crate::cli::command::encrypt_yaml_file(&source, &encrypted, "pw").unwrap();
        let config = decrypt_yaml_file(&encrypted, "pw").unwrap();

        assert_eq!(config.app.cos_path, "db/");
    }

    #[test]
    fn test_get_all_config() {
        // Create a temporary directory
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test_config.toml");

        // Build a config file content
        let config_content = r#"
            [app]
            backup_dir = "/tmp/dbbackup"
            db_type = "postgresql"
            cos_provider = "tencent_cos"
            cos_path = "db/"
            compress_password = "testpassword"

            [tencent_cos]
            secret_id = "testid"
            secret_key = "testkey"
            region = "ap-guangzhou"
            bucket = "testbucket"

            [postgresql]
            host = "localhost"
            port = 5432
            username = "user"
            password = "pass"

            [mysql]
            host = "localhost"
            port = 3306
            username = "user"
            password = "pass"

            [aliyun_oss]
            secret_id = "testid"
            secret_key = "testkey"
            end_point = "ap-guangzhou"
            bucket = "testbucket"

            [s3]      
              secret_id = "AKIDuhLs"                     
              secret_key = "dGnCj8"                       
              end_point = "oss-cn-shanghai.aliyuncs.com"  
              bucket = "bucket-1234567"                   
              region = "ap-shanghai"                     
        "#;

        // Write the temporary config file
        let mut file = StdFile::create(&file_path).unwrap();
        file.write_all(config_content.as_bytes()).unwrap();

        // Call get_all_config
        let config = get_all_config(file_path.to_str().unwrap(), None).unwrap();

        // Assert the config content
        assert_eq!(config.app.backup_dir, PathBuf::from("/tmp/dbbackup"));
        assert_eq!(config.app.db_type, DbType::Postgresql);
        assert_eq!(config.app.cos_provider, CosProvider::TencentCos);
        assert_eq!(config.app.cos_path, "db/");
        assert_eq!(config.app.compress_password, "testpassword");

        assert_eq!(config.tencent_cos.secret_id, "testid");
        assert_eq!(config.tencent_cos.secret_key, "testkey");
        assert_eq!(config.tencent_cos.region, "ap-guangzhou");
        assert_eq!(config.tencent_cos.bucket, "testbucket");

        assert_eq!(config.postgresql.host, "localhost");
        assert_eq!(config.postgresql.port, 5432);
        assert_eq!(config.postgresql.username, "user");
        assert_eq!(config.postgresql.password, "pass");

        assert_eq!(config.s3.secret_id, "AKIDuhLs");
        assert_eq!(config.s3.secret_key, "dGnCj8");
        assert_eq!(
            config.s3.end_point,
            Some("oss-cn-shanghai.aliyuncs.com".to_string())
        );
        assert_eq!(config.s3.bucket, "bucket-1234567");
        assert_eq!(config.s3.region, Some("ap-shanghai".to_string()));
    }
}
