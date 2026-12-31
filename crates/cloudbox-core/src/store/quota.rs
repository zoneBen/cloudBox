use rusqlite::{params, OptionalExtension, Transaction};

use super::Store;
use crate::domain::{Direction, QuotaAdjustment, QuotaLimit, QuotaScope, RateLimit};
use crate::error::Result;

/// 用量历史行：`(day_key, scope_type, scope_id, upload, download)`。
pub type UsageRow = (String, QuotaScope, String, u64, u64);

/// `try_reserve` 的结果：成功返回允许的字节数；失败返回耗尽的作用域与限额维度
/// （`total` 总流量 / `upload` 上行 / `download` 下行）。
/// quota_limits 行：(总流量, 上行, 下行, enabled)
type QuotaLimitRow = (Option<i64>, Option<i64>, Option<i64>, i64);

pub enum ReserveResult {
    Allowed(u64),
    Exhausted {
        scope_type: QuotaScope,
        scope_id: String,
        dimension: String,
    },
}

fn opt_limit(v: Option<i64>) -> Option<u64> {
    v.filter(|x| *x > 0).map(|x| x as u64)
}

fn row_to_limit(
    scope: QuotaScope,
    scope_id: String,
    total: Option<i64>,
    upload: Option<i64>,
    download: Option<i64>,
    enabled: i64,
) -> QuotaLimit {
    QuotaLimit {
        scope_type: scope,
        scope_id,
        daily_limit_bytes: opt_limit(total),
        upload_limit_bytes: opt_limit(upload),
        download_limit_bytes: opt_limit(download),
        enabled: enabled != 0,
    }
}

impl Store {
    pub fn get_quota_limit(&self, scope: QuotaScope, scope_id: &str) -> Result<Option<QuotaLimit>> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT daily_limit_bytes, upload_limit_bytes, download_limit_bytes, enabled
                 FROM quota_limits WHERE scope_type=?1 AND scope_id=?2",
                params![scope.as_str(), scope_id],
                |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()?;
        Ok(row.map(|(t, up, down, enabled)| {
            row_to_limit(scope, scope_id.to_string(), t, up, down, enabled)
        }))
    }

    pub fn list_quota_limits(&self) -> Result<Vec<QuotaLimit>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT scope_type, scope_id, daily_limit_bytes, upload_limit_bytes, download_limit_bytes, enabled
             FROM quota_limits ORDER BY scope_type, scope_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (st, id, total, up, down, enabled) = row?;
            if let Some(scope) = QuotaScope::parse(&st) {
                out.push(row_to_limit(scope, id, total, up, down, enabled));
            }
        }
        Ok(out)
    }

    /// 设置某作用域的每日额度（三个维度均为 `None` 时删除该行 = 全部不限）。
    pub fn set_quota_limit(
        &self,
        scope: QuotaScope,
        scope_id: &str,
        daily_limit_bytes: Option<u64>,
        upload_limit_bytes: Option<u64>,
        download_limit_bytes: Option<u64>,
    ) -> Result<()> {
        let conn = self.lock();
        if daily_limit_bytes.is_none()
            && upload_limit_bytes.is_none()
            && download_limit_bytes.is_none()
        {
            conn.execute(
                "DELETE FROM quota_limits WHERE scope_type=?1 AND scope_id=?2",
                params![scope.as_str(), scope_id],
            )?;
            return Ok(());
        }
        conn.execute(
            "INSERT INTO quota_limits (scope_type, scope_id, daily_limit_bytes, upload_limit_bytes, download_limit_bytes, enabled)
             VALUES (?1,?2,?3,?4,?5,1)
             ON CONFLICT(scope_type, scope_id) DO UPDATE SET
               daily_limit_bytes=excluded.daily_limit_bytes,
               upload_limit_bytes=excluded.upload_limit_bytes,
               download_limit_bytes=excluded.download_limit_bytes,
               enabled=1",
            params![
                scope.as_str(),
                scope_id,
                daily_limit_bytes.map(|v| v as i64),
                upload_limit_bytes.map(|v| v as i64),
                download_limit_bytes.map(|v| v as i64),
            ],
        )?;
        Ok(())
    }

    /// 单个作用域在指定方向、指定 `want` 下的约束结果：
    /// `None` = 未配置任何限额；`Some(Exhausted)` = 某维度已耗尽；`Some(Allowed(cap))` = 受约束后的允许量。
    fn scope_constraint(
        tx: &Transaction<'_>,
        day_key: &str,
        scope: QuotaScope,
        scope_id: &str,
        dir: Direction,
        want: u64,
    ) -> rusqlite::Result<Option<ReserveResult>> {
        let limit: Option<QuotaLimitRow> = tx
            .query_row(
                "SELECT daily_limit_bytes, upload_limit_bytes, download_limit_bytes, enabled
                 FROM quota_limits WHERE scope_type=?1 AND scope_id=?2",
                params![scope.as_str(), scope_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((total, up_limit, down_limit, enabled)) = limit else {
            return Ok(None);
        };
        if enabled == 0 || (total.is_none() && up_limit.is_none() && down_limit.is_none()) {
            return Ok(None);
        }
        let (used_up, used_down): (i64, i64) = tx.query_row(
            "SELECT
               COALESCE(SUM(CASE WHEN direction='upload' THEN bytes ELSE 0 END),0),
               COALESCE(SUM(CASE WHEN direction='download' THEN bytes ELSE 0 END),0)
             FROM traffic_usage WHERE day_key=?1 AND scope_type=?2 AND scope_id=?3",
            params![day_key, scope.as_str(), scope_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let used_total = used_up.max(0) + used_down.max(0);
        let mut allowed = want;

        // 1) 总流量上限（一次性调整只作用于总流量维度）
        if let Some(total) = total {
            let adj: i64 = tx.query_row(
                "SELECT COALESCE(SUM(extra_bytes),0) FROM quota_adjustments
                 WHERE day_key=?1 AND scope_type=?2 AND scope_id=?3",
                params![day_key, scope.as_str(), scope_id],
                |r| r.get(0),
            )?;
            let effective = (total + adj).max(0);
            let remaining = (effective - used_total).max(0) as u64;
            if remaining == 0 {
                return Ok(Some(ReserveResult::Exhausted {
                    scope_type: scope,
                    scope_id: scope_id.to_string(),
                    dimension: "total".to_string(),
                }));
            }
            allowed = allowed.min(remaining);
        }

        // 2) 方向上限（上行 / 下行 各自独立）
        match dir {
            Direction::Upload => {
                if let Some(l) = up_limit {
                    let remaining = (l.max(0) - used_up.max(0)).max(0) as u64;
                    if remaining == 0 {
                        return Ok(Some(ReserveResult::Exhausted {
                            scope_type: scope,
                            scope_id: scope_id.to_string(),
                            dimension: "upload".to_string(),
                        }));
                    }
                    allowed = allowed.min(remaining);
                }
            }
            Direction::Download => {
                if let Some(l) = down_limit {
                    let remaining = (l.max(0) - used_down.max(0)).max(0) as u64;
                    if remaining == 0 {
                        return Ok(Some(ReserveResult::Exhausted {
                            scope_type: scope,
                            scope_id: scope_id.to_string(),
                            dimension: "download".to_string(),
                        }));
                    }
                    allowed = allowed.min(remaining);
                }
            }
        }
        Ok(Some(ReserveResult::Allowed(allowed)))
    }

    /// 预扣：在单个事务内校验各作用域的总/上行/下行剩余并按最终 `allowed` 同时记账。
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
        let mut any_limit = false;
        for (scope, scope_id) in scopes {
            match Self::scope_constraint(&tx, day_key, *scope, scope_id, direction, allowed)? {
                None => {}
                Some(ReserveResult::Exhausted {
                    scope_type,
                    scope_id,
                    dimension,
                }) => {
                    // 事务随 drop 回滚；不写账
                    drop(tx);
                    return Ok(ReserveResult::Exhausted {
                        scope_type,
                        scope_id,
                        dimension,
                    });
                }
                Some(ReserveResult::Allowed(capped)) => {
                    any_limit = true;
                    allowed = capped.min(allowed);
                }
            }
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
