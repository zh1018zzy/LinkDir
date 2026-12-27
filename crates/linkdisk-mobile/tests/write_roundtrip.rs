use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use linkdisk_core::{serve_on, Invite, ShareConfig};

fn temp_dir(prefix: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("linkdisk-mobile-{prefix}-{stamp}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn mobile_upload_edit_and_write_back() {
    let root = temp_dir("share");
    fs::write(root.join("hello.txt"), b"hello linkdisk").unwrap();

    let token = "mobile-token-001".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0).unwrap();
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = config.fingerprint().to_string();
    let (addr, handle) = serve_on(config).await.unwrap();
    let invite = Invite::tcp(addr, token, fingerprint).encode();

    tokio::task::spawn_blocking({
        let invite = invite.clone();
        move || linkdisk_mobile::connect(&invite)
    })
    .await
    .unwrap()
    .unwrap();

    let listed = tokio::task::spawn_blocking(|| linkdisk_mobile::list(""))
        .await
        .unwrap()
        .unwrap();
    assert!(listed.iter().any(|entry| entry.name == "hello.txt"));

    let local = tokio::task::spawn_blocking(|| linkdisk_mobile::prepare_open("hello.txt"))
        .await
        .unwrap()
        .unwrap();
    fs::write(&local, b"edited on phone").unwrap();

    let report = tokio::task::spawn_blocking(linkdisk_mobile::sync_opened)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(report.written, vec!["hello.txt".to_string()]);
    assert_eq!(fs::read(root.join("hello.txt")).unwrap(), b"edited on phone");

    let upload = temp_dir("upload").join("note.txt");
    fs::write(&upload, b"uploaded").unwrap();
    let remote = tokio::task::spawn_blocking({
        let upload = upload.display().to_string();
        move || linkdisk_mobile::upload_from(&upload, "")
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(remote, "note.txt");
    assert_eq!(fs::read(root.join("note.txt")).unwrap(), b"uploaded");

    tokio::task::spawn_blocking(|| linkdisk_mobile::mkdir("docs"))
        .await
        .unwrap()
        .unwrap();
    tokio::task::spawn_blocking(|| linkdisk_mobile::rename("note.txt", "docs/note.txt"))
        .await
        .unwrap()
        .unwrap();
    tokio::task::spawn_blocking(|| linkdisk_mobile::unlink("docs/note.txt"))
        .await
        .unwrap()
        .unwrap();

    tokio::task::spawn_blocking(linkdisk_mobile::disconnect)
        .await
        .unwrap();
    handle.abort();
}
