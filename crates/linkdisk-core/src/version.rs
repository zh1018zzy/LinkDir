//! 共享端文件版本。
//!
//! 版本号由共享端递增，不依赖各设备时钟。远程写入会提交新版本；
//! 如果磁盘上的大小或修改时间在租约基线之后被改掉，视为共享端本机改动。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use linkdisk_proto::ErrorCode;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::path::{resolve_in_root, META_DIR_NAME};

const VERSIONS_FILE: &str = "versions.json";

/// 文件版本表。局域网和跨网连接共用一份。
pub struct VersionTable {
    root: PathBuf,
    inner: Mutex<HashMap<String, FileVersion>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileVersion {
    generation: u64,
    size: u64,
    modified_unix_ms: u64,
    /// 当前写租约开始时，或最近一次远程写入后的磁盘指纹。
    baseline_size: u64,
    baseline_modified_unix_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified_unix_ms: u64,
}

impl VersionTable {
    pub fn load(root: &Path) -> Self {
        let stored = read_store(root).unwrap_or_default();
        Self {
            root: root.to_path_buf(),
            inner: Mutex::new(stored),
        }
    }

    /// 查看当前版本。若磁盘指纹相对上次观察已变化，先递增版本。
    pub fn observe(&self, root: &Path, path: &str) -> Result<u64> {
        if path.is_empty() {
            return Ok(0);
        }
        let stamp = stamp_of(root, path)?;
        let mut inner = self.lock();
        let entry = inner.entry(path.to_string()).or_insert(FileVersion {
            generation: 1,
            size: stamp.size,
            modified_unix_ms: stamp.modified_unix_ms,
            baseline_size: stamp.size,
            baseline_modified_unix_ms: stamp.modified_unix_ms,
        });
        if entry.size != stamp.size || entry.modified_unix_ms != stamp.modified_unix_ms {
            entry.generation = entry.generation.saturating_add(1);
            entry.size = stamp.size;
            entry.modified_unix_ms = stamp.modified_unix_ms;
            drop(inner);
            self.persist();
            return Ok(self.generation_of(path));
        }
        Ok(entry.generation)
    }

    /// 用列目录已经读到的大小和修改时间更新版本，整批只在有变化时写一次磁盘。
    pub fn observe_stamps(&self, stamps: &[(String, u64, u64)]) -> Vec<u64> {
        let mut generations = Vec::with_capacity(stamps.len());
        let mut changed = false;
        let mut inner = self.lock();
        for (path, size, modified_unix_ms) in stamps {
            if path.is_empty() {
                generations.push(0);
                continue;
            }
            let entry = inner.entry(path.clone()).or_insert(FileVersion {
                generation: 1,
                size: *size,
                modified_unix_ms: *modified_unix_ms,
                baseline_size: *size,
                baseline_modified_unix_ms: *modified_unix_ms,
            });
            if entry.size != *size || entry.modified_unix_ms != *modified_unix_ms {
                entry.generation = entry.generation.saturating_add(1);
                entry.size = *size;
                entry.modified_unix_ms = *modified_unix_ms;
                changed = true;
            }
            generations.push(entry.generation);
        }
        drop(inner);
        if changed {
            self.persist();
        }
        generations
    }

    /// 写租约开始时记下基线，之后用它判断共享端本机有没有改过文件。
    pub fn begin_write(&self, root: &Path, path: &str) -> Result<u64> {
        let generation = self.observe(root, path)?;
        let stamp = stamp_of(root, path)?;
        let mut inner = self.lock();
        if let Some(entry) = inner.get_mut(path) {
            entry.baseline_size = stamp.size;
            entry.baseline_modified_unix_ms = stamp.modified_unix_ms;
        }
        Ok(generation)
    }

    /// 远程写入前检查：期望版本必须匹配，且共享端本机不能在租约期间改过文件。
    pub fn check_write(
        &self,
        root: &Path,
        path: &str,
        expected_generation: Option<u64>,
    ) -> Result<()> {
        if path.is_empty() {
            return Ok(());
        }
        if !resolve_in_root(root, path)?.exists() {
            return Ok(());
        }
        let current = self.observe(root, path)?;
        if let Some(expected) = expected_generation {
            if expected != current {
                return Err(conflict_error());
            }
        }
        Ok(())
    }

    /// 磁盘指纹是否偏离当前写租约基线。
    pub fn host_changed(&self, root: &Path, path: &str) -> Result<bool> {
        if path.is_empty() || !resolve_in_root(root, path)?.exists() {
            return Ok(false);
        }
        let stamp = stamp_of(root, path)?;
        let inner = self.lock();
        let Some(entry) = inner.get(path) else {
            return Ok(false);
        };
        Ok(entry.baseline_size != stamp.size
            || entry.baseline_modified_unix_ms != stamp.modified_unix_ms)
    }

    /// 远程写入成功后提交新版本，并把基线更新到最新磁盘指纹。
    pub fn commit_remote(&self, root: &Path, path: &str) -> Result<u64> {
        if path.is_empty() {
            return Ok(0);
        }
        let stamp = stamp_of(root, path).unwrap_or(Stamp {
            size: 0,
            modified_unix_ms: 0,
        });
        let mut inner = self.lock();
        let entry = inner.entry(path.to_string()).or_insert(FileVersion {
            generation: 0,
            size: stamp.size,
            modified_unix_ms: stamp.modified_unix_ms,
            baseline_size: stamp.size,
            baseline_modified_unix_ms: stamp.modified_unix_ms,
        });
        entry.generation = entry.generation.saturating_add(1).max(1);
        entry.size = stamp.size;
        entry.modified_unix_ms = stamp.modified_unix_ms;
        entry.baseline_size = stamp.size;
        entry.baseline_modified_unix_ms = stamp.modified_unix_ms;
        let generation = entry.generation;
        drop(inner);
        self.persist();
        Ok(generation)
    }

    pub fn rename_path(&self, from: &str, to: &str) {
        let mut inner = self.lock();
        inner.remove(to);
        if let Some(entry) = inner.remove(from) {
            inner.insert(to.to_string(), entry);
        }
        drop(inner);
        self.persist();
    }

    pub fn forget_path(&self, path: &str) {
        self.lock().remove(path);
        self.persist();
    }

    fn generation_of(&self, path: &str) -> u64 {
        self.lock()
            .get(path)
            .map(|entry| entry.generation)
            .unwrap_or(0)
    }

    fn persist(&self) {
        let snapshot = self.lock().clone();
        let dir = self.root.join(META_DIR_NAME);
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&snapshot) {
            let _ = fs::write(dir.join(VERSIONS_FILE), bytes);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, FileVersion>> {
        self.inner.lock().expect("version mutex")
    }
}

fn stamp_of(root: &Path, path: &str) -> Result<Stamp> {
    let resolved = resolve_in_root(root, path)?;
    let meta = fs::metadata(&resolved).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            CoreError::protocol(ErrorCode::NotFound, "路径不存在")
        } else {
            CoreError::Io(err)
        }
    })?;
    let modified_unix_ms = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0);
    Ok(Stamp {
        size: if meta.is_dir() { 0 } else { meta.len() },
        modified_unix_ms,
    })
}

fn read_store(root: &Path) -> Result<HashMap<String, FileVersion>> {
    let path = root.join(META_DIR_NAME).join(VERSIONS_FILE);
    if !path.exists() {
        return Ok(HashMap::new());
    }
    let raw = fs::read(path).map_err(CoreError::Io)?;
    serde_json::from_slice(&raw).map_err(|err| CoreError::Other(err.to_string()))
}

fn conflict_error() -> CoreError {
    CoreError::protocol(ErrorCode::Conflict, "文件已被其他设备或共享端本机修改")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observe_stamps_keeps_generation_until_the_file_changes() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("linkdisk-version-{stamp}"));
        fs::create_dir_all(&root).unwrap();
        let table = VersionTable::load(&root);
        let first = table.observe_stamps(&[("note.txt".into(), 4, 10)]);
        assert_eq!(first, vec![1]);
        let same = table.observe_stamps(&[("note.txt".into(), 4, 10)]);
        assert_eq!(same, vec![1]);
        let changed = table.observe_stamps(&[("note.txt".into(), 8, 11)]);
        assert_eq!(changed, vec![2]);
        let _ = fs::remove_dir_all(root);
    }
}

/// 生成不冲突的副本路径，例如 `note (conflict).txt`。
pub fn conflict_copy_path(path: &str, exists: impl Fn(&str) -> bool) -> String {
    let (stem, ext) = split_name(path);
    let mut index = 1;
    loop {
        let candidate = if index == 1 {
            format!("{stem} (conflict){ext}")
        } else {
            format!("{stem} (conflict {index}){ext}")
        };
        if !exists(&candidate) {
            return candidate;
        }
        index += 1;
    }
}

fn split_name(path: &str) -> (String, String) {
    let (dir, name) = match path.rsplit_once('/') {
        Some((dir, name)) => (Some(dir), name),
        None => (None, path),
    };
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (name.to_string(), String::new()),
    };
    let full_stem = match dir {
        Some(dir) => format!("{dir}/{stem}"),
        None => stem,
    };
    (full_stem, ext)
}
