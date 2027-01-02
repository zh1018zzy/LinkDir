use std::net::Ipv4Addr;

/// 地址类型，决定共享码展示分组与排序。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalAddrClass {
    /// Tailscale 等组网地址（100.64.0.0/10 或 tailscale 网卡）。
    Overlay,
    /// 普通局域网地址。
    Lan,
    /// Docker、虚拟交换机等虚拟网卡。
    Virtual,
    /// 本机回环地址。
    Loopback,
}

/// 带网卡名的本机 IPv4 地址。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalAddrInfo {
    pub name: String,
    pub ip: Ipv4Addr,
    pub class: LocalAddrClass,
}

/// 收集本机可供其他设备访问的 IPv4 地址，并按组网 > 局域网 > 虚拟网卡 > 本机排序。
pub fn local_ipv4_infos() -> Vec<LocalAddrInfo> {
    let mut infos = Vec::new();
    let mut loopback_name = "lo".to_string();

    let mut default_ip = None;
    if let Ok(list) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if list.connect("8.8.8.8:80").is_ok() {
            if let Ok(std::net::SocketAddr::V4(addr)) = list.local_addr() {
                let ip = *addr.ip();
                if !ip.is_loopback() && !ip.is_unspecified() {
                    default_ip = Some(ip);
                }
            }
        }
    }

    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            let std::net::IpAddr::V4(ip) = iface.ip() else {
                continue;
            };
            if ip.is_loopback() {
                loopback_name = iface.name;
                continue;
            }
            if !is_shareable_ipv4(ip) {
                continue;
            }
            if infos.iter().any(|item: &LocalAddrInfo| item.ip == ip) {
                continue;
            }
            infos.push(LocalAddrInfo {
                class: classify_interface(&iface.name, ip),
                name: iface.name,
                ip,
            });
        }
    }
    sort_infos(&mut infos, default_ip);

    if !infos.iter().any(|item| item.ip == Ipv4Addr::LOCALHOST) {
        infos.push(LocalAddrInfo {
            name: loopback_name,
            ip: Ipv4Addr::LOCALHOST,
            class: LocalAddrClass::Loopback,
        });
    }
    infos
}

/// 收集本机可供其他设备访问的 IPv4 地址（不含网卡信息）。
pub fn local_ipv4_addrs() -> Vec<Ipv4Addr> {
    local_ipv4_infos().into_iter().map(|item| item.ip).collect()
}

fn sort_infos(infos: &mut [LocalAddrInfo], default_ip: Option<Ipv4Addr>) {
    infos.sort_by_key(|info| {
        let class_rank = match info.class {
            LocalAddrClass::Overlay => 0,
            LocalAddrClass::Lan => 1,
            LocalAddrClass::Virtual => 2,
            LocalAddrClass::Loopback => 3,
        };
        let default_rank = if Some(info.ip) == default_ip { 0 } else { 1 };
        (class_rank, default_rank)
    });
}

fn classify_interface(name: &str, ip: Ipv4Addr) -> LocalAddrClass {
    let lower = name.to_ascii_lowercase();
    let is_mesh_vpn = lower.contains("tailscale")
        || lower.contains("zerotier")
        || lower.contains("netbird")
        || lower.starts_with("zt");
    if is_mesh_vpn || is_shared_address(ip) {
        return LocalAddrClass::Overlay;
    }
    if is_virtual_interface(&lower) {
        return LocalAddrClass::Virtual;
    }
    LocalAddrClass::Lan
}

fn is_virtual_interface(lower_name: &str) -> bool {
    const PREFIXES: [&str; 10] = [
        "docker",
        "br-",
        "veth",
        "virbr",
        "vmnet",
        "vboxnet",
        "vethernet",
        "podman",
        "cni",
        "flannel",
    ];
    const CONTAINS: [&str; 4] = ["hyper-v", "vmware", "virtualbox", "wsl"];
    PREFIXES.iter().any(|prefix| lower_name.starts_with(prefix))
        || CONTAINS.iter().any(|needle| lower_name.contains(needle))
}

/// 判断地址是否适合写进共享码。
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
    fn classifies_interfaces_for_display() {
        assert_eq!(
            classify_interface("tailscale0", Ipv4Addr::new(100, 110, 200, 120)),
            LocalAddrClass::Overlay
        );
        // 100.64/10 即使网卡名不是 tailscale 也按组网地址处理。
        assert_eq!(
            classify_interface("tun0", Ipv4Addr::new(100, 64, 0, 2)),
            LocalAddrClass::Overlay
        );
        assert_eq!(
            classify_interface("ZeroTier One [cb6ae7fac83ea1de]", Ipv4Addr::new(10, 245, 151, 162)),
            LocalAddrClass::Overlay
        );
        assert_eq!(
            classify_interface("eth0", Ipv4Addr::new(192, 168, 1, 5)),
            LocalAddrClass::Lan
        );
        assert_eq!(
            classify_interface("docker0", Ipv4Addr::new(172, 17, 0, 1)),
            LocalAddrClass::Virtual
        );
        assert_eq!(
            classify_interface("vEthernet (Default Switch)", Ipv4Addr::new(172, 20, 0, 1)),
            LocalAddrClass::Virtual
        );
        assert_eq!(
            classify_interface("br-81188c5b0a52", Ipv4Addr::new(172, 18, 0, 1)),
            LocalAddrClass::Virtual
        );
    }

    #[test]
    fn sorts_overlay_then_lan_then_virtual_then_loopback() {
        let mut infos = vec![
            LocalAddrInfo {
                name: "docker0".into(),
                ip: Ipv4Addr::new(172, 17, 0, 1),
                class: LocalAddrClass::Virtual,
            },
            LocalAddrInfo {
                name: "eth0".into(),
                ip: Ipv4Addr::new(172, 17, 76, 102),
                class: LocalAddrClass::Lan,
            },
            LocalAddrInfo {
                name: "eth1".into(),
                ip: Ipv4Addr::new(172, 17, 79, 15),
                class: LocalAddrClass::Lan,
            },
            LocalAddrInfo {
                name: "tailscale0".into(),
                ip: Ipv4Addr::new(100, 110, 200, 120),
                class: LocalAddrClass::Overlay,
            },
            LocalAddrInfo {
                name: "lo".into(),
                ip: Ipv4Addr::LOCALHOST,
                class: LocalAddrClass::Loopback,
            },
        ];
        sort_infos(&mut infos, Some(Ipv4Addr::new(172, 17, 79, 15)));
        let order: Vec<&str> = infos.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(order, ["tailscale0", "eth1", "eth0", "docker0", "lo"]);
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
