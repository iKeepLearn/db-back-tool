// src/cli.rs
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "backupdbtool")]
#[command(about = "PostgreSQL\\MySql database backup tool with COS upload", long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
    /// Specific file for configuration
    #[arg(short, long)]
    pub config: Option<String>,

    /// Specific password for decryption config file
    /// 命令行参数在 `ps` 里可见，定时任务请用 --password-file 或环境变量
    #[arg(short, long, env = "BACKUPDBTOOL_PASSWORD", hide_env_values = true)]
    pub password: Option<String>,

    /// 从文件读取配置解密密码（建议 chmod 600）
    #[arg(long, conflicts_with = "password")]
    pub password_file: Option<std::path::PathBuf>,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Backup a specific database
    Backup {
        /// Database name to backup
        database_name: String,
    },

    /// Upload all backup files to COS
    Upload {
        /// Specific file to upload (optional)
        #[arg(short, long)]
        file: Option<String>,

        /// Upload all files in backup directory
        #[arg(short, long, default_value_t = false)]
        all: bool,
    },

    /// Delete yesterday before files from COS
    Delete {
        /// Specific file to delete (optional)
        #[arg(short, long)]
        key: Option<String>,

        /// Delete all yesterday before files
        #[arg(short, long, default_value_t = false)]
        all: bool,
    },

    /// Encrypt a TOML configuration file
    Encrypt {
        /// Destination file for encrypted output
        #[arg(short, long)]
        destination: String,

        /// 加密密码；不传则使用 --password-file 或环境变量
        #[arg(short, long)]
        password: Option<String>,
    },

    /// List available backups
    List,

    /// Show tool version
    Version,
}

/// 合并两种密码来源。只去掉文件末尾的换行，空格是密码的一部分。
pub fn resolve_password(
    password: Option<String>,
    password_file: Option<&std::path::Path>,
) -> std::io::Result<Option<String>> {
    match password_file {
        Some(path) => {
            let content = std::fs::read_to_string(path)?;
            Ok(Some(content.trim_end_matches(['\r', '\n']).to_string()))
        }
        None => Ok(password),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_password_file_keeps_spaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pw");
        std::fs::write(&path, " a b \n").unwrap();

        let password = resolve_password(None, Some(&path)).unwrap();

        assert_eq!(password.as_deref(), Some(" a b "));
    }
}
