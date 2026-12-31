//! 共享端当前访问会话。
//!
//! 一次挂载、一次命令行访问或一次手机连接共用一个 `client_id`。
//! 同一会话可以同时持有多条连接，全部断开后会话才会消失。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::Serialize;
use tokio::sync::Notify;

use crate::error::{CoreError, Result};
use crate::link::{merge_link_status, PathReader};
use lount_proto::ErrorCode;

/// 访问端在握手时声明的用途。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientKind {
    Mount,
    Cli,
    Mobile,
    Unknown,
}

impl ClientKind {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "mount" => Self::Mount,
            "cli" => Self::Cli,
            "mobile" => Self::Mobile,
            _ => Self::Unknown,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mount => "mount",
            Self::Cli => "cli",
            Self::Mobile => "mobile",
            Self::Unknown => "unknown",
        }
    }
}

/// 客户端显示名上限，与常见主机名上限一致。
pub const MAX_CLIENT_NAME_LEN: usize = 255;

/// 本机主机名，握手时带给共享端显示。
pub fn local_client_name() -> String {
    sanitize_client_name(&raw_local_client_name())
}

fn raw_local_client_name() -> String {
    #[cfg(windows)]
    {
        std::env::var("COMPUTERNAME").unwrap_or_else(|_| "windows".into())
    }
    #[cfg(target_os = "android")]
    {
        let host = unix_hostname();
        if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
            "Android".into()
        } else {
            host
        }
    }
    #[cfg(all(unix, not(target_os = "android")))]
    {
        let host = unix_hostname();
        if !host.is_empty() {
            return host;
        }
        std::env::var("HOSTNAME").unwrap_or_else(|_| "unix".into())
    }
    #[cfg(not(any(windows, unix)))]
    {
        "unknown".into()
    }
}

#[cfg(unix)]
fn unix_hostname() -> String {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if rc == 0 {
        let end = buf.iter().position(|byte| *byte == 0).unwrap_or(buf.len());
        let name = String::from_utf8_lossy(&buf[..end]).trim().to_string();
        if !name.is_empty() {
            return name;
        }
    }
    std::env::var("HOSTNAME").unwrap_or_default()
}

/// 去掉控制字符并截到上限，避免长主机名导致握手失败。
pub fn sanitize_client_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "unknown".into();
    }
    if trimmed.len() <= MAX_CLIENT_NAME_LEN {
        return trimmed.to_string();
    }
    let mut end = MAX_CLIENT_NAME_LEN;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = trimmed[..end].trim_end();
    if truncated.is_empty() {
        "unknown".into()
    } else {
        truncated.to_string()
    }
}

pub fn validate_client_name(name: &str) -> Result<()> {
    if name.len() > MAX_CLIENT_NAME_LEN || name.chars().any(|ch| ch.is_control()) {
        return Err(CoreError::protocol(
            ErrorCode::InvalidRequest,
            "客户端名称不合法",
        ));
    }
    Ok(())
}

/// 给界面和命令行看的一条访问会话。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessSession {
    pub client_id: String,
    pub kind: String,
    pub name: String,
    pub transport: String,
    pub peer: String,
    /// 此刻选中的路径：lan / direct / relay / mixed / unknown。
    pub path: String,
    /// 选中路径的往返延迟，毫秒。
    pub rtt_ms: Option<u32>,
    pub connections: u32,
    pub connected_secs: u64,
    pub idle_secs: u64,
    pub write_paths: Vec<String>,
    pub lock_paths: Vec<String>,
    /// 此刻以只读方式打开的路径（占用保护生效的文件）。
    pub read_paths: Vec<String>,
}

/// 共享端全局会话表。局域网和跨网连接共用一份。
pub struct SessionTable {
    inner: Mutex<SessionInner>,
}

struct SessionInner {
    sessions: HashMap<String, LiveSession>,
    /// 被共享端踢掉的客户端编号。同一编号再次握手会被拒绝，重新挂载会生成新编号。
    kicked: HashSet<String>,
}

struct LiveSession {
    kind: ClientKind,
    name: String,
    transport: String,
    peer: String,
    connections: u32,
    connected_at: Instant,
    last_seen: Instant,
    kick: Arc<Notify>,
    next_path_token: u64,
    paths: Vec<(u64, PathReader)>,
}

/// 一条连接在会话表中的登记。丢弃时减少连接计数。
pub struct SessionGuard {
    table: Arc<SessionTable>,
    client_id: String,
    kick: Arc<Notify>,
    path_token: u64,
}

impl SessionGuard {
    pub fn kick_notify(&self) -> Arc<Notify> {
        Arc::clone(&self.kick)
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.table.leave(&self.client_id, self.path_token);
    }
}

impl SessionTable {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(SessionInner {
                sessions: HashMap::new(),
                kicked: HashSet::new(),
            }),
        }
    }

    pub fn join(
        self: &Arc<Self>,
        client_id: &str,
        kind: ClientKind,
        name: &str,
        transport: &str,
        peer: &str,
        path_reader: PathReader,
    ) -> SessionGuard {
        let mut inner = self.lock();
        let now = Instant::now();
        let session = inner
            .sessions
            .entry(client_id.to_string())
            .or_insert_with(|| LiveSession {
                kind,
                name: display_name(name),
                transport: transport.to_string(),
                peer: peer.to_string(),
                connections: 0,
                connected_at: now,
                last_seen: now,
                kick: Arc::new(Notify::new()),
                next_path_token: 0,
                paths: Vec::new(),
            });
        session.connections = session.connections.saturating_add(1);
        session.last_seen = now;
        if session.name.is_empty() {
            session.name = display_name(name);
        }
        if session.kind == ClientKind::Unknown {
            session.kind = kind;
        }
        let path_token = session.next_path_token;
        session.next_path_token = session.next_path_token.saturating_add(1);
        session.paths.push((path_token, path_reader));
        SessionGuard {
            table: Arc::clone(self),
            client_id: client_id.to_string(),
            kick: Arc::clone(&session.kick),
            path_token,
        }
    }

    pub fn touch(&self, client_id: &str) {
        if let Some(session) = self.lock().sessions.get_mut(client_id) {
            session.last_seen = Instant::now();
        }
    }

    /// 该客户端是否还有未断开的连接。用于最后一条连接断开时清理租约和句柄。
    pub fn has_connections(&self, client_id: &str) -> bool {
        self.lock().sessions.contains_key(client_id)
    }

    pub fn snapshot(&self) -> Vec<LiveSessionView> {
        let now = Instant::now();
        let mut sessions: Vec<_> = self
            .lock()
            .sessions
            .iter()
            .map(|(client_id, session)| {
                let link = merge_link_status(session.paths.iter().map(|(_, reader)| reader()));
                LiveSessionView {
                    client_id: client_id.clone(),
                    kind: session.kind.as_str().to_string(),
                    name: session.name.clone(),
                    transport: session.transport.clone(),
                    peer: session.peer.clone(),
                    path: link.path,
                    rtt_ms: link.rtt_ms,
                    connections: session.connections,
                    connected_secs: now
                        .saturating_duration_since(session.connected_at)
                        .as_secs(),
                    idle_secs: now.saturating_duration_since(session.last_seen).as_secs(),
                }
            })
            .collect();
        sessions.sort_by(|left, right| left.client_id.cmp(&right.client_id));
        sessions
    }

    pub fn kick(&self, client_id: &str) -> Result<()> {
        let mut inner = self.lock();
        let Some(session) = inner.sessions.get(client_id) else {
            return Err(CoreError::protocol(ErrorCode::NotFound, "访问会话不存在"));
        };
        session.kick.notify_waiters();
        inner.kicked.insert(client_id.to_string());
        Ok(())
    }

    pub fn is_kicked(&self, client_id: &str) -> bool {
        self.lock().kicked.contains(client_id)
    }

    fn leave(&self, client_id: &str, path_token: u64) {
        let mut inner = self.lock();
        let Some(session) = inner.sessions.get_mut(client_id) else {
            return;
        };
        session.paths.retain(|(token, _)| *token != path_token);
        session.connections = session.connections.saturating_sub(1);
        if session.connections == 0 {
            inner.sessions.remove(client_id);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SessionInner> {
        self.inner.lock().expect("session mutex")
    }
}

/// 会话表内部快照，随后再补上租约和锁路径。
pub struct LiveSessionView {
    pub client_id: String,
    pub kind: String,
    pub name: String,
    pub transport: String,
    pub peer: String,
    pub path: String,
    pub rtt_ms: Option<u32>,
    pub connections: u32,
    pub connected_secs: u64,
    pub idle_secs: u64,
}

fn display_name(name: &str) -> String {
    sanitize_client_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_github_macos_runner_hostname() {
        let name = "sat12-dp152-ca6eb0e0-4c53-4fc8-a5b0-b46648ab57ec-56E45FD315DC.local";
        assert!(name.len() > 64);
        assert!(validate_client_name(name).is_ok());
        assert_eq!(sanitize_client_name(name), name);
    }

    #[test]
    fn rejects_name_longer_than_limit() {
        let name = "a".repeat(MAX_CLIENT_NAME_LEN + 1);
        assert!(validate_client_name(&name).is_err());
        assert_eq!(sanitize_client_name(&name).len(), MAX_CLIENT_NAME_LEN);
    }

    #[test]
    fn rejects_control_characters() {
        assert!(validate_client_name("host\nname").is_err());
        assert_eq!(sanitize_client_name("host\nname"), "hostname");
    }

    #[test]
    fn local_client_name_is_valid() {
        let name = local_client_name();
        assert!(validate_client_name(&name).is_ok());
        assert!(!name.is_empty());
    }
}
