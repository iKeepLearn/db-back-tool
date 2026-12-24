use crate::cli::command::decrypt_yaml_file;
use crate::database::Database;
use crate::database::{mysql::MySql, postgresql::PostgreSql};
use crate::error::{Error, Result};
use crate::notify::webhook::WebHookNotify;
use crate::storage::Storage;
use crate::storage::aliyun_oss::AliyunOss;
use crate::storage::local_storage::LocalStorage;
use crate::storage::s3_compatible::S3Oss;
use crate::storage::tencent_cos::TencentCos;
use config::{Config, File};
use serde::Deserialize;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

/// 创建备份目录。Unix 下新建的目录权限为 0700，已存在的目录不改动。
async fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path).await
}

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
    pub async fn confirm_backup_dir(&self) {
        let home_dir: PathBuf = AppConfig::default().backup_dir;
        let result = create_private_dir(&self.backup_dir).await;
        if result.is_err() {
            create_private_dir(&home_dir).await.unwrap();
        }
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
    pub async fn storage(&self, config: &AllConfig) -> Arc<dyn Storage> {
        match self.cos_provider {
            CosProvider::TencentCos => {
                let config = &config.tencent_cos;
                let storage = TencentCos::new(config);
                Arc::new(storage) as Arc<dyn Storage>
            }
            CosProvider::AliyunOss => {
                let config = &config.aliyun_oss;
                let storage = AliyunOss::new(config);
                Arc::new(storage) as Arc<dyn Storage>
            }
            CosProvider::LocalStorage => {
                let path = &config.app.get_backup_dir();
                let storage = LocalStorage::new(path.to_str().unwrap()).await;
                Arc::new(storage) as Arc<dyn Storage>
            }
            CosProvider::S3 => {
                let config = &config.s3;
                let storage = S3Oss::new(config);
                Arc::new(storage) as Arc<dyn Storage>
            }
        }
    }
}

pub fn get_all_config(config_path: &str, password: Option<String>) -> Result<AllConfig> {
    if let Some(pwd) = password {
        // 如果提供了密码，尝试解密配置文件
        let encrypted_path = PathBuf::from(config_path);
        let config = decrypt_yaml_file(&encrypted_path, &pwd).map_err(|_e| {
            Error::Config(config::ConfigError::NotFound(
                "yaml file decrypt failed".to_string(),
            ))
        })?;
        return Ok(config);
    }
    let config_builder = Config::builder()
        // 加载配置文件
        .add_source(File::with_name(config_path))
        .build()?;

    let config = config_builder.try_deserialize()?;
    Ok(config)
}

pub fn get_webhook(config: &AllConfig) -> Option<WebHookNotify> {
    config.webhook.as_ref().map(|webhook_config| {
        WebHookNotify::new(webhook_config.url.clone(), webhook_config.token.clone())
    })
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

    /// 换 YAML 库后，加密配置仍要能原样读回。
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
        // 创建一个临时目录
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test_config.toml");

        // 构造一个配置文件内容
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

        // 写入临时配置文件
        let mut file = StdFile::create(&file_path).unwrap();
        file.write_all(config_content.as_bytes()).unwrap();

        // 调用get_all_config
        let config = get_all_config(file_path.to_str().unwrap(), None).unwrap();

        // 断言配置内容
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
