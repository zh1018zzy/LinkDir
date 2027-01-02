//! Lount 命令行：共享目录、用共享码访问远程文件，以及挂载成本地盘符。

mod i18n;
mod service;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use i18n::{t, tf, translate_backend};
use lount_core::{
    generate_token, AccessSession, Client, Invite, InviteKind, LinkStatus, RemoteShare,
    ShareConfig, ShareInvite, ShareRuntime,
};
use lount_mount::mount_share;
use lount_proto::DEFAULT_PORT;
use tokio::io::{AsyncBufReadExt, BufReader};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "lount", version, about = "个人文件夹共享")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// 共享一个本地目录
    Share {
        /// 要共享的目录
        path: PathBuf,
        /// 监听端口
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
        /// 固定共享码 token；不填则自动生成
        #[arg(long)]
        token: Option<String>,
        /// 从文件读取固定共享码 token（服务模式使用）
        #[arg(long, conflicts_with = "token")]
        token_file: Option<PathBuf>,
        /// 只读共享。对方可以打开，不能修改。
        #[arg(long)]
        read_only: bool,
    },
    /// 列出远程目录
    Ls {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
        #[arg(default_value = "")]
        path: String,
    },
    /// 查看远程路径信息
    Stat {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
        path: String,
    },
    /// 输出远程文件内容
    Cat {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
        path: String,
    },
    /// 下载远程文件
    Get {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
        remote: String,
        local: Option<PathBuf>,
    },
    /// 上传本地文件
    Put {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
        local: PathBuf,
        remote: Option<String>,
    },
    /// 创建远程目录
    Mkdir {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
        path: String,
    },
    /// 删除远程路径到共享端回收站
    Rm {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
        path: String,
    },
    /// 列出共享端回收站
    Trash {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
    },
    /// 把回收站中的一项还原到原来的路径
    Restore {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
        id: String,
    },
    /// 清空共享端回收站
    EmptyTrash {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
    },
    /// 重命名或移动远程路径
    Mv {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
        from: String,
        to: String,
    },
    /// 作为系统服务常驻共享（Linux systemd）
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// 检查是否有新版本
    Update,
    /// 把远程共享挂载成本地盘符
    Mount {
        #[arg(env = "LOUNT_INVITE")]
        invite: String,
        /// Windows 盘符，例如 M:；macOS / Linux 为挂载目录
        #[cfg_attr(windows, arg(default_value = "M:"))]
        #[cfg_attr(not(windows), arg(default_value = "lount"))]
        mountpoint: String,
    },
}

#[derive(Debug, Subcommand)]
enum ServiceAction {
    /// 安装并启动共享服务
    Install {
        /// 要共享的目录
        path: PathBuf,
        /// 监听端口
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
        /// 只读共享。对方可以打开，不能修改。
        #[arg(long)]
        read_only: bool,
        /// 服务名，默认 lount-share
        #[arg(long, default_value = "lount-share")]
        name: String,
        /// 安装为当前用户的 systemd 服务
        #[arg(long, conflicts_with = "system")]
        user: bool,
        /// 安装为系统服务（需要 root）
        #[arg(long)]
        system: bool,
    },
    /// 查看共享服务状态
    Status {
        #[arg(long, default_value = "lount-share")]
        name: String,
        #[arg(long, conflicts_with = "system")]
        user: bool,
        #[arg(long)]
        system: bool,
    },
    /// 停止并移除共享服务
    Uninstall {
        #[arg(long, default_value = "lount-share")]
        name: String,
        #[arg(long, conflicts_with = "system")]
        user: bool,
        #[arg(long)]
        system: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    // 命令行共享本身不需要 WinFsp，但挂载前要能从安装目录找到 DLL。
    lount_mount::prepare_runtime();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env().add_directive("lount=info".parse()?))
        .with_target(false)
        .init();

    match parse_cli().command {
        Command::Share {
            path,
            port,
            token,
            token_file,
            read_only,
        } => share(path, port, token, token_file, read_only).await,
        Command::Ls { invite, path } => {
            let mut client = connect(&invite).await?;
            let entries = client.list(&path).await.map_err(localize_error)?;
            if entries.is_empty() {
                println!("{}", t("cli.emptyDir"));
            }
            for entry in entries {
                let kind = if entry.is_dir { "dir " } else { "file" };
                println!("{kind} {:>10}  {}", entry.size, entry.path);
            }
            Ok(())
        }
        Command::Stat { invite, path } => {
            let mut client = connect(&invite).await?;
            let entry = client.stat(&path).await.map_err(localize_error)?;
            println!("name: {}", entry.name);
            println!("path: {}", entry.path);
            println!("dir:  {}", entry.is_dir);
            println!("size: {}", entry.size);
            Ok(())
        }
        Command::Cat { invite, path } => {
            let mut client = connect(&invite).await?;
            let data = client.read_all(&path).await.map_err(localize_error)?;
            let mut stdout = tokio::io::stdout();
            tokio::io::AsyncWriteExt::write_all(&mut stdout, &data).await?;
            Ok(())
        }
        Command::Get {
            invite,
            remote,
            local,
        } => {
            let mut client = connect(&invite).await?;
            let local = local.unwrap_or_else(|| {
                PathBuf::from(
                    PathBuf::from(&remote)
                        .file_name()
                        .map(|value| value.to_os_string())
                        .unwrap_or_else(|| "download.bin".into()),
                )
            });
            let bytes = client
                .download_to(&remote, &local)
                .await
                .map_err(localize_error)?;
            println!(
                "{}",
                tf(
                    "cli.downloaded",
                    &[
                        ("bytes", &bytes.to_string()),
                        ("path", &local.display().to_string())
                    ]
                )
            );
            Ok(())
        }
        Command::Put {
            invite,
            local,
            remote,
        } => {
            let mut client = connect(&invite).await?;
            let remote = remote.unwrap_or_else(|| {
                local
                    .file_name()
                    .map(|value| value.to_string_lossy().to_string())
                    .unwrap_or_else(|| "upload.bin".into())
            });
            let bytes = client
                .upload_from(&local, &remote)
                .await
                .map_err(localize_error)?;
            println!(
                "{}",
                tf(
                    "cli.uploaded",
                    &[("bytes", &bytes.to_string()), ("path", &remote)]
                )
            );
            Ok(())
        }
        Command::Mkdir { invite, path } => {
            let mut client = connect(&invite).await?;
            client.mkdir(&path).await.map_err(localize_error)?;
            println!("{}", tf("cli.created", &[("path", &path)]));
            Ok(())
        }
        Command::Rm { invite, path } => {
            let mut client = connect(&invite).await?;
            client.unlink(&path).await.map_err(localize_error)?;
            println!("{}", tf("cli.trashed", &[("path", &path)]));
            Ok(())
        }
        Command::Trash { invite } => {
            let mut client = connect(&invite).await?;
            let entries = client.list_trash().await.map_err(localize_error)?;
            if entries.is_empty() {
                println!("{}", t("cli.emptyTrashList"));
            }
            for entry in entries {
                let kind = if entry.is_dir { "dir " } else { "file" };
                println!(
                    "{kind} {:>10}  {}  {}  -> {}",
                    entry.size, entry.id, entry.name, entry.original_path
                );
            }
            Ok(())
        }
        Command::Restore { invite, id } => {
            let mut client = connect(&invite).await?;
            let path = client.restore_trash(&id).await.map_err(localize_error)?;
            println!("{}", tf("cli.restored", &[("path", &path)]));
            Ok(())
        }
        Command::EmptyTrash { invite } => {
            let mut client = connect(&invite).await?;
            client.empty_trash().await.map_err(localize_error)?;
            println!("{}", t("cli.trashEmptied"));
            Ok(())
        }
        Command::Mv { invite, from, to } => {
            let mut client = connect(&invite).await?;
            client.rename(&from, &to).await.map_err(localize_error)?;
            println!("{}", tf("cli.moved", &[("from", &from), ("to", &to)]));
            Ok(())
        }
        Command::Update => check_update().await,
        Command::Service { action } => service::run(action),
        Command::Mount { invite, mountpoint } => mount_remote(&invite, &mountpoint).await,
    }
}

fn parse_cli() -> Cli {
    let mut command = Cli::command();
    localize_cli(&mut command);
    let matches = command.get_matches();
    Cli::from_arg_matches(&matches).unwrap_or_else(|err| err.exit())
}

fn localize_cli(command: &mut clap::Command) {
    *command = command
        .clone()
        .about(t("cli.about"))
        .after_help(t("cli.afterHelp"))
        .mut_subcommand("share", |sub| {
            sub.about(t("cli.share"))
                .mut_arg("path", |arg| arg.help(t("cli.share.path")))
                .mut_arg("port", |arg| arg.help(t("cli.share.port")))
                .mut_arg("token", |arg| arg.help(t("cli.share.token")))
                .mut_arg("token_file", |arg| arg.help(t("cli.share.tokenFile")))
                .mut_arg("read_only", |arg| arg.help(t("cli.share.readOnly")))
        })
        .mut_subcommand("ls", |sub| sub.about(t("cli.ls")))
        .mut_subcommand("stat", |sub| sub.about(t("cli.stat")))
        .mut_subcommand("cat", |sub| sub.about(t("cli.cat")))
        .mut_subcommand("get", |sub| sub.about(t("cli.get")))
        .mut_subcommand("put", |sub| sub.about(t("cli.put")))
        .mut_subcommand("mkdir", |sub| sub.about(t("cli.mkdir")))
        .mut_subcommand("rm", |sub| sub.about(t("cli.rm")))
        .mut_subcommand("trash", |sub| sub.about(t("cli.trash")))
        .mut_subcommand("restore", |sub| sub.about(t("cli.restore")))
        .mut_subcommand("empty-trash", |sub| sub.about(t("cli.emptyTrash")))
        .mut_subcommand("mv", |sub| sub.about(t("cli.mv")))
        .mut_subcommand("service", |sub| {
            sub.about(t("cli.service"))
                .mut_subcommand("install", |sub| {
                    sub.about(t("cli.service.install"))
                        .mut_arg("path", |arg| arg.help(t("cli.service.path")))
                        .mut_arg("port", |arg| arg.help(t("cli.service.port")))
                        .mut_arg("read_only", |arg| arg.help(t("cli.service.readOnly")))
                        .mut_arg("name", |arg| arg.help(t("cli.service.name")))
                        .mut_arg("user", |arg| arg.help(t("cli.service.user")))
                        .mut_arg("system", |arg| arg.help(t("cli.service.system")))
                })
                .mut_subcommand("status", |sub| {
                    sub.about(t("cli.service.status"))
                        .mut_arg("name", |arg| arg.help(t("cli.service.name")))
                        .mut_arg("user", |arg| arg.help(t("cli.service.user")))
                        .mut_arg("system", |arg| arg.help(t("cli.service.system")))
                })
                .mut_subcommand("uninstall", |sub| {
                    sub.about(t("cli.service.uninstall"))
                        .mut_arg("name", |arg| arg.help(t("cli.service.name")))
                        .mut_arg("user", |arg| arg.help(t("cli.service.user")))
                        .mut_arg("system", |arg| arg.help(t("cli.service.system")))
                })
        })
        .mut_subcommand("update", |sub| sub.about(t("cli.update")))
        .mut_subcommand("mount", |sub| {
            sub.about(t("cli.mount"))
                .mut_arg("mountpoint", |arg| arg.help(t("cli.mount.mountpoint")))
        });
}

fn localize_error(err: impl ToString) -> anyhow::Error {
    anyhow::anyhow!(translate_backend(&err.to_string()))
}


fn print_share_invites(details: &[ShareInvite]) {
    let mut secondary: Vec<(&ShareInvite, &str)> = Vec::new();
    for item in details {
        let key = match item.kind {
            InviteKind::Wan => continue,
            InviteKind::Overlay => "cli.inviteOverlay",
            InviteKind::Lan => "cli.inviteLanLabel",
            InviteKind::Virtual => {
                secondary.push((item, "cli.inviteVirtual"));
                continue;
            }
            InviteKind::Local => {
                secondary.push((item, "cli.inviteLocal"));
                continue;
            }
        };
        print_share_invite(item, key);
    }
    if secondary.is_empty() {
        return;
    }
    println!("{}", t("cli.otherInvites"));
    for (item, key) in secondary {
        print_share_invite(item, key);
    }
}

fn print_share_invite(item: &ShareInvite, label_key: &str) {
    let label = t(label_key);
    if item.interface.is_empty() {
        println!("  {label}");
    } else {
        println!("  {label} · {}", item.interface);
    }
    // 共享码单独一行，方便整行复制。
    println!("    {}", item.code);
}

async fn mount_remote(raw: &str, mountpoint: &str) -> Result<()> {
    let invite = Invite::parse(raw).map_err(localize_error)?;
    let share = RemoteShare::connect(invite, 4)
        .await
        .with_context(|| t("cli.connectFailed"))?;
    println!("{}", tf("cli.connected", &[("name", &share.share_name)]));
    print_link(&share.link_status());
    let mountpoint = normalize_mountpoint(mountpoint);
    let share = Arc::new(share);
    let handle = mount_share(Arc::clone(&share), &mountpoint).map_err(localize_error)?;
    println!("{}", tf("cli.mounted", &[("mountpoint", &mountpoint)]));
    println!("{}", t("cli.mountHint"));
    let mut last_link = link_fingerprint(&share.link_status());
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = tokio::time::sleep(Duration::from_secs(2)) => {
                let status = share.link_status();
                let now = link_fingerprint(&status);
                if now != last_link {
                    print_link(&status);
                    last_link = now;
                }
            }
        }
    }
    handle.unmount();
    println!("{}", tf("cli.unmounted", &[("mountpoint", &mountpoint)]));
    Ok(())
}

fn normalize_mountpoint(input: &str) -> String {
    let trimmed = input.trim();
    #[cfg(windows)]
    {
        if trimmed.len() == 1 && trimmed.chars().next().unwrap().is_ascii_alphabetic() {
            return format!("{}:", trimmed.to_ascii_uppercase());
        }
        if trimmed.len() == 2 && trimmed.ends_with(':') {
            return trimmed.to_ascii_uppercase();
        }
    }
    trimmed.to_string()
}

async fn share(
    path: PathBuf,
    port: u16,
    token: Option<String>,
    token_file: Option<PathBuf>,
    read_only: bool,
) -> Result<()> {
    if !path.exists() {
        bail!(
            "{}",
            tf("cli.dirMissing", &[("path", &path.display().to_string())])
        );
    }
    let token = match (token, token_file) {
        (Some(token), _) => token,
        (None, Some(path)) => service::read_token_file(&path)?,
        (None, None) => generate_token(),
    };
    let mut config = ShareConfig::new(path, token, port).map_err(localize_error)?;
    config.writable = !read_only;
    let runtime = ShareRuntime::start(config.clone())
        .await
        .with_context(|| t("cli.shareStartFailed"))?;
    println!(
        "{}",
        tf(
            "cli.shareDir",
            &[("path", &config.root.display().to_string())]
        )
    );
    println!(
        "{}",
        tf(
            "cli.listenPort",
            &[("port", &runtime.tcp_addr().port().to_string())]
        )
    );
    println!(
        "{}",
        if runtime.writable() {
            t("cli.shareWritable")
        } else {
            t("cli.shareReadOnly")
        }
    );
    if runtime.wan_ready() {
        println!("{}", t("cli.wanInvite"));
        if let Some(invite) = runtime.invites().first() {
            println!("  {invite}");
        }
        println!("{}", t("cli.lanInvite"));
    } else {
        println!("{}", t("cli.anyInvite"));
    }
    print_share_invites(runtime.invite_details());
    println!("{}", t("cli.stopShareHint"));
    println!("{}", t("cli.sessionHint"));
    print_sessions(&runtime.sessions());
    let mut last = session_fingerprint(&runtime.sessions());
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdin_open = true;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            line = lines.next_line(), if stdin_open => {
                match line {
                    Ok(Some(line)) => handle_share_command(&runtime, line.trim()),
                    _ => stdin_open = false,
                }
            }
            _ = tokio::time::sleep(Duration::from_secs(2)) => {
                let sessions = runtime.sessions();
                let now = session_fingerprint(&sessions);
                if now != last {
                    print_sessions(&sessions);
                    last = now;
                }
            }
        }
    }
    runtime.stop().await;
    println!("{}", t("cli.shareStopped"));
    Ok(())
}

fn session_fingerprint(sessions: &[AccessSession]) -> String {
    sessions
        .iter()
        .map(|item| {
            format!(
                "{}:{}:{}:{}:{}:{}:{}",
                item.client_id,
                item.kind,
                item.connections,
                item.path,
                item.write_paths.join(","),
                item.lock_paths.join(","),
                item.read_paths.join(",")
            )
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn print_sessions(sessions: &[AccessSession]) {
    if sessions.is_empty() {
        println!("{}", t("cli.sessionsEmpty"));
        return;
    }
    println!(
        "{}",
        tf(
            "cli.sessionsCount",
            &[("count", &sessions.len().to_string())]
        )
    );
    for item in sessions {
        println!(
            "  {}  {}  {}  {}  {}s/{}s  {}  {}  {}",
            short_id(&item.client_id),
            item.kind,
            item.name,
            format_link(&item.path, item.rtt_ms, &item.transport),
            item.connected_secs,
            item.idle_secs,
            if item.write_paths.is_empty() {
                "-".into()
            } else {
                item.write_paths.join(",")
            },
            if item.lock_paths.is_empty() {
                "-".into()
            } else {
                item.lock_paths.join(",")
            },
            if item.read_paths.is_empty() {
                "-".into()
            } else {
                item.read_paths.join(",")
            }
        );
    }
}

fn handle_share_command(runtime: &ShareRuntime, line: &str) {
    if line.is_empty() {
        return;
    }
    if line == "sessions" || line == "s" {
        print_sessions(&runtime.sessions());
        return;
    }
    if let Some(id) = line.strip_prefix("kick ").map(str::trim) {
        if id.is_empty() {
            println!("{}", t("cli.kickNeedId"));
            return;
        }
        let sessions = runtime.sessions();
        let Some(target) = sessions
            .iter()
            .find(|item| item.client_id == id || item.client_id.starts_with(id))
        else {
            println!("{}", t("cli.sessionMissing"));
            return;
        };
        match runtime.kick_session(&target.client_id) {
            Ok(()) => println!(
                "{}",
                tf("cli.kicked", &[("id", &short_id(&target.client_id))])
            ),
            Err(err) => println!("{}", translate_backend(&err.to_string())),
        }
        return;
    }
    println!("{}", t("cli.sessionHint"));
}

fn short_id(client_id: &str) -> String {
    client_id.chars().take(8).collect()
}

fn path_label(path: &str, transport: &str) -> String {
    let value = if path.is_empty() {
        if transport == "wan" {
            "unknown"
        } else {
            "lan"
        }
    } else {
        path
    };
    match value {
        "lan" => t("share.pathLan"),
        "direct" => t("share.pathDirect"),
        "relay" => t("share.pathRelay"),
        "mixed" => t("share.pathMixed"),
        _ => t("share.pathUnknown"),
    }
}

fn format_link(path: &str, rtt_ms: Option<u32>, transport: &str) -> String {
    let mut text = path_label(path, transport);
    if let Some(ms) = rtt_ms {
        text.push_str(" · ");
        text.push_str(&tf("share.rtt", &[("ms", &ms.to_string())]));
    }
    text
}

fn link_fingerprint(status: &LinkStatus) -> String {
    status.path.clone()
}

fn print_link(status: &LinkStatus) {
    eprintln!(
        "{}",
        tf(
            "cli.link",
            &[("path", &format_link(&status.path, status.rtt_ms, ""))]
        )
    );
    if status.is_relay_like() {
        eprintln!("{}", t("share.relayHint"));
    }
}

async fn connect(raw: &str) -> Result<Client> {
    let invite = Invite::parse(raw).map_err(localize_error)?;
    let encoded = invite.encode();
    let client = Client::connect(&invite)
        .await
        .with_context(|| tf("cli.connectInviteFailed", &[("invite", &encoded)]))?;
    print_link(&client.link_status());
    Ok(client)
}

const UPDATE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const UPDATE_REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

async fn check_update() -> Result<()> {
    let current = env!("CARGO_PKG_VERSION");
    let client = reqwest::Client::builder()
        .user_agent(format!("Lount/{current}"))
        .connect_timeout(UPDATE_CONNECT_TIMEOUT)
        .timeout(UPDATE_REQUEST_TIMEOUT)
        .build()?;
    let latest = fetch_latest_version(&client).await?;
    if is_newer_version(current, &latest) {
        println!(
            "{}",
            tf(
                "cli.updateAvailable",
                &[
                    ("current", current),
                    ("latest", latest.trim_start_matches('v'))
                ]
            )
        );
        println!("{}", t("cli.updateDownload"));
    } else {
        println!("{}", tf("cli.updateLatest", &[("current", current)]));
    }
    Ok(())
}

const GITEE_MANIFEST: &str =
    "https://gitee.com/hpclib/Lount/releases/download/latest/latest.json";
const GITHUB_MANIFEST: &str =
    "https://github.com/zh1018zzy/Lount/releases/latest/download/latest.json";

/// 中文环境或 `LOUNT_UPDATE_SOURCE=gitee` 时优先 Gitee，其余优先 GitHub，失败回退另一端。
fn update_manifests() -> [&'static str; 2] {
    let prefer_gitee = match std::env::var("LOUNT_UPDATE_SOURCE") {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "gitee" => true,
            "github" => false,
            _ => i18n::locale().starts_with("zh"),
        },
        Err(_) => i18n::locale().starts_with("zh"),
    };
    if prefer_gitee {
        [GITEE_MANIFEST, GITHUB_MANIFEST]
    } else {
        [GITHUB_MANIFEST, GITEE_MANIFEST]
    }
}

async fn fetch_latest_version(client: &reqwest::Client) -> Result<String> {
    for url in update_manifests() {
        if let Ok(response) = client.get(url).send().await {
            if response.status().is_success() {
                if let Ok(value) = response.json::<serde_json::Value>().await {
                    if let Some(version) = value.get("version").and_then(|item| item.as_str()) {
                        if !version.is_empty() {
                            return Ok(version.to_string());
                        }
                    }
                }
            }
        }
    }
    let value: serde_json::Value = client
        .get("https://api.github.com/repos/zh1018zzy/Lount/releases/latest")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    value
        .get("tag_name")
        .and_then(|item| item.as_str())
        .map(ToOwned::to_owned)
        .context(t("cli.updateFailed"))
}

fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(current), Some(latest)) => latest > current,
        _ => latest.trim_start_matches('v') != current.trim_start_matches('v'),
    }
}

fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let core = raw.trim().trim_start_matches('v');
    let core = core.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    Some((
        parts.next()?.parse().ok()?,
        parts.next().unwrap_or("0").parse().ok()?,
        parts.next().unwrap_or("0").parse().ok()?,
    ))
}
