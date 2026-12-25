use std::net::SocketAddr;

use crate::error::{CoreError, Result};

/// 邀请码格式：`host:port#token`。IPv6 使用 `[addr]:port#token`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub addr: SocketAddr,
    pub token: String,
}

impl Invite {
    pub fn parse(raw: &str) -> Result<Self> {
        let raw = raw.trim();
        let (addr_part, token) = raw
            .split_once('#')
            .ok_or_else(|| CoreError::Other("邀请码格式应为 host:port#token".into()))?;
        if token.is_empty() {
            return Err(CoreError::Other("邀请码缺少 token".into()));
        }
        let addr: SocketAddr = addr_part
            .parse()
            .map_err(|_| CoreError::Other(format!("无法解析共享地址: {addr_part}")))?;
        Ok(Self {
            addr,
            token: token.to_string(),
        })
    }

    pub fn encode(&self) -> String {
        format!("{}#{}", self.addr, self.token)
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
        assert_eq!(invite.addr.port(), 17420);
        assert_eq!(invite.token, "abcd");
        assert_eq!(invite.encode(), "127.0.0.1:17420#abcd");
    }
}
