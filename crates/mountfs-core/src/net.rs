use std::net::Ipv4Addr;

/// 收集本机可供其他设备访问的 IPv4 地址。
/// 包括局域网、链路本地，以及 Tailscale 等覆盖网络使用的共享地址段。
pub fn local_ipv4_addrs() -> Vec<Ipv4Addr> {
    let mut addrs = Vec::new();

    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if iface.is_loopback() {
                continue;
            }
            if let std::net::IpAddr::V4(ip) = iface.ip() {
                if is_shareable_ipv4(ip) {
                    push_unique(&mut addrs, ip);
                }
            }
        }
    }

    // 默认出口地址放前面，方便直接发给另一台设备。
    if let Ok(list) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if list.connect("8.8.8.8:80").is_ok() {
            if let Ok(local) = list.local_addr() {
                if let std::net::IpAddr::V4(ip) = local.ip() {
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        addrs.retain(|item| *item != ip);
                        addrs.insert(0, ip);
                    }
                }
            }
        }
    }

    push_unique(&mut addrs, Ipv4Addr::LOCALHOST);
    addrs
}

/// 判断地址是否适合写进邀请码。
/// Tailscale / NetBird 等常用 `100.64.0.0/10`，这段不是 RFC1918 私网，之前会被漏掉。
fn is_shareable_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_unspecified()
        && !ip.is_broadcast()
        && !ip.is_multicast()
        && (ip.is_private() || ip.is_link_local() || is_shared_address(ip))
}

/// RFC 6598 共享地址段 `100.64.0.0/10`，Tailscale 默认就用这一段。
fn is_shared_address(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

fn push_unique(addrs: &mut Vec<Ipv4Addr>, ip: Ipv4Addr) {
    if !addrs.contains(&ip) {
        addrs.push(ip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_lan_link_local_and_tailscale_ranges() {
        assert!(is_shareable_ipv4(Ipv4Addr::new(192, 168, 1, 3)));
        assert!(is_shareable_ipv4(Ipv4Addr::new(10, 245, 151, 162)));
        assert!(is_shareable_ipv4(Ipv4Addr::new(169, 254, 10, 20)));
        // Tailscale 默认地址段落在 100.64.0.0/10。
        assert!(is_shareable_ipv4(Ipv4Addr::new(100, 123, 173, 42)));
        assert!(is_shareable_ipv4(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(is_shareable_ipv4(Ipv4Addr::new(100, 127, 255, 254)));
    }

    #[test]
    fn rejects_unusable_or_public_addresses() {
        assert!(!is_shareable_ipv4(Ipv4Addr::UNSPECIFIED));
        assert!(!is_shareable_ipv4(Ipv4Addr::BROADCAST));
        assert!(!is_shareable_ipv4(Ipv4Addr::new(224, 0, 0, 1)));
        assert!(!is_shareable_ipv4(Ipv4Addr::new(8, 8, 8, 8)));
        // 100.63 和 100.128 不在共享地址段内。
        assert!(!is_shareable_ipv4(Ipv4Addr::new(100, 63, 0, 1)));
        assert!(!is_shareable_ipv4(Ipv4Addr::new(100, 128, 0, 1)));
    }
}
