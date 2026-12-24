// src/compression.rs
use crate::error::{Error, Result};
// use sevenz_rust2::{compress_to_path_encrypted, Password};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::{error, info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpmPackageManager {
    Dnf,
    Yum,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OsType {
    DebianUbuntu,
    RedHatLike { package_manager: RpmPackageManager },
    ArchLike,
    Alpine,
    OpenSuse,
    LinuxUnknown(Option<String>),
    MacOs,
    Windows,
    Other(String),
}

impl OsType {
    pub fn display_name(&self) -> String {
        match self {
            OsType::DebianUbuntu => "Debian/Ubuntu".to_string(),
            OsType::RedHatLike {
                package_manager: RpmPackageManager::Dnf,
            } => "RHEL/CentOS/Rocky/Alma/Fedora (dnf)".to_string(),
            OsType::RedHatLike {
                package_manager: RpmPackageManager::Yum,
            } => "RHEL/CentOS (yum)".to_string(),
            OsType::ArchLike => "Arch/Manjaro".to_string(),
            OsType::Alpine => "Alpine Linux".to_string(),
            OsType::OpenSuse => "openSUSE".to_string(),
            OsType::LinuxUnknown(Some(name)) => format!("Linux ({})", name),
            OsType::LinuxUnknown(None) => "Linux (unknown distro)".to_string(),
            OsType::MacOs => "macOS".to_string(),
            OsType::Windows => "Windows".to_string(),
            OsType::Other(name) => name.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivilegeLevel {
    Root,
    Sudo,
    NormalUser,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallStep {
    pub program: String,
    pub args: Vec<String>,
}

impl InstallStep {
    pub fn new(program: impl Into<String>, args: &[&str]) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    pub fn with_sudo(&self) -> Self {
        let mut args = Vec::with_capacity(self.args.len() + 1);
        args.push(self.program.clone());
        args.extend(self.args.iter().cloned());
        Self {
            program: "sudo".to_string(),
            args,
        }
    }

    pub fn display_command(&self) -> String {
        if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallAction {
    AutoInstall { steps: Vec<InstallStep> },
    ManualInstall { message: String },
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_file()
        && path
            .metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

pub fn is_command_in_path(cmd: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };

    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(cmd);
        if is_executable_file(&candidate) {
            return true;
        }
        #[cfg(windows)]
        {
            if !cmd.to_ascii_lowercase().ends_with(".exe") {
                let exe_candidate = dir.join(format!("{}.exe", cmd));
                if is_executable_file(&exe_candidate) {
                    return true;
                }
            }
        }
    }

    false
}

pub fn is_7z_installed() -> bool {
    is_command_in_path("7z")
}

fn unquote_os_release_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn match_distro_token(token: &str, has_dnf: bool) -> Option<OsType> {
    match token {
        "debian" | "ubuntu" | "linuxmint" | "pop" | "kali" | "raspbian" | "deepin" | "uos"
        | "elementary" | "zorin" => Some(OsType::DebianUbuntu),
        "rhel" | "centos" | "fedora" | "rocky" | "almalinux" | "ol" | "amzn" | "scientific"
        | "centos-stream" => Some(OsType::RedHatLike {
            package_manager: if has_dnf {
                RpmPackageManager::Dnf
            } else {
                RpmPackageManager::Yum
            },
        }),
        "arch" | "archlinux" | "manjaro" | "endeavouros" | "garuda" | "artix" | "cachyos" => {
            Some(OsType::ArchLike)
        }
        "alpine" => Some(OsType::Alpine),
        "opensuse" | "opensuse-leap" | "opensuse-tumbleweed" | "sles" | "suse" => {
            Some(OsType::OpenSuse)
        }
        _ => None,
    }
}

pub fn parse_os_release(content: &str, has_dnf: bool) -> OsType {
    let mut id: Option<String> = None;
    let mut id_like: Option<String> = None;
    let mut pretty_name: Option<String> = None;

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = unquote_os_release_value(value);
        match key {
            "ID" => id = Some(value.to_ascii_lowercase()),
            "ID_LIKE" => id_like = Some(value.to_ascii_lowercase()),
            "PRETTY_NAME" => pretty_name = Some(value),
            _ => {}
        }
    }

    if let Some(ref distro_id) = id
        && let Some(os) = match_distro_token(distro_id, has_dnf)
    {
        return os;
    }

    if let Some(ref like_str) = id_like {
        for token in like_str.split_whitespace() {
            if let Some(os) = match_distro_token(token, has_dnf) {
                return os;
            }
        }
    }

    OsType::LinuxUnknown(pretty_name.or(id))
}

pub fn detect_os() -> OsType {
    match env::consts::OS {
        "linux" => {
            let content = std::fs::read_to_string("/etc/os-release")
                .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"));
            match content {
                Ok(text) => parse_os_release(&text, is_command_in_path("dnf")),
                Err(_) => OsType::LinuxUnknown(None),
            }
        }
        "macos" => OsType::MacOs,
        "windows" => OsType::Windows,
        other => OsType::Other(other.to_string()),
    }
}

#[cfg(unix)]
async fn detect_privilege() -> PrivilegeLevel {
    use std::io::IsTerminal;

    if let Ok(output) = Command::new("id").arg("-u").output().await
        && output.status.success()
        && String::from_utf8_lossy(&output.stdout).trim() == "0"
    {
        return PrivilegeLevel::Root;
    }

    if is_command_in_path("sudo") {
        // 先检测免密 sudo，避免在 cron/非交互环境下阻塞
        let passwordless = Command::new("sudo")
            .arg("-n")
            .arg("true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .map(|s| s.success())
            .unwrap_or(false);

        if passwordless {
            return PrivilegeLevel::Sudo;
        }

        // 仅在交互式终端下尝试 sudo -v 获取权限
        if std::io::stdin().is_terminal() {
            let interactive_sudo = Command::new("sudo")
                .arg("-v")
                .status()
                .await
                .map(|s| s.success())
                .unwrap_or(false);

            if interactive_sudo {
                return PrivilegeLevel::Sudo;
            }
        }
    }

    PrivilegeLevel::NormalUser
}

#[cfg(not(unix))]
async fn detect_privilege() -> PrivilegeLevel {
    PrivilegeLevel::NormalUser
}

pub fn install_steps_for_os(os: &OsType) -> Option<Vec<InstallStep>> {
    match os {
        OsType::DebianUbuntu => Some(vec![
            InstallStep::new("apt-get", &["update"]),
            InstallStep::new("apt-get", &["install", "-y", "p7zip-full"]),
        ]),
        OsType::RedHatLike {
            package_manager: RpmPackageManager::Dnf,
        } => Some(vec![InstallStep::new(
            "dnf",
            &["install", "-y", "p7zip", "p7zip-plugins"],
        )]),
        OsType::RedHatLike {
            package_manager: RpmPackageManager::Yum,
        } => Some(vec![InstallStep::new(
            "yum",
            &["install", "-y", "p7zip", "p7zip-plugins"],
        )]),
        OsType::ArchLike => Some(vec![InstallStep::new(
            "pacman",
            &["-S", "--noconfirm", "p7zip"],
        )]),
        OsType::Alpine => Some(vec![InstallStep::new(
            "apk",
            &["add", "--no-cache", "p7zip"],
        )]),
        OsType::OpenSuse => Some(vec![InstallStep::new(
            "zypper",
            &["--non-interactive", "install", "p7zip-full"],
        )]),
        OsType::MacOs | OsType::Windows | OsType::LinuxUnknown(_) | OsType::Other(_) => None,
    }
}

pub fn manual_install_command(os: &OsType) -> String {
    match os {
        OsType::DebianUbuntu => {
            "sudo apt-get update && sudo apt-get install -y p7zip-full".to_string()
        }
        OsType::RedHatLike {
            package_manager: RpmPackageManager::Dnf,
        } => "sudo dnf install -y p7zip p7zip-plugins".to_string(),
        OsType::RedHatLike {
            package_manager: RpmPackageManager::Yum,
        } => "sudo yum install -y p7zip p7zip-plugins".to_string(),
        OsType::ArchLike => "sudo pacman -S --noconfirm p7zip".to_string(),
        OsType::Alpine => "sudo apk add --no-cache p7zip".to_string(),
        OsType::OpenSuse => "sudo zypper --non-interactive install p7zip-full".to_string(),
        OsType::MacOs => "brew install p7zip".to_string(),
        OsType::Windows => {
            "winget install -e --id 7zip.7zip (或 choco install 7zip，安装后请将 7z 添加到 PATH)"
                .to_string()
        }
        OsType::LinuxUnknown(_) | OsType::Other(_) => {
            "请使用系统包管理器安装 p7zip-full / p7zip，并确保 7z 命令在 PATH 中可用".to_string()
        }
    }
}

pub fn format_manual_install_message(os: &OsType) -> String {
    let cmd = manual_install_command(os);
    match os {
        OsType::LinuxUnknown(_) | OsType::Other(_) => {
            format!(
                "未检测到 7z (p7zip-full)，当前系统为 {}。{}",
                os.display_name(),
                cmd
            )
        }
        _ => {
            format!(
                "未检测到 7z (p7zip-full)，当前系统为 {}，请执行以下命令安装后重试：\n  {}",
                os.display_name(),
                cmd
            )
        }
    }
}

pub fn plan_7z_install(os: &OsType, privilege: PrivilegeLevel) -> InstallAction {
    match (privilege, install_steps_for_os(os)) {
        (PrivilegeLevel::Root, Some(steps)) => InstallAction::AutoInstall { steps },
        (PrivilegeLevel::Sudo, Some(steps)) => InstallAction::AutoInstall {
            steps: steps.into_iter().map(|s| s.with_sudo()).collect(),
        },
        _ => InstallAction::ManualInstall {
            message: format_manual_install_message(os),
        },
    }
}

pub async fn ensure_7z_installed() -> Result<()> {
    if is_7z_installed() {
        return Ok(());
    }

    warn!("7z (p7zip-full) is not installed, detecting OS and privileges...");
    let os = detect_os();
    let privilege = detect_privilege().await;

    match plan_7z_install(&os, privilege) {
        InstallAction::AutoInstall { steps } => {
            info!(
                "Detected {} with {:?} privileges; automatically installing p7zip-full...",
                os.display_name(),
                privilege
            );

            for step in &steps {
                let cmd_display = step.display_command();
                info!("Executing install command: {}", cmd_display);

                let status = Command::new(&step.program)
                    .args(&step.args)
                    .status()
                    .await
                    .map_err(|e| {
                        let manual = format_manual_install_message(&os);
                        error!("Failed to execute `{}`: {}\n{}", cmd_display, e, manual);
                        Error::Compression(format!(
                            "自动安装 p7zip-full 失败 ({}): {}\n{}",
                            cmd_display, e, manual
                        ))
                    })?;

                if !status.success() {
                    let manual = format_manual_install_message(&os);
                    error!(
                        "Install command `{}` exited with status: {}\n{}",
                        cmd_display, status, manual
                    );
                    return Err(Error::Compression(format!(
                        "自动安装 p7zip-full 失败 ({} 退出码: {})。\n{}",
                        cmd_display, status, manual
                    )));
                }
            }

            if is_7z_installed() {
                info!("p7zip-full (7z) installed successfully.");
                Ok(())
            } else {
                let manual = format_manual_install_message(&os);
                error!(
                    "Install command completed, but `7z` is still not found in PATH.\n{}",
                    manual
                );
                Err(Error::Compression(format!(
                    "安装命令已执行，但仍未在 PATH 中检测到 7z。\n{}",
                    manual
                )))
            }
        }
        InstallAction::ManualInstall { message } => {
            error!("{}", message);
            Err(Error::Compression(message))
        }
    }
}

/// 执行一条 7z 命令，`stdin_data` 从标准输入喂给它（用于传密码）。
///
/// 密码不放进命令行参数，避免同机其他用户通过 `ps` 看到。
async fn run_7z(mut cmd: Command, stdin_data: &str) -> Result<bool> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // 7z 可能不读完输入就退出（broken pipe），成败以退出码为准
        let _ = stdin.write_all(stdin_data.as_bytes()).await;
    } // drop stdin，让 7z 读到 EOF，不会一直等输入
    Ok(child.wait().await?.success())
}

/// 确认归档确实已加密，并且能用配置里的密码解开。
async fn verify_encrypted(archive: &Path, password_line: &str) -> Result<()> {
    // 用空密码列目录必须失败；成功说明归档是明文
    let mut list = Command::new("7z");
    list.arg("l").arg("-p").arg(archive).stderr(Stdio::null());
    if run_7z(list, "").await? {
        return Err(Error::Compression("归档未加密".to_string()));
    }

    // 用配置的密码做完整性测试
    let mut test = Command::new("7z");
    test.arg("t").arg(archive);
    if !run_7z(test, password_line).await? {
        return Err(Error::Compression("归档无法用配置的密码解开".to_string()));
    }
    Ok(())
}

pub async fn compress_and_encrypt(input_file: &Path, password: &str) -> Result<PathBuf> {
    // 空密码等于不加密；换行会把密码截断。两者都直接拒绝
    if password.is_empty() || password.contains(['\n', '\r']) {
        return Err(Error::InvalidConfig(
            "compress_password 不能为空，也不能包含换行".to_string(),
        ));
    }
    ensure_7z_installed().await?;

    let output_path = input_file.with_extension("7z");
    // 先写临时文件，验证通过才改名：`upload` 只匹配 *.7z，不会传走半成品
    let partial_path = input_file.with_extension("7z.partial");
    // `7z a` 遇到已有文件会追加，先清掉上次残留
    let _ = tokio::fs::remove_file(&partial_path).await;

    // 添加归档时 7z 可能要求确认一次密码，所以给两行
    let password_twice = format!("{password}\n{password}\n");

    let mut cmd = Command::new("7z");
    cmd.arg("a")
        .arg("-t7z")
        .arg("-m0=lzma2")
        .arg("-mhe=on") // 启用头部加密
        .arg("-p") // 不带值：从 stdin 读密码
        .arg(&partial_path)
        .arg(input_file);

    let result = async {
        if !run_7z(cmd, &password_twice).await? {
            return Err(Error::Compression("7z compression failed".to_string()));
        }
        verify_encrypted(&partial_path, &password_twice).await?;
        tokio::fs::rename(&partial_path, &output_path).await?;
        Ok(())
    }
    .await;

    if result.is_err() {
        let _ = tokio::fs::remove_file(&partial_path).await;
    }
    result.map(|()| output_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_os_release_debian() {
        let content = r#"
PRETTY_NAME="Debian GNU/Linux 12 (bookworm)"
NAME="Debian GNU/Linux"
ID=debian
"#;
        assert_eq!(parse_os_release(content, false), OsType::DebianUbuntu);
    }

    #[test]
    fn test_parse_os_release_ubuntu() {
        let content = r#"
NAME="Ubuntu"
ID=ubuntu
ID_LIKE=debian
PRETTY_NAME="Ubuntu 22.04.4 LTS"
"#;
        assert_eq!(parse_os_release(content, false), OsType::DebianUbuntu);
    }

    #[test]
    fn test_parse_os_release_debian_derivative_via_id_like() {
        let content = r#"
NAME="CustomDebian"
ID=customdebian
ID_LIKE="ubuntu debian"
"#;
        assert_eq!(parse_os_release(content, false), OsType::DebianUbuntu);
    }

    #[test]
    fn test_parse_os_release_centos_with_yum() {
        let content = r#"
NAME="CentOS Linux"
ID="centos"
ID_LIKE="rhel fedora"
"#;
        assert_eq!(
            parse_os_release(content, false),
            OsType::RedHatLike {
                package_manager: RpmPackageManager::Yum
            }
        );
    }

    #[test]
    fn test_parse_os_release_rocky_with_dnf() {
        let content = r#"
NAME="Rocky Linux"
ID="rocky"
ID_LIKE="rhel centos fedora"
PRETTY_NAME="Rocky Linux 9.3 (Blue Onyx)"
"#;
        assert_eq!(
            parse_os_release(content, true),
            OsType::RedHatLike {
                package_manager: RpmPackageManager::Dnf
            }
        );
    }

    #[test]
    fn test_parse_os_release_fedora_with_dnf() {
        let content = r#"
NAME="Fedora Linux"
ID=fedora
"#;
        assert_eq!(
            parse_os_release(content, true),
            OsType::RedHatLike {
                package_manager: RpmPackageManager::Dnf
            }
        );
    }

    #[test]
    fn test_parse_os_release_arch_and_manjaro() {
        let arch = "NAME=\"Arch Linux\"\nID=arch\n";
        assert_eq!(parse_os_release(arch, false), OsType::ArchLike);

        let manjaro = "NAME=\"Manjaro Linux\"\nID=manjaro\nID_LIKE=arch\n";
        assert_eq!(parse_os_release(manjaro, false), OsType::ArchLike);
    }

    #[test]
    fn test_parse_os_release_alpine() {
        let content = r#"
NAME="Alpine Linux"
ID=alpine
PRETTY_NAME="Alpine Linux v3.19"
"#;
        assert_eq!(parse_os_release(content, false), OsType::Alpine);
    }

    #[test]
    fn test_parse_os_release_opensuse() {
        let content = r#"
NAME="openSUSE Leap"
ID="opensuse-leap"
ID_LIKE="suse opensuse"
"#;
        assert_eq!(parse_os_release(content, false), OsType::OpenSuse);
    }

    #[test]
    fn test_parse_os_release_unknown_distro() {
        let content = r#"
# comment line
NAME="MyCustomOS"
ID=mycustom
PRETTY_NAME="MyCustomOS 1.0"
"#;
        assert_eq!(
            parse_os_release(content, false),
            OsType::LinuxUnknown(Some("MyCustomOS 1.0".to_string()))
        );
    }

    #[test]
    fn test_plan_install_debian_root_vs_sudo_vs_normal() {
        let os = OsType::DebianUbuntu;

        let root_plan = plan_7z_install(&os, PrivilegeLevel::Root);
        assert_eq!(
            root_plan,
            InstallAction::AutoInstall {
                steps: vec![
                    InstallStep::new("apt-get", &["update"]),
                    InstallStep::new("apt-get", &["install", "-y", "p7zip-full"]),
                ],
            }
        );

        let sudo_plan = plan_7z_install(&os, PrivilegeLevel::Sudo);
        assert_eq!(
            sudo_plan,
            InstallAction::AutoInstall {
                steps: vec![
                    InstallStep::new("sudo", &["apt-get", "update"]),
                    InstallStep::new("sudo", &["apt-get", "install", "-y", "p7zip-full"]),
                ],
            }
        );

        let normal_plan = plan_7z_install(&os, PrivilegeLevel::NormalUser);
        match normal_plan {
            InstallAction::ManualInstall { message } => {
                assert!(message.contains("Debian/Ubuntu"));
                assert!(
                    message.contains("sudo apt-get update && sudo apt-get install -y p7zip-full")
                );
            }
            other => panic!("expected ManualInstall, got {:?}", other),
        }
    }

    #[test]
    fn test_plan_install_redhat_dnf_and_yum() {
        let dnf_os = OsType::RedHatLike {
            package_manager: RpmPackageManager::Dnf,
        };
        assert_eq!(
            plan_7z_install(&dnf_os, PrivilegeLevel::Root),
            InstallAction::AutoInstall {
                steps: vec![InstallStep::new(
                    "dnf",
                    &["install", "-y", "p7zip", "p7zip-plugins"],
                )],
            }
        );
        assert_eq!(
            plan_7z_install(&dnf_os, PrivilegeLevel::Sudo),
            InstallAction::AutoInstall {
                steps: vec![InstallStep::new(
                    "sudo",
                    &["dnf", "install", "-y", "p7zip", "p7zip-plugins"],
                )],
            }
        );

        let yum_os = OsType::RedHatLike {
            package_manager: RpmPackageManager::Yum,
        };
        match plan_7z_install(&yum_os, PrivilegeLevel::NormalUser) {
            InstallAction::ManualInstall { message } => {
                assert!(message.contains("sudo yum install -y p7zip p7zip-plugins"));
            }
            other => panic!("expected ManualInstall, got {:?}", other),
        }
    }

    #[test]
    fn test_plan_install_arch_alpine_opensuse() {
        assert_eq!(
            plan_7z_install(&OsType::ArchLike, PrivilegeLevel::Sudo),
            InstallAction::AutoInstall {
                steps: vec![InstallStep::new(
                    "sudo",
                    &["pacman", "-S", "--noconfirm", "p7zip"],
                )],
            }
        );
        assert_eq!(
            plan_7z_install(&OsType::Alpine, PrivilegeLevel::Root),
            InstallAction::AutoInstall {
                steps: vec![InstallStep::new("apk", &["add", "--no-cache", "p7zip"])],
            }
        );
        assert_eq!(
            plan_7z_install(&OsType::OpenSuse, PrivilegeLevel::Sudo),
            InstallAction::AutoInstall {
                steps: vec![InstallStep::new(
                    "sudo",
                    &["zypper", "--non-interactive", "install", "p7zip-full"],
                )],
            }
        );
    }

    #[test]
    fn test_plan_install_macos_windows_and_unknown_fallbacks() {
        // macOS always gives brew guidance (Homebrew should not be run as root/sudo)
        for priv_level in [
            PrivilegeLevel::Root,
            PrivilegeLevel::Sudo,
            PrivilegeLevel::NormalUser,
        ] {
            match plan_7z_install(&OsType::MacOs, priv_level) {
                InstallAction::ManualInstall { message } => {
                    assert!(message.contains("macOS"));
                    assert!(message.contains("brew install p7zip"));
                }
                other => panic!("expected ManualInstall for macOS, got {:?}", other),
            }
        }

        // Windows gives winget/choco guidance
        match plan_7z_install(&OsType::Windows, PrivilegeLevel::NormalUser) {
            InstallAction::ManualInstall { message } => {
                assert!(message.contains("Windows"));
                assert!(message.contains("winget install -e --id 7zip.7zip"));
                assert!(message.contains("choco install 7zip"));
            }
            other => panic!("expected ManualInstall for Windows, got {:?}", other),
        }

        // Unknown Linux distro gives generic package manager guidance even for root
        match plan_7z_install(
            &OsType::LinuxUnknown(Some("Gentoo".to_string())),
            PrivilegeLevel::Root,
        ) {
            InstallAction::ManualInstall { message } => {
                assert!(message.contains("Gentoo"));
                assert!(message.contains("p7zip"));
            }
            other => panic!("expected ManualInstall for unknown Linux, got {:?}", other),
        }

        // Other OS fallback
        match plan_7z_install(
            &OsType::Other("freebsd".to_string()),
            PrivilegeLevel::NormalUser,
        ) {
            InstallAction::ManualInstall { message } => {
                assert!(message.contains("freebsd"));
                assert!(message.contains("p7zip"));
            }
            other => panic!("expected ManualInstall for other OS, got {:?}", other),
        }
    }

    #[test]
    fn test_install_step_display_command() {
        let step = InstallStep::new("apt-get", &["install", "-y", "p7zip-full"]);
        assert_eq!(step.display_command(), "apt-get install -y p7zip-full");
        assert_eq!(
            step.with_sudo().display_command(),
            "sudo apt-get install -y p7zip-full"
        );
    }

    /// 回归测试：曾经用 `7Z_PASSWORD` 环境变量传密码，归档实际是明文。
    /// 这里用独立的 7z 命令检查，不复用被测代码里的验证逻辑。
    #[tokio::test]
    async fn test_archive_is_really_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let sql = dir.path().join("db_20260101_000000.sql");
        std::fs::write(&sql, "SECRET").unwrap();
        let password = " p@ss 中文 $\"x ";

        let archive = compress_and_encrypt(&sql, password).await.unwrap();

        let extract = |pw: String| {
            std::process::Command::new("7z")
                .args(["x", "-so", &pw])
                .arg(&archive)
                .stdin(Stdio::null())
                .output()
                .unwrap()
        };
        assert!(
            !extract("-p".to_string()).status.success(),
            "空密码不应能解开"
        );
        assert_eq!(extract(format!("-p{password}")).stdout, b"SECRET");
    }

    #[tokio::test]
    async fn test_empty_password_rejected() {
        let result = compress_and_encrypt(Path::new("/nonexistent.sql"), "").await;
        assert!(matches!(result, Err(Error::InvalidConfig(_))));
    }
}
