use std::net::SocketAddr;

use crate::error::{CoreError, Result};

/// 邀请码可以指向局域网 TCP，也可以指向加密的跨网连接。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteTarget {
    /// 兼容现有局域网 / Tailscale 地址：`host:port#token`
    Tcp(SocketAddr),
    /// 跨网邀请码：`iroh:<ticket>#token`
    Wan { ticket: String },
}

/// 邀请码。TCP 格式保持 `host:port#token`，跨网格式为 `iroh:<ticket>#token`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub target: InviteTarget,
    pub token: String,
}

impl Invite {
    pub fn tcp(addr: SocketAddr, token: impl Into<String>) -> Self {
        Self {
            target: InviteTarget::Tcp(addr),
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
                .ok_or_else(|| CoreError::Other("跨网邀请码格式应为 iroh:<ticket>#token".into()))?;
            if ticket.is_empty() || token.is_empty() {
                return Err(CoreError::Other("跨网邀请码缺少 ticket 或 token".into()));
            }
            return Ok(Self::wan(ticket, token));
        }

        let (addr_part, token) = raw
            .split_once('#')
            .ok_or_else(|| CoreError::Other("邀请码格式应为 host:port#token".into()))?;
        if token.is_empty() {
            return Err(CoreError::Other("邀请码缺少 token".into()));
        }
        let addr: SocketAddr = addr_part
            .parse()
            .map_err(|_| CoreError::Other(format!("无法解析共享地址: {addr_part}")))?;
        Ok(Self::tcp(addr, token))
    }

    pub fn encode(&self) -> String {
        match &self.target {
            InviteTarget::Tcp(addr) => format!("{addr}#{}", self.token),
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

/// 常量时间比较，避免邀请码被计时猜测。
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
        let invite = Invite::parse("127.0.0.1:17420#abcd").unwrap();
        assert_eq!(invite.encode(), "127.0.0.1:17420#abcd");
        assert_eq!(invite.token, "abcd");
        match invite.target {
            InviteTarget::Tcp(addr) => assert_eq!(addr.port(), 17420),
            InviteTarget::Wan { .. } => panic!("expected tcp invite"),
        }
    }

    #[test]
    fn parse_wan_invite() {
        let invite = Invite::parse("iroh:ticket-value#abcd").unwrap();
        assert!(invite.is_wan());
        assert_eq!(invite.encode(), "iroh:ticket-value#abcd");
        assert_eq!(invite.token, "abcd");
    }
}
