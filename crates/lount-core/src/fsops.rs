use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use lount_proto::{DirEntry, ErrorCode, TrashEntry, DEFAULT_CHUNK_SIZE};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::path::{is_hidden_name, resolve_in_root, to_rel_path, TRASH_DIR_NAME};

/// 列出目录。空路径表示共享根目录。
pub fn list_dir(root: &Path, rel: &str) -> Result<Vec<DirEntry>> {
    let rel = crate::path::normalize_rel_path(rel)?;
    let dir = resolve_in_root(root, &rel)?;
    let meta = fs::metadata(&dir).map_err(map_io)?;
    if !meta.is_dir() {
        return Err(CoreError::protocol(
            ErrorCode::NotADirectory,
            "目标不是目录",
        ));
    }

    let mut entries = Vec::new();
    for item in fs::read_dir(&dir).map_err(map_io)? {
        let Ok(item) = item else {
            continue;
        };
        let name = item.file_name().to_string_lossy().to_string();
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
            || is_hidden_name(&name)
        {
            continue;
        }
        // 列目录只看这一层，不再对每个文件做 realpath。Android 共享存储上
        // 逐个 canonicalize 会把电脑端资源管理器拖到未响应。
        let Ok(meta) = listed_metadata(&item) else {
            continue;
        };
        entries.push(entry_from_listed(&rel, name, &meta));
    }
    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
    Ok(entries)
}

pub fn stat_path(root: &Path, rel: &str) -> Result<DirEntry> {
    let path = resolve_in_root(root, rel)?;
    if !path.exists() {
        return Err(CoreError::protocol(ErrorCode::NotFound, "路径不存在"));
    }
    let name = if rel.is_empty() || rel == "." {
        root.file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| "/".into())
    } else {
        path.file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_default()
    };
    entry_from_path(root, &path, name)
}

/// 按范围读取文件。返回实际字节以及是否已经读到末尾。
pub fn read_range(root: &Path, rel: &str, offset: u64, len: u32) -> Result<(Vec<u8>, bool)> {
    if len == 0 || len > DEFAULT_CHUNK_SIZE * 4 {
        return Err(CoreError::protocol(
            ErrorCode::InvalidRequest,
            "读取长度不合法",
        ));
    }
    let path = resolve_in_root(root, rel)?;
    let meta = fs::metadata(&path).map_err(map_io)?;
    if meta.is_dir() {
        return Err(CoreError::protocol(ErrorCode::IsADirectory, "不能读取目录"));
    }

    let mut file = fs::File::open(&path).map_err(map_io)?;
    file.seek(SeekFrom::Start(offset)).map_err(map_io)?;
    let mut buf = vec![0u8; len as usize];
    let read = file.read(&mut buf).map_err(map_io)?;
    buf.truncate(read);
    let eof = offset + read as u64 >= meta.len();
    Ok((buf, eof))
}

/// 按范围写入。文件不存在时会创建。返回写入字节数与写入后的文件大小。
pub fn write_range(
    root: &Path,
    rel: &str,
    offset: u64,
    truncate: bool,
    data: &[u8],
) -> Result<(u32, u64)> {
    if rel.is_empty() {
        return Err(CoreError::protocol(
            ErrorCode::InvalidPath,
            "不能把共享根目录当作文件写入",
        ));
    }
    if data.len() as u32 > DEFAULT_CHUNK_SIZE * 4 {
        return Err(CoreError::protocol(
            ErrorCode::InvalidRequest,
            "写入长度不合法",
        ));
    }

    let path = resolve_in_root(root, rel)?;
    if path.exists() && path.is_dir() {
        return Err(CoreError::protocol(ErrorCode::IsADirectory, "不能写入目录"));
    }
    if let Some(parent) = path.parent() {
        if !parent.exists() {
            return Err(CoreError::protocol(ErrorCode::NotFound, "父目录不存在"));
        }
    }

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .read(true)
        .open(&path)
        .map_err(map_io)?;
    if truncate {
        file.set_len(0).map_err(map_io)?;
    }
    file.seek(SeekFrom::Start(offset)).map_err(map_io)?;
    file.write_all(data).map_err(map_io)?;
    file.flush().map_err(map_io)?;
    let size = file.metadata().map_err(map_io)?.len();
    Ok((data.len() as u32, size))
}

/// 创建空文件。已存在则报错。
pub fn create_file(root: &Path, rel: &str) -> Result<()> {
    if rel.is_empty() {
        return Err(CoreError::protocol(
            ErrorCode::InvalidPath,
            "不能把共享根目录当作文件创建",
        ));
    }
    let path = resolve_in_root(root, rel)?;
    if path.exists() {
        return Err(CoreError::protocol(ErrorCode::AlreadyExists, "路径已存在"));
    }
    if let Some(parent) = path.parent() {
        if !parent.exists() {
            return Err(CoreError::protocol(ErrorCode::NotFound, "父目录不存在"));
        }
    }
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(map_io)?;
    Ok(())
}

/// 调整文件长度。文件不存在时会创建。
pub fn truncate_file(root: &Path, rel: &str, size: u64) -> Result<()> {
    if rel.is_empty() {
        return Err(CoreError::protocol(
            ErrorCode::InvalidPath,
            "不能截断共享根目录",
        ));
    }
    let path = resolve_in_root(root, rel)?;
    if path.exists() && path.is_dir() {
        return Err(CoreError::protocol(ErrorCode::IsADirectory, "不能截断目录"));
    }
    if let Some(parent) = path.parent() {
        if !parent.exists() {
            return Err(CoreError::protocol(ErrorCode::NotFound, "父目录不存在"));
        }
    }
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .open(&path)
        .map_err(map_io)?;
    file.set_len(size).map_err(map_io)?;
    Ok(())
}

pub fn mkdir(root: &Path, rel: &str) -> Result<()> {
    if rel.is_empty() {
        return Err(CoreError::protocol(
            ErrorCode::AlreadyExists,
            "共享根目录已存在",
        ));
    }
    let path = resolve_in_root(root, rel)?;
    if path.exists() {
        return Err(CoreError::protocol(ErrorCode::AlreadyExists, "路径已存在"));
    }
    fs::create_dir(&path).map_err(map_io)?;
    Ok(())
}

pub fn rename_path(root: &Path, from: &str, to: &str, replace: bool) -> Result<()> {
    if from.is_empty() || to.is_empty() {
        return Err(CoreError::protocol(
            ErrorCode::InvalidPath,
            "不能重命名共享根目录",
        ));
    }
    let src = resolve_in_root(root, from)?;
    if !src.exists() {
        return Err(CoreError::protocol(ErrorCode::NotFound, "源路径不存在"));
    }
    let dest = resolve_in_root(root, to)?;
    if dest.exists() {
        if !replace {
            return Err(CoreError::protocol(
                ErrorCode::AlreadyExists,
                "目标路径已存在",
            ));
        }
        if dest.is_dir() {
            return Err(CoreError::protocol(
                ErrorCode::AlreadyExists,
                "不能覆盖已存在的目录",
            ));
        }
        unlink_to_trash(root, to)?;
    }
    if let Some(parent) = dest.parent() {
        if !parent.exists() {
            return Err(CoreError::protocol(ErrorCode::NotFound, "目标父目录不存在"));
        }
    }
    fs::rename(&src, &dest).map_err(map_io)?;
    Ok(())
}

/// 删除文件或空目录，实际移动到共享根下的回收站，并记下原来的路径以便还原。
pub fn unlink_to_trash(root: &Path, rel: &str) -> Result<()> {
    if rel.is_empty() {
        return Err(CoreError::protocol(
            ErrorCode::InvalidPath,
            "不能删除共享根目录",
        ));
    }
    let path = resolve_in_root(root, rel)?;
    if !path.exists() {
        return Err(CoreError::protocol(ErrorCode::NotFound, "路径不存在"));
    }
    if path.is_dir() {
        let mut entries = fs::read_dir(&path).map_err(map_io)?;
        if entries.next().is_some() {
            return Err(CoreError::protocol(ErrorCode::NotEmpty, "目录不是空的"));
        }
    }

    let trash_dir = root.join(TRASH_DIR_NAME);
    fs::create_dir_all(&trash_dir).map_err(map_io)?;
    let stamp = now_unix_ms();
    let id = unique_trash_id(&trash_dir, stamp);
    let item_dir = trash_dir.join(&id);
    fs::create_dir(&item_dir).map_err(map_io)?;

    let file_name = path
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| "item".into());
    let meta = TrashMeta {
        original_path: rel.to_string(),
        name: file_name.clone(),
        is_dir: path.is_dir(),
        deleted_unix_ms: stamp,
    };
    let meta_bytes = serde_json::to_vec_pretty(&meta)
        .map_err(|err| CoreError::Other(format!("无法写入回收站记录: {err}")))?;
    fs::write(item_dir.join(TRASH_META_NAME), meta_bytes).map_err(map_io)?;
    fs::rename(&path, item_dir.join(TRASH_ITEM_NAME)).map_err(map_io)?;
    Ok(())
}

/// 列出回收站。损坏或缺少记录的项会被跳过。
pub fn list_trash(root: &Path) -> Result<Vec<TrashEntry>> {
    let trash_dir = root.join(TRASH_DIR_NAME);
    if !trash_dir.exists() {
        return Ok(Vec::new());
    }

    let mut entries = Vec::new();
    for item in fs::read_dir(&trash_dir).map_err(map_io)? {
        let item = item.map_err(map_io)?;
        if !item.path().is_dir() {
            continue;
        }
        let id = item.file_name().to_string_lossy().to_string();
        if !is_safe_trash_id(&id) {
            continue;
        }
        let Ok(meta) = read_trash_meta(&item.path()) else {
            continue;
        };
        let stored = item.path().join(TRASH_ITEM_NAME);
        let size = fs::metadata(&stored)
            .ok()
            .filter(|meta| meta.is_file())
            .map(|meta| meta.len())
            .unwrap_or(0);
        entries.push(TrashEntry {
            id,
            name: meta.name,
            original_path: meta.original_path,
            is_dir: meta.is_dir,
            size,
            deleted_unix_ms: meta.deleted_unix_ms,
        });
    }
    entries.sort_by(|left, right| right.deleted_unix_ms.cmp(&left.deleted_unix_ms));
    Ok(entries)
}

/// 把回收站中的一项移回原来的路径。目标已存在时拒绝覆盖。
pub fn restore_trash(root: &Path, id: &str) -> Result<String> {
    let item_dir = trash_item_dir(root, id)?;
    let meta = read_trash_meta(&item_dir)?;
    let dest = resolve_in_root(root, &meta.original_path)?;
    if dest.exists() {
        return Err(CoreError::protocol(
            ErrorCode::AlreadyExists,
            "原来的路径已经有文件，无法还原",
        ));
    }
    if let Some(parent) = dest.parent() {
        if !parent.exists() {
            return Err(CoreError::protocol(
                ErrorCode::NotFound,
                "原来的父目录不存在，无法还原",
            ));
        }
    }
    fs::rename(item_dir.join(TRASH_ITEM_NAME), &dest).map_err(map_io)?;
    fs::remove_dir_all(&item_dir).map_err(map_io)?;
    Ok(meta.original_path)
}

/// 清空回收站。共享目录里的正常文件不受影响。
pub fn empty_trash(root: &Path) -> Result<()> {
    let trash_dir = root.join(TRASH_DIR_NAME);
    if trash_dir.exists() {
        fs::remove_dir_all(&trash_dir).map_err(map_io)?;
    }
    Ok(())
}

const TRASH_META_NAME: &str = "meta.json";
const TRASH_ITEM_NAME: &str = "item";

#[derive(Debug, Serialize, Deserialize)]
struct TrashMeta {
    original_path: String,
    name: String,
    is_dir: bool,
    deleted_unix_ms: u64,
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0)
}

fn unique_trash_id(trash_dir: &Path, stamp: u64) -> String {
    let mut id = stamp.to_string();
    let mut index = 1;
    while trash_dir.join(&id).exists() {
        id = format!("{stamp}-{index}");
        index += 1;
    }
    id
}

fn is_safe_trash_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
}

fn trash_item_dir(root: &Path, id: &str) -> Result<PathBuf> {
    if !is_safe_trash_id(id) {
        return Err(CoreError::protocol(
            ErrorCode::InvalidPath,
            "回收站编号不合法",
        ));
    }
    let item_dir = root.join(TRASH_DIR_NAME).join(id);
    if !item_dir.is_dir() {
        return Err(CoreError::protocol(
            ErrorCode::NotFound,
            "回收站中没有这一项",
        ));
    }
    Ok(item_dir)
}

fn read_trash_meta(item_dir: &Path) -> Result<TrashMeta> {
    let raw = fs::read(item_dir.join(TRASH_META_NAME)).map_err(map_io)?;
    serde_json::from_slice(&raw)
        .map_err(|_| CoreError::protocol(ErrorCode::Io, "回收站记录损坏，无法还原"))
}

fn listed_metadata(item: &fs::DirEntry) -> std::io::Result<fs::Metadata> {
    #[cfg(target_os = "android")]
    {
        // 不跟随符号链接，避免列目录时钻进另一个挂载点后卡住。
        item.path().symlink_metadata().or_else(|_| item.metadata())
    }
    #[cfg(not(target_os = "android"))]
    {
        item.metadata().or_else(|_| item.path().symlink_metadata())
    }
}

fn entry_from_listed(rel_dir: &str, name: String, meta: &fs::Metadata) -> DirEntry {
    let path = if rel_dir.is_empty() {
        name.clone()
    } else {
        format!("{rel_dir}/{name}")
    };
    let modified_unix_ms = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0);
    DirEntry {
        name,
        path,
        is_dir: meta.is_dir(),
        size: if meta.is_dir() { 0 } else { meta.len() },
        modified_unix_ms,
        generation: 0,
    }
}

fn entry_from_path(root: &Path, path: &Path, name: String) -> Result<DirEntry> {
    let meta = fs::metadata(path).map_err(map_io)?;
    let modified_unix_ms = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0);
    Ok(DirEntry {
        name,
        path: to_rel_path(root, path)?,
        is_dir: meta.is_dir(),
        size: if meta.is_dir() { 0 } else { meta.len() },
        modified_unix_ms,
        generation: 0,
    })
}

fn map_io(err: std::io::Error) -> CoreError {
    match err.kind() {
        std::io::ErrorKind::NotFound => CoreError::protocol(ErrorCode::NotFound, "路径不存在"),
        std::io::ErrorKind::PermissionDenied => {
            CoreError::protocol(ErrorCode::Io, "没有权限访问该路径")
        }
        std::io::ErrorKind::AlreadyExists => {
            CoreError::protocol(ErrorCode::AlreadyExists, "路径已存在")
        }
        _ => CoreError::Io(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_dir_returns_relative_child_paths() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("lount-list-{stamp}"));
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("docs").join("note.txt"), b"ok").unwrap();
        fs::write(root.join("readme.txt"), b"hi").unwrap();

        let root_entries = list_dir(&root, "").unwrap();
        let names: Vec<_> = root_entries.iter().map(|item| item.path.as_str()).collect();
        assert!(names.contains(&"docs"));
        assert!(names.contains(&"readme.txt"));

        let docs = list_dir(&root, "docs").unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].name, "note.txt");
        assert_eq!(docs[0].path, "docs/note.txt");
        assert_eq!(docs[0].size, 2);

        let _ = fs::remove_dir_all(root);
    }
}
