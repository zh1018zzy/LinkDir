use std::path::{Component, Path, PathBuf};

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
}
