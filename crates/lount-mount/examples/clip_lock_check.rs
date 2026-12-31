//! 剪映式文件锁验证：Windows LockFileEx 与 read_guard 软锁在 WinFsp 挂载盘上的实际行为。
//!
//! 默认（`read_guard` 开启，产品默认）验证：
//! 1. 本机 LockFileEx 排他锁对同挂载点其他句柄生效；
//! 2. 句柄只读打开（不加锁）期间，另一客户端写被拒（文件级只读占用软锁）；
//! 3. 关闭句柄后另一客户端可以写。
//!
//! 加 `--no-read-guard` 验证旧行为（read_guard 关闭）：
//! - 句柄只读打开并持 LockFileEx 时，另一客户端写仍然成功 —— LockFileEx 未转发到共享端。
//!
//! 用法：cargo run -p lount-mount --release --example clip_lock_check -- --drive P:

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lount_core::{serve_on, Client, ClientKind, Invite, RemoteShare, ShareConfig};
use lount_mount::{mount_share, prepare_runtime};

const LOCK_FILE: &str = "lock.mov";
const PROJECT_FILE: &str = "project.mov";
const LOCK_FROM: u64 = 0;
const LOCK_LEN: u64 = 4096;

#[cfg(windows)]
mod win {
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    pub struct Overlapped {
        pub internal: usize,
        pub internal_high: usize,
        pub offset: u32,
        pub offset_high: u32,
        pub h_event: *mut core::ffi::c_void,
    }

    impl Overlapped {
        pub fn new(offset: u64) -> Self {
            Self {
                internal: 0,
                internal_high: 0,
                offset: offset as u32,
                offset_high: (offset >> 32) as u32,
                h_event: std::ptr::null_mut(),
            }
        }
    }

    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;

    #[link(name = "kernel32")]
    extern "system" {
        fn LockFileEx(
            h_file: *mut core::ffi::c_void,
            flags: u32,
            reserved: u32,
            bytes_low: u32,
            bytes_high: u32,
            overlapped: *mut Overlapped,
        ) -> i32;
    }

    /// 排他、失败立即返回的锁。返回 Ok(()) 或 Win32 错误码。
    pub fn try_lock_exclusive(file: &std::fs::File, offset: u64, len: u64) -> Result<(), u32> {
        let mut ov = Overlapped::new(offset);
        let ok = unsafe {
            LockFileEx(
                file.as_raw_handle() as *mut core::ffi::c_void,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                len as u32,
                (len >> 32) as u32,
                &mut ov as *mut Overlapped,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(-1) as u32)
        }
    }
}

fn temp_dir() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("lount-lock-check-{stamp}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn arg_value(flag: &str, default: &str) -> String {
    let mut args = std::env::args().skip(1);
    while let Some(item) = args.next() {
        if item == flag {
            if let Some(value) = args.next() {
                return value;
            }
        }
    }
    default.to_string()
}

fn has_flag(flag: &str) -> bool {
    std::env::args().skip(1).any(|item| item == flag)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    prepare_runtime();
    let drive = arg_value("--drive", "P:");
    let no_read_guard = has_flag("--no-read-guard");
    let root = temp_dir();
    fs::write(root.join(LOCK_FILE), vec![0u8; 64 * 1024])?;
    fs::write(root.join(PROJECT_FILE), vec![0u8; 64 * 1024])?;

    let token = "lock-check-token".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0)?;
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    config.read_guard = !no_read_guard;
    let fingerprint = config.fingerprint().to_string();
    let (addr, server_handle) = serve_on(config).await?;
    let invite = Invite::tcp(addr, token, fingerprint);

    let share = Arc::new(RemoteShare::connect_as(invite.clone(), 4, ClientKind::Mount).await?);
    let mount = mount_share(Arc::clone(&share), &drive)?;
    let mounted_project = PathBuf::from(format!("{}\\{}", drive, PROJECT_FILE));
    let mut ready = false;
    for _ in 0..40 {
        if mounted_project.exists() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !ready {
        return Err(format!("挂载盘 {drive} 未就绪").into());
    }

    #[cfg(not(windows))]
    {
        let _ = (mounted_project, invite);
        println!("本示例的 LockFileEx 验证只在 Windows 上运行");
        drop(mount);
        server_handle.abort();
        let _ = fs::remove_dir_all(&root);
        return Ok(());
    }

    #[cfg(windows)]
    {
        println!(
            "挂载盘 {drive} 就绪，read_guard={}{}\n",
            !no_read_guard,
            if no_read_guard { "（--no-read-guard）" } else { "" }
        );

        // 段 1：LockFileEx 在本机挂载点上互斥。
        let mounted_lock = PathBuf::from(format!("{}\\{}", drive, LOCK_FILE));
        let handle1 = OpenOptions::new().read(true).open(&mounted_lock)?;
        let lock1 = win::try_lock_exclusive(&handle1, LOCK_FROM, LOCK_LEN);
        println!(
            "[1] 句柄1 LockFileEx 排他锁 0..{LOCK_LEN}: {}",
            match lock1 {
                Ok(()) => "成功".to_string(),
                Err(code) => format!("失败 (Win32 错误 {code})"),
            }
        );

        let mut handle2 = OpenOptions::new().read(true).write(true).open(&mounted_lock)?;
        let lock2 = win::try_lock_exclusive(&handle2, LOCK_FROM, LOCK_LEN);
        println!(
            "[2] 句柄2 本机再锁同一区间: {}",
            match lock2 {
                Ok(()) => "成功（未互斥）".to_string(),
                Err(code) => format!("被拒（Win32 错误 {code}）"),
            }
        );

        handle2.seek(SeekFrom::Start(LOCK_FROM))?;
        let local_write = handle2.write_all(b"LOCAL-WRITE");
        println!(
            "[3] 句柄2 本机写被锁区间: {}",
            match local_write {
                Ok(()) => "成功（写锁未生效）".to_string(),
                Err(err) => format!("被拒: {err}"),
            }
        );
        drop(handle2);
        drop(handle1);

        // 段 2：跨端写 project.mov。
        let handle_a = OpenOptions::new().read(true).open(&mounted_project)?;
        if no_read_guard {
            // 关掉 read_guard 时重新加锁，验证 LockFileEx 本身不会转发。
            let _ = win::try_lock_exclusive(&handle_a, LOCK_FROM, LOCK_LEN);
        }
        let mut remote = Client::connect(&invite).await?;
        let remote_write = remote
            .write_range(PROJECT_FILE, LOCK_FROM, false, b"CROSS-CLIENT")
            .await;
        match &remote_write {
            Ok(_) if no_read_guard => println!(
                "[4] 另一客户端写 project.mov: 成功 —— read_guard 已关，LockFileEx 没有转发到共享端"
            ),
            Ok(_) => println!("[4] 另一客户端写 project.mov: 成功（不符合预期）"),
            Err(err) if no_read_guard => println!("[4] 另一客户端写 project.mov: 被拒: {err}"),
            Err(err) => println!(
                "[4] 另一客户端写 project.mov: 被拒 ({err}) —— 只读占用保护生效（文件级软锁）"
            ),
        }

        drop(handle_a);
        let close_start = std::time::Instant::now();
        let mut remote_write_after = remote
            .write_range(PROJECT_FILE, LOCK_FROM, false, b"AFTER-CLOSE")
            .await;
        for _ in 0..40 {
            if remote_write_after.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            remote_write_after = remote
                .write_range(PROJECT_FILE, LOCK_FROM, false, b"AFTER-CLOSE")
                .await;
        }
        println!(
            "[5] 关闭只读句柄后另一客户端再写: {}",
            match &remote_write_after {
                Ok(_) => format!(
                    "成功（{} ms 后释放）",
                    close_start.elapsed().as_millis()
                ),
                Err(err) => format!("失败: {err}"),
            }
        );

        // 段 3：协议层范围锁对照。
        let proto_lock1 = share
            .lock_range(PROJECT_FILE, 1, LOCK_FROM, LOCK_LEN, true, false, 1001, false)
            .await;
        let proto_lock2 = remote
            .lock_range(PROJECT_FILE, 2, LOCK_FROM, LOCK_LEN, true, false, 1002, false)
            .await;
        println!(
            "[6] 协议锁对照: owner1 加锁={:?}, owner2 再锁={:?}",
            proto_lock1.as_ref().map(|_| "成功"),
            proto_lock2
                .as_ref()
                .map(|_| "成功")
                .map_err(|err| err.to_string())
        );
        let _ = share
            .unlock_range(PROJECT_FILE, 1, LOCK_FROM, LOCK_LEN, false)
            .await;
        let _ = remote
            .unlock_range(PROJECT_FILE, 2, LOCK_FROM, LOCK_LEN, false)
            .await;

        let mut disk = Vec::new();
        fs::File::open(root.join(PROJECT_FILE))?.read_to_end(&mut disk)?;
        println!(
            "[7] 共享端 project.mov 开头 12 字节: {:?}",
            String::from_utf8_lossy(&disk[..12])
        );

        drop(mount);
        server_handle.abort();
        let _ = fs::remove_dir_all(&root);
    }
    Ok(())
}
