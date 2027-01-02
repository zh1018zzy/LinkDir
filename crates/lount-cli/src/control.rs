//! 服务模式的本机控制通道：systemd 后台运行没有 stdin，改用 Unix socket 查询会话、踢人、查看共享码。
//!
//! 协议是一行纯文本命令 + 纯文本响应，权限完全由 socket 文件（0600）与目录（0700）保证，
//! 不开放到网络，也不需要额外令牌。

use lount_core::{AccessSession, ShareInvite, ShareRuntime};

use crate::i18n::{t, tf, translate_backend};

/// 把一行 stdin/控制命令转成输出文本（不含结尾换行），两处行为保持一致。
pub fn execute_command(runtime: &ShareRuntime, line: &str) -> String {
    let line = line.trim();
    if line.is_empty() {
        return String::new();
    }
    if line == "sessions" || line == "s" {
        return format_sessions(&runtime.sessions());
    }
    if line == "invites" || line == "i" {
        return format_invites(runtime.wan_ready(), runtime.invite_details());
    }
    if line == "kick" || line.starts_with("kick ") {
        let id = line.strip_prefix("kick").unwrap_or("").trim();
        if id.is_empty() {
            return t("cli.kickNeedId");
        }
        let sessions = runtime.sessions();
        let Some(target) = sessions
            .iter()
            .find(|item| item.client_id == id || item.client_id.starts_with(id))
        else {
            return t("cli.sessionMissing");
        };
        return match runtime.kick_session(&target.client_id) {
            Ok(()) => tf("cli.kicked", &[("id", &short_id(&target.client_id))]),
            Err(err) => translate_backend(&err.to_string()),
        };
    }
    t("cli.sessionHint")
}

fn short_id(client_id: &str) -> String {
    client_id.chars().take(8).collect()
}

pub fn format_sessions(sessions: &[AccessSession]) -> String {
    let mut lines = Vec::new();
    if sessions.is_empty() {
        lines.push(t("cli.sessionsEmpty"));
        return lines.join("\n");
    }
    lines.push(tf(
        "cli.sessionsCount",
        &[("count", &sessions.len().to_string())],
    ));
    for item in sessions {
        lines.push(format!(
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
        ));
    }
    lines.join("\n")
}

pub fn format_invites(wan_ready: bool, details: &[ShareInvite]) -> String {
    let mut lines = Vec::new();
    if wan_ready {
        lines.push(t("cli.wanInvite"));
        if let Some(invite) = details.iter().find(|item| item.code.starts_with("iroh:")) {
            lines.push(format!("  {}", invite.code));
        }
        lines.push(t("cli.lanInvite"));
    } else {
        lines.push(t("cli.anyInvite"));
    }
    let mut secondary: Vec<(&ShareInvite, &str)> = Vec::new();
    for item in details {
        let key = match item.kind {
            lount_core::InviteKind::Wan => continue,
            lount_core::InviteKind::Overlay => "cli.inviteOverlay",
            lount_core::InviteKind::Lan => "cli.inviteLanLabel",
            lount_core::InviteKind::Virtual => {
                secondary.push((item, "cli.inviteVirtual"));
                continue;
            }
            lount_core::InviteKind::Local => {
                secondary.push((item, "cli.inviteLocal"));
                continue;
            }
        };
        format_invite_line(&mut lines, item, key);
    }
    if !secondary.is_empty() {
        lines.push(t("cli.otherInvites"));
        for (item, key) in secondary {
            format_invite_line(&mut lines, item, key);
        }
    }
    lines.join("\n")
}

fn format_invite_line(lines: &mut Vec<String>, item: &ShareInvite, label_key: &str) {
    let label = t(label_key);
    if item.interface.is_empty() {
        lines.push(format!("  {label}"));
    } else {
        lines.push(format!("  {label} · {}", item.interface));
    }
    lines.push(format!("    {}", item.code));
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

pub fn format_link(path: &str, rtt_ms: Option<u32>, transport: &str) -> String {
    let mut text = path_label(path, transport);
    if let Some(ms) = rtt_ms {
        text.push_str(" · ");
        text.push_str(&tf("share.rtt", &[("ms", &ms.to_string())]));
    }
    text
}

#[cfg(unix)]
const MAX_COMMAND_BYTES: usize = 4096;

#[cfg(unix)]
mod unix {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use anyhow::{bail, Context, Result};
    use lount_core::ShareRuntime;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};

    use super::{execute_command, MAX_COMMAND_BYTES};
    use crate::i18n::tf;

    struct SocketGuard(PathBuf);

    impl Drop for SocketGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    pub async fn serve(runtime: Arc<ShareRuntime>, path: PathBuf) -> Result<()> {
        let text = path.display().to_string();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                tf(
                    "cli.controlDirFailed",
                    &[("path", &parent.display().to_string())],
                )
            })?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
        if path.exists() {
            if UnixStream::connect(&path).await.is_ok() {
                bail!("{}", tf("cli.controlAlreadyRunning", &[("path", &text)]));
            }
            let _ = fs::remove_file(&path);
        }
        let listener = UnixListener::bind(&path)
            .with_context(|| tf("cli.controlBindFailed", &[("path", &text)]))?;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        let _guard = SocketGuard(path);
        loop {
            let (stream, _) = listener.accept().await?;
            let runtime = Arc::clone(&runtime);
            tokio::spawn(async move {
                let _ = handle_connection(stream, runtime).await;
            });
        }
    }

    async fn handle_connection(stream: UnixStream, runtime: Arc<ShareRuntime>) -> Result<()> {
        let mut reader = BufReader::new(stream.take(MAX_COMMAND_BYTES as u64));
        let mut line = String::new();
        // 半开连接（只连接不发送换行也不关闭写端）不能长期占用服务端任务。
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            reader.read_line(&mut line),
        )
        .await
        .context("control command timed out")??;
        if read == 0 {
            return Ok(());
        }
        let reply = execute_command(&runtime, &line);
        let mut stream = reader.into_inner().into_inner();
        stream.write_all(reply.as_bytes()).await?;
        stream.write_all(b"\n").await?;
        stream.shutdown().await?;
        Ok(())
    }

    pub async fn request(path: &Path, command: &str) -> Result<String> {
        let text = path.display().to_string();
        // 服务刚重启时跨网节点就绪需要几秒，控制 socket 稍后才监听；短暂重试避免误报。
        let mut stream = None;
        for _ in 0..30 {
            match UnixStream::connect(path).await {
                Ok(connected) => {
                    stream = Some(connected);
                    break;
                }
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
            }
        }
        let mut stream =
            stream.with_context(|| tf("cli.controlUnavailable", &[("path", &text)]))?;
        stream.write_all(format!("{command}\n").as_bytes()).await?;
        let mut output = Vec::new();
        stream.read_to_end(&mut output).await?;
        Ok(String::from_utf8_lossy(&output)
            .trim_end_matches('\n')
            .to_string())
    }

    pub fn cleanup(path: &Path) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(unix)]
pub use unix::{cleanup, request, serve};

#[cfg(not(unix))]
pub async fn serve(
    _runtime: std::sync::Arc<ShareRuntime>,
    _path: std::path::PathBuf,
) -> anyhow::Result<()> {
    anyhow::bail!("{}", t("cli.serviceUnsupported"))
}

#[cfg(not(unix))]
pub async fn request(_path: &std::path::Path, _command: &str) -> anyhow::Result<String> {
    anyhow::bail!("{}", t("cli.serviceUnsupported"))
}

#[cfg(not(unix))]
pub fn cleanup(_path: &std::path::Path) {}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use lount_core::{ShareConfig, ShareRuntime};

    use super::*;

    static CASE_ID: AtomicU64 = AtomicU64::new(0);

    async fn test_runtime() -> Arc<ShareRuntime> {
        let root = std::env::temp_dir().join(format!(
            "lount-ctrl-cmd-{}-{}",
            std::process::id(),
            CASE_ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let mut config = ShareConfig::new(root.clone(), "ctrl-test-token".into(), 0).unwrap();
        config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        Arc::new(ShareRuntime::start(config).await.unwrap())
    }

    #[test]
    fn session_format_is_empty_safe() {
        assert_eq!(format_sessions(&[]), t("cli.sessionsEmpty"));
    }

    #[test]
    fn invite_format_handles_empty() {
        let text = format_invites(false, &[]);
        assert_eq!(text, t("cli.anyInvite"));
    }

    #[tokio::test]
    async fn malformed_commands_return_expected_hints() {
        let runtime = test_runtime().await;
        assert_eq!(execute_command(&runtime, ""), "");
        assert_eq!(execute_command(&runtime, "  \t  \n"), "");

        assert_eq!(execute_command(&runtime, "bogus"), t("cli.sessionHint"));
        assert_eq!(execute_command(&runtime, "SESSIONS"), t("cli.sessionHint"));
        assert_eq!(execute_command(&runtime, "kickback"), t("cli.sessionHint"));
        assert_eq!(execute_command(&runtime, "kick\0bad"), t("cli.sessionHint"));
        assert_eq!(
            execute_command(&runtime, "sessions\nkick deadbeef"),
            t("cli.sessionHint")
        );

        assert_eq!(execute_command(&runtime, "kick"), t("cli.kickNeedId"));
        assert_eq!(execute_command(&runtime, "kick   "), t("cli.kickNeedId"));
        assert_eq!(
            execute_command(&runtime, "kick deadbeef"),
            t("cli.sessionMissing")
        );

        assert_eq!(execute_command(&runtime, "s"), t("cli.sessionsEmpty"));
        assert_eq!(
            execute_command(&runtime, "i"),
            format_invites(runtime.wan_ready(), runtime.invite_details())
        );
        assert_eq!(
            execute_command(&runtime, &"x".repeat(8192)),
            t("cli.sessionHint")
        );
        runtime.stop().await;
    }

    #[cfg(unix)]
    mod unix_socket {
        use std::os::unix::fs::PermissionsExt;
        use std::path::{Path, PathBuf};
        use std::sync::atomic::Ordering;
        use std::sync::Arc;
        use std::time::Duration;

        use lount_core::ShareRuntime;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixStream;

        use super::{cleanup, request, serve, t, test_runtime, CASE_ID, MAX_COMMAND_BYTES};

        async fn spawn_server(runtime: Arc<ShareRuntime>) -> (PathBuf, tokio::task::JoinHandle<()>) {
            let dir = std::env::temp_dir().join(format!(
                "lount-ctrl-sock-{}-{}",
                std::process::id(),
                CASE_ID.fetch_add(1, Ordering::Relaxed)
            ));
            let path = dir.join("control.sock");
            let server_path = path.clone();
            let task = tokio::spawn(async move {
                let _ = serve(runtime, server_path).await;
            });
            for _ in 0..50 {
                if UnixStream::connect(&path).await.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            (path, task)
        }

        /// 超长命令会被服务端在 4096 字节处截断并关闭连接；部分平台（macOS）
        /// 会在客户端写完前就返回 BrokenPipe，测试里视为预期行为。
        async fn write_ignoring_broken_pipe(stream: &mut UnixStream, bytes: &[u8]) {
            match stream.write_all(bytes).await {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => {}
                Err(err) => panic!("unexpected write error: {err}"),
            }
        }

        async fn send_raw(path: &Path, bytes: &[u8]) -> Vec<u8> {
            let mut stream = UnixStream::connect(path).await.unwrap();
            if !bytes.is_empty() {
                write_ignoring_broken_pipe(&mut stream, bytes).await;
            }
            let mut out = Vec::new();
            let _ = stream.read_to_end(&mut out).await;
            out
        }

        async fn send_closed(path: &Path, bytes: &[u8]) -> Vec<u8> {
            let mut stream = UnixStream::connect(path).await.unwrap();
            if !bytes.is_empty() {
                write_ignoring_broken_pipe(&mut stream, bytes).await;
            }
            let _ = stream.shutdown().await;
            let mut out = Vec::new();
            let _ = stream.read_to_end(&mut out).await;
            out
        }

        fn stop_server(path: &Path, task: tokio::task::JoinHandle<()>) {
            task.abort();
            cleanup(path);
            let _ = std::fs::remove_dir(path.parent().unwrap());
        }

        #[tokio::test]
        async fn oversized_and_multiline_commands_are_bounded() {
            let runtime = test_runtime().await;
            let (path, task) = spawn_server(Arc::clone(&runtime)).await;

            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            let dir_mode =
                std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);

            let big = "x".repeat(MAX_COMMAND_BYTES * 2);
            assert_eq!(
                send_raw(&path, format!("{big}\n").as_bytes()).await,
                format!("{}\n", t("cli.sessionHint")).into_bytes()
            );
            assert_eq!(
                send_raw(&path, b"sessions\nkick deadbeef\n").await,
                format!("{}\n", t("cli.sessionsEmpty")).into_bytes()
            );
            assert_eq!(send_raw(&path, b"\n").await, b"\n");
            assert!(send_closed(&path, b"").await.is_empty());

            stop_server(&path, task);
            runtime.stop().await;
        }

        #[tokio::test]
        async fn invalid_utf8_and_control_bytes_do_not_break_server() {
            let runtime = test_runtime().await;
            let (path, task) = spawn_server(Arc::clone(&runtime)).await;

            assert!(send_raw(&path, &[0xff, 0xfe, b'\n']).await.is_empty());
            // 截断在 UTF-8 多字节字符中间：read_line 报 InvalidData，连接关闭但服务继续可用
            assert!(send_raw(&path, "中".repeat(MAX_COMMAND_BYTES).as_bytes())
                .await
                .is_empty());
            assert_eq!(
                send_raw(&path, b"\0\0\0\n").await,
                format!("{}\n", t("cli.sessionHint")).into_bytes()
            );
            assert_eq!(
                send_raw(&path, b"kick\n").await,
                format!("{}\n", t("cli.kickNeedId")).into_bytes()
            );
            assert_eq!(
                send_raw(&path, b"kick   \n").await,
                format!("{}\n", t("cli.kickNeedId")).into_bytes()
            );
            assert_eq!(
                send_raw(&path, b"kick deadbeef\n").await,
                format!("{}\n", t("cli.sessionMissing")).into_bytes()
            );
            // 半开连接：客户端不关闭写端，服务端读超时后关闭连接，且不影响后续命令
            let half_open = tokio::time::timeout(Duration::from_secs(13), send_raw(&path, b"no-newline"))
                .await
                .expect("half-open connection should time out on server side");
            assert!(half_open.is_empty());
            assert_eq!(request(&path, "sessions").await.unwrap(), t("cli.sessionsEmpty"));

            stop_server(&path, task);
            runtime.stop().await;
        }
    }
}
