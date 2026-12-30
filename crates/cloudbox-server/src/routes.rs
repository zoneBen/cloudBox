//! `/api/v1/*` 路由处理器：薄封装，全部调用 `AppService`。

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::Json;
use cloudbox_core::domain::{
    AdjustmentInput, QuotaScope, RateLimitInput, RestoreConflict, SettingsPatch, TrashSide,
};
use cloudbox_core::dto::{
    AccountDto, ConflictResolveInput, QuotaLimitInput, RestoreInput, ResumeOpts, ScanPreviewDto,
    TaskDto,
};
use cloudbox_core::error::CoreError;
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app::AppState;
use crate::error::ApiError;

type ApiResult = Result<Json<Value>, ApiError>;

fn ok<T: serde::Serialize>(data: T) -> ApiResult {
    Ok(Json(json!({ "ok": true, "data": data })))
}

fn body<T>(r: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    r.map(|j| j.0).map_err(|e| {
        ApiError(CoreError::validation(format!(
            "请求体非法: {}",
            e.body_text()
        )))
    })
}

fn query<T>(r: Result<Query<T>, QueryRejection>) -> Result<T, ApiError> {
    r.map(|q| q.0).map_err(|e| {
        ApiError(CoreError::validation(format!(
            "查询参数非法: {}",
            e.body_text()
        )))
    })
}

// ---------------------------------------------------------------------------
// 账户
// ---------------------------------------------------------------------------

pub async fn accounts_list(State(st): State<AppState>) -> ApiResult {
    ok(st.svc.accounts_list()?)
}

pub async fn account_create(
    State(st): State<AppState>,
    payload: Result<Json<cloudbox_core::domain::AccountInput>, JsonRejection>,
) -> ApiResult {
    let input = body(payload)?;
    let acc: AccountDto = st.svc.account_create(input).await?;
    ok(acc)
}

pub async fn account_get(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult {
    ok(st.svc.account_get(&id)?)
}

pub async fn account_update(
    State(st): State<AppState>,
    Path(id): Path<String>,
    payload: Result<Json<cloudbox_core::domain::AccountUpdate>, JsonRejection>,
) -> ApiResult {
    let input = body(payload)?;
    ok(st.svc.account_update(&id, input).await?)
}

pub async fn account_delete(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult {
    st.svc.account_delete(&id)?;
    ok(Value::Null)
}

pub async fn account_test(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult {
    ok(st.svc.account_test(&id).await?)
}

// ---------------------------------------------------------------------------
// 任务
// ---------------------------------------------------------------------------

pub async fn tasks_list(State(st): State<AppState>) -> ApiResult {
    ok(st.svc.tasks_list()?)
}

pub async fn task_create(
    State(st): State<AppState>,
    payload: Result<Json<cloudbox_core::domain::TaskInput>, JsonRejection>,
) -> ApiResult {
    let input = body(payload)?;
    let t: TaskDto = st.svc.task_create(input).await?;
    ok(t)
}

pub async fn task_get(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult {
    ok(st.svc.task_get(&id)?)
}

pub async fn task_update(
    State(st): State<AppState>,
    Path(id): Path<String>,
    payload: Result<Json<cloudbox_core::domain::TaskUpdate>, JsonRejection>,
) -> ApiResult {
    let input = body(payload)?;
    ok(st.svc.task_update(&id, input).await?)
}

pub async fn task_delete(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult {
    st.svc.task_delete(&id)?;
    ok(Value::Null)
}

pub async fn task_scan(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let scan: ScanPreviewDto = st.svc.task_scan(&id).await?;
    ok(scan)
}

pub async fn task_run(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult {
    ok(st.svc.task_run(&id).await?)
}

pub async fn task_pause(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult {
    ok(st.svc.task_pause(&id)?)
}

pub async fn task_resume(
    State(st): State<AppState>,
    Path(id): Path<String>,
    payload: Result<Json<ResumeOpts>, JsonRejection>,
) -> ApiResult {
    let opts = body(payload).unwrap_or_default();
    ok(st.svc.task_resume(&id, opts).await?)
}

pub async fn task_cancel(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult {
    ok(st.svc.task_cancel(&id)?)
}

pub async fn task_status(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult {
    ok(st.svc.task_status(&id)?)
}

#[derive(Debug, Deserialize)]
pub struct RunsQuery {
    pub limit: Option<u32>,
}

pub async fn runs_list(
    State(st): State<AppState>,
    Path(id): Path<String>,
    q: Result<Query<RunsQuery>, QueryRejection>,
) -> ApiResult {
    let q = query(q)?;
    ok(st.svc.runs_list(&id, q.limit.unwrap_or(20))?)
}

pub async fn run_get(State(st): State<AppState>, Path(run_id): Path<String>) -> ApiResult {
    ok(st.svc.run_get(&run_id)?)
}

pub async fn run_actions(State(st): State<AppState>, Path(run_id): Path<String>) -> ApiResult {
    ok(st.svc.run_actions(&run_id)?)
}

// ---------------------------------------------------------------------------
// 冲突
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ConflictsQuery {
    pub task_id: Option<String>,
}

pub async fn conflicts_list(
    State(st): State<AppState>,
    q: Result<Query<ConflictsQuery>, QueryRejection>,
) -> ApiResult {
    let q = query(q)?;
    ok(st.svc.conflicts_list(q.task_id.as_deref())?)
}

pub async fn conflict_resolve(
    State(st): State<AppState>,
    Path(id): Path<String>,
    payload: Result<Json<ConflictResolveInput>, JsonRejection>,
) -> ApiResult {
    let input = body(payload)?;
    ok(st.svc.conflict_resolve(&id, input.resolution).await?)
}

// ---------------------------------------------------------------------------
// 回收站
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct TrashQuery {
    pub task_id: Option<String>,
    pub side: Option<String>,
    pub state: Option<String>,
}

pub async fn trash_list(
    State(st): State<AppState>,
    q: Result<Query<TrashQuery>, QueryRejection>,
) -> ApiResult {
    let q = query(q)?;
    let side = match q.side.as_deref() {
        Some(s) if !s.is_empty() => Some(
            TrashSide::parse(s)
                .ok_or_else(|| ApiError(CoreError::validation(format!("无效的 side: {s}"))))?,
        ),
        _ => None,
    };
    let state = q.state.filter(|s| !s.is_empty());
    ok(st
        .svc
        .trash_list(q.task_id.as_deref(), side, state.as_deref())?)
}

pub async fn trash_restore(
    State(st): State<AppState>,
    Path(id): Path<String>,
    payload: Result<Json<RestoreInput>, JsonRejection>,
) -> ApiResult {
    let input = body(payload).unwrap_or(RestoreInput {
        on_conflict: RestoreConflict::Rename,
    });
    ok(st.svc.trash_restore(&id, input.on_conflict).await?)
}

pub async fn trash_purge(State(st): State<AppState>, Path(id): Path<String>) -> ApiResult {
    st.svc.trash_purge(&id).await?;
    ok(Value::Null)
}

#[derive(Debug, Deserialize)]
pub struct PurgeQuery {
    pub task_id: Option<String>,
}

pub async fn trash_purge_expired(
    State(st): State<AppState>,
    q: Result<Query<PurgeQuery>, QueryRejection>,
) -> ApiResult {
    let q = query(q).unwrap_or(PurgeQuery { task_id: None });
    let task_id = q.task_id.filter(|s| !s.is_empty());
    ok(st.svc.trash_purge_expired(task_id.as_deref()).await?)
}

// ---------------------------------------------------------------------------
// 配额与限速
// ---------------------------------------------------------------------------

pub async fn quota_status(State(st): State<AppState>) -> ApiResult {
    ok(st.svc.quota_status()?)
}

#[derive(Debug, Deserialize)]
pub struct UsageQuery {
    pub days: Option<u32>,
    pub scope_type: Option<String>,
    pub scope_id: Option<String>,
}

pub async fn quota_usage(
    State(st): State<AppState>,
    q: Result<Query<UsageQuery>, QueryRejection>,
) -> ApiResult {
    let q = query(q)?;
    let scope = match q.scope_type.as_deref() {
        Some(s) if !s.is_empty() => {
            let scope = QuotaScope::parse(s).ok_or_else(|| {
                ApiError(CoreError::validation(format!("无效的 scope_type: {s}")))
            })?;
            Some((scope, q.scope_id.unwrap_or_default()))
        }
        _ => None,
    };
    ok(st.svc.quota_usage(q.days.unwrap_or(30), scope)?)
}

pub async fn quota_set_limit(
    State(st): State<AppState>,
    payload: Result<Json<QuotaLimitInput>, JsonRejection>,
) -> ApiResult {
    let input = body(payload)?;
    st.svc.quota_set_limit(input)?;
    ok(Value::Null)
}

pub async fn quota_adjust(
    State(st): State<AppState>,
    payload: Result<Json<AdjustmentInput>, JsonRejection>,
) -> ApiResult {
    let input = body(payload)?;
    ok(st.svc.quota_adjust(input)?)
}

pub async fn rate_limits_get(State(st): State<AppState>) -> ApiResult {
    ok(st.svc.rate_limits_get()?)
}

pub async fn rate_limits_set(
    State(st): State<AppState>,
    payload: Result<Json<RateLimitInput>, JsonRejection>,
) -> ApiResult {
    let input = body(payload)?;
    st.svc.rate_limits_set(input)?;
    ok(Value::Null)
}

// ---------------------------------------------------------------------------
// 设置
// ---------------------------------------------------------------------------

pub async fn settings_get(State(st): State<AppState>) -> ApiResult {
    ok(st.svc.settings_get())
}

pub async fn settings_update(
    State(st): State<AppState>,
    payload: Result<Json<SettingsPatch>, JsonRejection>,
) -> ApiResult {
    let patch = body(payload)?;
    ok(st.svc.settings_update(patch)?)
}

// ---------------------------------------------------------------------------
// SSE
// ---------------------------------------------------------------------------

pub async fn sse_events(
    State(st): State<AppState>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let rx = st.svc.subscribe();
    let stream = futures::stream::unfold(rx, |mut rx| async move {
        match rx.recv().await {
            Ok(ev) => {
                let sse = SseEvent::default()
                    .event(ev.name())
                    .data(ev.to_json().to_string());
                Some((Ok(sse), rx))
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                let sse = SseEvent::default().comment(format!("lagged {n} events"));
                Some((Ok(sse), rx))
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => None,
        }
    });
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}
