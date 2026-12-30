//! 实时本地文件监听（`Schedule::Watch`）：本地目录有新增/修改/删除时，
//! 防抖后触发任务同步。基于 `notify`（Windows ReadDirectoryChangesW / Linux inotify）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::event::EventKind;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

use crate::domain::{Schedule, SyncTask};

/// 防抖窗口：最后一个相关事件之后静默达到该时长才触发同步（等待拷贝/保存写完；
/// 一批连续写入会合并为一次同步，10 秒的延迟换取更少的扫描与远端请求）。
const DEBOUNCE_MS: u64 = 10_000;

pub type TriggerFn = Arc<dyn Fn(String) + Send + Sync>;

#[derive(Clone, PartialEq, Eq)]
struct WatchKey {
    local_path: String,
    trash_dir: String,
    part_dir: String,
}

struct WatchEntry {
    key: WatchKey,
    /// 持有 watcher 以保持监听；drop 时通道关闭，监听线程退出
    _watcher: RecommendedWatcher,
}

/// 管理所有实时监听任务的生命周期。
pub struct WatcherManager {
    handles: Mutex<HashMap<String, WatchEntry>>,
    trigger: TriggerFn,
}

impl WatcherManager {
    pub fn new(trigger: TriggerFn) -> Self {
        Self {
            handles: Mutex::new(HashMap::new()),
            trigger,
        }
    }

    /// 按当前任务列表与保留目录名重建监听集合（仅启用且 `Schedule::Watch` 的任务）。
    pub fn reconcile(&self, tasks: &[SyncTask], trash_dir: &str, part_dir: &str) {
        let mut desired: HashMap<String, WatchKey> = HashMap::new();
        for t in tasks {
            if t.enabled && matches!(t.schedule, Schedule::Watch) {
                desired.insert(
                    t.id.clone(),
                    WatchKey {
                        local_path: t.local_path.clone(),
                        trash_dir: trash_dir.to_string(),
                        part_dir: part_dir.to_string(),
                    },
                );
            }
        }
        let mut handles = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        // 停止已移除或配置变化的监听
        handles.retain(|id, entry| desired.get(id).map(|k| *k == entry.key).unwrap_or(false));
        for (id, key) in desired {
            if handles.contains_key(&id) {
                continue;
            }
            match start_watch(&id, &key, self.trigger.clone()) {
                Ok(entry) => {
                    handles.insert(id, entry);
                }
                Err(e) => tracing::warn!(task_id = %id, error = %e, "启动本地文件监听失败"),
            }
        }
    }

    pub fn active_count(&self) -> usize {
        self.handles.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl Drop for WatcherManager {
    fn drop(&mut self) {
        self.handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

fn start_watch(task_id: &str, key: &WatchKey, trigger: TriggerFn) -> Result<WatchEntry, String> {
    let root = PathBuf::from(&key.local_path);
    if !root.is_dir() {
        return Err(format!("本地目录不存在: {}", root.display()));
    }
    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })
    .map_err(|e| format!("创建监听器失败: {e}"))?;
    watcher
        .watch(&root, RecursiveMode::Recursive)
        .map_err(|e| format!("监听目录 {} 失败: {e}", root.display()))?;

    let tid = task_id.to_string();
    let trash = key.trash_dir.clone();
    let part = key.part_dir.clone();
    let thread_root = root.clone();
    let thread_name = format!("cb-watch-{}", &tid[..tid.len().min(8)]);
    std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            // 阻塞等待事件；watcher 被 drop（停止监听）后通道关闭，线程退出
            while let Ok(first) = rx.recv() {
                if !event_relevant(&first, &thread_root, &trash, &part) {
                    continue;
                }
                // 防抖：持续吞掉后续事件，直到静默 DEBOUNCE_MS
                loop {
                    match rx.recv_timeout(Duration::from_millis(DEBOUNCE_MS)) {
                        Ok(_) => continue,
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                tracing::debug!(task_id = %tid, "检测到本地变化，触发同步");
                trigger(tid.clone());
            }
        })
        .map_err(|e| format!("启动监听线程失败: {e}"))?;
    Ok(WatchEntry {
        key: key.clone(),
        _watcher: watcher,
    })
}

fn event_relevant(
    res: &notify::Result<Event>,
    root: &Path,
    trash_dir: &str,
    part_dir: &str,
) -> bool {
    let Ok(ev) = res else { return false };
    // 只读访问不触发同步
    if matches!(ev.kind, EventKind::Access(_)) {
        return false;
    }
    ev.paths
        .iter()
        .any(|p| path_relevant(p, root, trash_dir, part_dir))
}

fn path_relevant(path: &Path, root: &Path, trash_dir: &str, part_dir: &str) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let mut comps = rel.components().filter_map(|c| c.as_os_str().to_str());
    let Some(first) = comps.next() else {
        // 仅根目录自身属性变化（子项变化会另有子路径事件）
        return false;
    };
    // 保留目录（回收站/临时文件）内的变化忽略，避免自己下载/回收站操作引发循环触发
    !(first == trash_dir || first == part_dir || first.ends_with(".cloudbox-part"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_filter_ignores_reserved_dirs_and_root() {
        let root = Path::new("/data/sync");
        assert!(path_relevant(
            Path::new("/data/sync/a.txt"),
            root,
            ".cb-trash",
            ".cb-part"
        ));
        assert!(path_relevant(
            Path::new("/data/sync/sub/a.txt"),
            root,
            ".cb-trash",
            ".cb-part"
        ));
        assert!(!path_relevant(
            Path::new("/data/sync"),
            root,
            ".cb-trash",
            ".cb-part"
        ));
        assert!(!path_relevant(
            Path::new("/data/sync/.cb-trash/T1/a.txt"),
            root,
            ".cb-trash",
            ".cb-part"
        ));
        assert!(!path_relevant(
            Path::new("/data/sync/.cb-part/x.part"),
            root,
            ".cb-trash",
            ".cb-part"
        ));
        assert!(!path_relevant(
            Path::new("/other/a.txt"),
            root,
            ".cb-trash",
            ".cb-part"
        ));
    }
}
