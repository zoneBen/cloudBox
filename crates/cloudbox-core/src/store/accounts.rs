use rusqlite::{params, OptionalExtension, Row};

use super::Store;
use crate::domain::{Account, AccountOptions, Protocol};
use crate::error::Result;

fn row_to_account(row: &Row<'_>) -> rusqlite::Result<Account> {
    let protocol: String = row.get(2)?;
    let options_json: String = row.get(7)?;
    Ok(Account {
        id: row.get(0)?,
        name: row.get(1)?,
        protocol: Protocol::parse(&protocol).unwrap_or(Protocol::Webdav),
        host: row.get(3)?,
        port: row.get::<_, i64>(4)? as u16,
        username: row.get(5)?,
        root_path: row.get(6)?,
        options: serde_json::from_str::<AccountOptions>(&options_json).unwrap_or_default(),
        enabled: row.get::<_, i64>(8)? != 0,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

const SELECT_COLS: &str =
    "id, name, protocol, host, port, username, root_path, options_json, enabled, created_at, updated_at";

impl Store {
    pub fn insert_account(&self, acc: &Account) -> Result<()> {
        let options_json = serde_json::to_string(&acc.options)?;
        self.lock().execute(
            "INSERT INTO accounts (id, name, protocol, host, port, username, root_path, options_json, enabled, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                acc.id,
                acc.name,
                acc.protocol.as_str(),
                acc.host,
                acc.port as i64,
                acc.username,
                acc.root_path,
                options_json,
                acc.enabled as i64,
                acc.created_at,
                acc.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn update_account(&self, acc: &Account) -> Result<()> {
        let options_json = serde_json::to_string(&acc.options)?;
        self.lock().execute(
            "UPDATE accounts SET name=?2, protocol=?3, host=?4, port=?5, username=?6, root_path=?7,
             options_json=?8, enabled=?9, updated_at=?10 WHERE id=?1",
            params![
                acc.id,
                acc.name,
                acc.protocol.as_str(),
                acc.host,
                acc.port as i64,
                acc.username,
                acc.root_path,
                options_json,
                acc.enabled as i64,
                acc.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn delete_account(&self, id: &str) -> Result<()> {
        self.lock()
            .execute("DELETE FROM accounts WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn get_account(&self, id: &str) -> Result<Option<Account>> {
        let sql = format!("SELECT {SELECT_COLS} FROM accounts WHERE id=?1");
        let conn = self.lock();
        Ok(conn
            .query_row(&sql, params![id], row_to_account)
            .optional()?)
    }

    pub fn find_account_by_name(&self, name: &str) -> Result<Option<Account>> {
        let sql = format!("SELECT {SELECT_COLS} FROM accounts WHERE name=?1");
        let conn = self.lock();
        Ok(conn
            .query_row(&sql, params![name], row_to_account)
            .optional()?)
    }

    pub fn list_accounts(&self) -> Result<Vec<Account>> {
        let sql = format!("SELECT {SELECT_COLS} FROM accounts ORDER BY created_at ASC, name ASC");
        let conn = self.lock();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_account)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn count_tasks_for_account(&self, account_id: &str) -> Result<i64> {
        let n: i64 = self.lock().query_row(
            "SELECT COUNT(*) FROM sync_tasks WHERE account_id=?1",
            params![account_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    // ---- secrets ----

    pub fn put_secret(
        &self,
        secret_ref: &str,
        nonce: &[u8],
        ciphertext: &[u8],
        now_ms: i64,
    ) -> Result<()> {
        self.lock().execute(
            "INSERT INTO secrets (secret_ref, nonce, ciphertext, updated_at) VALUES (?1,?2,?3,?4)
             ON CONFLICT(secret_ref) DO UPDATE SET nonce=excluded.nonce, ciphertext=excluded.ciphertext, updated_at=excluded.updated_at",
            params![secret_ref, nonce, ciphertext, now_ms],
        )?;
        Ok(())
    }

    pub fn get_secret(&self, secret_ref: &str) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                "SELECT nonce, ciphertext FROM secrets WHERE secret_ref=?1",
                params![secret_ref],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?)
    }

    pub fn delete_secret(&self, secret_ref: &str) -> Result<()> {
        self.lock().execute(
            "DELETE FROM secrets WHERE secret_ref=?1",
            params![secret_ref],
        )?;
        Ok(())
    }
}
