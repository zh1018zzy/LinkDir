use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lount_proto::{
    read_frame, write_frame, Envelope, ErrorCode, Message, DEFAULT_LEASE_TTL_MS, PROTOCOL_VERSION,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tracing::{info, warn};

use crate::error::{CoreError, Result};
use crate::fsops;
use crate::invite::tokens_equal;
use crate::lease::{validate_client_id, LeaseTable};
use crate::path::normalize_rel_path;
use crate::range_lock::{LockRequest, RangeLockTable};
use crate::session::{validate_client_name, AccessSession, ClientKind, SessionTable};
use crate::tls::{accept_tls, TlsIdentity};
use crate::transport::SessionStream;
use crate::version::VersionTable;
use crate::volume;

/// 共享服务配置。
#[derive(Clone)]
pub struct ShareConfig {
    pub root: PathBuf,
    pub token: String,
    /// 为 false 时，拿到共享码的人只能读取。
    pub writable: bool,
    pub bind: SocketAddr,
    pub share_name: String,
    pub tls: TlsIdentity,
    pub leases: Arc<LeaseTable>,
    pub versions: Arc<VersionTable>,
    pub range_locks: Arc<RangeLockTable>,
    pub sessions: Arc<SessionTable>,
    pub lease_ttl: Duration,
    /// 同文件写请求的串行化锁，见 `WriteLocks`。
    pub write_locks: Arc<WriteLocks>,
    /// 只读占用保护：其他设备以读方式打开文件时，拒绝本端修改/删除/改名。
    /// Windows 拿不到 LockFileEx 回调时的近似软锁，默认开启。
    pub read_guard: bool,
}

/// 同一文件的写请求必须串行执行：客户端会把 1 MiB 缓冲拆成 4 个并发 Write 帧，
/// 若不串行，前一块提交的新版本会让后一块的 `host_changed` 误判为共享端本机修改。
#[derive(Default)]
pub struct WriteLocks {
    inner: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl WriteLocks {
    pub fn for_path(&self, path: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut inner = self.inner.lock().expect("write locks mutex");
        inner.entry(path.to_string()).or_default().clone()
    }
}

impl ShareConfig {
    pub fn new(root: PathBuf, token: String, port: u16) -> Result<Self> {
        let root = crate::path::share_root(&root)?;
        let share_name = root
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| "share".into());
        let meta_dir = root.join(crate::path::META_DIR_NAME);
        let tls = TlsIdentity::load_or_generate(&meta_dir)?;
        Ok(Self {
            versions: Arc::new(VersionTable::load(&root)),
            root,
            token,
            writable: true,
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port),
            share_name,
            tls,
            leases: Arc::new(LeaseTable::new()),
            range_locks: Arc::new(RangeLockTable::new()),
            sessions: Arc::new(SessionTable::new()),
            lease_ttl: Duration::from_millis(DEFAULT_LEASE_TTL_MS),
            write_locks: Arc::new(WriteLocks::default()),
            read_guard: true,
        })
    }

    pub fn fingerprint(&self) -> &str {
        self.tls.fingerprint()
    }

    /// 当前仍连着的访问会话，并附上写租约和范围锁。
    pub fn access_sessions(&self) -> Vec<AccessSession> {
        self.sessions
            .snapshot()
            .into_iter()
            .map(|session| AccessSession {
                write_paths: self.leases.write_paths_for(&session.client_id),
                lock_paths: self.range_locks.paths_for(&session.client_id),
                read_paths: self.leases.read_paths_for(&session.client_id),
                client_id: session.client_id,
                kind: session.kind,
                name: session.name,
                transport: session.transport,
                peer: session.peer,
                path: session.path,
                rtt_ms: session.rtt_ms,
                connections: session.connections,
                connected_secs: session.connected_secs,
                idle_secs: session.idle_secs,
            })
            .collect()
    }

    /// 断开一个访问会话，并立刻释放它的写租约和范围锁。
    pub fn kick_session(&self, client_id: &str) -> Result<()> {
        self.sessions.kick(client_id)?;
        self.leases.drop_client(client_id);
        self.range_locks.drop_client(client_id);
        Ok(())
    }
}

/// 启动共享服务，直到进程退出。
pub async fn serve(config: ShareConfig) -> Result<()> {
    config.leases.set_read_guard(config.read_guard);
    let listener = TcpListener::bind(config.bind).await?;
    let local = listener.local_addr()?;
    info!("共享已监听 {local}，根目录 {}", config.root.display());
    let acceptor = config.tls.acceptor()?;
    let config = Arc::new(config);
    spawn_lease_sweeper(Arc::clone(&config));

    loop {
        let (stream, peer) = listener.accept().await?;
        let config = Arc::clone(&config);
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_tcp_client(stream, acceptor, config, peer).await {
                warn!("客户端 {peer} 结束: {err}");
            }
        });
    }
}

/// 绑定到指定地址并返回实际端口，供测试使用。
pub async fn serve_on(
    config: ShareConfig,
) -> Result<(SocketAddr, tokio::task::JoinHandle<Result<()>>)> {
    config.leases.set_read_guard(config.read_guard);
    let listener = TcpListener::bind(config.bind).await?;
    let local = listener.local_addr()?;
    let acceptor = config.tls.acceptor()?;
    let config = Arc::new(config);
    spawn_lease_sweeper(Arc::clone(&config));
    let handle = tokio::spawn(async move {
        loop {
            let (stream, peer) = listener.accept().await?;
            let config = Arc::clone(&config);
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Err(err) = handle_tcp_client(stream, acceptor, config, peer).await {
                    warn!("客户端 {peer} 结束: {err}");
                }
            });
        }
    });
    Ok((local, handle))
}

fn spawn_lease_sweeper(config: Arc<ShareConfig>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        loop {
            ticker.tick().await;
            config.leases.sweep();
            config.range_locks.sweep();
            revoke_host_changed_leases(&config);
        }
    });
}

fn revoke_host_changed_leases(config: &ShareConfig) {
    for path in config.leases.write_paths() {
        if config
            .versions
            .host_changed(&config.root, &path)
            .unwrap_or(false)
        {
            let _ = config.versions.observe(&config.root, &path);
            config.leases.revoke_path(&path);
        }
    }
}

async fn handle_tcp_client(
    stream: TcpStream,
    acceptor: tokio_rustls::TlsAcceptor,
    config: Arc<ShareConfig>,
    peer: SocketAddr,
) -> Result<()> {
    stream.set_nodelay(true)?;
    let tls = accept_tls(&acceptor, stream).await?;
    let stream = SessionStream::lan_server(tls);
    let path_reader = stream.path_reader();
    handle_client(stream, config, "lan", peer.to_string(), path_reader).await
}

pub(crate) async fn handle_client<S>(
    mut stream: S,
    config: Arc<ShareConfig>,
    transport: &str,
    peer: String,
    path_reader: crate::link::PathReader,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (hello, _) = read_frame(&mut stream).await?;
    match hello.body {
        Message::Hello {
            version,
            token,
            client_id,
            client_kind,
            client_name,
        } => {
            if version != PROTOCOL_VERSION {
                reply_err(
                    &mut stream,
                    hello.id,
                    ErrorCode::UnsupportedVersion,
                    &format!(
                        "协议版本不匹配：共享端协议 {PROTOCOL_VERSION}，当前设备协议 {version}，请将两端升级到同一版本"
                    ),
                )
                .await?;
                return Ok(());
            }
            if !tokens_equal(&token, &config.token) {
                reply_err(&mut stream, hello.id, ErrorCode::Unauthorized, "共享码无效").await?;
                return Ok(());
            }
            if let Err(err) = validate_client_id(&client_id) {
                reply_err(&mut stream, hello.id, err.code(), &err.to_string()).await?;
                return Ok(());
            }
            if let Err(err) = validate_client_name(&client_name) {
                reply_err(&mut stream, hello.id, err.code(), &err.to_string()).await?;
                return Ok(());
            }
            if config.sessions.is_kicked(&client_id) {
                reply_err(
                    &mut stream,
                    hello.id,
                    ErrorCode::Unauthorized,
                    "会话已被共享端断开",
                )
                .await?;
                return Ok(());
            }
            write_frame(
                &mut stream,
                &Envelope {
                    id: hello.id,
                    body: Message::HelloOk {
                        version: PROTOCOL_VERSION,
                        share_name: config.share_name.clone(),
                        lease_ttl_ms: config.lease_ttl.as_millis() as u64,
                        writable: config.writable,
                    },
                },
                &[],
            )
            .await?;
            let guard = config.sessions.join(
                &client_id,
                ClientKind::parse(&client_kind),
                &client_name,
                transport,
                &peer,
                path_reader,
            );
            info!(
                "访问会话接入 {} {} {} {}",
                client_id,
                ClientKind::parse(&client_kind).as_str(),
                client_name,
                peer
            );
            let result =
                serve_session(stream, Arc::clone(&config), client_id.clone(), guard.kick_notify())
                    .await;
            drop(guard);
            // 最后一条连接断开后立刻释放该客户端的打开句柄、写租约和范围锁；
            // 读句柄没有超时回收，不在这里清掉会让只读占用保护一直挡住其他设备。
            if !config.sessions.has_connections(&client_id) {
                config.leases.drop_client(&client_id);
                config.range_locks.drop_client(&client_id);
            }
            return result;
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
}

async fn serve_session<S>(
    mut stream: S,
    config: Arc<ShareConfig>,
    client_id: String,
    kick: Arc<tokio::sync::Notify>,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        if config.sessions.is_kicked(&client_id) {
            return Ok(());
        }
        let kicked = kick.notified();
        tokio::pin!(kicked);
        let (request, payload) = tokio::select! {
            _ = &mut kicked => return Ok(()),
            frame = read_frame(&mut stream) => match frame {
                Ok(frame) => frame,
                Err(lount_proto::ProtoError::Io(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(());
                }
                Err(err) => return Err(err.into()),
            },
        };
        config.sessions.touch(&client_id);
        if let Err(err) = dispatch(&mut stream, &config, &client_id, request, payload).await {
            warn!("请求处理失败: {err}");
            return Err(err);
        }
    }
}

async fn dispatch<S>(
    stream: &mut S,
    config: &ShareConfig,
    client_id: &str,
    request: Envelope,
    payload: Vec<u8>,
) -> Result<()>
where
    S: AsyncWrite + Unpin,
{
    let id = request.id;
    let root = config.root.clone();
    let leases = Arc::clone(&config.leases);
    let versions = Arc::clone(&config.versions);
    let range_locks = Arc::clone(&config.range_locks);
    let lease_ttl = config.lease_ttl;
    let writable = config.writable;
    let client_id = client_id.to_string();
    let write_guard = match &request.body {
        Message::Write { path, .. } => match normalize_rel_path(path) {
            Ok(path) => Some(config.write_locks.for_path(&path).lock_owned().await),
            Err(_) => None,
        },
        _ => None,
    };
    let result = tokio::task::spawn_blocking(move || {
        handle_fs(
            &root,
            &leases,
            &versions,
            &range_locks,
            lease_ttl,
            writable,
            &client_id,
            request.body,
            payload,
        )
    })
    .await
    .map_err(|err| CoreError::Other(err.to_string()));
    drop(write_guard);
    let result = result?;

    match result {
        Ok((body, payload)) => {
            if let Err(err) = write_frame(stream, &Envelope { id, body }, &payload).await {
                // 目录项过多时 JSON 会超限。先回错误，避免客户端一直等这一帧。
                let message = match err {
                    lount_proto::ProtoError::JsonTooLarge(_) => "目录内容过多，无法一次列出",
                    _ => "响应发送失败",
                };
                reply_err(stream, id, ErrorCode::Io, message).await?;
                if matches!(
                    err,
                    lount_proto::ProtoError::JsonTooLarge(_)
                        | lount_proto::ProtoError::PayloadTooLarge(_)
                ) {
                    return Ok(());
                }
                return Err(err.into());
            }
        }
        Err(err) => {
            reply_err(stream, id, err.code(), &err.to_string()).await?;
        }
    }
    Ok(())
}

fn handle_fs(
    root: &Path,
    leases: &LeaseTable,
    versions: &VersionTable,
    range_locks: &RangeLockTable,
    lease_ttl: Duration,
    writable: bool,
    client_id: &str,
    body: Message,
    payload: Vec<u8>,
) -> Result<(Message, Vec<u8>)> {
    if !writable && needs_write(&body) {
        return Err(CoreError::protocol(
            ErrorCode::ReadOnly,
            "这份共享是只读的",
        ));
    }
    match body {
        Message::List { path } => {
            let path = normalize_rel_path(&path)?;
            let mut entries = fsops::list_dir(root, &path)?;
            let stamps: Vec<(String, u64, u64)> = entries
                .iter()
                .filter(|entry| !entry.is_dir)
                .map(|entry| (entry.path.clone(), entry.size, entry.modified_unix_ms))
                .collect();
            let generations = versions.observe_stamps(&stamps);
            let mut index = 0;
            for entry in &mut entries {
                if !entry.is_dir {
                    entry.generation = generations[index];
                    index += 1;
                }
            }
            Ok((Message::ListOk { entries }, Vec::new()))
        }
        Message::Stat { path } => {
            let path = normalize_rel_path(&path)?;
            let mut entry = fsops::stat_path(root, &path)?;
            if !entry.is_dir {
                entry.generation = versions.observe(root, &path)?;
            }
            Ok((Message::StatOk { entry }, Vec::new()))
        }
        Message::StatFs => Ok((
            Message::StatFsOk {
                volume: volume::volume_stat(root)?,
            },
            Vec::new(),
        )),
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
            reject_if_host_changed(root, leases, versions, &path)?;
            leases.authorize_write(root, client_id, &path, lease_ttl)?;
            versions.check_write(root, &path, None)?;
            let (written, size) = fsops::write_range(root, &path, offset, truncate, &payload)?;
            versions.commit_remote(root, &path)?;
            Ok((Message::WriteOk { written, size }, Vec::new()))
        }
        Message::Mkdir { path } => {
            let path = normalize_rel_path(&path)?;
            fsops::mkdir(root, &path)?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::Create { path } => {
            let path = normalize_rel_path(&path)?;
            fsops::create_file(root, &path)?;
            versions.commit_remote(root, &path)?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::Open {
            path,
            write,
            expected_generation,
        } => {
            let path = normalize_rel_path(&path)?;
            if write {
                reject_if_host_changed(root, leases, versions, &path)?;
                versions.check_write(root, &path, expected_generation)?;
            }
            let handle = leases.open(root, client_id, &path, write, lease_ttl)?;
            if write {
                versions.begin_write(root, &path)?;
            }
            Ok((Message::OpenOk { handle }, Vec::new()))
        }
        Message::Close { handle } => {
            leases.close(client_id, handle)?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::Renew => {
            leases.renew(client_id, lease_ttl);
            range_locks.renew(client_id, lease_ttl);
            Ok((Message::Ok, Vec::new()))
        }
        Message::Lock {
            path,
            owner,
            start,
            end,
            exclusive,
            wait,
            pid,
            flock,
        } => {
            let path = normalize_rel_path(&path)?;
            range_locks.lock(
                root,
                LockRequest {
                    client_id,
                    path: &path,
                    owner,
                    start,
                    end,
                    exclusive,
                    wait,
                    pid,
                    flock,
                    ttl: lease_ttl,
                },
            )?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::Unlock {
            path,
            owner,
            start,
            end,
            flock,
        } => {
            let path = normalize_rel_path(&path)?;
            range_locks.unlock(client_id, &path, owner, start, end, flock)?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::TestLock {
            path,
            owner,
            start,
            end,
            exclusive,
            flock,
        } => {
            let path = normalize_rel_path(&path)?;
            let conflict =
                range_locks.test(client_id, &path, owner, start, end, exclusive, flock)?;
            Ok((Message::TestLockOk { conflict }, Vec::new()))
        }
        Message::Truncate { path, size } => {
            let path = normalize_rel_path(&path)?;
            reject_if_host_changed(root, leases, versions, &path)?;
            leases.authorize_write(root, client_id, &path, lease_ttl)?;
            versions.check_write(root, &path, None)?;
            fsops::truncate_file(root, &path, size)?;
            versions.commit_remote(root, &path)?;
            Ok((Message::Ok, Vec::new()))
        }
        Message::Rename { from, to, replace } => {
            let from = normalize_rel_path(&from)?;
            let to = normalize_rel_path(&to)?;
            leases.authorize_exclusive_path(client_id, &from)?;
            leases.authorize_exclusive_path(client_id, &to)?;
            fsops::rename_path(root, &from, &to, replace)?;
            leases.rename_path(&from, &to);
            range_locks.rename_path(&from, &to);
            versions.rename_path(&from, &to);
            Ok((Message::Ok, Vec::new()))
        }
        Message::Unlink { path } => {
            let path = normalize_rel_path(&path)?;
            leases.authorize_exclusive_path(client_id, &path)?;
            fsops::unlink_to_trash(root, &path)?;
            leases.forget_path(&path);
            range_locks.forget_path(&path);
            versions.forget_path(&path);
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
        Message::Hello { .. } | Message::HelloOk { .. } => Err(CoreError::protocol(
            ErrorCode::InvalidRequest,
            "握手已经完成",
        )),
        _ => Err(CoreError::protocol(
            ErrorCode::InvalidRequest,
            "服务端不接受该消息",
        )),
    }
}

fn needs_write(body: &Message) -> bool {
    match body {
        Message::Write { .. }
        | Message::Mkdir { .. }
        | Message::Create { .. }
        | Message::Truncate { .. }
        | Message::Rename { .. }
        | Message::Unlink { .. }
        | Message::RestoreTrash { .. }
        | Message::EmptyTrash => true,
        Message::Open { write, .. } => *write,
        Message::Lock { exclusive, .. } => *exclusive,
        _ => false,
    }
}

fn reject_if_host_changed(
    root: &Path,
    leases: &LeaseTable,
    versions: &VersionTable,
    path: &str,
) -> Result<()> {
    if leases.has_write_lease(path) && versions.host_changed(root, path)? {
        let _ = versions.observe(root, path);
        leases.revoke_path(path);
        return Err(CoreError::protocol(
            ErrorCode::Conflict,
            "文件已被其他设备或共享端本机修改",
        ));
    }
    Ok(())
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
