//! 协议层共享的元数据与能力模型。

use serde::{Deserialize, Serialize};

use crate::paths::RemotePath;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Dir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadResume {
    /// 支持按偏移追加/覆盖写入（SFTP、FTP）
    Append,
    /// 不支持：续传时从 0 重传（WebDAV）
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub upload_resume: UploadResume,
    pub download_resume: bool,
    pub atomic_rename: bool,
    pub server_side_move: bool,
    /// 修改时间精度（毫秒），如 1000 / 60000
    pub mtime_precision_ms: u32,
    pub etag_strong: bool,
    pub max_connections: u16,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            upload_resume: UploadResume::Append,
            download_resume: true,
            atomic_rename: true,
            server_side_move: true,
            mtime_precision_ms: 1000,
            etag_strong: false,
            max_connections: 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMeta {
    pub path: RemotePath,
    pub kind: EntryKind,
    /// 目录为 0
    pub size: u64,
    /// UTC 毫秒；未知为 0
    pub mtime_ms: i64,
    pub etag: Option<String>,
}

impl RemoteMeta {
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteInfo {
    pub server: String,
    pub root_exists: bool,
    pub capabilities: Capabilities,
}
