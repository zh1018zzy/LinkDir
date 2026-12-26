//! 把局域网 TLS 和跨网加密连接收成同一种读写流，协议帧不用关心底层通道。

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use iroh::endpoint::Connection;
use tokio::io::{AsyncRead, AsyncWrite, Join, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream as ClientTlsStream;
use tokio_rustls::server::TlsStream as ServerTlsStream;

/// 一条已经建立的共享会话。
pub enum SessionStream {
    LanClient(ClientTlsStream<TcpStream>),
    LanServer(ServerTlsStream<TcpStream>),
    Wan {
        io: Join<iroh::endpoint::RecvStream, iroh::endpoint::SendStream>,
        // 连接必须跟着流一起活着，否则 QUIC 会话会被提前关掉。
        _conn: Connection,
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
            _conn: conn,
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
