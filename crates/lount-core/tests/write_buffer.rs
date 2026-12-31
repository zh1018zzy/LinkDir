use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lount_core::{serve_on, ClientKind, Invite, RemoteShare, ShareConfig};

const FILE_NAME: &str = "export.mp4";

fn temp_dir(prefix: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("lount-write-{prefix}-{stamp}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

async fn setup(size: usize) -> (PathBuf, RemoteShare, tokio::task::JoinHandle<lount_core::Result<()>>) {
    let root = temp_dir("case");
    fs::write(root.join(FILE_NAME), vec![0u8; size]).unwrap();

    let token = "write-buffer-test-token".to_string();
    let mut server = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    server.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = server.fingerprint().to_string();
    let (addr, handle) = serve_on(server).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);
    let share = RemoteShare::connect_as(invite, 4, ClientKind::Mount)
        .await
        .unwrap();
    let _write_handle = share.open(FILE_NAME, true).await.unwrap();
    (root, share, handle)
}

fn cleanup(root: PathBuf, share: RemoteShare, handle: tokio::task::JoinHandle<lount_core::Result<()>>) {
    drop(share);
    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn sequential_writes_coalesce_into_few_batches() {
    let (root, share, handle) = setup(0).await;
    let block = 64 * 1024;
    let blocks = 24; // 1.5 MiB，触发一次 1 MiB 自动刷
    for i in 0..blocks {
        let payload = vec![i as u8; block];
        share
            .write_at(FILE_NAME, i as u64 * block as u64, &payload)
            .await
            .unwrap_or_else(|err| panic!("write_at block {i} failed: {err:?}"));
    }
    // 阈值自动刷或后台兜底刷会先落盘一部分，剩余内容由 flush 收尾。
    share.flush(FILE_NAME).await.unwrap();

    let stats = share.write_stats();
    assert_eq!(stats.buffered_bytes, 0);
    assert!(
        stats.flushed_batches >= 1 && stats.flushed_batches < blocks,
        "24 次写应合并成更少批次，实际 {}",
        stats.flushed_batches
    );
    let content = fs::read(root.join(FILE_NAME)).unwrap();
    assert_eq!(content.len(), blocks * block);
    for i in 0..blocks {
        assert_eq!(&content[i * block..(i + 1) * block], &vec![i as u8; block]);
    }
    cleanup(root, share, handle);
}

#[tokio::test]
async fn read_your_writes_and_size_before_flush() {
    let (root, share, handle) = setup(4096).await;
    let payload = vec![0x5A; 128 * 1024];
    share.write_at(FILE_NAME, 0, &payload).await.unwrap();

    // 大小与读取都必须包含刚写入的内容，无论后台兜底刷盘是否已触发。
    assert_eq!(share.stat(FILE_NAME).await.unwrap().size as usize, payload.len());
    assert_eq!(share.read_at(FILE_NAME, 0, 4096).await.unwrap(), payload[..4096]);
    assert_eq!(share.read_at(FILE_NAME, 0, payload.len() as u32).await.unwrap(), payload);

    share.flush(FILE_NAME).await.unwrap();
    assert_eq!(fs::read(root.join(FILE_NAME)).unwrap(), payload);
    cleanup(root, share, handle);
}

#[tokio::test]
async fn overlay_merges_buffered_and_remote_bytes() {
    let (root, share, handle) = setup(8192).await;
    share.write_at(FILE_NAME, 4096, b"ABCD").await.unwrap();
    let got = share.read_at(FILE_NAME, 4092, 12).await.unwrap();
    assert_eq!(&got[..4], &[0, 0, 0, 0]);
    assert_eq!(&got[4..8], b"ABCD");
    assert_eq!(&got[8..], &[0, 0, 0, 0]);
    share.flush(FILE_NAME).await.unwrap();
    assert_eq!(&fs::read(root.join(FILE_NAME)).unwrap()[4096..4100], b"ABCD");
    cleanup(root, share, handle);
}

#[tokio::test]
async fn truncate_and_rename_flush_pending_writes() {
    let (root, share, handle) = setup(8192).await;
    share.write_at(FILE_NAME, 0, b"pending").await.unwrap();
    share.truncate(FILE_NAME, 100).await.unwrap();
    assert_eq!(share.write_stats().buffered_bytes, 0);
    assert_eq!(fs::read(root.join(FILE_NAME)).unwrap().len(), 100);

    share.write_at(FILE_NAME, 10, b"moved").await.unwrap();
    let renamed = "moved.mp4";
    share.rename(FILE_NAME, renamed, false).await.unwrap();
    assert_eq!(share.write_stats().buffered_bytes, 0);
    assert_eq!(&fs::read(root.join(renamed)).unwrap()[10..15], b"moved");
    cleanup(root, share, handle);
}

#[tokio::test]
async fn buffered_write_does_not_pollute_read_cache() {
    let (root, share, handle) = setup(512 * 1024).await;
    // 先顺序读一次，让首块进入读缓存。
    assert_eq!(share.read_at(FILE_NAME, 0, 4096).await.unwrap(), vec![0u8; 4096]);
    let hits_before = share.cache_stats().hits;

    share
        .write_at(FILE_NAME, 4096, &[0xAB; 4096])
        .await
        .unwrap();
    // 未刷盘：缓存里的旧块不能直接命中，必须叠加写缓冲。
    let got = share.read_at(FILE_NAME, 0, 8192).await.unwrap();
    assert_eq!(&got[..4096], &vec![0u8; 4096][..]);
    assert_eq!(&got[4096..], &vec![0xAB; 4096][..]);
    assert_eq!(share.cache_stats().hits, hits_before);

    // 刷盘后缓存失效，重新读到的内容一致。
    share.flush(FILE_NAME).await.unwrap();
    let after = share.read_at(FILE_NAME, 0, 8192).await.unwrap();
    assert_eq!(after, got);
    assert_eq!(&fs::read(root.join(FILE_NAME)).unwrap()[4096..8192], &vec![0xAB; 4096][..]);
    cleanup(root, share, handle);
}

#[tokio::test]
async fn background_flusher_persists_small_random_writes() {
    let (root, share, handle) = setup(4096).await;
    share.write_at(FILE_NAME, 7, b"tick").await.unwrap();

    let mut persisted = false;
    for _ in 0..40 {
        if &fs::read(root.join(FILE_NAME)).unwrap()[7..11] == b"tick" {
            persisted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(persisted, "后台兜底刷盘应在 1 秒内落盘");
    cleanup(root, share, handle);
}
