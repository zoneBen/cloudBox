//! 服务器配置加载：`config.toml` + `CLOUDBOX_HOME` 目录布局解析。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FileConfig {
    pub server: ServerSection,
    pub quota: QuotaSection,
    pub exec: ExecSection,
    pub logging: LoggingSection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerSection {
    pub bind: String,
    pub api_token: String,
}

impl Default for ServerSection {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8787".to_string(),
            api_token: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct QuotaSection {
    /// 留空表示使用系统本地时区
    pub timezone: String,
    pub reset_hour: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExecSection {
    pub max_workers: u32,
    pub retry_max: u32,
}

impl Default for ExecSection {
    fn default() -> Self {
        Self {
            max_workers: 8,
            retry_max: 3,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingSection {
    pub level: String,
    pub retention_days: u32,
}

impl Default for LoggingSection {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
            retention_days: 14,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedConfig {
    pub home: PathBuf,
    pub config_path: Option<PathBuf>,
    pub data_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub config: FileConfig,
}

pub fn env_home() -> Option<PathBuf> {
    std::env::var_os("CLOUDBOX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// 按优先级查找配置文件：
/// `--config` > `$CLOUDBOX_HOME/config/config.toml` > `/opt/apps/cloudbox/config/config.toml`
/// > `<exe_dir>/../config/config.toml`。
pub fn find_config_path(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    if let Some(home) = env_home() {
        let p = home.join("config").join("config.toml");
        if p.exists() {
            return Some(p);
        }
    }
    let default = PathBuf::from("/opt/apps/cloudbox/config/config.toml");
    if default.exists() {
        return Some(default);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("..").join("config").join("config.toml");
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

/// 解析根目录：`CLOUDBOX_HOME` > 配置文件所在 `config/` 的上级 > `/opt/apps/cloudbox`（存在时）> 当前目录 `cloudbox-home`。
pub fn resolve_home(config_path: Option<&Path>) -> PathBuf {
    if let Some(h) = env_home() {
        return h;
    }
    if let Some(p) = config_path {
        if let Some(parent) = p.parent() {
            if parent.file_name().and_then(|s| s.to_str()) == Some("config") {
                if let Some(root) = parent.parent() {
                    return root.to_path_buf();
                }
            }
        }
        if let Some(parent) = p.parent() {
            return parent.to_path_buf();
        }
    }
    let opt = PathBuf::from("/opt/apps/cloudbox");
    if opt.exists() {
        return opt;
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("cloudbox-home")
}

pub fn parse_config_str(content: &str) -> Result<FileConfig, String> {
    toml::from_str::<FileConfig>(content).map_err(|e| format!("解析 config.toml 失败: {e}"))
}

pub fn load(explicit: Option<&Path>) -> Result<ResolvedConfig, String> {
    let config_path = find_config_path(explicit);
    let config = match &config_path {
        Some(p) if p.exists() => {
            let content = std::fs::read_to_string(p)
                .map_err(|e| format!("读取配置文件 {} 失败: {e}", p.display()))?;
            parse_config_str(&content)?
        }
        Some(p) if explicit.is_some() => {
            return Err(format!("指定的配置文件不存在: {}", p.display()));
        }
        _ => FileConfig::default(),
    };
    let home = resolve_home(config_path.as_deref());
    let data_dir = home.join("data");
    let logs_dir = home.join("logs");
    Ok(ResolvedConfig {
        home,
        config_path,
        data_dir,
        logs_dir,
        config,
    })
}

/// 解析监听地址并执行安全校验：绑定非回环地址时必须配置 `api_token`。
pub fn validate_bind(bind: &str, api_token: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = bind
        .parse()
        .map_err(|e| format!("无效的监听地址 {bind:?}: {e}"))?;
    if !addr.ip().is_loopback() && api_token.trim().is_empty() {
        return Err(format!(
            "监听非回环地址 {addr} 时必须配置 server.api_token，否则拒绝启动"
        ));
    }
    Ok(addr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_defaults_and_overrides() {
        let cfg = parse_config_str("").unwrap();
        assert_eq!(cfg.server.bind, "127.0.0.1:8787");
        assert_eq!(cfg.exec.max_workers, 8);
        let cfg = parse_config_str(
            r#"
[server]
bind = "0.0.0.0:9000"
api_token = "secret"
[quota]
timezone = "Asia/Shanghai"
reset_hour = 4
[exec]
max_workers = 4
retry_max = 2
[logging]
level = "debug"
"#,
        )
        .unwrap();
        assert_eq!(cfg.server.bind, "0.0.0.0:9000");
        assert_eq!(cfg.server.api_token, "secret");
        assert_eq!(cfg.quota.timezone, "Asia/Shanghai");
        assert_eq!(cfg.quota.reset_hour, 4);
        assert_eq!(cfg.exec.max_workers, 4);
        assert_eq!(cfg.exec.retry_max, 2);
        assert_eq!(cfg.logging.level, "debug");
        assert_eq!(cfg.logging.retention_days, 14);
    }

    #[test]
    fn invalid_toml_rejected() {
        assert!(parse_config_str("[server\nbind=").is_err());
    }

    #[test]
    fn non_loopback_requires_token() {
        assert!(validate_bind("0.0.0.0:8787", "").is_err());
        assert!(validate_bind("0.0.0.0:8787", "tok").is_ok());
        assert!(validate_bind("127.0.0.1:8787", "").is_ok());
        assert!(validate_bind("not-an-addr", "tok").is_err());
        let err = validate_bind("192.168.1.5:8787", "  ").unwrap_err();
        assert!(err.contains("api_token"));
    }

    #[test]
    fn home_resolution_uses_config_parent() {
        let cfg = std::env::temp_dir().join("cb-home-test/config/config.toml");
        let home = resolve_home(Some(&cfg));
        // 环境变量存在时以环境变量为准（CI 可能设置）
        if env_home().is_none() {
            assert!(home.ends_with("cb-home-test"));
        }
    }
}
