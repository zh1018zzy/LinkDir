use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lount_core::read_cache::{CacheConfig, DEFAULT_CACHE_MAX_BYTES};
use lount_core::{serve_on, Invite, RemoteShare, ShareConfig};
use lount_proto::DEFAULT_CHUNK_SIZE;

const FILE_NAME: &str = "clip.mp4";

fn temp_dir(prefix: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("lount-cache-{prefix}-{stamp}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 生成确定性内容：每个字节等于 (offset * 31 + 7) 的低 8 位，
/// 方便按任意偏移核对读取结果。
fn pattern(size: usize) -> Vec<u8> {
    (0..size).map(|i| ((i * 31 + 7) & 0xff) as u8).collect()
}

async fn setup(size: usize, config: CacheConfig) -> (PathBuf, RemoteShare, tokio::task::JoinHandle<lount_core::Result<()>>) {
    let root = temp_dir("case");
    fs::write(root.join(FILE_NAME), pattern(size)).unwrap();

    let token = "cache-test-token".to_string();
    let mut server = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    server.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = server.fingerprint().to_string();
    let (addr, handle) = serve_on(server).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);
    let share = RemoteShare::connect_with_cache(invite, 4, lount_core::ClientKind::Mount, config)
        .await
        .unwrap();
    (root, share, handle)
}

fn cleanup(root: PathBuf, share: RemoteShare, handle: tokio::task::JoinHandle<lount_core::Result<()>>) {
    drop(share);
    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn sequential_read_hits_cache_and_prefetches_ahead() {
    let size = 3 * 1024 * 1024;
    let expected = pattern(size);
    let config = CacheConfig {
        max_bytes: DEFAULT_CACHE_MAX_BYTES,
        validation_ttl: Duration::from_secs(60),
    };
    let (root, share, handle) = setup(size, config).await;

    // 模拟剪映逐帧读取：顺序拉 4 KiB 小块。
    for offset in (0..64 * 1024).step_by(4096) {
        let got = share
            .read_at(FILE_NAME, offset as u64, 4096)
            .await
            .unwrap();
        assert_eq!(got, expected[offset..offset + 4096], "offset={offset}");
    }

    // 等后台预读把后续块补进缓存。
    let mut prefetched = false;
    for _ in 0..50 {
        if share.cache_stats().prefetched_blocks >= 4 {
            prefetched = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(prefetched, "后台预读没有启动: {:?}", share.cache_stats());

    // 预读区内的顺序读应当直接命中，不再产生额外拉取。
    let before = share.cache_stats();
    for offset in (512 * 1024..528 * 1024).step_by(4096) {
        let got = share
            .read_at(FILE_NAME, offset as u64, 4096)
            .await
            .unwrap();
        assert_eq!(got, expected[offset..offset + 4096], "offset={offset}");
    }
    let after = share.cache_stats();
    assert!(after.hits > before.hits, "预读区域应该命中缓存");
    assert_eq!(
        after.fetched_bytes, before.fetched_bytes,
        "命中缓存时不应再从远端拉取数据"
    );
    assert!(
        after.fetched_bytes <= size as u64 + 2 * DEFAULT_CHUNK_SIZE as u64,
        "顺序读加预读不应大幅重复拉取: {}",
        after.fetched_bytes
    );
    assert!(
        after.misses <= 24,
        "80 次 4 KiB 顺序读应合并成少量 256 KiB 块请求: {}",
        after.misses
    );

    cleanup(root, share, handle);
}

#[tokio::test]
async fn random_seek_fetches_only_requested_bytes() {
    let size = 3 * 1024 * 1024;
    let expected = pattern(size);
    let config = CacheConfig {
        max_bytes: DEFAULT_CACHE_MAX_BYTES,
        validation_ttl: Duration::from_secs(60),
    };
    let (root, share, handle) = setup(size, config).await;

    let offset = 1_500_000u64;
    let got = share.read_at(FILE_NAME, offset, 4096).await.unwrap();
    assert_eq!(got, expected[offset as usize..offset as usize + 4096]);

    let stats = share.cache_stats();
    assert_eq!(stats.hits, 0);
    assert_eq!(stats.misses, 1);
    assert_eq!(stats.fetched_bytes, 4096, "随机 seek 不应放大到整块");
    assert_eq!(stats.prefetched_blocks, 0, "随机 seek 不应触发预读");

    cleanup(root, share, handle);
}

#[tokio::test]
async fn large_non_sequential_read_is_chunked() {
    let size = 3 * 1024 * 1024;
    let expected = pattern(size);
    let config = CacheConfig {
        max_bytes: DEFAULT_CACHE_MAX_BYTES,
        validation_ttl: Duration::from_secs(60),
    };
    let (root, share, handle) = setup(size, config).await;

    // 先读文件尾部，让下一次读取按非顺序读处理。
    let _ = share
        .read_at(FILE_NAME, (size - 4096) as u64, 4096)
        .await
        .unwrap();

    // 一次请求 2.5 MiB，超过服务端单次 read_range 的 1 MiB 上限；
    // 必须自动拆成多个块请求，而不是把超长请求直接发给服务端。
    let offset = 100_000usize;
    let len = 2_500_000usize;
    let got = share
        .read_at(FILE_NAME, offset as u64, len as u32)
        .await
        .unwrap();
    assert_eq!(got.len(), len);
    assert_eq!(got, expected[offset..offset + len]);

    cleanup(root, share, handle);
}

#[tokio::test]
async fn local_write_invalidates_cached_blocks() {
    let size = 2 * 1024 * 1024;
    let config = CacheConfig {
        max_bytes: DEFAULT_CACHE_MAX_BYTES,
        validation_ttl: Duration::from_secs(60),
    };
    let (root, share, handle) = setup(size, config).await;

    let first = share.read_at(FILE_NAME, 0, 4096).await.unwrap();
    assert_eq!(first, pattern(4096));
    assert_eq!(share.cache_stats().hits, 0);

    let replacement = vec![0xAB; 4096];
    share.write_at(FILE_NAME, 0, &replacement).await.unwrap();
    let after = share.read_at(FILE_NAME, 0, 4096).await.unwrap();
    assert_eq!(after, replacement, "写回后必须读到新内容，不能命中旧缓存");

    cleanup(root, share, handle);
}

#[tokio::test]
async fn host_change_is_visible_after_validation_ttl() {
    let size = 2 * 1024 * 1024;
    let config = CacheConfig {
        max_bytes: DEFAULT_CACHE_MAX_BYTES,
        validation_ttl: Duration::from_millis(100),
    };
    let (root, share, handle) = setup(size, config).await;

    let first = share.read_at(FILE_NAME, 0, 4096).await.unwrap();
    assert_eq!(first, pattern(4096));
    // 让预读在覆盖首块之前尽量结束，避免竞争影响断言。
    tokio::time::sleep(Duration::from_millis(150)).await;

    let mut changed = pattern(size);
    changed[0..4096].fill(0x5A);
    fs::write(root.join(FILE_NAME), &changed).unwrap();
    // 等待文件系统修改时间越过毫秒分辨率。
    tokio::time::sleep(Duration::from_millis(30)).await;

    let after = share.read_at(FILE_NAME, 0, 4096).await.unwrap();
    assert_eq!(after, vec![0x5A; 4096], "TTL 到期后应校验 generation 并失效旧缓存");

    cleanup(root, share, handle);
}

#[tokio::test]
async fn cache_respects_memory_limit() {
    let size = 2 * 1024 * 1024;
    let config = CacheConfig {
        max_bytes: DEFAULT_CHUNK_SIZE as usize,
        validation_ttl: Duration::from_secs(60),
    };
    let (root, share, handle) = setup(size, config).await;

    let expected = pattern(size);
    for offset in (0..size).step_by(DEFAULT_CHUNK_SIZE as usize) {
        let got = share
            .read_at(FILE_NAME, offset as u64, DEFAULT_CHUNK_SIZE)
            .await
            .unwrap();
        assert_eq!(got, expected[offset..offset + DEFAULT_CHUNK_SIZE as usize]);
    }
    assert!(
        share.cache_stats().evictions > 0,
        "超过内存上限时应淘汰旧块: {:?}",
        share.cache_stats()
    );

    cleanup(root, share, handle);
}
