//! 挂载端写回缓冲与写合并。
//!
//! 剪映等软件导出成片时会发起大量 4~64 KiB 顺序写。若每次写都直接走网络，
//! 加上挂载层前后的 stat，1 GiB 导出会产生数万次往返。这里把小写合并成
//! 连续区间，达到阈值或 flush/close 时按 256 KiB 块一批发出：
//!
//! - 区间合并：相邻或重叠的写入自动拼成一段，顺序追加写只会累积成一段；
//! - 读己写：`overlay` 把尚未落盘的字节盖到远程读结果上，本挂载点读立即可见；
//! - 大小可见：`known_size` 让 `stat` 反映未落盘的尾部，WinFsp 不需要每次写后 stat；
//! - 兜底刷盘：达到阈值自动刷，另有后台定时刷，close/flush/变更操作前强制刷。
//!
//! 一致性与读缓存对称：写回期间只有本挂载点能看到未落盘数据；刷盘成功后
//! 失效该文件的读缓存块，避免残留共享端旧版本。

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::Duration;

/// 单个文件待写区间累计达到 1 MiB 时自动刷盘（4 个 256 KiB 块一批并发）。
pub const DEFAULT_WRITE_FLUSH_THRESHOLD: usize = 1024 * 1024;
/// 所有文件未落盘数据的总上限，超限时优先刷掉占用最大的文件。
pub const DEFAULT_WRITE_BUFFER_MAX_BYTES: usize = 8 * 1024 * 1024;
/// 后台兜底刷盘间隔。随机小改写不会攒够阈值，靠这个间隔保证最终可见。
pub const DEFAULT_WRITE_FLUSH_INTERVAL: Duration = Duration::from_secs(1);

/// 待发往共享端的一段连续写入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingWrite {
    pub path: String,
    pub offset: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteStats {
    /// 当前尚未落盘的字节数。
    pub buffered_bytes: usize,
    /// 当前尚未落盘的区间数。
    pub pending_ranges: usize,
    /// 已刷出的连续区间数。
    pub flushed_batches: usize,
    /// 已刷出的字节数。
    pub flushed_bytes: u64,
}

/// 单个文件的待写区间。区间之间不相交也不相邻。
#[derive(Default)]
struct FileWriteBuffer {
    ranges: BTreeMap<u64, Vec<u8>>,
    bytes: usize,
}

impl FileWriteBuffer {
    /// 插入一段写入，合并所有相邻或重叠区间，返回合并前后字节数变化。
    fn insert(&mut self, offset: u64, data: &[u8]) -> (usize, usize) {
        let mut start = offset;
        let mut end = offset + data.len() as u64;
        loop {
            let mut expanded = false;
            for (&key, bytes) in &self.ranges {
                let key_end = key + bytes.len() as u64;
                if key_end >= start && key <= end {
                    let next_start = start.min(key);
                    let next_end = end.max(key_end);
                    if next_start != start || next_end != end {
                        start = next_start;
                        end = next_end;
                        expanded = true;
                    }
                }
            }
            if !expanded {
                break;
            }
        }
        let keys: Vec<u64> = self
            .ranges
            .range(start..end)
            .map(|(&key, _)| key)
            .collect();
        let mut old: Vec<(u64, Vec<u8>)> = keys
            .into_iter()
            .map(|key| (key, self.ranges.remove(&key).expect("range key")))
            .collect();
        let old_bytes: usize = old.iter().map(|(_, bytes)| bytes.len()).sum();
        old.sort_by_key(|(key, _)| *key);

        let mut merged = vec![0u8; (end - start) as usize];
        for (key, bytes) in old {
            let from = (key - start) as usize;
            merged[from..from + bytes.len()].copy_from_slice(&bytes);
        }
        let from = (offset - start) as usize;
        merged[from..from + data.len()].copy_from_slice(data);
        let new_bytes = merged.len();
        self.ranges.insert(start, merged);
        self.bytes = self.bytes - old_bytes + new_bytes;
        (old_bytes, new_bytes)
    }

    /// 最大写入尾巴，用于给挂载层上报文件大小。
    fn known_size(&self) -> u64 {
        self.ranges
            .iter()
            .next_back()
            .map(|(&offset, bytes)| offset + bytes.len() as u64)
            .unwrap_or(0)
    }

    fn drain(&mut self) -> Vec<PendingWrite> {
        self.bytes = 0;
        std::mem::take(&mut self.ranges)
            .into_iter()
            .map(|(offset, data)| PendingWrite {
                path: String::new(),
                offset,
                data,
            })
            .collect()
    }
}

struct BufferState {
    files: HashMap<String, FileWriteBuffer>,
    stats: WriteStats,
}

impl BufferState {
    fn used_bytes(&self) -> usize {
        self.files.values().map(|file| file.bytes).sum()
    }
}

/// 按路径管理的写回缓冲。所有方法都只做内存操作，网络发送由调用方完成。
pub struct WriteBuffer {
    state: Mutex<BufferState>,
    threshold: usize,
    max_bytes: usize,
}

impl WriteBuffer {
    pub fn new(threshold: usize, max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(BufferState {
                files: HashMap::new(),
                stats: WriteStats::default(),
            }),
            threshold: threshold.max(1),
            max_bytes: max_bytes.max(threshold.max(1)),
        }
    }

    /// 写入缓冲。返回需要立刻刷盘的区间（通常为空，顺序写攒够 1 MiB 时才非空）。
    pub fn insert(&self, path: &str, offset: u64, data: &[u8]) -> Vec<PendingWrite> {
        if data.is_empty() {
            return Vec::new();
        }
        let mut state = self.state.lock().expect("write buffer mutex");
        let file = state.files.entry(path.to_string()).or_default();
        file.insert(offset, data);
        if file.bytes >= self.threshold {
            return file
                .drain()
                .into_iter()
                .map(|mut item| {
                    item.path = path.to_string();
                    item
                })
                .collect();
        }
        if state.used_bytes() > self.max_bytes {
            // 优先挑占用最大的文件刷，尽量让其余小写继续合并。
            let largest = state
                .files
                .iter()
                .max_by_key(|(_, file)| file.bytes)
                .map(|(key, _)| key.clone());
            if let Some(largest) = largest {
                return state
                    .files
                    .get_mut(&largest)
                    .expect("largest file present")
                    .drain()
                    .into_iter()
                    .map(|mut item| {
                        item.path = largest.clone();
                        item
                    })
                    .collect();
            }
        }
        Vec::new()
    }

    /// 取出指定路径的全部待刷区间。
    pub fn take_path(&self, path: &str) -> Vec<PendingWrite> {
        let mut state = self.state.lock().expect("write buffer mutex");
        let Some(file) = state.files.get_mut(path) else {
            return Vec::new();
        };
        file.drain()
            .into_iter()
            .map(|mut item| {
                item.path = path.to_string();
                item
            })
            .collect()
    }

    /// 取出所有文件的待刷区间，按路径和偏移稳定排序。
    pub fn take_all(&self) -> Vec<PendingWrite> {
        let mut state = self.state.lock().expect("write buffer mutex");
        let mut keys: Vec<String> = state.files.keys().cloned().collect();
        keys.sort();
        let mut out = Vec::new();
        for key in keys {
            let file = state.files.get_mut(&key).expect("file key");
            out.extend(file.drain().into_iter().map(|mut item| {
                item.path = key.clone();
                item
            }));
        }
        out
    }

    /// 刷盘失败时把未成功的区间放回缓冲，保留下一次重试的机会。
    pub fn restore(&self, writes: Vec<PendingWrite>) {
        let mut state = self.state.lock().expect("write buffer mutex");
        for item in writes {
            let file = state.files.entry(item.path.clone()).or_default();
            file.insert(item.offset, &item.data);
        }
    }

    /// 刷盘成功后更新统计。
    pub fn record_flushed(&self, writes: &[PendingWrite]) {
        let mut state = self.state.lock().expect("write buffer mutex");
        state.stats.flushed_batches += writes.len();
        for item in writes {
            state.stats.flushed_bytes += item.data.len() as u64;
        }
    }

    /// 取读请求范围内尚未落盘的字节，返回 `(相对偏移, 字节)` 列表。
    pub fn overlay(&self, path: &str, offset: u64, len: usize) -> Vec<(usize, Vec<u8>)> {
        if len == 0 {
            return Vec::new();
        }
        let state = self.state.lock().expect("write buffer mutex");
        let Some(file) = state.files.get(path) else {
            return Vec::new();
        };
        let end = offset + len as u64;
        let mut out = Vec::new();
        for (&key, bytes) in &file.ranges {
            let key_end = key + bytes.len() as u64;
            if key_end <= offset || key >= end {
                continue;
            }
            let start = key.max(offset);
            let stop = key_end.min(end);
            let from = (start - key) as usize;
            let to = (stop - key) as usize;
            out.push(((start - offset) as usize, bytes[from..to].to_vec()));
        }
        out
    }

    /// 该路径未落盘写入的最大尾偏移。
    pub fn known_size(&self, path: &str) -> Option<u64> {
        let state = self.state.lock().expect("write buffer mutex");
        state.files.get(path).filter(|f| !f.ranges.is_empty()).map(FileWriteBuffer::known_size)
    }

    pub fn stats(&self) -> WriteStats {
        let mut state = self.state.lock().expect("write buffer mutex");
        state.stats.buffered_bytes = state.used_bytes();
        state.stats.pending_ranges = state.files.values().map(|file| file.ranges.len()).sum();
        state.stats
    }

    /// 清空全部待写数据（重连失败等不可恢复场景的兜底）。
    pub fn clear(&self) {
        let mut state = self.state.lock().expect("write buffer mutex");
        state.files.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_sequential_appends_and_flushes_at_threshold() {
        let buf = WriteBuffer::new(1024, 4096);
        for i in 0..15 {
            let pending = buf.insert("a.bin", i as u64 * 64, &[i as u8; 64]);
            assert!(pending.is_empty());
        }
        assert_eq!(buf.known_size("a.bin"), Some(960));
        let pending = buf.insert("a.bin", 960, &[15u8; 64]);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].offset, 0);
        assert_eq!(pending[0].data.len(), 1024);
        assert_eq!(pending[0].data[16], 0);
        assert_eq!(pending[0].data[960], 15);
    }

    #[test]
    fn overlapping_writes_keep_latest_bytes() {
        let buf = WriteBuffer::new(1024 * 1024, 8 * 1024 * 1024);
        assert!(buf.insert("f", 0, b"abcdefgh").is_empty());
        assert!(buf.insert("f", 3, b"XY").is_empty());
        let overlay = buf.overlay("f", 0, 8);
        assert_eq!(overlay.len(), 1);
        assert_eq!(overlay[0].1, b"abcXYfgh");
    }

    #[test]
    fn overlay_only_returns_buffered_parts() {
        let buf = WriteBuffer::new(1024 * 1024, 8 * 1024 * 1024);
        assert!(buf.insert("f", 4, b"WXYZ").is_empty());
        assert!(buf.insert("f", 20, b"1234").is_empty());
        let overlay = buf.overlay("f", 0, 30);
        assert_eq!(overlay.len(), 2);
        assert_eq!(overlay[0], (4, b"WXYZ".to_vec()));
        assert_eq!(overlay[1], (20, b"1234".to_vec()));
    }

    #[test]
    fn restore_after_failed_flush_preserves_content() {
        let buf = WriteBuffer::new(1024, 4096);
        let pending = buf.insert("f", 0, &[1u8; 1024]);
        assert_eq!(pending.len(), 1);
        buf.restore(pending.clone());
        assert_eq!(buf.known_size("f"), Some(1024));
        let again = buf.take_path("f");
        assert_eq!(again, pending);
    }
}
