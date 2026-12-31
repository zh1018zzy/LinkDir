use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use lount_proto::{DirEntry, RangeLockInfo, TrashEntry, VolumeStat, DEFAULT_CHUNK_SIZE};
use tokio::sync::Mutex;
use tokio::task::JoinSet;

use crate::client::Client;
use crate::error::{CoreError, Result};
use crate::invite::Invite;
use crate::lease::generate_client_id;
use crate::link::{merge_link_status, LinkStatus};
use crate::read_cache::{CacheConfig, CacheStats, FetchPlan, ReadCache};
use crate::session::ClientKind;
use crate::write_buffer::{
    PendingWrite, WriteBuffer, WriteStats, DEFAULT_WRITE_BUFFER_MAX_BYTES,
    DEFAULT_WRITE_FLUSH_INTERVAL, DEFAULT_WRITE_FLUSH_THRESHOLD,
};

type ClientOp<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

const RECONNECT_BUDGET: Duration = Duration::from_secs(12);
/// 单次前台读最多并发拉取的块数，与桌面端连接池大小一致。
const MAX_CONCURRENT_BLOCKS: usize = 4;
/// 后台预读一次最多连续拉取的块数，避免长时间占着连接。
const PREFETCH_BATCH_BLOCKS: usize = 4;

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
    /// 顺序读块缓存，命中时完全不走网络。
    cache: Arc<ReadCache>,
    /// 后台只允许有一个预读任务在跑，防止抢满连接池。
    prefetch_inflight: AtomicBool,
    /// 写回缓冲，把小写合并成大块刷出。
    writes: Arc<WriteBuffer>,
    /// 同一时刻只允许一个刷盘任务，避免同文件并发写乱序。
    flush_lock: Mutex<()>,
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
        Self::connect_with_cache(invite, pool_size, kind, CacheConfig::default()).await
    }

    /// 自定义读缓存配置。默认配置见 `CacheConfig::default`。
    pub async fn connect_with_cache(
        invite: Invite,
        pool_size: usize,
        kind: ClientKind,
        cache_config: CacheConfig,
    ) -> Result<Self> {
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
                cache: Arc::new(ReadCache::new(cache_config)),
                prefetch_inflight: AtomicBool::new(false),
                writes: Arc::new(WriteBuffer::new(
                    DEFAULT_WRITE_FLUSH_THRESHOLD,
                    DEFAULT_WRITE_BUFFER_MAX_BYTES,
                )),
                flush_lock: Mutex::new(()),
            }),
            share_name,
            writable,
        };
        share.spawn_heartbeat();
        share.spawn_write_flusher();
        Ok(share)
    }

    /// 读缓存统计，便于诊断命中率与实际拉取字节数。
    pub fn cache_stats(&self) -> CacheStats {
        self.inner.cache.stats()
    }

    /// 写回缓冲统计，便于诊断写合并效果与未落盘数据量。
    pub fn write_stats(&self) -> WriteStats {
        self.inner.writes.stats()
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
        let req_path = path.to_string();
        let mut entry = self
            .with_client(move |client| {
                let path = req_path.clone();
                Box::pin(async move { client.stat(&path).await })
            })
            .await?;
        // 未落盘的尾部写入也要体现在挂载层看到的文件大小里。
        if !entry.is_dir {
            if let Some(size) = self.inner.writes.known_size(&path) {
                if size > entry.size {
                    entry.size = size;
                }
            }
        }
        Ok(entry)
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
        let opened = self.inner.opens.lock().await.remove(&handle);
        let result = if let Some(opened) = opened {
            let close_result = self
                .with_client(move |client| {
                    Box::pin(async move { client.close_file(opened.remote_handle).await })
                })
                .await;
            // 写句柄关闭时把该路径的缓冲落盘，避免卸载后丢数据。
            if write {
                let flush_result = flush_path(&self.inner, &opened.path).await;
                close_result.and(flush_result)
            } else {
                close_result
            }
        } else {
            Ok(())
        };
        if write {
            self.inner.open_writes.fetch_sub(1, Ordering::SeqCst);
        }
        result
    }

    /// 按范围读取。顺序读走 256 KiB 对齐缓存，命中时零网络往返，
    /// 未命中时并发补齐所需的块，并在后台预读后续 4 MiB。
    pub async fn read_at(&self, path: &str, offset: u64, len: u32) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        // 尚未落盘的写优先覆盖远程内容，保证本挂载点读己写立即可见。
        let overlay = self.inner.writes.overlay(path, offset, len as usize);
        if overlay.len() == 1 && overlay[0].0 == 0 && overlay[0].1.len() == len as usize {
            return Ok(overlay.into_iter().next().expect("overlay").1);
        }
        let cache = &self.inner.cache;
        let clean = overlay.is_empty();
        let sequential = clean && cache.note_access(path, offset, len as usize);
        if clean && cache.needs_validation(path) {
            let entry = self.stat(path).await?;
            cache.set_validated(path, entry.generation);
        }
        if clean {
            if let Some(hit) = cache.read(path, offset, len as usize) {
                cache.record_hit();
                if sequential {
                    maybe_prefetch(&self.inner, path, offset + len as u64);
                }
                return Ok(hit);
            }
        }

        let plans = cache.plan_fetches(path, offset, len as usize, sequential);
        let mut fetched = Vec::with_capacity(plans.len());
        let mut remaining = plans.into_iter().peekable();
        while remaining.peek().is_some() {
            let mut set = JoinSet::new();
            for plan in remaining.by_ref().take(MAX_CONCURRENT_BLOCKS) {
                let inner = Arc::clone(&self.inner);
                let path = path.to_string();
                set.spawn(async move {
                    let (data, eof) = fetch_plan(&inner, &path, plan).await?;
                    Ok::<_, CoreError>((plan, data, eof))
                });
            }
            while let Some(item) = set.join_next().await {
                let (plan, data, eof) = item.map_err(|err| CoreError::Other(err.to_string()))??;
                fetched.push((plan, data, eof));
            }
        }

        fetched.sort_unstable_by_key(|(plan, _, _)| plan.offset);
        let mut out = Vec::with_capacity(len as usize);
        for (plan, data, eof) in fetched {
            if let Some(block_start) = plan.block_start {
                // 有未落盘写入时不缓存远端旧块，避免刷盘前污染读缓存。
                if clean {
                    cache.insert(path, block_start, data.clone(), eof, false);
                }
            }
            let from = plan.want_offset.min(data.len());
            let to = (plan.want_offset + plan.want_len).min(data.len());
            if to > from {
                out.extend_from_slice(&data[from..to]);
            }
        }
        for (from, bytes) in overlay {
            let to = from + bytes.len();
            if to > out.len() {
                out.resize(to, 0);
            }
            out[from..to].copy_from_slice(&bytes);
        }
        if sequential {
            maybe_prefetch(&self.inner, path, offset + out.len() as u64);
        }
        Ok(out)
    }

    /// 写入先进入写回缓冲，相邻小块自动合并，攒够阈值或 flush 时批量下发。
    pub async fn write_at(&self, path: &str, offset: u64, data: &[u8]) -> Result<u32> {
        let pending = self.inner.writes.insert(path, offset, data);
        if !pending.is_empty() {
            flush_pending(&self.inner, pending).await?;
        }
        Ok(data.len() as u32)
    }

    /// 把指定路径尚未落盘的数据刷到共享端。
    pub async fn flush(&self, path: &str) -> Result<()> {
        flush_path(&self.inner, path).await
    }

    /// 把所有路径尚未落盘的数据刷到共享端。
    pub async fn flush_all(&self) -> Result<()> {
        flush_all_inner(&self.inner).await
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
        // 整文件写回前先落盘同路径的缓冲，避免旧缓冲随后覆盖新内容。
        flush_path(&self.inner, path).await?;
        let req_path = path.to_string();
        let data = data.to_vec();
        self.with_client(move |client| {
            let path = req_path.clone();
            let data = data.clone();
            Box::pin(async move {
                client
                    .write_all_expecting(&path, &data, expected_generation)
                    .await
            })
        })
        .await?;
        self.inner.cache.invalidate(&path);
        Ok(())
    }

    pub async fn create_file(&self, path: &str) -> Result<()> {
        let req_path = path.to_string();
        self.with_client(move |client| {
            let path = req_path.clone();
            Box::pin(async move { client.create_file(&path).await })
        })
        .await?;
        self.inner.cache.invalidate(&path);
        Ok(())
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
        flush_path(&self.inner, path).await?;
        let req_path = path.to_string();
        self.with_client(move |client| {
            let path = req_path.clone();
            Box::pin(async move { client.truncate(&path, size).await })
        })
        .await?;
        self.inner.cache.invalidate(&path);
        Ok(())
    }

    pub async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        flush_path(&self.inner, from).await?;
        flush_path(&self.inner, to).await?;
        let from = from.to_string();
        let to = to.to_string();
        let req_from = from.clone();
        let req_to = to.clone();
        self.with_client(move |client| {
            let from = req_from.clone();
            let to = req_to.clone();
            Box::pin(async move { client.rename_replace(&from, &to, replace).await })
        })
        .await?;
        self.inner.cache.invalidate_prefix(&from);
        self.inner.cache.invalidate_prefix(&to);
        Ok(())
    }

    pub async fn unlink(&self, path: &str) -> Result<()> {
        flush_path(&self.inner, path).await?;
        let req_path = path.to_string();
        self.with_client(move |client| {
            let path = req_path.clone();
            Box::pin(async move { client.unlink(&path).await })
        })
        .await?;
        self.inner.cache.invalidate(&path);
        Ok(())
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

    /// 兜底刷盘：随机小改写攒不够阈值时，最多 1 秒后也会落盘。
    fn spawn_write_flusher(&self) {
        let inner = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(DEFAULT_WRITE_FLUSH_INTERVAL).await;
                let Some(inner) = inner.upgrade() else {
                    break;
                };
                if inner.writes.stats().buffered_bytes == 0 {
                    continue;
                }
                let _ = flush_all_inner(&inner).await;
            }
        });
    }

    /// 取出一条连接执行操作。连接断开后丢掉坏连接，并在短时间内反复重连。
    async fn with_client<T, F>(&self, op: F) -> Result<T>
    where
        F: for<'a> FnMut(&'a mut Client) -> ClientOp<'a, T>,
    {
        with_client_on(&self.inner, op).await
    }
}

/// 从连接池取一条连接执行操作。后台并发抓取和预读也复用这条逻辑。
async fn with_client_on<T, F>(inner: &Arc<RemoteInner>, mut op: F) -> Result<T>
where
    F: for<'a> FnMut(&'a mut Client) -> ClientOp<'a, T>,
{
    let mut client = match checkout(inner).await {
        Ok(client) => client,
        Err(err) if is_connection_error(&err) => {
            recover_inner(inner).await?;
            checkout(inner).await?
        }
        Err(err) => return Err(err),
    };
    match op(&mut client).await {
        Ok(value) => {
            checkin(inner, client).await;
            Ok(value)
        }
        Err(err) if is_connection_error(&err) => {
            drop(client);
            recover_inner(inner).await?;
            let mut client = checkout(inner).await?;
            match op(&mut client).await {
                Ok(value) => {
                    checkin(inner, client).await;
                    Ok(value)
                }
                Err(retry_err) => {
                    if !is_connection_error(&retry_err) {
                        checkin(inner, client).await;
                    }
                    Err(retry_err)
                }
            }
        }
        Err(err) => {
            checkin(inner, client).await;
            Err(err)
        }
    }
}

async fn checkout(inner: &RemoteInner) -> Result<Client> {
    if let Some(client) = inner.idle.lock().await.pop() {
        return Ok(client);
    }
    Client::connect_with_id(&inner.invite, &inner.client_id, inner.kind).await
}

async fn checkin(inner: &RemoteInner, client: Client) {
    let status = client.link_status();
    inner.idle.lock().await.push(client);
    *inner.last_link.lock().expect("link status mutex") = status;
}

/// 执行一次前台块抓取或预读块抓取。
async fn fetch_plan(inner: &Arc<RemoteInner>, path: &str, plan: FetchPlan) -> Result<(Vec<u8>, bool)> {
    let path = path.to_string();
    with_client_on(inner, move |client| {
        let path = path.clone();
        Box::pin(async move { client.read_range(&path, plan.offset, plan.len).await })
    })
    .await
    .map(|(eof, data)| {
        inner.cache.record_fetched(data.len());
        let eof = eof || data.len() < plan.len as usize;
        (data, eof)
    })
}

/// 顺序读时安排后台预读，失败或被卸载时自动放弃，不影响前台请求。
fn maybe_prefetch(inner: &Arc<RemoteInner>, path: &str, read_end: u64) {
    if inner.cache.take_prefetch_target(path, read_end).is_none() {
        return;
    }
    if inner
        .prefetch_inflight
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let weak = Arc::downgrade(inner);
    let path = path.to_string();
    tokio::spawn(async move {
        run_prefetch(weak, path, read_end).await;
    });
}

async fn run_prefetch(weak: Weak<RemoteInner>, path: String, start: u64) {
    let mut cursor = start;
    'outer: loop {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        // 每批都对齐当前访问方向：顺序前进时跟上新目标，随机跳走后立刻停下。
        let Some(target) = inner.cache.current_prefetch_target(&path) else {
            break;
        };
        if cursor >= target {
            break;
        }
        let blocks = inner
            .cache
            .prefetch_blocks(&path, cursor, target, PREFETCH_BATCH_BLOCKS);
        if blocks.is_empty() {
            break;
        }
        // 每批 4 块并发拉取，避免预读串行 16 个往返反被前台读反超。
        let mut set = JoinSet::new();
        for block_start in &blocks {
            let inner = Arc::clone(&inner);
            let path = path.clone();
            let block_start = *block_start;
            set.spawn(async move {
                let plan = FetchPlan {
                    offset: block_start,
                    len: DEFAULT_CHUNK_SIZE,
                    block_start: Some(block_start),
                    want_len: 0,
                    want_offset: 0,
                };
                let (data, eof) = fetch_plan(&inner, &path, plan).await?;
                inner.cache.insert(&path, block_start, data, eof, true);
                Ok::<_, CoreError>((block_start, eof))
            });
        }
        let mut eof_hit = false;
        while let Some(item) = set.join_next().await {
            match item {
                Ok(Ok((block_start, eof))) => {
                    cursor = cursor.max(block_start + DEFAULT_CHUNK_SIZE as u64);
                    if eof {
                        eof_hit = true;
                    }
                }
                _ => break 'outer,
            }
        }
        if eof_hit {
            break;
        }
    }
    if let Some(inner) = weak.upgrade() {
        inner.prefetch_inflight.store(false, Ordering::SeqCst);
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
                // 断线期间共享端文件可能已经变化，不能沿用旧缓存。
                inner.cache.invalidate_all();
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

async fn flush_path(inner: &Arc<RemoteInner>, path: &str) -> Result<()> {
    let _guard = inner.flush_lock.lock().await;
    let pending = inner.writes.take_path(path);
    flush_pending_locked(inner, pending).await
}

async fn flush_all_inner(inner: &Arc<RemoteInner>) -> Result<()> {
    let _guard = inner.flush_lock.lock().await;
    let pending = inner.writes.take_all();
    flush_pending_locked(inner, pending).await
}

async fn flush_pending(inner: &Arc<RemoteInner>, pending: Vec<PendingWrite>) -> Result<()> {
    let _guard = inner.flush_lock.lock().await;
    flush_pending_locked(inner, pending).await
}

/// 按 offset 升序刷盘；任一段失败时把剩余段放回缓冲，等待下一次重试。
async fn flush_pending_locked(
    inner: &Arc<RemoteInner>,
    pending: Vec<PendingWrite>,
) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    for (idx, item) in pending.iter().enumerate() {
        if let Err(err) = flush_one(inner, &item.path, item.offset, &item.data).await {
            inner.writes.restore(pending[idx..].to_vec());
            return Err(err);
        }
    }
    inner.writes.record_flushed(&pending);
    let mut paths: Vec<&str> = pending.iter().map(|item| item.path.as_str()).collect();
    paths.sort_unstable();
    paths.dedup();
    for path in paths {
        inner.cache.invalidate(path);
    }
    Ok(())
}

/// 把一段连续写入按 256 KiB 分块，每批最多 4 块并发发往共享端。
async fn flush_one(inner: &Arc<RemoteInner>, path: &str, offset: u64, data: &[u8]) -> Result<()> {
    let chunks: Vec<(u64, Vec<u8>)> = data
        .chunks(DEFAULT_CHUNK_SIZE as usize)
        .enumerate()
        .map(|(idx, chunk)| {
            (
                offset + idx as u64 * DEFAULT_CHUNK_SIZE as u64,
                chunk.to_vec(),
            )
        })
        .collect();
    let mut remaining = chunks.into_iter().peekable();
    while remaining.peek().is_some() {
        let mut set = JoinSet::new();
        for (chunk_offset, chunk) in remaining.by_ref().take(MAX_CONCURRENT_BLOCKS) {
            let inner = Arc::clone(inner);
            let path = path.to_string();
            set.spawn(async move {
                with_client_on(&inner, move |client| {
                    let path = path.clone();
                    let chunk = chunk.clone();
                    Box::pin(async move {
                        client.write_range(&path, chunk_offset, false, &chunk).await
                    })
                })
                .await
            });
        }
        while let Some(item) = set.join_next().await {
            item.map_err(|err| CoreError::Other(err.to_string()))??;
        }
    }
    Ok(())
}
