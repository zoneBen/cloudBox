//! 流量配额：全局 / 账户 / 任务三维度每日额度，预扣-回滚记账，日切计算。

use std::str::FromStr;
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};

use crate::clock::Clock;
use crate::domain::{
    AdjustmentInput, DailyUsage, Direction, QuotaAdjustment, QuotaScope, QuotaScopeStatus,
    QuotaStatus,
};
use crate::error::{codes, CoreError, Result};
use crate::store::quota::ReserveResult;
use crate::store::Store;

#[derive(Debug, Clone)]
pub struct QuotaExhausted {
    pub scope_type: QuotaScope,
    pub scope_id: String,
    pub day_key: String,
    /// `total`（总流量）| `upload`（上行）| `download`（下行）
    pub dimension: String,
}

impl QuotaExhausted {
    pub fn to_value(&self) -> Value {
        json!({
            "scope_type": self.scope_type.as_str(),
            "scope_id": self.scope_id,
            "day_key": self.day_key,
            "dimension": self.dimension,
        })
    }

    pub fn to_error(&self) -> CoreError {
        self.clone().into()
    }
}

/// 一次成功预扣的凭据：回滚时必须使用同一个 `day_key`。
#[derive(Debug, Clone)]
pub struct Reservation {
    pub day_key: String,
    pub allowed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct QuotaParams {
    tz: Tz,
    tz_name: String,
    reset_hour: u32,
}

#[derive(Clone)]
pub struct QuotaManager {
    store: Arc<Store>,
    clock: Arc<dyn Clock>,
    params: Arc<RwLock<QuotaParams>>,
}

/// 解析时区名（空/非法时使用系统时区，再退回 UTC）。
pub fn resolve_tz(name: &str) -> (Tz, String) {
    let trimmed = name.trim();
    if !trimmed.is_empty() {
        if let Ok(tz) = Tz::from_str(trimmed) {
            return (tz, trimmed.to_string());
        }
    }
    if let Ok(sys) = iana_time_zone::get_timezone() {
        if let Ok(tz) = Tz::from_str(&sys) {
            return (tz, sys);
        }
    }
    (Tz::UTC, "UTC".to_string())
}

impl QuotaManager {
    pub fn new(store: Arc<Store>, clock: Arc<dyn Clock>, tz_name: &str, reset_hour: u32) -> Self {
        let (tz, effective_name) = resolve_tz(tz_name);
        Self {
            store,
            clock,
            params: Arc::new(RwLock::new(QuotaParams {
                tz,
                tz_name: effective_name,
                reset_hour: reset_hour.min(23),
            })),
        }
    }

    fn params(&self) -> QuotaParams {
        self.params
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 修改时区 / 重置小时（设置变更后立即生效）。
    pub fn reconfigure(&self, tz_name: &str, reset_hour: u32) {
        let (tz, effective_name) = resolve_tz(tz_name);
        *self.params.write().unwrap_or_else(|e| e.into_inner()) = QuotaParams {
            tz,
            tz_name: effective_name,
            reset_hour: reset_hour.min(23),
        };
    }

    pub fn tz(&self) -> Tz {
        self.params().tz
    }

    pub fn tz_name(&self) -> String {
        self.params().tz_name
    }

    pub fn reset_hour(&self) -> u32 {
        self.params().reset_hour
    }

    /// `day_key = (now(tz) - reset_hour 小时) 的 YYYY-MM-DD`。
    pub fn day_key_at(&self, now_ms: i64) -> String {
        let p = self.params();
        let utc = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_default();
        let local = utc.with_timezone(&p.tz) - Duration::hours(p.reset_hour as i64);
        local.format("%Y-%m-%d").to_string()
    }

    pub fn day_key(&self) -> String {
        self.day_key_at(self.clock.now_ms())
    }

    pub fn scopes_for(task_id: &str, account_id: &str) -> Vec<(QuotaScope, String)> {
        vec![
            (QuotaScope::Global, String::new()),
            (QuotaScope::Account, account_id.to_string()),
            (QuotaScope::Task, task_id.to_string()),
        ]
    }

    /// 预扣：成功返回本次允许的字节数（可小于 `want`）；额度耗尽返回 `QUOTA_EXHAUSTED`。
    pub fn reserve(
        &self,
        task_id: &str,
        account_id: &str,
        direction: Direction,
        want: u64,
    ) -> Result<Reservation> {
        let day_key = self.day_key();
        let scopes = Self::scopes_for(task_id, account_id);
        match self.store.try_reserve(&day_key, &scopes, direction, want)? {
            ReserveResult::Allowed(allowed) => Ok(Reservation { day_key, allowed }),
            ReserveResult::Exhausted {
                scope_type,
                scope_id,
                dimension,
            } => Err(QuotaExhausted {
                scope_type,
                scope_id,
                day_key,
                dimension,
            }
            .into()),
        }
    }

    pub fn is_exhausted(err: &CoreError) -> bool {
        err.is(codes::QUOTA_EXHAUSTED)
    }

    /// 回滚未消耗的预扣字节。
    pub fn rollback(
        &self,
        task_id: &str,
        account_id: &str,
        direction: Direction,
        reservation: &Reservation,
        n: u64,
    ) -> Result<()> {
        let scopes = Self::scopes_for(task_id, account_id);
        self.store
            .rollback_usage(&reservation.day_key, &scopes, direction, n)
    }

    pub fn status(&self) -> Result<QuotaStatus> {
        let day_key = self.day_key();
        let limits = self.store.list_quota_limits()?;
        let mut scopes = Vec::new();
        for limit in limits.into_iter().filter(|l| l.enabled) {
            let (up, down) =
                self.store
                    .quota_scope_usage(&day_key, limit.scope_type, &limit.scope_id)?;
            let adjusted =
                self.store
                    .quota_adjustments_sum(&day_key, limit.scope_type, &limit.scope_id)?;
            let used = up + down;
            // 一次性调整只作用于“总流量”限额
            let remaining = limit.daily_limit_bytes.map(|l| {
                let effective = (l as i64 + adjusted).max(0) as u64;
                effective.saturating_sub(used)
            });
            let upload_remaining = limit.upload_limit_bytes.map(|l| l.saturating_sub(up));
            let download_remaining = limit.download_limit_bytes.map(|l| l.saturating_sub(down));
            scopes.push(QuotaScopeStatus {
                scope_type: limit.scope_type,
                scope_id: limit.scope_id,
                limit: limit.daily_limit_bytes,
                upload_limit: limit.upload_limit_bytes,
                download_limit: limit.download_limit_bytes,
                adjusted,
                used_upload: up,
                used_download: down,
                used,
                remaining,
                upload_remaining,
                download_remaining,
            });
        }
        scopes.sort_by_key(|s| {
            (
                match s.scope_type {
                    QuotaScope::Global => 0,
                    QuotaScope::Account => 1,
                    QuotaScope::Task => 2,
                },
                s.scope_id.clone(),
            )
        });
        let p = self.params();
        Ok(QuotaStatus {
            day_key,
            tz: p.tz_name,
            reset_hour: p.reset_hour,
            scopes,
        })
    }

    /// 设置/修改某作用域的每日额度：总流量、上行、下行三个维度各自独立（None = 不限）。
    /// 三者都为 None 时删除该作用域的限制。
    pub fn set_limit(
        &self,
        scope: QuotaScope,
        scope_id: &str,
        daily_limit_bytes: Option<u64>,
        upload_limit_bytes: Option<u64>,
        download_limit_bytes: Option<u64>,
    ) -> Result<()> {
        if scope == QuotaScope::Global {
            scope_id_check(scope_id)?;
        } else if scope_id.trim().is_empty() {
            return Err(CoreError::validation("该维度必须指定 scope_id"));
        }
        for (name, v) in [
            ("总流量", daily_limit_bytes),
            ("上行", upload_limit_bytes),
            ("下行", download_limit_bytes),
        ] {
            if let Some(limit) = v {
                if limit == 0 {
                    return Err(CoreError::validation(format!(
                        "{name}每日额度必须大于 0；取消该维度限制请传 null"
                    )));
                }
            }
        }
        self.store.set_quota_limit(
            scope,
            scope_id,
            daily_limit_bytes,
            upload_limit_bytes,
            download_limit_bytes,
        )
    }

    pub fn adjust(&self, input: &AdjustmentInput) -> Result<QuotaAdjustment> {
        if input.extra_bytes == 0 {
            return Err(CoreError::validation("extra_bytes 不能为 0"));
        }
        if input.scope_type == QuotaScope::Global && !input.scope_id.is_empty() {
            return Err(CoreError::validation("global 维度的 scope_id 必须为空"));
        }
        if input.scope_type != QuotaScope::Global && input.scope_id.trim().is_empty() {
            return Err(CoreError::validation("该维度必须指定 scope_id"));
        }
        let day_key = input
            .day_key
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.day_key());
        if NaiveDate::parse_from_str(&day_key, "%Y-%m-%d").is_err() {
            return Err(CoreError::validation("day_key 格式必须为 YYYY-MM-DD"));
        }
        let adj = QuotaAdjustment {
            id: uuid::Uuid::now_v7().to_string(),
            day_key,
            scope_type: input.scope_type,
            scope_id: input.scope_id.clone(),
            extra_bytes: input.extra_bytes,
            reason: input.reason.clone(),
            created_at: self.clock.now_ms(),
        };
        self.store.add_adjustment(&adj)?;
        Ok(adj)
    }

    /// 最近 `days` 天用量（含今天）。可按维度过滤。
    pub fn usage_history(
        &self,
        days: u32,
        scope: Option<(QuotaScope, String)>,
    ) -> Result<Vec<DailyUsage>> {
        let days = days.clamp(1, 400);
        let to_day = self.day_key();
        let to_date = NaiveDate::parse_from_str(&to_day, "%Y-%m-%d")
            .map_err(|e| CoreError::internal(format!("日期解析失败: {e}")))?;
        let from_day = (to_date - Duration::days(days as i64 - 1))
            .format("%Y-%m-%d")
            .to_string();
        let rows = self.store.usage_history(&from_day, &to_day)?;
        let mut out = Vec::new();
        for (day, scope_type, scope_id, up, down) in rows {
            if let Some((want_scope, want_id)) = &scope {
                if &scope_type != want_scope || &scope_id != want_id {
                    continue;
                }
            }
            out.push(DailyUsage {
                day_key: day,
                scope_type,
                scope_id,
                upload: up,
                download: down,
            });
        }
        Ok(out)
    }
}

fn scope_id_check(scope_id: &str) -> Result<()> {
    if !scope_id.is_empty() {
        return Err(CoreError::validation("global 维度的 scope_id 必须为空"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FixedClock;

    fn mgr(now_ms: i64, tz: &str, reset_hour: u32) -> (QuotaManager, Arc<FixedClock>) {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let clock = FixedClock::shared(now_ms);
        let q = QuotaManager::new(store, clock.clone(), tz, reset_hour);
        (q, clock)
    }

    // 2026-12-30 08:00:00 UTC
    const T0: i64 = 1_798_617_600_000;

    #[test]
    fn day_key_respects_timezone_and_reset_hour() {
        let (q, _) = mgr(T0, "Asia/Shanghai", 0);
        // UTC 08:00 = 上海 16:00
        assert_eq!(q.day_key(), "2026-12-30");
        let (q2, _) = mgr(T0, "America/New_York", 0);
        // UTC 08:00 = 纽约 03:00
        assert_eq!(q2.day_key(), "2026-12-30");
        let (q3, _) = mgr(T0, "UTC", 12);
        // 12 点重置：08:00 - 12h = 前一天 20:00
        assert_eq!(q3.day_key(), "2026-12-29");
    }

    #[test]
    fn day_key_rolls_over_across_utc_midnight_in_shanghai() {
        let (q, clock) = mgr(T0, "Asia/Shanghai", 0);
        assert_eq!(q.day_key(), "2026-12-30");
        // 上海 16:00 + 9h = 次日 01:00
        clock.advance(9 * 3600 * 1000);
        assert_eq!(q.day_key(), "2026-12-31");
    }

    #[test]
    fn reserve_respects_three_scopes_and_takes_strictest() {
        let (q, _) = mgr(T0, "UTC", 0);
        q.set_limit(QuotaScope::Global, "", Some(1000), None, None)
            .unwrap();
        q.set_limit(QuotaScope::Account, "acc", Some(600), None, None)
            .unwrap();
        q.set_limit(QuotaScope::Task, "task", Some(2000), None, None)
            .unwrap();

        let r1 = q.reserve("task", "acc", Direction::Upload, 400).unwrap();
        assert_eq!(r1.allowed, 400);
        // 账户剩 200，任务剩 1600 → 取 200
        let r2 = q.reserve("task", "acc", Direction::Upload, 400).unwrap();
        assert_eq!(r2.allowed, 200);
        // 账户耗尽
        let err = q.reserve("task", "acc", Direction::Upload, 1).unwrap_err();
        assert!(err.is(codes::QUOTA_EXHAUSTED));
        assert_eq!(err.details["scope_type"], "account");
        assert_eq!(err.details["scope_id"], "acc");

        // 其他任务同账户同样受限
        let err = q
            .reserve("task2", "acc", Direction::Download, 1)
            .unwrap_err();
        assert_eq!(err.details["scope_type"], "account");
    }

    #[test]
    fn reserve_counts_upload_and_download_together() {
        let (q, _) = mgr(T0, "UTC", 0);
        q.set_limit(QuotaScope::Account, "acc", Some(1000), None, None)
            .unwrap();
        q.reserve("t", "acc", Direction::Upload, 600).unwrap();
        let r = q.reserve("t", "acc", Direction::Download, 500).unwrap();
        assert_eq!(r.allowed, 400);
        let err = q.reserve("t", "acc", Direction::Download, 1).unwrap_err();
        assert!(err.is(codes::QUOTA_EXHAUSTED));
        // 次日恢复
        let (_q2, _) = mgr(T0 + 24 * 3600 * 1000, "UTC", 0);
        assert_eq!(
            _q2.reserve("t", "acc", Direction::Upload, 1000)
                .unwrap()
                .allowed,
            1000
        );
    }

    #[test]
    fn rollback_restores_quota() {
        let (q, _) = mgr(T0, "UTC", 0);
        q.set_limit(QuotaScope::Account, "acc", Some(500), None, None)
            .unwrap();
        let (q, _): (QuotaManager, _) = (q, ());
        let r = q.reserve("t", "acc", Direction::Upload, 300).unwrap();
        q.rollback("t", "acc", Direction::Upload, &r, 300).unwrap();
        let st = q.status().unwrap();
        assert_eq!(st.scopes[0].used, 0);
        let r2 = q.reserve("t", "acc", Direction::Upload, 500).unwrap();
        assert_eq!(r2.allowed, 500);
    }

    #[test]
    fn no_limits_means_unlimited_and_unrecorded() {
        let (q, _) = mgr(T0, "UTC", 0);
        let r = q
            .reserve("t", "acc", Direction::Upload, 10_000_000)
            .unwrap();
        assert_eq!(r.allowed, 10_000_000);
        let status = q.status().unwrap();
        assert!(status.scopes.is_empty());
    }

    #[test]
    fn adjustments_change_effective_limit() {
        let (q, _) = mgr(T0, "UTC", 0);
        q.set_limit(QuotaScope::Task, "t", Some(1000), None, None)
            .unwrap();
        let adj = q
            .adjust(&AdjustmentInput {
                day_key: None,
                scope_type: QuotaScope::Task,
                scope_id: "t".into(),
                extra_bytes: 500,
                reason: Some("临时追加".into()),
            })
            .unwrap();
        assert_eq!(adj.day_key, "2026-12-30");
        let r = q.reserve("t", "acc", Direction::Upload, 2000).unwrap();
        assert_eq!(r.allowed, 1500);
        // 负数调整让有效额度降到 0
        q.adjust(&AdjustmentInput {
            day_key: None,
            scope_type: QuotaScope::Task,
            scope_id: "t".into(),
            extra_bytes: -10_000,
            reason: None,
        })
        .unwrap();
        let err = q.reserve("t", "acc", Direction::Upload, 1).unwrap_err();
        assert!(err.is(codes::QUOTA_EXHAUSTED));
    }

    #[test]
    fn usage_history_aggregates_per_day() {
        let (q, clock) = mgr(T0, "UTC", 0);
        q.set_limit(QuotaScope::Account, "acc", Some(1_000_000), None, None)
            .unwrap();
        q.reserve("t", "acc", Direction::Upload, 100).unwrap();
        q.reserve("t", "acc", Direction::Download, 50).unwrap();
        clock.advance(24 * 3600 * 1000);
        q.reserve("t", "acc", Direction::Upload, 70).unwrap();
        let hist = q
            .usage_history(7, Some((QuotaScope::Account, "acc".into())))
            .unwrap();
        assert_eq!(hist.len(), 2);
        assert_eq!((hist[0].upload, hist[0].download), (100, 50));
        assert_eq!((hist[1].upload, hist[1].download), (70, 0));
        assert_eq!(hist[0].day_key, "2026-12-30");
        assert_eq!(hist[1].day_key, "2026-12-31");
    }

    #[test]
    fn direction_limits_independent_and_total_combines() {
        let (q, _) = mgr(T0, "UTC", 0);
        // 仅设置上行 300、下行 500（不设总流量限额）
        q.set_limit(QuotaScope::Account, "acc", None, Some(300), Some(500))
            .unwrap();
        let r = q.reserve("t", "acc", Direction::Upload, 250).unwrap();
        assert_eq!(r.allowed, 250);
        // 上行仅剩 50：预扣被截断到 50
        let r = q.reserve("t", "acc", Direction::Upload, 100).unwrap();
        assert_eq!(r.allowed, 50);
        let err = q.reserve("t", "acc", Direction::Upload, 1).unwrap_err();
        assert!(err.is(codes::QUOTA_EXHAUSTED));
        assert_eq!(err.details["dimension"], "upload");
        // 上行耗尽不影响下行
        let r = q.reserve("t", "acc", Direction::Download, 800).unwrap();
        assert_eq!(r.allowed, 500);
        let err = q.reserve("t", "acc", Direction::Download, 1).unwrap_err();
        assert_eq!(err.details["dimension"], "download");
        let st = q.status().unwrap();
        let s = &st.scopes[0];
        assert_eq!(s.upload_limit, Some(300));
        assert_eq!(s.download_limit, Some(500));
        assert_eq!(s.limit, None);
        assert_eq!(s.upload_remaining, Some(0));
        assert_eq!(s.download_remaining, Some(0));
        assert_eq!(s.remaining, None);
        assert_eq!((s.used_upload, s.used_download), (300, 500));
    }

    #[test]
    fn total_limit_combines_with_direction_limit() {
        let (q, _) = mgr(T0, "UTC", 0);
        q.set_limit(QuotaScope::Account, "acc", Some(1000), Some(600), None)
            .unwrap();
        let r = q.reserve("t", "acc", Direction::Upload, 600).unwrap();
        assert_eq!(r.allowed, 600);
        // 上行限额已满，即使总流量还剩 400 也拒绝上行
        let err = q.reserve("t", "acc", Direction::Upload, 10).unwrap_err();
        assert_eq!(err.details["dimension"], "upload");
        // 下行只受总流量约束：还剩 400
        let r = q.reserve("t", "acc", Direction::Download, 500).unwrap();
        assert_eq!(r.allowed, 400);
        let err = q.reserve("t", "acc", Direction::Download, 1).unwrap_err();
        assert_eq!(err.details["dimension"], "total");
        let st = q.status().unwrap();
        assert_eq!(st.scopes[0].remaining, Some(0));
        assert_eq!(st.scopes[0].upload_remaining, Some(0));
    }

    #[test]
    fn limit_can_be_modified_to_any_combination_or_cleared() {
        let (q, _) = mgr(T0, "UTC", 0);
        q.set_limit(QuotaScope::Account, "acc", Some(1000), None, None)
            .unwrap();
        // 修改为 上行 200 + 下行 100，取消总流量限额
        q.set_limit(QuotaScope::Account, "acc", None, Some(200), Some(100))
            .unwrap();
        let l = q
            .store
            .get_quota_limit(QuotaScope::Account, "acc")
            .unwrap()
            .unwrap();
        assert_eq!(l.daily_limit_bytes, None);
        assert_eq!(l.upload_limit_bytes, Some(200));
        assert_eq!(l.download_limit_bytes, Some(100));
        // 三个维度都为 None -> 删除该行（不限）
        q.set_limit(QuotaScope::Account, "acc", None, None, None)
            .unwrap();
        assert!(q
            .store
            .get_quota_limit(QuotaScope::Account, "acc")
            .unwrap()
            .is_none());
        // 非法值校验
        assert!(q
            .set_limit(QuotaScope::Account, "acc", None, Some(0), None)
            .is_err());
        assert!(q
            .set_limit(QuotaScope::Account, "acc", None, None, Some(0))
            .is_err());
    }

    #[test]
    fn invalid_inputs_rejected() {
        let (q, _) = mgr(T0, "UTC", 0);
        assert!(q
            .set_limit(QuotaScope::Account, "", Some(1), None, None)
            .is_err());
        assert!(q
            .set_limit(QuotaScope::Global, "x", Some(1), None, None)
            .is_err());
        assert!(q
            .set_limit(QuotaScope::Global, "", Some(0), None, None)
            .is_err());
        assert!(q
            .adjust(&AdjustmentInput {
                day_key: Some("bad".into()),
                scope_type: QuotaScope::Global,
                scope_id: String::new(),
                extra_bytes: 1,
                reason: None,
            })
            .is_err());
    }
}
