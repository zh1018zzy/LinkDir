//! 把共享安装为 Linux systemd 服务，开机/注销后仍可常驻。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Result};

use crate::control;
use crate::i18n::{t, tf};
use crate::ServiceAction;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    System,
    User,
}

impl Scope {
    fn label(self) -> String {
        match self {
            Scope::System => t("cli.serviceScopeSystem"),
            Scope::User => t("cli.serviceScopeUser"),
        }
    }
}

struct UnitSpec<'a> {
    scope: Scope,
    program: &'a Path,
    share_dir: &'a Path,
    port: u16,
    read_only: bool,
    token_file: &'a Path,
    control_socket: &'a Path,
}

pub async fn run(action: ServiceAction) -> Result<()> {
    match action {
        ServiceAction::Install {
            path,
            port,
            read_only,
            name,
            user,
            system,
        } => install(path, port, read_only, name, user, system),
        ServiceAction::Status { name, user, system } => status(name, user, system),
        ServiceAction::Uninstall { name, user, system } => uninstall(name, user, system),
        ServiceAction::Sessions { name, user, system } => {
            let socket = control_socket(user, system, &name)?;
            println!("{}", control::request(&socket, "sessions").await?);
            Ok(())
        }
        ServiceAction::Kick {
            id,
            name,
            user,
            system,
        } => {
            let socket = control_socket(user, system, &name)?;
            println!("{}", control::request(&socket, &format!("kick {id}")).await?);
            Ok(())
        }
        ServiceAction::Invites { name, user, system } => {
            let socket = control_socket(user, system, &name)?;
            println!("{}", control::request(&socket, "invites").await?);
            Ok(())
        }
    }
}

/// 解析服务作用域与对应的本机控制 socket 路径。
fn control_socket(user: bool, system: bool, name: &str) -> Result<PathBuf> {
    validate_service_name(name)?;
    control_socket_path(install_scope(user, system)?, name)
}

/// 控制 socket 与令牌、unit 一样按服务名与作用域隔离，权限 0600。
pub(crate) fn control_socket_path(scope: Scope, name: &str) -> Result<PathBuf> {
    let base = match scope {
        Scope::System => PathBuf::from("/run/lount"),
        Scope::User => {
            let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty());
            match runtime {
                Some(dir) => PathBuf::from(dir),
                None => PathBuf::from(format!("/run/user/{}", current_uid())),
            }
            .join("lount")
        }
    };
    Ok(base.join(format!("{name}.sock")))
}

fn require_linux() -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("{}", t("cli.serviceUnsupported"));
    }
    Ok(())
}

fn validate_service_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        && name.chars().next().is_some_and(|ch| ch.is_ascii_alphanumeric())
        && !name.contains("..");
    if !valid {
        bail!("{}", t("cli.serviceNameInvalid"));
    }
    Ok(())
}

fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("{}", t("cli.serviceNoHome")))
}

fn config_base() -> Result<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(xdg));
    }
    Ok(home_dir()?.join(".config"))
}

fn unit_dir(scope: Scope) -> Result<PathBuf> {
    match scope {
        Scope::System => Ok(PathBuf::from("/etc/systemd/system")),
        Scope::User => Ok(config_base()?.join("systemd/user")),
    }
}

fn token_dir(scope: Scope) -> Result<PathBuf> {
    match scope {
        Scope::System => Ok(PathBuf::from("/etc/lount")),
        Scope::User => Ok(config_base()?.join("lount")),
    }
}

fn unit_path(scope: Scope, name: &str) -> Result<PathBuf> {
    Ok(unit_dir(scope)?.join(format!("{name}.service")))
}

fn token_path(scope: Scope, name: &str) -> Result<PathBuf> {
    Ok(token_dir(scope)?.join(format!("{name}.token")))
}

#[cfg(target_os = "linux")]
pub(crate) fn current_uid() -> u32 {
    extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid 没有参数，也不会失败。
    unsafe { geteuid() }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn current_uid() -> u32 {
    0
}

fn is_root() -> bool {
    current_uid() == 0
}

pub(crate) fn install_scope(user: bool, system: bool) -> Result<Scope> {
    if user && system {
        bail!("{}", t("cli.serviceScopeConflict"));
    }
    if user {
        return Ok(Scope::User);
    }
    if system {
        if !is_root() {
            bail!("{}", t("cli.serviceNeedRoot"));
        }
        return Ok(Scope::System);
    }
    if is_root() {
        Ok(Scope::System)
    } else {
        Ok(Scope::User)
    }
}

fn resolve_existing_scope(user: bool, system: bool, name: &str) -> Result<(Scope, PathBuf)> {
    if user && system {
        bail!("{}", t("cli.serviceScopeConflict"));
    }
    if user {
        let path = unit_path(Scope::User, name)?;
        if !path.exists() {
            bail!(
                "{}",
                tf("cli.serviceNotInstalled", &[("name", name), ("paths", &path.display().to_string())])
            );
        }
        return Ok((Scope::User, path));
    }
    if system {
        let path = unit_path(Scope::System, name)?;
        if !path.exists() {
            bail!(
                "{}",
                tf("cli.serviceNotInstalled", &[("name", name), ("paths", &path.display().to_string())])
            );
        }
        return Ok((Scope::System, path));
    }
    let system_path = unit_path(Scope::System, name)?;
    if system_path.exists() {
        return Ok((Scope::System, system_path));
    }
    let user_path = unit_path(Scope::User, name)?;
    if user_path.exists() {
        return Ok((Scope::User, user_path));
    }
    let paths = format!("{} / {}", system_path.display(), user_path.display());
    bail!(
        "{}",
        tf("cli.serviceNotInstalled", &[("name", name), ("paths", &paths)])
    )
}

/// systemd ExecStart 参数转义：必要时加双引号，并转义 % / 反斜杠 / 双引号。
fn escape_exec_arg(value: &str) -> String {
    let escaped = value.replace('%', "%%");
    let needs_quote = escaped.is_empty()
        || escaped
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '"' | '\'' | '\\' | ';'));
    if !needs_quote {
        return escaped;
    }
    let mut out = String::with_capacity(escaped.len() + 2);
    out.push('"');
    for ch in escaped.chars() {
        if matches!(ch, '\\' | '"') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn render_unit(spec: &UnitSpec<'_>) -> String {
    let wanted_by = match spec.scope {
        Scope::System => "multi-user.target",
        Scope::User => "default.target",
    };
    let mut args = vec![
        spec.program.to_string_lossy().to_string(),
        "share".to_string(),
        spec.share_dir.to_string_lossy().to_string(),
        "--port".to_string(),
        spec.port.to_string(),
        "--token-file".to_string(),
        spec.token_file.to_string_lossy().to_string(),
        "--control-socket".to_string(),
        spec.control_socket.to_string_lossy().to_string(),
    ];
    if spec.read_only {
        args.push("--read-only".to_string());
    }
    let exec_start = args
        .iter()
        .map(|arg| escape_exec_arg(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let description = format!("Lount share ({})", spec.share_dir.display())
        .replace('%', "%%")
        .replace(['\n', '\r'], " ");
    format!(
        "[Unit]\n\
Description={description}\n\
Wants=network-online.target\n\
After=network-online.target\n\
\n\
[Service]\n\
Type=simple\n\
ExecStart={exec_start}\n\
Restart=on-failure\n\
RestartSec=5\n\
NoNewPrivileges=true\n\
\n\
[Install]\n\
WantedBy={wanted_by}\n"
    )
}

pub(crate) fn read_token_file(path: &Path) -> Result<String> {
    let path_text = path.display().to_string();
    let raw = fs::read_to_string(path)
        .map_err(|err| anyhow::anyhow!("{}", tf("cli.tokenFileReadFailed", &[("path", &path_text), ("detail", &err.to_string())])))?;
    let token = raw.trim().to_string();
    if token.is_empty() {
        bail!("{}", tf("cli.tokenFileEmpty", &[("path", &path_text)]));
    }
    if token.contains('#') || token.chars().any(|ch| ch.is_whitespace()) {
        bail!("{}", tf("cli.tokenFileInvalid", &[("path", &path_text)]));
    }
    Ok(token)
}

fn ensure_token_file(path: &Path) -> Result<()> {
    let path_text = path.display().to_string();
    if let Ok(existing) = fs::read_to_string(path) {
        if !existing.trim().is_empty() {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            anyhow::anyhow!(
                "{}",
                tf("cli.serviceTokenWriteFailed", &[("path", &path_text), ("detail", &err.to_string())])
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let token = lount_core::generate_token();
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|err| {
                anyhow::anyhow!(
                    "{}",
                    tf("cli.serviceTokenWriteFailed", &[("path", &path_text), ("detail", &err.to_string())])
                )
            })?;
        file.write_all(token.as_bytes()).map_err(|err| {
            anyhow::anyhow!(
                "{}",
                tf("cli.serviceTokenWriteFailed", &[("path", &path_text), ("detail", &err.to_string())])
            )
        })?;
    }
    #[cfg(not(unix))]
    {
        fs::write(path, token).map_err(|err| {
            anyhow::anyhow!(
                "{}",
                tf("cli.serviceTokenWriteFailed", &[("path", &path_text), ("detail", &err.to_string())])
            )
        })?;
    }
    Ok(())
}

fn format_command(scope: Scope, args: &[&str]) -> String {
    let mut parts = vec!["systemctl".to_string()];
    if scope == Scope::User {
        parts.push("--user".to_string());
    }
    parts.extend(args.iter().map(|arg| (*arg).to_string()));
    parts.join(" ")
}

/// 用户级 systemd 依赖 user bus；在 su / 无 linger 的 SSH 会话里常见缺失。
fn check_user_bus(scope: Scope) -> Result<()> {
    if scope != Scope::User {
        return Ok(());
    }
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty());
    let bus_ok = runtime_dir
        .as_ref()
        .is_some_and(|dir| Path::new(dir).join("bus").exists());
    if !bus_ok {
        bail!("{}", t("cli.serviceUserBusMissing"));
    }
    Ok(())
}

fn user_bus_hint(scope: Scope) -> String {
    if scope == Scope::User {
        format!("\n{}", t("cli.serviceUserBusHint"))
    } else {
        String::new()
    }
}

fn run_systemctl(scope: Scope, args: &[&str]) -> Result<()> {
    let command_text = format_command(scope, args);
    let mut command = Command::new("systemctl");
    if scope == Scope::User {
        command.arg("--user");
    }
    let status = command
        .args(args)
        .stdin(Stdio::null())
        .status()
        .map_err(|err| {
            anyhow::anyhow!(
                "{}{}",
                tf(
                    "cli.serviceCommandSpawnFailed",
                    &[("command", &command_text), ("detail", &err.to_string())]
                ),
                user_bus_hint(scope)
            )
        })?;
    if !status.success() {
        bail!(
            "{}{}",
            tf(
                "cli.serviceCommandFailed",
                &[
                    ("command", &command_text),
                    ("code", &status.code().unwrap_or(-1).to_string())
                ]
            ),
            user_bus_hint(scope)
        );
    }
    Ok(())
}

/// systemd 调用失败时回滚刚写入的 unit 与 token，避免留下半安装状态。
fn activate_unit(
    scope: Scope,
    unit_name: &str,
    unit: &Path,
    token_file: &Path,
    control_socket: &Path,
    token_existed: bool,
) -> Result<()> {
    let result = (|| -> Result<()> {
        run_systemctl(scope, &["daemon-reload"])?;
        run_systemctl(scope, &["enable", unit_name])?;
        run_systemctl(scope, &["restart", unit_name])?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(unit);
        control::cleanup(control_socket);
        if !token_existed {
            let _ = fs::remove_file(token_file);
        }
    }
    result
}

fn log_hint(scope: Scope, name: &str) -> String {
    let unit = format!("{name}.service");
    match scope {
        Scope::System => tf("cli.serviceLogHintSystem", &[("unit", &unit)]),
        Scope::User => tf("cli.serviceLogHintUser", &[("unit", &unit)]),
    }
}

fn install(
    path: PathBuf,
    port: u16,
    read_only: bool,
    name: String,
    user: bool,
    system: bool,
) -> Result<()> {
    require_linux()?;
    validate_service_name(&name)?;
    if port == 0 {
        bail!("{}", t("cli.servicePortInvalid"));
    }
    let scope = install_scope(user, system)?;
    if scope == Scope::System && !is_root() {
        bail!("{}", t("cli.serviceNeedRoot"));
    }
    check_user_bus(scope)?;
    let share_dir = fs::canonicalize(&path).map_err(|_| {
        anyhow::anyhow!(
            "{}",
            tf("cli.serviceShareDirInvalid", &[("path", &path.display().to_string())])
        )
    })?;
    if !share_dir.is_dir() {
        bail!(
            "{}",
            tf("cli.serviceShareDirInvalid", &[("path", &share_dir.display().to_string())])
        );
    }
    let program = std::env::current_exe().map_err(|err| {
        anyhow::anyhow!("{}", tf("cli.serviceBinaryFailed", &[("detail", &err.to_string())]))
    })?;
    let unit = unit_path(scope, &name)?;
    let token_file = token_path(scope, &name)?;
    let control_socket = control_socket_path(scope, &name)?;
    let token_existed = token_file.exists();
    ensure_token_file(&token_file)?;

    let spec = UnitSpec {
        scope,
        program: &program,
        share_dir: &share_dir,
        port,
        read_only,
        token_file: &token_file,
        control_socket: &control_socket,
    };
    if let Some(parent) = unit.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            anyhow::anyhow!(
                "{}",
                tf("cli.serviceWriteUnitFailed", &[("path", &unit.display().to_string()), ("detail", &err.to_string())])
            )
        })?;
    }
    fs::write(&unit, render_unit(&spec)).map_err(|err| {
        anyhow::anyhow!(
            "{}",
            tf("cli.serviceWriteUnitFailed", &[("path", &unit.display().to_string()), ("detail", &err.to_string())])
        )
    })?;
    let unit_name = format!("{name}.service");
    activate_unit(
        scope,
        &unit_name,
        &unit,
        &token_file,
        &control_socket,
        token_existed,
    )?;

    println!(
        "{}",
        tf("cli.serviceInstalled", &[("name", &name), ("scope", &scope.label())])
    );
    println!(
        "{}",
        tf("cli.serviceUnitPath", &[("path", &unit.display().to_string())])
    );
    println!(
        "{}",
        tf("cli.serviceTokenPath", &[("path", &token_file.display().to_string())])
    );
    println!("{}", log_hint(scope, &name));
    if scope == Scope::User {
        let user_name = std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .unwrap_or_else(|_| "<user>".into());
        println!("{}", tf("cli.serviceLingerHint", &[("user", &user_name)]));
    }
    Ok(())
}

fn status(name: String, user: bool, system: bool) -> Result<()> {
    require_linux()?;
    validate_service_name(&name)?;
    let (scope, unit) = resolve_existing_scope(user, system, &name)?;
    println!(
        "{}",
        tf("cli.serviceUnitPath", &[("path", &unit.display().to_string())])
    );
    let unit_name = format!("{name}.service");
    let mut command = Command::new("systemctl");
    if scope == Scope::User {
        command.arg("--user");
    }
    let args = ["status", unit_name.as_str(), "--no-pager", "-l"];
    let command_text = format_command(scope, &args);
    command
        .args(args)
        .stdin(Stdio::null())
        .status()
        .map_err(|err| {
            anyhow::anyhow!(
                "{}",
                tf(
                    "cli.serviceCommandSpawnFailed",
                    &[("command", &command_text), ("detail", &err.to_string())]
                )
            )
        })?;
    println!("{}", log_hint(scope, &name));
    Ok(())
}

fn uninstall(name: String, user: bool, system: bool) -> Result<()> {
    require_linux()?;
    validate_service_name(&name)?;
    let (scope, unit) = resolve_existing_scope(user, system, &name)?;
    let token_file = token_path(scope, &name)?;
    let control_socket = control_socket_path(scope, &name)?;
    let unit_name = format!("{name}.service");
    if let Err(err) = run_systemctl(scope, &["disable", "--now", &unit_name]) {
        eprintln!(
            "{}",
            tf("cli.serviceDisableWarn", &[("detail", &err.to_string())])
        );
    }
    if unit.exists() {
        fs::remove_file(&unit).map_err(|err| {
            anyhow::anyhow!(
                "{}",
                tf("cli.serviceRemoveUnitFailed", &[("path", &unit.display().to_string()), ("detail", &err.to_string())])
            )
        })?;
    }
    if token_file.exists() {
        let _ = fs::remove_file(&token_file);
        if let Some(parent) = token_file.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
    control::cleanup(&control_socket);
    if let Err(err) = run_systemctl(scope, &["daemon-reload"]) {
        eprintln!(
            "{}",
            tf("cli.serviceReloadWarn", &[("detail", &err.to_string())])
        );
    }
    println!(
        "{}",
        tf("cli.serviceUninstalled", &[("name", &name), ("scope", &scope.label())])
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("lount-service-{tag}-{stamp}"))
    }

    #[test]
    fn service_name_validation() {
        assert!(validate_service_name("lount-share").is_ok());
        assert!(validate_service_name("my_share.1").is_ok());
        assert!(validate_service_name("").is_err());
        assert!(validate_service_name("../evil").is_err());
        assert!(validate_service_name("has space").is_err());
        assert!(validate_service_name("-bad").is_err());
    }

    #[test]
    fn exec_arg_escaping() {
        assert_eq!(escape_exec_arg("/usr/bin/lount"), "/usr/bin/lount");
        assert_eq!(escape_exec_arg("/srv/My Share"), "\"/srv/My Share\"");
        assert_eq!(escape_exec_arg("/srv/100%"), "/srv/100%%");
        assert_eq!(
            escape_exec_arg("/srv/a\"b"),
            "\"/srv/a\\\"b\""
        );
    }

    #[test]
    fn renders_system_and_user_units() {
        let program = Path::new("/usr/local/bin/lount");
        let dir = Path::new("/srv/My Share");
        let token = Path::new("/etc/lount/lount-share.token");
        let socket = Path::new("/run/lount/lount-share.sock");
        let system = render_unit(&UnitSpec {
            scope: Scope::System,
            program,
            share_dir: dir,
            port: 17420,
            read_only: true,
            token_file: token,
            control_socket: socket,
        });
        assert!(system.contains("WantedBy=multi-user.target"));
        assert!(system.contains("ExecStart=/usr/local/bin/lount share \"/srv/My Share\" --port 17420 --token-file /etc/lount/lount-share.token --control-socket /run/lount/lount-share.sock --read-only"));
        assert!(system.contains("Restart=on-failure"));
        assert!(system.contains("NoNewPrivileges=true"));

        let user_socket = Path::new("/run/user/1000/lount/lount-share.sock");
        let user = render_unit(&UnitSpec {
            scope: Scope::User,
            program,
            share_dir: Path::new("/home/me/share"),
            port: 17421,
            read_only: false,
            token_file: Path::new("/home/me/.config/lount/lount-share.token"),
            control_socket: user_socket,
        });
        assert!(user.contains("WantedBy=default.target"));
        assert!(user.contains("ExecStart=/usr/local/bin/lount share /home/me/share --port 17421 --token-file /home/me/.config/lount/lount-share.token --control-socket /run/user/1000/lount/lount-share.sock"));
        assert!(!user.contains("--read-only"));
    }

    #[test]
    fn control_socket_paths_are_scoped() {
        let system = control_socket_path(Scope::System, "lount-share").unwrap();
        assert_eq!(system, PathBuf::from("/run/lount/lount-share.sock"));
        let user = control_socket_path(Scope::User, "my-share").unwrap();
        assert_eq!(user.file_name().and_then(|v| v.to_str()), Some("my-share.sock"));
        assert_eq!(
            user.parent().and_then(|v| v.file_name()).and_then(|v| v.to_str()),
            Some("lount")
        );
    }

    #[test]
    fn token_file_is_created_once_and_reused() {
        let root = temp_path("token");
        let path = root.join("lount-share.token");
        ensure_token_file(&path).unwrap();
        let first = read_token_file(&path).unwrap();
        assert_eq!(first.len(), 32);
        ensure_token_file(&path).unwrap();
        let second = read_token_file(&path).unwrap();
        assert_eq!(first, second);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn user_bus_hints_are_localized() {
        assert!(check_user_bus(Scope::System).is_ok());
        assert!(t("cli.serviceUserBusMissing").contains("XDG_RUNTIME_DIR"));
        assert!(user_bus_hint(Scope::User).contains("loginctl enable-linger"));
        assert!(user_bus_hint(Scope::System).is_empty());
    }

    #[test]
    fn token_file_errors() {
        let root = temp_path("empty-token");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("empty.token");
        fs::write(&path, "  \n").unwrap();
        assert!(read_token_file(&path).is_err());
        fs::write(&path, "bad token").unwrap();
        assert!(read_token_file(&path).is_err());
        fs::write(&path, "good-token\n").unwrap();
        assert_eq!(read_token_file(&path).unwrap(), "good-token");
        let _ = fs::remove_dir_all(&root);
    }
}
