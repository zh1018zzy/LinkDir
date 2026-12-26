use std::path::Path;

use linkdisk_proto::{
    read_frame, write_frame, DirEntry, Envelope, Message, TrashEntry, DEFAULT_CHUNK_SIZE,
    PROTOCOL_VERSION,
};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::error::{CoreError, Result};
use crate::invite::{Invite, InviteTarget};
use crate::tls::connect_tls;
use crate::transport::SessionStream;
use crate::wan::connect_wan;

/// 已完成握手的客户端连接。
pub struct Client {
    stream: SessionStream,
    next_id: u64,
    pub share_name: String,
}

impl Client {
    pub async fn connect(invite: &Invite) -> Result<Self> {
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
                },
            },
            &[],
        )
        .await?;
        let (reply, _) = read_frame(&mut stream).await?;
        match reply.body {
            Message::HelloOk { share_name, .. } => Ok(Self {
                stream,
                next_id: 2,
                share_name,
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

    pub async fn write_range(
        &mut self,
        path: &str,
        offset: u64,
        truncate: bool,
        data: &[u8],
    ) -> Result<u32> {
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
            (Message::WriteOk { written }, _) => Ok(written),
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
        let mut file = File::open(local).await?;
        let mut buf = vec![0u8; DEFAULT_CHUNK_SIZE as usize];
        let mut offset = 0u64;
        let mut first = true;
        loop {
            let read = file.read(&mut buf).await?;
            if read == 0 {
                if first {
                    self.write_range(remote, 0, true, &[]).await?;
                }
                break;
            }
            self.write_range(remote, offset, first, &buf[..read])
                .await?;
            first = false;
            offset += read as u64;
        }
        Ok(offset)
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
