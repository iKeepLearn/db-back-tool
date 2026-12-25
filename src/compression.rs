// src/compression.rs
use crate::error::{Error, Result};
// use sevenz_rust2::{compress_to_path_encrypted, Password};
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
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
        // Check for passwordless sudo first to avoid blocking in cron/non-interactive environments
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

        // Only try sudo -v to acquire privileges in an interactive terminal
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
            "winget install -e --id 7zip.7zip (or choco install 7zip; add 7z to PATH after installation)"
                .to_string()
        }
        // BSD systems are reported as `Other`, named after `std::env::consts::OS`.
        // FreeBSD removed the unmaintained p7zip port in favor of 7-zip.
        OsType::Other(name) if name == "freebsd" => "pkg install -y 7-zip".to_string(),
        // OpenBSD ships `doas` in the base system; `sudo` is not installed by default.
        OsType::Other(name) if name == "openbsd" => "doas pkg_add 7zip".to_string(),
        OsType::LinuxUnknown(_) | OsType::Other(_) => {
            "Install p7zip-full / p7zip with your system package manager and make sure the 7z command is available in PATH"
                .to_string()
        }
    }
}

pub fn format_manual_install_message(os: &OsType) -> String {
    let cmd = manual_install_command(os);
    // Only these systems have a concrete command; for the rest, `cmd` is a
    // sentence of general advice and must not be presented as a command.
    let has_command = match os {
        OsType::LinuxUnknown(_) => false,
        OsType::Other(name) => matches!(name.as_str(), "freebsd" | "openbsd"),
        _ => true,
    };
    if has_command {
        format!(
            "7z (p7zip-full) was not found. Current OS: {}, please run the following command and retry:\n  {}",
            os.display_name(),
            cmd
        )
    } else {
        format!(
            "7z (p7zip-full) was not found. Current OS: {}. {}",
            os.display_name(),
            cmd
        )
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

/// Whether to automatically install 7z with the package manager as root/sudo.
/// Disabled by default.
fn auto_install_enabled() -> bool {
    auto_install_enabled_value(env::var("BACKUPDBTOOL_AUTO_INSTALL_7Z").ok().as_deref())
}

fn auto_install_enabled_value(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        ["1", "true", "yes"]
            .iter()
            .any(|enabled| value.eq_ignore_ascii_case(enabled))
    })
}

pub async fn ensure_7z_installed() -> Result<()> {
    if is_7z_installed() {
        return Ok(());
    }

    warn!("7z (p7zip-full) is not installed, detecting OS...");
    let os = detect_os();
    let mut privilege = None;
    let action = if auto_install_enabled() {
        let detected = detect_privilege().await;
        privilege = Some(detected);
        plan_7z_install(&os, detected)
    } else {
        InstallAction::ManualInstall {
            message: format_manual_install_message(&os),
        }
    };

    match action {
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
                            "Failed to install p7zip-full automatically ({}): {}\n{}",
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
                        "Failed to install p7zip-full automatically ({} exit status: {}).\n{}",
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
                    "Install command completed, but 7z is still not found in PATH.\n{}",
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

/// The compression password must not be empty or contain newlines.
pub fn validate_password(password: &str) -> Result<()> {
    if password.is_empty() || password.contains(['\n', '\r']) {
        return Err(Error::InvalidConfig(
            "compress_password cannot be empty or contain newlines".to_string(),
        ));
    }
    Ok(())
}

/// Detach the child from the controlling terminal so 7z's getpass() reads stdin.
#[cfg(unix)]
fn detach_from_terminal(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;

    // SAFETY: `setsid` is async-signal-safe and runs in the child before exec.
    // Detaching the controlling terminal makes 7z's getpass() fall back to
    // standard input instead of prompting on /dev/tty.
    unsafe {
        cmd.as_std_mut().pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

#[cfg(not(unix))]
fn detach_from_terminal(_cmd: &mut Command) {}

/// Largest input that is certain to fit in an empty pipe without blocking.
const MAX_STDIN_BYTES: usize = 4096;

/// Run a 7z command, feeding `stdin_data` to standard input (used for passwords).
///
/// Passwords are not placed on the command line, so other users on the same
/// machine cannot see them through `ps`.
async fn run_7z(mut cmd: Command, stdin_data: &str) -> Result<bool> {
    if stdin_data.len() > MAX_STDIN_BYTES {
        return Err(Error::InvalidConfig(
            "compress_password is too long".to_string(),
        ));
    }
    // Fill the pipe and close the write end before the child starts. Writing
    // through tokio after `spawn` can hang forever on FreeBSD: 7z may exit
    // without reading (an unencrypted archive needs no password), and mio
    // ignores the EPIPE from registering such a pipe, so no event ever arrives.
    // Here the read end is still open, so the write cannot fail or block.
    let (reader, mut writer) = std::io::pipe()?;
    writer.write_all(stdin_data.as_bytes())?;
    drop(writer); // 7z reads EOF after the data

    detach_from_terminal(&mut cmd);
    let status = cmd.stdin(reader).stdout(Stdio::null()).status().await?;
    Ok(status.success())
}

/// Verify that the archive is really encrypted and can be opened with the configured password.
async fn verify_encrypted(archive: &Path, password_line: &str) -> Result<()> {
    // Listing with an empty password must fail; success means the archive is plaintext
    let mut list = Command::new("7z");
    list.arg("l").arg("-p").arg(archive).stderr(Stdio::null());
    if run_7z(list, "").await? {
        return Err(Error::Compression("Archive is not encrypted".to_string()));
    }

    // Test integrity with the configured password
    let mut test = Command::new("7z");
    test.arg("t").arg(archive);
    if !run_7z(test, password_line).await? {
        return Err(Error::Compression(
            "Archive cannot be opened with the configured password".to_string(),
        ));
    }
    Ok(())
}

/// Whether the archive can be opened without a password. When it cannot, also
/// confirm that the configured password is correct.
pub async fn is_plaintext(archive: &Path, password: &str) -> Result<bool> {
    let mut list = Command::new("7z");
    list.arg("l").arg("-p").arg(archive).stderr(Stdio::null());
    if run_7z(list, "").await? {
        return Ok(true);
    }
    verify_encrypted(archive, &format!("{password}\n")).await?;
    Ok(false)
}

/// Extract the only file in the archive.
pub async fn extract_single(archive: &Path, password: &str, out_dir: &Path) -> Result<PathBuf> {
    let mut output = std::ffi::OsString::from("-o");
    output.push(out_dir);
    let mut cmd = Command::new("7z");
    cmd.arg("e").arg("-y").arg(output).arg(archive);
    if !run_7z(cmd, &format!("{password}\n")).await? {
        return Err(Error::Compression("Extraction failed".to_string()));
    }
    let mut entries = std::fs::read_dir(out_dir)?;
    match (entries.next(), entries.next()) {
        (Some(entry), None) => {
            let entry = entry?;
            let path = entry.path();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut permissions = entry.metadata()?.permissions();
                permissions.set_mode(0o600);
                std::fs::set_permissions(&path, permissions)?;
            }
            Ok(path)
        }
        _ => Err(Error::Compression(
            "Archive must contain exactly one file".to_string(),
        )),
    }
}

pub async fn compress_and_encrypt(input_file: &Path, password: &str) -> Result<PathBuf> {
    // An empty password means no encryption; a newline truncates it. Reject both.
    validate_password(password)?;
    ensure_7z_installed().await?;

    let output_path = input_file.with_extension("7z");
    // Write to a temporary file first and rename only after verification:
    // `upload` matches only *.7z and will not transfer a partial file
    let partial_path = input_file.with_extension("7z.partial");
    // `7z a` appends to an existing archive, so remove leftovers from a previous run
    let _ = tokio::fs::remove_file(&partial_path).await;

    // 7z may ask to confirm the password when adding files, so provide two lines
    let password_twice = format!("{password}\n{password}\n");

    let mut cmd = Command::new("7z");
    cmd.arg("a")
        .arg("-t7z")
        .arg("-m0=lzma2")
        .arg("-mhe=on") // Enable header encryption
        .arg("-p") // No value: read the password from stdin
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

    /// BSD users must get their own package command, and it must never be run
    /// automatically, even as root.
    #[test]
    fn test_bsd_install_hints_are_manual() {
        for (name, command) in [
            ("freebsd", "pkg install -y 7-zip"),
            ("openbsd", "doas pkg_add 7zip"),
        ] {
            match plan_7z_install(&OsType::Other(name.to_string()), PrivilegeLevel::Root) {
                InstallAction::ManualInstall { message } => {
                    assert!(message.contains("run the following command"), "{message}");
                    assert!(message.contains(command), "{message}");
                }
                other => panic!("expected ManualInstall for {name}, got {other:?}"),
            }
        }
    }

    /// A system without a known command must not be told to "run" the advice text.
    #[test]
    fn test_unknown_os_has_no_command_prompt() {
        let message = format_manual_install_message(&OsType::Other("netbsd".to_string()));
        assert!(!message.contains("run the following command"), "{message}");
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

    /// Regression test: the old code passed the password through the
    /// `7Z_PASSWORD` environment variable, but the archive was actually plaintext.
    /// This uses an independent 7z command rather than the code under test.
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
            "An empty password must not be able to open the archive"
        );
        assert_eq!(extract(format!("-p{password}")).stdout, b"SECRET");
    }

    /// A child that exits without reading stdin must not hang the caller. The
    /// race only shows up on some systems (FreeBSD), hence the repetitions.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_child_ignoring_stdin_does_not_hang() {
        for _ in 0..200 {
            let run = run_7z(Command::new("true"), "pw\n");
            let finished = tokio::time::timeout(std::time::Duration::from_secs(10), run).await;
            assert!(finished.expect("run_7z hung").unwrap());
        }
    }

    #[tokio::test]
    async fn test_empty_password_rejected() {
        let result = compress_and_encrypt(Path::new("/nonexistent.sql"), "").await;
        assert!(matches!(result, Err(Error::InvalidConfig(_))));
    }

    #[test]
    fn test_validate_password() {
        assert!(validate_password(" pw ").is_ok());
        assert!(validate_password("").is_err());
        assert!(validate_password("a\nb").is_err());
        assert!(validate_password("a\rb").is_err());
    }

    #[test]
    fn test_auto_install_switch() {
        assert!(!auto_install_enabled_value(None));
        assert!(!auto_install_enabled_value(Some("0")));
        assert!(!auto_install_enabled_value(Some("")));
        assert!(auto_install_enabled_value(Some("1")));
        assert!(auto_install_enabled_value(Some("true")));
        assert!(auto_install_enabled_value(Some("YES")));
    }
}
