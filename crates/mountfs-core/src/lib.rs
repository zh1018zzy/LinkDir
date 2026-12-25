//! MountFS 核心：共享服务、客户端和路径隔离。

pub mod client;
pub mod error;
pub mod fsops;
pub mod invite;
pub mod net;
pub mod path;
pub mod remote;
pub mod server;

pub use client::Client;
pub use error::{CoreError, Result};
pub use invite::{generate_token, Invite};
pub use remote::RemoteShare;
pub use server::{serve, serve_on, ShareConfig};
