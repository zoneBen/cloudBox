//! `AppService`：外壳唯一入口，编排账户、任务、运行、冲突、回收站、配额与设置。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{NaiveDate, NaiveTime, TimeZone};
use cloudbox_proto::paths::{RelPath, RemotePath};
use cloudbox_proto::traits::RemoteFs;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::clock::Clock;
use crate::domain::*;
use crate::dto::*;
use crate::engine::plan::Plan;
use crate::engine::scan::FilterSet;
use crate::engine::Engine;
use crate::error::{codes, CoreError, Result};
use crate::events::{Event, EventBus};
use crate::proto_factory::{default_port, RemoteFactory};
use crate::quota::QuotaManager;
use crate::secrets::{account_passphrase_ref, account_password_ref, SecretBox};
use crate::store::Store;
use crate::throttle::Throttle;
use crate::trash;
use crate::watcher::WatcherManager;

pub struct ServiceConfig {
    pub data_dir: PathBuf,
    pub clock: Arc<dyn Clock>,
    pub factory: Arc<dyn RemoteFactory>,
    /// 测试时可显式指定主密钥（32 字节）；为空则按 env/keyring/文件 加载
    pub master_key: Option<[u8; 32]>,
    pub server_bind: Option<String>,
    pub api_token: Option<String>,
    pub auto_start_scheduler: bool,
}

pub struct AppService {
    pub engine: Arc<Engine>,
    pub store: Arc<Store>,
    pub clock: Arc<dyn Clock>,
    pub quota: Arc<QuotaManager>,
    pub throttle: Arc<Throttle>,
    pub events: EventBus,
    pub secrets: Arc<SecretBox>,
    pub factory: Arc<dyn RemoteFactory>,
    pub settings: Arc<RwLock<RuntimeSettings>>,
    pub data_dir: PathBuf,
    pub server_bind: Option<String>,
    pub api_token: Option<String>,
    last_tick_day: Mutex<Option<String>>,
    watchers: WatcherManager,
}

const SETTING_TZ: &str = "quota.timezone";
const SETTING_RESET_HOUR: &str = "quota.reset_hour";
const SETTING_TRASH_DIR: &str = "trash.dir_name";
const SETTING_PART_DIR: &str = "part.dir_name";
const SETTING_MAX_WORKERS: &str = "exec.max_workers";
const SETTING_RETRY_MAX: &str = "exec.retry_max";
const SETTING_LOG_LEVEL: &str = "logging.level";
const SETTING_RETENTION_DEFAULT: &str = "trash.retention_days_default";

fn str_setting(store: &Store, key: &str) -> Option<String> {
    store
        .get_setting(key)
        .ok()
        .flatten()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
}

fn i64_setting(store: &Store, key: &str) -> Option<i64> {
    store
        .get_setting(key)
        .ok()
        .flatten()
        .and_then(|v| v.as_i64())
}

fn load_runtime_settings(store: &Store, data_dir: &Path) -> RuntimeSettings {
    let mut s = RuntimeSettings::defaults(data_dir.to_path_buf());
    if let Some(v) = str_setting(store, SETTING_TZ) {
        s.quota_timezone = v;
    }
    if let Some(v) = i64_setting(store, SETTING_RESET_HOUR) {
        s.quota_reset_hour = v.clamp(0, 23) as u32;
    }
    if let Some(v) = str_setting(store, SETTING_TRASH_DIR) {
        if valid_dir_name(&v) {
            s.trash_dir_name = v;
        }
    }
    if let Some(v) = str_setting(store, SETTING_PART_DIR) {
        if valid_dir_name(&v) {
            s.part_dir_name = v;
        }
    }
    if let Some(v) = i64_setting(store, SETTING_MAX_WORKERS) {
        s.max_workers = v.clamp(1, 64) as u32;
    }
    if let Some(v) = i64_setting(store, SETTING_RETRY_MAX) {
        s.retry_max = v.clamp(0, 10) as u32;
    }
    if let Some(v) = str_setting(store, SETTING_LOG_LEVEL) {
        s.log_level = v;
    }
    if let Some(v) = i64_setting(store, SETTING_RETENTION_DEFAULT) {
        s.trash_retention_days_default = v.max(1);
    }
    s
}

fn valid_dir_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && name.len() <= 128
}

fn validate_dir_name(name: &str) -> Result<()> {
    if !valid_dir_name(name) {
        return Err(CoreError::validation(format!("目录名非法: {name:?}")));
    }
    Ok(())
}

fn normalize_root(raw: &str) -> Result<String> {
    let t = raw.trim();
    let rp = if t.is_empty() { "/" } else { t };
    let p = RemotePath::new(rp).map_err(|e| CoreError::validation(format!("根路径非法: {e}")))?;
    Ok(p.as_str().to_string())
}

/// 规范化任务远端相对路径：空或 `/` → ""，否则以 `/` 开头。
fn normalize_task_remote(raw: &str) -> Result<String> {
    let t = raw.trim();
    if t.is_empty() || t == "/" {
        return Ok(String::new());
    }
    let p = RemotePath::new(t).map_err(|e| CoreError::validation(format!("远端路径非法: {e}")))?;
    if p.is_root() {
        Ok(String::new())
    } else {
        Ok(p.as_str().to_string())
    }
}

fn remote_full(task: &SyncTask, rel: &RelPath) -> RemotePath {
    let base = if task.remote_path.trim().is_empty() || task.remote_path.trim() == "/" {
        RemotePath::root()
    } else {
        RemotePath::new(task.remote_path.trim()).unwrap_or_else(|_| RemotePath::root())
    };
    base.join_rel(rel)
}

fn local_overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn remote_prefix_overlap(a: &str, b: &str) -> bool {
    let norm = |s: &str| -> String {
        let t = s.trim();
        if t.is_empty() || t == "/" {
            "/".to_string()
        } else {
            format!("/{}", t.trim_matches('/'))
        }
    };
    let (a, b) = (norm(a), norm(b));
    if a == "/" || b == "/" {
        return true;
    }
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

fn file_mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn renamed_rel(rel: &RelPath, ts: &str) -> Result<RelPath> {
    let new_name = trash::restored_file_name(rel.file_name(), ts);
    match rel.parent() {
        Some(parent) => parent
            .join(&new_name)
            .map_err(|e| CoreError::validation(format!("恢复文件名非法: {e}"))),
        None => RelPath::new(&new_name)
            .map_err(|e| CoreError::validation(format!("恢复文件名非法: {e}"))),
    }
}

fn daily_due_ms(now_ms: i64, hhmm: &str, tz: chrono_tz::Tz) -> Option<i64> {
    let time = NaiveTime::parse_from_str(hhmm.trim(), "%H:%M").ok()?;
    let utc = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(now_ms)?;
    let local_date: NaiveDate = utc.with_timezone(&tz).date_naive();
    let dt = local_date.and_time(time);
    match tz.from_local_datetime(&dt) {
        chrono::LocalResult::Single(t) => Some(t.timestamp_millis()),
        chrono::LocalResult::Ambiguous(t, _) => Some(t.timestamp_millis()),
        chrono::LocalResult::None => {
            // DST 跳过的时刻：向后推 1 小时
            let dt2 = dt + chrono::Duration::hours(1);
            tz.from_local_datetime(&dt2)
                .earliest()
                .map(|t| t.timestamp_millis())
        }
    }
}

impl AppService {
    pub async fn open(cfg: ServiceConfig) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&cfg.data_dir)?;
        let store = Arc::new(Store::open(&cfg.data_dir.join("cloudbox.db"))?);
        let rt = load_runtime_settings(&store, &cfg.data_dir);
        let quota = Arc::new(QuotaManager::new(
            store.clone(),
            cfg.clock.clone(),
            &rt.quota_timezone,
            rt.quota_reset_hour,
        ));
        let throttle = Arc::new(Throttle::new(store.clone()));
        let secrets = match cfg.master_key {
            Some(k) => Arc::new(SecretBox::new(store.clone(), k, cfg.clock.clone())),
            None => Arc::new(SecretBox::load_or_create(
                store.clone(),
                &cfg.data_dir,
                cfg.clock.clone(),
            )?),
        };
        let events = EventBus::new();
        let settings = Arc::new(RwLock::new(rt));
        let engine = Engine::new(
            store.clone(),
            cfg.clock.clone(),
            quota.clone(),
            throttle.clone(),
            events.clone(),
            secrets.clone(),
            cfg.factory.clone(),
            settings.clone(),
        );
        let stale = store.mark_stale_runs_paused()?;
        if stale > 0 {
            tracing::info!(count = stale, "已将遗留的活动运行标记为 paused_error");
        }
        let initial_day = quota.day_key();
        // 文件监听：线程回调 -> mpsc -> 异步分发到 handle_watch_event
        let (watch_tx, mut watch_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let watchers = WatcherManager::new(Arc::new(move |task_id: String| {
            let _ = watch_tx.send(task_id);
        }));
        let svc = Arc::new(Self {
            engine,
            store,
            clock: cfg.clock,
            quota,
            throttle,
            events,
            secrets,
            factory: cfg.factory,
            settings,
            data_dir: cfg.data_dir,
            server_bind: cfg.server_bind,
            api_token: cfg.api_token,
            last_tick_day: Mutex::new(Some(initial_day)),
            watchers,
        });
        if cfg.auto_start_scheduler {
            let weak = Arc::downgrade(&svc);
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(30));
                interval.tick().await;
                loop {
                    interval.tick().await;
                    if let Some(s) = weak.upgrade() {
                        s.scheduler_tick().await;
                    } else {
                        break;
                    }
                }
            });
        }
        {
            // 弱引用：AppService 释放后监听通道关闭，分发任务随之退出
            let weak = Arc::downgrade(&svc);
            tokio::spawn(async move {
                while let Some(id) = watch_rx.recv().await {
                    if let Some(s) = weak.upgrade() {
                        tokio::spawn(async move { s.handle_watch_event(id).await });
                    } else {
                        break;
                    }
                }
            });
        }
        svc.reconcile_watchers();
        Ok(svc)
    }

    /// 按当前任务与设置重建文件监听（仅启用且计划为“实时监听”的任务）。
    pub fn reconcile_watchers(&self) {
        let tasks = self.store.list_tasks().unwrap_or_default();
        let rt = self.settings.read().unwrap().clone();
        self.watchers
            .reconcile(&tasks, &rt.trash_dir_name, &rt.part_dir_name);
    }

    /// 接收文件监听触发：若任务空闲则立即发起一次 Run；若正在运行，等当前 Run 结束后补跑一次。
    async fn handle_watch_event(&self, task_id: String) {
        loop {
            let Ok(Some(task)) = self.store.get_task(&task_id) else {
                return;
            };
            if !task.enabled || !matches!(task.schedule, Schedule::Watch) {
                return;
            }
            match self.store.find_unfinished_run(&task.id) {
                Ok(Some(run)) if run.state.is_active() => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    continue;
                }
                // 暂停中的 Run（配额/确认删除等）不自动追加触发，等待用户处理
                Ok(Some(_)) => return,
                _ => {}
            }
            match self.engine.start_task(&task, Trigger::Watch).await {
                Ok(_) => return,
                Err(e) if e.is(codes::TASK_BUSY) => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
                Err(e) => {
                    tracing::debug!(task_id = %task.id, error = %e, "文件监听触发的同步未能启动");
                    return;
                }
            }
        }
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    async fn remote_for_account(&self, account: &Account) -> Result<Arc<dyn RemoteFs>> {
        let pw = self.secrets.get(&account_password_ref(&account.id))?;
        let pp = self.secrets.get(&account_passphrase_ref(&account.id))?;
        let rt = self.settings.read().unwrap().clone();
        self.factory.build(account, pw, pp, &rt.data_dir).await
    }

    fn require_account(&self, id: &str) -> Result<Account> {
        self.store
            .get_account(id)?
            .ok_or_else(|| CoreError::not_found("account", id))
    }

    fn require_task(&self, id: &str) -> Result<SyncTask> {
        self.store
            .get_task(id)?
            .ok_or_else(|| CoreError::not_found("task", id))
    }

    fn account_dto(&self, acc: &Account) -> Result<AccountDto> {
        let has_pw = self.secrets.has(&account_password_ref(&acc.id))?;
        let has_pp = self.secrets.has(&account_passphrase_ref(&acc.id))?;
        Ok(AccountDto::from_domain(acc, has_pw, has_pp))
    }

    // ------------------------------------------------------------------
    // 账户
    // ------------------------------------------------------------------

    pub fn accounts_list(&self) -> Result<Vec<AccountDto>> {
        let mut out = Vec::new();
        for acc in self.store.list_accounts()? {
            out.push(self.account_dto(&acc)?);
        }
        Ok(out)
    }

    pub fn account_get(&self, id: &str) -> Result<AccountDto> {
        let acc = self.require_account(id)?;
        self.account_dto(&acc)
    }

    pub async fn account_create(&self, input: AccountInput) -> Result<AccountDto> {
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err(CoreError::validation("账户名称不能为空"));
        }
        if input.host.trim().is_empty() {
            return Err(CoreError::validation("主机不能为空"));
        }
        if input.username.trim().is_empty() {
            return Err(CoreError::validation("用户名不能为空"));
        }
        if self.store.find_account_by_name(&name)?.is_some() {
            return Err(CoreError::new(codes::ACCOUNT_NAME_EXISTS, "账户名称已存在"));
        }
        let root_path = normalize_root(input.root_path.as_deref().unwrap_or("/"))?;
        let options = input.options.unwrap_or_default();
        let port = if input.port == 0 {
            default_port(input.protocol, options.ftp.tls != "implicit")
        } else {
            input.port
        };
        let now = self.now();
        let acc = Account {
            id: Uuid::now_v7().to_string(),
            name,
            protocol: input.protocol,
            host: input.host.trim().to_string(),
            port,
            username: input.username.trim().to_string(),
            root_path,
            options,
            enabled: input.enabled.unwrap_or(true),
            created_at: now,
            updated_at: now,
        };
        self.store.insert_account(&acc)?;
        if let Some(pw) = input.password.filter(|p| !p.is_empty()) {
            self.secrets.put(&account_password_ref(&acc.id), &pw)?;
        }
        if let Some(pp) = input.key_passphrase.filter(|p| !p.is_empty()) {
            self.secrets.put(&account_passphrase_ref(&acc.id), &pp)?;
        }
        self.account_dto(&acc)
    }

    pub async fn account_update(&self, id: &str, input: AccountUpdate) -> Result<AccountDto> {
        let mut acc = self.require_account(id)?;
        if let Some(name) = input.name {
            let name = name.trim().to_string();
            if name.is_empty() {
                return Err(CoreError::validation("账户名称不能为空"));
            }
            if name != acc.name {
                if let Some(other) = self.store.find_account_by_name(&name)? {
                    if other.id != acc.id {
                        return Err(CoreError::new(codes::ACCOUNT_NAME_EXISTS, "账户名称已存在"));
                    }
                }
            }
            acc.name = name;
        }
        if let Some(p) = input.protocol {
            acc.protocol = p;
        }
        if let Some(h) = input.host {
            if h.trim().is_empty() {
                return Err(CoreError::validation("主机不能为空"));
            }
            acc.host = h.trim().to_string();
        }
        if let Some(p) = input.port {
            acc.port = if p == 0 {
                default_port(acc.protocol, acc.options.ftp.tls != "implicit")
            } else {
                p
            };
        }
        if let Some(u) = input.username {
            if u.trim().is_empty() {
                return Err(CoreError::validation("用户名不能为空"));
            }
            acc.username = u.trim().to_string();
        }
        if let Some(r) = input.root_path {
            acc.root_path = normalize_root(&r)?;
        }
        if let Some(o) = input.options {
            acc.options = o;
        }
        if let Some(e) = input.enabled {
            acc.enabled = e;
        }
        if let Some(pw) = input.password {
            if !pw.is_empty() {
                self.secrets.put(&account_password_ref(&acc.id), &pw)?;
            }
        }
        if let Some(pp) = input.key_passphrase {
            if !pp.is_empty() {
                self.secrets.put(&account_passphrase_ref(&acc.id), &pp)?;
            }
        }
        acc.updated_at = self.now();
        self.store.update_account(&acc)?;
        self.account_dto(&acc)
    }

    pub fn account_delete(&self, id: &str) -> Result<()> {
        let acc = self.require_account(id)?;
        if self.store.count_tasks_for_account(&acc.id)? > 0 {
            return Err(CoreError::new(
                codes::ACCOUNT_IN_USE,
                "账户仍被同步任务引用，请先删除或修改相关任务",
            ));
        }
        self.store.delete_account(&acc.id)?;
        let _ = self.secrets.delete(&account_password_ref(&acc.id));
        let _ = self.secrets.delete(&account_passphrase_ref(&acc.id));
        Ok(())
    }

    pub async fn account_test(&self, id: &str) -> Result<ProbeResult> {
        let acc = self.require_account(id)?;
        let remote = self.remote_for_account(&acc).await?;
        let info = remote.probe().await?;
        Ok(ProbeResult {
            server: info.server,
            root_exists: info.root_exists,
            capabilities: info.capabilities,
        })
    }

    // ------------------------------------------------------------------
    // 任务
    // ------------------------------------------------------------------

    fn task_dto(&self, t: &SyncTask) -> TaskDto {
        let account_name = self
            .store
            .get_account(&t.account_id)
            .ok()
            .flatten()
            .map(|a| a.name);
        TaskDto::from_domain(t, account_name)
    }

    fn validate_task(&self, t: &SyncTask, exclude_id: Option<&str>) -> Result<()> {
        if t.name.trim().is_empty() {
            return Err(CoreError::validation("任务名称不能为空"));
        }
        if t.local_path.trim().is_empty() {
            return Err(CoreError::validation("本地路径不能为空"));
        }
        let lp = Path::new(t.local_path.trim());
        if lp.parent().is_none() {
            return Err(CoreError::validation("本地路径不能是文件系统根目录"));
        }
        if t.trash_retention_days < 1 {
            return Err(CoreError::validation("回收站保留天数必须 >= 1"));
        }
        if t.max_delete_ratio < 0.0 || t.max_delete_ratio > 1.0 {
            return Err(CoreError::validation("删除比例阈值必须在 0~1 之间"));
        }
        FilterSet::new(&t.filters)?;
        if let Some(other) = self.store.find_task_by_name(&t.name)? {
            if Some(other.id.as_str()) != exclude_id && other.id != t.id {
                return Err(CoreError::new(codes::TASK_NAME_EXISTS, "任务名称已存在"));
            }
        }
        // 路径重叠检查
        for other in self.store.list_tasks()? {
            if other.id == t.id || Some(other.id.as_str()) == exclude_id {
                continue;
            }
            if local_overlap(lp, Path::new(other.local_path.trim())) {
                return Err(CoreError::new(
                    codes::TASK_OVERLAP,
                    format!("本地路径与任务「{}」重叠", other.name),
                )
                .with_details(json!({ "task_id": other.id })));
            }
            if other.account_id == t.account_id
                && remote_prefix_overlap(&other.remote_path, &t.remote_path)
            {
                return Err(CoreError::new(
                    codes::TASK_OVERLAP,
                    format!("同账户下远端路径与任务「{}」重叠", other.name),
                )
                .with_details(json!({ "task_id": other.id })));
            }
        }
        Ok(())
    }

    pub fn tasks_list(&self) -> Result<Vec<TaskDto>> {
        Ok(self
            .store
            .list_tasks()?
            .into_iter()
            .map(|t| self.task_dto(&t))
            .collect())
    }

    pub fn task_get(&self, id: &str) -> Result<TaskDto> {
        Ok(self.task_dto(&self.require_task(id)?))
    }

    pub async fn task_create(&self, input: TaskInput) -> Result<TaskDto> {
        let account = self.require_account(&input.account_id)?;
        let _ = account;
        let remote_path = normalize_task_remote(input.remote_path.as_deref().unwrap_or(""))?;
        let local_path = input.local_path.trim().to_string();
        let lp = Path::new(&local_path);
        if !lp.exists() {
            std::fs::create_dir_all(lp)
                .map_err(|e| CoreError::validation(format!("创建本地目录失败: {e}")))?;
        }
        if !lp.is_dir() {
            return Err(CoreError::validation("本地路径不是目录"));
        }
        let now = self.now();
        let filters = input.filters.unwrap_or_default();
        let t = SyncTask {
            id: Uuid::now_v7().to_string(),
            name: input.name.trim().to_string(),
            account_id: input.account_id,
            local_path,
            remote_path,
            mode: input.mode.unwrap_or(SyncMode::TwoWay),
            conflict_policy: input.conflict_policy.unwrap_or(ConflictPolicy::KeepBoth),
            on_local_delete: input.on_local_delete.unwrap_or(DeletePolicy::Trash),
            on_remote_delete: input.on_remote_delete.unwrap_or(DeletePolicy::Trash),
            trash_retention_days: input.trash_retention_days.unwrap_or(30),
            trash_max_bytes: input.trash_max_bytes,
            filters,
            schedule: input.schedule.unwrap_or(Schedule::Manual),
            max_delete_ratio: input.max_delete_ratio.unwrap_or(0.2),
            max_delete_count: input.max_delete_count.unwrap_or(100),
            enabled: input.enabled.unwrap_or(true),
            created_at: now,
            updated_at: now,
        };
        self.validate_task(&t, None)?;
        validate_schedule(&t.schedule)?;
        self.store.insert_task(&t)?;
        self.reconcile_watchers();
        Ok(self.task_dto(&t))
    }

    pub async fn task_update(&self, id: &str, upd: TaskUpdate) -> Result<TaskDto> {
        let mut t = self.require_task(id)?;
        let busy = self.store.find_unfinished_run(&t.id)?.is_some();
        let normalized_remote = match &upd.remote_path {
            Some(r) => Some(normalize_task_remote(r)?),
            None => None,
        };
        let structural_changed = upd.account_id.as_ref().is_some_and(|v| v != &t.account_id)
            || upd
                .local_path
                .as_ref()
                .is_some_and(|v| v.trim() != t.local_path)
            || normalized_remote
                .as_ref()
                .is_some_and(|v| v != &t.remote_path)
            || upd.mode.is_some_and(|v| v != t.mode)
            || upd.conflict_policy.is_some_and(|v| v != t.conflict_policy)
            || upd.on_local_delete.is_some_and(|v| v != t.on_local_delete)
            || upd
                .on_remote_delete
                .is_some_and(|v| v != t.on_remote_delete)
            || upd.filters.is_some();
        if busy && structural_changed {
            return Err(CoreError::new(
                codes::TASK_BUSY,
                "任务存在未完成的运行，仅可修改启用状态、执行计划与回收站/删除保护参数",
            ));
        }
        let path_changed = upd.account_id.as_ref().is_some_and(|v| v != &t.account_id)
            || upd
                .local_path
                .as_ref()
                .is_some_and(|v| v.trim() != t.local_path)
            || normalized_remote
                .as_ref()
                .is_some_and(|v| v != &t.remote_path);
        if let Some(n) = upd.name {
            t.name = n.trim().to_string();
        }
        if let Some(a) = upd.account_id {
            self.require_account(&a)?;
            t.account_id = a;
        }
        if let Some(p) = upd.local_path {
            let p = p.trim().to_string();
            if Path::new(&p).parent().is_none() {
                return Err(CoreError::validation("本地路径不能是文件系统根目录"));
            }
            t.local_path = p;
        }
        if let Some(r) = normalized_remote {
            t.remote_path = r;
        }
        if let Some(m) = upd.mode {
            t.mode = m;
        }
        if let Some(c) = upd.conflict_policy {
            t.conflict_policy = c;
        }
        if let Some(d) = upd.on_local_delete {
            t.on_local_delete = d;
        }
        if let Some(d) = upd.on_remote_delete {
            t.on_remote_delete = d;
        }
        if let Some(d) = upd.trash_retention_days {
            t.trash_retention_days = d;
        }
        if let Some(b) = upd.trash_max_bytes {
            t.trash_max_bytes = if b <= 0 { None } else { Some(b) };
        }
        if let Some(f) = upd.filters {
            t.filters = f;
        }
        if let Some(s) = upd.schedule {
            validate_schedule(&s)?;
            t.schedule = s;
        }
        if let Some(r) = upd.max_delete_ratio {
            t.max_delete_ratio = r;
        }
        if let Some(c) = upd.max_delete_count {
            t.max_delete_count = c;
        }
        if let Some(e) = upd.enabled {
            t.enabled = e;
        }
        t.updated_at = self.now();
        self.validate_task(&t, Some(id))?;
        self.store.update_task(&t)?;
        if path_changed {
            self.store.delete_all_entries(&t.id)?;
            self.store.delete_task_checkpoints(&t.id)?;
        }
        self.reconcile_watchers();
        Ok(self.task_dto(&t))
    }

    pub fn task_delete(&self, id: &str) -> Result<()> {
        let task = self.require_task(id)?;
        if let Some(run) = self.store.find_unfinished_run(&task.id)? {
            if run.state.is_active() {
                return Err(CoreError::new(
                    codes::TASK_BUSY,
                    "任务正在运行，请先取消运行再删除",
                ));
            }
            // 暂停中的运行直接终止
            self.store
                .finish_run(&run.id, RunState::Cancelled, &run.stats, None, self.now())?;
        }
        self.store.delete_task(&task.id)?;
        self.reconcile_watchers();
        Ok(())
    }

    pub async fn task_scan(&self, id: &str) -> Result<ScanPreviewDto> {
        let task = self.require_task(id)?;
        let account = self.require_account(&task.account_id)?;
        let plan = self.engine.preview_plan(&task, &account).await?;
        Ok(preview_from_plan(&task, &plan))
    }

    pub async fn task_run(&self, id: &str) -> Result<RunDto> {
        let task = self.require_task(id)?;
        if !task.enabled {
            return Err(CoreError::validation("任务已停用，请先启用后再运行"));
        }
        let account = self.require_account(&task.account_id)?;
        if !account.enabled {
            return Err(CoreError::validation("账户已停用"));
        }
        let run = self.engine.start_task(&task, Trigger::Manual).await?;
        Ok(RunDto::from_domain(&run))
    }

    pub fn task_pause(&self, id: &str) -> Result<RunDto> {
        let task = self.require_task(id)?;
        let Some(run) = self.store.find_unfinished_run(&task.id)? else {
            return Err(CoreError::new(
                codes::TASK_NOT_PAUSED,
                "任务当前没有运行中的运行",
            ));
        };
        if !run.state.is_active() {
            return Err(CoreError::new(
                codes::TASK_NOT_PAUSED,
                "任务当前已处于暂停状态",
            ));
        }
        self.engine.request_pause(&run.id);
        Ok(RunDto::from_domain(&run))
    }

    pub async fn task_resume(&self, id: &str, opts: ResumeOpts) -> Result<RunDto> {
        let task = self.require_task(id)?;
        let Some(run) = self.store.find_unfinished_run(&task.id)? else {
            return Err(CoreError::new(
                codes::TASK_NOT_PAUSED,
                "任务当前没有可恢复的运行",
            ));
        };
        if !run.state.is_paused() {
            return Err(CoreError::new(
                codes::TASK_NOT_PAUSED,
                "任务当前没有暂停的运行",
            ));
        }
        let run = self
            .engine
            .resume_run(&run.id, opts.confirm_deletions)
            .await?;
        Ok(RunDto::from_domain(&run))
    }

    pub fn task_cancel(&self, id: &str) -> Result<RunDto> {
        let task = self.require_task(id)?;
        let Some(run) = self.store.find_unfinished_run(&task.id)? else {
            return Err(CoreError::new(
                codes::TASK_NOT_PAUSED,
                "任务当前没有运行中的运行",
            ));
        };
        if run.state.is_active() {
            self.engine.request_cancel(&run.id);
            Ok(RunDto::from_domain(&run))
        } else {
            self.store
                .finish_run(&run.id, RunState::Cancelled, &run.stats, None, self.now())?;
            let updated = self.store.get_run(&run.id)?.unwrap_or(run);
            self.events.publish(Event::TaskStateChanged {
                task_id: task.id.clone(),
                run_id: Some(updated.id.clone()),
                state: RunState::Cancelled.as_str().to_string(),
                reason: Value::Null,
            });
            Ok(RunDto::from_domain(&updated))
        }
    }

    pub fn task_status(&self, id: &str) -> Result<TaskStatusDto> {
        let task = self.require_task(id)?;
        let unfinished = self.store.find_unfinished_run(&task.id)?;
        let last_run = self.store.list_runs(&task.id, 1)?.into_iter().next();
        let show_run = unfinished.clone().or_else(|| last_run.clone());
        let mut progress = ProgressDto::default();
        if let Some(r) = &show_run {
            let actions = self.store.list_actions(&r.id)?;
            progress.total_actions = actions.len();
            for a in &actions {
                if matches!(
                    a.state,
                    ActionState::Done | ActionState::Skipped | ActionState::Failed
                ) {
                    progress.done_actions += 1;
                }
                if let Some(t) = a.bytes_total {
                    progress.bytes_total += t;
                }
                progress.bytes_done += a.bytes_done;
                if a.state == ActionState::Running && progress.current_rel_path.is_none() {
                    progress.current_rel_path = Some(a.rel_path.to_string());
                }
            }
        }
        let state = show_run
            .as_ref()
            .map(|r| r.state.as_str().to_string())
            .unwrap_or_else(|| "idle".to_string());
        Ok(TaskStatusDto {
            task_id: task.id.clone(),
            state,
            run: unfinished.map(|r| RunDto::from_domain(&r)),
            last_run: last_run.map(|r| RunDto::from_domain(&r)),
            progress,
        })
    }

    // ------------------------------------------------------------------
    // 运行
    // ------------------------------------------------------------------

    pub fn runs_list(&self, task_id: &str, limit: u32) -> Result<Vec<RunDto>> {
        self.require_task(task_id)?;
        Ok(self
            .store
            .list_runs(task_id, limit.clamp(1, 200))?
            .iter()
            .map(RunDto::from_domain)
            .collect())
    }

    pub fn run_get(&self, run_id: &str) -> Result<RunDto> {
        let run = self
            .store
            .get_run(run_id)?
            .ok_or_else(|| CoreError::not_found("run", run_id))?;
        Ok(RunDto::from_domain(&run))
    }

    pub fn run_actions(&self, run_id: &str) -> Result<Vec<ActionDto>> {
        let _ = self.run_get(run_id)?;
        Ok(self
            .store
            .list_actions(run_id)?
            .iter()
            .map(ActionDto::from_domain)
            .collect())
    }

    // ------------------------------------------------------------------
    // 冲突
    // ------------------------------------------------------------------

    pub fn conflicts_list(&self, task_id: Option<&str>) -> Result<Vec<ConflictDto>> {
        Ok(self
            .store
            .list_conflicts(task_id)?
            .iter()
            .map(ConflictDto::from_domain)
            .collect())
    }

    pub async fn conflict_resolve(
        &self,
        id: &str,
        resolution: ConflictResolution,
    ) -> Result<ConflictDto> {
        let conflict = self
            .store
            .get_conflict(id)?
            .ok_or_else(|| CoreError::not_found("conflict", id))?;
        if conflict.state != "open" {
            return Err(CoreError::validation("该冲突已解决"));
        }
        let task = self.require_task(&conflict.task_id)?;
        let account = self.require_account(&task.account_id)?;
        let remote = self.remote_for_account(&account).await?;
        let rel = &conflict.rel_path;
        let local_path = rel.to_local(Path::new(&task.local_path));
        let local_meta = std::fs::metadata(&local_path).ok();
        let remote_path = remote_full(&task, rel);
        let remote_meta = remote
            .stat(&remote_path)
            .await
            .ok()
            .flatten()
            .filter(|m| !m.is_dir());
        let now = self.now();
        match resolution {
            ConflictResolution::Local => {
                // 基线 remote 对齐当前远端 → 下次运行判定仅本地变化 → 上传覆盖远端
                let local_snap = match &local_meta {
                    Some(m) => SideSnap {
                        size: m.len(),
                        mtime_ms: file_mtime_ms(m),
                        etag: None,
                        hash: None,
                    },
                    None => SideSnap {
                        size: 0,
                        mtime_ms: 0,
                        etag: None,
                        hash: None,
                    },
                };
                let baseline_local = differing_snap(Some(local_snap));
                let baseline_remote = remote_meta.as_ref().map(|m| SideSnap {
                    size: m.size,
                    mtime_ms: m.mtime_ms,
                    etag: m.etag.clone(),
                    hash: None,
                });
                let entry = SyncEntry {
                    task_id: task.id.clone(),
                    rel_path: rel.clone(),
                    kind: EntryKind::File,
                    local: Some(baseline_local),
                    remote: baseline_remote,
                    last_synced_at: now,
                    tombstone: None,
                };
                self.store.upsert_entry(&entry)?;
            }
            ConflictResolution::Remote => {
                let remote_snap = remote_meta.as_ref().map(|m| SideSnap {
                    size: m.size,
                    mtime_ms: m.mtime_ms,
                    etag: m.etag.clone(),
                    hash: None,
                });
                let baseline_remote = differing_snap(remote_snap);
                let baseline_local = local_meta.as_ref().map(|m| SideSnap {
                    size: m.len(),
                    mtime_ms: file_mtime_ms(m),
                    etag: None,
                    hash: None,
                });
                let entry = SyncEntry {
                    task_id: task.id.clone(),
                    rel_path: rel.clone(),
                    kind: EntryKind::File,
                    local: baseline_local,
                    remote: Some(baseline_remote),
                    last_synced_at: now,
                    tombstone: None,
                };
                self.store.upsert_entry(&entry)?;
            }
            ConflictResolution::KeepBoth => {
                if local_meta.is_some() {
                    let ts = trash::format_ts_compact(now);
                    let conflict_rel = rel.conflict_name("local", &ts)?;
                    let dest = conflict_rel.to_local(Path::new(&task.local_path));
                    std::fs::rename(&local_path, &dest).map_err(|e| {
                        CoreError::new(codes::IO, format!("重命名本地文件为冲突副本失败: {e}"))
                    })?;
                }
                self.store.delete_entry(&task.id, rel)?;
            }
        }
        self.store
            .resolve_conflict_row(&conflict.id, resolution.as_str(), now)?;
        let updated = self
            .store
            .get_conflict(&conflict.id)?
            .ok_or_else(|| CoreError::not_found("conflict", id))?;
        Ok(ConflictDto::from_domain(&updated))
    }

    // ------------------------------------------------------------------
    // 回收站
    // ------------------------------------------------------------------

    pub fn trash_list(
        &self,
        task_id: Option<&str>,
        side: Option<TrashSide>,
        state: Option<&str>,
    ) -> Result<Vec<TrashEntryDto>> {
        let mut retention: HashMap<String, i64> = HashMap::new();
        for t in self.store.list_tasks()? {
            retention.insert(t.id.clone(), t.trash_retention_days);
        }
        Ok(self
            .store
            .list_trash(task_id, side, state)?
            .iter()
            .map(|e| {
                let days = retention.get(&e.task_id).copied().unwrap_or(30);
                TrashEntryDto::from_domain(e, days)
            })
            .collect())
    }

    pub async fn trash_restore(
        &self,
        id: &str,
        on_conflict: RestoreConflict,
    ) -> Result<RestoreResultDto> {
        let entry = self
            .store
            .get_trash_entry(id)?
            .ok_or_else(|| CoreError::not_found("trash", id))?;
        if entry.state != "present" {
            return Err(CoreError::validation("该回收站条目已恢复或已彻底删除"));
        }
        let task = self.require_task(&entry.task_id)?;
        let rt = self.settings.read().unwrap().clone();
        let now = self.now();
        let ts = trash::format_ts_compact(now);
        let mut restored_rel = entry.original_rel_path.clone();
        let restored_path_display;

        match entry.side {
            TrashSide::Local => {
                let root = Path::new(&task.local_path);
                let src = trash::local_trash_path(
                    root,
                    &rt.trash_dir_name,
                    &entry.trash_id,
                    &entry.original_rel_path,
                );
                if !src.exists() {
                    return Err(CoreError::new(
                        codes::TRASH_ITEM_MISSING,
                        "回收站中的文件已不存在",
                    ));
                }
                let mut dest = restored_rel.to_local(root);
                if std::fs::symlink_metadata(&dest).is_ok() {
                    match on_conflict {
                        RestoreConflict::Fail => {
                            return Err(CoreError::new(
                                codes::CONFLICT_PATH_OCCUPIED,
                                format!("恢复目标已存在: {restored_rel}"),
                            ));
                        }
                        RestoreConflict::Rename => {
                            restored_rel = renamed_rel(&restored_rel, &ts)?;
                            dest = restored_rel.to_local(root);
                        }
                        RestoreConflict::Overwrite => {
                            // 先把占位文件移入回收站
                            let occ_id = trash::new_trash_id(now);
                            let occ_meta = trash::trash_meta_json(
                                &occ_id,
                                &task.id,
                                TrashSide::Local,
                                TrashOrigin::Manual,
                                &restored_rel,
                                entry.kind,
                                entry.size_bytes.max(0) as u64,
                                now,
                            );
                            trash::trash_local(
                                root,
                                &restored_rel,
                                &rt.trash_dir_name,
                                &occ_id,
                                &occ_meta,
                            )?;
                            let occ_entry = TrashEntry {
                                id: Uuid::now_v7().to_string(),
                                task_id: task.id.clone(),
                                side: TrashSide::Local,
                                trash_id: occ_id,
                                original_rel_path: restored_rel.clone(),
                                kind: entry.kind,
                                origin: TrashOrigin::Manual,
                                size_bytes: entry.size_bytes.max(0),
                                sha256: None,
                                meta: occ_meta,
                                state: "present".to_string(),
                                deleted_at: now,
                                resolved_at: None,
                            };
                            self.store.insert_trash_entry(&occ_entry)?;
                        }
                    }
                }
                trash::restore_local_item(&src, &dest)?;
                restored_path_display = dest.to_string_lossy().to_string();
                // 清空容器
                let container = root.join(&rt.trash_dir_name).join(&entry.trash_id);
                if container.is_dir()
                    && std::fs::read_dir(&container)
                        .map(|mut d| d.next().is_none())
                        .unwrap_or(false)
                {
                    let _ = std::fs::remove_dir(&container);
                }
            }
            TrashSide::Remote => {
                let account = self.require_account(&task.account_id)?;
                let remote = self.remote_for_account(&account).await?;
                let base = remote_base(&task);
                let src = trash::remote_trash_path(
                    &base,
                    &rt.trash_dir_name,
                    &entry.trash_id,
                    &entry.original_rel_path,
                );
                if remote.stat(&src).await?.is_none() {
                    return Err(CoreError::new(
                        codes::TRASH_ITEM_MISSING,
                        "远端回收站中的文件已不存在",
                    ));
                }
                let mut dest = remote_full(&task, &restored_rel);
                if remote.stat(&dest).await?.is_some() {
                    match on_conflict {
                        RestoreConflict::Fail => {
                            return Err(CoreError::new(
                                codes::CONFLICT_PATH_OCCUPIED,
                                format!("恢复目标已存在: {restored_rel}"),
                            ));
                        }
                        RestoreConflict::Rename => {
                            restored_rel = renamed_rel(&restored_rel, &ts)?;
                            dest = remote_full(&task, &restored_rel);
                        }
                        RestoreConflict::Overwrite => {
                            let occ_id = trash::new_trash_id(now);
                            let occ_meta = trash::trash_meta_json(
                                &occ_id,
                                &task.id,
                                TrashSide::Remote,
                                TrashOrigin::Manual,
                                &restored_rel,
                                entry.kind,
                                entry.size_bytes.max(0) as u64,
                                now,
                            );
                            trash::trash_remote(
                                remote.as_ref(),
                                &base,
                                &restored_rel,
                                &rt.trash_dir_name,
                                &occ_id,
                                &occ_meta,
                            )
                            .await?;
                            let occ_entry = TrashEntry {
                                id: Uuid::now_v7().to_string(),
                                task_id: task.id.clone(),
                                side: TrashSide::Remote,
                                trash_id: occ_id,
                                original_rel_path: restored_rel.clone(),
                                kind: entry.kind,
                                origin: TrashOrigin::Manual,
                                size_bytes: entry.size_bytes.max(0),
                                sha256: None,
                                meta: occ_meta,
                                state: "present".to_string(),
                                deleted_at: now,
                                resolved_at: None,
                            };
                            self.store.insert_trash_entry(&occ_entry)?;
                        }
                    }
                }
                if let Some(parent) = dest.parent() {
                    remote.create_dir_all(&parent).await?;
                }
                remote.rename(&src, &dest, true).await?;
                // 清理回收站容器
                let container =
                    trash::remote_trash_container(&base, &rt.trash_dir_name, &entry.trash_id);
                let meta_file = container.join(".cloudbox-meta.json").ok();
                if let Some(m) = meta_file {
                    let _ = remote.delete_file(&m).await;
                }
                let _ = remote.delete_dir(&container).await;
                restored_path_display = format!("{}:{}", account.name, restored_rel);
            }
        }

        self.store
            .update_trash_state(&entry.id, "restored", Some(now))?;
        // 删除原路径基线：下次同步把恢复项当作新文件处理
        let _ = self.store.delete_entry(&task.id, &entry.original_rel_path);
        self.events.publish(Event::TrashUpdated {
            task_id: Some(task.id.clone()),
        });
        let updated = self
            .store
            .get_trash_entry(&entry.id)?
            .expect("刚更新的条目存在");
        Ok(RestoreResultDto {
            entry: TrashEntryDto::from_domain(&updated, task.trash_retention_days),
            restored_path: restored_path_display,
        })
    }

    pub async fn trash_purge(&self, id: &str) -> Result<()> {
        let entry = self
            .store
            .get_trash_entry(id)?
            .ok_or_else(|| CoreError::not_found("trash", id))?;
        if entry.state != "present" {
            return Err(CoreError::validation("该回收站条目已恢复或已彻底删除"));
        }
        let task = self.require_task(&entry.task_id)?;
        let rt = self.settings.read().unwrap().clone();
        match entry.side {
            TrashSide::Local => {
                let root = Path::new(&task.local_path);
                if root.exists() {
                    trash::purge_local_trash_item(
                        root,
                        &rt.trash_dir_name,
                        &entry.trash_id,
                        &entry.original_rel_path,
                    )?;
                }
            }
            TrashSide::Remote => {
                let account = self.require_account(&task.account_id)?;
                let remote = self.remote_for_account(&account).await?;
                let base = remote_base(&task);
                trash::purge_remote_trash_item(
                    remote.as_ref(),
                    &base,
                    &rt.trash_dir_name,
                    &entry.trash_id,
                    &entry.original_rel_path,
                    entry.kind,
                )
                .await?;
            }
        }
        self.store
            .update_trash_state(&entry.id, "purged", Some(self.now()))?;
        self.events.publish(Event::TrashUpdated {
            task_id: Some(task.id.clone()),
        });
        Ok(())
    }

    /// 清理过期 / 超容量的回收站条目（`task_id=None` 表示全部任务）。
    pub async fn trash_purge_expired(&self, task_id: Option<&str>) -> Result<PurgeSummaryDto> {
        let tasks: Vec<SyncTask> = match task_id {
            Some(id) => vec![self.require_task(id)?],
            None => self.store.list_tasks()?,
        };
        let rt = self.settings.read().unwrap().clone();
        let now = self.now();
        let mut summary = PurgeSummaryDto::default();
        for task in tasks {
            let entries = self.store.list_present_trash_for_task(&task.id)?;
            if entries.is_empty() {
                continue;
            }
            let cutoff = now - task.trash_retention_days.max(0) * 86_400_000;
            let mut selected: Vec<TrashEntry> = entries
                .iter()
                .filter(|e| e.deleted_at < cutoff)
                .cloned()
                .collect();
            if let Some(limit) = task.trash_max_bytes {
                if limit > 0 {
                    let total: i64 = entries.iter().map(|e| e.size_bytes.max(0)).sum();
                    if total > limit {
                        let target = limit * 8 / 10;
                        let mut remaining: i64 = total
                            - entries
                                .iter()
                                .filter(|e| e.deleted_at < cutoff)
                                .map(|e| e.size_bytes.max(0))
                                .sum::<i64>();
                        for e in &entries {
                            if remaining <= target {
                                break;
                            }
                            if e.deleted_at < cutoff {
                                continue;
                            }
                            selected.push(e.clone());
                            remaining -= e.size_bytes.max(0);
                        }
                    }
                }
            }
            if selected.is_empty() {
                continue;
            }
            // 仅在需要时建立远端连接
            let need_remote = selected.iter().any(|e| e.side == TrashSide::Remote);
            let remote: Option<Arc<dyn RemoteFs>> = if need_remote {
                let account = self.require_account(&task.account_id)?;
                self.remote_for_account(&account).await.ok()
            } else {
                None
            };
            let base = remote_base(&task);
            let root = Path::new(&task.local_path);
            for e in selected {
                let res = match e.side {
                    TrashSide::Local => {
                        if root.exists() {
                            trash::purge_local_trash_item(
                                root,
                                &rt.trash_dir_name,
                                &e.trash_id,
                                &e.original_rel_path,
                            )
                        } else {
                            Ok(())
                        }
                    }
                    TrashSide::Remote => match &remote {
                        Some(r) => {
                            trash::purge_remote_trash_item(
                                r.as_ref(),
                                &base,
                                &rt.trash_dir_name,
                                &e.trash_id,
                                &e.original_rel_path,
                                e.kind,
                            )
                            .await
                        }
                        None => {
                            tracing::warn!(task = %task.name, "无法连接远端，跳过远端回收站清理");
                            continue;
                        }
                    },
                };
                match res {
                    Ok(()) => {
                        self.store.update_trash_state(&e.id, "purged", Some(now))?;
                        summary.purged += 1;
                        summary.freed_bytes += e.size_bytes.max(0) as u64;
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, trash_id = %e.trash_id, "清理回收站条目失败");
                    }
                }
            }
        }
        if summary.purged > 0 {
            self.events.publish(Event::TrashUpdated {
                task_id: task_id.map(|s| s.to_string()),
            });
        }
        Ok(summary)
    }

    // ------------------------------------------------------------------
    // 配额与限速
    // ------------------------------------------------------------------

    pub fn quota_status(&self) -> Result<QuotaStatus> {
        self.quota.status()
    }

    pub fn quota_usage(
        &self,
        days: u32,
        scope: Option<(QuotaScope, String)>,
    ) -> Result<Vec<DailyUsage>> {
        self.quota.usage_history(days, scope)
    }

    pub fn quota_set_limit(&self, input: QuotaLimitInput) -> Result<()> {
        if input.scope_type == QuotaScope::Account
            && !input.scope_id.trim().is_empty()
            && self.store.get_account(&input.scope_id)?.is_none()
        {
            return Err(CoreError::not_found("account", &input.scope_id));
        }
        if input.scope_type == QuotaScope::Task
            && !input.scope_id.trim().is_empty()
            && self.store.get_task(&input.scope_id)?.is_none()
        {
            return Err(CoreError::not_found("task", &input.scope_id));
        }
        self.quota.set_limit(
            input.scope_type,
            &input.scope_id,
            input.daily_limit_bytes,
            input.upload_limit_bytes,
            input.download_limit_bytes,
        )
    }

    pub fn quota_adjust(&self, input: AdjustmentInput) -> Result<AdjustmentDto> {
        Ok(AdjustmentDto::from_domain(&self.quota.adjust(&input)?))
    }

    pub fn rate_limits_get(&self) -> Result<Vec<RateLimit>> {
        self.store.list_rate_limits()
    }

    pub fn rate_limits_set(&self, input: RateLimitInput) -> Result<()> {
        if input.scope_type == QuotaScope::Task {
            return Err(CoreError::validation(
                "带宽限速仅支持 global 与 account 维度",
            ));
        }
        if input.scope_type == QuotaScope::Global && !input.scope_id.is_empty() {
            return Err(CoreError::validation("global 维度的 scope_id 必须为空"));
        }
        if input.scope_type == QuotaScope::Account && input.scope_id.trim().is_empty() {
            return Err(CoreError::validation("account 维度必须指定 scope_id"));
        }
        self.store.set_rate_limit(&RateLimit {
            scope_type: input.scope_type,
            scope_id: input.scope_id,
            upload_bps: input.upload_bps.filter(|v| *v > 0),
            download_bps: input.download_bps.filter(|v| *v > 0),
        })?;
        self.throttle.reload();
        Ok(())
    }

    // ------------------------------------------------------------------
    // 设置
    // ------------------------------------------------------------------

    pub fn settings_get(&self) -> SettingsDto {
        let rt = self.settings.read().unwrap().clone();
        let tz_name = self.quota.tz_name();
        SettingsDto {
            quota_timezone: tz_name,
            quota_reset_hour: self.quota.reset_hour(),
            trash_dir_name: rt.trash_dir_name,
            part_dir_name: rt.part_dir_name,
            max_workers: rt.max_workers,
            retry_max: rt.retry_max,
            log_level: rt.log_level,
            data_dir: rt.data_dir.to_string_lossy().to_string(),
            trash_retention_days_default: rt.trash_retention_days_default,
            server_bind: self.server_bind.clone(),
            api_token: self.api_token.clone(),
        }
    }

    pub fn settings_update(&self, patch: SettingsPatch) -> Result<SettingsDto> {
        let now = self.now();
        let cur = self.settings.read().unwrap().clone();
        let mut next = cur.clone();
        if let Some(tz) = &patch.quota_timezone {
            let t = tz.trim();
            if !t.is_empty() && chrono_tz::Tz::from_str(t).is_err() {
                return Err(CoreError::validation(format!("无效的时区名: {t}")));
            }
            next.quota_timezone = t.to_string();
            self.store
                .set_setting(SETTING_TZ, &json!(next.quota_timezone), now)?;
        }
        if let Some(h) = patch.quota_reset_hour {
            if h > 23 {
                return Err(CoreError::validation("重置小时必须在 0~23 之间"));
            }
            next.quota_reset_hour = h;
            self.store.set_setting(SETTING_RESET_HOUR, &json!(h), now)?;
        }
        if let Some(d) = &patch.trash_dir_name {
            validate_dir_name(d)?;
            if patch.part_dir_name.as_deref() == Some(d.as_str()) || d == &cur.part_dir_name {
                return Err(CoreError::validation("回收站目录与临时文件目录不能同名"));
            }
            next.trash_dir_name = d.clone();
            self.store.set_setting(SETTING_TRASH_DIR, &json!(d), now)?;
        }
        if let Some(d) = &patch.part_dir_name {
            validate_dir_name(d)?;
            if d == &next.trash_dir_name {
                return Err(CoreError::validation("回收站目录与临时文件目录不能同名"));
            }
            next.part_dir_name = d.clone();
            self.store.set_setting(SETTING_PART_DIR, &json!(d), now)?;
        }
        if let Some(w) = patch.max_workers {
            if !(1..=64).contains(&w) {
                return Err(CoreError::validation("max_workers 必须在 1~64 之间"));
            }
            next.max_workers = w;
            self.store
                .set_setting(SETTING_MAX_WORKERS, &json!(w), now)?;
        }
        if let Some(r) = patch.retry_max {
            if r > 10 {
                return Err(CoreError::validation("retry_max 不能超过 10"));
            }
            next.retry_max = r;
            self.store.set_setting(SETTING_RETRY_MAX, &json!(r), now)?;
        }
        if let Some(l) = &patch.log_level {
            let l = l.trim().to_lowercase();
            if !matches!(l.as_str(), "trace" | "debug" | "info" | "warn" | "error") {
                return Err(CoreError::validation("日志级别非法"));
            }
            next.log_level = l.clone();
            self.store.set_setting(SETTING_LOG_LEVEL, &json!(l), now)?;
        }
        if let Some(d) = patch.trash_retention_days_default {
            if d < 1 {
                return Err(CoreError::validation("默认保留天数必须 >= 1"));
            }
            next.trash_retention_days_default = d;
            self.store
                .set_setting(SETTING_RETENTION_DEFAULT, &json!(d), now)?;
        }
        self.quota
            .reconfigure(&next.quota_timezone, next.quota_reset_hour);
        *self.settings.write().unwrap_or_else(|e| e.into_inner()) = next;
        self.reconcile_watchers();
        Ok(self.settings_get())
    }

    // ------------------------------------------------------------------
    // 调度
    // ------------------------------------------------------------------

    /// 调度 tick：日切恢复额度暂停的 Run、按计划触发任务、自动清理过期回收站。
    pub async fn scheduler_tick(self: &Arc<Self>) {
        let now = self.now();
        let cur_day = self.quota.day_key();
        let rollover = {
            let mut last = self.last_tick_day.lock().unwrap_or_else(|e| e.into_inner());
            match last.as_deref() {
                Some(prev) if prev != cur_day => {
                    *last = Some(cur_day.clone());
                    true
                }
                None => {
                    *last = Some(cur_day.clone());
                    false
                }
                _ => false,
            }
        };
        if rollover {
            // 日切：恢复 PausedQuota 且 auto_resume 的 Run
            if let Ok(runs) = self.store.list_runs_in_state(RunState::PausedQuota) {
                for run in runs {
                    if !run.auto_resume {
                        continue;
                    }
                    let Ok(Some(task)) = self.store.get_task(&run.task_id) else {
                        continue;
                    };
                    if !task.enabled {
                        continue;
                    }
                    let Ok(Some(acc)) = self.store.get_account(&task.account_id) else {
                        continue;
                    };
                    if !acc.enabled {
                        continue;
                    }
                    if let Err(e) = self.engine.resume_run(&run.id, false).await {
                        tracing::warn!(run_id = %run.id, error = %e, "日切自动恢复失败");
                    }
                }
            }
        }

        // 计划触发
        if let Ok(tasks) = self.store.list_tasks() {
            for task in tasks {
                if !task.enabled {
                    continue;
                }
                if matches!(self.store.find_unfinished_run(&task.id), Ok(Some(_))) {
                    continue;
                }
                let due = match &task.schedule {
                    Schedule::Manual => false,
                    Schedule::Interval { minutes } => {
                        if *minutes == 0 {
                            false
                        } else {
                            let last_started = self
                                .store
                                .list_runs(&task.id, 1)
                                .ok()
                                .and_then(|v| v.first().map(|r| r.started_at))
                                .unwrap_or(task.created_at);
                            now - last_started >= (*minutes as i64) * 60_000
                        }
                    }
                    // 实时监听由 WatcherManager 触发，不走轮询
                    Schedule::Watch => false,
                    Schedule::Daily { time } => match daily_due_ms(now, time, self.quota.tz()) {
                        Some(due_ms) => {
                            let started = self
                                .store
                                .list_runs(&task.id, 30)
                                .map(|runs| runs.iter().any(|r| r.started_at >= due_ms))
                                .unwrap_or(false);
                            !started
                        }
                        None => false,
                    },
                };
                if due {
                    if let Err(e) = self.engine.start_task(&task, Trigger::Schedule).await {
                        tracing::debug!(task = %task.name, error = %e, "计划触发跳过");
                    }
                }
            }
        }

        // 自动清理过期回收站（失败不影响调度）
        if let Err(e) = self.trash_purge_expired(None).await {
            tracing::warn!(error = %e, "自动清理回收站失败");
        }
    }
}

fn validate_schedule(s: &Schedule) -> Result<()> {
    match s {
        Schedule::Manual => Ok(()),
        Schedule::Interval { minutes } => {
            if *minutes == 0 {
                Err(CoreError::validation("间隔分钟数必须大于 0"))
            } else {
                Ok(())
            }
        }
        Schedule::Daily { time } => {
            let t = time.trim();
            if NaiveTime::parse_from_str(t, "%H:%M").is_err() {
                return Err(CoreError::validation("每日定时格式必须为 HH:MM"));
            }
            Ok(())
        }
        Schedule::Watch => Ok(()),
    }
}

fn remote_base(task: &SyncTask) -> RemotePath {
    let raw = task.remote_path.trim();
    if raw.is_empty() || raw == "/" {
        RemotePath::root()
    } else {
        RemotePath::new(raw).unwrap_or_else(|_| RemotePath::root())
    }
}

fn differing_snap(cur: Option<SideSnap>) -> SideSnap {
    match cur {
        Some(mut s) => {
            s.size = s.size.wrapping_add(1);
            s.mtime_ms = s.mtime_ms.saturating_sub(10_000);
            s.etag = None;
            s.hash = None;
            s
        }
        None => SideSnap {
            size: 1,
            mtime_ms: 0,
            etag: None,
            hash: None,
        },
    }
}

fn preview_from_plan(task: &SyncTask, plan: &Plan) -> ScanPreviewDto {
    let total = plan.actions.len();
    let delete_like = plan.delete_like_count();
    let requires_delete_confirmation = delete_like > 0
        && (delete_like as u32 > task.max_delete_count
            || (delete_like > 10
                && total > 0
                && (delete_like as f64 / total as f64) > task.max_delete_ratio));
    ScanPreviewDto {
        actions: plan
            .actions
            .iter()
            .map(|a| PlannedActionDto {
                rel_path: a.rel_path.to_string(),
                kind: a.kind,
                bytes_total: a.bytes_total,
                detail: a.detail.clone(),
            })
            .collect(),
        counts: plan.counts_json(),
        total,
        delete_like,
        requires_delete_confirmation,
    }
}
