// src/main.rs

use std::process;

use backupdbtool::cli::args::{Cli, Commands, resolve_password};
use backupdbtool::cli::command::{backup_database, delete_from_cos, upload_to_cos};
use backupdbtool::cli::reencrypt::reencrypt;
use backupdbtool::config::{CosProvider, get_all_config, get_webhook};
use backupdbtool::error::Result;
use backupdbtool::storage::local_storage::LocalStorage;
use backupdbtool::storage::{CosItem, object_key};
use backupdbtool::utils::{self, resolve_path};
use clap::Parser;
use std::path::PathBuf;
use tracing::{error, info};

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize logging
    tracing_subscriber::fmt::init();

    let cli = Cli::parse();

    let command = &cli.command;

    if let Commands::Version = command {
        println!("backupdbtool v{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    // Updating needs no config file or decryption password
    if let Commands::Update { check } = command {
        return backupdbtool::update::update(*check).await;
    }

    let config_path = cli.config.unwrap_or_else(|| {
            error!("Configuration file path is required for this command. Please provide one using the --config option.");
            process::exit(1);
        });
    let password = resolve_password(cli.password, cli.password_file.as_deref())?;

    // encrypt reads a plaintext config, so handle it before loading/decrypting
    // with a password; otherwise an environment password would cause the
    // plaintext config to be treated as encrypted
    if let Commands::Encrypt {
        destination,
        password: own_password,
    } = &cli.command
    {
        let Some(password) = own_password.as_ref().or(password.as_ref()) else {
            error!("encrypt requires a password: -p, --password-file, or BACKUPDBTOOL_PASSWORD");
            process::exit(1);
        };
        return backupdbtool::cli::command::encrypt_yaml_file(
            &PathBuf::from(&config_path),
            &PathBuf::from(destination),
            password,
        );
    }

    // Load the config
    let mut config = match get_all_config(&config_path, password) {
        Ok(config) => config,
        Err(e) => {
            error!("Failed to load config: {}", e);
            process::exit(1);
        }
    };

    let notify = match get_webhook(&config) {
        Ok(notify) => notify,
        Err(e) => {
            error!(
                "Invalid webhook configuration, notifications disabled: {}",
                e
            );
            None
        }
    };

    let result = resolve_path(&config.app.backup_dir.to_string_lossy());
    match result {
        Ok(path) => {
            config.app.backup_dir = path;
        }
        Err(_) => {
            error!(
                "please check the backup_dir path: {}",
                &config.app.backup_dir.to_string_lossy()
            );
            process::exit(1);
        }
    }

    let app_config = &config.app;
    if let Err(e) = app_config.confirm_backup_dir().await {
        if let Some(notify) = notify.as_ref() {
            notify
                .send_or_log(format!("Failed to initialize backup directory: {e}"))
                .await;
        }
        return Err(e);
    }
    let db = app_config.database(&config);
    let storage = match app_config.storage(&config).await {
        Ok(storage) => storage,
        Err(e) => {
            if let Some(notify) = notify.as_ref() {
                notify
                    .send_or_log(format!("Failed to initialize storage: {e}"))
                    .await;
            }
            return Err(e);
        }
    };

    // Action name used in failure notifications; None means an interactive command
    // that does not send notifications
    let action = match &cli.command {
        Commands::Backup { database_name } => Some(format!("Back up database {database_name}")),
        Commands::Upload { .. } => Some("Upload backups".to_string()),
        Commands::Delete { .. } => Some("Delete expired backups".to_string()),
        Commands::Reencrypt { .. } => Some("Re-encrypt backups".to_string()),
        _ => None,
    };

    let result = match cli.command {
        Commands::Backup { database_name } => {
            info!("Starting backup for database: {}", database_name);
            backup_database(
                db.as_ref(),
                &database_name,
                &app_config.get_backup_dir(),
                &app_config.compress_password,
                notify.clone(),
            )
            .await
        }
        Commands::Upload { file, all } => {
            info!("Starting upload to storage");
            upload_to_cos(file, all, app_config, storage, notify.clone()).await
        }
        Commands::Delete { key, all } => {
            info!("Starting delete from storage");
            let backup_dir = app_config.get_backup_dir();
            // In local mode backups live in backup_dir; use the same matching rule as `list`
            let remote_prefix = object_key(&app_config.cos_path, "");
            let (prefix, local_dir) = match app_config.cos_provider {
                CosProvider::LocalStorage => ("*.7z", None),
                _ => (remote_prefix.as_str(), Some(backup_dir.as_path())),
            };
            delete_from_cos(key, all, storage.as_ref(), prefix, local_dir).await
        }
        // Already handled before loading the config
        Commands::Encrypt { .. } | Commands::Update { .. } => Ok(()),
        Commands::Reencrypt { apply } => {
            async {
                let backup_dir = app_config.get_backup_dir();
                let work_dir = backup_dir.join(".reencrypt");
                let password = &app_config.compress_password;
                let local = LocalStorage::new(&backup_dir.to_string_lossy()).await?;
                // Process local backups first; otherwise the next `upload --all`
                // would overwrite remote backups with local plaintext
                reencrypt(&local, "*.7z", password, &work_dir, apply).await?;
                if app_config.cos_provider == CosProvider::LocalStorage {
                    Ok(())
                } else {
                    let prefix = object_key(&app_config.cos_path, "");
                    reencrypt(storage.as_ref(), &prefix, password, &work_dir, apply).await
                }
            }
            .await
        }
        Commands::List => {
            let remote_prefix = object_key(&app_config.cos_path, "");
            let key_str = match &config.app.cos_provider {
                CosProvider::LocalStorage => "*.7z",
                _ => remote_prefix.as_str(),
            };
            let files: Vec<CosItem> = storage.list(key_str).await?;
            let _ = utils::list_table(files);
            Ok(())
        }
        Commands::Version => Ok(()),
    };

    // Scheduled jobs primarily need to know about failures
    if let (Err(e), Some(action), Some(notify)) = (&result, action, notify.as_ref()) {
        notify.send_or_log(format!("{action} failed: {e}")).await;
    }

    result
}
