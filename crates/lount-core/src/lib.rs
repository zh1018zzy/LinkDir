//! Lount 核心：共享服务、客户端和路径隔离。

pub mod client;
pub mod error;
pub mod fsops;
pub mod invite;
pub mod lease;
pub mod link;
pub mod net;
pub mod path;
pub mod range_lock;
pub mod read_cache;
pub mod remote;
pub mod runtime;
pub mod server;
pub mod session;
mod tls;
mod transport;
pub mod version;
pub mod volume;
pub mod write_buffer;
mod wan;

pub use client::Client;
pub use error::{CoreError, Result};
pub use invite::{generate_token, Invite, InviteTarget};
pub use lease::generate_client_id;
pub use link::LinkStatus;
pub use remote::RemoteShare;
pub use runtime::{InviteKind, ShareInvite, ShareRuntime};
pub use server::{serve, serve_on, ShareConfig};
pub use session::{AccessSession, ClientKind};
