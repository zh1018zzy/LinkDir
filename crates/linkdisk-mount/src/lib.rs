//! 把远程共享挂载成本地磁盘。Windows 走 WinFsp，macOS / Linux 走 FUSE。

use std::sync::Arc;

use linkdisk_core::RemoteShare;
use thiserror::Error;

#[cfg(windows)]
mod windows;

#[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
mod unix;

/// 挂载错误。
#[derive(Debug, Error)]
pub enum MountError {
    #[error("{0}")]
    Message(String),
    #[error("mount_unsupported")]
    Unsupported,
}

/// 保持挂载存活。丢弃时卸载。
pub struct MountHandle {
    // Drop 时卸载，字段本身不必再读。
    #[cfg(windows)]
    #[allow(dead_code)]
    inner: windows::WindowsMount,
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
    #[allow(dead_code)]
    inner: unix::UnixMount,
}

impl MountHandle {
    /// 主动卸载。
    pub fn unmount(self) {
        drop(self);
    }
}

/// 让当前进程能找到平台挂载依赖。桌面端和命令行应在启动时调用。
pub fn prepare_runtime() {
    #[cfg(windows)]
    windows::prepare_winfsp_dll_path();
}

/// 把已经连上的远程共享挂到 `mountpoint`。
/// Windows 使用盘符，例如 `M:`；macOS / Linux 使用目录。
pub fn mount_share(share: Arc<RemoteShare>, mountpoint: &str) -> Result<MountHandle, MountError> {
    #[cfg(windows)]
    {
        let inner = windows::mount_windows(share, mountpoint)?;
        Ok(MountHandle { inner })
    }
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
    {
        let inner = unix::mount_unix(share, mountpoint)?;
        Ok(MountHandle { inner })
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (share, mountpoint);
        Err(MountError::Unsupported)
    }
}
