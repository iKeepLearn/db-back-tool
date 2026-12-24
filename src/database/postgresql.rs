use super::{Database, dump_to_file};
use crate::config::PostgreSqlConfig;
use crate::error::Result;
use chrono::Utc;
use serde::Deserialize;
use std::ops::Deref;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize, Clone)]
pub struct PostgreSql(PostgreSqlConfig);

impl Deref for PostgreSql {
    type Target = PostgreSqlConfig;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[async_trait::async_trait]
impl Database for PostgreSql {
    async fn backup(&self, database_name: &str, backup_dir: &Path) -> Result<PathBuf> {
        let backup_filename = format!(
            "{}_{}.sql",
            database_name,
            Utc::now().format("%Y%m%d_%H%M%S")
        );
        let backup_path = backup_dir.join(&backup_filename);

        // 确保备份目录存在
        tokio::fs::create_dir_all(&backup_dir).await?;

        // 使用pg_dump进行备份
        let mut cmd = tokio::process::Command::new("pg_dump");

        cmd.arg("-w") // 从不提示输入密码，认证失败直接报错
            .arg("-h")
            .arg(&self.host)
            .arg("-p")
            .arg(self.port.to_string())
            .arg("-U")
            .arg(&self.username)
            .arg("-d")
            .arg(database_name)
            .env("PGPASSWORD", &self.password);

        dump_to_file(cmd, &backup_path, &format!("pg_dump {database_name}")).await?;

        Ok(backup_path)
    }
}

impl PostgreSql {
    pub fn new(config: &PostgreSqlConfig) -> Self {
        PostgreSql(PostgreSqlConfig {
            host: config.host.clone(),
            port: config.port,
            username: config.username.clone(),
            password: config.password.clone(),
        })
    }
}
