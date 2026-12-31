//! 对外 DTO（HTTP / Tauri 共用，camelCase 序列化）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use cloudbox_proto::model::Capabilities;

use crate::domain::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountDto {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub root_path: String,
    pub options: AccountOptions,
    pub enabled: bool,
    pub has_password: bool,
    pub has_key_passphrase: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl AccountDto {
    pub fn from_domain(acc: &Account, has_password: bool, has_key_passphrase: bool) -> Self {
        Self {
            id: acc.id.clone(),
            name: acc.name.clone(),
            protocol: acc.protocol,
            host: acc.host.clone(),
            port: acc.port,
            username: acc.username.clone(),
            root_path: acc.root_path.clone(),
            options: acc.options.clone(),
            enabled: acc.enabled,
            has_password,
            has_key_passphrase,
            created_at: acc.created_at,
            updated_at: acc.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub server: String,
    pub root_exists: bool,
    pub capabilities: Capabilities,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDto {
    pub id: String,
    pub name: String,
    pub account_id: String,
    pub account_name: Option<String>,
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

impl TaskDto {
    pub fn from_domain(t: &SyncTask, account_name: Option<String>) -> Self {
        Self {
            id: t.id.clone(),
            name: t.name.clone(),
            account_id: t.account_id.clone(),
            account_name,
            local_path: t.local_path.clone(),
            remote_path: t.remote_path.clone(),
            mode: t.mode,
            conflict_policy: t.conflict_policy,
            on_local_delete: t.on_local_delete,
            on_remote_delete: t.on_remote_delete,
            trash_retention_days: t.trash_retention_days,
            trash_max_bytes: t.trash_max_bytes,
            filters: t.filters.clone(),
            schedule: t.schedule.clone(),
            max_delete_ratio: t.max_delete_ratio,
            max_delete_count: t.max_delete_count,
            enabled: t.enabled,
            created_at: t.created_at,
            updated_at: t.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDto {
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

impl RunDto {
    pub fn from_domain(r: &Run) -> Self {
        Self {
            id: r.id.clone(),
            task_id: r.task_id.clone(),
            trigger: r.trigger,
            state: r.state,
            plan_only: r.plan_only,
            stats: r.stats.clone(),
            error: r.error.clone(),
            paused_reason: r.paused_reason.clone(),
            auto_resume: r.auto_resume,
            started_at: r.started_at,
            finished_at: r.finished_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionDto {
    pub id: i64,
    pub run_id: String,
    pub seq: i64,
    pub rel_path: String,
    pub kind: ActionKind,
    pub state: ActionState,
    pub bytes_total: Option<u64>,
    pub bytes_done: u64,
    pub detail: Value,
    pub error: Option<String>,
    pub updated_at: i64,
}

impl ActionDto {
    pub fn from_domain(a: &Action) -> Self {
        Self {
            id: a.id,
            run_id: a.run_id.clone(),
            seq: a.seq,
            rel_path: a.rel_path.to_string(),
            kind: a.kind,
            state: a.state,
            bytes_total: a.bytes_total,
            bytes_done: a.bytes_done,
            detail: a.detail.clone(),
            error: a.error.clone(),
            updated_at: a.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedActionDto {
    pub rel_path: String,
    pub kind: ActionKind,
    pub bytes_total: Option<u64>,
    pub detail: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanPreviewDto {
    pub actions: Vec<PlannedActionDto>,
    pub counts: Value,
    pub total: usize,
    pub delete_like: usize,
    pub requires_delete_confirmation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProgressDto {
    pub total_actions: usize,
    pub done_actions: usize,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub current_rel_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStatusDto {
    pub task_id: String,
    pub state: String,
    pub run: Option<RunDto>,
    pub last_run: Option<RunDto>,
    pub progress: ProgressDto,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ResumeOpts {
    #[serde(default)]
    pub confirm_deletions: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictDto {
    pub id: String,
    pub task_id: String,
    pub run_id: Option<String>,
    pub rel_path: String,
    pub local: Value,
    pub remote: Value,
    pub reason: String,
    pub state: String,
    pub resolution: Option<String>,
    pub detected_at: i64,
    pub resolved_at: Option<i64>,
}

impl ConflictDto {
    pub fn from_domain(c: &Conflict) -> Self {
        Self {
            id: c.id.clone(),
            task_id: c.task_id.clone(),
            run_id: c.run_id.clone(),
            rel_path: c.rel_path.to_string(),
            local: c.local.clone(),
            remote: c.remote.clone(),
            reason: c.reason.clone(),
            state: c.state.clone(),
            resolution: c.resolution.clone(),
            detected_at: c.detected_at,
            resolved_at: c.resolved_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictResolveInput {
    pub resolution: ConflictResolution,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashEntryDto {
    pub id: String,
    pub task_id: String,
    pub side: TrashSide,
    pub trash_id: String,
    pub original_rel_path: String,
    pub kind: EntryKind,
    pub origin: TrashOrigin,
    pub size_bytes: i64,
    pub state: String,
    pub deleted_at: i64,
    pub resolved_at: Option<i64>,
    pub expires_at: Option<i64>,
}

impl TrashEntryDto {
    pub fn from_domain(t: &TrashEntry, retention_days: i64) -> Self {
        Self {
            id: t.id.clone(),
            task_id: t.task_id.clone(),
            side: t.side,
            trash_id: t.trash_id.clone(),
            original_rel_path: t.original_rel_path.to_string(),
            kind: t.kind,
            origin: t.origin,
            size_bytes: t.size_bytes,
            state: t.state.clone(),
            deleted_at: t.deleted_at,
            resolved_at: t.resolved_at,
            expires_at: if t.state == "present" {
                Some(t.deleted_at + retention_days.max(0) * 86_400_000)
            } else {
                None
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreInput {
    #[serde(default = "default_restore_conflict")]
    pub on_conflict: RestoreConflict,
}

fn default_restore_conflict() -> RestoreConflict {
    RestoreConflict::Rename
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResultDto {
    pub entry: TrashEntryDto,
    pub restored_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PurgeSummaryDto {
    pub purged: usize,
    pub freed_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdjustmentDto {
    pub id: String,
    pub day_key: String,
    pub scope_type: QuotaScope,
    pub scope_id: String,
    pub extra_bytes: i64,
    pub reason: Option<String>,
    pub created_at: i64,
}

impl AdjustmentDto {
    pub fn from_domain(a: &QuotaAdjustment) -> Self {
        Self {
            id: a.id.clone(),
            day_key: a.day_key.clone(),
            scope_type: a.scope_type,
            scope_id: a.scope_id.clone(),
            extra_bytes: a.extra_bytes,
            reason: a.reason.clone(),
            created_at: a.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaLimitInput {
    pub scope_type: QuotaScope,
    #[serde(default)]
    pub scope_id: String,
    /// 总流量（上行 + 下行）每日限额；`null`/省略 = 不限
    #[serde(default)]
    pub daily_limit_bytes: Option<u64>,
    /// 上行每日限额；`null`/省略 = 不限
    #[serde(default)]
    pub upload_limit_bytes: Option<u64>,
    /// 下行每日限额；`null`/省略 = 不限
    #[serde(default)]
    pub download_limit_bytes: Option<u64>,
}
