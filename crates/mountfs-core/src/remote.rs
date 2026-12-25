use mountfs_proto::{DirEntry, DEFAULT_CHUNK_SIZE};
use tokio::sync::Mutex;

use crate::client::Client;
use crate::error::Result;
use crate::invite::Invite;

/// 挂载端使用的远程共享句柄。内部维护少量连接，避免资源管理器并发访问时互相堵住。
pub struct RemoteShare {
    invite: Invite,
    idle: Mutex<Vec<Client>>,
    pub share_name: String,
}

impl RemoteShare {
    pub async fn connect(invite: Invite, pool_size: usize) -> Result<Self> {
        let pool_size = pool_size.max(1);
        let mut idle = Vec::with_capacity(pool_size);
        let mut share_name = String::new();
        for _ in 0..pool_size {
            let client = Client::connect(&invite).await?;
            share_name = client.share_name.clone();
            idle.push(client);
        }
        Ok(Self {
            invite,
            idle: Mutex::new(idle),
            share_name,
        })
    }

    pub async fn list(&self, path: &str) -> Result<Vec<DirEntry>> {
        let mut client = self.checkout().await?;
        let result = client.list(path).await;
        self.checkin(client).await;
        result
    }

    pub async fn stat(&self, path: &str) -> Result<DirEntry> {
        let mut client = self.checkout().await?;
        let result = client.stat(path).await;
        self.checkin(client).await;
        result
    }

    pub async fn read_at(&self, path: &str, offset: u64, len: u32) -> Result<Vec<u8>> {
        let mut client = self.checkout().await?;
        let result = read_at_client(&mut client, path, offset, len).await;
        self.checkin(client).await;
        result
    }

    pub async fn write_at(&self, path: &str, offset: u64, data: &[u8]) -> Result<u32> {
        let mut client = self.checkout().await?;
        let result = write_at_client(&mut client, path, offset, data).await;
        self.checkin(client).await;
        result
    }

    pub async fn create_file(&self, path: &str) -> Result<()> {
        let mut client = self.checkout().await?;
        let result = client.create_file(path).await;
        self.checkin(client).await;
        result
    }

    pub async fn mkdir(&self, path: &str) -> Result<()> {
        let mut client = self.checkout().await?;
        let result = client.mkdir(path).await;
        self.checkin(client).await;
        result
    }

    pub async fn truncate(&self, path: &str, size: u64) -> Result<()> {
        let mut client = self.checkout().await?;
        let result = client.truncate(path, size).await;
        self.checkin(client).await;
        result
    }

    pub async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        let mut client = self.checkout().await?;
        let result = client.rename_replace(from, to, replace).await;
        self.checkin(client).await;
        result
    }

    pub async fn unlink(&self, path: &str) -> Result<()> {
        let mut client = self.checkout().await?;
        let result = client.unlink(path).await;
        self.checkin(client).await;
        result
    }

    async fn checkout(&self) -> Result<Client> {
        if let Some(client) = self.idle.lock().await.pop() {
            return Ok(client);
        }
        Client::connect(&self.invite).await
    }

    async fn checkin(&self, client: Client) {
        self.idle.lock().await.push(client);
    }
}

async fn read_at_client(client: &mut Client, path: &str, offset: u64, len: u32) -> Result<Vec<u8>> {
    let mut remaining = len;
    let mut cursor = offset;
    let mut out = Vec::new();
    while remaining > 0 {
        let chunk_len = remaining.min(DEFAULT_CHUNK_SIZE);
        let (eof, chunk) = client.read_range(path, cursor, chunk_len).await?;
        let read = chunk.len() as u32;
        cursor += read as u64;
        remaining = remaining.saturating_sub(read);
        out.extend_from_slice(&chunk);
        if eof || read == 0 {
            break;
        }
    }
    Ok(out)
}

async fn write_at_client(client: &mut Client, path: &str, offset: u64, data: &[u8]) -> Result<u32> {
    if data.is_empty() {
        return Ok(0);
    }
    let mut written = 0u32;
    let mut cursor = offset;
    for chunk in data.chunks(DEFAULT_CHUNK_SIZE as usize) {
        written += client.write_range(path, cursor, false, chunk).await?;
        cursor += chunk.len() as u64;
    }
    Ok(written)
}
