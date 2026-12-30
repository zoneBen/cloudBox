//! cloudBox 协议适配层：`RemoteFs` 抽象与 WebDAV / FTP(S) / SFTP 实现。
//!
//! 不依赖 `cloudbox-core`，只提供路径、元数据、能力声明、错误分类与传输原语。

pub mod conformance;
pub mod error;
pub mod fake;
pub mod ftp;
pub mod model;
pub mod paths;
pub mod sftp;
pub mod traits;
pub mod webdav;

pub use error::{ProtoError, ProtoResult};
pub use traits::{ByteStream, RemoteFs};
