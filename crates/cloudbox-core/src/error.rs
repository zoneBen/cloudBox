//! 核心错误：稳定错误码 + 面向用户的消息 + 结构化 details。

use std::fmt;

use cloudbox_proto::ProtoError;
use serde_json::{json, Value};

use crate::quota::QuotaExhausted;

pub mod codes {
    pub const VALIDATION: &str = "VALIDATION";
    pub const ACCOUNT_NOT_FOUND: &str = "ACCOUNT_NOT_FOUND";
    pub const TASK_NOT_FOUND: &str = "TASK_NOT_FOUND";
    pub const RUN_NOT_FOUND: &str = "RUN_NOT_FOUND";
    pub const CONFLICT_NOT_FOUND: &str = "CONFLICT_NOT_FOUND";
    pub const TRASH_NOT_FOUND: &str = "TRASH_NOT_FOUND";
    pub const ACCOUNT_IN_USE: &str = "ACCOUNT_IN_USE";
    pub const ACCOUNT_NAME_EXISTS: &str = "ACCOUNT_NAME_EXISTS";
    pub const TASK_NAME_EXISTS: &str = "TASK_NAME_EXISTS";
    pub const TASK_BUSY: &str = "TASK_BUSY";
    pub const TASK_OVERLAP: &str = "TASK_OVERLAP";
    pub const TASK_NOT_PAUSED: &str = "TASK_NOT_PAUSED";
    pub const TASK_NOT_RESUMABLE: &str = "TASK_NOT_RESUMABLE";
    pub const INVALID_PATH: &str = "INVALID_PATH";
    pub const AUTH_FAILED: &str = "AUTH_FAILED";
    pub const REMOTE_ERROR: &str = "REMOTE_ERROR";
    pub const REMOTE_TIMEOUT: &str = "REMOTE_TIMEOUT";
    pub const QUOTA_EXHAUSTED: &str = "QUOTA_EXHAUSTED";
    pub const TRASH_ITEM_MISSING: &str = "TRASH_ITEM_MISSING";
    pub const CONFLICT_PATH_OCCUPIED: &str = "CONFLICT_PATH_OCCUPIED";
    pub const IO: &str = "IO";
    pub const INTERNAL: &str = "INTERNAL";
}

#[derive(Debug, Clone)]
pub struct CoreError {
    pub code: &'static str,
    pub message: String,
    pub details: Value,
}

impl CoreError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: Value::Null,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }

    pub fn validation(message: impl Into<String>) -> Self {
        Self::new(codes::VALIDATION, message)
    }

    pub fn not_found(kind: &str, id: &str) -> Self {
        let code = match kind {
            "account" => codes::ACCOUNT_NOT_FOUND,
            "task" => codes::TASK_NOT_FOUND,
            "run" => codes::RUN_NOT_FOUND,
            "conflict" => codes::CONFLICT_NOT_FOUND,
            "trash" => codes::TRASH_NOT_FOUND,
            _ => codes::INTERNAL,
        };
        Self::new(code, format!("{kind} 不存在: {id}"))
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(codes::INTERNAL, message)
    }

    pub fn is(&self, code: &str) -> bool {
        self.code == code
    }
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CoreError {}

impl From<ProtoError> for CoreError {
    fn from(e: ProtoError) -> Self {
        let code = match &e {
            ProtoError::Auth(_) => codes::AUTH_FAILED,
            ProtoError::Unsupported(_) => codes::REMOTE_ERROR,
            ProtoError::QuotaExceeded(_) => codes::REMOTE_ERROR,
            _ => codes::REMOTE_ERROR,
        };
        Self {
            code,
            message: e.to_string(),
            details: json!({ "protoCode": e.code(), "retryable": e.is_retryable() }),
        }
    }
}

impl From<rusqlite::Error> for CoreError {
    fn from(e: rusqlite::Error) -> Self {
        tracing::error!(error = %e, "SQLite 错误");
        Self::new(codes::INTERNAL, format!("数据库错误: {e}"))
    }
}

impl From<std::io::Error> for CoreError {
    fn from(e: std::io::Error) -> Self {
        Self::new(codes::IO, format!("本地 IO 错误: {e}"))
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(e: serde_json::Error) -> Self {
        Self::new(codes::INTERNAL, format!("序列化错误: {e}"))
    }
}

impl From<QuotaExhausted> for CoreError {
    fn from(q: QuotaExhausted) -> Self {
        let dim = match q.dimension.as_str() {
            "upload" => "上行",
            "download" => "下行",
            _ => "总流量",
        };
        Self::new(
            codes::QUOTA_EXHAUSTED,
            format!(
                "今日{}流量额度已用完（{}），请等待次日自动恢复",
                dim, q.scope_type
            ),
        )
        .with_details(q.to_value())
    }
}

pub type Result<T> = std::result::Result<T, CoreError>;
