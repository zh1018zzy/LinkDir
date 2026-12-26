use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use linkdisk_proto::{read_frame, write_frame, Envelope, ErrorCode, Message, PROTOCOL_VERSION};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tracing::{info, warn};

use crate::error::{CoreError, Result};
use crate::fsops;
use crate::invite::tokens_equal;
use crate::path::normalize_rel_path;
use crate::tls::{accept_tls, TlsIdentity};
use crate::transport::SessionStream;

/// 共享服务配置。
#[derive(Clone)]
pub struct ShareConfig {
    pub root: PathBuf,
    pub token: String,
    pub bind: SocketAddr,
    pub share_name: String,
    pub tls: TlsIdentity,
}

impl ShareConfig {
    pub fn new(root: PathBuf, token: String, port: u16) -> Result<Self> {
        let root = std::fs::canonicalize(&root).map_err(CoreError::Io)?;
        if !root.is_dir() {
            return Err(CoreError::protocol(
                ErrorCode::NotADirectory,
                "共享路径必须是目录",
            ));
        }
        let share_name = root
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| "share".into());
        Ok(Self {
            root,
            token,
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port),
            share_name,
            tls: TlsIdentity::generate()?,
        })
    }

    pub fn fingerprint(&self) -> &str {
        self.tls.fingerprint()
    }
}

/// 启动共享服务，直到进程退出。
pub async fn serve(config: ShareConfig) -> Result<()> {
    let listener = TcpListener::bind(config.bind).await?;
    let local = listener.local_addr()?;
    info!("共享已监听 {local}，根目录 {}", config.root.display());
    let acceptor = config.tls.acceptor()?;
    let config = Arc::new(config);

    loop {
        let (stream, peer) = listener.accept().await?;
        let config = Arc::clone(&config);
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_tcp_client(stream, acceptor, config).await {
                warn!("客户端 {peer} 结束: {err}");
            }
        });
    }
}

/// 绑定到指定地址并返回实际端口，供测试使用。
pub async fn serve_on(
    config: ShareConfig,
) -> Result<(SocketAddr, tokio::task::JoinHandle<Result<()>>)> {
    let listener = TcpListener::bind(config.bind).await?;
    let local = listener.local_addr()?;
    let acceptor = config.tls.acceptor()?;
    let config = Arc::new(config);
    let handle = tokio::spawn(async move {
        loop {
            let (stream, peer) = listener.accept().await?;
            let config = Arc::clone(&config);
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Err(err) = handle_tcp_client(stream, acceptor, config).await {
                    warn!("客户端 {peer} 结束: {err}");
                }
            });
        }
    });
    Ok((local, handle))
}

async fn handle_tcp_client(
    stream: TcpStream,
    acceptor: tokio_rustls::TlsAcceptor,
    config: Arc<ShareConfig>,
) -> Result<()> {
    stream.set_nodelay(true)?;
    let tls = accept_tls(&acceptor, stream).await?;
    handle_client(SessionStream::lan_server(tls), config).await
}

pub(crate) async fn handle_client<S>(mut stream: S, config: Arc<ShareConfig>) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (hello, _) = read_frame(&mut stream).await?;
    match hello.body {
        Message::Hello { version, token } => {
            if version != PROTOCOL_VERSION {
                reply_err(
                    &mut stream,
                    hello.id,
                    ErrorCode::UnsupportedVersion,
                    "协议版本不匹配",
                )
                .await?;
                return Ok(());
            }
            if !tokens_equal(&token, &config.token) {
                reply_err(&mut stream, hello.id, ErrorCode::Unauthorized, "邀请码无效").await?;
                return Ok(());
            }
            write_frame(
                &mut stream,
                &Envelope {
                    id: hello.id,
                    body: Message::HelloOk {
                        version: PROTOCOL_VERSION,
                        share_name: config.share_name.clone(),
                    },
                },
                &[],
            )
            .await?;
        }
        _ => {
            reply_err(
                &mut stream,
                hello.id,
                ErrorCode::Unauthorized,
                "必须先完成握手",
            )
            .await?;
            return Ok(());
        }
    }

    loop {
        let (request, payload) = match read_frame(&mut stream).await {
            Ok(frame) => frame,
            Err(linkdisk_proto::ProtoError::Io(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        };
        if let Err(err) = dispatch(&mut stream, &config.root, request, payload).await {
            warn!("请求处理失败: {err}");
            return Err(err);
        }
    }
}

async fn dispatch<S>(stream: &mut S, root: &Path, request: Envelope, payload: Vec<u8>) -> Result<()>
where
    S: AsyncWrite + Unpin,
{
    let id = request.id;
    let root = root.to_path_buf();
    let result = tokio::task::spawn_blocking(move || handle_fs(&root, request.body, payload))
        .await
        .map_err(|err| CoreError::Other(err.to_string()))?;

    match result {
        Ok((body, payload)) => {
            write_frame(stream, &Envelope { id, body }, &payload).await?;
        }
        Err(err) => {
            reply_err(stream, id, err.code(), &err.to_string()).await?;
        }
    }
    Ok(())
}

fn handle_fs(root: &Path, body: Message, payload: Vec<u8>) -> Result<(Message, Vec<u8>)> {
    match body {
        Message::List { path } => {
            let path = normalize_rel_path(&path)?;
            Ok((
                Message::ListOk {
                    entries: fsops::list_dir(root, &path)?,
                },
                Vec::new(),
            ))
        }
        Message::Stat { path } => {
            let path = normalize_rel_path(&path)?;
            Ok((
                Message::StatOk {
                    entry: fsops::stat_path(root, &path)?,
                },
                Vec::new(),
            ))
        }
        Message::Read { path, offset, len } => {
            let path = normalize_rel_path(&path)?;
            let (data, eof) = fsops::read_range(root, &path, offset, len)?;
            Ok((Message::ReadOk { eof }, data))
        }
        Message::Write {
            path,
            offset,
            truncate,
        } => {
            let path = normalize_rel_path(&path)?;
            let written = fsops::write_range(root, &path, offset, truncate, &payload)?;
            Ok((Message::WriteOk { written }, Vec::new()))
        }
        Message::Mkdir { path } => {
            let path = normalize_rel_path(&path)?;
            fsops::mkdir(root, &path)?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::Create { path } => {
            let path = normalize_rel_path(&path)?;
            fsops::create_file(root, &path)?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::Truncate { path, size } => {
            let path = normalize_rel_path(&path)?;
            fsops::truncate_file(root, &path, size)?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::Rename { from, to, replace } => {
            let from = normalize_rel_path(&from)?;
            let to = normalize_rel_path(&to)?;
            fsops::rename_path(root, &from, &to, replace)?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::Unlink { path } => {
            let path = normalize_rel_path(&path)?;
            fsops::unlink_to_trash(root, &path)?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::ListTrash => Ok((
            Message::ListTrashOk {
                entries: fsops::list_trash(root)?,
            },
            Vec::new(),
        )),
        Message::RestoreTrash { id } => {
            let path = fsops::restore_trash(root, &id)?;
            Ok((Message::RestoreTrashOk { path }, Vec::new()))
        }
        Message::EmptyTrash => {
            fsops::empty_trash(root)?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::Hello { .. } => Err(CoreError::protocol(
            ErrorCode::InvalidRequest,
            "握手已经完成",
        )),
        _ => Err(CoreError::protocol(
            ErrorCode::InvalidRequest,
            "服务端不接受该消息",
        )),
    }
}

async fn reply_err<S>(stream: &mut S, id: u64, code: ErrorCode, message: &str) -> Result<()>
where
    S: AsyncWrite + Unpin,
{
    write_frame(
        stream,
        &Envelope {
            id,
            body: Message::Err {
                code,
                message: message.to_string(),
            },
        },
        &[],
    )
    .await?;
    Ok(())
}
