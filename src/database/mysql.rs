use super::{Database, dump_to_file, validate_database_name};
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
        validate_database_name(database_name)?;
        let backup_filename = format!(
            "{}_{}.sql",
            database_name,
            Utc::now().format("%Y%m%d_%H%M%S")
        );
        let backup_path = backup_dir.join(&backup_filename);

        // Ensure the backup directory exists
        tokio::fs::create_dir_all(&backup_dir).await?;

        // Use mysqldump to create the backup
        let mut cmd = tokio::process::Command::new("mysqldump");

        cmd.arg("-h")
            .arg(&self.host)
            .arg("-P")
            .arg(self.port.to_string())
            .arg("-u")
            .arg(&self.username)
            // Use a consistent InnoDB snapshot without blocking writes
            .arg("--single-transaction")
            // Include stored routines, functions, and events (not exported by default)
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
