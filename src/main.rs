// src/main.rs

use std::process;

use backupdbtool::cli::args::{Cli, Commands, resolve_password};
use backupdbtool::cli::command::{backup_database, delete_from_cos, upload_to_cos};
use backupdbtool::config::{CosProvider, get_all_config, get_webhook};
use backupdbtool::error::Result;
use backupdbtool::storage::{CosItem, object_key};
use backupdbtool::utils::{self, resolve_path};
use clap::Parser;
use std::path::PathBuf;
use tracing::{error, info};

#[tokio::main]
async fn main() -> Result<()> {
    // 初始化日志
    tracing_subscriber::fmt::init();

    let cli = Cli::parse();

    let command = &cli.command;

    if let Commands::Version = command {
        println!("backupdbtool v{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let config_path = cli.config.unwrap_or_else(|| {
            error!("Configuration file path is required for this command. Please provide one using the --config option.");
            process::exit(1);
        });
    let password = resolve_password(cli.password, cli.password_file.as_deref())?;

    // encrypt 读的是明文配置，必须在“按密码解密加载”之前处理；
    // 否则设置了环境变量时会把明文当密文解
    if let Commands::Encrypt {
        destination,
        password: own_password,
    } = &cli.command
    {
        let Some(password) = own_password.as_ref().or(password.as_ref()) else {
            error!("encrypt 需要密码：-p、--password-file 或 BACKUPDBTOOL_PASSWORD");
            process::exit(1);
        };
        return backupdbtool::cli::command::encrypt_yaml_file(
            &PathBuf::from(&config_path),
            &PathBuf::from(destination),
            password,
        );
    }

    // 加载配置
    let mut config = match get_all_config(&config_path, password) {
        Ok(config) => config,
        Err(e) => {
            error!("Failed to load config: {}", e);
            process::exit(1);
        }
    };

    let notify = get_webhook(&config);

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
    let _ = app_config.confirm_backup_dir().await;
    let db = app_config.database(&config);
    let storage = app_config.storage(&config).await;

    // 失败通知里用的动作名；None 表示交互命令，不发通知
    let action = match &cli.command {
        Commands::Backup { database_name } => Some(format!("备份数据库 {database_name}")),
        Commands::Upload { .. } => Some("上传备份".to_string()),
        Commands::Delete { .. } => Some("清理备份".to_string()),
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
                notify,
            )
            .await
        }
        Commands::Upload { file, all } => {
            info!("Starting upload to COS");
            upload_to_cos(file, all, app_config, storage, notify).await
        }
        Commands::Delete { key, all } => {
            info!("Starting delete from storage");
            let backup_dir = app_config.get_backup_dir();
            // local 模式下备份就存在 backup_dir 里，匹配规则和 `list` 一致
            let remote_prefix = object_key(&app_config.cos_path, "");
            let (prefix, local_dir) = match app_config.cos_provider {
                CosProvider::LocalStorage => ("*.7z", None),
                _ => (remote_prefix.as_str(), Some(backup_dir.as_path())),
            };
            delete_from_cos(key, all, storage.as_ref(), prefix, local_dir).await
        }
        // 已在加载配置之前处理
        Commands::Encrypt { .. } => Ok(()),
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

    // 定时任务最需要知道的是失败
    if let (Err(e), Some(action), Some(notify)) = (&result, action, get_webhook(&config)) {
        notify.send_or_log(format!("{action} 失败: {e}")).await;
    }

    result
}
