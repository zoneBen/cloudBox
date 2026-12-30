use rusqlite::{params, OptionalExtension, Row};
use serde_json::Value;

use super::Store;
use crate::domain::{EntryKind, TrashEntry, TrashOrigin, TrashSide};
use crate::error::Result;
use cloudbox_proto::paths::RelPath;

fn row_to_trash(row: &Row<'_>) -> rusqlite::Result<TrashEntry> {
    let side: String = row.get(2)?;
    let rel: String = row.get(4)?;
    let kind: String = row.get(5)?;
    let origin: String = row.get(6)?;
    let meta_json: String = row.get(9)?;
    Ok(TrashEntry {
        id: row.get(0)?,
        task_id: row.get(1)?,
        side: if side == "remote" {
            TrashSide::Remote
        } else {
            TrashSide::Local
        },
        trash_id: row.get(3)?,
        original_rel_path: RelPath::new(&rel)
            .unwrap_or_else(|_| RelPath::new("_invalid_").expect("常量")),
        kind: if kind == "dir" {
            EntryKind::Dir
        } else {
            EntryKind::File
        },
        origin: TrashOrigin::parse(&origin).unwrap_or(TrashOrigin::Manual),
        size_bytes: row.get(7)?,
        sha256: row.get(8)?,
        meta: serde_json::from_str(&meta_json).unwrap_or(Value::Null),
        state: row.get(10)?,
        deleted_at: row.get(11)?,
        resolved_at: row.get(12)?,
    })
}

const COLS: &str = "id, task_id, side, trash_id, original_rel_path, kind, origin, size_bytes, sha256, meta_json, state, deleted_at, resolved_at";

impl Store {
    pub fn insert_trash_entry(&self, t: &TrashEntry) -> Result<()> {
        self.lock().execute(
            "INSERT INTO trash_entries (id, task_id, side, trash_id, original_rel_path, kind, origin, size_bytes, sha256, meta_json, state, deleted_at, resolved_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                t.id,
                t.task_id,
                t.side.as_str(),
                t.trash_id,
                t.original_rel_path.as_str(),
                if t.kind == EntryKind::Dir { "dir" } else { "file" },
                t.origin.as_str(),
                t.size_bytes,
                t.sha256,
                t.meta.to_string(),
                t.state,
                t.deleted_at,
                t.resolved_at
            ],
        )?;
        Ok(())
    }

    pub fn get_trash_entry(&self, id: &str) -> Result<Option<TrashEntry>> {
        let sql = format!("SELECT {COLS} FROM trash_entries WHERE id=?1");
        let conn = self.lock();
        Ok(conn.query_row(&sql, params![id], row_to_trash).optional()?)
    }

    pub fn list_trash(
        &self,
        task_id: Option<&str>,
        side: Option<TrashSide>,
        state: Option<&str>,
    ) -> Result<Vec<TrashEntry>> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {COLS} FROM trash_entries
             WHERE (?1 IS NULL OR task_id = ?1)
               AND (?2 IS NULL OR side = ?2)
               AND (?3 IS NULL OR state = ?3)
             ORDER BY deleted_at DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![task_id, side.map(|s| s.as_str()), state],
            row_to_trash,
        )?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_present_trash_for_task(&self, task_id: &str) -> Result<Vec<TrashEntry>> {
        let conn = self.lock();
        let sql = format!(
            "SELECT {COLS} FROM trash_entries WHERE task_id=?1 AND state='present' ORDER BY deleted_at ASC, id ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![task_id], row_to_trash)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn update_trash_state(
        &self,
        id: &str,
        state: &str,
        resolved_at: Option<i64>,
    ) -> Result<()> {
        self.lock().execute(
            "UPDATE trash_entries SET state=?2, resolved_at=?3 WHERE id=?1",
            params![id, state, resolved_at],
        )?;
        Ok(())
    }
}
