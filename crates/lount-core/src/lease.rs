//! 共享端写租约。
//!
//! 同一文件同一时刻只允许一个客户端写入。租约有期限，客户端必须续租；
//! 关闭写句柄、断线超时后自动释放，避免文件被永久锁死。

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lount_proto::ErrorCode;
use rand::RngCore;

use crate::error::{CoreError, Result};
use crate::path::resolve_in_root;

/// 生成挂载会话或一次性访问使用的客户端编号。
pub fn generate_client_id() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// 客户端编号必须是短的十六进制或字母数字，避免把路径或控制字符带进锁表。
pub fn validate_client_id(client_id: &str) -> Result<()> {
    if client_id.is_empty()
        || client_id.len() > 64
        || !client_id.chars().all(|ch| ch.is_ascii_alphanumeric())
    {
        return Err(CoreError::protocol(
            ErrorCode::InvalidRequest,
            "客户端编号不合法",
        ));
    }
    Ok(())
}

/// 共享端全局租约表。局域网和跨网连接共用一份。
pub struct LeaseTable {
    inner: Mutex<LeaseInner>,
    /// 只读占用保护：其他客户端以读方式打开某文件时，拒绝本客户端的写/删/改名。
    /// 对应 Windows 挂载盘拿不到 LockFileEx 回调时的近似“软锁”，默认开启。
    read_guard: AtomicBool,
}

struct LeaseInner {
    next_handle: u64,
    handles: HashMap<u64, OpenHandle>,
    writes: HashMap<String, WriteLease>,
}

struct OpenHandle {
    client_id: String,
    path: String,
    write: bool,
}

struct WriteLease {
    client_id: String,
    write_handles: u32,
    ephemeral: bool,
    expires_at: Instant,
}

impl LeaseTable {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(LeaseInner {
                next_handle: 1,
                handles: HashMap::new(),
                writes: HashMap::new(),
            }),
            read_guard: AtomicBool::new(true),
        }
    }

    /// 是否启用只读占用保护（默认开启）。
    pub fn set_read_guard(&self, enabled: bool) {
        self.read_guard.store(enabled, Ordering::SeqCst);
    }

    pub fn read_guard(&self) -> bool {
        self.read_guard.load(Ordering::SeqCst)
    }

    /// 打开文件。写打开会申请租约；读打开可以和写者并存。
    pub fn open(
        &self,
        root: &Path,
        client_id: &str,
        path: &str,
        write: bool,
        ttl: Duration,
    ) -> Result<u64> {
        let mut inner = self.lock();
        inner.sweep();
        inner.ensure_openable(root, path, write)?;
        if write && self.read_guard() {
            inner.deny_if_foreign_reader(client_id, path)?;
        }
        if write {
            inner.acquire_write(client_id, path, ttl, false)?;
        }
        let handle = inner.next_handle;
        inner.next_handle += 1;
        inner.handles.insert(
            handle,
            OpenHandle {
                client_id: client_id.to_string(),
                path: path.to_string(),
                write,
            },
        );
        Ok(handle)
    }

    /// 关闭句柄。该客户端在此路径上的写句柄清零后释放租约。
    pub fn close(&self, client_id: &str, handle: u64) -> Result<()> {
        let mut inner = self.lock();
        inner.sweep();
        let Some(opened) = inner.handles.remove(&handle) else {
            return Err(CoreError::protocol(
                ErrorCode::InvalidRequest,
                "打开句柄不存在",
            ));
        };
        if opened.client_id != client_id {
            inner.handles.insert(handle, opened);
            return Err(CoreError::protocol(
                ErrorCode::Unauthorized,
                "不能关闭其他客户端的句柄",
            ));
        }
        if opened.write {
            inner.release_write_handle(&opened.path, client_id);
        }
        Ok(())
    }

    /// 续租该客户端当前持有的全部写租约。
    pub fn renew(&self, client_id: &str, ttl: Duration) {
        let mut inner = self.lock();
        inner.sweep();
        let expires_at = Instant::now() + ttl;
        for lease in inner.writes.values_mut() {
            if lease.client_id == client_id {
                lease.expires_at = expires_at;
            }
        }
    }

    /// 写入、截断前确认当前客户端可以改这个文件。没有租约时临时占用。
    pub fn authorize_write(
        &self,
        root: &Path,
        client_id: &str,
        path: &str,
        ttl: Duration,
    ) -> Result<()> {
        let mut inner = self.lock();
        inner.sweep();
        inner.ensure_openable(root, path, true).or_else(|err| {
            // 写入允许先创建文件；路径尚不存在时仍要占住租约，避免两台设备同时新建后交错写。
            if err.code() == ErrorCode::NotFound {
                Ok(())
            } else {
                Err(err)
            }
        })?;
        if self.read_guard() {
            inner.deny_if_foreign_reader(client_id, path)?;
        }
        inner.acquire_write(client_id, path, ttl, true)
    }

    /// 删除或改名前，确认没有其他客户端正在写相关路径。
    pub fn authorize_exclusive_path(&self, client_id: &str, path: &str) -> Result<()> {
        let mut inner = self.lock();
        inner.sweep();
        if self.read_guard() {
            inner.deny_if_foreign_reader(client_id, path)?;
        }
        inner.deny_if_foreign_writer(client_id, path)
    }

    /// 改名后把句柄和租约迁到新路径。目标路径若被本客户端占用，先丢掉旧租约。
    pub fn rename_path(&self, from: &str, to: &str) {
        let mut inner = self.lock();
        inner.sweep();
        inner.writes.remove(to);
        if let Some(lease) = inner.writes.remove(from) {
            inner.writes.insert(to.to_string(), lease);
        }
        for handle in inner.handles.values_mut() {
            if handle.path == from {
                handle.path = to.to_string();
            }
        }
    }

    /// 删除成功后丢掉该路径上的租约和句柄。
    pub fn forget_path(&self, path: &str) {
        let mut inner = self.lock();
        inner.writes.remove(path);
        inner.handles.retain(|_, handle| handle.path != path);
    }

    /// 清掉过期租约，让共享端本机或其他设备可以重新打开。
    pub fn sweep(&self) {
        self.lock().sweep();
    }

    /// 某个客户端当前以只读方式打开的路径（去重排序），供共享端界面展示占用情况。
    pub fn read_paths_for(&self, client_id: &str) -> Vec<String> {
        let inner = self.lock();
        let mut paths: Vec<String> = inner
            .handles
            .values()
            .filter(|handle| handle.client_id == client_id && !handle.write)
            .map(|handle| handle.path.clone())
            .collect();
        paths.sort();
        paths.dedup();
        paths
    }

    /// 某个客户端当前仍有效的写租约路径。
    pub fn write_paths_for(&self, client_id: &str) -> Vec<String> {
        let mut inner = self.lock();
        inner.sweep();
        inner
            .writes
            .iter()
            .filter(|(_, lease)| lease.client_id == client_id)
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// 断开客户端时立刻释放它的写租约和打开句柄。
    pub fn drop_client(&self, client_id: &str) {
        let mut inner = self.lock();
        inner.writes.retain(|_, lease| lease.client_id != client_id);
        inner
            .handles
            .retain(|_, handle| handle.client_id != client_id);
    }

    /// 当前仍有效的写租约路径，供共享端检查本机是否改过这些文件。
    pub fn write_paths(&self) -> Vec<String> {
        let mut inner = self.lock();
        inner.sweep();
        inner.writes.keys().cloned().collect()
    }

    pub fn has_write_lease(&self, path: &str) -> bool {
        let mut inner = self.lock();
        inner.sweep();
        inner.writes.contains_key(path)
    }

    /// 共享端本机改过文件后，作废该路径上的远程写租约。
    pub fn revoke_path(&self, path: &str) {
        self.forget_path(path);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LeaseInner> {
        self.inner.lock().expect("lease mutex")
    }
}

impl LeaseInner {
    fn sweep(&mut self) {
        let now = Instant::now();
        let expired: Vec<String> = self
            .writes
            .iter()
            .filter(|(_, lease)| lease.expires_at <= now)
            .map(|(path, _)| path.clone())
            .collect();
        for path in expired {
            self.writes.remove(&path);
            self.handles
                .retain(|_, handle| !(handle.write && handle.path == path));
        }
    }

    fn ensure_openable(&self, root: &Path, path: &str, write: bool) -> Result<()> {
        let resolved = resolve_in_root(root, path)?;
        if !resolved.exists() {
            return Err(CoreError::protocol(ErrorCode::NotFound, "路径不存在"));
        }
        if write && resolved.is_dir() {
            return Err(CoreError::protocol(
                ErrorCode::IsADirectory,
                "不能按文件锁定目录",
            ));
        }
        Ok(())
    }

    fn acquire_write(
        &mut self,
        client_id: &str,
        path: &str,
        ttl: Duration,
        ephemeral: bool,
    ) -> Result<()> {
        if path.is_empty() {
            return Err(CoreError::protocol(
                ErrorCode::InvalidPath,
                "不能锁定共享根目录",
            ));
        }
        if let Some(lease) = self.writes.get_mut(path) {
            if lease.client_id != client_id {
                return Err(locked_error());
            }
            lease.expires_at = Instant::now() + ttl;
            if !ephemeral {
                lease.ephemeral = false;
                lease.write_handles = lease.write_handles.saturating_add(1);
            }
            return Ok(());
        }

        self.writes.insert(
            path.to_string(),
            WriteLease {
                client_id: client_id.to_string(),
                write_handles: if ephemeral { 0 } else { 1 },
                ephemeral,
                expires_at: Instant::now() + ttl,
            },
        );
        Ok(())
    }

    fn release_write_handle(&mut self, path: &str, client_id: &str) {
        let Some(lease) = self.writes.get_mut(path) else {
            return;
        };
        if lease.client_id != client_id {
            return;
        }
        lease.write_handles = lease.write_handles.saturating_sub(1);
        if lease.write_handles == 0 && !lease.ephemeral {
            self.writes.remove(path);
        } else if lease.write_handles == 0 && lease.ephemeral {
            // 临时租约留给超时回收，避免分段写入之间被别人插入。
        }
    }

    fn deny_if_foreign_writer(&self, client_id: &str, path: &str) -> Result<()> {
        if let Some(lease) = self.writes.get(path) {
            if lease.client_id != client_id {
                return Err(locked_error());
            }
        }
        Ok(())
    }

    /// 其他客户端正以只读方式打开该文件时拒绝写入。同一客户端多句柄不互斥。
    fn deny_if_foreign_reader(&self, client_id: &str, path: &str) -> Result<()> {
        let busy = self
            .handles
            .values()
            .any(|handle| !handle.write && handle.path == path && handle.client_id != client_id);
        if busy {
            return Err(CoreError::protocol(
                ErrorCode::WouldBlock,
                "文件正在被其他设备读取",
            ));
        }
        Ok(())
    }
}

fn locked_error() -> CoreError {
    CoreError::protocol(ErrorCode::Locked, "文件正在被其他设备修改")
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
        let dir = std::env::temp_dir().join(format!("lount-lease-{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("note.txt"), b"hello").unwrap();
        dir
    }

    #[test]
    fn second_writer_is_rejected_until_close() {
        let root = temp_root();
        let table = LeaseTable::new();
        let ttl = Duration::from_secs(5);
        let handle = table.open(&root, "clienta", "note.txt", true, ttl).unwrap();
        let err = table
            .open(&root, "clientb", "note.txt", true, ttl)
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::Locked);
        table.close("clienta", handle).unwrap();
        table.open(&root, "clientb", "note.txt", true, ttl).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn foreign_reader_blocks_write_until_read_closed() {
        let root = temp_root();
        let table = LeaseTable::new();
        let ttl = Duration::from_secs(5);
        assert!(table.read_guard(), "只读占用保护默认开启");
        let read_handle = table.open(&root, "clienta", "note.txt", false, ttl).unwrap();
        for err in [
            table
                .open(&root, "clientb", "note.txt", true, ttl)
                .unwrap_err(),
            table
                .authorize_write(&root, "clientb", "note.txt", ttl)
                .unwrap_err(),
            table
                .authorize_exclusive_path("clientb", "note.txt")
                .unwrap_err(),
        ] {
            assert_eq!(err.code(), ErrorCode::WouldBlock);
        }
        assert_eq!(
            table.read_paths_for("clienta"),
            vec!["note.txt".to_string()]
        );
        assert!(table.read_paths_for("clientb").is_empty());
        // 同一客户端（自己的读句柄）不挡自己的写。
        let write_handle = table.open(&root, "clienta", "note.txt", true, ttl).unwrap();
        table
            .authorize_write(&root, "clienta", "note.txt", ttl)
            .unwrap();
        table.close("clienta", write_handle).unwrap();
        table.close("clienta", read_handle).unwrap();
        table
            .authorize_write(&root, "clientb", "note.txt", ttl)
            .unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn read_guard_can_be_disabled() {
        let root = temp_root();
        let table = LeaseTable::new();
        let ttl = Duration::from_secs(5);
        let read_handle = table.open(&root, "clienta", "note.txt", false, ttl).unwrap();
        table.set_read_guard(false);
        table
            .authorize_write(&root, "clientb", "note.txt", ttl)
            .unwrap();
        table.close("clienta", read_handle).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn expired_lease_can_be_taken_over() {
        let root = temp_root();
        let table = LeaseTable::new();
        table
            .open(
                &root,
                "clienta",
                "note.txt",
                true,
                Duration::from_millis(20),
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(40));
        table
            .open(&root, "clientb", "note.txt", true, Duration::from_secs(5))
            .unwrap();
        let _ = fs::remove_dir_all(root);
    }
}
