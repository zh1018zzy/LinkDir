//! 跨网加密通道。
//!
//! 使用 iroh 建立 QUIC 连接：默认走打洞，失败时回退到中继。
//! 中继只能转发密文，看不到文件内容。访问仍需共享码里的 token。

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::presets;
use iroh::Endpoint;
use iroh_tickets::endpoint::EndpointTicket;
use iroh_tickets::Ticket;
use tokio::sync::OnceCell;
use tracing::{debug, info, warn};

use crate::error::{CoreError, Result};
use crate::server::{handle_client, ShareConfig};
use crate::transport::SessionStream;

/// 应用层协议名。双方必须一致，否则握手失败。
pub const ALPN: &[u8] = b"lount/1";

const ONLINE_TIMEOUT: Duration = Duration::from_secs(8);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

static CLIENT_ENDPOINT: OnceCell<Endpoint> = OnceCell::const_new();

/// 共享端的跨网监听。
pub struct WanShare {
    pub ticket: String,
    endpoint: Endpoint,
    task: tokio::task::JoinHandle<()>,
}

impl WanShare {
    /// 启动跨网监听，并生成可发给对方的 ticket。
    pub async fn start(config: Arc<ShareConfig>) -> Result<Self> {
        let endpoint = Endpoint::builder(presets::N0)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .map_err(|err| CoreError::Other(format!("无法启动跨网节点: {err}")))?;

        // 没有公网时 online 会一直等，这里限时，局域网仍可凭直连地址工作。
        if tokio::time::timeout(ONLINE_TIMEOUT, endpoint.online())
            .await
            .is_err()
        {
            warn!("跨网节点尚未连上中继，共享码目前更适合局域网直连");
        }

        let ticket = EndpointTicket::new(endpoint.addr()).encode_string();
        let accept_endpoint = endpoint.clone();
        let task = tokio::spawn(async move {
            accept_loop(accept_endpoint, config).await;
        });
        info!("跨网共享已就绪");
        Ok(Self {
            ticket,
            endpoint,
            task,
        })
    }

    pub async fn stop(&self) {
        self.task.abort();
        self.endpoint.clone().close().await;
    }
}

async fn accept_loop(endpoint: Endpoint, config: Arc<ShareConfig>) {
    while let Some(incoming) = endpoint.accept().await {
        let config = Arc::clone(&config);
        tokio::spawn(async move {
            let conn = match incoming.await {
                Ok(conn) => conn,
                // 公网 UDP 端口经常收到扫描或使用旧共享码的连接，QUIC/TLS 握手
                // 会在进入共享令牌校验前失败；这类噪声降到 debug，避免刷屏。
                Err(err) => {
                    debug!("跨网连接握手失败: {err}");
                    return;
                }
            };
            loop {
                match conn.accept_bi().await {
                    Ok((send, recv)) => {
                        let stream = SessionStream::wan(send, recv, conn.clone());
                        let path_reader = stream.path_reader();
                        let config = Arc::clone(&config);
                        let peer = conn.remote_id().to_string();
                        tokio::spawn(async move {
                            if let Err(err) =
                                handle_client(stream, config, "wan", peer, path_reader).await
                            {
                                warn!("跨网客户端结束: {err}");
                            }
                        });
                    }
                    Err(_) => break,
                }
            }
        });
    }
}

/// 用 ticket 连到共享端，并打开一条双向流。
pub async fn connect_wan(ticket: &str) -> Result<SessionStream> {
    let ticket = EndpointTicket::from_str(ticket)
        .map_err(|err| CoreError::Other(format!("跨网共享码无效: {err}")))?;
    let endpoint = client_endpoint().await?;
    let conn = tokio::time::timeout(
        CONNECT_TIMEOUT,
        endpoint.connect(ticket.endpoint_addr().clone(), ALPN),
    )
    .await
    .map_err(|_| CoreError::Other("连接共享端超时".into()))?
    .map_err(|err| CoreError::Other(format!("无法连接共享端: {err}")))?;

    // 双向流要先发出数据，对端的 accept_bi 才会返回。随后的握手帧会立刻写出。
    let (send, recv) = conn
        .open_bi()
        .await
        .map_err(|err| CoreError::Other(format!("无法打开跨网数据流: {err}")))?;
    Ok(SessionStream::wan(send, recv, conn))
}

async fn client_endpoint() -> Result<&'static Endpoint> {
    CLIENT_ENDPOINT
        .get_or_try_init(|| async {
            Endpoint::bind(presets::N0)
                .await
                .map_err(|err| CoreError::Other(format!("无法启动跨网客户端: {err}")))
        })
        .await
}
