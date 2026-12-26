use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use linkdisk_core::{serve_on, Client, Invite, ShareConfig, ShareRuntime};

fn temp_dir(prefix: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("linkdisk-{prefix}-{stamp}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn share_list_read_write_and_trash() {
    let root = temp_dir("share");
    fs::write(root.join("hello.txt"), b"hello linkdisk").unwrap();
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
    assert_eq!(content, b"hello linkdisk");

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
    assert!(root.join(".linkdisk-trash").exists());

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
