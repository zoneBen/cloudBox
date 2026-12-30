use rusqlite::{params, OptionalExtension};

use super::Store;
use crate::domain::{Direction, QuotaAdjustment, QuotaLimit, QuotaScope, RateLimit};
use crate::error::Result;

/// 用量历史行：`(day_key, scope_type, scope_id, upload, download)`。
pub type UsageRow = (String, QuotaScope, String, u64, u64);

/// `try_reserve` 的结果：成功返回允许的字节数；失败返回耗尽的维度。
pub enum ReserveResult {
    Allowed(u64),
    Exhausted {
        scope_type: QuotaScope,
        scope_id: String,
    },
}

impl Store {
    pub fn get_quota_limit(&self, scope: QuotaScope, scope_id: &str) -> Result<Option<QuotaLimit>> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT daily_limit_bytes, enabled FROM quota_limits WHERE scope_type=?1 AND scope_id=?2",
                params![scope.as_str(), scope_id],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?;
        Ok(row.map(|(limit, enabled)| QuotaLimit {
            scope_type: scope,
            scope_id: scope_id.to_string(),
            daily_limit_bytes: limit.max(0) as u64,
            enabled: enabled != 0,
        }))
    }

    pub fn list_quota_limits(&self) -> Result<Vec<QuotaLimit>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT scope_type, scope_id, daily_limit_bytes, enabled FROM quota_limits ORDER BY scope_type, scope_id",
        )?;
        let rows = stmt.query_map([], |r| {
            let st: String = r.get(0)?;
            Ok((
                st,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (st, id, limit, enabled) = row?;
            if let Some(scope) = QuotaScope::parse(&st) {
                out.push(QuotaLimit {
                    scope_type: scope,
                    scope_id: id,
                    daily_limit_bytes: limit.max(0) as u64,
                    enabled: enabled != 0,
                });
            }
        }
        Ok(out)
    }

    /// `limit = None` 或 `enabled = false` 删除限制。
    pub fn set_quota_limit(
        &self,
        scope: QuotaScope,
        scope_id: &str,
        daily_limit_bytes: Option<u64>,
        enabled: bool,
    ) -> Result<()> {
        let conn = self.lock();
        match daily_limit_bytes {
            Some(limit) if enabled => {
                conn.execute(
                    "INSERT INTO quota_limits (scope_type, scope_id, daily_limit_bytes, enabled) VALUES (?1,?2,?3,1)
                     ON CONFLICT(scope_type, scope_id) DO UPDATE SET daily_limit_bytes=excluded.daily_limit_bytes, enabled=1",
                    params![scope.as_str(), scope_id, limit as i64],
                )?;
            }
            _ => {
                conn.execute(
                    "DELETE FROM quota_limits WHERE scope_type=?1 AND scope_id=?2",
                    params![scope.as_str(), scope_id],
                )?;
            }
        }
        Ok(())
    }

    /// 预警扣：在单个事务内校验三维度剩余并按 `allowed` 同时记账。
    pub fn try_reserve(
        &self,
        day_key: &str,
        scopes: &[(QuotaScope, String)],
        direction: Direction,
        want: u64,
    ) -> Result<ReserveResult> {
        if want == 0 {
            return Ok(ReserveResult::Allowed(0));
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let mut allowed = want;
        let mut exhausted: Option<(QuotaScope, String)> = None;
        let mut any_limit = false;
        for (scope, scope_id) in scopes {
            let limit: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT daily_limit_bytes, enabled FROM quota_limits WHERE scope_type=?1 AND scope_id=?2",
                    params![scope.as_str(), scope_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((limit, enabled)) = limit else {
                continue;
            };
            if enabled == 0 {
                continue;
            }
            any_limit = true;
            let adj: i64 = tx.query_row(
                "SELECT COALESCE(SUM(extra_bytes),0) FROM quota_adjustments WHERE day_key=?1 AND scope_type=?2 AND scope_id=?3",
                params![day_key, scope.as_str(), scope_id],
                |r| r.get(0),
            )?;
            let used: i64 = tx.query_row(
                "SELECT COALESCE(SUM(bytes),0) FROM traffic_usage WHERE day_key=?1 AND scope_type=?2 AND scope_id=?3",
                params![day_key, scope.as_str(), scope_id],
                |r| r.get(0),
            )?;
            let effective = (limit + adj).max(0);
            let remaining = (effective - used).max(0) as u64;
            if remaining == 0 {
                exhausted = Some((*scope, scope_id.clone()));
                break;
            }
            if remaining < allowed {
                allowed = remaining;
            }
        }
        if let Some((scope_type, scope_id)) = exhausted {
            // 事务随 drop 回滚
            return Ok(ReserveResult::Exhausted {
                scope_type,
                scope_id,
            });
        }
        if any_limit && allowed > 0 {
            for (scope, scope_id) in scopes {
                tx.execute(
                    "INSERT INTO traffic_usage (day_key, scope_type, scope_id, direction, bytes)
                     VALUES (?1,?2,?3,?4,?5)
                     ON CONFLICT(day_key, scope_type, scope_id, direction)
                     DO UPDATE SET bytes = bytes + excluded.bytes",
                    params![
                        day_key,
                        scope.as_str(),
                        scope_id,
                        direction.as_str(),
                        allowed as i64
                    ],
                )?;
            }
        }
        tx.commit()?;
        Ok(ReserveResult::Allowed(allowed))
    }

    /// 回滚预扣（传输失败时），各维度同时扣减，下限 0。
    pub fn rollback_usage(
        &self,
        day_key: &str,
        scopes: &[(QuotaScope, String)],
        direction: Direction,
        n: u64,
    ) -> Result<()> {
        if n == 0 {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        for (scope, scope_id) in scopes {
            tx.execute(
                "UPDATE traffic_usage SET bytes = MAX(0, bytes - ?5)
                 WHERE day_key=?1 AND scope_type=?2 AND scope_id=?3 AND direction=?4",
                params![
                    day_key,
                    scope.as_str(),
                    scope_id,
                    direction.as_str(),
                    n as i64
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn quota_scope_usage(
        &self,
        day_key: &str,
        scope: QuotaScope,
        scope_id: &str,
    ) -> Result<(u64, u64)> {
        let conn = self.lock();
        let mut up = 0i64;
        let mut down = 0i64;
        let mut stmt = conn.prepare(
            "SELECT direction, bytes FROM traffic_usage WHERE day_key=?1 AND scope_type=?2 AND scope_id=?3",
        )?;
        let rows = stmt.query_map(params![day_key, scope.as_str(), scope_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (dir, bytes) = row?;
            if dir == "upload" {
                up += bytes;
            } else {
                down += bytes;
            }
        }
        Ok((up.max(0) as u64, down.max(0) as u64))
    }

    pub fn quota_adjustments_sum(
        &self,
        day_key: &str,
        scope: QuotaScope,
        scope_id: &str,
    ) -> Result<i64> {
        let conn = self.lock();
        let sum: i64 = conn.query_row(
            "SELECT COALESCE(SUM(extra_bytes),0) FROM quota_adjustments WHERE day_key=?1 AND scope_type=?2 AND scope_id=?3",
            params![day_key, scope.as_str(), scope_id],
            |r| r.get(0),
        )?;
        Ok(sum)
    }

    pub fn add_adjustment(&self, a: &QuotaAdjustment) -> Result<()> {
        self.lock().execute(
            "INSERT INTO quota_adjustments (id, day_key, scope_type, scope_id, extra_bytes, reason, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                a.id,
                a.day_key,
                a.scope_type.as_str(),
                a.scope_id,
                a.extra_bytes,
                a.reason,
                a.created_at
            ],
        )?;
        Ok(())
    }

    /// 用量记录：`(day_key, scope_type, scope_id, upload, download)`，按天升序。
    pub fn usage_history(&self, from_day: &str, to_day: &str) -> Result<Vec<UsageRow>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT day_key, scope_type, scope_id,
                    COALESCE(SUM(CASE WHEN direction='upload' THEN bytes ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN direction='download' THEN bytes ELSE 0 END),0)
             FROM traffic_usage WHERE day_key >= ?1 AND day_key <= ?2
             GROUP BY day_key, scope_type, scope_id ORDER BY day_key ASC, scope_type ASC, scope_id ASC",
        )?;
        let rows = stmt.query_map(params![from_day, to_day], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (day, st, id, up, down) = row?;
            if let Some(scope) = QuotaScope::parse(&st) {
                out.push((day, scope, id, up.max(0) as u64, down.max(0) as u64));
            }
        }
        Ok(out)
    }

    pub fn delete_usage_before(&self, day_key: &str) -> Result<u64> {
        let n = self.lock().execute(
            "DELETE FROM traffic_usage WHERE day_key < ?1",
            params![day_key],
        )?;
        Ok(n as u64)
    }

    // ---- 限速 ----

    pub fn list_rate_limits(&self) -> Result<Vec<RateLimit>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT scope_type, scope_id, upload_bps, download_bps FROM rate_limits ORDER BY scope_type, scope_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (st, id, up, down) = row?;
            if let Some(scope) = QuotaScope::parse(&st) {
                out.push(RateLimit {
                    scope_type: scope,
                    scope_id: id,
                    upload_bps: up.map(|v| v.max(0) as u64),
                    download_bps: down.map(|v| v.max(0) as u64),
                });
            }
        }
        Ok(out)
    }

    pub fn set_rate_limit(&self, rl: &RateLimit) -> Result<()> {
        let conn = self.lock();
        if rl.upload_bps.is_none() && rl.download_bps.is_none() {
            conn.execute(
                "DELETE FROM rate_limits WHERE scope_type=?1 AND scope_id=?2",
                params![rl.scope_type.as_str(), rl.scope_id],
            )?;
        } else {
            conn.execute(
                "INSERT INTO rate_limits (scope_type, scope_id, upload_bps, download_bps) VALUES (?1,?2,?3,?4)
                 ON CONFLICT(scope_type, scope_id) DO UPDATE SET
                   upload_bps=excluded.upload_bps, download_bps=excluded.download_bps",
                params![
                    rl.scope_type.as_str(),
                    rl.scope_id,
                    rl.upload_bps.map(|v| v as i64),
                    rl.download_bps.map(|v| v as i64)
                ],
            )?;
        }
        Ok(())
    }
}
