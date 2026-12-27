//! 共享端咨询范围锁。
//!
//! POSIX `fcntl` 锁和 BSD `flock` 分开记账。锁是咨询性的：不阻止未加锁的读写，
//! 只协调同样会加锁的客户端。锁随续租存活，超时、解锁或路径删除后释放。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use linkdisk_proto::{ErrorCode, RangeLockInfo};

use crate::error::{CoreError, Result};
use crate::path::resolve_in_root;

/// 把 FUSE 传来的末端收成内部使用的无穷大标记。
pub fn normalize_lock_end(end: u64) -> u64 {
    if end >= i64::MAX as u64 {
        u64::MAX
    } else {
        end
    }
}

/// 共享端全局范围锁表。局域网和跨网连接共用一份。
pub struct RangeLockTable {
    inner: Mutex<RangeLockInner>,
}

struct RangeLockInner {
    files: HashMap<String, Vec<HeldLock>>,
}

#[derive(Debug, Clone)]
struct HeldLock {
    client_id: String,
    owner: u64,
    start: u64,
    end: u64,
    exclusive: bool,
    flock: bool,
    pid: u32,
    expires_at: Instant,
}

/// 一次加锁请求。
pub struct LockRequest<'a> {
    pub client_id: &'a str,
    pub path: &'a str,
    pub owner: u64,
    pub start: u64,
    pub end: u64,
    pub exclusive: bool,
    pub wait: bool,
    pub pid: u32,
    pub flock: bool,
    pub ttl: Duration,
}

impl RangeLockTable {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(RangeLockInner {
                files: HashMap::new(),
            }),
        }
    }

    /// 申请或转换锁。非阻塞失败返回 `WouldBlock`；阻塞请求会等到冲突消失。
    pub fn lock(&self, root: &Path, request: LockRequest<'_>) -> Result<()> {
        ensure_lockable(root, request.path)?;
        let end = normalize_lock_end(request.end);
        validate_range(request.start, end)?;
        loop {
            match self.try_lock(
                request.client_id,
                request.path,
                request.owner,
                request.start,
                end,
                request.exclusive,
                request.pid,
                request.flock,
                request.ttl,
            ) {
                Ok(()) => return Ok(()),
                Err(err) if request.wait && err.code() == ErrorCode::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// 释放锁主人在指定范围内的锁。没有持锁时也视为成功。
    pub fn unlock(
        &self,
        client_id: &str,
        path: &str,
        owner: u64,
        start: u64,
        end: u64,
        flock: bool,
    ) -> Result<()> {
        let end = normalize_lock_end(end);
        validate_range(start, end)?;
        let mut inner = self.lock_inner();
        inner.sweep();
        inner.unlock_range(client_id, path, owner, start, end, flock);
        Ok(())
    }

    /// 查询会挡住这次加锁的第一把冲突锁。
    pub fn test(
        &self,
        client_id: &str,
        path: &str,
        owner: u64,
        start: u64,
        end: u64,
        exclusive: bool,
        flock: bool,
    ) -> Result<Option<RangeLockInfo>> {
        let end = normalize_lock_end(end);
        validate_range(start, end)?;
        let mut inner = self.lock_inner();
        inner.sweep();
        Ok(inner
            .conflict(client_id, path, owner, start, end, exclusive, flock)
            .map(|lock| RangeLockInfo {
                owner: lock.owner,
                start: lock.start,
                end: lock.end,
                exclusive: lock.exclusive,
                pid: lock.pid,
            }))
    }

    /// 续租该客户端当前持有的全部范围锁。
    pub fn renew(&self, client_id: &str, ttl: Duration) {
        let mut inner = self.lock_inner();
        inner.sweep();
        let expires_at = Instant::now() + ttl;
        for locks in inner.files.values_mut() {
            for lock in locks {
                if lock.client_id == client_id {
                    lock.expires_at = expires_at;
                }
            }
        }
    }

    /// 某个客户端当前仍持有范围锁的路径。
    pub fn paths_for(&self, client_id: &str) -> Vec<String> {
        let mut inner = self.lock_inner();
        inner.sweep();
        inner
            .files
            .iter()
            .filter(|(_, locks)| locks.iter().any(|lock| lock.client_id == client_id))
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// 断开客户端时立刻释放它持有的范围锁。
    pub fn drop_client(&self, client_id: &str) {
        let mut inner = self.lock_inner();
        for locks in inner.files.values_mut() {
            locks.retain(|lock| lock.client_id != client_id);
        }
        inner.files.retain(|_, locks| !locks.is_empty());
    }

    /// 清掉过期锁，避免客户端断开后文件一直锁着。
    pub fn sweep(&self) {
        self.lock_inner().sweep();
    }

    /// 改名后把锁迁到新路径。
    pub fn rename_path(&self, from: &str, to: &str) {
        let mut inner = self.lock_inner();
        inner.sweep();
        inner.files.remove(to);
        if let Some(locks) = inner.files.remove(from) {
            inner.files.insert(to.to_string(), locks);
        }
    }

    /// 删除成功后丢掉该路径上的锁。
    pub fn forget_path(&self, path: &str) {
        self.lock_inner().files.remove(path);
    }

    fn try_lock(
        &self,
        client_id: &str,
        path: &str,
        owner: u64,
        start: u64,
        end: u64,
        exclusive: bool,
        pid: u32,
        flock: bool,
        ttl: Duration,
    ) -> Result<()> {
        let mut inner = self.lock_inner();
        inner.sweep();
        if inner
            .conflict(client_id, path, owner, start, end, exclusive, flock)
            .is_some()
        {
            return Err(would_block());
        }
        inner.unlock_range(client_id, path, owner, start, end, flock);
        inner
            .files
            .entry(path.to_string())
            .or_default()
            .push(HeldLock {
                client_id: client_id.to_string(),
                owner,
                start,
                end,
                exclusive,
                flock,
                pid,
                expires_at: Instant::now() + ttl,
            });
        inner.merge_owner(path, client_id, owner, flock);
        Ok(())
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, RangeLockInner> {
        self.inner.lock().expect("range lock mutex")
    }
}

impl RangeLockInner {
    fn sweep(&mut self) {
        let now = Instant::now();
        self.files.retain(|_, locks| {
            locks.retain(|lock| lock.expires_at > now);
            !locks.is_empty()
        });
    }

    fn conflict(
        &self,
        client_id: &str,
        path: &str,
        owner: u64,
        start: u64,
        end: u64,
        exclusive: bool,
        flock: bool,
    ) -> Option<&HeldLock> {
        self.files.get(path)?.iter().find(|lock| {
            lock.flock == flock
                && overlaps(lock.start, lock.end, start, end)
                && !same_owner(lock, client_id, owner)
                && (exclusive || lock.exclusive)
        })
    }

    fn unlock_range(
        &mut self,
        client_id: &str,
        path: &str,
        owner: u64,
        start: u64,
        end: u64,
        flock: bool,
    ) {
        {
            let Some(locks) = self.files.get_mut(path) else {
                return;
            };
            let mut next = Vec::new();
            for lock in locks.drain(..) {
                if lock.flock != flock
                    || !same_owner(&lock, client_id, owner)
                    || !overlaps(lock.start, lock.end, start, end)
                {
                    next.push(lock);
                    continue;
                }
                if lock.start < start {
                    let mut left = lock.clone();
                    left.end = start - 1;
                    next.push(left);
                }
                if lock.end > end {
                    let mut right = lock;
                    right.start = end.saturating_add(1);
                    if right.start <= right.end {
                        next.push(right);
                    }
                }
            }
            *locks = next;
        }
        self.files.retain(|_, held| !held.is_empty());
    }

    fn merge_owner(&mut self, path: &str, client_id: &str, owner: u64, flock: bool) {
        let Some(locks) = self.files.get_mut(path) else {
            return;
        };
        locks.sort_by_key(|lock| (lock.flock, lock.owner, lock.start, lock.end));
        let mut merged: Vec<HeldLock> = Vec::new();
        for lock in locks.drain(..) {
            if let Some(last) = merged.last_mut() {
                if last.flock == lock.flock
                    && last.client_id == lock.client_id
                    && last.owner == lock.owner
                    && last.exclusive == lock.exclusive
                    && last.flock == flock
                    && last.client_id == client_id
                    && last.owner == owner
                    && last.end.saturating_add(1) >= lock.start
                {
                    last.end = last.end.max(lock.end);
                    last.pid = lock.pid;
                    last.expires_at = last.expires_at.max(lock.expires_at);
                    continue;
                }
            }
            merged.push(lock);
        }
        *locks = merged;
    }
}

fn same_owner(lock: &HeldLock, client_id: &str, owner: u64) -> bool {
    lock.client_id == client_id && lock.owner == owner
}

fn overlaps(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool {
    a_start <= b_end && b_start <= a_end
}

fn validate_range(start: u64, end: u64) -> Result<()> {
    if start > end {
        return Err(CoreError::protocol(
            ErrorCode::InvalidRequest,
            "锁范围不合法",
        ));
    }
    Ok(())
}

fn ensure_lockable(root: &Path, path: &str) -> Result<()> {
    if path.is_empty() {
        return Err(CoreError::protocol(
            ErrorCode::InvalidPath,
            "不能锁定共享根目录",
        ));
    }
    let resolved = resolve_in_root(root, path)?;
    if !resolved.exists() {
        return Err(CoreError::protocol(ErrorCode::NotFound, "路径不存在"));
    }
    if resolved.is_dir() {
        return Err(CoreError::protocol(ErrorCode::IsADirectory, "不能锁定目录"));
    }
    Ok(())
}

fn would_block() -> CoreError {
    CoreError::protocol(ErrorCode::WouldBlock, "文件范围已被其他进程锁定")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root() -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("linkdisk-rlock-{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("note.txt"), b"hello").unwrap();
        dir
    }

    fn request<'a>(
        client_id: &'a str,
        owner: u64,
        start: u64,
        end: u64,
        exclusive: bool,
    ) -> LockRequest<'a> {
        LockRequest {
            client_id,
            path: "note.txt",
            owner,
            start,
            end,
            exclusive,
            wait: false,
            pid: 1,
            flock: false,
            ttl: Duration::from_secs(5),
        }
    }

    #[test]
    fn exclusive_lock_blocks_other_owner() {
        let root = temp_root();
        let table = RangeLockTable::new();
        table
            .lock(&root, request("clienta", 1, 0, 9, true))
            .unwrap();
        let err = table
            .lock(&root, request("clientb", 2, 5, 12, false))
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::WouldBlock);
        let conflict = table
            .test("clientb", "note.txt", 2, 5, 12, false, false)
            .unwrap()
            .unwrap();
        assert_eq!(conflict.start, 0);
        assert_eq!(conflict.end, 9);
        assert!(conflict.exclusive);
        table.unlock("clienta", "note.txt", 1, 0, 9, false).unwrap();
        table
            .lock(&root, request("clientb", 2, 5, 12, false))
            .unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn shared_locks_can_overlap() {
        let root = temp_root();
        let table = RangeLockTable::new();
        table
            .lock(&root, request("clienta", 1, 0, 20, false))
            .unwrap();
        table
            .lock(&root, request("clientb", 2, 10, 30, false))
            .unwrap();
        let err = table
            .lock(&root, request("clientc", 3, 15, 16, true))
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::WouldBlock);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn unlock_splits_owner_range() {
        let root = temp_root();
        let table = RangeLockTable::new();
        table
            .lock(&root, request("clienta", 1, 0, 20, true))
            .unwrap();
        table
            .unlock("clienta", "note.txt", 1, 5, 10, false)
            .unwrap();
        table
            .lock(&root, request("clientb", 2, 5, 10, true))
            .unwrap();
        let err = table
            .lock(&root, request("clientb", 2, 0, 1, true))
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::WouldBlock);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn posix_and_flock_do_not_conflict() {
        let root = temp_root();
        let table = RangeLockTable::new();
        table
            .lock(&root, request("clienta", 1, 0, u64::MAX, true))
            .unwrap();
        let mut flock = request("clientb", 2, 0, u64::MAX, true);
        flock.flock = true;
        table.lock(&root, flock).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn expired_lock_can_be_taken_over() {
        let root = temp_root();
        let table = RangeLockTable::new();
        let mut held = request("clienta", 1, 0, 9, true);
        held.ttl = Duration::from_millis(20);
        table.lock(&root, held).unwrap();
        thread::sleep(Duration::from_millis(40));
        table
            .lock(&root, request("clientb", 2, 0, 9, true))
            .unwrap();
        let _ = fs::remove_dir_all(root);
    }
}
