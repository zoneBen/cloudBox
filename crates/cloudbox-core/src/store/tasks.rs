use rusqlite::{params, OptionalExtension, Row};

use super::Store;
use crate::domain::{ConflictPolicy, DeletePolicy, FilterConfig, Schedule, SyncMode, SyncTask};
use crate::error::Result;

fn row_to_task(row: &Row<'_>) -> rusqlite::Result<SyncTask> {
    let mode: String = row.get(4)?;
    let conflict: String = row.get(5)?;
    let on_local: String = row.get(6)?;
    let on_remote: String = row.get(7)?;
    let filters_json: String = row.get(10)?;
    let schedule_json: String = row.get(11)?;
    Ok(SyncTask {
        id: row.get(0)?,
        name: row.get(1)?,
        account_id: row.get(2)?,
        local_path: row.get(3)?,
        remote_path: row.get(8)?,
        mode: SyncMode::parse(&mode).unwrap_or(SyncMode::TwoWay),
        conflict_policy: ConflictPolicy::parse(&conflict).unwrap_or(ConflictPolicy::KeepBoth),
        on_local_delete: DeletePolicy::parse(&on_local).unwrap_or(DeletePolicy::Trash),
        on_remote_delete: DeletePolicy::parse(&on_remote).unwrap_or(DeletePolicy::Trash),
        trash_retention_days: row.get(9)?,
        trash_max_bytes: row.get(12)?,
        filters: serde_json::from_str::<FilterConfig>(&filters_json).unwrap_or_default(),
        schedule: serde_json::from_str::<Schedule>(&schedule_json).unwrap_or(Schedule::Manual),
        max_delete_ratio: row.get(13)?,
        max_delete_count: row.get::<_, i64>(14)? as u32,
        enabled: row.get::<_, i64>(15)? != 0,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
    })
}

const SELECT_COLS: &str = "id, name, account_id, local_path, mode, conflict_policy, on_local_delete, on_remote_delete, remote_path, trash_retention_days, filters_json, schedule_json, trash_max_bytes, max_delete_ratio, max_delete_count, enabled, created_at, updated_at";

impl Store {
    pub fn insert_task(&self, t: &SyncTask) -> Result<()> {
        self.lock().execute(
            "INSERT INTO sync_tasks (id, name, account_id, local_path, mode, conflict_policy, on_local_delete, on_remote_delete, remote_path, trash_retention_days, filters_json, schedule_json, trash_max_bytes, max_delete_ratio, max_delete_count, enabled, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
            params![
                t.id,
                t.name,
                t.account_id,
                t.local_path,
                t.mode.as_str(),
                t.conflict_policy.as_str(),
                t.on_local_delete.as_str(),
                t.on_remote_delete.as_str(),
                t.remote_path,
                t.trash_retention_days,
                serde_json::to_string(&t.filters)?,
                serde_json::to_string(&t.schedule)?,
                t.trash_max_bytes,
                t.max_delete_ratio,
                t.max_delete_count as i64,
                t.enabled as i64,
                t.created_at,
                t.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn update_task(&self, t: &SyncTask) -> Result<()> {
        self.lock().execute(
            "UPDATE sync_tasks SET name=?2, account_id=?3, local_path=?4, mode=?5, conflict_policy=?6,
             on_local_delete=?7, on_remote_delete=?8, remote_path=?9, trash_retention_days=?10,
             filters_json=?11, schedule_json=?12, trash_max_bytes=?13, max_delete_ratio=?14,
             max_delete_count=?15, enabled=?16, updated_at=?17 WHERE id=?1",
            params![
                t.id,
                t.name,
                t.account_id,
                t.local_path,
                t.mode.as_str(),
                t.conflict_policy.as_str(),
                t.on_local_delete.as_str(),
                t.on_remote_delete.as_str(),
                t.remote_path,
                t.trash_retention_days,
                serde_json::to_string(&t.filters)?,
                serde_json::to_string(&t.schedule)?,
                t.trash_max_bytes,
                t.max_delete_ratio,
                t.max_delete_count as i64,
                t.enabled as i64,
                t.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn delete_task(&self, id: &str) -> Result<()> {
        self.lock()
            .execute("DELETE FROM sync_tasks WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn get_task(&self, id: &str) -> Result<Option<SyncTask>> {
        let sql = format!("SELECT {SELECT_COLS} FROM sync_tasks WHERE id=?1");
        let conn = self.lock();
        Ok(conn.query_row(&sql, params![id], row_to_task).optional()?)
    }

    pub fn find_task_by_name(&self, name: &str) -> Result<Option<SyncTask>> {
        let sql = format!("SELECT {SELECT_COLS} FROM sync_tasks WHERE name=?1");
        let conn = self.lock();
        Ok(conn
            .query_row(&sql, params![name], row_to_task)
            .optional()?)
    }

    pub fn list_tasks(&self) -> Result<Vec<SyncTask>> {
        let sql = format!("SELECT {SELECT_COLS} FROM sync_tasks ORDER BY created_at ASC, name ASC");
        let conn = self.lock();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_task)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }
}
