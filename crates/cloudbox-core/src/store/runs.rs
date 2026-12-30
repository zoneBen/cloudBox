use rusqlite::{params, OptionalExtension, Row};
use serde_json::Value;

use super::Store;
use crate::domain::{
    Action, ActionKind, ActionState, Checkpoint, Direction, Run, RunState, RunStats, Trigger,
};
use crate::error::Result;
use cloudbox_proto::paths::RelPath;

fn row_to_run(row: &Row<'_>) -> rusqlite::Result<Run> {
    let trigger: String = row.get(2)?;
    let state: String = row.get(3)?;
    let stats_json: String = row.get(5)?;
    let paused_reason: Option<String> = row.get(7)?;
    Ok(Run {
        id: row.get(0)?,
        task_id: row.get(1)?,
        trigger: Trigger::parse(&trigger).unwrap_or(Trigger::Manual),
        state: RunState::parse(&state).unwrap_or(RunState::Failed),
        plan_only: row.get::<_, i64>(4)? != 0,
        stats: serde_json::from_str::<RunStats>(&stats_json).unwrap_or_default(),
        error: row.get(6)?,
        paused_reason: paused_reason.and_then(|s| serde_json::from_str(&s).ok()),
        auto_resume: row.get::<_, i64>(8)? != 0,
        started_at: row.get(9)?,
        finished_at: row.get(10)?,
    })
}

const SELECT_COLS: &str =
    "id, task_id, trigger, state, plan_only, stats_json, error, paused_reason, auto_resume, started_at, finished_at";

fn row_to_action(row: &Row<'_>) -> rusqlite::Result<Action> {
    let rel: String = row.get(2)?;
    let kind: String = row.get(3)?;
    let state: String = row.get(4)?;
    let detail: Option<String> = row.get(7)?;
    Ok(Action {
        id: row.get(0)?,
        run_id: row.get(1)?,
        seq: row.get(5)?,
        rel_path: RelPath::new(&rel).unwrap_or_else(|_| RelPath::new("_invalid_").expect("常量")),
        kind: ActionKind::parse(&kind).unwrap_or(ActionKind::Skip),
        state: ActionState::parse(&state).unwrap_or(ActionState::Pending),
        bytes_total: row.get::<_, Option<i64>>(6)?.map(|v| v as u64),
        bytes_done: row.get::<_, i64>(8)? as u64,
        detail: detail
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Null),
        error: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

impl Store {
    pub fn insert_run(&self, run: &Run) -> Result<()> {
        self.lock().execute(
            "INSERT INTO sync_runs (id, task_id, trigger, state, plan_only, stats_json, error, paused_reason, auto_resume, started_at, finished_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                run.id,
                run.task_id,
                run.trigger.as_str(),
                run.state.as_str(),
                run.plan_only as i64,
                serde_json::to_string(&run.stats)?,
                run.error,
                run.paused_reason.as_ref().map(|v| v.to_string()),
                run.auto_resume as i64,
                run.started_at,
                run.finished_at
            ],
        )?;
        Ok(())
    }

    pub fn get_run(&self, id: &str) -> Result<Option<Run>> {
        let sql = format!("SELECT {SELECT_COLS} FROM sync_runs WHERE id=?1");
        let conn = self.lock();
        Ok(conn.query_row(&sql, params![id], row_to_run).optional()?)
    }

    pub fn list_runs(&self, task_id: &str, limit: u32) -> Result<Vec<Run>> {
        let sql = format!(
            "SELECT {SELECT_COLS} FROM sync_runs WHERE task_id=?1 ORDER BY started_at DESC, rowid DESC LIMIT ?2"
        );
        let conn = self.lock();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![task_id, limit as i64], row_to_run)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 同一任务未结束的 Run（活动或暂停）。
    pub fn find_unfinished_run(&self, task_id: &str) -> Result<Option<Run>> {
        let sql = format!(
            "SELECT {SELECT_COLS} FROM sync_runs WHERE task_id=?1 AND state IN
             ('queued','scanning','planning','running','paused_quota','paused_user','paused_safety','paused_error')
             ORDER BY started_at DESC LIMIT 1"
        );
        let conn = self.lock();
        Ok(conn
            .query_row(&sql, params![task_id], row_to_run)
            .optional()?)
    }

    pub fn list_runs_in_state(&self, state: RunState) -> Result<Vec<Run>> {
        let sql =
            format!("SELECT {SELECT_COLS} FROM sync_runs WHERE state=?1 ORDER BY started_at ASC");
        let conn = self.lock();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![state.as_str()], row_to_run)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 把上次进程遗留的活动 Run 标记为 `paused_error`（可恢复）。
    pub fn mark_stale_runs_paused(&self) -> Result<usize> {
        let n = self.lock().execute(
            "UPDATE sync_runs SET state='paused_error', error='进程重启，运行被中断', paused_reason=?1
             WHERE state IN ('queued','scanning','planning','running')",
            params![serde_json::json!({"reason":"process_restart"}).to_string()],
        )?;
        Ok(n)
    }

    pub fn set_run_state(
        &self,
        id: &str,
        state: RunState,
        paused_reason: Option<&Value>,
        error: Option<&str>,
    ) -> Result<()> {
        self.lock().execute(
            "UPDATE sync_runs SET state=?2, paused_reason=?3, error=?4 WHERE id=?1",
            params![
                id,
                state.as_str(),
                paused_reason.map(|v| v.to_string()),
                error
            ],
        )?;
        Ok(())
    }

    pub fn finish_run(
        &self,
        id: &str,
        state: RunState,
        stats: &RunStats,
        error: Option<&str>,
        finished_at: i64,
    ) -> Result<()> {
        self.lock().execute(
            "UPDATE sync_runs SET state=?2, stats_json=?3, error=?4, finished_at=?5 WHERE id=?1",
            params![
                id,
                state.as_str(),
                serde_json::to_string(stats)?,
                error,
                finished_at
            ],
        )?;
        Ok(())
    }

    pub fn set_run_stats(&self, id: &str, stats: &RunStats) -> Result<()> {
        self.lock().execute(
            "UPDATE sync_runs SET stats_json=?2 WHERE id=?1",
            params![id, serde_json::to_string(stats)?],
        )?;
        Ok(())
    }

    pub fn set_run_auto_resume(&self, id: &str, auto_resume: bool) -> Result<()> {
        self.lock().execute(
            "UPDATE sync_runs SET auto_resume=?2 WHERE id=?1",
            params![id, auto_resume as i64],
        )?;
        Ok(())
    }

    // ---- actions ----

    pub fn insert_actions(
        &self,
        run_id: &str,
        items: &[(RelPath, ActionKind, Option<u64>, Value)],
        now_ms: i64,
    ) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO sync_actions (run_id, seq, rel_path, kind, state, bytes_total, bytes_done, detail_json, updated_at)
                 VALUES (?1,?2,?3,?4,'pending',?5,0,?6,?7)",
            )?;
            for (seq, (rel, kind, bytes_total, detail)) in items.iter().enumerate() {
                stmt.execute(params![
                    run_id,
                    seq as i64,
                    rel.as_str(),
                    kind.as_str(),
                    bytes_total.map(|v| v as i64),
                    detail.to_string(),
                    now_ms
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_actions(&self, run_id: &str) -> Result<Vec<Action>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, run_id, rel_path, kind, state, seq, bytes_total, detail_json, bytes_done, error, updated_at
             FROM sync_actions WHERE run_id=?1 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![run_id], row_to_action)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn update_action(
        &self,
        id: i64,
        state: ActionState,
        bytes_done: u64,
        error: Option<&str>,
        now_ms: i64,
    ) -> Result<()> {
        self.lock().execute(
            "UPDATE sync_actions SET state=?2, bytes_done=?3, error=?4, updated_at=?5 WHERE id=?1",
            params![id, state.as_str(), bytes_done as i64, error, now_ms],
        )?;
        Ok(())
    }

    pub fn update_action_progress(&self, id: i64, bytes_done: u64, now_ms: i64) -> Result<()> {
        self.lock().execute(
            "UPDATE sync_actions SET bytes_done=?2, updated_at=?3 WHERE id=?1",
            params![id, bytes_done as i64, now_ms],
        )?;
        Ok(())
    }

    // ---- checkpoints ----

    pub fn get_checkpoint(
        &self,
        task_id: &str,
        rel: &RelPath,
        direction: Direction,
    ) -> Result<Option<Checkpoint>> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT task_id, rel_path, direction, offset, total_size, part_path, source_fp, day_key, created_at, updated_at
                 FROM transfer_checkpoints WHERE task_id=?1 AND rel_path=?2 AND direction=?3",
                params![task_id, rel.as_str(), direction.as_str()],
                |r| {
                    let rel: String = r.get(1)?;
                    let dir: String = r.get(2)?;
                    Ok((
                        r.get::<_, String>(0)?,
                        rel,
                        dir,
                        r.get::<_, i64>(3)? as u64,
                        r.get::<_, i64>(4)? as u64,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, i64>(8)?,
                        r.get::<_, i64>(9)?,
                    ))
                },
            )
            .optional()?;
        Ok(row.and_then(
            |(
                task_id,
                rel_s,
                dir_s,
                offset,
                total_size,
                part_path,
                source_fp,
                day_key,
                created_at,
                updated_at,
            )| {
                Some(Checkpoint {
                    task_id,
                    rel_path: RelPath::new(&rel_s).ok()?,
                    direction: Direction::parse(&dir_s)?,
                    offset,
                    total_size,
                    part_path,
                    source_fp,
                    day_key,
                    created_at,
                    updated_at,
                })
            },
        ))
    }

    pub fn upsert_checkpoint(&self, cp: &Checkpoint) -> Result<()> {
        self.lock().execute(
            "INSERT INTO transfer_checkpoints (task_id, rel_path, direction, offset, total_size, part_path, source_fp, day_key, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(task_id, rel_path, direction) DO UPDATE SET
               offset=excluded.offset, total_size=excluded.total_size, part_path=excluded.part_path,
               source_fp=excluded.source_fp, day_key=excluded.day_key, updated_at=excluded.updated_at",
            params![
                cp.task_id,
                cp.rel_path.as_str(),
                cp.direction.as_str(),
                cp.offset as i64,
                cp.total_size as i64,
                cp.part_path,
                cp.source_fp,
                cp.day_key,
                cp.created_at,
                cp.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn delete_checkpoint(
        &self,
        task_id: &str,
        rel: &RelPath,
        direction: Direction,
    ) -> Result<()> {
        self.lock().execute(
            "DELETE FROM transfer_checkpoints WHERE task_id=?1 AND rel_path=?2 AND direction=?3",
            params![task_id, rel.as_str(), direction.as_str()],
        )?;
        Ok(())
    }

    pub fn delete_task_checkpoints(&self, task_id: &str) -> Result<()> {
        self.lock().execute(
            "DELETE FROM transfer_checkpoints WHERE task_id=?1",
            params![task_id],
        )?;
        Ok(())
    }
}
