pub mod mysql;
pub mod postgresql;
use crate::error::{Error, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

#[async_trait::async_trait]
pub trait Database {
    async fn backup(&self, database_name: &str, backup_dir: &Path) -> Result<PathBuf>;
}

/// 运行 dump 命令，stdout 直接写入文件，不经过内存。
///
/// 失败时删除写了一半的文件。文件里是明文数据，Unix 下权限设为 0600。
async fn dump_to_file(mut cmd: Command, path: &Path, what: &str) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;

    // 不能用 `output()`：tokio 会把 stdout 重新接回管道
    let result = async {
        let child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::piped())
            .spawn()?;
        let output = child.wait_with_output().await?;
        if output.status.success() {
            Ok(())
        } else {
            Err(Error::DatabaseBackup(format!(
                "{what} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )))
        }
    }
    .await;

    if result.is_err() {
        let _ = tokio::fs::remove_file(path).await;
    }
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(script);
        cmd
    }

    #[tokio::test]
    async fn test_dump_writes_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sql");

        dump_to_file(sh("printf data"), &path, "dump")
            .await
            .unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"data");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[tokio::test]
    async fn test_failed_dump_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sql");

        let result = dump_to_file(sh("printf half; echo oops >&2; exit 1"), &path, "dump").await;

        assert!(result.unwrap_err().to_string().contains("oops"));
        assert!(!path.exists());
    }
}
