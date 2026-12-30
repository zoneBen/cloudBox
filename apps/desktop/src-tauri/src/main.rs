#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod commands;

use std::path::PathBuf;
use std::sync::Arc;

use cloudbox_core::clock::SystemClock;
use cloudbox_core::proto_factory::RealRemoteFactory;
use cloudbox_core::service::{AppService, ServiceConfig};
use tauri::Manager;

pub struct AppState {
    pub svc: Arc<AppService>,
}

/// 数据目录：`%APPDATA%\cloudBox\`（Windows），其他平台回退到当前目录 `cloudbox-data`。
fn resolve_data_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("cloudBox");
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".cloudbox")
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let dir = resolve_data_dir();
            std::fs::create_dir_all(&dir)?;
            let svc = tauri::async_runtime::block_on(AppService::open(ServiceConfig {
                data_dir: dir,
                clock: Arc::new(SystemClock),
                factory: Arc::new(RealRemoteFactory),
                master_key: None,
                server_bind: None,
                api_token: None,
                auto_start_scheduler: true,
            }))?;
            bridge::spawn_bridge(app.handle().clone(), svc.clone());
            app.manage(AppState { svc });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::account_list,
            commands::account_get,
            commands::account_create,
            commands::account_update,
            commands::account_delete,
            commands::account_test,
            commands::task_list,
            commands::task_get,
            commands::task_create,
            commands::task_update,
            commands::task_delete,
            commands::task_scan,
            commands::task_run,
            commands::task_pause,
            commands::task_resume,
            commands::task_cancel,
            commands::task_status,
            commands::run_list,
            commands::run_get,
            commands::run_actions,
            commands::conflict_list,
            commands::conflict_resolve,
            commands::trash_list,
            commands::trash_restore,
            commands::trash_purge,
            commands::trash_purge_expired,
            commands::quota_status,
            commands::quota_usage,
            commands::quota_set_limit,
            commands::quota_adjust,
            commands::rate_limits_get,
            commands::rate_limits_set,
            commands::settings_get,
            commands::settings_update,
        ])
        .run(tauri::generate_context!())
        .expect("运行 cloudBox 失败");
}
