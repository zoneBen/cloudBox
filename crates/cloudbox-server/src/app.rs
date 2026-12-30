//! 路由装配与 Bearer Token 鉴权中间件。

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::Router;
use cloudbox_core::service::AppService;
use serde_json::json;
use tower_http::limit::RequestBodyLimitLayer;

use crate::error::ApiError;
use crate::routes;
use crate::static_ui::static_handler;

#[derive(Clone)]
pub struct AppState {
    pub svc: Arc<AppService>,
    pub api_token: String,
}

async fn health() -> impl IntoResponse {
    axum::Json(json!({
        "ok": true,
        "data": { "status": "ok", "version": env!("CARGO_PKG_VERSION") }
    }))
    .into_response()
}

async fn auth_mw(
    State(st): State<AppState>,
    req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    if st.api_token.is_empty() {
        return Ok(next.run(req).await);
    }
    let header_ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|v| v == format!("Bearer {}", st.api_token))
        .unwrap_or(false);
    let query_ok = req
        .uri()
        .query()
        .map(|q| {
            q.split('&')
                .filter_map(|kv| kv.strip_prefix("token="))
                .any(|t| t == st.api_token)
        })
        .unwrap_or(false);
    if header_ok || query_ok {
        Ok(next.run(req).await)
    } else {
        let mut resp = ApiError::unauthorized().into_response();
        *resp.status_mut() = StatusCode::UNAUTHORIZED;
        Ok(resp)
    }
}

pub fn build_router(svc: Arc<AppService>, api_token: String) -> Router {
    let state = AppState { svc, api_token };
    let protected = Router::new()
        .route(
            "/accounts",
            get(routes::accounts_list).post(routes::account_create),
        )
        .route(
            "/accounts/{id}",
            get(routes::account_get)
                .put(routes::account_update)
                .delete(routes::account_delete),
        )
        .route("/accounts/{id}/test", post(routes::account_test))
        .route("/tasks", get(routes::tasks_list).post(routes::task_create))
        .route(
            "/tasks/{id}",
            get(routes::task_get)
                .put(routes::task_update)
                .delete(routes::task_delete),
        )
        .route("/tasks/{id}/scan", post(routes::task_scan))
        .route("/tasks/{id}/run", post(routes::task_run))
        .route("/tasks/{id}/pause", post(routes::task_pause))
        .route("/tasks/{id}/resume", post(routes::task_resume))
        .route("/tasks/{id}/cancel", post(routes::task_cancel))
        .route("/tasks/{id}/status", get(routes::task_status))
        .route("/tasks/{id}/runs", get(routes::runs_list))
        .route("/runs/{run_id}", get(routes::run_get))
        .route("/runs/{run_id}/actions", get(routes::run_actions))
        .route("/conflicts", get(routes::conflicts_list))
        .route("/conflicts/{id}/resolve", post(routes::conflict_resolve))
        .route("/trash", get(routes::trash_list))
        .route("/trash/{id}", axum::routing::delete(routes::trash_purge))
        .route("/trash/{id}/restore", post(routes::trash_restore))
        .route("/trash/purge-expired", post(routes::trash_purge_expired))
        .route("/quota/status", get(routes::quota_status))
        .route("/quota/usage", get(routes::quota_usage))
        .route("/quota/limits", put(routes::quota_set_limit))
        .route("/quota/adjust", post(routes::quota_adjust))
        .route(
            "/rate-limits",
            get(routes::rate_limits_get).put(routes::rate_limits_set),
        )
        .route(
            "/settings",
            get(routes::settings_get).put(routes::settings_update),
        )
        .route("/events", get(routes::sse_events))
        .route_layer(middleware::from_fn_with_state(state.clone(), auth_mw));

    let api = Router::new().route("/health", get(health)).merge(protected);

    Router::new()
        .nest("/api/v1", api)
        .fallback(static_handler)
        .layer(RequestBodyLimitLayer::new(2 * 1024 * 1024))
        .with_state(state)
}
