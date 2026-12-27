//! 读取共享根目录所在磁盘的真实容量。

use std::path::Path;
#[cfg(target_os = "android")]
use std::path::PathBuf;
#[cfg(target_os = "android")]
use std::sync::Mutex;
#[cfg(target_os = "android")]
use std::time::{Duration, Instant};

use linkdisk_proto::VolumeStat;
#[cfg(any(unix, not(any(windows, unix))))]
use linkdisk_proto::ErrorCode;

use crate::error::{CoreError, Result};

#[cfg(target_os = "android")]
static ANDROID_VOLUME_CACHE: Mutex<Option<(PathBuf, Instant, VolumeStat)>> = Mutex::new(None);

/// 查询 `root` 所在卷的总容量、空闲容量和当前用户可用容量。
pub fn volume_stat(root: &Path) -> Result<VolumeStat> {
    #[cfg(windows)]
    {
        windows_volume_stat(root)
    }
    #[cfg(target_os = "android")]
    {
        android_volume_stat(root)
    }
    #[cfg(all(unix, not(target_os = "android")))]
    {
        unix_volume_stat(root)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = root;
        Err(CoreError::protocol(
            ErrorCode::Io,
            "当前平台无法读取磁盘容量",
        ))
    }
}

#[cfg(windows)]
fn windows_volume_stat(root: &Path) -> Result<VolumeStat> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            lp_directory_name: *const u16,
            lp_free_bytes_available_to_caller: *mut u64,
            lp_total_number_of_bytes: *mut u64,
            lp_total_number_of_free_bytes: *mut u64,
        ) -> i32;
        fn GetDiskFreeSpaceW(
            lp_root_path_name: *const u16,
            lp_sectors_per_cluster: *mut u32,
            lp_bytes_per_sector: *mut u32,
            lp_number_of_free_clusters: *mut u32,
            lp_total_number_of_clusters: *mut u32,
        ) -> i32;
    }

    let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
    if ok == 0 {
        return Err(CoreError::Io(std::io::Error::last_os_error()));
    }

    let mut sectors_per_cluster = 0u32;
    let mut bytes_per_sector = 0u32;
    let mut free_clusters = 0u32;
    let mut total_clusters = 0u32;
    let block_ok = unsafe {
        GetDiskFreeSpaceW(
            wide.as_ptr(),
            &mut sectors_per_cluster,
            &mut bytes_per_sector,
            &mut free_clusters,
            &mut total_clusters,
        )
    };
    let block_size = if block_ok != 0 {
        sectors_per_cluster
            .saturating_mul(bytes_per_sector)
            .max(512)
    } else {
        4096
    };

    Ok(VolumeStat {
        total_bytes: total,
        free_bytes: free,
        available_bytes: available,
        block_size,
    })
}

#[cfg(target_os = "android")]
fn android_volume_stat(root: &Path) -> Result<VolumeStat> {
    if let Some(cached) = cached_android_volume(root) {
        return Ok(cached);
    }
    let path = root.to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(unix_volume_stat(&path));
    });
    // 打开挂载盘时资源管理器会先问容量。statvfs 若卡住，先回一组可用数字，避免整盘未响应。
    let stat = match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(stat)) if stat.total_bytes > 0 => stat,
        _ => VolumeStat {
            total_bytes: 64 * 1024 * 1024 * 1024,
            free_bytes: 32 * 1024 * 1024 * 1024,
            available_bytes: 32 * 1024 * 1024 * 1024,
            block_size: 4096,
        },
    };
    store_android_volume(root, stat.clone());
    Ok(stat)
}

#[cfg(target_os = "android")]
fn cached_android_volume(root: &Path) -> Option<VolumeStat> {
    let cache = ANDROID_VOLUME_CACHE.lock().ok()?;
    let (path, at, stat) = cache.as_ref()?;
    if path == root && at.elapsed() < Duration::from_secs(15) {
        Some(stat.clone())
    } else {
        None
    }
}

#[cfg(target_os = "android")]
fn store_android_volume(root: &Path, stat: VolumeStat) {
    if let Ok(mut cache) = ANDROID_VOLUME_CACHE.lock() {
        *cache = Some((root.to_path_buf(), Instant::now(), stat));
    }
}

#[cfg(unix)]
fn unix_volume_stat(root: &Path) -> Result<VolumeStat> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(root.as_os_str().as_bytes())
        .map_err(|_| CoreError::protocol(ErrorCode::InvalidPath, "共享路径包含无效字符"))?;
    let mut buf = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    let rc = unsafe { libc::statvfs(path.as_ptr(), buf.as_mut_ptr()) };
    if rc != 0 {
        return Err(CoreError::Io(std::io::Error::last_os_error()));
    }
    let buf = unsafe { buf.assume_init() };
    let block_size = if buf.f_frsize > 0 {
        buf.f_frsize as u64
    } else {
        buf.f_bsize as u64
    }
    .max(512);
    Ok(VolumeStat {
        total_bytes: (buf.f_blocks as u64).saturating_mul(block_size),
        free_bytes: (buf.f_bfree as u64).saturating_mul(block_size),
        available_bytes: (buf.f_bavail as u64).saturating_mul(block_size),
        block_size: u32::try_from(block_size).unwrap_or(4096),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn volume_stat_reports_real_capacity() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("linkdisk-volume-{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        let stat = volume_stat(&dir).unwrap();
        assert!(stat.total_bytes > 0);
        assert!(stat.free_bytes <= stat.total_bytes);
        assert!(stat.available_bytes <= stat.total_bytes);
        assert!(stat.block_size >= 512);
        let _ = fs::remove_dir_all(dir);
    }
}
