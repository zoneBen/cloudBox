//! SQLite 存储层（rusqlite，单连接 + WAL）。各子模块以 `impl Store` 扩展。

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::Connection;

use crate::error::{CoreError, Result};

mod accounts;
mod conflicts;
mod entries;
pub mod quota;
mod runs;
mod settings;
mod tasks;
mod trash;

const MIGRATIONS: &[(i64, &str)] = &[(1, include_str!("migrations/0001_init.sql"))];

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at INTEGER NOT NULL
            );",
        )?;
        for (version, sql) in MIGRATIONS {
            let applied: Option<i64> = conn
                .query_row(
                    "SELECT version FROM schema_migrations WHERE version = ?1",
                    [version],
                    |r| r.get(0),
                )
                .ok();
            if applied.is_none() {
                let tx = conn.transaction()?;
                tx.execute_batch(sql)
                    .map_err(|e| CoreError::internal(format!("执行迁移 {version} 失败: {e}")))?;
                tx.execute(
                    "INSERT INTO schema_migrations(version, applied_at) VALUES (?1, strftime('%s','now')*1000)",
                    [version],
                )?;
                tx.commit()?;
            }
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_apply_once() {
        let dir = std::env::temp_dir().join(format!("cb-store-test-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("t.db");
        {
            let _s = Store::open(&db).unwrap();
        }
        // 再次打开不应重复执行迁移
        {
            let s = Store::open(&db).unwrap();
            let v: i64 = s
                .lock()
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(v, 1);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn foreign_keys_enforced() {
        let s = Store::open_in_memory().unwrap();
        let res = s.lock().execute(
            "INSERT INTO sync_tasks(id,name,account_id,local_path,mode,created_at,updated_at)
             VALUES ('t1','n','missing-account','/tmp','two_way',1,1)",
            [],
        );
        assert!(res.is_err(), "外键约束应阻止引用不存在的账户");
    }
}
