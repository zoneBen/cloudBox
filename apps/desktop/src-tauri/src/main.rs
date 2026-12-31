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

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// 系统托盘：左键显示主窗口，右键菜单 显示主窗口 / 退出。
fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let show = tauri::menu::MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
    let quit = tauri::menu::MenuItem::with_id(app, "quit", "退出 cloudBox", true, None::<&str>)?;
    let menu = tauri::menu::Menu::with_items(app, &[&show, &quit])?;
    let mut builder = tauri::tray::TrayIconBuilder::with_id("cloudbox-tray")
        .tooltip("cloudBox")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_main_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                button_state: tauri::tray::MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// 关闭按钮 / 最小化按钮改为隐藏到系统托盘，同步继续在后台运行。
fn setup_window_behaviour(app: &tauri::App) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window("main") {
        let w = window.clone();
        window.on_window_event(move |event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = w.hide();
            }
            tauri::WindowEvent::Resized(_) if w.is_minimized().unwrap_or(false) => {
                let _ = w.unminimize();
                let _ = w.hide();
            }
            _ => {}
        });
    }
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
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
            setup_tray(app)?;
            setup_window_behaviour(app)?;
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
            commands::autostart_get,
            commands::autostart_set,
        ])
        .run(tauri::generate_context!())
        .expect("运行 cloudBox 失败");
}
