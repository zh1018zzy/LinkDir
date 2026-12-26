use std::future::Future;
use std::pin::Pin;

use linkdisk_proto::{DirEntry, TrashEntry, DEFAULT_CHUNK_SIZE};
use tokio::sync::Mutex;

use crate::client::Client;
use crate::error::{CoreError, Result};
use crate::invite::Invite;

type ClientOp<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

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
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.list(&path).await })
        })
        .await
    }

    pub async fn stat(&self, path: &str) -> Result<DirEntry> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.stat(&path).await })
        })
        .await
    }

    pub async fn read_at(&self, path: &str, offset: u64, len: u32) -> Result<Vec<u8>> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { read_at_client(client, &path, offset, len).await })
        })
        .await
    }

    pub async fn write_at(&self, path: &str, offset: u64, data: &[u8]) -> Result<u32> {
        let path = path.to_string();
        let data = data.to_vec();
        self.with_client(move |client| {
            let path = path.clone();
            let data = data.clone();
            Box::pin(async move { write_at_client(client, &path, offset, &data).await })
        })
        .await
    }

    pub async fn create_file(&self, path: &str) -> Result<()> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.create_file(&path).await })
        })
        .await
    }

    pub async fn mkdir(&self, path: &str) -> Result<()> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.mkdir(&path).await })
        })
        .await
    }

    pub async fn truncate(&self, path: &str, size: u64) -> Result<()> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.truncate(&path, size).await })
        })
        .await
    }

    pub async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        let from = from.to_string();
        let to = to.to_string();
        self.with_client(move |client| {
            let from = from.clone();
            let to = to.clone();
            Box::pin(async move { client.rename_replace(&from, &to, replace).await })
        })
        .await
    }

    pub async fn unlink(&self, path: &str) -> Result<()> {
        let path = path.to_string();
        self.with_client(move |client| {
            let path = path.clone();
            Box::pin(async move { client.unlink(&path).await })
        })
        .await
    }

    pub async fn list_trash(&self) -> Result<Vec<TrashEntry>> {
        self.with_client(|client| Box::pin(async move { client.list_trash().await }))
            .await
    }

    pub async fn restore_trash(&self, id: &str) -> Result<String> {
        let id = id.to_string();
        self.with_client(move |client| {
            let id = id.clone();
            Box::pin(async move { client.restore_trash(&id).await })
        })
        .await
    }

    pub async fn empty_trash(&self) -> Result<()> {
        self.with_client(|client| Box::pin(async move { client.empty_trash().await }))
            .await
    }

    /// 取出一条连接执行操作。连接已断开时丢掉它并重连一次，避免把坏连接放回池里。
    async fn with_client<T, F>(&self, mut op: F) -> Result<T>
    where
        F: for<'a> FnMut(&'a mut Client) -> ClientOp<'a, T>,
    {
        let mut client = self.checkout().await?;
        match op(&mut client).await {
            Ok(value) => {
                self.checkin(client).await;
                Ok(value)
            }
            Err(err) if is_connection_error(&err) => {
                drop(client);
                let mut client = Client::connect(&self.invite).await?;
                match op(&mut client).await {
                    Ok(value) => {
                        self.checkin(client).await;
                        Ok(value)
                    }
                    Err(retry_err) => {
                        if !is_connection_error(&retry_err) {
                            self.checkin(client).await;
                        }
                        Err(retry_err)
                    }
                }
            }
            Err(err) => {
                self.checkin(client).await;
                Err(err)
            }
        }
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

/// 网络层失败才重连。业务错误例如文件不存在，连接本身仍然可用。
fn is_connection_error(err: &CoreError) -> bool {
    matches!(err, CoreError::Io(_) | CoreError::Proto(_))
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
