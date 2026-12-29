use std::net::SocketAddr;

use crate::error::{CoreError, Result};

/// 共享码可以指向局域网 TLS，也可以指向加密的跨网连接。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteTarget {
    /// 局域网地址：`host:port#token#fingerprint`
    Tcp {
        addr: SocketAddr,
        fingerprint: String,
    },
    /// 跨网共享码：`iroh:<ticket>#token`
    Wan { ticket: String },
}

/// 共享码。局域网格式为 `host:port#token#fingerprint`，跨网格式为 `iroh:<ticket>#token`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub target: InviteTarget,
    pub token: String,
}

impl Invite {
    pub fn tcp(addr: SocketAddr, token: impl Into<String>, fingerprint: impl Into<String>) -> Self {
        Self {
            target: InviteTarget::Tcp {
                addr,
                fingerprint: fingerprint.into(),
            },
            token: token.into(),
        }
    }

    pub fn wan(ticket: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            target: InviteTarget::Wan {
                ticket: ticket.into(),
            },
            token: token.into(),
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let raw = raw.trim();
        if let Some(rest) = raw.strip_prefix("iroh:") {
            let (ticket, token) = rest
                .rsplit_once('#')
                .ok_or_else(|| CoreError::Other("跨网共享码格式应为 iroh:<ticket>#token".into()))?;
            if ticket.is_empty() || token.is_empty() {
                return Err(CoreError::Other("跨网共享码缺少 ticket 或 token".into()));
            }
            return Ok(Self::wan(ticket, token));
        }

        let mut parts = raw.split('#');
        let addr_part = parts.next().unwrap_or_default();
        let token = parts.next().unwrap_or_default();
        let fingerprint = parts.next().unwrap_or_default();
        if parts.next().is_some() || token.is_empty() || fingerprint.is_empty() {
            return Err(CoreError::Other(
                "局域网共享码格式应为 host:port#token#fingerprint".into(),
            ));
        }
        let addr: SocketAddr = addr_part
            .parse()
            .map_err(|_| CoreError::Other(format!("无法解析共享地址: {addr_part}")))?;
        Ok(Self::tcp(addr, token, fingerprint))
    }

    pub fn encode(&self) -> String {
        match &self.target {
            InviteTarget::Tcp { addr, fingerprint } => {
                format!("{addr}#{}#{fingerprint}", self.token)
            }
            InviteTarget::Wan { ticket } => format!("iroh:{ticket}#{}", self.token),
        }
    }

    pub fn is_wan(&self) -> bool {
        matches!(self.target, InviteTarget::Wan { .. })
    }
}

pub fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut bytes);
    hex::encode(bytes)
}

/// 常量时间比较，避免共享码被计时猜测。
pub fn tokens_equal(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.bytes()
        .zip(right.bytes())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ipv4_invite() {
        let invite = Invite::parse(
            "127.0.0.1:17420#abcd#0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        )
        .unwrap();
        assert_eq!(
            invite.encode(),
            "127.0.0.1:17420#abcd#0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        );
        assert_eq!(invite.token, "abcd");
        match invite.target {
            InviteTarget::Tcp { addr, fingerprint } => {
                assert_eq!(addr.port(), 17420);
                assert_eq!(fingerprint.len(), 64);
            }
            InviteTarget::Wan { .. } => panic!("expected tcp invite"),
        }
    }

    #[test]
    fn reject_legacy_lan_invite_without_fingerprint() {
        let err = Invite::parse("127.0.0.1:17420#abcd").unwrap_err();
        assert!(err.to_string().contains("fingerprint"));
    }

    #[test]
    fn parse_wan_invite() {
        let invite = Invite::parse("iroh:ticket-value#abcd").unwrap();
        assert!(invite.is_wan());
        assert_eq!(invite.encode(), "iroh:ticket-value#abcd");
        assert_eq!(invite.token, "abcd");
    }
}
