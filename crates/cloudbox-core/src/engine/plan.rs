//! 同步决策：基线 vs 本地当前 vs 远端当前的三方比较，逐条对应 `docs/04-同步引擎.md` §2。

use std::collections::{BTreeMap, BTreeSet};

use cloudbox_proto::model::EntryKind;
use cloudbox_proto::paths::RelPath;
use serde_json::{json, Value};

use super::scan::{IgnoredSet, Snapshot, MTIME_TOLERANCE_MS};
use crate::domain::{
    ActionKind, ConflictPolicy, DeletePolicy, SideSnap, SyncEntry, SyncMode, SyncTask, Tombstone,
};

#[derive(Debug, Clone)]
pub struct PlannedAction {
    pub rel_path: RelPath,
    pub kind: ActionKind,
    pub bytes_total: Option<u64>,
    pub detail: Value,
}

#[derive(Debug, Clone)]
pub enum BaselineOpKind {
    Upsert {
        local: Option<SideSnap>,
        remote: Option<SideSnap>,
        tombstone: Option<Tombstone>,
    },
    Delete,
}

#[derive(Debug, Clone)]
pub struct BaselineOp {
    pub rel_path: RelPath,
    pub kind: EntryKind,
    pub op: BaselineOpKind,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub actions: Vec<PlannedAction>,
    pub immediate_baseline: Vec<BaselineOp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SideState {
    Absent,
    Unchanged,
    Modified,
    Deleted,
    New,
}

impl Plan {
    pub fn count(&self, kind: ActionKind) -> usize {
        self.actions.iter().filter(|a| a.kind == kind).count()
    }
    pub fn delete_like_count(&self) -> usize {
        self.actions
            .iter()
            .filter(|a| a.kind.is_delete_like())
            .count()
    }
    pub fn counts_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        for a in &self.actions {
            let key = a.kind.as_str();
            let n = map.get(key).and_then(|v| v.as_u64()).unwrap_or(0) + 1;
            map.insert(key.to_string(), json!(n));
        }
        Value::Object(map)
    }
}

fn changed(cur: &Snapshot, base: &SideSnap, verify: bool) -> bool {
    if cur.size != base.size {
        return true;
    }
    if (cur.mtime_ms - base.mtime_ms).abs() <= MTIME_TOLERANCE_MS {
        return false;
    }
    if verify {
        if let (Some(h1), Some(h2)) = (cur.hash.as_deref(), base.hash.as_deref()) {
            return h1 != h2;
        }
    }
    true
}

fn side_state(
    cur: Option<&Snapshot>,
    base: Option<&SideSnap>,
    verify: bool,
    base_kind: EntryKind,
) -> SideState {
    match (cur, base) {
        (None, None) => SideState::Absent,
        (None, Some(_)) => SideState::Deleted,
        (Some(_), None) => SideState::New,
        (Some(c), Some(b)) => {
            if c.kind != base_kind {
                return SideState::Modified;
            }
            if c.is_dir() {
                return SideState::Unchanged;
            }
            if changed(c, b, verify) {
                SideState::Modified
            } else {
                SideState::Unchanged
            }
        }
    }
}

fn same_content(a: &Snapshot, b: &Snapshot) -> bool {
    if a.kind != b.kind {
        return false;
    }
    if a.is_dir() {
        return true;
    }
    if a.size != b.size {
        return false;
    }
    if (a.mtime_ms - b.mtime_ms).abs() <= MTIME_TOLERANCE_MS {
        return true;
    }
    if let (Some(h1), Some(h2)) = (a.hash.as_deref(), b.hash.as_deref()) {
        return h1 == h2;
    }
    false
}

/// Windows 非法名称/保留名检查（跨平台路径安全）。
pub fn invalid_name(rel: &RelPath) -> bool {
    for seg in rel.segments() {
        if seg.ends_with('.') || seg.ends_with(' ') {
            return true;
        }
        if seg
            .chars()
            .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) < 0x20)
        {
            return true;
        }
        let stem = seg.split('.').next().unwrap_or("").to_ascii_uppercase();
        if matches!(
            stem.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        ) {
            return true;
        }
    }
    false
}

fn upsert_cur_kind(
    rel: &RelPath,
    kind: EntryKind,
    l: Option<&Snapshot>,
    r: Option<&Snapshot>,
    tombstone: Option<Tombstone>,
) -> BaselineOp {
    BaselineOp {
        rel_path: rel.clone(),
        kind,
        op: BaselineOpKind::Upsert {
            local: l.map(|s| s.to_side()),
            remote: r.map(|s| s.to_side()),
            tombstone,
        },
    }
}

fn upsert_cur(
    rel: &RelPath,
    l: Option<&Snapshot>,
    r: Option<&Snapshot>,
    tombstone: Option<Tombstone>,
) -> BaselineOp {
    upsert_cur_kind(rel, EntryKind::File, l, r, tombstone)
}

fn upsert_dir(
    rel: &RelPath,
    l: Option<&Snapshot>,
    r: Option<&Snapshot>,
    tombstone: Option<Tombstone>,
) -> BaselineOp {
    upsert_cur_kind(rel, EntryKind::Dir, l, r, tombstone)
}

fn upsert_keep(rel: &RelPath, b: &SyncEntry, tombstone: Option<Tombstone>) -> BaselineOp {
    BaselineOp {
        rel_path: rel.clone(),
        kind: b.kind,
        op: BaselineOpKind::Upsert {
            local: b.local.clone(),
            remote: b.remote.clone(),
            tombstone,
        },
    }
}

fn delete_base(rel: &RelPath) -> BaselineOp {
    BaselineOp {
        rel_path: rel.clone(),
        kind: EntryKind::File,
        op: BaselineOpKind::Delete,
    }
}

fn action(rel: &RelPath, kind: ActionKind, bytes: Option<u64>, reason: &str) -> PlannedAction {
    PlannedAction {
        rel_path: rel.clone(),
        kind,
        bytes_total: bytes,
        detail: json!({ "reason": reason }),
    }
}

fn conflict_action(rel: &RelPath, reason: &str, policy: ConflictPolicy) -> PlannedAction {
    PlannedAction {
        rel_path: rel.clone(),
        kind: ActionKind::Conflict,
        bytes_total: None,
        detail: json!({ "reason": reason, "policy": policy.as_str() }),
    }
}

fn has_descendants(map: &BTreeMap<RelPath, Snapshot>, rel: &RelPath) -> bool {
    map.keys().any(|k| k != rel && k.starts_with(rel))
}

fn is_empty_dir(map: &BTreeMap<RelPath, Snapshot>, rel: &RelPath) -> bool {
    !has_descendants(map, rel)
}

/// 构建执行计划。
pub fn build_plan(
    task: &SyncTask,
    baseline: &BTreeMap<RelPath, SyncEntry>,
    local: &BTreeMap<RelPath, Snapshot>,
    remote: &BTreeMap<RelPath, Snapshot>,
    ignored_local: &IgnoredSet,
    ignored_remote: &IgnoredSet,
) -> Plan {
    let mut plan = Plan::default();
    let mut rels: BTreeSet<RelPath> = BTreeSet::new();
    rels.extend(baseline.keys().cloned());
    rels.extend(local.keys().cloned());
    rels.extend(remote.keys().cloned());

    for rel in rels {
        if ignored_local.is_ignored(&rel) || ignored_remote.is_ignored(&rel) {
            continue;
        }
        let l = local.get(&rel);
        let r = remote.get(&rel);
        let b = baseline.get(&rel);
        if l.is_none() && r.is_none() && b.is_none() {
            continue;
        }
        if (l.is_some() || r.is_some()) && invalid_name(&rel) {
            plan.actions
                .push(action(&rel, ActionKind::Skip, None, "invalid_name"));
            continue;
        }
        let l_dir = l.map(|s| s.is_dir()).unwrap_or(false);
        let r_dir = r.map(|s| s.is_dir()).unwrap_or(false);
        let l_file = l.map(|s| !s.is_dir()).unwrap_or(false);
        let r_file = r.map(|s| !s.is_dir()).unwrap_or(false);
        let b_dir = b.map(|e| e.kind == EntryKind::Dir).unwrap_or(false);
        let dir_only =
            (l_dir || r_dir || (l.is_none() && r.is_none() && b_dir)) && !(l_file || r_file);
        if dir_only {
            plan_dir(task, &rel, l, r, b, local, remote, &mut plan);
        } else {
            plan_file(task, &rel, l, r, b, &mut plan);
        }
    }

    plan.actions.sort_by(|a, b| {
        a.kind
            .sort_priority()
            .cmp(&b.kind.sort_priority())
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });
    plan
}

#[allow(clippy::too_many_arguments)]
fn plan_dir(
    task: &SyncTask,
    rel: &RelPath,
    l: Option<&Snapshot>,
    r: Option<&Snapshot>,
    b: Option<&SyncEntry>,
    local: &BTreeMap<RelPath, Snapshot>,
    remote: &BTreeMap<RelPath, Snapshot>,
    plan: &mut Plan,
) {
    let (l_present, r_present) = (l.is_some(), r.is_some());
    match task.mode {
        SyncMode::TwoWay => match (l_present, r_present) {
            (true, true) => {
                if b.is_none() || b.map(|e| e.tombstone.is_some()).unwrap_or(false) {
                    plan.immediate_baseline.push(upsert_dir(rel, l, r, None));
                }
            }
            (true, false) => {
                // 本地目录存在、远端不存在
                if has_descendants(local, rel) {
                    return; // 交由子项处理（上传会隐式建远端目录）
                }
                match b {
                    Some(e) if e.remote.is_some() => match task.on_remote_delete {
                        DeletePolicy::Keep => {
                            if e.tombstone != Some(Tombstone::RemoteDeletedKept) {
                                plan.immediate_baseline.push(upsert_dir(
                                    rel,
                                    l,
                                    None,
                                    Some(Tombstone::RemoteDeletedKept),
                                ));
                            }
                        }
                        DeletePolicy::Delete => plan.actions.push(action(
                            rel,
                            ActionKind::DeleteLocal,
                            None,
                            "remote_deleted",
                        )),
                        DeletePolicy::Trash => plan.actions.push(action(
                            rel,
                            ActionKind::TrashLocal,
                            None,
                            "remote_deleted",
                        )),
                    },
                    _ => plan
                        .actions
                        .push(action(rel, ActionKind::MkdirRemote, None, "new_dir")),
                }
            }
            (false, true) => {
                if has_descendants(remote, rel) {
                    return;
                }
                match b {
                    Some(e) if e.local.is_some() => match task.on_local_delete {
                        DeletePolicy::Keep => {
                            if e.tombstone != Some(Tombstone::LocalDeletedKept) {
                                plan.immediate_baseline.push(upsert_dir(
                                    rel,
                                    None,
                                    r,
                                    Some(Tombstone::LocalDeletedKept),
                                ));
                            }
                        }
                        DeletePolicy::Delete => plan.actions.push(action(
                            rel,
                            ActionKind::DeleteRemote,
                            None,
                            "local_deleted",
                        )),
                        DeletePolicy::Trash => plan.actions.push(action(
                            rel,
                            ActionKind::TrashRemote,
                            None,
                            "local_deleted",
                        )),
                    },
                    _ => plan
                        .actions
                        .push(action(rel, ActionKind::MkdirLocal, None, "new_dir")),
                }
            }
            (false, false) => {
                if b.is_some() {
                    plan.immediate_baseline.push(delete_base(rel));
                }
            }
        },
        SyncMode::LocalToRemote => match (l_present, r_present) {
            // 源(本地)存在
            (true, true) => {
                if b.is_none()
                    || b.map(|e| !matches!(e.kind, EntryKind::Dir) || e.tombstone.is_some())
                        .unwrap_or(false)
                {
                    plan.immediate_baseline.push(upsert_dir(rel, l, r, None));
                }
            }
            (true, false) => {
                if is_empty_dir(local, rel) {
                    plan.actions
                        .push(action(rel, ActionKind::MkdirRemote, None, "source_dir"));
                }
            }
            (false, true) => {
                if !is_empty_dir(remote, rel) {
                    return;
                }
                // 目标端多余目录或源端已删除目录：按源端删除策略
                let source_deleted = b.is_some();
                match task.on_local_delete {
                    DeletePolicy::Keep => {
                        if source_deleted {
                            if let Some(e) = b {
                                if e.tombstone != Some(Tombstone::LocalDeletedKept) {
                                    plan.immediate_baseline.push(upsert_keep(
                                        rel,
                                        e,
                                        Some(Tombstone::LocalDeletedKept),
                                    ));
                                }
                            }
                        }
                    }
                    DeletePolicy::Delete => plan.actions.push(action(
                        rel,
                        ActionKind::DeleteRemote,
                        None,
                        if source_deleted {
                            "source_deleted"
                        } else {
                            "extra_target"
                        },
                    )),
                    DeletePolicy::Trash => plan.actions.push(action(
                        rel,
                        ActionKind::TrashRemote,
                        None,
                        if source_deleted {
                            "source_deleted"
                        } else {
                            "extra_target"
                        },
                    )),
                }
            }
            (false, false) => {
                if b.is_some() {
                    plan.immediate_baseline.push(delete_base(rel));
                }
            }
        },
        SyncMode::RemoteToLocal => match (l_present, r_present) {
            // 源(远端)存在
            (true, true) => {
                if b.is_none() || b.map(|e| e.tombstone.is_some()).unwrap_or(false) {
                    plan.immediate_baseline.push(upsert_dir(rel, l, r, None));
                }
            }
            (false, true) => {
                if is_empty_dir(remote, rel) {
                    plan.actions
                        .push(action(rel, ActionKind::MkdirLocal, None, "source_dir"));
                }
            }
            (true, false) => {
                if !is_empty_dir(local, rel) {
                    return;
                }
                let source_deleted = b.is_some();
                match task.on_remote_delete {
                    DeletePolicy::Keep => {
                        if source_deleted {
                            if let Some(e) = b {
                                if e.tombstone != Some(Tombstone::RemoteDeletedKept) {
                                    plan.immediate_baseline.push(upsert_keep(
                                        rel,
                                        e,
                                        Some(Tombstone::RemoteDeletedKept),
                                    ));
                                }
                            }
                        }
                    }
                    DeletePolicy::Delete => plan.actions.push(action(
                        rel,
                        ActionKind::DeleteLocal,
                        None,
                        if source_deleted {
                            "source_deleted"
                        } else {
                            "extra_target"
                        },
                    )),
                    DeletePolicy::Trash => plan.actions.push(action(
                        rel,
                        ActionKind::TrashLocal,
                        None,
                        if source_deleted {
                            "source_deleted"
                        } else {
                            "extra_target"
                        },
                    )),
                }
            }
            (false, false) => {
                if b.is_some() {
                    plan.immediate_baseline.push(delete_base(rel));
                }
            }
        },
    }
}

fn plan_file(
    task: &SyncTask,
    rel: &RelPath,
    l: Option<&Snapshot>,
    r: Option<&Snapshot>,
    b: Option<&SyncEntry>,
    plan: &mut Plan,
) {
    // 两端存在但类型不同 → 类型冲突
    if let (Some(ls), Some(rs)) = (l, r) {
        if ls.kind != rs.kind {
            plan.actions
                .push(conflict_action(rel, "type_mismatch", task.conflict_policy));
            return;
        }
    }
    match task.mode {
        SyncMode::TwoWay => plan_file_two_way(task, rel, l, r, b, plan),
        SyncMode::LocalToRemote => {
            plan_file_one_way(task, rel, l, r, b, true, task.on_local_delete, plan)
        }
        SyncMode::RemoteToLocal => {
            plan_file_one_way(task, rel, l, r, b, false, task.on_remote_delete, plan)
        }
    }
}

fn plan_file_two_way(
    task: &SyncTask,
    rel: &RelPath,
    l: Option<&Snapshot>,
    r: Option<&Snapshot>,
    b: Option<&SyncEntry>,
    plan: &mut Plan,
) {
    let verify = task.filters.verify_content;
    let base_kind = b.map(|e| e.kind).unwrap_or(EntryKind::File);
    let ls = side_state(l, b.and_then(|e| e.local.as_ref()), verify, base_kind);
    let rs = side_state(r, b.and_then(|e| e.remote.as_ref()), verify, base_kind);
    let tomb = b.and_then(|e| e.tombstone);

    let (Some(be), Some(lv), Some(rv)) = (b, l, r) else {
        // 无基线分支或单侧缺失分支
        match (b, ls, rs) {
            (None, SideState::New, SideState::New) => {
                let (l, r) = (l.expect("New"), r.expect("New"));
                if same_content(l, r) {
                    plan.immediate_baseline
                        .push(upsert_cur(rel, Some(l), Some(r), None));
                } else {
                    plan.actions
                        .push(conflict_action(rel, "both_created", task.conflict_policy));
                }
            }
            (None, SideState::New, SideState::Absent) => {
                let l = l.expect("New");
                plan.actions
                    .push(action(rel, ActionKind::Upload, Some(l.size), "new"));
            }
            (None, SideState::Absent, SideState::New) => {
                let r = r.expect("New");
                plan.actions
                    .push(action(rel, ActionKind::Download, Some(r.size), "new"));
            }
            (Some(be), SideState::Deleted, SideState::Unchanged)
                if tomb == Some(Tombstone::LocalDeletedKept) =>
            {
                let _ = be;
            }
            (Some(be), SideState::Unchanged, SideState::Deleted)
                if tomb == Some(Tombstone::RemoteDeletedKept) =>
            {
                let _ = be;
            }
            (Some(be), SideState::Deleted, SideState::Unchanged) => match task.on_local_delete {
                DeletePolicy::Keep => plan.immediate_baseline.push(upsert_keep(
                    rel,
                    be,
                    Some(Tombstone::LocalDeletedKept),
                )),
                DeletePolicy::Delete => {
                    plan.actions
                        .push(action(rel, ActionKind::DeleteRemote, None, "local_deleted"))
                }
                DeletePolicy::Trash => {
                    plan.actions
                        .push(action(rel, ActionKind::TrashRemote, None, "local_deleted"))
                }
            },
            (Some(be), SideState::Unchanged, SideState::Deleted) => match task.on_remote_delete {
                DeletePolicy::Keep => plan.immediate_baseline.push(upsert_keep(
                    rel,
                    be,
                    Some(Tombstone::RemoteDeletedKept),
                )),
                DeletePolicy::Delete => {
                    plan.actions
                        .push(action(rel, ActionKind::DeleteLocal, None, "remote_deleted"))
                }
                DeletePolicy::Trash => {
                    plan.actions
                        .push(action(rel, ActionKind::TrashLocal, None, "remote_deleted"))
                }
            },
            (Some(_), SideState::Deleted, SideState::Deleted) => {
                plan.immediate_baseline.push(delete_base(rel));
            }
            (Some(_), SideState::Deleted, _) => {
                // 本地删除、远端修改/新增 → 下载恢复
                let r = r.expect("Remote present");
                plan.actions.push(action(
                    rel,
                    ActionKind::Download,
                    Some(r.size),
                    "remote_changed_after_local_delete",
                ));
            }
            (Some(_), _, SideState::Deleted) => {
                let l = l.expect("Local present");
                plan.actions.push(action(
                    rel,
                    ActionKind::Upload,
                    Some(l.size),
                    "local_changed_after_remote_delete",
                ));
            }
            _ => {}
        }
        return;
    };

    // 有基线且两端都存在
    match (ls, rs) {
        (SideState::Unchanged, SideState::Unchanged) => {
            if tomb.is_some() {
                plan.immediate_baseline
                    .push(upsert_cur(rel, Some(lv), Some(rv), None));
            }
        }
        (SideState::Modified, SideState::Unchanged) => {
            plan.actions
                .push(action(rel, ActionKind::Upload, Some(lv.size), "modified"));
        }
        (SideState::Unchanged, SideState::Modified) => {
            plan.actions
                .push(action(rel, ActionKind::Download, Some(rv.size), "modified"));
        }
        (SideState::Modified, SideState::Modified) => {
            if same_content(lv, rv) {
                plan.immediate_baseline
                    .push(upsert_cur(rel, Some(lv), Some(rv), None));
            } else {
                plan.actions
                    .push(conflict_action(rel, "both_modified", task.conflict_policy));
            }
        }
        (SideState::Deleted, SideState::Deleted) => {
            let _ = be;
            plan.immediate_baseline.push(delete_base(rel));
        }
        (SideState::Deleted, SideState::Unchanged) => {
            // 墓碑已在上面处理，此处 tomb 为其他情况
            match task.on_local_delete {
                DeletePolicy::Keep => plan.immediate_baseline.push(upsert_keep(
                    rel,
                    be,
                    Some(Tombstone::LocalDeletedKept),
                )),
                DeletePolicy::Delete => {
                    plan.actions
                        .push(action(rel, ActionKind::DeleteRemote, None, "local_deleted"))
                }
                DeletePolicy::Trash => {
                    plan.actions
                        .push(action(rel, ActionKind::TrashRemote, None, "local_deleted"))
                }
            }
        }
        (SideState::Unchanged, SideState::Deleted) => match task.on_remote_delete {
            DeletePolicy::Keep => plan.immediate_baseline.push(upsert_keep(
                rel,
                be,
                Some(Tombstone::RemoteDeletedKept),
            )),
            DeletePolicy::Delete => {
                plan.actions
                    .push(action(rel, ActionKind::DeleteLocal, None, "remote_deleted"))
            }
            DeletePolicy::Trash => {
                plan.actions
                    .push(action(rel, ActionKind::TrashLocal, None, "remote_deleted"))
            }
        },
        (SideState::Deleted, SideState::Modified) => {
            plan.actions.push(action(
                rel,
                ActionKind::Download,
                Some(rv.size),
                "remote_changed_after_local_delete",
            ));
        }
        (SideState::Modified, SideState::Deleted) => {
            plan.actions.push(action(
                rel,
                ActionKind::Upload,
                Some(lv.size),
                "local_changed_after_remote_delete",
            ));
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_file_one_way(
    task: &SyncTask,
    rel: &RelPath,
    l: Option<&Snapshot>,
    r: Option<&Snapshot>,
    b: Option<&SyncEntry>,
    source_is_local: bool,
    policy: DeletePolicy,
    plan: &mut Plan,
) {
    let verify = task.filters.verify_content;
    let base_kind = b.map(|e| e.kind).unwrap_or(EntryKind::File);
    let (src, src_base, tgt, tgt_base) = if source_is_local {
        (
            l,
            b.and_then(|e| e.local.as_ref()),
            r,
            b.and_then(|e| e.remote.as_ref()),
        )
    } else {
        (
            r,
            b.and_then(|e| e.remote.as_ref()),
            l,
            b.and_then(|e| e.local.as_ref()),
        )
    };
    let src_state = side_state(src, src_base, verify, base_kind);
    let tgt_state = side_state(tgt, tgt_base, verify, base_kind);
    let tomb = b.and_then(|e| e.tombstone);
    let expected_tomb = if source_is_local {
        Tombstone::LocalDeletedKept
    } else {
        Tombstone::RemoteDeletedKept
    };
    let (to_target, delete_target, trash_target): (ActionKind, ActionKind, ActionKind) =
        if source_is_local {
            (
                ActionKind::Upload,
                ActionKind::DeleteRemote,
                ActionKind::TrashRemote,
            )
        } else {
            (
                ActionKind::Download,
                ActionKind::DeleteLocal,
                ActionKind::TrashLocal,
            )
        };

    match src_state {
        SideState::New | SideState::Modified | SideState::Unchanged => {
            let s = src.expect("源端存在");
            let reason = if src_state == SideState::New {
                "new"
            } else {
                "source_wins"
            };
            match tgt_state {
                SideState::Unchanged if src_state == SideState::Unchanged => {
                    if tomb.is_some() {
                        plan.immediate_baseline.push(upsert_cur(rel, l, r, None));
                    }
                }
                _ => {
                    if let Some(t) = tgt {
                        if same_content(s, t) {
                            plan.immediate_baseline.push(upsert_cur(rel, l, r, None));
                        } else {
                            plan.actions
                                .push(action(rel, to_target, Some(s.size), reason));
                        }
                    } else {
                        plan.actions
                            .push(action(rel, to_target, Some(s.size), reason));
                    }
                }
            }
        }
        SideState::Deleted => {
            // 源端删除
            match policy {
                DeletePolicy::Keep => match tgt_state {
                    SideState::Deleted | SideState::Absent => {
                        plan.immediate_baseline.push(delete_base(rel));
                    }
                    _ => {
                        if tomb != Some(expected_tomb) {
                            if let Some(e) = b {
                                plan.immediate_baseline.push(upsert_keep(
                                    rel,
                                    e,
                                    Some(expected_tomb),
                                ));
                            }
                        }
                    }
                },
                DeletePolicy::Delete => match tgt_state {
                    SideState::Deleted | SideState::Absent => {
                        plan.immediate_baseline.push(delete_base(rel));
                    }
                    _ => plan
                        .actions
                        .push(action(rel, delete_target, None, "source_deleted")),
                },
                DeletePolicy::Trash => match tgt_state {
                    SideState::Deleted | SideState::Absent => {
                        plan.immediate_baseline.push(delete_base(rel));
                    }
                    _ => plan
                        .actions
                        .push(action(rel, trash_target, None, "source_deleted")),
                },
            }
        }
        SideState::Absent => match tgt_state {
            SideState::New => {
                // 目标端多余项（无基线）
                match policy {
                    DeletePolicy::Keep => {}
                    DeletePolicy::Delete => {
                        plan.actions
                            .push(action(rel, delete_target, None, "extra_target"))
                    }
                    DeletePolicy::Trash => {
                        plan.actions
                            .push(action(rel, trash_target, None, "extra_target"))
                    }
                }
            }
            _ => {
                if b.is_some() {
                    plan.immediate_baseline.push(delete_base(rel));
                }
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{ConflictPolicy, FilterConfig, Schedule, SyncMode, SyncTask, Tombstone};

    const T: i64 = 1_700_000_000_000;

    fn task(mode: SyncMode) -> SyncTask {
        SyncTask {
            id: "task1".into(),
            name: "t".into(),
            account_id: "acc1".into(),
            local_path: "/local".into(),
            remote_path: "".into(),
            mode,
            conflict_policy: ConflictPolicy::KeepBoth,
            on_local_delete: DeletePolicy::Trash,
            on_remote_delete: DeletePolicy::Trash,
            trash_retention_days: 30,
            trash_max_bytes: None,
            filters: FilterConfig::default(),
            schedule: Schedule::Manual,
            max_delete_ratio: 0.2,
            max_delete_count: 100,
            enabled: true,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn f(size: u64, mtime_ms: i64) -> Snapshot {
        Snapshot::file(size, mtime_ms, None, None)
    }

    fn base(local: Option<SideSnap>, remote: Option<SideSnap>) -> SyncEntry {
        SyncEntry {
            task_id: "task1".into(),
            rel_path: RelPath::new("a.txt").unwrap(),
            kind: EntryKind::File,
            local,
            remote,
            last_synced_at: 0,
            tombstone: None,
        }
    }

    fn side(s: &Snapshot) -> SideSnap {
        s.to_side()
    }

    fn rel() -> RelPath {
        RelPath::new("a.txt").unwrap()
    }

    fn maps(
        l: Option<Snapshot>,
        r: Option<Snapshot>,
        b: Option<SyncEntry>,
    ) -> (
        BTreeMap<RelPath, SyncEntry>,
        BTreeMap<RelPath, Snapshot>,
        BTreeMap<RelPath, Snapshot>,
    ) {
        let mut lm = BTreeMap::new();
        let mut rm = BTreeMap::new();
        let mut bm = BTreeMap::new();
        if let Some(x) = l {
            lm.insert(rel(), x);
        }
        if let Some(x) = r {
            rm.insert(rel(), x);
        }
        if let Some(x) = b {
            bm.insert(rel(), x);
        }
        (bm, lm, rm)
    }

    fn plan_of(
        t: &SyncTask,
        l: Option<Snapshot>,
        r: Option<Snapshot>,
        b: Option<SyncEntry>,
    ) -> Plan {
        let (bm, lm, rm) = maps(l, r, b);
        build_plan(
            t,
            &bm,
            &lm,
            &rm,
            &IgnoredSet::default(),
            &IgnoredSet::default(),
        )
    }

    fn kinds(p: &Plan) -> Vec<ActionKind> {
        p.actions.iter().map(|a| a.kind).collect()
    }

    // ---------- two_way ----------

    #[test]
    fn tw_new_local_uploads() {
        let p = plan_of(&task(SyncMode::TwoWay), Some(f(10, T)), None, None);
        assert_eq!(kinds(&p), vec![ActionKind::Upload]);
        assert_eq!(p.actions[0].bytes_total, Some(10));
    }

    #[test]
    fn tw_new_remote_downloads() {
        let p = plan_of(&task(SyncMode::TwoWay), None, Some(f(10, T)), None);
        assert_eq!(kinds(&p), vec![ActionKind::Download]);
    }

    #[test]
    fn tw_both_new_identical_records_baseline() {
        let p = plan_of(
            &task(SyncMode::TwoWay),
            Some(f(10, T)),
            Some(f(10, T + 500)),
            None,
        );
        assert!(p.actions.is_empty());
        assert_eq!(p.immediate_baseline.len(), 1);
        assert!(matches!(
            p.immediate_baseline[0].op,
            BaselineOpKind::Upsert {
                tombstone: None,
                ..
            }
        ));
    }

    #[test]
    fn tw_both_new_different_conflicts() {
        let p = plan_of(
            &task(SyncMode::TwoWay),
            Some(f(10, T)),
            Some(f(12, T)),
            None,
        );
        assert_eq!(kinds(&p), vec![ActionKind::Conflict]);
        assert_eq!(p.actions[0].detail["reason"], "both_created");
    }

    #[test]
    fn tw_modified_local_uploads_and_remote_downloads() {
        let b0 = base(Some(side(&f(10, T))), Some(side(&f(10, T))));
        let p = plan_of(
            &task(SyncMode::TwoWay),
            Some(f(11, T + 5000)),
            Some(f(10, T)),
            Some(b0.clone()),
        );
        assert_eq!(kinds(&p), vec![ActionKind::Upload]);
        let p = plan_of(
            &task(SyncMode::TwoWay),
            Some(f(10, T)),
            Some(f(11, T + 5000)),
            Some(b0),
        );
        assert_eq!(kinds(&p), vec![ActionKind::Download]);
    }

    #[test]
    fn tw_mtime_within_tolerance_is_unchanged() {
        let b0 = base(Some(side(&f(10, T))), Some(side(&f(10, T))));
        let p = plan_of(
            &task(SyncMode::TwoWay),
            Some(f(10, T + 1500)),
            Some(f(10, T + 1800)),
            Some(b0),
        );
        assert!(p.actions.is_empty());
        assert!(p.immediate_baseline.is_empty());
    }

    #[test]
    fn tw_both_modified_same_content_hash_ok() {
        let mut t = task(SyncMode::TwoWay);
        t.filters.verify_content = true;
        let mut l = f(10, T + 5000);
        l.hash = Some("h1".into());
        let mut r = f(10, T + 9000);
        r.hash = Some("h1".into());
        let mut base_local = f(10, T);
        base_local.hash = Some("h0".into());
        let b0 = base(Some(side(&base_local)), Some(side(&base_local)));
        let p = plan_of(&t, Some(l.clone()), Some(r.clone()), Some(b0.clone()));
        // 双方都变化为相同内容 → 仅刷新基线
        assert!(p.actions.is_empty());
        assert_eq!(p.immediate_baseline.len(), 1);
        // 仅 mtime 变化但哈希与基线相同 → 视为未变，无任何动作/刷新
        let mut l_same = f(10, T + 5000);
        l_same.hash = Some("h0".into());
        let mut r_same = f(10, T + 9000);
        r_same.hash = Some("h0".into());
        let p = plan_of(&t, Some(l_same), Some(r_same), Some(b0));
        assert!(p.actions.is_empty());
        assert!(p.immediate_baseline.is_empty());
    }

    #[test]
    fn tw_both_modified_different_conflicts() {
        let b0 = base(Some(side(&f(10, T))), Some(side(&f(10, T))));
        let p = plan_of(
            &task(SyncMode::TwoWay),
            Some(f(11, T + 5000)),
            Some(f(12, T + 6000)),
            Some(b0),
        );
        assert_eq!(kinds(&p), vec![ActionKind::Conflict]);
        assert_eq!(p.actions[0].detail["reason"], "both_modified");
    }

    #[test]
    fn tw_local_deleted_policies() {
        let b0 = base(Some(side(&f(10, T))), Some(side(&f(10, T))));
        // trash (默认)
        let p = plan_of(
            &task(SyncMode::TwoWay),
            None,
            Some(f(10, T)),
            Some(b0.clone()),
        );
        assert_eq!(kinds(&p), vec![ActionKind::TrashRemote]);
        // delete
        let mut t = task(SyncMode::TwoWay);
        t.on_local_delete = DeletePolicy::Delete;
        let p = plan_of(&t, None, Some(f(10, T)), Some(b0.clone()));
        assert_eq!(kinds(&p), vec![ActionKind::DeleteRemote]);
        // keep → 墓碑
        let mut t = task(SyncMode::TwoWay);
        t.on_local_delete = DeletePolicy::Keep;
        let p = plan_of(&t, None, Some(f(10, T)), Some(b0.clone()));
        assert!(p.actions.is_empty());
        match &p.immediate_baseline[0].op {
            BaselineOpKind::Upsert { tombstone, .. } => {
                assert_eq!(*tombstone, Some(Tombstone::LocalDeletedKept))
            }
            _ => panic!("应为 Upsert 墓碑"),
        }
        // 墓碑存在且远端未变 → 保持无动作
        let mut b_tomb = b0.clone();
        b_tomb.tombstone = Some(Tombstone::LocalDeletedKept);
        let p = plan_of(&t, None, Some(f(10, T)), Some(b_tomb.clone()));
        assert!(p.actions.is_empty());
        assert!(p.immediate_baseline.is_empty());
        // 远端变化 → 重新下载
        let p = plan_of(&t, None, Some(f(20, T + 9000)), Some(b_tomb));
        assert_eq!(kinds(&p), vec![ActionKind::Download]);
    }

    #[test]
    fn tw_remote_deleted_symmetric() {
        let b0 = base(Some(side(&f(10, T))), Some(side(&f(10, T))));
        let mut t = task(SyncMode::TwoWay);
        t.on_remote_delete = DeletePolicy::Trash;
        let p = plan_of(&t, Some(f(10, T)), None, Some(b0.clone()));
        assert_eq!(kinds(&p), vec![ActionKind::TrashLocal]);
        t.on_remote_delete = DeletePolicy::Delete;
        let p = plan_of(&t, Some(f(10, T)), None, Some(b0.clone()));
        assert_eq!(kinds(&p), vec![ActionKind::DeleteLocal]);
        t.on_remote_delete = DeletePolicy::Keep;
        let p = plan_of(&t, Some(f(10, T)), None, Some(b0.clone()));
        assert!(p.actions.is_empty());
        match &p.immediate_baseline[0].op {
            BaselineOpKind::Upsert { tombstone, .. } => {
                assert_eq!(*tombstone, Some(Tombstone::RemoteDeletedKept))
            }
            _ => panic!(),
        }
        // 本地改动后复活上传
        let mut b_tomb = b0;
        b_tomb.tombstone = Some(Tombstone::RemoteDeletedKept);
        let p = plan_of(&t, Some(f(30, T + 7000)), None, Some(b_tomb));
        assert_eq!(kinds(&p), vec![ActionKind::Upload]);
    }

    #[test]
    fn tw_delete_vs_modify_keeps_change() {
        let b0 = base(Some(side(&f(10, T))), Some(side(&f(10, T))));
        let p = plan_of(
            &task(SyncMode::TwoWay),
            None,
            Some(f(20, T + 8000)),
            Some(b0.clone()),
        );
        assert_eq!(kinds(&p), vec![ActionKind::Download]);
        let p = plan_of(
            &task(SyncMode::TwoWay),
            Some(f(20, T + 8000)),
            None,
            Some(b0),
        );
        assert_eq!(kinds(&p), vec![ActionKind::Upload]);
    }

    #[test]
    fn tw_both_deleted_removes_baseline() {
        let b0 = base(Some(side(&f(10, T))), Some(side(&f(10, T))));
        let p = plan_of(&task(SyncMode::TwoWay), None, None, Some(b0));
        assert!(p.actions.is_empty());
        assert!(matches!(p.immediate_baseline[0].op, BaselineOpKind::Delete));
    }

    #[test]
    fn tw_type_mismatch_conflicts() {
        let p = plan_of(
            &task(SyncMode::TwoWay),
            Some(f(10, T)),
            Some(Snapshot::dir(T)),
            None,
        );
        assert_eq!(kinds(&p), vec![ActionKind::Conflict]);
        assert_eq!(p.actions[0].detail["reason"], "type_mismatch");
    }

    // ---------- one-way ----------

    #[test]
    fn l2r_new_and_source_wins() {
        let t = task(SyncMode::LocalToRemote);
        let p = plan_of(&t, Some(f(10, T)), None, None);
        assert_eq!(kinds(&p), vec![ActionKind::Upload]);
        let b0 = base(Some(side(&f(10, T))), Some(side(&f(10, T))));
        // 目标端被改但源未变 → 覆盖目标
        let p = plan_of(&t, Some(f(10, T)), Some(f(99, T + 9000)), Some(b0.clone()));
        assert_eq!(kinds(&p), vec![ActionKind::Upload]);
        // 双方未变 → 无动作
        let p = plan_of(&t, Some(f(10, T)), Some(f(10, T)), Some(b0));
        assert!(p.actions.is_empty());
    }

    #[test]
    fn l2r_source_deleted_policies() {
        let b0 = base(Some(side(&f(10, T))), Some(side(&f(10, T))));
        let mut t = task(SyncMode::LocalToRemote);
        t.on_local_delete = DeletePolicy::Keep;
        let p = plan_of(&t, None, Some(f(10, T)), Some(b0.clone()));
        assert!(p.actions.is_empty());
        assert!(matches!(
            &p.immediate_baseline[0].op,
            BaselineOpKind::Upsert {
                tombstone: Some(Tombstone::LocalDeletedKept),
                ..
            }
        ));
        t.on_local_delete = DeletePolicy::Delete;
        let p = plan_of(&t, None, Some(f(10, T)), Some(b0.clone()));
        assert_eq!(kinds(&p), vec![ActionKind::DeleteRemote]);
        t.on_local_delete = DeletePolicy::Trash;
        let p = plan_of(&t, None, Some(f(10, T)), Some(b0.clone()));
        assert_eq!(kinds(&p), vec![ActionKind::TrashRemote]);
        // 目标端也消失 → 直接删基线
        t.on_local_delete = DeletePolicy::Delete;
        let p = plan_of(&t, None, None, Some(b0));
        assert!(p.actions.is_empty());
        assert!(matches!(p.immediate_baseline[0].op, BaselineOpKind::Delete));
    }

    #[test]
    fn l2r_extra_target_policy() {
        let mut t = task(SyncMode::LocalToRemote);
        // 远端多余、本地无、无基线
        t.on_local_delete = DeletePolicy::Keep;
        let p = plan_of(&t, None, Some(f(5, T)), None);
        assert!(p.actions.is_empty());
        t.on_local_delete = DeletePolicy::Delete;
        let p = plan_of(&t, None, Some(f(5, T)), None);
        assert_eq!(kinds(&p), vec![ActionKind::DeleteRemote]);
        t.on_local_delete = DeletePolicy::Trash;
        let p = plan_of(&t, None, Some(f(5, T)), None);
        assert_eq!(kinds(&p), vec![ActionKind::TrashRemote]);
    }

    #[test]
    fn r2l_symmetric_behavior() {
        let t = task(SyncMode::RemoteToLocal);
        let p = plan_of(&t, None, Some(f(10, T)), None);
        assert_eq!(kinds(&p), vec![ActionKind::Download]);
        let b0 = base(Some(side(&f(10, T))), Some(side(&f(10, T))));
        let p = plan_of(&t, Some(f(99, T + 9000)), Some(f(10, T)), Some(b0.clone()));
        assert_eq!(kinds(&p), vec![ActionKind::Download]);
        let mut t2 = task(SyncMode::RemoteToLocal);
        t2.on_remote_delete = DeletePolicy::Trash;
        let p = plan_of(&t2, Some(f(10, T)), None, Some(b0));
        assert_eq!(kinds(&p), vec![ActionKind::TrashLocal]);
    }

    // ---------- dirs & special names ----------

    #[test]
    fn dir_mkdir_and_empty_dir_policy() {
        let t = task(SyncMode::TwoWay);
        let mut bm = BTreeMap::new();
        let mut lm = BTreeMap::new();
        let rm = BTreeMap::new();
        let d = RelPath::new("dir").unwrap();
        lm.insert(d.clone(), Snapshot::dir(T));
        let plan = build_plan(
            &t,
            &bm,
            &lm,
            &rm,
            &IgnoredSet::default(),
            &IgnoredSet::default(),
        );
        assert_eq!(plan.actions[0].kind, ActionKind::MkdirRemote);
        // 远端删除、本地空目录、策略 delete → 删除本地空目录
        let mut t2 = task(SyncMode::TwoWay);
        t2.on_remote_delete = DeletePolicy::Delete;
        let mut entry = base(None, None);
        entry.rel_path = d.clone();
        entry.kind = EntryKind::Dir;
        entry.local = Some(Snapshot::dir(T).to_side());
        entry.remote = Some(Snapshot::dir(T).to_side());
        bm.insert(d.clone(), entry);
        let plan2 = build_plan(
            &t2,
            &bm,
            &lm,
            &rm,
            &IgnoredSet::default(),
            &IgnoredSet::default(),
        );
        assert_eq!(plan2.actions[0].kind, ActionKind::DeleteLocal);
    }

    #[test]
    fn dir_with_descendants_defers_to_children() {
        let t = task(SyncMode::TwoWay);
        let mut bm = BTreeMap::new();
        let mut lm = BTreeMap::new();
        let rm = BTreeMap::new();
        let d = RelPath::new("dir").unwrap();
        let child = RelPath::new("dir/x.txt").unwrap();
        lm.insert(d.clone(), Snapshot::dir(T));
        lm.insert(child.clone(), f(5, T));
        let mut entry = base(None, None);
        entry.rel_path = d.clone();
        entry.kind = EntryKind::Dir;
        entry.local = Some(Snapshot::dir(T).to_side());
        entry.remote = Some(Snapshot::dir(T).to_side());
        bm.insert(d.clone(), entry);
        let plan = build_plan(
            &t,
            &bm,
            &lm,
            &rm,
            &IgnoredSet::default(),
            &IgnoredSet::default(),
        );
        // 只有子项上传动作（upload 会隐式创建远端父目录）
        assert_eq!(kinds(&plan), vec![ActionKind::Upload]);
        assert_eq!(plan.actions[0].rel_path, child);
    }

    #[test]
    fn invalid_windows_names_are_skipped() {
        let t = task(SyncMode::TwoWay);
        let mut lm = BTreeMap::new();
        let bad = RelPath::new("sub/CON.txt").unwrap();
        lm.insert(bad.clone(), f(1, T));
        let plan = build_plan(
            &t,
            &BTreeMap::new(),
            &lm,
            &BTreeMap::new(),
            &IgnoredSet::default(),
            &IgnoredSet::default(),
        );
        assert_eq!(plan.actions[0].kind, ActionKind::Skip);
        assert_eq!(plan.actions[0].detail["reason"], "invalid_name");
        assert!(invalid_name(&RelPath::new("a/nul").unwrap()));
        assert!(invalid_name(&RelPath::new("a/b:c").unwrap()));
        assert!(invalid_name(&RelPath::new("a/trailing.").unwrap()));
        assert!(!invalid_name(&RelPath::new("a/console.txt").unwrap()));
        assert!(!invalid_name(&RelPath::new("ok/file.txt").unwrap()));
    }

    #[test]
    fn ignored_paths_leave_baseline_untouched() {
        let t = task(SyncMode::TwoWay);
        let b0 = base(Some(side(&f(10, T))), Some(side(&f(10, T))));
        let (bm, lm, rm) = maps(Some(f(10, T)), Some(f(10, T)), Some(b0));
        let mut ignored = IgnoredSet::default();
        ignored.mark_dir(RelPath::new("a.txt").unwrap());
        let plan = build_plan(&t, &bm, &lm, &rm, &ignored, &IgnoredSet::default());
        assert!(plan.actions.is_empty());
        assert!(plan.immediate_baseline.is_empty());
    }

    #[test]
    fn sort_order_mkdir_before_transfer_before_delete() {
        let t = task(SyncMode::TwoWay);
        let mut lm = BTreeMap::new();
        let mut rm = BTreeMap::new();
        lm.insert(RelPath::new("d").unwrap(), Snapshot::dir(T));
        lm.insert(RelPath::new("d/a.txt").unwrap(), f(1, T));
        // 远端有要删除的文件
        let mut entry = base(None, None);
        entry.rel_path = RelPath::new("old.txt").unwrap();
        entry.local = Some(side(&f(1, T)));
        entry.remote = Some(side(&f(1, T)));
        let mut bm = BTreeMap::new();
        rm.insert(entry.rel_path.clone(), f(1, T));
        bm.insert(entry.rel_path.clone(), entry);
        let plan = build_plan(
            &t,
            &bm,
            &lm,
            &rm,
            &IgnoredSet::default(),
            &IgnoredSet::default(),
        );
        let ks = kinds(&plan);
        // Upload (a.txt) 在 TrashRemote (old.txt) 之前；MkdirRemote 也可能出现（d 有子项 → 无 mkdir）
        let up_idx = ks.iter().position(|k| *k == ActionKind::Upload).unwrap();
        let del_idx = ks
            .iter()
            .position(|k| *k == ActionKind::TrashRemote)
            .unwrap();
        assert!(up_idx < del_idx);
    }
}
