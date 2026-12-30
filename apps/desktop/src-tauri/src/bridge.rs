//! 核心事件总线 → Tauri 事件桥接（`cloudbox://event`）。

use std::sync::Arc;

use cloudbox_core::service::AppService;
use tauri::{AppHandle, Emitter};

pub fn spawn_bridge(app: AppHandle, svc: Arc<AppService>) {
    let mut rx = svc.subscribe();
    tauri::async_runtime::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    let _ = app.emit("cloudbox://event", ev.to_json());
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}
