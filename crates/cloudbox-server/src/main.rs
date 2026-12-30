//! cloudbox-server：Linux 无头服务（axum HTTP API + SSE + 内嵌 Web 前端）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Parser;
use cloudbox_core::clock::SystemClock;
use cloudbox_core::domain::SettingsPatch;
use cloudbox_core::proto_factory::RealRemoteFactory;
use cloudbox_core::service::{AppService, ServiceConfig};
use cloudbox_server::{app, config};

#[derive(Parser, Debug)]
#[command(
    name = "cloudbox-server",
    version,
    about = "cloudBox 文件同步服务端（Web 管理）"
)]
struct Args {
    /// 配置文件路径（config.toml）
    #[arg(long)]
    config: Option<PathBuf>,
    /// 覆盖监听地址（如 127.0.0.1:8787）
    #[arg(long)]
    bind: Option<String>,
}

fn init_tracing(
    level: &str,
    logs_dir: &Path,
) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::prelude::*;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(level.to_string()));
    let stdout_layer = tracing_subscriber::fmt::layer().with_target(false);
    if std::fs::create_dir_all(logs_dir).is_ok() {
        let (nb, guard) = tracing_appender::non_blocking(tracing_appender::rolling::daily(
            logs_dir,
            "cloudbox.log",
        ));
        let file_layer = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_target(false)
            .with_writer(nb);
        let _ = tracing_subscriber::registry()
            .with(filter)
            .with(stdout_layer)
            .with(file_layer)
            .try_init();
        Some(guard)
    } else {
        let _ = tracing_subscriber::registry()
            .with(filter)
            .with(stdout_layer)
            .try_init();
        None
    }
}

fn seed_settings(svc: &AppService, cfg: &config::FileConfig) {
    let mut patch = SettingsPatch::default();
    if !cfg.quota.timezone.trim().is_empty()
        && matches!(svc.store.get_setting("quota.timezone"), Ok(None))
    {
        patch.quota_timezone = Some(cfg.quota.timezone.clone());
    }
    if cfg.quota.reset_hour != 0 && matches!(svc.store.get_setting("quota.reset_hour"), Ok(None)) {
        patch.quota_reset_hour = Some(cfg.quota.reset_hour);
    }
    if patch.quota_timezone.is_some() || patch.quota_reset_hour.is_some() {
        if let Err(e) = svc.settings_update(patch) {
            tracing::warn!(error = %e, "应用 config.toml 中的配额默认设置失败");
        }
    }
}

async fn run() -> Result<(), String> {
    let args = Args::parse();
    let resolved = config::load(args.config.as_deref())?;
    let _guard = init_tracing(&resolved.config.logging.level, &resolved.logs_dir);
    if let Some(p) = &resolved.config_path {
        tracing::info!(config = %p.display(), "使用配置文件");
    }

    let bind = args
        .bind
        .clone()
        .unwrap_or_else(|| resolved.config.server.bind.clone());
    let token = resolved.config.server.api_token.trim().to_string();
    let addr = config::validate_bind(&bind, &token)?;

    std::fs::create_dir_all(&resolved.data_dir)
        .map_err(|e| format!("创建数据目录 {} 失败: {e}", resolved.data_dir.display()))?;

    let svc = AppService::open(ServiceConfig {
        data_dir: resolved.data_dir.clone(),
        clock: Arc::new(SystemClock),
        factory: Arc::new(RealRemoteFactory),
        master_key: None,
        server_bind: Some(addr.to_string()),
        api_token: if token.is_empty() {
            None
        } else {
            Some(token.clone())
        },
        auto_start_scheduler: true,
    })
    .await
    .map_err(|e| format!("初始化服务失败: {e}"))?;
    seed_settings(&svc, &resolved.config);

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("绑定 {addr} 失败: {e}"))?;
    tracing::info!(
        %addr,
        home = %resolved.home.display(),
        data_dir = %resolved.data_dir.display(),
        "cloudbox-server 已启动"
    );
    let router = app::build_router(svc, token);
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("收到退出信号，正在关闭");
        })
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("cloudbox-server 启动失败: {e}");
        std::process::exit(1);
    }
}
