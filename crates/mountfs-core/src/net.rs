use std::net::Ipv4Addr;

/// 收集本机可用于局域网访问的 IPv4 地址。
pub fn local_ipv4_addrs() -> Vec<Ipv4Addr> {
    let mut addrs = Vec::new();

    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if iface.is_loopback() {
                continue;
            }
            if let std::net::IpAddr::V4(ip) = iface.ip() {
                if ip.is_private() || ip.is_link_local() {
                    addrs.push(ip);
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

    addrs.push(Ipv4Addr::LOCALHOST);
    addrs.dedup();
    addrs
}
