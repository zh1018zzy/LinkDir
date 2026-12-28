use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use linkdir_proto::{DirEntry, RangeLockInfo, TrashEntry, VolumeStat, DEFAULT_CHUNK_SIZE};
use tokio::sync::Mutex;

use crate::client::Client;
use crate::error::{CoreError, Result};
use crate::invite::Invite;
use crate::lease::generate_client_id;
use crate::link::{merge_link_status, LinkStatus};
use crate::session::ClientKind;

type ClientOp<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

const RECONNECT_BUDGET: Duration = Duration::from_secs(12);

/// 挂载端使用的远程共享句柄。内部维护少量连接，避免资源管理器并发访问时互相堵住。
pub struct RemoteShare {
    inner: Arc<RemoteInner>,
    pub share_name: String,
    pub writable: bool,
}

struct RemoteInner {
    invite: Invite,
    idle: Mutex<Vec<Client>>,
    client_id: String,
    kind: ClientKind,
    lease_ttl_ms: u64,
    open_writes: AtomicUsize,
    next_handle: AtomicU64,
    /// 挂载端仍打开的文件。断线重连后按这些记录重新打开。
    opens: Mutex<HashMap<u64, OpenedFile>>,
    /// 当前仍持有的范围锁，重连后重新申请。
    held_locks: Mutex<Vec<HeldRangeLock>>,
    /// 最近一次看到的网络路径。连接都忙着时，界面仍能显示这份状态。
    last_link: std::sync::Mutex<LinkStatus>,
    reconnect: Mutex<()>,
}

#[derive(Clone)]
struct OpenedFile {
    path: String,
    write: bool,
    remote_handle: u64,
}

#[derive(Clone)]
struct HeldRangeLock {
    path: String,
    owner: u64,
    start: u64,
    end: u64,
    exclusive: bool,
    pid: u32,
    flock: bool,
}

impl RemoteShare {
    pub async fn connect(invite: Invite, pool_size: usize) -> Result<Self> {
        Self::connect_as(invite, pool_size, ClientKind::Mount).await
    }

    /// 按访问方式连接。挂载、命令行和手机在共享端会显示成不同会话。
    pub async fn connect_as(invite: Invite, pool_size: usize, kind: ClientKind) -> Result<Self> {
        let pool_size = pool_size.max(1);
        let client_id = generate_client_id();
        let mut idle = Vec::with_capacity(pool_size);
        let mut share_name = String::new();
        let mut lease_ttl_ms = 30_000;
        let mut writable = true;
        for _ in 0..pool_size {
            let client = Client::connect_with_id(&invite, &client_id, kind).await?;
            share_name = client.share_name.clone();
            lease_ttl_ms = client.lease_ttl_ms;
            writable = client.writable;
            idle.push(client);
        }
        let last_link = merge_link_status(idle.iter().map(Client::link_status));
        let share = Self {
            inner: Arc::new(RemoteInner {
                invite,
                idle: Mutex::new(idle),
                client_id,
                kind,
                lease_ttl_ms,
                open_writes: AtomicUsize::new(0),
                next_handle: AtomicU64::new(1),
                opens: Mutex::new(HashMap::new()),
                held_locks: Mutex::new(Vec::new()),
                last_link: std::sync::Mutex::new(last_link),
                reconnect: Mutex::new(()),
            }),
            share_name,
            writable,
        };
        share.spawn_heartbeat();
        Ok(share)
    }

    /// 挂载或手机访问此刻走的网络路径。打洞成功后会从中继切到直连。
    pub fn link_status(&self) -> LinkStatus {
        if let Ok(idle) = self.inner.idle.try_lock() {
            if !idle.is_empty() {
                let merged = merge_link_status(idle.iter().map(Client::link_status));
                *self.inner.last_link.lock().expect("link status mutex") = merged.clone();
                return merged;
            }
        }
        self.inner
            .last_link
            .lock()
            .expect("link status mutex")
            .clone()
    }

    pub async fn list(&self, path: &str) -> Result<Vec<DirEntry>> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.list(&path).await })
        })
        .await
    }

    pub async fn stat_fs(&self) -> Result<VolumeStat> {
        self.with_client(|client| Box::pin(async move { client.stat_fs().await }))
            .await
    }

    pub async fn stat(&self, path: &str) -> Result<DirEntry> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.stat(&path).await })
        })
        .await
    }

    pub async fn open(&self, path: &str, write: bool) -> Result<u64> {
        let path_owned = path.to_string();
        let remote_handle = self
            .with_client({
                let path_owned = path_owned.clone();
                move |client| {
                    let path_owned = path_owned.clone();
                    Box::pin(async move { client.open_file(&path_owned, write).await })
                }
            })
            .await?;
        let handle = self.inner.next_handle.fetch_add(1, Ordering::SeqCst);
        self.inner.opens.lock().await.insert(
            handle,
            OpenedFile {
                path: path_owned,
                write,
                remote_handle,
            },
        );
        if write {
            self.inner.open_writes.fetch_add(1, Ordering::SeqCst);
        }
        Ok(handle)
    }

    pub async fn close(&self, handle: u64, write: bool) -> Result<()> {
        let remote_handle = self
            .inner
            .opens
            .lock()
            .await
            .remove(&handle)
            .map(|opened| opened.remote_handle);
        let result = if let Some(remote_handle) = remote_handle {
            self.with_client(move |client| {
                Box::pin(async move { client.close_file(remote_handle).await })
            })
            .await
        } else {
            Ok(())
        };
        if write {
            self.inner.open_writes.fetch_sub(1, Ordering::SeqCst);
        }
        result
    }

    pub async fn read_at(&self, path: &str, offset: u64, len: u32) -> Result<Vec<u8>> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { read_at_client(client, &path, offset, len).await })
        })
        .await
    }

    pub async fn write_at(&self, path: &str, offset: u64, data: &[u8]) -> Result<u32> {
        let path = path.to_string();
        let data = data.to_vec();
        self.with_client(move |client| {
            let path = path.clone();
            let data = data.clone();
            Box::pin(async move { write_at_client(client, &path, offset, &data).await })
        })
        .await
    }

    /// 整文件写回。手机端和一次性上传走这条路径，写完立即释放租约。
    pub async fn put_bytes(&self, path: &str, data: &[u8]) -> Result<()> {
        self.put_bytes_expecting(path, data, None).await
    }

    pub async fn put_bytes_expecting(
        &self,
        path: &str,
        data: &[u8],
        expected_generation: Option<u64>,
    ) -> Result<()> {
        let path = path.to_string();
        let data = data.to_vec();
        self.with_client(move |client| {
            let path = path.clone();
            let data = data.clone();
            Box::pin(async move {
                client
                    .write_all_expecting(&path, &data, expected_generation)
                    .await
            })
        })
        .await
    }

    pub async fn create_file(&self, path: &str) -> Result<()> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.create_file(&path).await })
        })
        .await
    }

    pub async fn mkdir(&self, path: &str) -> Result<()> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.mkdir(&path).await })
        })
        .await
    }

    pub async fn truncate(&self, path: &str, size: u64) -> Result<()> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.truncate(&path, size).await })
        })
        .await
    }

    pub async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        let from = from.to_string();
        let to = to.to_string();
        self.with_client(move |client| {
            let from = from.clone();
            let to = to.clone();
            Box::pin(async move { client.rename_replace(&from, &to, replace).await })
        })
        .await
    }

    pub async fn unlink(&self, path: &str) -> Result<()> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.unlink(&path).await })
        })
        .await
    }

    pub async fn list_trash(&self) -> Result<Vec<TrashEntry>> {
        self.with_client(|client| Box::pin(async move { client.list_trash().await }))
            .await
    }

    pub async fn restore_trash(&self, id: &str) -> Result<String> {
        let id = id.to_string();
        self.with_client(move |client| {
            let id = id.clone();
            Box::pin(async move { client.restore_trash(&id).await })
        })
        .await
    }

    pub async fn empty_trash(&self) -> Result<()> {
        self.with_client(|client| Box::pin(async move { client.empty_trash().await }))
            .await
    }

    pub async fn lock_range(
        &self,
        path: &str,
        owner: u64,
        start: u64,
        end: u64,
        exclusive: bool,
        wait: bool,
        pid: u32,
        flock: bool,
    ) -> Result<()> {
        let path = path.to_string();
        self.with_client({
            let path = path.clone();
            move |client| {
                let path = path.clone();
                Box::pin(async move {
                    client
                        .lock_range(&path, owner, start, end, exclusive, wait, pid, flock)
                        .await
                })
            }
        })
        .await?;
        self.inner.held_locks.lock().await.push(HeldRangeLock {
            path,
            owner,
            start,
            end,
            exclusive,
            pid,
            flock,
        });
        Ok(())
    }

    pub async fn unlock_range(
        &self,
        path: &str,
        owner: u64,
        start: u64,
        end: u64,
        flock: bool,
    ) -> Result<()> {
        let path_owned = path.to_string();
        self.with_client({
            let path_owned = path_owned.clone();
            move |client| {
                let path_owned = path_owned.clone();
                Box::pin(async move {
                    client
                        .unlock_range(&path_owned, owner, start, end, flock)
                        .await
                })
            }
        })
        .await?;
        self.inner.held_locks.lock().await.retain(|lock| {
            !(lock.path == path_owned
                && lock.owner == owner
                && lock.flock == flock
                && lock.start == start
                && lock.end == end)
        });
        Ok(())
    }

    pub async fn test_lock(
        &self,
        path: &str,
        owner: u64,
        start: u64,
        end: u64,
        exclusive: bool,
        flock: bool,
    ) -> Result<Option<RangeLockInfo>> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move {
                client
                    .test_lock(&path, owner, start, end, exclusive, flock)
                    .await
            })
        })
        .await
    }

    fn spawn_heartbeat(&self) {
        let inner = Arc::downgrade(&self.inner);
        let interval = Duration::from_millis((self.inner.lease_ttl_ms / 3).max(1_000));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(inner) = inner.upgrade() else {
                    break;
                };
                let _ = keep_alive(&inner).await;
            }
        });
    }

    /// 取出一条连接执行操作。连接断开后丢掉坏连接，并在短时间内反复重连。
    async fn with_client<T, F>(&self, mut op: F) -> Result<T>
    where
        F: for<'a> FnMut(&'a mut Client) -> ClientOp<'a, T>,
    {
        let mut client = match self.checkout().await {
            Ok(client) => client,
            Err(err) if is_connection_error(&err) => {
                self.recover().await?;
                self.checkout().await?
            }
            Err(err) => return Err(err),
        };
        match op(&mut client).await {
            Ok(value) => {
                self.checkin(client).await;
                Ok(value)
            }
            Err(err) if is_connection_error(&err) => {
                drop(client);
                self.recover().await?;
                let mut client = self.checkout().await?;
                match op(&mut client).await {
                    Ok(value) => {
                        self.checkin(client).await;
                        Ok(value)
                    }
                    Err(retry_err) => {
                        if !is_connection_error(&retry_err) {
                            self.checkin(client).await;
                        }
                        Err(retry_err)
                    }
                }
            }
            Err(err) => {
                self.checkin(client).await;
                Err(err)
            }
        }
    }

    async fn checkout(&self) -> Result<Client> {
        if let Some(client) = self.inner.idle.lock().await.pop() {
            return Ok(client);
        }
        Client::connect_with_id(&self.inner.invite, &self.inner.client_id, self.inner.kind).await
    }

    async fn checkin(&self, client: Client) {
        let status = client.link_status();
        self.inner.idle.lock().await.push(client);
        *self.inner.last_link.lock().expect("link status mutex") = status;
    }

    async fn recover(&self) -> Result<()> {
        recover_inner(&self.inner).await
    }
}

async fn keep_alive(inner: &RemoteInner) -> Result<()> {
    let holding = inner.open_writes.load(Ordering::SeqCst) > 0
        || !inner.held_locks.lock().await.is_empty()
        || !inner.opens.lock().await.is_empty();
    let mut client = if let Some(client) = inner.idle.lock().await.pop() {
        client
    } else if holding {
        match connect_client(inner).await {
            Ok(client) => client,
            Err(err) if is_connection_error(&err) => {
                recover_inner(inner).await?;
                return Ok(());
            }
            Err(err) => return Err(err),
        }
    } else {
        return Ok(());
    };

    let result = if holding {
        client.renew_leases().await
    } else {
        client.stat_fs().await.map(|_| ())
    };
    match result {
        Ok(()) => {
            let status = client.link_status();
            inner.idle.lock().await.push(client);
            *inner.last_link.lock().expect("link status mutex") = status;
            Ok(())
        }
        Err(err) if is_connection_error(&err) => {
            drop(client);
            recover_inner(inner).await
        }
        Err(err) => {
            inner.idle.lock().await.push(client);
            Err(err)
        }
    }
}

async fn recover_inner(inner: &RemoteInner) -> Result<()> {
    let _guard = inner.reconnect.lock().await;
    inner.idle.lock().await.clear();
    let deadline = Instant::now() + RECONNECT_BUDGET;
    let mut delay = Duration::from_millis(200);
    loop {
        match connect_client(inner).await {
            Ok(mut client) => {
                restore_session(inner, &mut client).await?;
                let status = client.link_status();
                inner.idle.lock().await.push(client);
                *inner.last_link.lock().expect("link status mutex") = status;
                return Ok(());
            }
            Err(err) if is_connection_error(&err) && Instant::now() < deadline => {
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(2));
            }
            Err(err) => return Err(err),
        }
    }
}

async fn connect_client(inner: &RemoteInner) -> Result<Client> {
    Client::connect_with_id(&inner.invite, &inner.client_id, inner.kind).await
}

async fn restore_session(inner: &RemoteInner, client: &mut Client) -> Result<()> {
    let opens: Vec<(u64, OpenedFile)> = inner
        .opens
        .lock()
        .await
        .iter()
        .map(|(handle, opened)| (*handle, opened.clone()))
        .collect();
    for (handle, opened) in opens {
        let _ = client.close_file(opened.remote_handle).await;
        match client.open_file(&opened.path, opened.write).await {
            Ok(remote_handle) => {
                if let Some(current) = inner.opens.lock().await.get_mut(&handle) {
                    current.remote_handle = remote_handle;
                }
            }
            Err(err) if opened.write => return Err(err),
            Err(_) => {}
        }
    }

    let locks = inner.held_locks.lock().await.clone();
    for lock in locks {
        let _ = client
            .lock_range(
                &lock.path,
                lock.owner,
                lock.start,
                lock.end,
                lock.exclusive,
                false,
                lock.pid,
                lock.flock,
            )
            .await;
    }
    let _ = client.renew_leases().await;
    Ok(())
}

/// 网络层失败才重连。业务错误例如文件不存在，连接本身仍然可用。
fn is_connection_error(err: &CoreError) -> bool {
    matches!(err, CoreError::Io(_) | CoreError::Proto(_))
}

async fn read_at_client(client: &mut Client, path: &str, offset: u64, len: u32) -> Result<Vec<u8>> {
    let mut remaining = len;
    let mut cursor = offset;
    let mut out = Vec::new();
    while remaining > 0 {
        let chunk_len = remaining.min(DEFAULT_CHUNK_SIZE);
        let (eof, chunk) = client.read_range(path, cursor, chunk_len).await?;
        let read = chunk.len() as u32;
        cursor += read as u64;
        remaining = remaining.saturating_sub(read);
        out.extend_from_slice(&chunk);
        if eof || read == 0 {
            break;
        }
    }
    Ok(out)
}

async fn write_at_client(client: &mut Client, path: &str, offset: u64, data: &[u8]) -> Result<u32> {
    if data.is_empty() {
        return Ok(0);
    }
    let mut written = 0u32;
    let mut cursor = offset;
    for chunk in data.chunks(DEFAULT_CHUNK_SIZE as usize) {
        written += client.write_range(path, cursor, false, chunk).await?;
        cursor += chunk.len() as u64;
    }
    Ok(written)
}
