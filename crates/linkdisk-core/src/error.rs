use linkdisk_proto::ErrorCode;
use thiserror::Error;

/// 核心层错误。能映射到协议错误码的，会原样回给客户端。
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("{message}")]
    Protocol { code: ErrorCode, message: String },
    #[error("网络错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("协议错误: {0}")]
    Proto(#[from] linkdisk_proto::ProtoError),
    #[error("{0}")]
    Other(String),
}

impl CoreError {
    pub fn protocol(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Protocol {
            code,
            message: message.into(),
        }
    }

    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Protocol { code, .. } => *code,
            Self::Io(_) => ErrorCode::Io,
            Self::Proto(_) | Self::Other(_) => ErrorCode::InvalidRequest,
        }
    }
}

pub type Result<T> = std::result::Result<T, CoreError>;
