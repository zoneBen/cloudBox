//! Tauri 命令层：薄封装，1:1 转发到 `AppService`（与 HTTP API 共用同一 DTO）。

use cloudbox_core::domain::{
    AccountInput, AccountUpdate, AdjustmentInput, ConflictResolution, DailyUsage, QuotaScope,
    QuotaStatus, RateLimit, RateLimitInput, RestoreConflict, SettingsDto, SettingsPatch, TaskInput,
    TaskUpdate, TrashSide,
};
use cloudbox_core::dto::{
    AccountDto, ActionDto, AdjustmentDto, ConflictDto, ConflictResolveInput, ProbeResult,
    PurgeSummaryDto, QuotaLimitInput, RestoreInput, RestoreResultDto, ResumeOpts, RunDto,
    ScanPreviewDto, TaskDto, TaskStatusDto, TrashEntryDto,
};
use cloudbox_core::error::CoreError;
use serde::Serialize;
use serde_json::Value;
use tauri::State;

use crate::AppState;

#[derive(Debug, Serialize)]
pub struct ApiErr {
    pub code: String,
    pub message: String,
    pub details: Value,
}

impl From<CoreError> for ApiErr {
    fn from(e: CoreError) -> Self {
        Self {
            code: e.code.to_string(),
            message: e.message,
            details: e.details,
        }
    }
}

type R<T> = Result<T, ApiErr>;

fn bad_input(msg: impl Into<String>) -> ApiErr {
    ApiErr::from(CoreError::validation(msg))
}

// ---------------------------------------------------------------------------
// 账户
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn account_list(state: State<'_, AppState>) -> R<Vec<AccountDto>> {
    Ok(state.svc.accounts_list()?)
}

#[tauri::command]
pub fn account_get(state: State<'_, AppState>, id: String) -> R<AccountDto> {
    Ok(state.svc.account_get(&id)?)
}

#[tauri::command]
pub async fn account_create(state: State<'_, AppState>, input: AccountInput) -> R<AccountDto> {
    Ok(state.svc.account_create(input).await?)
}

#[tauri::command]
pub async fn account_update(
    state: State<'_, AppState>,
    id: String,
    input: AccountUpdate,
) -> R<AccountDto> {
    Ok(state.svc.account_update(&id, input).await?)
}

#[tauri::command]
pub fn account_delete(state: State<'_, AppState>, id: String) -> R<()> {
    Ok(state.svc.account_delete(&id)?)
}

#[tauri::command]
pub async fn account_test(state: State<'_, AppState>, id: String) -> R<ProbeResult> {
    Ok(state.svc.account_test(&id).await?)
}

// ---------------------------------------------------------------------------
// 任务
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn task_list(state: State<'_, AppState>) -> R<Vec<TaskDto>> {
    Ok(state.svc.tasks_list()?)
}

#[tauri::command]
pub fn task_get(state: State<'_, AppState>, id: String) -> R<TaskDto> {
    Ok(state.svc.task_get(&id)?)
}

#[tauri::command]
pub async fn task_create(state: State<'_, AppState>, input: TaskInput) -> R<TaskDto> {
    Ok(state.svc.task_create(input).await?)
}

#[tauri::command]
pub async fn task_update(state: State<'_, AppState>, id: String, input: TaskUpdate) -> R<TaskDto> {
    Ok(state.svc.task_update(&id, input).await?)
}

#[tauri::command]
pub fn task_delete(state: State<'_, AppState>, id: String) -> R<()> {
    Ok(state.svc.task_delete(&id)?)
}

#[tauri::command]
pub async fn task_scan(state: State<'_, AppState>, id: String) -> R<ScanPreviewDto> {
    Ok(state.svc.task_scan(&id).await?)
}

#[tauri::command]
pub async fn task_run(state: State<'_, AppState>, id: String) -> R<RunDto> {
    Ok(state.svc.task_run(&id).await?)
}

#[tauri::command]
pub fn task_pause(state: State<'_, AppState>, id: String) -> R<RunDto> {
    Ok(state.svc.task_pause(&id)?)
}

#[tauri::command]
pub async fn task_resume(state: State<'_, AppState>, id: String, opts: ResumeOpts) -> R<RunDto> {
    Ok(state.svc.task_resume(&id, opts).await?)
}

#[tauri::command]
pub fn task_cancel(state: State<'_, AppState>, id: String) -> R<RunDto> {
    Ok(state.svc.task_cancel(&id)?)
}

#[tauri::command]
pub fn task_status(state: State<'_, AppState>, id: String) -> R<TaskStatusDto> {
    Ok(state.svc.task_status(&id)?)
}

// ---------------------------------------------------------------------------
// 运行
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn run_list(state: State<'_, AppState>, task_id: String, limit: Option<u32>) -> R<Vec<RunDto>> {
    Ok(state.svc.runs_list(&task_id, limit.unwrap_or(20))?)
}

#[tauri::command]
pub fn run_get(state: State<'_, AppState>, run_id: String) -> R<RunDto> {
    Ok(state.svc.run_get(&run_id)?)
}

#[tauri::command]
pub fn run_actions(state: State<'_, AppState>, run_id: String) -> R<Vec<ActionDto>> {
    Ok(state.svc.run_actions(&run_id)?)
}

// ---------------------------------------------------------------------------
// 冲突
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn conflict_list(state: State<'_, AppState>, task_id: Option<String>) -> R<Vec<ConflictDto>> {
    Ok(state.svc.conflicts_list(task_id.as_deref())?)
}

#[tauri::command]
pub async fn conflict_resolve(
    state: State<'_, AppState>,
    id: String,
    input: ConflictResolveInput,
) -> R<ConflictDto> {
    let res: ConflictResolution = input.resolution;
    Ok(state.svc.conflict_resolve(&id, res).await?)
}

// ---------------------------------------------------------------------------
// 回收站
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn trash_list(
    state: State<'_, AppState>,
    task_id: Option<String>,
    side: Option<String>,
    state_filter: Option<String>,
) -> R<Vec<TrashEntryDto>> {
    let side = match side.as_deref() {
        Some(s) if !s.is_empty() => {
            Some(TrashSide::parse(s).ok_or_else(|| bad_input(format!("无效的 side: {s}")))?)
        }
        _ => None,
    };
    Ok(state
        .svc
        .trash_list(task_id.as_deref(), side, state_filter.as_deref())?)
}

#[tauri::command]
pub async fn trash_restore(
    state: State<'_, AppState>,
    id: String,
    input: RestoreInput,
) -> R<RestoreResultDto> {
    let on_conflict: RestoreConflict = input.on_conflict;
    Ok(state.svc.trash_restore(&id, on_conflict).await?)
}

#[tauri::command]
pub async fn trash_purge(state: State<'_, AppState>, id: String) -> R<()> {
    Ok(state.svc.trash_purge(&id).await?)
}

#[tauri::command]
pub async fn trash_purge_expired(
    state: State<'_, AppState>,
    task_id: Option<String>,
) -> R<PurgeSummaryDto> {
    Ok(state.svc.trash_purge_expired(task_id.as_deref()).await?)
}

// ---------------------------------------------------------------------------
// 配额与限速
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn quota_status(state: State<'_, AppState>) -> R<QuotaStatus> {
    Ok(state.svc.quota_status()?)
}

#[tauri::command]
pub fn quota_usage(
    state: State<'_, AppState>,
    days: Option<u32>,
    scope_type: Option<String>,
    scope_id: Option<String>,
) -> R<Vec<DailyUsage>> {
    let scope = match scope_type.as_deref() {
        Some(s) if !s.is_empty() => {
            let st =
                QuotaScope::parse(s).ok_or_else(|| bad_input(format!("无效的 scope_type: {s}")))?;
            Some((st, scope_id.unwrap_or_default()))
        }
        _ => None,
    };
    Ok(state.svc.quota_usage(days.unwrap_or(30), scope)?)
}

#[tauri::command]
pub fn quota_set_limit(state: State<'_, AppState>, input: QuotaLimitInput) -> R<()> {
    Ok(state.svc.quota_set_limit(input)?)
}

#[tauri::command]
pub fn quota_adjust(state: State<'_, AppState>, input: AdjustmentInput) -> R<AdjustmentDto> {
    Ok(state.svc.quota_adjust(input)?)
}

#[tauri::command]
pub fn rate_limits_get(state: State<'_, AppState>) -> R<Vec<RateLimit>> {
    Ok(state.svc.rate_limits_get()?)
}

#[tauri::command]
pub fn rate_limits_set(state: State<'_, AppState>, input: RateLimitInput) -> R<()> {
    Ok(state.svc.rate_limits_set(input)?)
}

// ---------------------------------------------------------------------------
// 设置
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn settings_get(state: State<'_, AppState>) -> R<SettingsDto> {
    Ok(state.svc.settings_get())
}

#[tauri::command]
pub fn settings_update(state: State<'_, AppState>, patch: SettingsPatch) -> R<SettingsDto> {
    Ok(state.svc.settings_update(patch)?)
}

// ---------------------------------------------------------------------------
// 桌面端：开机自启（tauri-plugin-autostart）
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn autostart_get(app: tauri::AppHandle) -> R<bool> {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch()
        .is_enabled()
        .map_err(|e| bad_input(format!("读取开机自启状态失败: {e}")))
}

#[tauri::command]
pub fn autostart_set(app: tauri::AppHandle, enabled: bool) -> R<bool> {
    use tauri_plugin_autostart::ManagerExt;
    let mgr = app.autolaunch();
    let res = if enabled { mgr.enable() } else { mgr.disable() };
    res.map_err(|e| bad_input(format!("设置开机自启失败: {e}")))?;
    mgr.is_enabled()
        .map_err(|e| bad_input(format!("读取开机自启状态失败: {e}")))
}
