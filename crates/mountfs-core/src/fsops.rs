use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mountfs_proto::{DirEntry, ErrorCode, DEFAULT_CHUNK_SIZE};

use crate::error::{CoreError, Result};
use crate::path::{is_hidden_name, resolve_in_root, to_rel_path, TRASH_DIR_NAME};

/// 列出目录。空路径表示共享根目录。
pub fn list_dir(root: &Path, rel: &str) -> Result<Vec<DirEntry>> {
    let dir = resolve_in_root(root, rel)?;
    let meta = fs::metadata(&dir).map_err(map_io)?;
    if !meta.is_dir() {
        return Err(CoreError::protocol(
            ErrorCode::NotADirectory,
            "目标不是目录",
        ));
    }

    let mut entries = Vec::new();
    for item in fs::read_dir(&dir).map_err(map_io)? {
        let item = item.map_err(map_io)?;
        let name = item.file_name().to_string_lossy().to_string();
        if is_hidden_name(&name) {
            continue;
        }
        entries.push(entry_from_path(root, &item.path(), name)?);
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

/// 按范围写入。文件不存在时会创建。
pub fn write_range(
    root: &Path,
    rel: &str,
    offset: u64,
    truncate: bool,
    data: &[u8],
) -> Result<u32> {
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
    Ok(data.len() as u32)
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

/// 删除文件或空目录，实际移动到共享根下的回收站。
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
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| "item".into());
    let dest = unique_trash_path(&trash_dir, stamp, &file_name);
    fs::rename(&path, dest).map_err(map_io)?;
    Ok(())
}

fn unique_trash_path(trash_dir: &Path, stamp: u128, file_name: &str) -> PathBuf {
    let mut dest = trash_dir.join(format!("{stamp}-{file_name}"));
    let mut index = 1;
    while dest.exists() {
        dest = trash_dir.join(format!("{stamp}-{index}-{file_name}"));
        index += 1;
    }
    dest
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
