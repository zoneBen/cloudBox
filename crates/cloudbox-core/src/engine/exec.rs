//! 动作执行：目录、传输（可续传 / 流式）、删除、回收站、冲突处理与基线更新。

use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use cloudbox_proto::model::{EntryKind, UploadResume};
use cloudbox_proto::paths::{RelPath, RemotePath};
use cloudbox_proto::traits::RemoteFs;
use cloudbox_proto::ProtoError;
use futures::StreamExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use super::{Control, Engine};
use crate::domain::*;
use crate::error::{codes, CoreError, Result};
use crate::events::Event;
use crate::quota::{QuotaManager, Reservation};
use crate::trash;

pub const TRANSFER_CHUNK: u64 = 256 * 1024;
const PROGRESS_INTERVAL_MS: u128 = 500;

#[derive(Debug)]
pub(super) enum ActionOutcome {
    Done {
        bytes: u64,
    },
    Skipped {
        reason: String,
    },
    Paused {
        state: RunState,
        reason: Value,
        bytes_done: u64,
    },
    Failed {
        err: CoreError,
    },
}

type Outcome = ActionOutcome;

pub(super) struct RunCtx {
    pub engine: Arc<Engine>,
    pub task: SyncTask,
    pub account: Account,
    pub remote: Arc<dyn RemoteFs>,
    pub base: RemotePath,
    pub rt: RuntimeSettings,
    pub control: Arc<Control>,
    pub run_id: String,
    pub task_id: String,
    pub local_root: PathBuf,
    last_emit: Mutex<(Instant, u64)>,
}

fn backoff_ms(attempt: u32) -> u64 {
    match attempt {
        0 => 250,
        1 => 1000,
        _ => 4000,
    }
}

async fn retry_proto<T, F, Fut>(max_retries: u32, mut f: F) -> std::result::Result<T, ProtoError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, ProtoError>>,
{
    let mut attempt = 0u32;
    loop {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) if e.is_retryable() && attempt < max_retries => {
                let delay = backoff_ms(attempt);
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

fn sha16(s: &str) -> String {
    let digest = Sha256::digest(s.as_bytes());
    hex::encode(&digest[..8])
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn local_file_snap(path: &Path) -> Option<SideSnap> {
    let meta = std::fs::metadata(path).ok()?;
    Some(SideSnap {
        size: if meta.is_dir() { 0 } else { meta.len() },
        mtime_ms: mtime_ms(&meta),
        etag: None,
        hash: None,
    })
}

fn retries(rt: &RuntimeSettings) -> u32 {
    rt.retry_max.min(3)
}

impl RunCtx {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        engine: Arc<Engine>,
        task: SyncTask,
        account: Account,
        remote: Arc<dyn RemoteFs>,
        base: RemotePath,
        rt: RuntimeSettings,
        control: Arc<Control>,
        run_id: String,
    ) -> Self {
        let task_id = task.id.clone();
        let local_root = PathBuf::from(&task.local_path);
        Self {
            engine,
            task,
            account,
            remote,
            base,
            rt,
            control,
            run_id,
            task_id,
            local_root,
            last_emit: Mutex::new((Instant::now() - Duration::from_secs(1), 0)),
        }
    }

    fn remote_path(&self, rel: &RelPath) -> RemotePath {
        self.base.join_rel(rel)
    }

    fn local_path(&self, rel: &RelPath) -> PathBuf {
        rel.to_local(&self.local_root)
    }

    fn remote_part_path(&self, rel: &RelPath) -> RemotePath {
        let name = format!("{}/{}.part", self.rt.part_dir_name, sha16(rel.as_str()));
        let part_rel = RelPath::new(&name).expect("临时文件名合法");
        self.base.join_rel(&part_rel)
    }

    fn local_part_path(&self, rel: &RelPath) -> PathBuf {
        self.local_root
            .join(&self.rt.part_dir_name)
            .join(format!("{}.part", sha16(rel.as_str())))
    }

    fn now(&self) -> i64 {
        self.engine.clock.now_ms()
    }

    fn save_checkpoint(
        &self,
        rel: &RelPath,
        direction: Direction,
        offset: u64,
        total_size: u64,
        part_path: &str,
        source_fp: &str,
    ) {
        let now = self.now();
        let existing_created = self
            .engine
            .store
            .get_checkpoint(&self.task_id, rel, direction)
            .ok()
            .flatten()
            .map(|c| c.created_at)
            .unwrap_or(now);
        let cp = Checkpoint {
            task_id: self.task_id.clone(),
            rel_path: rel.clone(),
            direction,
            offset,
            total_size,
            part_path: part_path.to_string(),
            source_fp: source_fp.to_string(),
            day_key: self.engine.quota.day_key(),
            created_at: existing_created,
            updated_at: now,
        };
        if let Err(e) = self.engine.store.upsert_checkpoint(&cp) {
            tracing::warn!(error = %e, "保存检查点失败");
        }
    }

    fn delete_checkpoint(&self, rel: &RelPath, direction: Direction) {
        let _ = self
            .engine
            .store
            .delete_checkpoint(&self.task_id, rel, direction);
    }

    fn upsert_baseline(
        &self,
        rel: &RelPath,
        kind: EntryKind,
        local: Option<SideSnap>,
        remote: Option<SideSnap>,
    ) -> Result<()> {
        let e = SyncEntry {
            task_id: self.task_id.clone(),
            rel_path: rel.clone(),
            kind,
            local,
            remote,
            last_synced_at: self.now(),
            tombstone: None,
        };
        self.engine.store.upsert_entry(&e)
    }

    fn remove_baseline(&self, rel: &RelPath) -> Result<()> {
        self.engine.store.delete_entry(&self.task_id, rel)
    }

    fn progress(&self, action_id: i64, rel: &RelPath, done: u64, total: u64) {
        let _ = self
            .engine
            .store
            .update_action_progress(action_id, done, self.now());
        let mut g = self.last_emit.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let elapsed = now.duration_since(g.0).as_millis();
        if elapsed >= PROGRESS_INTERVAL_MS || done >= total {
            let speed = (done.saturating_sub(g.1) as u128)
                .checked_mul(1000)
                .and_then(|v| v.checked_div(elapsed))
                .unwrap_or(0) as u64;
            self.engine.events.publish(Event::ActionProgress {
                task_id: self.task_id.clone(),
                run_id: self.run_id.clone(),
                action_id,
                rel_path: rel.to_string(),
                bytes_done: done,
                bytes_total: total,
                speed_bps: speed,
            });
            *g = (now, done);
        }
    }

    fn paused_or_cancelled(&self, bytes_done: u64) -> Option<ActionOutcome> {
        if self.control.is_cancelled() {
            return Some(Outcome::Paused {
                state: RunState::Cancelled,
                reason: json!({ "reason": "cancelled" }),
                bytes_done,
            });
        }
        if self.control.is_paused() {
            return Some(Outcome::Paused {
                state: RunState::PausedUser,
                reason: json!({ "reason": "user_pause" }),
                bytes_done,
            });
        }
        None
    }

    pub(super) async fn exec_action(&self, action: &Action) -> Outcome {
        let rel = &action.rel_path;
        match action.kind {
            ActionKind::MkdirLocal => self.exec_mkdir_local(action, rel).await,
            ActionKind::MkdirRemote => self.exec_mkdir_remote(action, rel).await,
            ActionKind::Upload => {
                if self.local_path(rel).is_dir() {
                    return Outcome::Failed {
                        err: CoreError::new(
                            codes::IO,
                            format!("源端类型不一致，无法上传目录: {rel}"),
                        ),
                    };
                }
                self.upload_one(action, rel, rel).await
            }
            ActionKind::Download => {
                if let Ok(Some(m)) = self.remote.stat(&self.remote_path(rel)).await {
                    if m.is_dir() {
                        return Outcome::Failed {
                            err: CoreError::new(
                                codes::REMOTE_ERROR,
                                format!("远端目标是目录，无法下载: {rel}"),
                            ),
                        };
                    }
                }
                self.download_one(action, rel, rel, true).await
            }
            ActionKind::DeleteLocal => self.exec_delete_local(rel),
            ActionKind::DeleteRemote => self.exec_delete_remote(rel).await,
            ActionKind::TrashLocal => self.exec_trash_local(action, rel),
            ActionKind::TrashRemote => self.exec_trash_remote(action, rel).await,
            ActionKind::Conflict => self.exec_conflict(action, rel).await,
            ActionKind::Skip => Outcome::Skipped {
                reason: action
                    .detail
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("skip")
                    .to_string(),
            },
        }
    }

    // ------------------------------------------------------------------
    // 目录
    // ------------------------------------------------------------------

    async fn exec_mkdir_local(&self, _action: &Action, rel: &RelPath) -> Outcome {
        let path = self.local_path(rel);
        if let Err(e) = std::fs::create_dir_all(&path) {
            return Outcome::Failed {
                err: CoreError::new(codes::IO, format!("创建本地目录失败 {rel}: {e}")),
            };
        }
        let local = local_file_snap(&path);
        let remote = self
            .remote
            .stat(&self.remote_path(rel))
            .await
            .ok()
            .flatten()
            .map(|m| SideSnap {
                size: 0,
                mtime_ms: m.mtime_ms,
                etag: m.etag,
                hash: None,
            })
            .or_else(|| {
                Some(SideSnap {
                    size: 0,
                    mtime_ms: self.now(),
                    etag: None,
                    hash: None,
                })
            });
        if let Err(e) = self.upsert_baseline(rel, EntryKind::Dir, local, remote) {
            return Outcome::Failed { err: e };
        }
        Outcome::Done { bytes: 0 }
    }

    async fn exec_mkdir_remote(&self, _action: &Action, rel: &RelPath) -> Outcome {
        let target = self.remote_path(rel);
        let max = retries(&self.rt);
        let res = retry_proto(max, || {
            let remote = self.remote.clone();
            let target = target.clone();
            async move { remote.create_dir_all(&target).await }
        })
        .await;
        if let Err(e) = res {
            return Outcome::Failed { err: e.into() };
        }
        let local = local_file_snap(&self.local_path(rel));
        let remote = self
            .remote
            .stat(&self.remote_path(rel))
            .await
            .ok()
            .flatten()
            .map(|m| SideSnap {
                size: 0,
                mtime_ms: m.mtime_ms,
                etag: m.etag,
                hash: None,
            })
            .or_else(|| {
                Some(SideSnap {
                    size: 0,
                    mtime_ms: self.now(),
                    etag: None,
                    hash: None,
                })
            });
        if let Err(e) = self.upsert_baseline(rel, EntryKind::Dir, local, remote) {
            return Outcome::Failed { err: e };
        }
        Outcome::Done { bytes: 0 }
    }

    // ------------------------------------------------------------------
    // 删除
    // ------------------------------------------------------------------

    fn exec_delete_local(&self, rel: &RelPath) -> Outcome {
        let path = self.local_path(rel);
        match std::fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() => {
                if let Err(e) = std::fs::remove_dir(&path) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Outcome::Failed {
                            err: CoreError::new(codes::IO, format!("删除本地目录失败 {rel}: {e}")),
                        };
                    }
                }
            }
            Ok(_) => {
                if let Err(e) = std::fs::remove_file(&path) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Outcome::Failed {
                            err: CoreError::new(codes::IO, format!("删除本地文件失败 {rel}: {e}")),
                        };
                    }
                }
            }
            Err(_) => {}
        }
        if let Err(e) = self.remove_baseline(rel) {
            return Outcome::Failed { err: e };
        }
        Outcome::Done { bytes: 0 }
    }

    async fn exec_delete_remote(&self, rel: &RelPath) -> Outcome {
        let target = self.remote_path(rel);
        let meta = match self.remote.stat(&target).await {
            Ok(m) => m,
            Err(e) => return Outcome::Failed { err: e.into() },
        };
        if let Some(m) = meta {
            let res = if m.is_dir() {
                self.remote.delete_dir(&target).await
            } else {
                self.remote.delete_file(&target).await
            };
            match res {
                Ok(()) => {}
                Err(ProtoError::NotFound(_)) => {}
                Err(e) => return Outcome::Failed { err: e.into() },
            }
        }
        if let Err(e) = self.remove_baseline(rel) {
            return Outcome::Failed { err: e };
        }
        Outcome::Done { bytes: 0 }
    }

    fn exec_trash_local(&self, action: &Action, rel: &RelPath) -> Outcome {
        let path = self.local_path(rel);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => {
                let _ = self.remove_baseline(rel);
                return Outcome::Done { bytes: 0 };
            }
        };
        let kind = if meta.is_dir() {
            EntryKind::Dir
        } else {
            EntryKind::File
        };
        let size = if kind == EntryKind::File {
            meta.len()
        } else {
            0
        };
        let now = self.now();
        let trash_id = trash::new_trash_id(now);
        let origin = TrashOrigin::RemoteDelete;
        let meta_json = trash::trash_meta_json(
            &trash_id,
            &self.task_id,
            TrashSide::Local,
            origin,
            rel,
            kind,
            size,
            now,
        );
        if let Err(e) = trash::trash_local(
            &self.local_root,
            rel,
            &self.rt.trash_dir_name,
            &trash_id,
            &meta_json,
        ) {
            return Outcome::Failed { err: e };
        }
        let entry = TrashEntry {
            id: uuid::Uuid::now_v7().to_string(),
            task_id: self.task_id.clone(),
            side: TrashSide::Local,
            trash_id,
            original_rel_path: rel.clone(),
            kind,
            origin,
            size_bytes: size as i64,
            sha256: None,
            meta: meta_json,
            state: "present".to_string(),
            deleted_at: now,
            resolved_at: None,
        };
        if let Err(e) = self.engine.store.insert_trash_entry(&entry) {
            return Outcome::Failed { err: e };
        }
        if let Err(e) = self.remove_baseline(rel) {
            return Outcome::Failed { err: e };
        }
        let _ = action;
        self.engine.events.publish(Event::TrashUpdated {
            task_id: Some(self.task_id.clone()),
        });
        Outcome::Done { bytes: 0 }
    }

    async fn exec_trash_remote(&self, _action: &Action, rel: &RelPath) -> Outcome {
        let target = self.remote_path(rel);
        let meta = match self.remote.stat(&target).await {
            Ok(m) => m,
            Err(e) => return Outcome::Failed { err: e.into() },
        };
        let Some(meta) = meta else {
            let _ = self.remove_baseline(rel);
            return Outcome::Done { bytes: 0 };
        };
        let kind = if meta.is_dir() {
            EntryKind::Dir
        } else {
            EntryKind::File
        };
        let size = if kind == EntryKind::File {
            meta.size
        } else {
            0
        };
        let now = self.now();
        let trash_id = trash::new_trash_id(now);
        let origin = TrashOrigin::LocalDelete;
        let meta_json = trash::trash_meta_json(
            &trash_id,
            &self.task_id,
            TrashSide::Remote,
            origin,
            rel,
            kind,
            size,
            now,
        );
        let max = retries(&self.rt);
        let base = self.base.clone();
        let remote = self.remote.clone();
        let rel_c = rel.clone();
        let td = self.rt.trash_dir_name.clone();
        let tid = trash_id.clone();
        let meta_c = meta_json.clone();
        let res = retry_proto(max, || {
            let remote = remote.clone();
            let base = base.clone();
            let rel_c = rel_c.clone();
            let td = td.clone();
            let tid = tid.clone();
            let meta_c = meta_c.clone();
            async move {
                trash::trash_remote(&*remote, &base, &rel_c, &td, &tid, &meta_c)
                    .await
                    .map_err(|e| {
                        // CoreError 转回 ProtoError 仅用于重试判断：不可重试统一视为 Protocol
                        ProtoError::Protocol(e.message)
                    })
            }
        })
        .await;
        if let Err(e) = res {
            return Outcome::Failed { err: e.into() };
        }
        let entry = TrashEntry {
            id: uuid::Uuid::now_v7().to_string(),
            task_id: self.task_id.clone(),
            side: TrashSide::Remote,
            trash_id,
            original_rel_path: rel.clone(),
            kind,
            origin,
            size_bytes: size as i64,
            sha256: None,
            meta: meta_json,
            state: "present".to_string(),
            deleted_at: now,
            resolved_at: None,
        };
        if let Err(e) = self.engine.store.insert_trash_entry(&entry) {
            return Outcome::Failed { err: e };
        }
        if let Err(e) = self.remove_baseline(rel) {
            return Outcome::Failed { err: e };
        }
        self.engine.events.publish(Event::TrashUpdated {
            task_id: Some(self.task_id.clone()),
        });
        Outcome::Done { bytes: 0 }
    }

    // ------------------------------------------------------------------
    // 上传
    // ------------------------------------------------------------------

    async fn upload_one(&self, action: &Action, rel: &RelPath, src_rel: &RelPath) -> Outcome {
        let local_path = self.local_path(src_rel);
        let meta = match tokio::fs::metadata(&local_path).await {
            Ok(m) if m.is_file() => m,
            Ok(_) => {
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("本地源不是普通文件: {src_rel}")),
                }
            }
            Err(e) => {
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("读取本地源失败 {src_rel}: {e}")),
                }
            }
        };
        let size = meta.len();
        let mt = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let fp = format!("{size}:{mt}");
        let dest = self.remote_path(rel);
        let tmp = self.remote_part_path(rel);
        let max = retries(&self.rt);

        if let Some(parent) = dest.parent() {
            let res = retry_proto(max, || {
                let remote = self.remote.clone();
                let parent = parent.clone();
                async move { remote.create_dir_all(&parent).await }
            })
            .await;
            if let Err(e) = res {
                return Outcome::Failed { err: e.into() };
            }
        }
        // 临时文件目录（.cloudbox-part/）位于任务根下，需要先创建
        if let Some(part_parent) = tmp.parent() {
            let res = retry_proto(max, || {
                let remote = self.remote.clone();
                let part_parent = part_parent.clone();
                async move { remote.create_dir_all(&part_parent).await }
            })
            .await;
            if let Err(e) = res {
                return Outcome::Failed { err: e.into() };
            }
        }

        let resumable = self.remote.capabilities().upload_resume == UploadResume::Append;
        if resumable {
            self.upload_resumable(action, src_rel, rel, &local_path, size, &fp, &dest, &tmp)
                .await
        } else {
            self.upload_streamed(action, src_rel, rel, &local_path, size, &fp, &dest, &tmp)
                .await
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn upload_resumable(
        &self,
        action: &Action,
        src_rel: &RelPath,
        rel: &RelPath,
        local_path: &Path,
        size: u64,
        fp: &str,
        dest: &RemotePath,
        tmp: &RemotePath,
    ) -> Outcome {
        let max = retries(&self.rt);
        let mut offset: u64 = 0;
        if let Ok(Some(cp)) =
            self.engine
                .store
                .get_checkpoint(&self.task_id, src_rel, Direction::Upload)
        {
            if cp.source_fp == fp && cp.total_size == size && cp.offset <= size && cp.offset > 0 {
                if let Ok(Some(m)) = self.remote.stat(tmp).await {
                    if m.kind == EntryKind::File && m.size == cp.offset {
                        offset = cp.offset;
                    }
                }
            }
        }
        let tmp_str = tmp.as_str().to_string();
        let mut file = match tokio::fs::File::open(local_path).await {
            Ok(f) => f,
            Err(e) => {
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("打开本地源失败 {src_rel}: {e}")),
                }
            }
        };
        if offset > 0 {
            if let Err(e) = file.seek(SeekFrom::Start(offset)).await {
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("定位本地源失败: {e}")),
                };
            }
        }
        self.save_checkpoint(rel, Direction::Upload, offset, size, &tmp_str, fp);
        let start_offset = offset;

        while offset < size {
            if let Some(o) = self.paused_or_cancelled(offset) {
                self.save_checkpoint(rel, Direction::Upload, offset, size, &tmp_str, fp);
                return o;
            }
            let want = (size - offset).min(TRANSFER_CHUNK);
            let reservation = match self.engine.quota.reserve(
                &self.task_id,
                &self.account.id,
                Direction::Upload,
                want,
            ) {
                Ok(r) => r,
                Err(e) if QuotaManager::is_exhausted(&e) => {
                    self.save_checkpoint(rel, Direction::Upload, offset, size, &tmp_str, fp);
                    return Outcome::Paused {
                        state: RunState::PausedQuota,
                        reason: e.details,
                        bytes_done: offset,
                    };
                }
                Err(e) => return Outcome::Failed { err: e },
            };
            let allowed = reservation.allowed;
            let mut buf = vec![0u8; allowed as usize];
            if let Err(e) = file.read_exact(&mut buf).await {
                self.rollback(&reservation, Direction::Upload, allowed);
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("读取本地源失败 {src_rel}: {e}")),
                };
            }
            self.engine
                .throttle
                .acquire(&self.account.id, Direction::Upload, allowed)
                .await;
            let send = retry_proto(max, || {
                let remote = self.remote.clone();
                let tmp = tmp.clone();
                let data = Bytes::copy_from_slice(&buf);
                async move { remote.write_chunk(&tmp, offset, data).await }
            })
            .await;
            match send {
                Ok(()) => {}
                Err(e) => {
                    self.rollback(&reservation, Direction::Upload, allowed);
                    self.save_checkpoint(rel, Direction::Upload, offset, size, &tmp_str, fp);
                    return Outcome::Failed { err: e.into() };
                }
            }
            offset += allowed;
            self.save_checkpoint(rel, Direction::Upload, offset, size, &tmp_str, fp);
            self.progress(action.id, rel, offset, size);
        }

        let fin = retry_proto(max, || {
            let remote = self.remote.clone();
            let tmp = tmp.clone();
            let dest = dest.clone();
            async move { remote.finish_upload(&tmp, &dest, size).await }
        })
        .await;
        if let Err(e) = fin {
            self.save_checkpoint(rel, Direction::Upload, offset, size, &tmp_str, fp);
            return Outcome::Failed { err: e.into() };
        }
        self.delete_checkpoint(src_rel, Direction::Upload);
        self.finish_success_baseline(rel, EntryKind::File, &self.local_path(src_rel), dest)
            .await;
        let _ = start_offset;
        Outcome::Done { bytes: size }
    }

    #[allow(clippy::too_many_arguments)]
    async fn upload_streamed(
        &self,
        action: &Action,
        src_rel: &RelPath,
        rel: &RelPath,
        local_path: &Path,
        size: u64,
        fp: &str,
        dest: &RemotePath,
        tmp: &RemotePath,
    ) -> Outcome {
        let max = retries(&self.rt);
        let tmp_str = tmp.as_str().to_string();
        let mut attempt = 0u32;

        loop {
            let shared = Arc::new(Mutex::new(StreamShared::default()));
            let file = match tokio::fs::File::open(local_path).await {
                Ok(f) => f,
                Err(e) => {
                    return Outcome::Failed {
                        err: CoreError::new(codes::IO, format!("打开本地源失败 {src_rel}: {e}")),
                    }
                }
            };
            let state = StreamState {
                file,
                offset: 0,
                total: size,
                engine: self.engine.clone(),
                task_id: self.task_id.clone(),
                account_id: self.account.id.clone(),
                run_id: self.run_id.clone(),
                control: self.control.clone(),
                shared: shared.clone(),
                action_id: action.id,
                rel: rel.clone(),
            };
            let stream = futures::stream::unfold(state, |mut st| async move {
                {
                    if st.offset >= st.total {
                        return None;
                    }
                    if st.control.is_cancelled() {
                        st.shared.lock().unwrap().cancelled = true;
                        return None;
                    }
                    if st.control.is_paused() {
                        st.shared.lock().unwrap().paused = true;
                        return None;
                    }
                    let want = (st.total - st.offset).min(TRANSFER_CHUNK);
                    let reservation = match st.engine.quota.reserve(
                        &st.task_id,
                        &st.account_id,
                        Direction::Upload,
                        want,
                    ) {
                        Ok(r) => r,
                        Err(e) if QuotaManager::is_exhausted(&e) => {
                            st.shared.lock().unwrap().quota = Some(e.details);
                            return None;
                        }
                        Err(e) => {
                            st.shared.lock().unwrap().failed = Some(e);
                            return None;
                        }
                    };
                    let allowed = reservation.allowed;
                    let mut buf = vec![0u8; allowed as usize];
                    if let Err(e) = st.file.read_exact(&mut buf).await {
                        st.shared.lock().unwrap().failed =
                            Some(CoreError::new(codes::IO, format!("读取本地源失败: {e}")));
                        return None;
                    }
                    st.engine
                        .throttle
                        .acquire(&st.account_id, Direction::Upload, allowed)
                        .await;
                    st.offset += allowed;
                    {
                        let mut g = st.shared.lock().unwrap();
                        g.offset = st.offset;
                        let now = st.engine.clock.now_ms();
                        if now - g.last_db >= 500 || st.offset >= st.total {
                            g.last_db = now;
                            let _ = st.engine.store.update_action_progress(
                                st.action_id,
                                st.offset,
                                now,
                            );
                        }
                    }
                    st.engine.events.publish(Event::ActionProgress {
                        task_id: st.task_id.clone(),
                        run_id: st.run_id.clone(),
                        action_id: st.action_id,
                        rel_path: st.rel.to_string(),
                        bytes_done: st.offset,
                        bytes_total: st.total,
                        speed_bps: 0,
                    });
                    Some((Ok(Bytes::from(buf)), st))
                }
            });
            let res = self.remote.upload_stream(tmp, size, Box::pin(stream)).await;
            let snap = shared.lock().unwrap().clone();
            if let Some(details) = snap.quota {
                self.save_checkpoint(rel, Direction::Upload, snap.offset, size, &tmp_str, fp);
                return Outcome::Paused {
                    state: RunState::PausedQuota,
                    reason: details,
                    bytes_done: snap.offset,
                };
            }
            if snap.cancelled {
                self.save_checkpoint(rel, Direction::Upload, snap.offset, size, &tmp_str, fp);
                return Outcome::Paused {
                    state: RunState::Cancelled,
                    reason: json!({ "reason": "cancelled" }),
                    bytes_done: snap.offset,
                };
            }
            if snap.paused {
                self.save_checkpoint(rel, Direction::Upload, snap.offset, size, &tmp_str, fp);
                return Outcome::Paused {
                    state: RunState::PausedUser,
                    reason: json!({ "reason": "user_pause" }),
                    bytes_done: snap.offset,
                };
            }
            if let Some(err) = snap.failed {
                return Outcome::Failed { err };
            }
            match res {
                Ok(()) => {
                    if snap.offset < size {
                        if attempt < max {
                            attempt += 1;
                            tokio::time::sleep(Duration::from_millis(backoff_ms(attempt - 1)))
                                .await;
                            continue;
                        }
                        return Outcome::Failed {
                            err: CoreError::new(
                                codes::REMOTE_ERROR,
                                format!("流式上传未完整结束（{}/{}）", snap.offset, size),
                            ),
                        };
                    }
                }
                Err(e) if e.is_retryable() && attempt < max => {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(backoff_ms(attempt - 1))).await;
                    continue;
                }
                Err(e) => return Outcome::Failed { err: e.into() },
            }
            break;
        }

        let fin = retry_proto(max, || {
            let remote = self.remote.clone();
            let tmp = tmp.clone();
            let dest = dest.clone();
            async move { remote.finish_upload(&tmp, &dest, size).await }
        })
        .await;
        if let Err(e) = fin {
            return Outcome::Failed { err: e.into() };
        }
        self.delete_checkpoint(src_rel, Direction::Upload);
        self.finish_success_baseline(rel, EntryKind::File, &self.local_path(src_rel), dest)
            .await;
        Outcome::Done { bytes: size }
    }

    fn rollback(&self, reservation: &Reservation, direction: Direction, n: u64) {
        let _ =
            self.engine
                .quota
                .rollback(&self.task_id, &self.account.id, direction, reservation, n);
    }

    // ------------------------------------------------------------------
    // 下载
    // ------------------------------------------------------------------

    async fn download_one(
        &self,
        action: &Action,
        remote_rel: &RelPath,
        local_rel: &RelPath,
        record_baseline: bool,
    ) -> Outcome {
        let remote_path = self.remote_path(remote_rel);
        let max = retries(&self.rt);
        let meta = match retry_proto(max, || {
            let remote = self.remote.clone();
            let p = remote_path.clone();
            async move { remote.stat(&p).await }
        })
        .await
        {
            Ok(Some(m)) if m.kind == EntryKind::File => m,
            Ok(_) => {
                return Outcome::Failed {
                    err: CoreError::new(
                        codes::REMOTE_ERROR,
                        format!("远端源文件不存在: {remote_rel}"),
                    ),
                }
            }
            Err(e) => return Outcome::Failed { err: e.into() },
        };
        let size = meta.size;
        let remote_fp = format!("{size}:{}:{:?}", meta.mtime_ms, meta.etag);
        let dest = self.local_path(local_rel);
        let part = self.local_part_path(local_rel);
        let part_str = part.to_string_lossy().to_string();

        if let Some(parent) = part.parent() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("创建临时目录失败: {e}")),
                };
            }
        }

        let mut offset: u64 = 0;
        if self.remote.capabilities().download_resume {
            if let Ok(Some(cp)) =
                self.engine
                    .store
                    .get_checkpoint(&self.task_id, local_rel, Direction::Download)
            {
                if cp.source_fp == remote_fp && cp.total_size == size && cp.offset <= size {
                    if let Ok(pm) = std::fs::metadata(&part) {
                        if pm.len() >= cp.offset && pm.len() <= size {
                            offset = pm.len();
                        }
                    }
                }
            }
        }

        let mut file = match tokio::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(offset == 0)
            .open(&part)
            .await
        {
            Ok(f) => f,
            Err(e) => {
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("打开临时文件失败: {e}")),
                }
            }
        };
        // 截断到续传偏移（清理上次异常残留）
        if offset > 0 {
            if let Err(e) = file.set_len(offset).await {
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("截断临时文件失败: {e}")),
                };
            }
        }
        self.save_checkpoint(
            local_rel,
            Direction::Download,
            offset,
            size,
            &part_str,
            &remote_fp,
        );

        while offset < size {
            if let Some(o) = self.paused_or_cancelled(offset) {
                self.save_checkpoint(
                    local_rel,
                    Direction::Download,
                    offset,
                    size,
                    &part_str,
                    &remote_fp,
                );
                return o;
            }
            let want = (size - offset).min(TRANSFER_CHUNK);
            let reservation = match self.engine.quota.reserve(
                &self.task_id,
                &self.account.id,
                Direction::Download,
                want,
            ) {
                Ok(r) => r,
                Err(e) if QuotaManager::is_exhausted(&e) => {
                    self.save_checkpoint(
                        local_rel,
                        Direction::Download,
                        offset,
                        size,
                        &part_str,
                        &remote_fp,
                    );
                    return Outcome::Paused {
                        state: RunState::PausedQuota,
                        reason: e.details,
                        bytes_done: offset,
                    };
                }
                Err(e) => return Outcome::Failed { err: e },
            };
            let allowed = reservation.allowed;
            self.engine
                .throttle
                .acquire(&self.account.id, Direction::Download, allowed)
                .await;
            let fetched = retry_proto(max, || {
                let remote = self.remote.clone();
                let p = remote_path.clone();
                async move { fetch_range(&*remote, &p, offset, allowed).await }
            })
            .await;
            let data = match fetched {
                Ok(d) => d,
                Err(e) => {
                    self.rollback(&reservation, Direction::Download, allowed);
                    self.save_checkpoint(
                        local_rel,
                        Direction::Download,
                        offset,
                        size,
                        &part_str,
                        &remote_fp,
                    );
                    return Outcome::Failed { err: e.into() };
                }
            };
            if let Err(e) = file.seek(SeekFrom::Start(offset)).await {
                self.rollback(&reservation, Direction::Download, allowed);
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("定位临时文件失败: {e}")),
                };
            }
            if let Err(e) = file.write_all(&data).await {
                self.rollback(&reservation, Direction::Download, allowed);
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("写入临时文件失败: {e}")),
                };
            }
            offset += allowed;
            self.save_checkpoint(
                local_rel,
                Direction::Download,
                offset,
                size,
                &part_str,
                &remote_fp,
            );
            self.progress(action.id, local_rel, offset, size);
        }
        let _ = file.flush().await;
        drop(file);

        // 校验临时文件大小
        match std::fs::metadata(&part) {
            Ok(m) if m.len() == size => {}
            Ok(m) => {
                return Outcome::Failed {
                    err: CoreError::new(
                        codes::IO,
                        format!("下载临时文件大小不符: {} != {size}", m.len()),
                    ),
                }
            }
            Err(e) => {
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("读取临时文件失败: {e}")),
                }
            }
        }
        // 设置 mtime 为远端时间
        if meta.mtime_ms > 0 {
            let secs = meta.mtime_ms / 1000;
            let nanos = ((meta.mtime_ms % 1000) * 1_000_000) as u32;
            #[allow(deprecated)]
            let _ =
                filetime::set_file_mtime(&part, filetime::FileTime::from_unix_time(secs, nanos));
        }
        if let Some(parent) = dest.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                return Outcome::Failed {
                    err: CoreError::new(codes::IO, format!("创建目标目录失败: {e}")),
                };
            }
        }
        if let Ok(m) = std::fs::symlink_metadata(&dest) {
            if m.is_dir() {
                return Outcome::Failed {
                    err: CoreError::new(
                        codes::IO,
                        format!("本地目标路径是目录，无法落地文件: {local_rel}"),
                    ),
                };
            }
            let _ = std::fs::remove_file(&dest);
        }
        if let Err(e) = std::fs::rename(&part, &dest) {
            return Outcome::Failed {
                err: CoreError::new(codes::IO, format!("落地下载文件失败: {e}")),
            };
        }
        self.delete_checkpoint(local_rel, Direction::Download);
        if record_baseline {
            let local_snap = local_file_snap(&dest);
            let remote_snap = SideSnap {
                size,
                mtime_ms: meta.mtime_ms,
                etag: meta.etag.clone(),
                hash: None,
            };
            if let Err(e) =
                self.upsert_baseline(local_rel, EntryKind::File, local_snap, Some(remote_snap))
            {
                return Outcome::Failed { err: e };
            }
        }
        Outcome::Done { bytes: size }
    }

    async fn finish_success_baseline(
        &self,
        rel: &RelPath,
        kind: EntryKind,
        local_path: &Path,
        remote_dest: &RemotePath,
    ) {
        let local_snap = local_file_snap(local_path);
        let remote_snap = match self.remote.stat(remote_dest).await {
            Ok(Some(m)) => Some(SideSnap {
                size: m.size,
                mtime_ms: m.mtime_ms,
                etag: m.etag,
                hash: None,
            }),
            _ => local_snap.clone().map(|l| SideSnap {
                size: l.size,
                mtime_ms: l.mtime_ms,
                etag: None,
                hash: None,
            }),
        };
        if let Err(e) = self.upsert_baseline(rel, kind, local_snap, remote_snap) {
            tracing::warn!(error = %e, rel = %rel, "更新基线失败");
        }
    }

    // ------------------------------------------------------------------
    // 冲突
    // ------------------------------------------------------------------

    async fn exec_conflict(&self, action: &Action, rel: &RelPath) -> Outcome {
        let reason = action
            .detail
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("both_modified");
        let local_path = self.local_path(rel);
        let local_meta = std::fs::metadata(&local_path).ok().filter(|m| m.is_file());
        let remote_meta = match self.remote.stat(&self.remote_path(rel)).await {
            Ok(m) => m,
            Err(e) => return Outcome::Failed { err: e.into() },
        };
        let local_ok = local_meta.is_some();
        let remote_ok = remote_meta.as_ref().map(|m| !m.is_dir()).unwrap_or(false);

        if reason == "type_mismatch" || !local_ok || !remote_ok {
            self.record_conflict(action, rel, reason, &local_meta, &remote_meta);
            return Outcome::Done { bytes: 0 };
        }
        let (lm, rm) = (local_meta.expect("已检查"), remote_meta.expect("已检查"));

        match self.task.conflict_policy {
            ConflictPolicy::Ask => {
                self.record_conflict(action, rel, reason, &Some(lm), &Some(rm));
                Outcome::Done { bytes: 0 }
            }
            ConflictPolicy::KeepBoth => {
                let ts = trash::format_ts_compact(self.now());
                let conflict_rel = match rel.conflict_name("remote", &ts) {
                    Ok(r) => r,
                    Err(e) => return Outcome::Failed { err: e.into() },
                };
                match self.download_one(action, rel, &conflict_rel, false).await {
                    Outcome::Done { .. } => {}
                    other => return other,
                }
                match self.upload_one(action, rel, rel).await {
                    Outcome::Done { bytes } => Outcome::Done { bytes },
                    other => other,
                }
            }
            ConflictPolicy::NewerWins => {
                let local_m = mtime_ms(&lm);
                let remote_m = rm.mtime_ms;
                if local_m >= remote_m {
                    self.upload_one(action, rel, rel).await
                } else {
                    self.download_one(action, rel, rel, true).await
                }
            }
            ConflictPolicy::LocalWins => self.upload_one(action, rel, rel).await,
            ConflictPolicy::RemoteWins => self.download_one(action, rel, rel, true).await,
        }
    }

    fn record_conflict(
        &self,
        action: &Action,
        rel: &RelPath,
        reason: &str,
        local_meta: &Option<std::fs::Metadata>,
        remote_meta: &Option<cloudbox_proto::model::RemoteMeta>,
    ) {
        let now = self.now();
        let already = self
            .engine
            .store
            .find_open_conflict(&self.task_id, rel)
            .ok()
            .flatten();
        if already.is_some() {
            return;
        }
        let local = match local_meta {
            Some(m) => json!({ "size": m.len(), "mtime_ms": mtime_ms(m) }),
            None => Value::Null,
        };
        let remote = match remote_meta {
            Some(m) => json!({ "size": m.size, "mtime_ms": m.mtime_ms, "etag": m.etag }),
            None => Value::Null,
        };
        let c = Conflict {
            id: uuid::Uuid::now_v7().to_string(),
            task_id: self.task_id.clone(),
            run_id: Some(self.run_id.clone()),
            rel_path: rel.clone(),
            local,
            remote,
            reason: reason.to_string(),
            state: "open".to_string(),
            resolution: None,
            detected_at: now,
            resolved_at: None,
        };
        if let Err(e) = self.engine.store.insert_conflict(&c) {
            tracing::warn!(error = %e, "记录冲突失败");
            return;
        }
        let _ = action;
        self.engine.events.publish(Event::ConflictDetected {
            task_id: self.task_id.clone(),
            conflict_id: c.id,
            rel_path: rel.to_string(),
        });
    }
}

#[derive(Clone, Default)]
struct StreamShared {
    offset: u64,
    quota: Option<Value>,
    paused: bool,
    cancelled: bool,
    failed: Option<CoreError>,
    /// 上次把流式进度落库的时间（毫秒），500ms 节流
    last_db: i64,
}

struct StreamState {
    file: tokio::fs::File,
    offset: u64,
    total: u64,
    engine: Arc<Engine>,
    task_id: String,
    account_id: String,
    run_id: String,
    control: Arc<Control>,
    shared: Arc<Mutex<StreamShared>>,
    action_id: i64,
    rel: RelPath,
}

async fn fetch_range(
    remote: &dyn RemoteFs,
    path: &RemotePath,
    offset: u64,
    len: u64,
) -> std::result::Result<Vec<u8>, ProtoError> {
    let mut stream = remote.read_range(path, offset, Some(len)).await?;
    let mut out = Vec::with_capacity(len as usize);
    while let Some(chunk) = stream.next().await {
        let b = chunk?;
        out.extend_from_slice(&b);
        if out.len() as u64 > len {
            out.truncate(len as usize);
            break;
        }
    }
    if out.len() as u64 != len {
        return Err(ProtoError::Transient(format!(
            "下载数据被截断: 期望 {len} 字节，实得 {}",
            out.len()
        )));
    }
    Ok(out)
}

/// 供测试/工具使用：计算本地文件的哈希（与扫描一致）。
pub fn local_sha256(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}
