//! 进程内事件总线：外壳（Tauri / SSE）订阅并转发。
//! 事件统一为 `{ "type": "...", ... }`，字段使用 snake_case（见 docs/08 §3.2）。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;

pub const EVENT_CHANNEL_CAPACITY: usize = 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "snake_case"
)]
pub enum Event {
    TaskStateChanged {
        task_id: String,
        run_id: Option<String>,
        state: String,
        reason: Value,
    },
    ScanProgress {
        task_id: String,
        phase: String,
        entries_seen: u64,
    },
    PlanReady {
        task_id: String,
        run_id: String,
        counts: Value,
    },
    ActionProgress {
        task_id: String,
        run_id: String,
        action_id: i64,
        rel_path: String,
        bytes_done: u64,
        bytes_total: u64,
        speed_bps: u64,
    },
    ActionFinished {
        task_id: String,
        run_id: String,
        action_id: i64,
        kind: String,
        state: String,
        error: Option<String>,
    },
    QuotaUpdated {
        day_key: String,
    },
    ConflictDetected {
        task_id: String,
        conflict_id: String,
        rel_path: String,
    },
    TrashUpdated {
        task_id: Option<String>,
    },
    RunFinished {
        task_id: String,
        run_id: String,
        state: String,
        stats: Value,
    },
    LogLine {
        level: String,
        message: String,
    },
}

impl Event {
    /// SSE 事件名。
    pub fn name(&self) -> &'static str {
        match self {
            Event::TaskStateChanged { .. } => "task_state_changed",
            Event::ScanProgress { .. } => "scan_progress",
            Event::PlanReady { .. } => "plan_ready",
            Event::ActionProgress { .. } => "action_progress",
            Event::ActionFinished { .. } => "action_finished",
            Event::QuotaUpdated { .. } => "quota_updated",
            Event::ConflictDetected { .. } => "conflict_detected",
            Event::TrashUpdated { .. } => "trash_updated",
            Event::RunFinished { .. } => "run_finished",
            Event::LogLine { .. } => "log_line",
        }
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<Event>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self { tx }
    }

    /// 无订阅者时静默丢弃。
    pub fn publish(&self, event: Event) {
        let _ = self.tx.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn event_serializes_with_type_and_snake_fields() {
        let e = Event::TaskStateChanged {
            task_id: "t1".into(),
            run_id: Some("r1".into()),
            state: "paused_quota".into(),
            reason: json!({ "scope_type": "account" }),
        };
        let v = e.to_json();
        assert_eq!(v["type"], "task_state_changed");
        assert_eq!(v["task_id"], "t1");
        assert_eq!(v["state"], "paused_quota");
        assert_eq!(e.name(), "task_state_changed");
    }

    #[tokio::test]
    async fn publish_delivers_to_subscribers() {
        let bus = EventBus::new();
        let mut rx = bus.subscribe();
        bus.publish(Event::QuotaUpdated {
            day_key: "2026-12-30".into(),
        });
        let ev = rx.recv().await.unwrap();
        assert_eq!(ev.name(), "quota_updated");
    }
}
