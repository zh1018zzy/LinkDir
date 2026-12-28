use std::net::SocketAddr;
use std::sync::Arc;

use tracing::warn;

use crate::error::Result;
use crate::invite::Invite;
use crate::net::local_ipv4_addrs;
use crate::server::{serve_on, ShareConfig};
use crate::session::AccessSession;
use crate::wan::WanShare;

/// 一次正在进行的共享。同时提供局域网 TCP 和加密跨网通道。
pub struct ShareRuntime {
    invites: Vec<String>,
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
                warn!("跨网共享未能启动，将只提供局域网邀请码: {err}");
                None
            }
        };

        let invites = build_invites(
            wan.as_ref().map(|item| item.ticket.as_str()),
            tcp_addr.port(),
            &token,
            config.fingerprint(),
        );
        Ok(Self {
            invites,
            tcp_addr,
            tcp_task,
            wan,
            config: runtime_config,
        })
    }

    pub fn invites(&self) -> &[String] {
        &self.invites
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

    pub async fn stop(self) {
        self.tcp_task.abort();
        if let Some(wan) = self.wan {
            wan.stop().await;
        }
    }
}

fn build_invites(ticket: Option<&str>, port: u16, token: &str, fingerprint: &str) -> Vec<String> {
    let mut invites = Vec::new();
    if let Some(ticket) = ticket {
        invites.push(Invite::wan(ticket, token).encode());
    }
    for ip in local_ipv4_addrs() {
        invites.push(Invite::tcp(SocketAddr::from((ip, port)), token, fingerprint).encode());
    }
    invites
}
