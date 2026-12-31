use std::path::Path;

use lount_proto::{
    read_frame, write_frame, DirEntry, Envelope, ErrorCode, Message, RangeLockInfo, TrashEntry,
    VolumeStat, DEFAULT_CHUNK_SIZE, DEFAULT_LEASE_TTL_MS, PROTOCOL_VERSION,
};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use crate::error::{CoreError, Result};
use crate::invite::{Invite, InviteTarget};
use crate::lease::generate_client_id;
use crate::link::LinkStatus;
use crate::session::{local_client_name, ClientKind};
use crate::tls::connect_tls;
use crate::transport::SessionStream;
use crate::wan::connect_wan;

/// 已完成握手的客户端连接。
pub struct Client {
    stream: SessionStream,
    next_id: u64,
    pub share_name: String,
    pub client_id: String,
    pub lease_ttl_ms: u64,
    pub writable: bool,
}

impl Client {
    /// 这条客户端连接此刻走的是局域网、直连还是中继。
    pub fn link_status(&self) -> LinkStatus {
        self.stream.link_status()
    }
}

impl Client {
    pub async fn connect(invite: &Invite) -> Result<Self> {
        Self::connect_with_id(invite, &generate_client_id(), ClientKind::Cli).await
    }

    /// 使用指定客户端编号连接。同一挂载的多条连接必须共用同一个编号。
    pub async fn connect_with_id(
        invite: &Invite,
        client_id: &str,
        kind: ClientKind,
    ) -> Result<Self> {
        let mut stream = match &invite.target {
            InviteTarget::Tcp { addr, fingerprint } => {
                let tcp = TcpStream::connect(addr).await?;
                tcp.set_nodelay(true)?;
                SessionStream::lan_client(connect_tls(tcp, fingerprint).await?)
            }
            InviteTarget::Wan { ticket } => connect_wan(ticket).await?,
        };
        write_frame(
            &mut stream,
            &Envelope {
                id: 1,
                body: Message::Hello {
                    version: PROTOCOL_VERSION,
                    token: invite.token.clone(),
                    client_id: client_id.to_string(),
                    client_kind: kind.as_str().to_string(),
                    client_name: local_client_name(),
                },
            },
            &[],
        )
        .await?;
        let (reply, _) = read_frame(&mut stream).await?;
        match reply.body {
            Message::HelloOk {
                share_name,
                lease_ttl_ms,
                writable,
                ..
            } => Ok(Self {
                stream,
                next_id: 2,
                share_name,
                client_id: client_id.to_string(),
                lease_ttl_ms: if lease_ttl_ms == 0 {
                    DEFAULT_LEASE_TTL_MS
                } else {
                    lease_ttl_ms
                },
                writable,
            }),
            Message::Err { code, message } => Err(CoreError::protocol(code, message)),
            other => Err(CoreError::Other(format!("握手响应异常: {other:?}"))),
        }
    }

    pub async fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        match self
            .request(
                Message::List {
                    path: path.to_string(),
                },
                &[],
            )
            .await?
        {
            (Message::ListOk { entries }, _) => Ok(entries),
            other => unexpected(other.0),
        }
    }

    pub async fn stat_fs(&mut self) -> Result<VolumeStat> {
        match self.request(Message::StatFs, &[]).await? {
            (Message::StatFsOk { volume }, _) => Ok(volume),
            other => unexpected(other.0),
        }
    }

    pub async fn stat(&mut self, path: &str) -> Result<DirEntry> {
        match self
            .request(
                Message::Stat {
                    path: path.to_string(),
                },
                &[],
            )
            .await?
        {
            (Message::StatOk { entry }, _) => Ok(entry),
            other => unexpected(other.0),
        }
    }

    pub async fn read_all(&mut self, path: &str) -> Result<Vec<u8>> {
        let mut offset = 0u64;
        let mut out = Vec::new();
        loop {
            let (eof, chunk) = self.read_range(path, offset, DEFAULT_CHUNK_SIZE).await?;
            offset += chunk.len() as u64;
            out.extend_from_slice(&chunk);
            if eof || chunk.is_empty() {
                break;
            }
        }
        Ok(out)
    }

    pub async fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        len: u32,
    ) -> Result<(bool, Vec<u8>)> {
        match self
            .request(
                Message::Read {
                    path: path.to_string(),
                    offset,
                    len,
                },
                &[],
            )
            .await?
        {
            (Message::ReadOk { eof }, payload) => Ok((eof, payload)),
            other => unexpected(other.0),
        }
    }

    pub async fn write_all(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.write_all_expecting(path, data, None).await
    }

    /// 按打开或下载时看到的版本写回。版本对不上时保留冲突副本。
    pub async fn write_all_expecting(
        &mut self,
        path: &str,
        data: &[u8],
        expected_generation: Option<u64>,
    ) -> Result<()> {
        match self.write_all_strict(path, data, expected_generation).await {
            Ok(()) => Ok(()),
            Err(err) if is_conflict_or_lock(&err) => {
                let copy = self.save_conflict_copy(path, data).await?;
                Err(CoreError::protocol(
                    err.code(),
                    format!("{}，已保存为 {copy}", err),
                ))
            }
            Err(err) => Err(err),
        }
    }

    async fn write_all_strict(
        &mut self,
        path: &str,
        data: &[u8],
        expected_generation: Option<u64>,
    ) -> Result<()> {
        let expected = match self.stat(path).await {
            Ok(entry) if entry.is_dir => {
                return Err(CoreError::protocol(ErrorCode::IsADirectory, "不能写入目录"));
            }
            Ok(entry) => expected_generation.or(Some(entry.generation)),
            Err(err) if err.code() == ErrorCode::NotFound => {
                self.create_file(path).await?;
                Some(self.stat(path).await?.generation)
            }
            Err(err) => return Err(err),
        };
        let handle = self.open_file_expecting(path, true, expected).await?;
        let result = self.write_all_locked(path, data).await;
        let close_result = self.close_file(handle).await;
        result?;
        close_result
    }

    async fn save_conflict_copy(&mut self, path: &str, data: &[u8]) -> Result<String> {
        let copy = self.unique_conflict_path(path).await?;
        self.write_all_strict(&copy, data, None).await?;
        Ok(copy)
    }

    async fn unique_conflict_path(&mut self, path: &str) -> Result<String> {
        let mut taken = Vec::new();
        loop {
            let candidate = crate::version::conflict_copy_path(path, |name| {
                taken.iter().any(|item| item == name)
            });
            match self.stat(&candidate).await {
                Err(err) if err.code() == ErrorCode::NotFound => return Ok(candidate),
                Ok(_) => taken.push(candidate),
                Err(err) => return Err(err),
            }
        }
    }

    async fn write_all_locked(&mut self, path: &str, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            self.write_range(path, 0, true, &[]).await?;
            return Ok(());
        }
        let mut offset = 0u64;
        let mut first = true;
        for chunk in data.chunks(DEFAULT_CHUNK_SIZE as usize) {
            self.write_range(path, offset, first, chunk).await?;
            first = false;
            offset += chunk.len() as u64;
        }
        Ok(())
    }

    pub async fn open_file(&mut self, path: &str, write: bool) -> Result<u64> {
        self.open_file_expecting(path, write, None).await
    }

    pub async fn open_file_expecting(
        &mut self,
        path: &str,
        write: bool,
        expected_generation: Option<u64>,
    ) -> Result<u64> {
        match self
            .request(
                Message::Open {
                    path: path.to_string(),
                    write,
                    expected_generation,
                },
                &[],
            )
            .await?
        {
            (Message::OpenOk { handle }, _) => Ok(handle),
            other => unexpected(other.0),
        }
    }

    pub async fn close_file(&mut self, handle: u64) -> Result<()> {
        self.expect_ok(Message::Close { handle }).await
    }

    pub async fn renew_leases(&mut self) -> Result<()> {
        self.expect_ok(Message::Renew).await
    }

    /// 申请一段咨询锁。`wait` 为 false 时，冲突会立刻返回 `WouldBlock`。
    pub async fn lock_range(
        &mut self,
        path: &str,
        owner: u64,
        start: u64,
        end: u64,
        exclusive: bool,
        wait: bool,
        pid: u32,
        flock: bool,
    ) -> Result<()> {
        self.expect_ok(Message::Lock {
            path: path.to_string(),
            owner,
            start,
            end,
            exclusive,
            wait,
            pid,
            flock,
        })
        .await
    }

    pub async fn unlock_range(
        &mut self,
        path: &str,
        owner: u64,
        start: u64,
        end: u64,
        flock: bool,
    ) -> Result<()> {
        self.expect_ok(Message::Unlock {
            path: path.to_string(),
            owner,
            start,
            end,
            flock,
        })
        .await
    }

    pub async fn test_lock(
        &mut self,
        path: &str,
        owner: u64,
        start: u64,
        end: u64,
        exclusive: bool,
        flock: bool,
    ) -> Result<Option<RangeLockInfo>> {
        match self
            .request(
                Message::TestLock {
                    path: path.to_string(),
                    owner,
                    start,
                    end,
                    exclusive,
                    flock,
                },
                &[],
            )
            .await?
        {
            (Message::TestLockOk { conflict }, _) => Ok(conflict),
            other => unexpected(other.0),
        }
    }

    pub async fn write_range(
        &mut self,
        path: &str,
        offset: u64,
        truncate: bool,
        data: &[u8],
    ) -> Result<(u32, u64)> {
        match self
            .request(
                Message::Write {
                    path: path.to_string(),
                    offset,
                    truncate,
                },
                data,
            )
            .await?
        {
            (Message::WriteOk { written, size }, _) => Ok((written, size)),
            other => unexpected(other.0),
        }
    }

    pub async fn mkdir(&mut self, path: &str) -> Result<()> {
        self.expect_ok(Message::Mkdir {
            path: path.to_string(),
        })
        .await
    }

    pub async fn create_file(&mut self, path: &str) -> Result<()> {
        self.expect_ok(Message::Create {
            path: path.to_string(),
        })
        .await
    }

    pub async fn truncate(&mut self, path: &str, size: u64) -> Result<()> {
        self.expect_ok(Message::Truncate {
            path: path.to_string(),
            size,
        })
        .await
    }

    pub async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        self.rename_replace(from, to, false).await
    }

    pub async fn rename_replace(&mut self, from: &str, to: &str, replace: bool) -> Result<()> {
        self.expect_ok(Message::Rename {
            from: from.to_string(),
            to: to.to_string(),
            replace,
        })
        .await
    }

    pub async fn unlink(&mut self, path: &str) -> Result<()> {
        self.expect_ok(Message::Unlink {
            path: path.to_string(),
        })
        .await
    }

    pub async fn list_trash(&mut self) -> Result<Vec<TrashEntry>> {
        match self.request(Message::ListTrash, &[]).await? {
            (Message::ListTrashOk { entries }, _) => Ok(entries),
            other => unexpected(other.0),
        }
    }

    pub async fn restore_trash(&mut self, id: &str) -> Result<String> {
        match self
            .request(Message::RestoreTrash { id: id.to_string() }, &[])
            .await?
        {
            (Message::RestoreTrashOk { path }, _) => Ok(path),
            other => unexpected(other.0),
        }
    }

    pub async fn empty_trash(&mut self) -> Result<()> {
        self.expect_ok(Message::EmptyTrash).await
    }

    pub async fn download_to(&mut self, remote: &str, local: &Path) -> Result<u64> {
        let mut file = File::create(local).await?;
        let mut offset = 0u64;
        loop {
            let (eof, chunk) = self.read_range(remote, offset, DEFAULT_CHUNK_SIZE).await?;
            file.write_all(&chunk).await?;
            offset += chunk.len() as u64;
            if eof || chunk.is_empty() {
                break;
            }
        }
        file.flush().await?;
        Ok(offset)
    }

    pub async fn upload_from(&mut self, local: &Path, remote: &str) -> Result<u64> {
        let data = tokio::fs::read(local).await?;
        self.write_all(remote, &data).await?;
        Ok(data.len() as u64)
    }

    async fn expect_ok(&mut self, body: Message) -> Result<()> {
        match self.request(body, &[]).await? {
            (Message::Ok, _) => Ok(()),
            other => unexpected(other.0),
        }
    }

    async fn request(&mut self, body: Message, payload: &[u8]) -> Result<(Message, Vec<u8>)> {
        let id = self.next_id;
        self.next_id += 1;
        write_frame(&mut self.stream, &Envelope { id, body }, payload).await?;
        let (reply, payload) = read_frame(&mut self.stream).await?;
        if reply.id != id {
            return Err(CoreError::Other("响应编号与请求不一致".into()));
        }
        match reply.body {
            Message::Err { code, message } => Err(CoreError::protocol(code, message)),
            body => Ok((body, payload)),
        }
    }
}

fn unexpected<T>(body: Message) -> Result<T> {
    Err(CoreError::Other(format!("未预期的响应: {body:?}")))
}

fn is_conflict_or_lock(err: &CoreError) -> bool {
    matches!(err.code(), ErrorCode::Locked | ErrorCode::Conflict)
}
