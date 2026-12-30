//! 同步引擎：扫描 → 决策（计划）→ 执行，Run 状态机与崩溃恢复。

pub mod exec;
pub mod plan;
pub mod scan;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use cloudbox_proto::paths::{RelPath, RemotePath};
use cloudbox_proto::traits::RemoteFs;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::clock::Clock;
use crate::domain::*;
use crate::error::{codes, CoreError, Result};
use crate::events::{Event, EventBus};
use crate::proto_factory::RemoteFactory;
use crate::quota::QuotaManager;
use crate::secrets::{account_passphrase_ref, account_password_ref, SecretBox};
use crate::store::Store;
use crate::throttle::Throttle;

use exec::{ActionOutcome, RunCtx};
use plan::BaselineOpKind;
use scan::{scan_local, scan_remote, FilterSet};

const FLAG_NONE: u8 = 0;
const FLAG_PAUSE: u8 = 1;
const FLAG_CANCEL: u8 = 2;

/// 运行控制：暂停 / 取消标志（分块边界检查）。
pub struct Control {
    flag: AtomicU8,
}

impl Default for Control {
    fn default() -> Self {
        Self::new()
    }
}

impl Control {
    pub fn new() -> Self {
        Self {
            flag: AtomicU8::new(FLAG_NONE),
        }
    }
    pub fn pause(&self) {
        self.flag
            .compare_exchange(FLAG_NONE, FLAG_PAUSE, Ordering::SeqCst, Ordering::SeqCst)
            .ok();
    }
    pub fn cancel(&self) {
        self.flag.store(FLAG_CANCEL, Ordering::SeqCst);
    }
    pub fn is_paused(&self) -> bool {
        self.flag.load(Ordering::SeqCst) == FLAG_PAUSE
    }
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst) == FLAG_CANCEL
    }
}

pub struct Engine {
    pub(crate) store: Arc<Store>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) quota: Arc<QuotaManager>,
    pub(crate) throttle: Arc<Throttle>,
    pub(crate) events: EventBus,
    pub(crate) secrets: Arc<SecretBox>,
    pub(crate) factory: Arc<dyn RemoteFactory>,
    pub(crate) settings: Arc<RwLock<RuntimeSettings>>,
    controls: Mutex<HashMap<String, Arc<Control>>>,
}

fn base_remote_path(task: &SyncTask) -> Result<RemotePath> {
    let raw = task.remote_path.trim();
    if raw.is_empty() || raw == "/" {
        Ok(RemotePath::root())
    } else {
        RemotePath::new(raw).map_err(|e| CoreError::validation(format!("远端路径非法: {e}")))
    }
}

fn record_stats(stats: &mut RunStats, kind: ActionKind, bytes: u64) {
    match kind {
        ActionKind::Upload => {
            stats.upload += 1;
            stats.bytes_up += bytes;
        }
        ActionKind::Download => {
            stats.download += 1;
            stats.bytes_down += bytes;
        }
        ActionKind::DeleteLocal | ActionKind::DeleteRemote => stats.delete += 1,
        ActionKind::TrashLocal | ActionKind::TrashRemote => stats.trash += 1,
        ActionKind::MkdirLocal | ActionKind::MkdirRemote => stats.mkdir += 1,
        ActionKind::Conflict => stats.conflict += 1,
        ActionKind::Skip => stats.skip += 1,
    }
}

impl Engine {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<Store>,
        clock: Arc<dyn Clock>,
        quota: Arc<QuotaManager>,
        throttle: Arc<Throttle>,
        events: EventBus,
        secrets: Arc<SecretBox>,
        factory: Arc<dyn RemoteFactory>,
        settings: Arc<RwLock<RuntimeSettings>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            clock,
            quota,
            throttle,
            events,
            secrets,
            factory,
            settings,
            controls: Mutex::new(HashMap::new()),
        })
    }

    pub fn request_pause(&self, run_id: &str) -> bool {
        let map = self.controls.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = map.get(run_id) {
            c.pause();
            true
        } else {
            false
        }
    }

    pub fn request_cancel(&self, run_id: &str) -> bool {
        let map = self.controls.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = map.get(run_id) {
            c.cancel();
            true
        } else {
            false
        }
    }

    fn set_state(
        &self,
        run_id: &str,
        task_id: &str,
        state: RunState,
        reason: Option<&Value>,
        error: Option<&str>,
    ) -> Result<()> {
        self.store.set_run_state(run_id, state, reason, error)?;
        self.events.publish(Event::TaskStateChanged {
            task_id: task_id.to_string(),
            run_id: Some(run_id.to_string()),
            state: state.as_str().to_string(),
            reason: reason.cloned().unwrap_or(Value::Null),
        });
        Ok(())
    }

    fn finish_state(
        &self,
        run_id: &str,
        task_id: &str,
        state: RunState,
        stats: &RunStats,
        error: Option<&str>,
    ) -> Result<()> {
        self.store
            .finish_run(run_id, state, stats, error, self.clock.now_ms())?;
        self.events.publish(Event::TaskStateChanged {
            task_id: task_id.to_string(),
            run_id: Some(run_id.to_string()),
            state: state.as_str().to_string(),
            reason: Value::Null,
        });
        self.events.publish(Event::RunFinished {
            task_id: task_id.to_string(),
            run_id: run_id.to_string(),
            state: state.as_str().to_string(),
            stats: serde_json::to_value(stats).unwrap_or(Value::Null),
        });
        Ok(())
    }

    fn apply_baseline_ops(&self, task_id: &str, ops: &[plan::BaselineOp], now: i64) -> Result<()> {
        for op in ops {
            match &op.op {
                BaselineOpKind::Upsert {
                    local,
                    remote,
                    tombstone,
                } => {
                    let entry = SyncEntry {
                        task_id: task_id.to_string(),
                        rel_path: op.rel_path.clone(),
                        kind: op.kind,
                        local: local.clone(),
                        remote: remote.clone(),
                        last_synced_at: now,
                        tombstone: *tombstone,
                    };
                    self.store.upsert_entry(&entry)?;
                }
                BaselineOpKind::Delete => {
                    self.store.delete_entry(task_id, &op.rel_path)?;
                }
            }
        }
        Ok(())
    }

    /// 预演：扫描并构建计划，不落库、不执行。
    pub async fn preview_plan(&self, task: &SyncTask, account: &Account) -> Result<plan::Plan> {
        let password = self.secrets.get(&account_password_ref(&account.id))?;
        let passphrase = self.secrets.get(&account_passphrase_ref(&account.id))?;
        let rt = self.settings.read().unwrap().clone();
        let remote = self
            .factory
            .build(account, password, passphrase, &rt.data_dir)
            .await?;
        let filters = FilterSet::new(&task.filters)?;
        let base = base_remote_path(task)?;
        let local_root = std::path::PathBuf::from(&task.local_path);
        let lscan = scan_local(&local_root, &filters, &rt.trash_dir_name, &rt.part_dir_name)?;
        let rscan = scan_remote(
            remote.as_ref(),
            &base,
            &filters,
            &rt.trash_dir_name,
            &rt.part_dir_name,
        )
        .await?;
        let baseline: std::collections::BTreeMap<RelPath, SyncEntry> = self
            .store
            .load_entries(&task.id)?
            .into_iter()
            .map(|e| (e.rel_path.clone(), e))
            .collect();
        Ok(plan::build_plan(
            task,
            &baseline,
            &lscan.entries,
            &rscan.entries,
            &lscan.ignored,
            &rscan.ignored,
        ))
    }

    /// 创建并后台启动一次运行。
    pub async fn start_task(self: &Arc<Self>, task: &SyncTask, trigger: Trigger) -> Result<Run> {
        if let Some(existing) = self.store.find_unfinished_run(&task.id)? {
            return Err(CoreError::new(codes::TASK_BUSY, "任务已有未完成的运行")
                .with_details(json!({ "run_id": existing.id, "state": existing.state.as_str() })));
        }
        let run = Run {
            id: Uuid::now_v7().to_string(),
            task_id: task.id.clone(),
            trigger,
            state: RunState::Queued,
            plan_only: false,
            stats: RunStats::default(),
            error: None,
            paused_reason: None,
            auto_resume: true,
            started_at: self.clock.now_ms(),
            finished_at: None,
        };
        self.store.insert_run(&run)?;
        let me = self.clone();
        let rid = run.id.clone();
        tokio::spawn(async move {
            me.execute_run(rid, false, false).await;
        });
        Ok(run)
    }

    /// 恢复一个暂停的 Run（后台启动）。
    pub async fn resume_run(
        self: &Arc<Self>,
        run_id: &str,
        confirm_deletions: bool,
    ) -> Result<Run> {
        let run = self
            .store
            .get_run(run_id)?
            .ok_or_else(|| CoreError::not_found("run", run_id))?;
        if !run.state.is_paused() {
            return Err(CoreError::new(
                codes::TASK_NOT_PAUSED,
                format!("当前状态 {} 不可恢复", run.state.as_str()),
            ));
        }
        if run.state == RunState::PausedSafety && !confirm_deletions {
            return Err(CoreError::new(
                codes::TASK_NOT_RESUMABLE,
                "该运行因批量删除保护而暂停，需要确认删除（confirm_deletions=true）后才能继续",
            )
            .with_details(json!({ "reason": "delete_guard", "run": run.id })));
        }
        if let Ok(Some(task)) = self.store.get_task(&run.task_id) {
            if let Some(acc) = self.store.get_account(&task.account_id)? {
                if !acc.enabled {
                    return Err(CoreError::new(
                        codes::TASK_NOT_RESUMABLE,
                        "账户已停用，无法恢复",
                    ));
                }
            }
        }
        // 先把状态切到 Queued，避免恢复期间的旧暂停状态被轮询到
        self.set_state(&run.id, &run.task_id, RunState::Queued, None, None)?;
        let me = self.clone();
        let rid = run.id.clone();
        tokio::spawn(async move {
            me.execute_run(rid, true, confirm_deletions).await;
        });
        Ok(run)
    }

    /// 执行（或恢复）一次运行；任何内部错误都会把 Run 标记为 Failed。
    pub async fn execute_run(
        self: Arc<Self>,
        run_id: String,
        resume: bool,
        confirm_deletions: bool,
    ) {
        let control = Arc::new(Control::new());
        apply_control(&self, &run_id, control.clone());
        let outcome = self
            .execute_run_inner(&run_id, resume, confirm_deletions, &control)
            .await;
        remove_control(&self, &run_id);
        if let Err(e) = outcome {
            tracing::error!(run_id = %run_id, error = %e, "执行运行失败");
            if let Ok(Some(run)) = self.store.get_run(&run_id) {
                if !matches!(
                    run.state,
                    RunState::Completed | RunState::Cancelled | RunState::Failed
                ) {
                    let _ = self.finish_state(
                        &run_id,
                        &run.task_id,
                        RunState::Failed,
                        &run.stats,
                        Some(&format!("{}: {}", e.code, e.message)),
                    );
                }
            }
        }
    }

    async fn execute_run_inner(
        self: &Arc<Self>,
        run_id: &str,
        resume: bool,
        confirm_deletions: bool,
        control: &Arc<Control>,
    ) -> Result<()> {
        let run = self
            .store
            .get_run(run_id)?
            .ok_or_else(|| CoreError::not_found("run", run_id))?;
        let task = self
            .store
            .get_task(&run.task_id)?
            .ok_or_else(|| CoreError::not_found("task", &run.task_id))?;
        let account = self
            .store
            .get_account(&task.account_id)?
            .ok_or_else(|| CoreError::not_found("account", &task.account_id))?;
        let task_id = task.id.clone();
        let rt = self.settings.read().unwrap().clone();

        // 凭据与远端连接
        let password = self.secrets.get(&account_password_ref(&account.id))?;
        let passphrase = self.secrets.get(&account_passphrase_ref(&account.id))?;
        let remote: Arc<dyn RemoteFs> = match self
            .factory
            .build(&account, password, passphrase, &rt.data_dir)
            .await
        {
            Ok(r) => r,
            Err(e) => {
                self.finish_state(
                    run_id,
                    &task_id,
                    RunState::Failed,
                    &run.stats,
                    Some(&e.message),
                )?;
                return Ok(());
            }
        };
        let base = base_remote_path(&task)?;
        let mut stats = run.stats.clone();

        if !resume {
            self.set_state(run_id, &task_id, RunState::Scanning, None, None)?;
            let filters = match FilterSet::new(&task.filters) {
                Ok(f) => f,
                Err(e) => {
                    self.finish_state(
                        run_id,
                        &task_id,
                        RunState::Failed,
                        &stats,
                        Some(&e.message),
                    )?;
                    return Ok(());
                }
            };
            let local_root = std::path::PathBuf::from(&task.local_path);
            let lscan =
                match scan_local(&local_root, &filters, &rt.trash_dir_name, &rt.part_dir_name) {
                    Ok(s) => s,
                    Err(e) => {
                        self.finish_state(
                            run_id,
                            &task_id,
                            RunState::Failed,
                            &stats,
                            Some(&e.message),
                        )?;
                        return Ok(());
                    }
                };
            stats.files_seen_local = lscan.entries.values().filter(|s| !s.is_dir()).count() as u64;
            self.events.publish(Event::ScanProgress {
                task_id: task_id.clone(),
                phase: "local".to_string(),
                entries_seen: stats.files_seen_local,
            });
            if control.is_cancelled() {
                self.finish_state(run_id, &task_id, RunState::Cancelled, &stats, None)?;
                return Ok(());
            }
            let rscan = match scan_remote(
                remote.as_ref(),
                &base,
                &filters,
                &rt.trash_dir_name,
                &rt.part_dir_name,
            )
            .await
            {
                Ok(s) => s,
                Err(e) => {
                    self.finish_state(
                        run_id,
                        &task_id,
                        RunState::Failed,
                        &stats,
                        Some(&e.message),
                    )?;
                    return Ok(());
                }
            };
            stats.files_seen_remote = rscan.entries.values().filter(|s| !s.is_dir()).count() as u64;
            self.events.publish(Event::ScanProgress {
                task_id: task_id.clone(),
                phase: "remote".to_string(),
                entries_seen: stats.files_seen_remote,
            });
            if control.is_cancelled() {
                self.finish_state(run_id, &task_id, RunState::Cancelled, &stats, None)?;
                return Ok(());
            }

            self.set_state(run_id, &task_id, RunState::Planning, None, None)?;
            let baseline: std::collections::BTreeMap<RelPath, SyncEntry> = self
                .store
                .load_entries(&task_id)?
                .into_iter()
                .map(|e| (e.rel_path.clone(), e))
                .collect();
            let plan = plan::build_plan(
                &task,
                &baseline,
                &lscan.entries,
                &rscan.entries,
                &lscan.ignored,
                &rscan.ignored,
            );
            let now = self.clock.now_ms();
            let items: Vec<(RelPath, ActionKind, Option<u64>, Value)> = plan
                .actions
                .iter()
                .map(|a| (a.rel_path.clone(), a.kind, a.bytes_total, a.detail.clone()))
                .collect();
            self.store.insert_actions(run_id, &items, now)?;
            self.apply_baseline_ops(&task_id, &plan.immediate_baseline, now)?;
            self.events.publish(Event::PlanReady {
                task_id: task_id.clone(),
                run_id: run_id.to_string(),
                counts: plan.counts_json(),
            });

            // 安全闸门：批量删除保护
            let delete_like = plan.delete_like_count();
            let total = plan.actions.len();
            if delete_like > 0
                && !confirm_deletions
                && (delete_like as u32 > task.max_delete_count
                    || (delete_like > 10
                        && total > 0
                        && (delete_like as f64 / total as f64) > task.max_delete_ratio))
            {
                let reason = json!({
                    "reason": "delete_guard",
                    "delete_count": delete_like,
                    "total_actions": total,
                    "max_delete_count": task.max_delete_count,
                    "max_delete_ratio": task.max_delete_ratio,
                });
                self.set_state(
                    run_id,
                    &task_id,
                    RunState::PausedSafety,
                    Some(&reason),
                    None,
                )?;
                let _ = self.store.set_run_stats(run_id, &stats);
                return Ok(());
            }
            self.set_state(run_id, &task_id, RunState::Running, None, None)?;
        } else {
            let check = self
                .store
                .get_run(run_id)?
                .ok_or_else(|| CoreError::not_found("run", run_id))?;
            if check.state == RunState::PausedSafety && !confirm_deletions {
                return Err(CoreError::new(
                    codes::TASK_NOT_RESUMABLE,
                    "需确认删除后才能继续",
                ));
            }
            self.set_state(run_id, &task_id, RunState::Running, None, None)?;
        }

        // 执行动作
        let actions = self.store.list_actions(run_id)?;
        let ctx = RunCtx::new(
            self.clone(),
            task.clone(),
            account.clone(),
            remote.clone(),
            base.clone(),
            rt.clone(),
            control.clone(),
            run_id.to_string(),
        );
        let mut paused: Option<(RunState, Value)> = None;

        for action in actions {
            if !matches!(action.state, ActionState::Pending | ActionState::Paused) {
                continue;
            }
            if control.is_cancelled() {
                paused = Some((RunState::Cancelled, json!({ "reason": "cancelled" })));
                break;
            }
            if control.is_paused() {
                paused = Some((RunState::PausedUser, json!({ "reason": "user_pause" })));
                break;
            }
            let now = self.clock.now_ms();
            self.store.update_action(
                action.id,
                ActionState::Running,
                action.bytes_done,
                None,
                now,
            )?;
            let outcome = ctx.exec_action(&action).await;
            let now = self.clock.now_ms();
            match outcome {
                ActionOutcome::Done { bytes } => {
                    self.store
                        .update_action(action.id, ActionState::Done, bytes, None, now)?;
                    record_stats(&mut stats, action.kind, bytes);
                    self.events.publish(Event::ActionFinished {
                        task_id: task_id.clone(),
                        run_id: run_id.to_string(),
                        action_id: action.id,
                        kind: action.kind.as_str().to_string(),
                        state: "done".to_string(),
                        error: None,
                    });
                    self.events.publish(Event::QuotaUpdated {
                        day_key: self.quota.day_key(),
                    });
                }
                ActionOutcome::Skipped { reason } => {
                    self.store.update_action(
                        action.id,
                        ActionState::Skipped,
                        action.bytes_done,
                        Some(&reason),
                        now,
                    )?;
                    stats.skip += 1;
                    self.events.publish(Event::ActionFinished {
                        task_id: task_id.clone(),
                        run_id: run_id.to_string(),
                        action_id: action.id,
                        kind: action.kind.as_str().to_string(),
                        state: "skipped".to_string(),
                        error: Some(reason),
                    });
                }
                ActionOutcome::Paused {
                    state,
                    reason,
                    bytes_done,
                } => {
                    self.store.update_action(
                        action.id,
                        ActionState::Paused,
                        bytes_done,
                        None,
                        now,
                    )?;
                    if state == RunState::PausedUser {
                        paused = Some((RunState::PausedUser, reason));
                    } else {
                        paused = Some((state, reason));
                    }
                    self.events.publish(Event::ActionFinished {
                        task_id: task_id.clone(),
                        run_id: run_id.to_string(),
                        action_id: action.id,
                        kind: action.kind.as_str().to_string(),
                        state: "paused".to_string(),
                        error: None,
                    });
                    break;
                }
                ActionOutcome::Failed { err } => {
                    self.store.update_action(
                        action.id,
                        ActionState::Failed,
                        action.bytes_done,
                        Some(&err.message),
                        now,
                    )?;
                    stats.failed += 1;
                    self.events.publish(Event::ActionFinished {
                        task_id: task_id.clone(),
                        run_id: run_id.to_string(),
                        action_id: action.id,
                        kind: action.kind.as_str().to_string(),
                        state: "failed".to_string(),
                        error: Some(err.message.clone()),
                    });
                    if err.is(codes::AUTH_FAILED) {
                        paused = Some((
                            RunState::PausedError,
                            json!({ "reason": "auth_failed", "message": err.message }),
                        ));
                        break;
                    }
                }
            }
        }

        stats.duration_ms = (self.clock.now_ms() - run.started_at).max(0) as u64;
        match paused {
            Some((state, reason)) => {
                if state == RunState::Cancelled {
                    self.finish_state(run_id, &task_id, state, &stats, None)?;
                } else {
                    self.set_state(run_id, &task_id, state, Some(&reason), None)?;
                    let _ = self.store.set_run_stats(run_id, &stats);
                }
            }
            None => {
                self.finish_state(run_id, &task_id, RunState::Completed, &stats, None)?;
            }
        }
        Ok(())
    }
}

pub(crate) fn apply_control(engine: &Engine, run_id: &str, control: Arc<Control>) {
    engine
        .controls
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(run_id.to_string(), control);
}

pub(crate) fn remove_control(engine: &Engine, run_id: &str) {
    engine
        .controls
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(run_id);
}
