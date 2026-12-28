//! 把局域网 TLS 和跨网加密连接收成同一种读写流，协议帧不用关心底层通道。

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use iroh::endpoint::Connection;
use tokio::io::{AsyncRead, AsyncWrite, Join, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream as ClientTlsStream;
use tokio_rustls::server::TlsStream as ServerTlsStream;

use crate::link::{inspect_wan, lan_path_reader, wan_path_reader, LinkStatus, PathReader};

/// 一条已经建立的共享会话。
pub enum SessionStream {
    LanClient(ClientTlsStream<TcpStream>),
    LanServer(ServerTlsStream<TcpStream>),
    Wan {
        io: Join<iroh::endpoint::RecvStream, iroh::endpoint::SendStream>,
        // 连接必须跟着流一起活着，否则 QUIC 会话会被提前关掉。
        conn: Connection,
    },
}

impl SessionStream {
    pub fn lan_client(stream: ClientTlsStream<TcpStream>) -> Self {
        Self::LanClient(stream)
    }

    pub fn lan_server(stream: ServerTlsStream<TcpStream>) -> Self {
        Self::LanServer(stream)
    }

    pub fn wan(
        send: iroh::endpoint::SendStream,
        recv: iroh::endpoint::RecvStream,
        conn: Connection,
    ) -> Self {
        Self::Wan {
            io: tokio::io::join(recv, send),
            conn,
        }
    }

    /// 此刻这条会话选中的网络路径。
    pub fn link_status(&self) -> LinkStatus {
        match self {
            Self::LanClient(_) | Self::LanServer(_) => LinkStatus::lan(),
            Self::Wan { conn, .. } => inspect_wan(conn),
        }
    }

    /// 生成可反复查询的路径读取器，给共享端会话列表用。
    pub fn path_reader(&self) -> PathReader {
        match self {
            Self::LanClient(_) | Self::LanServer(_) => lan_path_reader(),
            Self::Wan { conn, .. } => wan_path_reader(conn.clone()),
        }
    }
}

impl AsyncRead for SessionStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::LanClient(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::LanServer(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Wan { io, .. } => Pin::new(io).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for SessionStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            Self::LanClient(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::LanServer(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Wan { io, .. } => Pin::new(io).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::LanClient(stream) => Pin::new(stream).poll_flush(cx),
            Self::LanServer(stream) => Pin::new(stream).poll_flush(cx),
            Self::Wan { io, .. } => Pin::new(io).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::LanClient(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::LanServer(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Wan { io, .. } => Pin::new(io).poll_shutdown(cx),
        }
    }
}
