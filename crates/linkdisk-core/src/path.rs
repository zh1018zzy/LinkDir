use std::path::{Component, Path, PathBuf};
#[cfg(target_os = "android")]
use std::time::Duration;

use linkdisk_proto::ErrorCode;

use crate::error::{CoreError, Result};

/// 回收站目录名。列目录时对客户端隐藏。
pub const TRASH_DIR_NAME: &str = ".linkdisk-trash";
/// 共享端内部元数据目录，保存文件版本，不对客户端展示。
pub const META_DIR_NAME: &str = ".linkdisk-meta";

/// 把客户端路径规范成相对路径，拒绝逃出共享根目录。
pub fn normalize_rel_path(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "/" || trimmed == "\\" {
        return Ok(String::new());
    }

    let replaced = trimmed.replace('\\', "/");
    if replaced.starts_with('/') || replaced.contains(':') {
        return Err(CoreError::protocol(
            ErrorCode::InvalidPath,
            "路径必须相对共享根目录",
        ));
    }

    let mut parts = Vec::new();
    for part in replaced.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(CoreError::protocol(
                ErrorCode::InvalidPath,
                "路径不能包含 ..",
            ));
        }
        if part == TRASH_DIR_NAME {
            return Err(CoreError::protocol(
                ErrorCode::InvalidPath,
                "不能直接访问回收站目录",
            ));
        }
        if part == META_DIR_NAME {
            return Err(CoreError::protocol(
                ErrorCode::InvalidPath,
                "不能直接访问内部元数据目录",
            ));
        }
        if part.contains('\0') {
            return Err(CoreError::protocol(
                ErrorCode::InvalidPath,
                "路径包含非法字符",
            ));
        }
        parts.push(part);
    }
    Ok(parts.join("/"))
}

/// 共享根目录的可用绝对路径。
///
/// Android 的 `realpath` 可能改写到应用读不到的位置，或在共享存储上卡住，
/// 所以这里只取绝对路径，不跟随解析。
pub fn share_root(root: &Path) -> Result<PathBuf> {
    let resolved = canonicalize_existing(root)?;
    let is_dir = std::fs::metadata(&resolved)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
        || root.is_dir();
    if !is_dir {
        return Err(CoreError::protocol(
            ErrorCode::NotADirectory,
            "共享路径必须是目录",
        ));
    }
    Ok(resolved)
}

/// 把规范化相对路径解析到共享根目录下，并确保结果仍在根内。
pub fn resolve_in_root(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel = normalize_rel_path(rel)?;
    let mut joined = root.to_path_buf();
    if !rel.is_empty() {
        for part in rel.split('/') {
            joined.push(part);
        }
    }

    let root_canon = canonicalize_existing(root)?;
    if joined.exists() {
        let canon = canonicalize_existing(&joined)?;
        ensure_within_root(&root_canon, &canon)?;
        reject_escaped_symlink(&root_canon, &canon)?;
        return Ok(canon);
    }

    // 目标还不存在时，检查最近的已存在父目录，防止通过符号链接逃逸。
    let mut current = joined.clone();
    while let Some(parent) = current.parent() {
        if parent.exists() {
            let parent_canon = canonicalize_existing(parent)?;
            ensure_within_root(&root_canon, &parent_canon)?;
            break;
        }
        current = parent.to_path_buf();
    }

    // 再拒绝路径分量里残留的父目录跳转。
    for component in joined.components() {
        if matches!(component, Component::ParentDir) {
            return Err(CoreError::protocol(
                ErrorCode::InvalidPath,
                "路径不能包含 ..",
            ));
        }
    }
    Ok(joined)
}

fn canonicalize_existing(path: &Path) -> Result<PathBuf> {
    if !path.exists() {
        return Err(CoreError::protocol(
            ErrorCode::NotFound,
            format!("路径不存在: {}", path.display()),
        ));
    }
    #[cfg(target_os = "android")]
    {
        absolute_existing(path)
    }
    #[cfg(not(target_os = "android"))]
    {
        std::fs::canonicalize(path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                CoreError::protocol(
                    ErrorCode::NotFound,
                    format!("路径不存在: {}", path.display()),
                )
            } else {
                CoreError::Io(err)
            }
        })
    }
}

#[cfg(target_os = "android")]
fn absolute_existing(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_err(CoreError::Io)?.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        if !matches!(component, Component::CurDir) {
            normalized.push(component.as_os_str());
        }
    }
    Ok(normalized)
}

fn reject_escaped_symlink(root: &Path, path: &Path) -> Result<()> {
    #[cfg(not(target_os = "android"))]
    {
        let _ = (root, path);
        Ok(())
    }
    #[cfg(target_os = "android")]
    {
        // 不解析普通路径；只有碰到符号链接时才尝试 realpath，并限制等待时间。
        let Ok(rel) = path.strip_prefix(root) else {
            return Err(CoreError::protocol(
                ErrorCode::InvalidPath,
                "路径超出共享根目录",
            ));
        };
        let mut current = root.to_path_buf();
        for component in rel.components() {
            current.push(component.as_os_str());
            let Ok(meta) = std::fs::symlink_metadata(&current) else {
                continue;
            };
            if !meta.file_type().is_symlink() {
                continue;
            }
            if let Some(Ok(target)) = canonicalize_timeout(&current, Duration::from_millis(400)) {
                let root_real = canonicalize_timeout(root, Duration::from_millis(400))
                    .and_then(|result| result.ok())
                    .unwrap_or_else(|| root.to_path_buf());
                if !target.starts_with(&root_real) && !target.starts_with(root) {
                    return Err(CoreError::protocol(
                        ErrorCode::InvalidPath,
                        "路径超出共享根目录",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "android")]
fn canonicalize_timeout(
    path: &Path,
    timeout: Duration,
) -> Option<std::io::Result<PathBuf>> {
    let path = path.to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(std::fs::canonicalize(&path));
    });
    rx.recv_timeout(timeout).ok()
}

fn ensure_within_root(root: &Path, target: &Path) -> Result<()> {
    if target.starts_with(root) {
        Ok(())
    } else {
        Err(CoreError::protocol(
            ErrorCode::InvalidPath,
            "路径超出共享根目录",
        ))
    }
}

/// 把系统路径转回协议使用的相对路径。
pub fn to_rel_path(root: &Path, full: &Path) -> Result<String> {
    let root_canon = canonicalize_existing(root)?;
    let full_canon = if full.exists() {
        canonicalize_existing(full)?
    } else {
        full.to_path_buf()
    };
    let rel = full_canon
        .strip_prefix(&root_canon)
        .map_err(|_| CoreError::protocol(ErrorCode::InvalidPath, "路径超出共享根目录"))?;
    let text = rel.to_string_lossy().replace('\\', "/");
    if text == "." {
        Ok(String::new())
    } else {
        Ok(text)
    }
}

pub fn is_hidden_name(name: &str) -> bool {
    name == TRASH_DIR_NAME || name == META_DIR_NAME
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reject_parent_escape() {
        let err = normalize_rel_path("../secret").unwrap_err();
        assert_eq!(err.code(), linkdisk_proto::ErrorCode::InvalidPath);
    }

    #[test]
    fn resolve_keeps_file_inside_root() {
        let root = std::env::temp_dir().join("linkdisk-path-test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("docs").join("a.txt"), b"ok").unwrap();
        let resolved = resolve_in_root(&root, "docs/a.txt").unwrap();
        assert!(resolved.ends_with("a.txt"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn share_root_requires_an_existing_directory() {
        let root = std::env::temp_dir().join("linkdisk-share-root-test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let resolved = share_root(&root).unwrap();
        assert!(resolved.is_dir());
        let missing = share_root(&root.join("missing")).unwrap_err();
        assert_eq!(missing.code(), linkdisk_proto::ErrorCode::NotFound);
        let _ = fs::remove_dir_all(&root);
    }
}
