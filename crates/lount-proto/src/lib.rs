//! Lount Phase 1 线协议。
//!
//! 每条消息都是：`u32le json_len` + JSON + `u32le payload_len` + payload。
//! 文件读写把原始字节放在 payload 里，避免把二进制塞进 JSON。

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// 协议版本。握手时双方必须一致。
pub const PROTOCOL_VERSION: u16 = 8;
/// 写租约默认有效期。客户端应按更短间隔续租。
pub const DEFAULT_LEASE_TTL_MS: u64 = 30_000;
/// 默认监听端口。
pub const DEFAULT_PORT: u16 = 17420;
/// 单次读写的默认块大小。
pub const DEFAULT_CHUNK_SIZE: u32 = 256 * 1024;
/// JSON 头最大长度，防止恶意超大包。
pub const MAX_JSON_LEN: u32 = 1024 * 1024;
/// 单帧 payload 最大长度。
pub const MAX_PAYLOAD_LEN: u32 = 8 * 1024 * 1024;

/// 带请求编号的消息信封。客户端生成 id，服务端原样回传。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub id: u64,
    pub body: Message,
}

/// 请求与响应共用的消息体。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Message {
    /// 连接后的第一条请求，校验共享码。
    Hello {
        version: u16,
        token: String,
        /// 同一挂载或同一访问会话共用一个客户端编号，租约按它记账。
        client_id: String,
        /// 访问方式：`mount`、`cli`、`mobile`。旧字段缺省时视为未知。
        #[serde(default)]
        client_kind: String,
        /// 访问端主机名，便于共享端辨认是哪一台设备。
        #[serde(default)]
        client_name: String,
    },
    HelloOk {
        version: u16,
        share_name: String,
        lease_ttl_ms: u64,
        /// 这份共享是否允许访问端修改。缺省视为可读写，兼容旧字段。
        #[serde(default = "default_writable")]
        writable: bool,
    },
    List {
        path: String,
    },
    ListOk {
        entries: Vec<DirEntry>,
    },
    Stat {
        path: String,
    },
    StatOk {
        entry: DirEntry,
    },
    /// 查询共享根目录所在磁盘的容量。
    StatFs,
    StatFsOk {
        volume: VolumeStat,
    },
    Read {
        path: String,
        offset: u64,
        len: u32,
    },
    /// 文件内容在 payload 中。
    ReadOk {
        eof: bool,
    },
    /// 写入数据在 payload 中。`truncate` 为 true 时先清空再写。
    Write {
        path: String,
        offset: u64,
        truncate: bool,
    },
    WriteOk {
        written: u32,
        /// 写入后文件大小，省去挂载端每次写后再 stat 一次。
        #[serde(default)]
        size: u64,
    },
    Mkdir {
        path: String,
    },
    /// 创建空文件。挂载端新建文件时使用。
    Create {
        path: String,
    },
    /// 打开文件。`write` 为 true 时申请整文件写租约。
    Open {
        path: String,
        write: bool,
        /// 整文件写回时带上打开前看到的版本。挂载分段写入可以不填。
        #[serde(default)]
        expected_generation: Option<u64>,
    },
    OpenOk {
        handle: u64,
    },
    /// 关闭打开句柄。写句柄全部关闭后释放写租约。
    Close {
        handle: u64,
    },
    /// 续租当前客户端持有的全部写租约和范围锁。
    Renew,
    /// 申请或转换一段咨询锁。`end` 含端点；`u64::MAX` 表示直到文件末尾之后。
    Lock {
        path: String,
        /// 同一挂载上区分进程或打开文件描述的锁主人。
        owner: u64,
        start: u64,
        end: u64,
        exclusive: bool,
        /// 为 true 时等到锁可用，对应 `F_SETLKW` / 阻塞 `flock`。
        wait: bool,
        pid: u32,
        /// 为 true 时是 BSD `flock`，与 POSIX 范围锁互不影响。
        #[serde(default)]
        flock: bool,
    },
    /// 释放锁主人在 `[start, end]` 上的锁。
    Unlock {
        path: String,
        owner: u64,
        start: u64,
        end: u64,
        #[serde(default)]
        flock: bool,
    },
    /// 查询 `[start, end]` 上是否有其他主人挡住这类锁。
    TestLock {
        path: String,
        owner: u64,
        start: u64,
        end: u64,
        exclusive: bool,
        #[serde(default)]
        flock: bool,
    },
    TestLockOk {
        conflict: Option<RangeLockInfo>,
    },
    /// 把文件长度改成 `size`，可伸长或截断。
    Truncate {
        path: String,
        size: u64,
    },
    Rename {
        from: String,
        to: String,
        /// 目标已存在时是否覆盖。Windows 资源管理器保存时经常需要覆盖。
        #[serde(default)]
        replace: bool,
    },
    Unlink {
        path: String,
    },
    /// 列出共享端回收站。
    ListTrash,
    ListTrashOk {
        entries: Vec<TrashEntry>,
    },
    /// 把回收站中的一项恢复到原来的路径。
    RestoreTrash {
        id: String,
    },
    RestoreTrashOk {
        path: String,
    },
    /// 清空共享端回收站。
    EmptyTrash,
    Ok,
    Err {
        code: ErrorCode,
        message: String,
    },
}

/// 目录项。路径一律使用 `/` 分隔，相对共享根目录。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_unix_ms: u64,
    /// 共享端维护的文件版本。内容变化后递增，不依赖各设备时钟。
    #[serde(default)]
    pub generation: u64,
}

/// 回收站中的一项。`id` 用于还原，`original_path` 是删除前的相对路径。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrashEntry {
    pub id: String,
    pub name: String,
    pub original_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub deleted_unix_ms: u64,
}

/// 共享端磁盘容量。挂载盘应显示这些真实数值，而不是固定占位大小。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VolumeStat {
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub available_bytes: u64,
    pub block_size: u32,
}

/// 一段已经生效的范围锁，供 `TestLock` 回报冲突方。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RangeLockInfo {
    pub owner: u64,
    pub start: u64,
    pub end: u64,
    pub exclusive: bool,
    pub pid: u32,
}

/// 可稳定返回给客户端的错误码。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Unauthorized,
    UnsupportedVersion,
    InvalidPath,
    NotFound,
    NotADirectory,
    IsADirectory,
    AlreadyExists,
    NotEmpty,
    InvalidRequest,
    Io,
    /// 文件已被其他客户端以写方式占用。
    Locked,
    /// 文件版本已变化，当前写入基于过期内容。
    Conflict,
    /// 非阻塞加锁失败，或文件正被其他设备以只读方式打开（稍后再试）；
    /// 不是内容版本冲突，客户端不应因此保存冲突副本。
    WouldBlock,
    /// 共享码只允许读取，当前操作需要写入。
    ReadOnly,
}

fn default_writable() -> bool {
    true
}

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("协议 IO 失败: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 编解码失败: {0}")]
    Json(#[from] serde_json::Error),
    #[error("JSON 头过长: {0}")]
    JsonTooLarge(u32),
    #[error("payload 过长: {0}")]
    PayloadTooLarge(u32),
}

/// 写出一帧消息。`payload` 可为空。
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    envelope: &Envelope,
    payload: &[u8],
) -> Result<(), ProtoError> {
    let json = serde_json::to_vec(envelope)?;
    let json_len = u32::try_from(json.len()).map_err(|_| ProtoError::JsonTooLarge(u32::MAX))?;
    let payload_len =
        u32::try_from(payload.len()).map_err(|_| ProtoError::PayloadTooLarge(u32::MAX))?;
    if json_len > MAX_JSON_LEN {
        return Err(ProtoError::JsonTooLarge(json_len));
    }
    if payload_len > MAX_PAYLOAD_LEN {
        return Err(ProtoError::PayloadTooLarge(payload_len));
    }

    writer.write_u32_le(json_len).await?;
    writer.write_all(&json).await?;
    writer.write_u32_le(payload_len).await?;
    if !payload.is_empty() {
        writer.write_all(payload).await?;
    }
    writer.flush().await?;
    Ok(())
}

/// 读入一帧消息。
pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<(Envelope, Vec<u8>), ProtoError> {
    let json_len = reader.read_u32_le().await?;
    if json_len > MAX_JSON_LEN {
        return Err(ProtoError::JsonTooLarge(json_len));
    }
    let mut json = vec![0u8; json_len as usize];
    reader.read_exact(&mut json).await?;
    let envelope: Envelope = serde_json::from_slice(&json)?;

    let payload_len = reader.read_u32_le().await?;
    if payload_len > MAX_PAYLOAD_LEN {
        return Err(ProtoError::PayloadTooLarge(payload_len));
    }
    let mut payload = vec![0u8; payload_len as usize];
    if payload_len > 0 {
        reader.read_exact(&mut payload).await?;
    }
    Ok((envelope, payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn frame_roundtrip_keeps_payload() {
        let (mut client, mut server) = duplex(64 * 1024);
        let envelope = Envelope {
            id: 7,
            body: Message::Open {
                path: "notes.txt".into(),
                write: true,
                expected_generation: None,
            },
        };
        write_frame(&mut client, &envelope, b"hello").await.unwrap();
        let (decoded, payload) = read_frame(&mut server).await.unwrap();
        assert_eq!(decoded.id, 7);
        assert_eq!(payload, b"hello");
        match decoded.body {
            Message::Open { path, write, .. } => {
                assert_eq!(path, "notes.txt");
                assert!(write);
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }

    #[tokio::test]
    async fn lock_message_roundtrip() {
        let (mut client, mut server) = duplex(64 * 1024);
        let envelope = Envelope {
            id: 9,
            body: Message::Lock {
                path: "notes.txt".into(),
                owner: 77,
                start: 0,
                end: u64::MAX,
                exclusive: true,
                wait: false,
                pid: 1234,
                flock: false,
            },
        };
        write_frame(&mut client, &envelope, &[]).await.unwrap();
        let (decoded, payload) = read_frame(&mut server).await.unwrap();
        assert_eq!(decoded.id, 9);
        assert!(payload.is_empty());
        match decoded.body {
            Message::Lock {
                path,
                owner,
                exclusive,
                flock,
                ..
            } => {
                assert_eq!(path, "notes.txt");
                assert_eq!(owner, 77);
                assert!(exclusive);
                assert!(!flock);
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }
}
