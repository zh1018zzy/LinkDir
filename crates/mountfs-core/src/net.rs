use std::net::{IpAddr, Ipv4Addr};

/// 收集本机可用于局域网访问的 IPv4 地址。
pub fn local_ipv4_addrs() -> Vec<Ipv4Addr> {
    let mut addrs = Vec::new();
    if let Ok(list) = std::net::UdpSocket::bind("0.0.0.0:0") {
        // 连一个不会真正发包的地址，用来拿到默认出口网卡 IP。
        if list.connect("8.8.8.8:80").is_ok() {
            if let Ok(local) = list.local_addr() {
                if let IpAddr::V4(ip) = local.ip() {
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        addrs.push(ip);
                    }
                }
            }
        }
    }
    addrs.push(Ipv4Addr::LOCALHOST);
    addrs.dedup();
    addrs
}
