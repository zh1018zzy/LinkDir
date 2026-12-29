//! 当前连接走的是局域网、直连还是中继。
//!
//! 跨网连接刚建立时常常先走中继，打洞成功后再切到直连。
//! 界面需要看到的是“此刻选中的路径”，不是共享码类型。

use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::Connection;
use serde::Serialize;

/// 一条连接此刻选中的网络路径。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkStatus {
    /// `lan` 局域网，`direct` 直连，`relay` 中继，`mixed` 部分中继，`unknown` 尚未选定。
    pub path: String,
    /// 选中路径的往返延迟，毫秒。局域网 TCP 目前不测这项。
    pub rtt_ms: Option<u32>,
}

/// 读取一条连接当前路径。连接断开后由调用方停止查询。
pub type PathReader = Arc<dyn Fn() -> LinkStatus + Send + Sync>;

impl LinkStatus {
    pub fn lan() -> Self {
        Self {
            path: "lan".into(),
            rtt_ms: None,
        }
    }

    pub fn unknown() -> Self {
        Self {
            path: "unknown".into(),
            rtt_ms: None,
        }
    }

    pub fn is_relay_like(&self) -> bool {
        self.path == "relay" || self.path == "mixed"
    }
}

/// 局域网连接的路径读取器。
pub fn lan_path_reader() -> PathReader {
    Arc::new(LinkStatus::lan)
}

/// 跨网连接的路径读取器。克隆连接句柄，路径切换后仍能读到最新状态。
pub fn wan_path_reader(conn: Connection) -> PathReader {
    Arc::new(move || inspect_wan(&conn))
}

/// 查看 iroh 连接此刻选中的路径。
pub fn inspect_wan(conn: &Connection) -> LinkStatus {
    let paths = conn.paths();
    let Some(selected) = paths.iter().find(|path| path.is_selected()) else {
        return LinkStatus::unknown();
    };
    let rtt_ms = duration_ms(selected.rtt());
    if selected.is_ip() {
        LinkStatus {
            path: "direct".into(),
            rtt_ms,
        }
    } else if selected.is_relay() {
        LinkStatus {
            path: "relay".into(),
            rtt_ms,
        }
    } else {
        LinkStatus {
            path: "unknown".into(),
            rtt_ms,
        }
    }
}

/// 同一会话有多条连接时，汇总成一条给界面看的状态。
///
/// 只要有一条还在走中继，就标成部分中继，避免看起来一切正常、实际打开文件却很慢。
pub fn merge_link_status(items: impl IntoIterator<Item = LinkStatus>) -> LinkStatus {
    let mut saw_lan = false;
    let mut saw_direct = false;
    let mut saw_relay = false;
    let mut saw_unknown = false;
    let mut rtt_ms: Option<u32> = None;

    for item in items {
        match item.path.as_str() {
            "lan" => saw_lan = true,
            "direct" => saw_direct = true,
            "relay" => saw_relay = true,
            "mixed" => {
                saw_direct = true;
                saw_relay = true;
            }
            _ => saw_unknown = true,
        }
        rtt_ms = max_rtt(rtt_ms, item.rtt_ms);
    }

    let path = if saw_relay && saw_direct {
        "mixed"
    } else if saw_relay {
        "relay"
    } else if saw_direct {
        "direct"
    } else if saw_lan && !saw_unknown {
        "lan"
    } else if saw_lan {
        "lan"
    } else {
        "unknown"
    };

    LinkStatus {
        path: path.into(),
        rtt_ms,
    }
}

fn duration_ms(rtt: Duration) -> Option<u32> {
    let millis = rtt.as_millis();
    if millis == 0 {
        return Some(1);
    }
    Some(millis.min(u32::MAX as u128) as u32)
}

fn max_rtt(left: Option<u32>, right: Option<u32>) -> Option<u32> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(path: &str, rtt_ms: Option<u32>) -> LinkStatus {
        LinkStatus {
            path: path.into(),
            rtt_ms,
        }
    }

    #[test]
    fn merge_keeps_direct_when_every_connection_is_direct() {
        let merged = merge_link_status([status("direct", Some(20)), status("direct", Some(35))]);
        assert_eq!(merged.path, "direct");
        assert_eq!(merged.rtt_ms, Some(35));
    }

    #[test]
    fn merge_marks_mixed_when_one_connection_still_uses_relay() {
        let merged = merge_link_status([status("direct", Some(18)), status("relay", Some(120))]);
        assert_eq!(merged.path, "mixed");
        assert_eq!(merged.rtt_ms, Some(120));
    }

    #[test]
    fn merge_reports_relay_when_all_connections_use_relay() {
        let merged = merge_link_status([status("relay", Some(90)), status("relay", Some(110))]);
        assert_eq!(merged.path, "relay");
        assert_eq!(merged.rtt_ms, Some(110));
    }
}
