//! 把远程共享挂载成本地盘符。当前实现面向 Windows + WinFsp。

use std::sync::Arc;

use mountfs_core::RemoteShare;
use thiserror::Error;

#[cfg(windows)]
mod windows;

/// 挂载错误。
#[derive(Debug, Error)]
pub enum MountError {
    #[error("{0}")]
    Message(String),
    #[error("当前系统还不支持盘符挂载")]
    Unsupported,
}

/// 保持挂载存活。丢弃时卸载盘符。
pub struct MountHandle {
    // Drop 时卸载盘符，字段本身不必再读。
    #[cfg(windows)]
    #[allow(dead_code)]
    inner: windows::WindowsMount,
}

impl MountHandle {
    /// 主动卸载。
    pub fn unmount(self) {
        drop(self);
    }
}

/// 让当前进程能找到 WinFsp 的 DLL。桌面端和命令行应在启动时调用。
pub fn prepare_runtime() {
    #[cfg(windows)]
    windows::prepare_winfsp_dll_path();
}

/// 把已经连上的远程共享挂到 `mountpoint`，例如 `M:`。
pub fn mount_share(share: Arc<RemoteShare>, mountpoint: &str) -> Result<MountHandle, MountError> {
    #[cfg(windows)]
    {
        let inner = windows::mount_windows(share, mountpoint)?;
        Ok(MountHandle { inner })
    }
    #[cfg(not(windows))]
    {
        let _ = (share, mountpoint);
        Err(MountError::Unsupported)
    }
}
