//! 领域模型：实体与枚举，纯数据无 I/O。

use std::path::PathBuf;

use cloudbox_proto::paths::RelPath;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use cloudbox_proto::model::EntryKind;

// ---------------------------------------------------------------------------
// 枚举
// ---------------------------------------------------------------------------

macro_rules! string_enum {
    ($name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }

        impl $name {
            pub fn as_str(&self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
            pub fn parse(s: &str) -> Option<Self> {
                match s { $($text => Some(Self::$variant),)+ _ => None }
            }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

#[allow(clippy::derivable_impls)]
impl Default for Protocol {
    fn default() -> Self {
        Protocol::Webdav
    }
}

string_enum!(Protocol {
    Webdav => "webdav",
    Ftp => "ftp",
    Ftps => "ftps",
    Sftp => "sftp",
});

string_enum!(SyncMode {
    TwoWay => "two_way",
    LocalToRemote => "local_to_remote",
    RemoteToLocal => "remote_to_local",
});

string_enum!(ConflictPolicy {
    KeepBoth => "keep_both",
    NewerWins => "newer_wins",
    LocalWins => "local_wins",
    RemoteWins => "remote_wins",
    Ask => "ask",
});

string_enum!(DeletePolicy {
    Keep => "keep",
    Delete => "delete",
    Trash => "trash",
});

string_enum!(Tombstone {
    LocalDeletedKept => "local_deleted_kept",
    RemoteDeletedKept => "remote_deleted_kept",
});

string_enum!(QuotaScope {
    Global => "global",
    Account => "account",
    Task => "task",
});

string_enum!(Direction {
    Upload => "upload",
    Download => "download",
});

string_enum!(RunState {
    Queued => "queued",
    Scanning => "scanning",
    Planning => "planning",
    Running => "running",
    PausedQuota => "paused_quota",
    PausedUser => "paused_user",
    PausedSafety => "paused_safety",
    PausedError => "paused_error",
    Completed => "completed",
    Cancelled => "cancelled",
    Failed => "failed",
});

impl RunState {
    /// 活动（执行中）状态
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            RunState::Queued | RunState::Scanning | RunState::Planning | RunState::Running
        )
    }
    pub fn is_paused(&self) -> bool {
        matches!(
            self,
            RunState::PausedQuota
                | RunState::PausedUser
                | RunState::PausedSafety
                | RunState::PausedError
        )
    }
    /// 未结束（含暂停），同一任务只允许一个未结束 Run
    pub fn is_unfinished(&self) -> bool {
        self.is_active() || self.is_paused()
    }
}

string_enum!(ActionKind {
    Upload => "upload",
    Download => "download",
    DeleteLocal => "delete_local",
    DeleteRemote => "delete_remote",
    TrashLocal => "trash_local",
    TrashRemote => "trash_remote",
    MkdirLocal => "mkdir_local",
    MkdirRemote => "mkdir_remote",
    Conflict => "conflict",
    Skip => "skip",
});

impl ActionKind {
    pub fn is_delete_like(&self) -> bool {
        matches!(
            self,
            ActionKind::DeleteLocal
                | ActionKind::DeleteRemote
                | ActionKind::TrashLocal
                | ActionKind::TrashRemote
        )
    }
    pub fn sort_priority(&self) -> u8 {
        match self {
            ActionKind::MkdirLocal | ActionKind::MkdirRemote => 0,
            ActionKind::Upload | ActionKind::Download | ActionKind::Conflict | ActionKind::Skip => {
                1
            }
            ActionKind::DeleteLocal | ActionKind::DeleteRemote => 2,
            ActionKind::TrashLocal | ActionKind::TrashRemote => 2,
        }
    }
}

string_enum!(ActionState {
    Pending => "pending",
    Running => "running",
    Done => "done",
    Failed => "failed",
    Paused => "paused",
    Skipped => "skipped",
});

string_enum!(TrashSide {
    Local => "local",
    Remote => "remote",
});

string_enum!(TrashOrigin {
    LocalDelete => "local_delete",
    RemoteDelete => "remote_delete",
    Manual => "manual",
});

string_enum!(ConflictResolution {
    Local => "local",
    Remote => "remote",
    KeepBoth => "keep_both",
});

string_enum!(RestoreConflict {
    Rename => "rename",
    Overwrite => "overwrite",
    Fail => "fail",
});

string_enum!(Trigger {
    Manual => "manual",
    Schedule => "schedule",
    Watch => "watch",
    AutoResume => "auto_resume",
    Startup => "startup",
});

// ---------------------------------------------------------------------------
// 账户
// ---------------------------------------------------------------------------

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WebDavOptions {
    /// `basic` | `bearer`（`digest` 暂不支持）
    #[serde(default = "default_webdav_auth")]
    pub auth: String,
    #[serde(default = "default_webdav_scheme")]
    pub scheme: String,
    #[serde(default = "default_true")]
    pub verify_tls: bool,
    #[serde(default)]
    pub ca_cert_path: Option<String>,
}

fn default_webdav_auth() -> String {
    "basic".to_string()
}
fn default_webdav_scheme() -> String {
    "https".to_string()
}

impl Default for WebDavOptions {
    fn default() -> Self {
        Self {
            auth: default_webdav_auth(),
            scheme: default_webdav_scheme(),
            verify_tls: true,
            ca_cert_path: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FtpOptions {
    /// `none` | `explicit`（`implicit` 暂不支持）
    #[serde(default = "default_ftp_tls")]
    pub tls: String,
    #[serde(default = "default_true")]
    pub verify_tls: bool,
    #[serde(default = "default_true")]
    pub passive: bool,
    #[serde(default = "default_ftp_encoding")]
    pub encoding: String,
}

fn default_ftp_tls() -> String {
    "none".to_string()
}
fn default_ftp_encoding() -> String {
    "utf-8".to_string()
}

impl Default for FtpOptions {
    fn default() -> Self {
        Self {
            tls: default_ftp_tls(),
            verify_tls: true,
            passive: true,
            encoding: default_ftp_encoding(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SftpOptions {
    /// `strict` | `accept_new`
    #[serde(default = "default_host_key_policy")]
    pub host_key_policy: String,
    #[serde(default)]
    pub known_hosts_path: Option<String>,
    #[serde(default)]
    pub key_path: Option<String>,
}

fn default_host_key_policy() -> String {
    "strict".to_string()
}

impl Default for SftpOptions {
    fn default() -> Self {
        Self {
            host_key_policy: default_host_key_policy(),
            known_hosts_path: None,
            key_path: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountOptions {
    #[serde(default = "default_concurrency")]
    pub concurrency: u16,
    #[serde(default = "default_connect_timeout")]
    pub connect_timeout_secs: u64,
    #[serde(default = "default_io_timeout")]
    pub io_timeout_secs: u64,
    #[serde(default)]
    pub webdav: WebDavOptions,
    #[serde(default)]
    pub ftp: FtpOptions,
    #[serde(default)]
    pub sftp: SftpOptions,
}

fn default_concurrency() -> u16 {
    4
}
fn default_connect_timeout() -> u64 {
    15
}
fn default_io_timeout() -> u64 {
    60
}

impl Default for AccountOptions {
    fn default() -> Self {
        Self {
            concurrency: default_concurrency(),
            connect_timeout_secs: default_connect_timeout(),
            io_timeout_secs: default_io_timeout(),
            webdav: WebDavOptions::default(),
            ftp: FtpOptions::default(),
            sftp: SftpOptions::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub root_path: String,
    pub options: AccountOptions,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInput {
    pub name: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub key_passphrase: Option<String>,
    #[serde(default)]
    pub root_path: Option<String>,
    #[serde(default)]
    pub options: Option<AccountOptions>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountUpdate {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub protocol: Option<Protocol>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub key_passphrase: Option<String>,
    #[serde(default)]
    pub root_path: Option<String>,
    #[serde(default)]
    pub options: Option<AccountOptions>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

// ---------------------------------------------------------------------------
// 任务
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FilterConfig {
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default = "default_excludes")]
    pub exclude: Vec<String>,
    #[serde(default = "default_true")]
    pub sync_empty_dirs: bool,
    #[serde(default)]
    pub follow_symlinks: bool,
    #[serde(default)]
    pub max_file_bytes: Option<u64>,
    #[serde(default)]
    pub verify_content: bool,
}

pub fn default_excludes() -> Vec<String> {
    vec![
        "**/.cloudbox-trash/**".to_string(),
        "**/.cloudbox-part/**".to_string(),
        "**/*.cloudbox-part".to_string(),
    ]
}

impl Default for FilterConfig {
    fn default() -> Self {
        Self {
            include: Vec::new(),
            exclude: default_excludes(),
            sync_empty_dirs: true,
            follow_symlinks: false,
            max_file_bytes: None,
            verify_content: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schedule {
    Manual,
    Interval {
        minutes: u32,
    },
    Daily {
        time: String,
    },
    /// 实时监听本地目录：文件新增/修改/删除后防抖触发同步
    Watch,
}

#[allow(clippy::derivable_impls)]
impl Default for Schedule {
    fn default() -> Self {
        Schedule::Manual
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncTask {
    pub id: String,
    pub name: String,
    pub account_id: String,
    pub local_path: String,
    pub remote_path: String,
    pub mode: SyncMode,
    pub conflict_policy: ConflictPolicy,
    pub on_local_delete: DeletePolicy,
    pub on_remote_delete: DeletePolicy,
    pub trash_retention_days: i64,
    pub trash_max_bytes: Option<i64>,
    pub filters: FilterConfig,
    pub schedule: Schedule,
    pub max_delete_ratio: f64,
    pub max_delete_count: u32,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskInput {
    pub name: String,
    pub account_id: String,
    pub local_path: String,
    #[serde(default)]
    pub remote_path: Option<String>,
    #[serde(default)]
    pub mode: Option<SyncMode>,
    #[serde(default)]
    pub conflict_policy: Option<ConflictPolicy>,
    #[serde(default)]
    pub on_local_delete: Option<DeletePolicy>,
    #[serde(default)]
    pub on_remote_delete: Option<DeletePolicy>,
    #[serde(default)]
    pub trash_retention_days: Option<i64>,
    #[serde(default)]
    pub trash_max_bytes: Option<i64>,
    #[serde(default)]
    pub filters: Option<FilterConfig>,
    #[serde(default)]
    pub schedule: Option<Schedule>,
    #[serde(default)]
    pub max_delete_ratio: Option<f64>,
    #[serde(default)]
    pub max_delete_count: Option<u32>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskUpdate {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub local_path: Option<String>,
    #[serde(default)]
    pub remote_path: Option<String>,
    #[serde(default)]
    pub mode: Option<SyncMode>,
    #[serde(default)]
    pub conflict_policy: Option<ConflictPolicy>,
    #[serde(default)]
    pub on_local_delete: Option<DeletePolicy>,
    #[serde(default)]
    pub on_remote_delete: Option<DeletePolicy>,
    #[serde(default)]
    pub trash_retention_days: Option<i64>,
    #[serde(default)]
    pub trash_max_bytes: Option<i64>,
    #[serde(default)]
    pub filters: Option<FilterConfig>,
    #[serde(default)]
    pub schedule: Option<Schedule>,
    #[serde(default)]
    pub max_delete_ratio: Option<f64>,
    #[serde(default)]
    pub max_delete_count: Option<u32>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

// ---------------------------------------------------------------------------
// 基线、快照
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SideSnap {
    pub size: u64,
    pub mtime_ms: i64,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub hash: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SyncEntry {
    pub task_id: String,
    pub rel_path: RelPath,
    pub kind: EntryKind,
    pub local: Option<SideSnap>,
    pub remote: Option<SideSnap>,
    pub last_synced_at: i64,
    pub tombstone: Option<Tombstone>,
}

// ---------------------------------------------------------------------------
// 运行 / 动作 / 检查点
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RunStats {
    pub upload: u32,
    pub download: u32,
    pub delete: u32,
    pub trash: u32,
    pub mkdir: u32,
    pub skip: u32,
    pub conflict: u32,
    pub failed: u32,
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub files_seen_local: u64,
    pub files_seen_remote: u64,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct Run {
    pub id: String,
    pub task_id: String,
    pub trigger: Trigger,
    pub state: RunState,
    pub plan_only: bool,
    pub stats: RunStats,
    pub error: Option<String>,
    pub paused_reason: Option<Value>,
    pub auto_resume: bool,
    pub started_at: i64,
    pub finished_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct Action {
    pub id: i64,
    pub run_id: String,
    pub seq: i64,
    pub rel_path: RelPath,
    pub kind: ActionKind,
    pub state: ActionState,
    pub bytes_total: Option<u64>,
    pub bytes_done: u64,
    pub detail: Value,
    pub error: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct Checkpoint {
    pub task_id: String,
    pub rel_path: RelPath,
    pub direction: Direction,
    pub offset: u64,
    pub total_size: u64,
    pub part_path: String,
    pub source_fp: String,
    pub day_key: String,
    pub created_at: i64,
    pub updated_at: i64,
}

// ---------------------------------------------------------------------------
// 冲突 / 回收站
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Conflict {
    pub id: String,
    pub task_id: String,
    pub run_id: Option<String>,
    pub rel_path: RelPath,
    pub local: Value,
    pub remote: Value,
    pub reason: String,
    pub state: String,
    pub resolution: Option<String>,
    pub detected_at: i64,
    pub resolved_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct TrashEntry {
    pub id: String,
    pub task_id: String,
    pub side: TrashSide,
    pub trash_id: String,
    pub original_rel_path: RelPath,
    pub kind: EntryKind,
    pub origin: TrashOrigin,
    pub size_bytes: i64,
    pub sha256: Option<String>,
    pub meta: Value,
    pub state: String,
    pub deleted_at: i64,
    pub resolved_at: Option<i64>,
}

// ---------------------------------------------------------------------------
// 配额 / 限速
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaLimit {
    pub scope_type: QuotaScope,
    pub scope_id: String,
    /// 总流量（上行 + 下行）每日限额；None = 不限
    pub daily_limit_bytes: Option<u64>,
    /// 上行（上传）每日限额；None = 不限
    pub upload_limit_bytes: Option<u64>,
    /// 下行（下载）每日限额；None = 不限
    pub download_limit_bytes: Option<u64>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaScopeStatus {
    pub scope_type: QuotaScope,
    pub scope_id: String,
    /// 总流量限额（None = 不限）
    pub limit: Option<u64>,
    /// 上行限额（None = 不限）
    pub upload_limit: Option<u64>,
    /// 下行限额（None = 不限）
    pub download_limit: Option<u64>,
    pub adjusted: i64,
    pub used_upload: u64,
    pub used_download: u64,
    pub used: u64,
    /// 总流量剩余（None = 未设总限额）
    pub remaining: Option<u64>,
    /// 上行剩余（None = 未设上行限额）
    pub upload_remaining: Option<u64>,
    /// 下行剩余（None = 未设下行限额）
    pub download_remaining: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaStatus {
    pub day_key: String,
    pub tz: String,
    pub reset_hour: u32,
    pub scopes: Vec<QuotaScopeStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyUsage {
    pub day_key: String,
    pub scope_type: QuotaScope,
    pub scope_id: String,
    pub upload: u64,
    pub download: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaAdjustment {
    pub id: String,
    pub day_key: String,
    pub scope_type: QuotaScope,
    pub scope_id: String,
    pub extra_bytes: i64,
    pub reason: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdjustmentInput {
    #[serde(default)]
    pub day_key: Option<String>,
    pub scope_type: QuotaScope,
    #[serde(default)]
    pub scope_id: String,
    pub extra_bytes: i64,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimit {
    pub scope_type: QuotaScope,
    pub scope_id: String,
    pub upload_bps: Option<u64>,
    pub download_bps: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitInput {
    pub scope_type: QuotaScope,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub upload_bps: Option<u64>,
    #[serde(default)]
    pub download_bps: Option<u64>,
}

// ---------------------------------------------------------------------------
// 设置
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsDto {
    pub quota_timezone: String,
    pub quota_reset_hour: u32,
    pub trash_dir_name: String,
    pub part_dir_name: String,
    pub max_workers: u32,
    pub retry_max: u32,
    pub log_level: String,
    pub data_dir: String,
    pub trash_retention_days_default: i64,
    /// 仅 Linux 服务端返回
    #[serde(default)]
    pub server_bind: Option<String>,
    #[serde(default)]
    pub api_token: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    #[serde(default)]
    pub quota_timezone: Option<String>,
    #[serde(default)]
    pub quota_reset_hour: Option<u32>,
    #[serde(default)]
    pub trash_dir_name: Option<String>,
    #[serde(default)]
    pub part_dir_name: Option<String>,
    #[serde(default)]
    pub max_workers: Option<u32>,
    #[serde(default)]
    pub retry_max: Option<u32>,
    #[serde(default)]
    pub log_level: Option<String>,
    #[serde(default)]
    pub trash_retention_days_default: Option<i64>,
}

/// 运行期缓存设置（引擎读取）。
#[derive(Debug, Clone)]
pub struct RuntimeSettings {
    pub quota_timezone: String,
    pub quota_reset_hour: u32,
    pub trash_dir_name: String,
    pub part_dir_name: String,
    pub max_workers: u32,
    pub retry_max: u32,
    pub log_level: String,
    pub trash_retention_days_default: i64,
    pub data_dir: PathBuf,
}

impl RuntimeSettings {
    pub fn defaults(data_dir: PathBuf) -> Self {
        Self {
            quota_timezone: String::new(),
            quota_reset_hour: 0,
            trash_dir_name: ".cloudbox-trash".to_string(),
            part_dir_name: ".cloudbox-part".to_string(),
            max_workers: 8,
            retry_max: 3,
            log_level: "info".to_string(),
            trash_retention_days_default: 30,
            data_dir,
        }
    }
}
