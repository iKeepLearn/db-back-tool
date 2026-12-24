use super::{Database, dump_to_file};
use crate::config::MySqlConfig;
use crate::error::Result;
use chrono::Utc;
use serde::Deserialize;
use std::ops::Deref;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize, Clone)]
pub struct MySql(MySqlConfig);

impl Deref for MySql {
    type Target = MySqlConfig;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[async_trait::async_trait]
impl Database for MySql {
    async fn backup(&self, database_name: &str, backup_dir: &Path) -> Result<PathBuf> {
        let backup_filename = format!(
            "{}_{}.sql",
            database_name,
            Utc::now().format("%Y%m%d_%H%M%S")
        );
        let backup_path = backup_dir.join(&backup_filename);

        // 确保备份目录存在
        tokio::fs::create_dir_all(&backup_dir).await?;

        // 使用mysqldump进行备份
        let mut cmd = tokio::process::Command::new("mysqldump");

        cmd.arg("-h")
            .arg(&self.host)
            .arg("-P")
            .arg(self.port.to_string())
            .arg("-u")
            .arg(&self.username)
            // InnoDB 用一致性快照导出，不锁写
            .arg("--single-transaction")
            // 默认不导出存储过程、函数和事件
            .arg("--routines")
            .arg("--events")
            .arg(database_name)
            .env("MYSQL_PWD", &self.password);

        dump_to_file(cmd, &backup_path, &format!("mysqldump {database_name}")).await?;

        Ok(backup_path)
    }
}

impl MySql {
    pub fn new(config: &MySqlConfig) -> Self {
        MySql(MySqlConfig {
            host: config.host.clone(),
            port: config.port,
            username: config.username.clone(),
            password: config.password.clone(),
        })
    }
}
