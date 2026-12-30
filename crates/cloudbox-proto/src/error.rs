//! 协议层错误分类：核心只根据这些类别决定重试、暂停或失败。

#[derive(Debug, Clone, thiserror::Error)]
pub enum ProtoError {
    #[error("认证失败: {0}")]
    Auth(String),
    #[error("目标不存在: {0}")]
    NotFound(String),
    #[error("权限不足: {0}")]
    PermissionDenied(String),
    #[error("目标已存在: {0}")]
    AlreadyExists(String),
    #[error("目标是目录: {0}")]
    IsADirectory(String),
    #[error("目标不是目录: {0}")]
    NotADirectory(String),
    #[error("远端配额不足: {0}")]
    QuotaExceeded(String),
    #[error("请求过于频繁: {0}")]
    TooManyRequests(String),
    #[error("临时错误: {0}")]
    Transient(String),
    #[error("不支持的操作: {0}")]
    Unsupported(String),
    #[error("协议错误: {0}")]
    Protocol(String),
    #[error("本地错误: {0}")]
    Local(String),
}

impl ProtoError {
    /// 仅临时性错误可重试。
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            ProtoError::Transient(_) | ProtoError::TooManyRequests(_)
        )
    }

    /// 稳定的大写错误码。
    pub fn code(&self) -> &'static str {
        match self {
            ProtoError::Auth(_) => "AUTH",
            ProtoError::NotFound(_) => "NOT_FOUND",
            ProtoError::PermissionDenied(_) => "PERMISSION_DENIED",
            ProtoError::AlreadyExists(_) => "ALREADY_EXISTS",
            ProtoError::IsADirectory(_) => "IS_A_DIRECTORY",
            ProtoError::NotADirectory(_) => "NOT_A_DIRECTORY",
            ProtoError::QuotaExceeded(_) => "QUOTA_EXCEEDED",
            ProtoError::TooManyRequests(_) => "TOO_MANY_REQUESTS",
            ProtoError::Transient(_) => "TRANSIENT",
            ProtoError::Unsupported(_) => "UNSUPPORTED",
            ProtoError::Protocol(_) => "PROTOCOL",
            ProtoError::Local(_) => "LOCAL_IO",
        }
    }
}

pub type ProtoResult<T> = Result<T, ProtoError>;
