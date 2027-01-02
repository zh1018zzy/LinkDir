use std::net::SocketAddr;
use std::sync::Arc;

use tracing::warn;

use crate::error::Result;
use crate::invite::Invite;
use crate::net::{local_ipv4_infos, LocalAddrClass};
use crate::server::{serve_on, ShareConfig};
use crate::session::AccessSession;
use crate::wan::WanShare;

/// 共享码类型，便于界面按网卡用途分组展示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InviteKind {
    Wan,
    Overlay,
    Lan,
    Virtual,
    Local,
}

/// 一条共享码及其对应的网卡信息。
#[derive(Clone, Debug)]
pub struct ShareInvite {
    pub code: String,
    pub kind: InviteKind,
    pub interface: String,
}

/// 一次正在进行的共享。同时提供局域网 TCP 和加密跨网通道。
pub struct ShareRuntime {
    invites: Vec<String>,
    invite_details: Vec<ShareInvite>,
    tcp_addr: SocketAddr,
    tcp_task: tokio::task::JoinHandle<Result<()>>,
    wan: Option<WanShare>,
    config: ShareConfig,
}

impl ShareRuntime {
    pub async fn start(config: ShareConfig) -> Result<Self> {
        let token = config.token.clone();
        let runtime_config = config.clone();
        let (tcp_addr, tcp_task) = serve_on(config.clone()).await?;
        let config = Arc::new(config);

        let wan = match WanShare::start(Arc::clone(&config)).await {
            Ok(wan) => Some(wan),
            Err(err) => {
                warn!("跨网共享未能启动，将只提供局域网共享码: {err}");
                None
            }
        };

        let (invites, invite_details) = build_invites(
            wan.as_ref().map(|item| item.ticket.as_str()),
            tcp_addr.port(),
            &token,
            config.fingerprint(),
        );
        Ok(Self {
            invites,
            invite_details,
            tcp_addr,
            tcp_task,
            wan,
            config: runtime_config,
        })
    }

    pub fn invites(&self) -> &[String] {
        &self.invites
    }

    /// 带类型和网卡名的共享码列表，顺序与 `invites()` 一致。
    pub fn invite_details(&self) -> &[ShareInvite] {
        &self.invite_details
    }

    pub fn tcp_addr(&self) -> SocketAddr {
        self.tcp_addr
    }

    pub fn wan_ready(&self) -> bool {
        self.wan.is_some()
    }

    pub fn writable(&self) -> bool {
        self.config.writable
    }

    pub fn sessions(&self) -> Vec<AccessSession> {
        self.config.access_sessions()
    }

    pub fn session_count(&self) -> usize {
        self.sessions().len()
    }

    pub fn kick_session(&self, client_id: &str) -> Result<()> {
        self.config.kick_session(client_id)
    }

    pub async fn stop(&self) {
        self.tcp_task.abort();
        if let Some(wan) = &self.wan {
            wan.stop().await;
        }
    }
}

fn build_invites(
    ticket: Option<&str>,
    port: u16,
    token: &str,
    fingerprint: &str,
) -> (Vec<String>, Vec<ShareInvite>) {
    let mut invites = Vec::new();
    let mut details = Vec::new();
    if let Some(ticket) = ticket {
        let code = Invite::wan(ticket, token).encode();
        invites.push(code.clone());
        details.push(ShareInvite {
            code,
            kind: InviteKind::Wan,
            interface: String::new(),
        });
    }
    for info in local_ipv4_infos() {
        let code = Invite::tcp(SocketAddr::from((info.ip, port)), token, fingerprint).encode();
        invites.push(code.clone());
        details.push(ShareInvite {
            code,
            kind: match info.class {
                LocalAddrClass::Overlay => InviteKind::Overlay,
                LocalAddrClass::Lan => InviteKind::Lan,
                LocalAddrClass::Virtual => InviteKind::Virtual,
                LocalAddrClass::Loopback => InviteKind::Local,
            },
            interface: info.name,
        });
    }
    (invites, details)
}
