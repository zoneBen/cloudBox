use rusqlite::{params, OptionalExtension, Row};
use serde_json::Value;

use super::Store;
use crate::domain::Conflict;
use crate::error::Result;
use cloudbox_proto::paths::RelPath;

fn row_to_conflict(row: &Row<'_>) -> rusqlite::Result<Conflict> {
    let rel: String = row.get(3)?;
    let local_json: String = row.get(4)?;
    let remote_json: String = row.get(5)?;
    Ok(Conflict {
        id: row.get(0)?,
        task_id: row.get(1)?,
        run_id: row.get(2)?,
        rel_path: RelPath::new(&rel).unwrap_or_else(|_| RelPath::new("_invalid_").expect("常量")),
        local: serde_json::from_str(&local_json).unwrap_or(Value::Null),
        remote: serde_json::from_str(&remote_json).unwrap_or(Value::Null),
        reason: row.get(6)?,
        state: row.get(7)?,
        resolution: row.get(8)?,
        detected_at: row.get(9)?,
        resolved_at: row.get(10)?,
    })
}

const COLS: &str = "id, task_id, run_id, rel_path, local_json, remote_json, reason, state, resolution, detected_at, resolved_at";

impl Store {
    pub fn insert_conflict(&self, c: &Conflict) -> Result<()> {
        self.lock().execute(
            "INSERT INTO conflicts (id, task_id, run_id, rel_path, local_json, remote_json, reason, state, resolution, detected_at, resolved_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                c.id,
                c.task_id,
                c.run_id,
                c.rel_path.as_str(),
                c.local.to_string(),
                c.remote.to_string(),
                c.reason,
                c.state,
                c.resolution,
                c.detected_at,
                c.resolved_at
            ],
        )?;
        Ok(())
    }

    pub fn get_conflict(&self, id: &str) -> Result<Option<Conflict>> {
        let sql = format!("SELECT {COLS} FROM conflicts WHERE id=?1");
        let conn = self.lock();
        Ok(conn
            .query_row(&sql, params![id], row_to_conflict)
            .optional()?)
    }

    pub fn find_open_conflict(&self, task_id: &str, rel: &RelPath) -> Result<Option<Conflict>> {
        let sql = format!(
            "SELECT {COLS} FROM conflicts WHERE task_id=?1 AND rel_path=?2 AND state='open' LIMIT 1"
        );
        let conn = self.lock();
        Ok(conn
            .query_row(&sql, params![task_id, rel.as_str()], row_to_conflict)
            .optional()?)
    }

    pub fn list_conflicts(&self, task_id: Option<&str>) -> Result<Vec<Conflict>> {
        let conn = self.lock();
        let mut out = Vec::new();
        match task_id {
            Some(t) => {
                let sql = format!(
                    "SELECT {COLS} FROM conflicts WHERE task_id=?1 ORDER BY detected_at DESC"
                );
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(params![t], row_to_conflict)?;
                for r in rows {
                    out.push(r?);
                }
            }
            None => {
                let sql = format!("SELECT {COLS} FROM conflicts ORDER BY detected_at DESC");
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map([], row_to_conflict)?;
                for r in rows {
                    out.push(r?);
                }
            }
        }
        Ok(out)
    }

    pub fn resolve_conflict_row(&self, id: &str, resolution: &str, now_ms: i64) -> Result<bool> {
        let n = self.lock().execute(
            "UPDATE conflicts SET state='resolved', resolution=?2, resolved_at=?3 WHERE id=?1 AND state='open'",
            params![id, resolution, now_ms],
        )?;
        Ok(n > 0)
    }
}
