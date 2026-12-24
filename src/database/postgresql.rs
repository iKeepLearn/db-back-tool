use super::{Database, dump_to_file, validate_database_name};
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
        validate_database_name(database_name)?;
        let backup_filename = format!(
            "{}_{}.sql",
            database_name,
            Utc::now().format("%Y%m%d_%H%M%S")
        );
        let backup_path = backup_dir.join(&backup_filename);

        // Ensure the backup directory exists
        tokio::fs::create_dir_all(&backup_dir).await?;

        // Use pg_dump to create the backup
        let mut cmd = tokio::process::Command::new("pg_dump");

        cmd.arg("-w") // Never prompt for a password; fail immediately on authentication errors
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
