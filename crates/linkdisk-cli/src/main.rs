//! LinkDisk 命令行：共享目录、用邀请码访问远程文件，以及挂载成本地盘符。

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use linkdisk_core::{generate_token, Client, Invite, RemoteShare, ShareConfig, ShareRuntime};
use linkdisk_mount::mount_share;
use linkdisk_proto::DEFAULT_PORT;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "linkdisk",
    version,
    about = "个人文件共享盘",
    after_help = "\
LinkDisk 使用 Apache-2.0。
Windows 挂载使用 WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos
https://github.com/winfsp/winfsp
Windows 版本还链接了 LGPL-3.0 的 winfsp Rust 绑定：https://github.com/SnowflakePowered/winfsp-rs
第三方声明见 THIRD_PARTY_NOTICES.md。"
)]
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

    match Cli::parse().command {
        Command::Share { path, port, token } => share(path, port, token).await,
        Command::Ls { invite, path } => {
            let mut client = connect(&invite).await?;
            let entries = client.list(&path).await?;
            if entries.is_empty() {
                println!("(空目录)");
            }
            for entry in entries {
                let kind = if entry.is_dir { "dir " } else { "file" };
                println!("{kind} {:>10}  {}", entry.size, entry.path);
            }
            Ok(())
        }
        Command::Stat { invite, path } => {
            let mut client = connect(&invite).await?;
            let entry = client.stat(&path).await?;
            println!("name: {}", entry.name);
            println!("path: {}", entry.path);
            println!("dir:  {}", entry.is_dir);
            println!("size: {}", entry.size);
            Ok(())
        }
        Command::Cat { invite, path } => {
            let mut client = connect(&invite).await?;
            let data = client.read_all(&path).await?;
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
            let bytes = client.download_to(&remote, &local).await?;
            println!("已下载 {bytes} 字节 -> {}", local.display());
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
            let bytes = client.upload_from(&local, &remote).await?;
            println!("已上传 {bytes} 字节 -> {remote}");
            Ok(())
        }
        Command::Mkdir { invite, path } => {
            let mut client = connect(&invite).await?;
            client.mkdir(&path).await?;
            println!("已创建 {path}");
            Ok(())
        }
        Command::Rm { invite, path } => {
            let mut client = connect(&invite).await?;
            client.unlink(&path).await?;
            println!("已移到共享端回收站: {path}");
            Ok(())
        }
        Command::Trash { invite } => {
            let mut client = connect(&invite).await?;
            let entries = client.list_trash().await?;
            if entries.is_empty() {
                println!("(回收站是空的)");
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
            let path = client.restore_trash(&id).await?;
            println!("已还原到 {path}");
            Ok(())
        }
        Command::EmptyTrash { invite } => {
            let mut client = connect(&invite).await?;
            client.empty_trash().await?;
            println!("已清空共享端回收站。");
            Ok(())
        }
        Command::Mv { invite, from, to } => {
            let mut client = connect(&invite).await?;
            client.rename(&from, &to).await?;
            println!("已移动 {from} -> {to}");
            Ok(())
        }
        Command::Mount { invite, mountpoint } => mount_remote(&invite, &mountpoint).await,
    }
}

async fn mount_remote(raw: &str, mountpoint: &str) -> Result<()> {
    let invite = Invite::parse(raw)?;
    let share = RemoteShare::connect(invite, 4)
        .await
        .context("无法连接共享端")?;
    println!("已连接共享: {}", share.share_name);
    let mountpoint = normalize_mountpoint(mountpoint);
    let handle = mount_share(Arc::new(share), &mountpoint)
        .map_err(|err| anyhow::anyhow!(err.to_string()))?;
    println!("已挂载到 {mountpoint}");
    println!("现在可以像本地目录一样打开它。按 Ctrl+C 卸载。");
    tokio::signal::ctrl_c().await?;
    handle.unmount();
    println!("已卸载 {mountpoint}");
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
        bail!("目录不存在: {}", path.display());
    }
    let token = token.unwrap_or_else(generate_token);
    let config = ShareConfig::new(path, token, port)?;
    let runtime = ShareRuntime::start(config.clone())
        .await
        .context("无法启动共享")?;
    println!("共享目录: {}", config.root.display());
    println!("监听端口: {}", runtime.tcp_addr().port());
    if runtime.wan_ready() {
        println!("跨网络邀请码（加密，可发给其他网络的设备）：");
        if let Some(invite) = runtime.invites().first() {
            println!("  {invite}");
        }
        println!("局域网邀请码：");
        for invite in runtime.invites().iter().skip(1) {
            println!("  {invite}");
        }
    } else {
        println!("其他设备请使用下面任一邀请码：");
        for invite in runtime.invites() {
            println!("  {invite}");
        }
    }
    println!("按 Ctrl+C 停止共享。");
    tokio::signal::ctrl_c().await?;
    runtime.stop().await;
    println!("已停止共享。");
    Ok(())
}

async fn connect(raw: &str) -> Result<Client> {
    let invite = Invite::parse(raw)?;
    Client::connect(&invite)
        .await
        .with_context(|| format!("无法连接 {}", invite.encode()))
}
