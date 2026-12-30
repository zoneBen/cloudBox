//! cloudBox 核心：领域模型、同步引擎、配额、回收站、调度与 `AppService` 门面。
//!
//! 禁止依赖 tauri / axum 等外壳框架；所有用例经 [`service::AppService`] 暴露。

pub mod clock;
pub mod domain;
pub mod dto;
pub mod engine;
pub mod error;
pub mod events;
pub mod proto_factory;
pub mod quota;
pub mod secrets;
pub mod service;
pub mod store;
pub mod throttle;
pub mod trash;
pub mod watcher;

pub use error::{codes, CoreError, Result};
