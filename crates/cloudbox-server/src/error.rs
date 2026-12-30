//! API 错误与统一响应信封：`{ok,data}` / `{ok:false,error:{code,message,details}}`。

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use cloudbox_core::error::{codes, CoreError};
use serde_json::json;

pub const UNAUTHORIZED: &str = "UNAUTHORIZED";

#[derive(Debug)]
pub struct ApiError(pub CoreError);

impl From<CoreError> for ApiError {
    fn from(e: CoreError) -> Self {
        ApiError(e)
    }
}

impl ApiError {
    pub fn unauthorized() -> Self {
        ApiError(CoreError::new(UNAUTHORIZED, "缺少或无效的 API Token"))
    }
}

pub fn status_for(code: &str) -> StatusCode {
    match code {
        UNAUTHORIZED => StatusCode::UNAUTHORIZED,
        codes::VALIDATION | codes::TASK_OVERLAP | codes::INVALID_PATH => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        c if c.ends_with("_NOT_FOUND") => StatusCode::NOT_FOUND,
        codes::ACCOUNT_IN_USE
        | codes::ACCOUNT_NAME_EXISTS
        | codes::TASK_NAME_EXISTS
        | codes::TASK_BUSY
        | codes::TASK_NOT_PAUSED
        | codes::TASK_NOT_RESUMABLE
        | codes::CONFLICT_PATH_OCCUPIED => StatusCode::CONFLICT,
        codes::QUOTA_EXHAUSTED => StatusCode::TOO_MANY_REQUESTS,
        codes::TRASH_ITEM_MISSING => StatusCode::GONE,
        codes::AUTH_FAILED | codes::REMOTE_ERROR => StatusCode::BAD_GATEWAY,
        codes::REMOTE_TIMEOUT => StatusCode::GATEWAY_TIMEOUT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = status_for(self.0.code);
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            tracing::error!(code = self.0.code, message = %self.0.message, "内部错误");
        }
        let body = json!({
            "ok": false,
            "error": {
                "code": self.0.code,
                "message": self.0.message,
                "details": self.0.details,
            }
        });
        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_mapping() {
        assert_eq!(
            status_for(codes::VALIDATION),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(status_for(codes::TASK_NOT_FOUND), StatusCode::NOT_FOUND);
        assert_eq!(status_for(codes::TASK_BUSY), StatusCode::CONFLICT);
        assert_eq!(status_for(codes::AUTH_FAILED), StatusCode::BAD_GATEWAY);
        assert_eq!(
            status_for(codes::QUOTA_EXHAUSTED),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            status_for(codes::INTERNAL),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(status_for(UNAUTHORIZED), StatusCode::UNAUTHORIZED);
    }
}
