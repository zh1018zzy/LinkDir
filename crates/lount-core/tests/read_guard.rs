use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lount_core::{serve_on, Client, Invite, ShareConfig};
use lount_proto::ErrorCode;

const FILE_NAME: &str = "project.mov";
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    // 部分平台（如 macOS CI）的时钟精度较粗，并行测试仅靠时间戳会撞上同一目录。
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("lount-guard-{prefix}-{stamp}-{seq}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

async fn setup(
    read_guard: bool,
) -> (
    PathBuf,
    Invite,
    tokio::task::JoinHandle<lount_core::Result<()>>,
) {
    let root = temp_dir("case");
    fs::write(root.join(FILE_NAME), b"hello world").unwrap();
    let token = "read-guard-token".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    config.read_guard = read_guard;
    let fingerprint = config.fingerprint().to_string();
    let (addr, handle) = serve_on(config).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);
    (root, invite, handle)
}

fn cleanup(root: PathBuf, handle: tokio::task::JoinHandle<lount_core::Result<()>>) {
    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn read_guard_blocks_foreign_write_until_read_closed() {
    let (root, invite, handle) = setup(true).await;
    let mut a = Client::connect(&invite).await.unwrap();
    let mut b = Client::connect(&invite).await.unwrap();

    let read_handle = a.open_file(FILE_NAME, false).await.unwrap();
    assert_eq!(
        b.open_file(FILE_NAME, true).await.unwrap_err().code(),
        ErrorCode::WouldBlock
    );
    assert_eq!(
        b.write_range(FILE_NAME, 0, false, b"x")
            .await
            .unwrap_err()
            .code(),
        ErrorCode::WouldBlock
    );
    assert_eq!(
        b.unlink(FILE_NAME).await.unwrap_err().code(),
        ErrorCode::WouldBlock
    );
    assert_eq!(
        b.rename_replace(FILE_NAME, "moved.mov", false)
            .await
            .unwrap_err()
            .code(),
        ErrorCode::WouldBlock
    );
    assert_eq!(fs::read(root.join(FILE_NAME)).unwrap(), b"hello world");

    // 读句柄关闭后，其他客户端才能写。
    a.close_file(read_handle).await.unwrap();
    b.write_range(FILE_NAME, 0, false, b"ok").await.unwrap();
    assert_eq!(&fs::read(root.join(FILE_NAME)).unwrap()[..2], b"ok");
    cleanup(root, handle);
}

#[tokio::test]
async fn own_read_handle_does_not_block_own_write() {
    let (root, invite, handle) = setup(true).await;
    let mut a = Client::connect(&invite).await.unwrap();

    let read = a.open_file(FILE_NAME, false).await.unwrap();
    let write = a.open_file(FILE_NAME, true).await.unwrap();
    a.write_range(FILE_NAME, 0, false, b"self").await.unwrap();
    a.close_file(write).await.unwrap();
    a.close_file(read).await.unwrap();
    assert_eq!(&fs::read(root.join(FILE_NAME)).unwrap()[..4], b"self");
    cleanup(root, handle);
}

#[tokio::test]
async fn read_guard_disabled_allows_foreign_write() {
    let (root, invite, handle) = setup(false).await;
    let mut a = Client::connect(&invite).await.unwrap();
    let mut b = Client::connect(&invite).await.unwrap();

    let read_handle = a.open_file(FILE_NAME, false).await.unwrap();
    b.write_range(FILE_NAME, 0, false, b"ok").await.unwrap();
    a.close_file(read_handle).await.unwrap();
    assert_eq!(&fs::read(root.join(FILE_NAME)).unwrap()[..2], b"ok");
    cleanup(root, handle);
}

#[tokio::test]
async fn read_busy_does_not_create_conflict_copy() {
    let (root, invite, handle) = setup(true).await;
    let mut a = Client::connect(&invite).await.unwrap();
    let mut b = Client::connect(&invite).await.unwrap();
    let read_handle = a.open_file(FILE_NAME, false).await.unwrap();

    let err = b.write_all(FILE_NAME, b"new-content").await.unwrap_err();
    assert_eq!(err.code(), ErrorCode::WouldBlock);
    assert!(
        err.to_string().contains("文件正在被其他设备读取"),
        "错误文案应说明原因: {err}"
    );
    assert!(
        !err.to_string().contains("已保存为"),
        "只读占用不应另存冲突副本: {err}"
    );
    let names: Vec<String> = fs::read_dir(&root)
        .unwrap()
        .map(|item| item.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| !name.starts_with('.'))
        .collect();
    assert_eq!(names, vec![FILE_NAME.to_string()], "不应留下冲突副本");

    a.close_file(read_handle).await.unwrap();
    b.write_all(FILE_NAME, b"new-content").await.unwrap();
    assert_eq!(fs::read(root.join(FILE_NAME)).unwrap(), b"new-content");
    cleanup(root, handle);
}

#[tokio::test]
async fn disconnect_releases_read_guard() {
    let (root, invite, handle) = setup(true).await;
    let mut a = Client::connect(&invite).await.unwrap();
    let mut b = Client::connect(&invite).await.unwrap();

    let _read_handle = a.open_file(FILE_NAME, false).await.unwrap();
    assert_eq!(
        b.write_range(FILE_NAME, 0, false, b"x")
            .await
            .unwrap_err()
            .code(),
        ErrorCode::WouldBlock
    );
    drop(a);

    let mut written = false;
    for _ in 0..50 {
        if b.write_range(FILE_NAME, 0, false, b"ok").await.is_ok() {
            written = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(written, "客户端断开后应释放只读占用");
    cleanup(root, handle);
}
