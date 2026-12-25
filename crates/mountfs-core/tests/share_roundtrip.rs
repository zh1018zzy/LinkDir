use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use mountfs_core::{serve_on, Client, Invite, ShareConfig};

fn temp_dir(prefix: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("mountfs-{prefix}-{stamp}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn share_list_read_write_and_trash() {
    let root = temp_dir("share");
    fs::write(root.join("hello.txt"), b"hello mountfs").unwrap();
    fs::create_dir(root.join("docs")).unwrap();

    let token = "test-token-001".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let (addr, handle) = serve_on(config).await.unwrap();

    let invite = Invite { addr, token };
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
    assert_eq!(content, b"hello mountfs");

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
    assert!(root.join(".mountfs-trash").exists());

    let denied = Client::connect(&Invite {
        addr,
        token: "wrong".into(),
    })
    .await;
    assert!(denied.is_err());

    handle.abort();
    let _ = fs::remove_dir_all(root);
}
