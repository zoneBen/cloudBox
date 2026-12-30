//! 带宽限速：令牌桶，global 与 account 两层、上传/下载分别配置（与每日额度独立）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::domain::{Direction, QuotaScope};
use crate::error::Result;
use crate::store::Store;

const MIN_CAPACITY: u64 = 64 * 1024;

struct BucketState {
    tokens: f64,
    last: Instant,
}

pub struct TokenBucket {
    rate: u64,
    capacity: f64,
    state: Mutex<BucketState>,
}

impl TokenBucket {
    pub fn new(rate_bps: u64) -> Self {
        let rate = rate_bps.max(1);
        let capacity = rate.max(MIN_CAPACITY) as f64;
        Self {
            rate,
            capacity,
            state: Mutex::new(BucketState {
                tokens: capacity,
                last: Instant::now(),
            }),
        }
    }

    pub fn rate(&self) -> u64 {
        self.rate
    }

    fn refill(state: &mut BucketState, rate: u64, capacity: f64) {
        let now = Instant::now();
        let elapsed = now.duration_since(state.last).as_secs_f64();
        if elapsed > 0.0 {
            state.tokens = (state.tokens + elapsed * rate as f64).min(capacity);
            state.last = now;
        }
    }

    /// 取得 `bytes` 的发送许可（按速率等待）。
    pub async fn acquire(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        loop {
            let wait_secs = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                Self::refill(&mut st, self.rate, self.capacity);
                if st.tokens >= bytes as f64 {
                    st.tokens -= bytes as f64;
                    return;
                }
                (bytes as f64 - st.tokens) / self.rate as f64
            };
            // 分段等待，避免长时间睡眠阻塞取消响应
            let wait = wait_secs.clamp(0.001, 0.25);
            tokio::time::sleep(Duration::from_secs_f64(wait)).await;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BucketKey {
    scope: String,
    id: String,
    direction: Direction,
}

#[derive(Clone)]
pub struct Throttle {
    store: Arc<Store>,
    buckets: Arc<RwLock<HashMap<BucketKey, Arc<TokenBucket>>>>,
}

impl Throttle {
    pub fn new(store: Arc<Store>) -> Self {
        let t = Self {
            store,
            buckets: Arc::new(RwLock::new(HashMap::new())),
        };
        t.reload();
        t
    }

    /// 从数据库重新加载限速配置。
    pub fn reload(&self) {
        let Ok(limits) = self.store.list_rate_limits() else {
            return;
        };
        let mut map = HashMap::new();
        for rl in limits {
            let scope = match rl.scope_type {
                QuotaScope::Global => "global".to_string(),
                QuotaScope::Account => "account".to_string(),
                _ => continue,
            };
            if let Some(up) = rl.upload_bps {
                map.insert(
                    BucketKey {
                        scope: scope.clone(),
                        id: rl.scope_id.clone(),
                        direction: Direction::Upload,
                    },
                    Arc::new(TokenBucket::new(up)),
                );
            }
            if let Some(down) = rl.download_bps {
                map.insert(
                    BucketKey {
                        scope,
                        id: rl.scope_id.clone(),
                        direction: Direction::Download,
                    },
                    Arc::new(TokenBucket::new(down)),
                );
            }
        }
        *self.buckets.write().unwrap_or_else(|e| e.into_inner()) = map;
    }

    /// 同时受 global 与 account 两层限速约束（串行等待两桶）。
    pub async fn acquire(&self, account_id: &str, direction: Direction, bytes: u64) {
        let picked: Vec<Arc<TokenBucket>> = {
            let map = self.buckets.read().unwrap_or_else(|e| e.into_inner());
            let mut v = Vec::new();
            if let Some(b) = map.get(&BucketKey {
                scope: "global".to_string(),
                id: String::new(),
                direction,
            }) {
                v.push(b.clone());
            }
            if let Some(b) = map.get(&BucketKey {
                scope: "account".to_string(),
                id: account_id.to_string(),
                direction,
            }) {
                v.push(b.clone());
            }
            v
        };
        for b in picked {
            b.acquire(bytes).await;
        }
    }

    /// 是否配置了任何限速（测试/优化用）。
    pub fn is_empty(&self) -> bool {
        self.buckets
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::RateLimit;

    #[tokio::test]
    async fn bucket_allows_burst_within_capacity() {
        let b = TokenBucket::new(1_000_000);
        let start = Instant::now();
        b.acquire(100_000).await;
        b.acquire(100_000).await;
        assert!(
            start.elapsed() < Duration::from_millis(200),
            "突发应立即可用"
        );
    }

    #[tokio::test]
    async fn bucket_throttles_beyond_capacity() {
        // 容量下限 64KiB；一次请求超过容量会先等到累积。这里用极小速率验证等待逻辑发生
        let b = TokenBucket::new(64_000); // 64KB/s，容量 64KB
        let start = Instant::now();
        b.acquire(64_000).await; // 消耗完令牌
                                 // 再要 64KB 需要约 1 秒
        let task = tokio::spawn({
            let b = Arc::new(b);
            async move { b.acquire(64_000).await }
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(!task.is_finished(), "超出速率的请求应被节流");
        task.await.unwrap();
        assert!(start.elapsed() >= Duration::from_millis(500));
    }

    #[tokio::test]
    async fn throttle_reloads_from_store() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        store
            .set_rate_limit(&RateLimit {
                scope_type: QuotaScope::Global,
                scope_id: String::new(),
                upload_bps: Some(100_000_000),
                download_bps: None,
            })
            .unwrap();
        let t = Throttle::new(store);
        assert!(!t.is_empty());
        let start = Instant::now();
        t.acquire("acc", Direction::Upload, 1000).await;
        assert!(start.elapsed() < Duration::from_millis(200));
    }
}
