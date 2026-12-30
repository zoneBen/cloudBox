use rusqlite::{params, OptionalExtension};

use super::Store;
use crate::domain::{EntryKind, SideSnap, SyncEntry, Tombstone};
use crate::error::Result;
use cloudbox_proto::paths::RelPath;

impl Store {
    pub fn load_entries(&self, task_id: &str) -> Result<Vec<SyncEntry>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT rel_path, kind, local_size, local_mtime_ms, local_hash,
                    remote_size, remote_mtime_ms, remote_etag, remote_hash, last_synced_at, tombstone
             FROM sync_entries WHERE task_id=?1 ORDER BY rel_path",
        )?;
        let rows = stmt.query_map(params![task_id], |row| {
            let rel: String = row.get(0)?;
            let kind: String = row.get(1)?;
            let local_size: Option<i64> = row.get(2)?;
            let local_mtime: Option<i64> = row.get(3)?;
            let local_hash: Option<String> = row.get(4)?;
            let remote_size: Option<i64> = row.get(5)?;
            let remote_mtime: Option<i64> = row.get(6)?;
            let remote_etag: Option<String> = row.get(7)?;
            let remote_hash: Option<String> = row.get(8)?;
            let tomb: Option<String> = row.get(10)?;
            Ok((
                rel,
                kind,
                local_size,
                local_mtime,
                local_hash,
                remote_size,
                remote_mtime,
                remote_etag,
                remote_hash,
                row.get::<_, i64>(9)?,
                tomb,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                rel,
                kind,
                local_size,
                local_mtime,
                local_hash,
                remote_size,
                remote_mtime,
                remote_etag,
                remote_hash,
                last_synced_at,
                tomb,
            ) = r?;
            let Ok(rel_path) = RelPath::new(&rel) else {
                continue;
            };
            let local = match (local_size, local_mtime) {
                (Some(s), Some(m)) => Some(SideSnap {
                    size: s as u64,
                    mtime_ms: m,
                    etag: None,
                    hash: local_hash,
                }),
                _ => None,
            };
            let remote = match (remote_size, remote_mtime) {
                (Some(s), Some(m)) => Some(SideSnap {
                    size: s as u64,
                    mtime_ms: m,
                    etag: remote_etag,
                    hash: remote_hash,
                }),
                _ => None,
            };
            out.push(SyncEntry {
                task_id: task_id.to_string(),
                rel_path,
                kind: if kind == "dir" {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                },
                local,
                remote,
                last_synced_at,
                tombstone: tomb.as_deref().and_then(Tombstone::parse),
            });
        }
        Ok(out)
    }

    pub fn get_entry(&self, task_id: &str, rel: &RelPath) -> Result<Option<SyncEntry>> {
        let all = self.load_entries(task_id)?;
        Ok(all.into_iter().find(|e| &e.rel_path == rel))
    }

    pub fn upsert_entry(&self, e: &SyncEntry) -> Result<()> {
        let (ls, lm, lh) = match &e.local {
            Some(s) => (Some(s.size as i64), Some(s.mtime_ms), s.hash.clone()),
            None => (None, None, None),
        };
        let (rs, rm, re, rh) = match &e.remote {
            Some(s) => (
                Some(s.size as i64),
                Some(s.mtime_ms),
                s.etag.clone(),
                s.hash.clone(),
            ),
            None => (None, None, None, None),
        };
        self.lock().execute(
            "INSERT INTO sync_entries (task_id, rel_path, kind, local_size, local_mtime_ms, local_hash,
                remote_size, remote_mtime_ms, remote_etag, remote_hash, last_synced_at, tombstone)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
             ON CONFLICT(task_id, rel_path) DO UPDATE SET
                kind=excluded.kind, local_size=excluded.local_size, local_mtime_ms=excluded.local_mtime_ms,
                local_hash=excluded.local_hash, remote_size=excluded.remote_size,
                remote_mtime_ms=excluded.remote_mtime_ms, remote_etag=excluded.remote_etag,
                remote_hash=excluded.remote_hash, last_synced_at=excluded.last_synced_at,
                tombstone=excluded.tombstone",
            params![
                e.task_id,
                e.rel_path.as_str(),
                if e.kind == EntryKind::Dir { "dir" } else { "file" },
                ls,
                lm,
                lh,
                rs,
                rm,
                re,
                rh,
                e.last_synced_at,
                e.tombstone.map(|t| t.as_str())
            ],
        )?;
        Ok(())
    }

    pub fn delete_entry(&self, task_id: &str, rel: &RelPath) -> Result<()> {
        self.lock().execute(
            "DELETE FROM sync_entries WHERE task_id=?1 AND rel_path=?2",
            params![task_id, rel.as_str()],
        )?;
        Ok(())
    }

    pub fn delete_all_entries(&self, task_id: &str) -> Result<()> {
        self.lock().execute(
            "DELETE FROM sync_entries WHERE task_id=?1",
            params![task_id],
        )?;
        Ok(())
    }

    /// 供测试与未来 CLI 使用。
    pub fn count_entries(&self, task_id: &str) -> Result<i64> {
        let conn = self.lock();
        let n: Option<i64> = conn
            .query_row(
                "SELECT COUNT(*) FROM sync_entries WHERE task_id=?1",
                params![task_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(n.unwrap_or(0))
    }
}
