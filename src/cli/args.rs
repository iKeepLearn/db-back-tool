// src/cli.rs
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "backupdbtool")]
#[command(
    about = "PostgreSQL/MySQL database backup tool with object storage upload",
    long_about = None
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
    /// Specific file for configuration
    #[arg(short, long)]
    pub config: Option<String>,

    /// Specific password for decryption config file.
    ///
    /// Command-line passwords are visible in `ps`. For scheduled jobs use --password-file or the environment variable.
    #[arg(short, long, env = "BACKUPDBTOOL_PASSWORD", hide_env_values = true)]
    pub password: Option<String>,

    /// Read the config decryption password from a file (chmod 600 recommended)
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

    /// Upload backup files to storage
    Upload {
        /// Specific file to upload (optional)
        #[arg(short, long)]
        file: Option<String>,

        /// Upload all files in backup directory
        #[arg(short, long, default_value_t = false)]
        all: bool,
    },

    /// Delete expired backups from storage
    Delete {
        /// Specific key to delete (optional)
        #[arg(short, long)]
        key: Option<String>,

        /// Delete expired backups (keep latest 3 per database)
        #[arg(short, long, default_value_t = false)]
        all: bool,
    },

    /// Encrypt a YAML configuration file
    Encrypt {
        /// Destination file for encrypted output
        #[arg(short, long)]
        destination: String,

        /// Encryption password; falls back to --password-file or the environment variable
        #[arg(short, long)]
        password: Option<String>,
    },

    /// List available backups
    List,

    /// Re-encrypt legacy unencrypted backups in place (preview by default)
    Reencrypt {
        /// Actually replace the files
        #[arg(long)]
        apply: bool,
    },

    /// Update this executable to the latest GitHub release
    Update {
        /// Only report whether a newer version exists
        #[arg(long)]
        check: bool,
    },

    /// Show tool version
    Version,
}

/// Merge the two password sources. Only trailing newlines are stripped; spaces are part of the password.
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
