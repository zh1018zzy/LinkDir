use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use linkdir_core::{
    generate_client_id, serve_on, Client, ClientKind, Invite, LinkStatus, RemoteShare, ShareConfig,
    ShareRuntime,
};

fn temp_dir(prefix: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("linkdir-{prefix}-{stamp}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn share_list_read_write_and_trash() {
    let root = temp_dir("share");
    fs::write(root.join("hello.txt"), b"hello linkdir").unwrap();
    fs::create_dir(root.join("docs")).unwrap();

    let token = "test-token-001".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = config.fingerprint().to_string();
    let (addr, handle) = serve_on(config).await.unwrap();

    let invite = Invite::tcp(addr, token.clone(), fingerprint.clone());
    let mut client = Client::connect(&invite).await.unwrap();
    assert_eq!(
        client.share_name,
        root.file_name().unwrap().to_string_lossy()
    );

    let entries = client.list("").await.unwrap();
    let names: Vec<_> = entries.iter().map(|item| item.name.as_str()).collect();
    assert!(names.contains(&"hello.txt"));
    assert!(names.contains(&"docs"));

    let content = client.read_all("hello.txt").await.unwrap();
    assert_eq!(content, b"hello linkdir");

    let remote_volume = client.stat_fs().await.unwrap();
    let local_volume = linkdir_core::volume::volume_stat(&root).unwrap();
    assert_eq!(remote_volume.total_bytes, local_volume.total_bytes);
    assert_eq!(remote_volume.block_size, local_volume.block_size);
    assert!(remote_volume.available_bytes <= remote_volume.total_bytes);

    client
        .write_all("docs/note.txt", "第一行\n第二行".as_bytes())
        .await
        .unwrap();
    let note = client.read_all("docs/note.txt").await.unwrap();
    assert_eq!(note, "第一行\n第二行".as_bytes());

    client.mkdir("docs/sub").await.unwrap();
    client.create_file("docs/empty.txt").await.unwrap();
    client.truncate("docs/empty.txt", 4).await.unwrap();
    let empty = client.stat("docs/empty.txt").await.unwrap();
    assert_eq!(empty.size, 4);
    client
        .write_all("docs/other.txt", b"replace-me")
        .await
        .unwrap();
    client
        .rename_replace("docs/empty.txt", "docs/other.txt", true)
        .await
        .unwrap();
    client
        .rename("docs/note.txt", "docs/sub/note.txt")
        .await
        .unwrap();
    client.unlink("docs/sub/note.txt").await.unwrap();
    client.unlink("docs/other.txt").await.unwrap();

    let listed = client.list("docs/sub").await.unwrap();
    assert!(listed.is_empty());
    assert!(root.join(".linkdir-trash").exists());

    let trash = client.list_trash().await.unwrap();
    // 覆盖改名会先把旧文件移进回收站，所以这里会有 3 项。
    assert_eq!(trash.len(), 3);
    let note = trash
        .iter()
        .find(|item| item.original_path == "docs/sub/note.txt")
        .unwrap();
    let restored = client.restore_trash(&note.id).await.unwrap();
    assert_eq!(restored, "docs/sub/note.txt");
    let note = client.read_all("docs/sub/note.txt").await.unwrap();
    assert_eq!(note, "第一行\n第二行".as_bytes());
    client.empty_trash().await.unwrap();
    assert!(client.list_trash().await.unwrap().is_empty());

    let denied = Client::connect(&Invite::tcp(addr, "wrong", fingerprint)).await;
    assert!(denied.is_err());

    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn second_writer_is_locked_until_close() {
    let root = temp_dir("lease");
    fs::write(root.join("note.txt"), b"hello").unwrap();

    let token = "test-token-lease".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = config.fingerprint().to_string();
    let (addr, handle) = serve_on(config).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);

    let mut writer = Client::connect(&invite).await.unwrap();
    let mut other = Client::connect(&invite).await.unwrap();
    let lease = writer.open_file("note.txt", true).await.unwrap();

    let err = other.write_all("note.txt", b"conflict").await.unwrap_err();
    assert!(err.to_string().contains("文件正在被其他设备修改"));
    assert!(err.to_string().contains("已保存为"));
    let content = other.read_all("note.txt").await.unwrap();
    assert_eq!(content, b"hello");
    let copy = other.read_all("note (conflict).txt").await.unwrap();
    assert_eq!(copy, b"conflict");

    writer.close_file(lease).await.unwrap();
    other.write_all("note.txt", b"updated").await.unwrap();
    let content = writer.read_all("note.txt").await.unwrap();
    assert_eq!(content, b"updated");

    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn expired_write_lease_can_be_taken_over() {
    let root = temp_dir("lease-ttl");
    fs::write(root.join("note.txt"), b"hello").unwrap();

    let token = "test-token-ttl".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    config.lease_ttl = std::time::Duration::from_millis(250);
    let fingerprint = config.fingerprint().to_string();
    let (addr, handle) = serve_on(config).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);

    let mut writer = Client::connect(&invite).await.unwrap();
    let mut other = Client::connect(&invite).await.unwrap();
    writer.open_file("note.txt", true).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    other.write_all("note.txt", b"taken").await.unwrap();
    let content = other.read_all("note.txt").await.unwrap();
    assert_eq!(content, b"taken");

    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn host_edit_revokes_remote_write_lease() {
    let root = temp_dir("host-edit");
    fs::write(root.join("note.txt"), b"hello").unwrap();

    let token = "test-token-host".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = config.fingerprint().to_string();
    let (addr, handle) = serve_on(config).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);

    let mut writer = Client::connect(&invite).await.unwrap();
    writer.open_file("note.txt", true).await.unwrap();
    fs::write(root.join("note.txt"), b"edited-on-host").unwrap();
    let err = writer
        .write_range("note.txt", 0, true, b"from-remote")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("文件已被其他设备或共享端本机修改"));
    let content = fs::read(root.join("note.txt")).unwrap();
    assert_eq!(content, b"edited-on-host");

    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn stale_generation_write_creates_conflict_copy() {
    let root = temp_dir("generation");
    fs::write(root.join("note.txt"), b"hello").unwrap();

    let token = "test-token-gen".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = config.fingerprint().to_string();
    let (addr, handle) = serve_on(config).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);

    let mut first = Client::connect(&invite).await.unwrap();
    let mut second = Client::connect(&invite).await.unwrap();
    let seen = first.stat("note.txt").await.unwrap().generation;
    second.write_all("note.txt", b"second").await.unwrap();
    let err = first
        .write_all_expecting("note.txt", b"first", Some(seen))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("已保存为"));
    assert_eq!(first.read_all("note.txt").await.unwrap(), b"second");
    assert_eq!(
        first.read_all("note (conflict).txt").await.unwrap(),
        b"first"
    );

    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn exclusive_range_lock_blocks_other_client() {
    let root = temp_dir("range-lock");
    fs::write(root.join("note.txt"), b"hello").unwrap();

    let token = "test-token-rlock".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = config.fingerprint().to_string();
    let (addr, handle) = serve_on(config).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);

    let mut first = Client::connect(&invite).await.unwrap();
    let mut second = Client::connect(&invite).await.unwrap();
    first
        .lock_range("note.txt", 1, 0, 9, true, false, 11, false)
        .await
        .unwrap();

    let err = second
        .lock_range("note.txt", 2, 5, 12, false, false, 22, false)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("文件范围已被其他进程锁定"));
    let conflict = second
        .test_lock("note.txt", 2, 5, 12, false, false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(conflict.start, 0);
    assert_eq!(conflict.end, 9);
    assert!(conflict.exclusive);

    first
        .unlock_range("note.txt", 1, 0, 9, false)
        .await
        .unwrap();
    second
        .lock_range("note.txt", 2, 5, 12, true, false, 22, false)
        .await
        .unwrap();

    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn expired_range_lock_can_be_taken_over() {
    let root = temp_dir("range-lock-ttl");
    fs::write(root.join("note.txt"), b"hello").unwrap();

    let token = "test-token-rlock-ttl".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    config.lease_ttl = std::time::Duration::from_millis(250);
    let fingerprint = config.fingerprint().to_string();
    let (addr, handle) = serve_on(config).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);

    let mut first = Client::connect(&invite).await.unwrap();
    let mut second = Client::connect(&invite).await.unwrap();
    first
        .lock_range("note.txt", 1, 0, 9, true, false, 11, false)
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    second
        .lock_range("note.txt", 2, 0, 9, true, false, 22, false)
        .await
        .unwrap();

    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn wan_invite_list_read_write() {
    let root = temp_dir("wan");
    fs::write(root.join("hello.txt"), b"hello wan").unwrap();

    let token = "wan-token-001".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let runtime = ShareRuntime::start(config).await.unwrap();
    let lan = runtime
        .invites()
        .iter()
        .find(|item| !item.starts_with("iroh:"))
        .cloned()
        .expect("局域网邀请码未生成");
    assert_eq!(lan.split('#').count(), 3);
    let raw = runtime
        .invites()
        .iter()
        .find(|item| item.starts_with("iroh:"))
        .cloned();
    let Some(raw) = raw else {
        runtime.stop().await;
        let _ = fs::remove_dir_all(root);
        panic!("跨网邀请码未生成");
    };

    let invite = Invite::parse(&raw).unwrap();
    assert!(invite.is_wan());
    let mut client = Client::connect(&invite).await.unwrap();
    let client_link = wait_wan_path(|| client.link_status()).await;
    assert!(
        client_link.path == "direct" || client_link.path == "relay",
        "跨网客户端路径是 {}",
        client_link.path
    );
    wait_runtime_sessions(&runtime, 1).await;
    let sessions = runtime.sessions();
    assert_eq!(sessions[0].transport, "wan");
    assert!(
        sessions[0].path == "direct" || sessions[0].path == "relay" || sessions[0].path == "mixed",
        "跨网共享端路径是 {}",
        sessions[0].path
    );
    let content = client.read_all("hello.txt").await.unwrap();
    assert_eq!(content, b"hello wan");
    client
        .write_all("note.txt", "加密写入".as_bytes())
        .await
        .unwrap();
    let note = client.read_all("note.txt").await.unwrap();
    assert_eq!(note, "加密写入".as_bytes());

    runtime.stop().await;
    let _ = fs::remove_dir_all(root);
}

fn is_disconnect_error(err: &impl std::fmt::Display) -> bool {
    let text = err.to_string();
    let lower = text.to_lowercase();
    text.contains("会话已被共享端断开")
        || text.contains("连接")
        || text.contains("强迫关闭")
        || lower.contains("eof")
        || lower.contains("broken")
        || lower.contains("reset")
        || lower.contains("closed")
        || lower.contains("forcibly")
        || text.contains("10054")
}

async fn wait_session_count(config: &ShareConfig, count: usize) {
    for _ in 0..50 {
        if config.access_sessions().len() == count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "访问会话数量是 {}，期望 {count}",
        config.access_sessions().len()
    );
}

async fn wait_runtime_sessions(runtime: &ShareRuntime, count: usize) {
    for _ in 0..50 {
        if runtime.sessions().len() == count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("访问会话数量是 {}，期望 {count}", runtime.sessions().len());
}

async fn wait_wan_path(mut read: impl FnMut() -> LinkStatus) -> LinkStatus {
    for _ in 0..40 {
        let status = read();
        if status.path == "direct" || status.path == "relay" || status.path == "mixed" {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    read()
}

#[tokio::test]
async fn share_lists_cli_session_and_drops_it_on_disconnect() {
    let root = temp_dir("session");
    fs::write(root.join("hello.txt"), b"hello").unwrap();

    let token = "test-token-session".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = config.fingerprint().to_string();
    let inspect = config.clone();
    let (addr, handle) = serve_on(config).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);

    let mut client = Client::connect(&invite).await.unwrap();
    wait_session_count(&inspect, 1).await;
    let sessions = inspect.access_sessions();
    assert_eq!(sessions[0].kind, "cli");
    assert_eq!(sessions[0].transport, "lan");
    assert_eq!(sessions[0].path, "lan");
    assert_eq!(client.link_status().path, "lan");
    assert_eq!(sessions[0].client_id, client.client_id);
    assert!(!sessions[0].name.is_empty());
    assert_eq!(sessions[0].connections, 1);

    client.list("").await.unwrap();
    drop(client);
    wait_session_count(&inspect, 0).await;

    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn mount_pool_is_one_session_and_kick_drops_write_lease() {
    let root = temp_dir("session-kick");
    fs::write(root.join("note.txt"), b"hello").unwrap();

    let token = "test-token-kick".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = config.fingerprint().to_string();
    let inspect = config.clone();
    let (addr, handle) = serve_on(config).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);

    let share = RemoteShare::connect(invite.clone(), 3).await.unwrap();
    wait_session_count(&inspect, 1).await;
    let sessions = inspect.access_sessions();
    assert_eq!(sessions[0].kind, "mount");
    assert_eq!(sessions[0].connections, 3);

    let client_id = generate_client_id();
    let mut writer = Client::connect_with_id(&invite, &client_id, ClientKind::Cli)
        .await
        .unwrap();
    let mut other = Client::connect(&invite).await.unwrap();
    wait_session_count(&inspect, 3).await;
    let lease = writer.open_file("note.txt", true).await.unwrap();
    let writer_session = inspect
        .access_sessions()
        .into_iter()
        .find(|item| item.client_id == client_id)
        .unwrap();
    assert_eq!(writer_session.write_paths, vec!["note.txt".to_string()]);

    inspect.kick_session(&client_id).unwrap();
    let err = writer.list("").await.unwrap_err();
    assert!(is_disconnect_error(&err), "{err}");
    let reconnect = Client::connect_with_id(&invite, &client_id, ClientKind::Cli).await;
    assert!(reconnect.is_err());
    other.write_all("note.txt", b"after-kick").await.unwrap();
    assert_eq!(other.read_all("note.txt").await.unwrap(), b"after-kick");
    let _ = lease;

    drop(share);
    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn read_only_share_rejects_writes() {
    let root = temp_dir("readonly");
    fs::write(root.join("hello.txt"), b"hello").unwrap();

    let token = "test-token-ro".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    config.writable = false;
    let fingerprint = config.fingerprint().to_string();
    let (addr, handle) = serve_on(config).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);

    let mut client = Client::connect(&invite).await.unwrap();
    assert!(!client.writable);
    assert_eq!(client.read_all("hello.txt").await.unwrap(), b"hello");
    let err = client.write_all("hello.txt", b"nope").await.unwrap_err();
    assert_eq!(err.code(), linkdir_proto::ErrorCode::ReadOnly);
    let err = client.mkdir("docs").await.unwrap_err();
    assert_eq!(err.code(), linkdir_proto::ErrorCode::ReadOnly);

    handle.abort();
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn remote_share_reconnects_after_server_restart() {
    let root = temp_dir("reconnect");
    fs::write(root.join("hello.txt"), b"hello").unwrap();

    let token = "test-token-re".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = config.fingerprint().to_string();
    let (addr, handle) = serve_on(config.clone()).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint);
    let share = RemoteShare::connect(invite, 1).await.unwrap();
    assert_eq!(share.stat("hello.txt").await.unwrap().size, 5);

    handle.abort();
    tokio::time::sleep(Duration::from_millis(200)).await;
    config.bind = addr;
    let mut restarted = None;
    for _ in 0..20 {
        match serve_on(config.clone()).await {
            Ok(value) => {
                restarted = Some(value);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    let (_addr, handle) = restarted.expect("共享端应能重新监听原端口");
    let entry = share.stat("hello.txt").await.unwrap();
    assert_eq!(entry.size, 5);

    handle.abort();
    let _ = fs::remove_dir_all(root);
}
