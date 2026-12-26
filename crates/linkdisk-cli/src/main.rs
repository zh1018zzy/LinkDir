//! LinkDisk 命令行：共享目录、用邀请码访问远程文件，以及挂载成本地盘符。

mod i18n;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use i18n::{t, tf, translate_backend};
use linkdisk_core::{generate_token, Client, Invite, RemoteShare, ShareConfig, ShareRuntime};
use linkdisk_mount::mount_share;
use linkdisk_proto::DEFAULT_PORT;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "linkdisk", version, about = "个人文件共享盘")]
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
        /// 固定邀请码 token；不填则自动生成
        #[arg(long)]
        token: Option<String>,
    },
    /// 列出远程目录
    Ls {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
        #[arg(default_value = "")]
        path: String,
    },
    /// 查看远程路径信息
    Stat {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
        path: String,
    },
    /// 输出远程文件内容
    Cat {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
        path: String,
    },
    /// 下载远程文件
    Get {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
        remote: String,
        local: Option<PathBuf>,
    },
    /// 上传本地文件
    Put {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
        local: PathBuf,
        remote: Option<String>,
    },
    /// 创建远程目录
    Mkdir {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
        path: String,
    },
    /// 删除远程路径到共享端回收站
    Rm {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
        path: String,
    },
    /// 列出共享端回收站
    Trash {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
    },
    /// 把回收站中的一项还原到原来的路径
    Restore {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
        id: String,
    },
    /// 清空共享端回收站
    EmptyTrash {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
    },
    /// 重命名或移动远程路径
    Mv {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
        from: String,
        to: String,
    },
    /// 把远程共享挂载成本地盘符
    Mount {
        #[arg(env = "LINKDISK_INVITE")]
        invite: String,
        /// Windows 盘符，例如 M:；macOS / Linux 为挂载目录
        #[cfg_attr(windows, arg(default_value = "M:"))]
        #[cfg_attr(not(windows), arg(default_value = "linkdisk"))]
        mountpoint: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    // 命令行共享本身不需要 WinFsp，但挂载前要能从安装目录找到 DLL。
    linkdisk_mount::prepare_runtime();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env().add_directive("linkdisk=info".parse()?))
        .with_target(false)
        .init();

    match parse_cli().command {
        Command::Share { path, port, token } => share(path, port, token).await,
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
        .mut_subcommand("mount", |sub| {
            sub.about(t("cli.mount"))
                .mut_arg("mountpoint", |arg| arg.help(t("cli.mount.mountpoint")))
        });
}

fn localize_error(err: impl ToString) -> anyhow::Error {
    anyhow::anyhow!(translate_backend(&err.to_string()))
}

async fn mount_remote(raw: &str, mountpoint: &str) -> Result<()> {
    let invite = Invite::parse(raw).map_err(localize_error)?;
    let share = RemoteShare::connect(invite, 4)
        .await
        .with_context(|| t("cli.connectFailed"))?;
    println!("{}", tf("cli.connected", &[("name", &share.share_name)]));
    let mountpoint = normalize_mountpoint(mountpoint);
    let handle = mount_share(Arc::new(share), &mountpoint).map_err(localize_error)?;
    println!("{}", tf("cli.mounted", &[("mountpoint", &mountpoint)]));
    println!("{}", t("cli.mountHint"));
    tokio::signal::ctrl_c().await?;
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

async fn share(path: PathBuf, port: u16, token: Option<String>) -> Result<()> {
    if !path.exists() {
        bail!(
            "{}",
            tf("cli.dirMissing", &[("path", &path.display().to_string())])
        );
    }
    let token = token.unwrap_or_else(generate_token);
    let config = ShareConfig::new(path, token, port).map_err(localize_error)?;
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
    if runtime.wan_ready() {
        println!("{}", t("cli.wanInvite"));
        if let Some(invite) = runtime.invites().first() {
            println!("  {invite}");
        }
        println!("{}", t("cli.lanInvite"));
        for invite in runtime.invites().iter().skip(1) {
            println!("  {invite}");
        }
    } else {
        println!("{}", t("cli.anyInvite"));
        for invite in runtime.invites() {
            println!("  {invite}");
        }
    }
    println!("{}", t("cli.stopShareHint"));
    tokio::signal::ctrl_c().await?;
    runtime.stop().await;
    println!("{}", t("cli.shareStopped"));
    Ok(())
}

async fn connect(raw: &str) -> Result<Client> {
    let invite = Invite::parse(raw).map_err(localize_error)?;
    let encoded = invite.encode();
    Client::connect(&invite).await.with_context(|| {
        tf("cli.connectInviteFailed", &[("invite", &encoded)])
    })
}
