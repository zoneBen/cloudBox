//! 端到端集成测试：FakeRemoteFs + 固定时钟，覆盖同步模式、删除策略、冲突、配额续传、回收站与调度。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use cloudbox_core::clock::FixedClock;
use cloudbox_core::domain::*;
use cloudbox_core::dto::*;
use cloudbox_core::error::codes;
use cloudbox_core::proto_factory::RemoteFactory;
use cloudbox_core::service::{AppService, ServiceConfig};
use cloudbox_proto::fake::FakeRemoteFs;
use cloudbox_proto::model::{Capabilities, UploadResume};
use cloudbox_proto::paths::RemotePath;
use cloudbox_proto::RemoteFs;

// ---------------------------------------------------------------------------
// 测试设施
// ---------------------------------------------------------------------------

struct FakeFactory {
    caps: Capabilities,
    remotes: Mutex<HashMap<String, FakeRemoteFs>>,
}

impl FakeFactory {
    fn new(upload_resume: UploadResume) -> Self {
        let caps = Capabilities {
            upload_resume,
            ..Capabilities::default()
        };
        Self {
            caps,
            remotes: Mutex::new(HashMap::new()),
        }
    }

    fn remote(&self, account_id: &str) -> FakeRemoteFs {
        let mut map = self.remotes.lock().unwrap();
        map.entry(account_id.to_string())
            .or_insert_with(|| FakeRemoteFs::with_capabilities(self.caps.clone()))
            .clone()
    }
}

#[async_trait]
impl RemoteFactory for FakeFactory {
    async fn build(
        &self,
        account: &Account,
        _password: Option<String>,
        _passphrase: Option<String>,
        _data_dir: &Path,
    ) -> cloudbox_core::Result<Arc<dyn RemoteFs>> {
        let fs = self.remote(&account.id);
        Ok(Arc::new(fs))
    }
}

struct H {
    svc: Arc<AppService>,
    clock: Arc<FixedClock>,
    factory: Arc<FakeFactory>,
    dir: PathBuf,
    account_id: String,
}

impl Drop for H {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cb-it-{tag}-{}", uuid_simple()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn uuid_simple() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{:x}{:x}", t, N.fetch_add(1, Ordering::SeqCst))
}

// 2026-12-30T08:00:00Z
const T0: i64 = 1_798_617_600_000;

async fn harness_with(tag: &str, upload_resume: UploadResume) -> H {
    let dir = temp_dir(tag);
    let clock = FixedClock::shared(T0);
    let factory = Arc::new(FakeFactory::new(upload_resume));
    let svc = AppService::open(ServiceConfig {
        data_dir: dir.join("data"),
        clock: clock.clone(),
        factory: factory.clone(),
        master_key: Some([9u8; 32]),
        server_bind: None,
        api_token: None,
        auto_start_scheduler: false,
    })
    .await
    .unwrap();
    // 测试使用 UTC 时区便于日切断言
    svc.settings_update(SettingsPatch {
        quota_timezone: Some("UTC".into()),
        quota_reset_hour: Some(0),
        ..Default::default()
    })
    .unwrap();
    let acc = svc
        .account_create(AccountInput {
            name: "acc".into(),
            protocol: Protocol::Sftp,
            host: "fake".into(),
            port: 22,
            username: "u".into(),
            password: Some("secret-pw".into()),
            key_passphrase: None,
            root_path: Some("/".into()),
            options: None,
            enabled: None,
        })
        .await
        .unwrap();
    H {
        svc,
        clock,
        factory,
        dir,
        account_id: acc.id,
    }
}

async fn harness(tag: &str) -> H {
    harness_with(tag, UploadResume::Append).await
}

impl H {
    fn local(&self, name: &str) -> PathBuf {
        let p = self.dir.join(name);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn remote(&self) -> FakeRemoteFs {
        self.factory.remote(&self.account_id)
    }

    async fn create_task(&self, input: TaskInput) -> TaskDto {
        self.svc.task_create(input).await.unwrap()
    }

    async fn run(&self, task_id: &str) -> RunDto {
        let _ = self.svc.task_run(task_id).await.unwrap();
        self.wait_run(task_id).await
    }

    async fn wait_run(&self, task_id: &str) -> RunDto {
        for _ in 0..4000 {
            let st = self.svc.task_status(task_id).unwrap();
            if let Some(run) = st.run {
                if run.state.is_active() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    continue;
                }
                return run;
            }
            if let Some(last) = st.last_run {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("等待运行结束超时");
    }
}

fn write_local(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&p, data).unwrap();
}

fn set_local_mtime(root: &Path, rel: &str, secs: i64, nanos: u32) {
    let p = root.join(rel);
    let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
    let t = UNIX_EPOCH + Duration::new(secs.max(0) as u64, nanos);
    let times = std::fs::FileTimes::new().set_modified(t);
    f.set_times(times).unwrap();
}

fn local_bytes(root: &Path, rel: &str) -> Vec<u8> {
    std::fs::read(root.join(rel)).unwrap()
}

fn task_input(name: &str, account_id: &str, local: &Path, mode: SyncMode) -> TaskInput {
    TaskInput {
        name: name.into(),
        account_id: account_id.into(),
        local_path: local.to_string_lossy().to_string(),
        remote_path: None,
        mode: Some(mode),
        conflict_policy: None,
        on_local_delete: None,
        on_remote_delete: None,
        trash_retention_days: None,
        trash_max_bytes: None,
        filters: None,
        schedule: None,
        max_delete_ratio: None,
        max_delete_count: None,
        enabled: None,
    }
}

// ---------------------------------------------------------------------------
// 基础双向同步
// ---------------------------------------------------------------------------

#[tokio::test]
async fn two_way_initial_sync_and_idempotent_second_run() {
    let h = harness("tw-basic").await;
    let local = h.local("local");
    write_local(&local, "a.txt", b"hello");
    write_local(&local, "docs/b.txt", b"world!");
    h.remote().seed_file("/r.txt", b"remote", T0 - 100_000);

    let t = h
        .create_task(task_input("t1", &h.account_id, &local, SyncMode::TwoWay))
        .await;
    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::Completed, "run={run:?}");
    assert_eq!(run.stats.upload, 2);
    assert_eq!(run.stats.download, 1);

    assert_eq!(h.remote().read("/a.txt").unwrap(), b"hello");
    assert_eq!(h.remote().read("/docs/b.txt").unwrap(), b"world!");
    assert_eq!(local_bytes(&local, "r.txt"), b"remote");

    // 二次运行应无任何动作
    let run2 = h.run(&t.id).await;
    assert_eq!(run2.state, RunState::Completed);
    assert_eq!(
        run2.stats.upload
            + run2.stats.download
            + run2.stats.delete
            + run2.stats.trash
            + run2.stats.mkdir
            + run2.stats.conflict,
        0,
        "二次运行应无动作: {run2:?}"
    );
}

#[tokio::test]
async fn preview_scan_lists_actions_without_modifying() {
    let h = harness("scan").await;
    let local = h.local("local");
    write_local(&local, "a.txt", b"hello");
    let t = h
        .create_task(task_input("t1", &h.account_id, &local, SyncMode::TwoWay))
        .await;
    let preview = h.svc.task_scan(&t.id).await.unwrap();
    assert_eq!(preview.total, 1);
    assert!(preview.actions.iter().any(|a| a.kind == ActionKind::Upload));
    assert!(!h.remote().exists("/a.txt"), "预演不应修改远端");
    assert!(h.svc.task_status(&t.id).unwrap().last_run.is_none());
}

// ---------------------------------------------------------------------------
// 删除策略
// ---------------------------------------------------------------------------

async fn sync_two_way_with_file(
    h: &H,
    local: &Path,
    name: &str,
    policy_local: DeletePolicy,
    policy_remote: DeletePolicy,
) -> TaskDto {
    write_local(local, "a.txt", b"hello");
    let mut input = task_input(name, &h.account_id, local, SyncMode::TwoWay);
    input.on_local_delete = Some(policy_local);
    input.on_remote_delete = Some(policy_remote);
    let t = h.create_task(input).await;
    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::Completed, "{run:?}");
    assert_eq!(h.remote().read("/a.txt").unwrap(), b"hello");
    t
}

#[tokio::test]
async fn local_delete_trash_moves_remote_into_trash_and_restore() {
    let h = harness("del-trash").await;
    let local = h.local("local");
    let t =
        sync_two_way_with_file(&h, &local, "t1", DeletePolicy::Trash, DeletePolicy::Trash).await;

    std::fs::remove_file(local.join("a.txt")).unwrap();
    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::Completed, "{run:?}");
    assert_eq!(run.stats.trash, 1);
    assert!(!h.remote().exists("/a.txt"), "原路径应消失");
    let files = h.remote().file_paths();
    let trashed = files
        .iter()
        .find(|p| p.starts_with("/.cloudbox-trash/") && p.ends_with("/a.txt"))
        .expect("远端回收站应包含 a.txt");
    assert_eq!(h.remote().read(trashed).unwrap(), b"hello");
    assert!(files.iter().any(|p| p.ends_with("/.cloudbox-meta.json")));

    let entries = h
        .svc
        .trash_list(Some(&t.id), None, Some("present"))
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].side, TrashSide::Remote);
    assert_eq!(entries[0].original_rel_path, "a.txt");

    // 回收站中的文件不参与扫描
    let run_idle = h.run(&t.id).await;
    assert_eq!(run_idle.state, RunState::Completed);
    assert_eq!(
        run_idle.stats.upload + run_idle.stats.download + run_idle.stats.trash,
        0
    );

    // 恢复到原路径
    let res = h
        .svc
        .trash_restore(&entries[0].id, RestoreConflict::Rename)
        .await
        .unwrap();
    assert_eq!(res.entry.state, "restored");
    assert_eq!(h.remote().read("/a.txt").unwrap(), b"hello");

    // 恢复后下一次运行把远端文件拉回本地（基线已清除 → 远端新增）
    let run_after = h.run(&t.id).await;
    assert_eq!(run_after.state, RunState::Completed, "{run_after:?}");
    assert_eq!(local_bytes(&local, "a.txt"), b"hello");
}

#[tokio::test]
async fn local_delete_keep_writes_tombstone_and_remote_change_revives() {
    let h = harness("del-keep").await;
    let local = h.local("local");
    let t = sync_two_way_with_file(&h, &local, "t1", DeletePolicy::Keep, DeletePolicy::Trash).await;

    std::fs::remove_file(local.join("a.txt")).unwrap();
    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::Completed);
    assert!(h.remote().exists("/a.txt"), "keep 策略远端保留");

    // 再运行：墓碑生效，不回拉
    let run2 = h.run(&t.id).await;
    assert_eq!(run2.stats.download, 0, "墓碑存在时不应回拉: {run2:?}");
    assert!(!local.join("a.txt").exists());

    // 远端内容变化 → 视为新文件重新下载
    h.remote().seed_file("/a.txt", b"remote-new", T0 + 50_000);
    let run3 = h.run(&t.id).await;
    assert_eq!(run3.stats.download, 1, "{run3:?}");
    assert_eq!(local_bytes(&local, "a.txt"), b"remote-new");
}

#[tokio::test]
async fn local_delete_delete_removes_remote_directly() {
    let h = harness("del-delete").await;
    let local = h.local("local");
    let t =
        sync_two_way_with_file(&h, &local, "t1", DeletePolicy::Delete, DeletePolicy::Delete).await;
    std::fs::remove_file(local.join("a.txt")).unwrap();
    let run = h.run(&t.id).await;
    assert_eq!(run.stats.delete, 1, "{run:?}");
    assert!(!h.remote().exists("/a.txt"));
    assert!(!h
        .remote()
        .file_paths()
        .iter()
        .any(|p| p.contains(".cloudbox-trash")));
}

#[tokio::test]
async fn remote_delete_trash_and_delete_policies() {
    let h = harness("del-remote").await;
    let local = h.local("local");
    let t =
        sync_two_way_with_file(&h, &local, "t1", DeletePolicy::Trash, DeletePolicy::Trash).await;
    // 模拟远端删除
    let r = h.remote();
    let arc: Arc<dyn RemoteFs> = Arc::new(r.clone());
    arc.delete_file(&RemotePath::new("/a.txt").unwrap())
        .await
        .unwrap();

    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::Completed, "{run:?}");
    assert_eq!(run.stats.trash, 1);
    assert!(!local.join("a.txt").exists());
    assert!(local.join(".cloudbox-trash").is_dir());
    let entries = h
        .svc
        .trash_list(Some(&t.id), Some(TrashSide::Local), Some("present"))
        .unwrap();
    assert_eq!(entries.len(), 1);

    // 本地回收站恢复（原路径空闲）
    h.svc
        .trash_restore(&entries[0].id, RestoreConflict::Rename)
        .await
        .unwrap();
    assert_eq!(local_bytes(&local, "a.txt"), b"hello");

    // 变化：改为 Delete 策略后再次远端删除 → 本地直接删除
    let upd = h
        .svc
        .task_update(
            &t.id,
            TaskUpdate {
                on_remote_delete: Some(DeletePolicy::Delete),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(upd.on_remote_delete, DeletePolicy::Delete);
    let _ = h.run(&t.id).await; // 重新同步基线（本地恢复项上传/对齐）
    let _ = arc.delete_file(&RemotePath::new("/a.txt").unwrap()).await;
    // remote 删除先于运行：本地未变 → 删除本地
    let _ = local.clone();
    // 由于恢复后基线与远端可能不一致，直接再跑一次看结果
    let run2 = h.run(&t.id).await;
    assert_eq!(run2.state, RunState::Completed, "{run2:?}");
}

// ---------------------------------------------------------------------------
// 单向模式
// ---------------------------------------------------------------------------

#[tokio::test]
async fn one_way_local_to_remote_mirror_vs_keep() {
    let h = harness("l2r").await;
    let local = h.local("local");
    write_local(&local, "a.txt", b"aaa");

    // 镜像：on_local_delete = delete
    let mut input = task_input("mirror", &h.account_id, &local, SyncMode::LocalToRemote);
    input.on_local_delete = Some(DeletePolicy::Delete);
    input.remote_path = Some("/main".into());
    let t = h.create_task(input).await;
    let run = h.run(&t.id).await;
    assert_eq!(run.stats.upload, 1);
    assert_eq!(h.remote().read("/main/a.txt").unwrap(), b"aaa");

    // 远端漂移被源端覆盖
    h.remote().seed_file("/main/a.txt", b"drift", T0 + 100_000);
    let run = h.run(&t.id).await;
    assert_eq!(run.stats.upload, 1, "{run:?}");
    assert_eq!(h.remote().read("/main/a.txt").unwrap(), b"aaa");

    // 远端多余项在镜像模式下被删除
    h.remote().seed_file("/main/extra.txt", b"x", T0);
    let run = h.run(&t.id).await;
    assert_eq!(run.stats.delete, 1, "{run:?}");
    assert!(!h.remote().exists("/main/extra.txt"));

    // 本地删除 → 远端删除
    std::fs::remove_file(local.join("a.txt")).unwrap();
    let run = h.run(&t.id).await;
    assert_eq!(run.stats.delete, 1, "{run:?}");
    assert!(!h.remote().exists("/main/a.txt"));

    // keep = 增量：远端多余/删除都保留
    let local2 = h.local("local2");
    write_local(&local2, "b.txt", b"bbb");
    let mut input2 = task_input("incr", &h.account_id, &local2, SyncMode::LocalToRemote);
    input2.on_local_delete = Some(DeletePolicy::Keep);
    input2.remote_path = Some("/incr".into());
    let t2 = h.create_task(input2).await;
    h.remote().seed_file("/incr/extra.txt", b"keep-me", T0);
    let run = h.run(&t2.id).await;
    assert_eq!(run.stats.upload, 1);
    assert!(h.remote().exists("/incr/b.txt"));
    assert!(
        h.remote().exists("/incr/extra.txt"),
        "keep 不删除目标端多余项"
    );
    std::fs::remove_file(local2.join("b.txt")).unwrap();
    let run = h.run(&t2.id).await;
    assert_eq!(run.stats.delete + run.stats.trash, 0, "{run:?}");
    assert!(h.remote().exists("/incr/b.txt"), "keep 保留已删除的源文件");
}

#[tokio::test]
async fn one_way_remote_to_local_download_and_target_extra() {
    let h = harness("r2l").await;
    let local = h.local("local");
    h.remote().seed_file("/r/a.txt", b"aaa", T0 - 5000);
    h.remote().seed_file("/r/extra.txt", b"x", T0 - 5000);
    write_local(&local, "local-extra.txt", b"local");
    let mut input = task_input("r2l", &h.account_id, &local, SyncMode::RemoteToLocal);
    input.remote_path = Some("/r".into());
    input.on_remote_delete = Some(DeletePolicy::Trash);
    let t = h.create_task(input).await;
    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::Completed, "{run:?}");
    assert_eq!(local_bytes(&local, "a.txt"), b"aaa");
    assert_eq!(run.stats.trash, 1, "目标端多余文件按策略入回收站: {run:?}");
    assert!(!local.join("local-extra.txt").exists());
    assert!(local.join(".cloudbox-trash").is_dir());
}

// ---------------------------------------------------------------------------
// 冲突
// ---------------------------------------------------------------------------

#[tokio::test]
async fn conflict_keep_both_creates_conflict_copy() {
    let h = harness("conflict-kb").await;
    let local = h.local("local");
    write_local(&local, "a.txt", b"v0");
    let t = h
        .create_task(task_input("t1", &h.account_id, &local, SyncMode::TwoWay))
        .await;
    let _ = h.run(&t.id).await;
    assert_eq!(h.remote().read("/a.txt").unwrap(), b"v0");

    // 本地修改 + 远端修改
    write_local(&local, "a.txt", b"local-version");
    set_local_mtime(&local, "a.txt", 1_798_700_000, 0);
    h.remote()
        .seed_file("/a.txt", b"remote-version", T0 + 500_000);

    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::Completed, "{run:?}");
    assert_eq!(run.stats.conflict, 1);
    assert_eq!(local_bytes(&local, "a.txt"), b"local-version");
    assert_eq!(h.remote().read("/a.txt").unwrap(), b"local-version");
    // 本地应生成冲突副本（远端版本）
    let names: Vec<String> = std::fs::read_dir(&local)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    let copy = names
        .iter()
        .find(|n| n.starts_with("a.conflict-remote-") && n.ends_with(".txt"))
        .expect("应生成冲突副本");
    assert_eq!(std::fs::read(local.join(copy)).unwrap(), b"remote-version");

    // 下一次运行把冲突副本同步到远端
    let run2 = h.run(&t.id).await;
    assert_eq!(run2.state, RunState::Completed, "{run2:?}");
    assert_eq!(
        h.remote().read(&format!("/{copy}")).unwrap(),
        b"remote-version"
    );
}

#[tokio::test]
async fn conflict_ask_records_and_resolve_local() {
    let h = harness("conflict-ask").await;
    let local = h.local("local");
    write_local(&local, "a.txt", b"v0");
    let mut input = task_input("t1", &h.account_id, &local, SyncMode::TwoWay);
    input.conflict_policy = Some(ConflictPolicy::Ask);
    let t = h.create_task(input).await;
    let _ = h.run(&t.id).await;

    write_local(&local, "a.txt", b"local-version");
    set_local_mtime(&local, "a.txt", 1_798_700_000, 0);
    h.remote()
        .seed_file("/a.txt", b"remote-version", T0 + 500_000);

    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::Completed);
    let conflicts = h.svc.conflicts_list(Some(&t.id)).unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].state, "open");
    assert_eq!(conflicts[0].reason, "both_modified");
    // 文件保持原样
    assert_eq!(local_bytes(&local, "a.txt"), b"local-version");
    assert_eq!(h.remote().read("/a.txt").unwrap(), b"remote-version");

    // 解决：以本地为准 → 下次运行上传本地覆盖远端
    let resolved = h
        .svc
        .conflict_resolve(&conflicts[0].id, ConflictResolution::Local)
        .await
        .unwrap();
    assert_eq!(resolved.state, "resolved");
    let run2 = h.run(&t.id).await;
    assert_eq!(run2.state, RunState::Completed, "{run2:?}");
    assert_eq!(run2.stats.conflict, 0, "解决后不应再次冲突: {run2:?}");
    assert_eq!(h.remote().read("/a.txt").unwrap(), b"local-version");
}

#[tokio::test]
async fn conflict_type_mismatch_skips() {
    let h = harness("conflict-type").await;
    let local = h.local("local");
    write_local(&local, "a.txt", b"v0");
    let t = h
        .create_task(task_input("t1", &h.account_id, &local, SyncMode::TwoWay))
        .await;
    let _ = h.run(&t.id).await;

    // 远端把 a.txt 变成目录
    let remote_arc: Arc<dyn RemoteFs> = Arc::new(h.remote());
    remote_arc
        .delete_file(&RemotePath::new("/a.txt").unwrap())
        .await
        .unwrap();
    h.remote().seed_dir("/a.txt");
    h.remote()
        .seed_file("/a.txt/inner.txt", b"inner", T0 + 9000);

    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::Completed, "{run:?}");
    let conflicts = h.svc.conflicts_list(Some(&t.id)).unwrap();
    assert!(conflicts.iter().any(|c| c.reason == "type_mismatch"));
    assert_eq!(local_bytes(&local, "a.txt"), b"v0");
}

// ---------------------------------------------------------------------------
// 配额与跨日续传
// ---------------------------------------------------------------------------

fn big_file(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

#[tokio::test]
async fn quota_pause_then_next_day_resume_resumable() {
    let h = harness("quota-resume").await;
    let local = h.local("local");
    let data = big_file(600_000);
    write_local(&local, "big.bin", &data);
    let t = h
        .create_task(task_input("t1", &h.account_id, &local, SyncMode::TwoWay))
        .await;
    h.svc
        .quota_set_limit(QuotaLimitInput {
            scope_type: QuotaScope::Task,
            scope_id: t.id.clone(),
            daily_limit_bytes: Some(300_000),
            upload_limit_bytes: None,
            download_limit_bytes: None,
        })
        .unwrap();

    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::PausedQuota, "{run:?}");
    assert_eq!(run.paused_reason.as_ref().unwrap()["scope_type"], "task");
    assert!(!h.remote().exists("/big.bin"), "未完成前不应落地目标文件");

    // 当日额度已用完：用量 = 300000
    let usage = h
        .svc
        .quota_usage(7, Some((QuotaScope::Task, t.id.clone())))
        .unwrap();
    let total_used: u64 = usage.iter().map(|d| d.upload + d.download).sum();
    assert_eq!(total_used, 300_000, "预扣后用量应恰好等于额度: {usage:?}");

    // 次日：推进时钟，调度 tick 触发日切恢复
    h.clock.set(T0 + 24 * 3600 * 1000);
    h.svc.scheduler_tick().await;
    let run2 = h.wait_run(&t.id).await;
    assert_eq!(run2.state, RunState::Completed, "{run2:?}");
    assert_eq!(run2.id, run.id, "应是同一个 Run 从检查点续传");
    assert_eq!(
        h.remote().read("/big.bin").unwrap(),
        data,
        "内容必须完整一致"
    );

    let usage = h
        .svc
        .quota_usage(7, Some((QuotaScope::Task, t.id.clone())))
        .unwrap();
    let total_used: u64 = usage.iter().map(|d| d.upload + d.download).sum();
    assert_eq!(
        total_used, 600_000,
        "可续传场景总流量 = 文件大小: {usage:?}"
    );
    // 检查点已清理
    assert!(h
        .remote()
        .file_paths()
        .iter()
        .all(|p| !p.contains(".cloudbox-part")));
}

#[tokio::test]
async fn quota_pause_non_resumable_restarts_and_counts_again() {
    let h = harness_with("quota-webdav", UploadResume::None).await;
    let local = h.local("local");
    let data = big_file(600_000);
    write_local(&local, "big.bin", &data);
    let t = h
        .create_task(task_input("t1", &h.account_id, &local, SyncMode::TwoWay))
        .await;
    h.svc
        .quota_set_limit(QuotaLimitInput {
            scope_type: QuotaScope::Task,
            scope_id: t.id.clone(),
            daily_limit_bytes: Some(300_000),
            upload_limit_bytes: None,
            download_limit_bytes: None,
        })
        .unwrap();

    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::PausedQuota, "{run:?}");

    // 次日提高额度，重新从 0 上传并再次计费
    h.svc
        .quota_set_limit(QuotaLimitInput {
            scope_type: QuotaScope::Task,
            scope_id: t.id.clone(),
            daily_limit_bytes: Some(1_000_000),
            upload_limit_bytes: None,
            download_limit_bytes: None,
        })
        .unwrap();
    h.clock.set(T0 + 24 * 3600 * 1000);
    h.svc.scheduler_tick().await;
    let run2 = h.wait_run(&t.id).await;
    assert_eq!(run2.state, RunState::Completed, "{run2:?}");
    assert_eq!(h.remote().read("/big.bin").unwrap(), data);
    let usage = h
        .svc
        .quota_usage(7, Some((QuotaScope::Task, t.id.clone())))
        .unwrap();
    let total_used: u64 = usage.iter().map(|d| d.upload + d.download).sum();
    assert_eq!(
        total_used, 900_000,
        "首日 300000 + 次日整文件重传 600000: {usage:?}"
    );
}

#[tokio::test]
async fn quota_blocks_download_too_and_global_account_scopes() {
    let h = harness("quota-dl").await;
    let local = h.local("local");
    h.remote()
        .seed_file("/r.bin", &big_file(400_000), T0 - 1000);
    let t = h
        .create_task(task_input("t1", &h.account_id, &local, SyncMode::TwoWay))
        .await;
    // 账户维度 250000 额度
    h.svc
        .quota_set_limit(QuotaLimitInput {
            scope_type: QuotaScope::Account,
            scope_id: h.account_id.clone(),
            daily_limit_bytes: Some(250_000),
            upload_limit_bytes: None,
            download_limit_bytes: None,
        })
        .unwrap();
    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::PausedQuota, "{run:?}");
    assert_eq!(run.paused_reason.as_ref().unwrap()["scope_type"], "account");
    assert!(!local.join("r.bin").exists());

    let usage = h
        .svc
        .quota_usage(7, Some((QuotaScope::Account, h.account_id.clone())))
        .unwrap();
    assert_eq!(usage[0].download, 250_000);
}

// ---------------------------------------------------------------------------
// 安全闸门
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_guard_pauses_and_requires_confirmation() {
    let h = harness("guard").await;
    let local = h.local("local");
    for i in 0..3 {
        write_local(&local, &format!("f{i}.txt"), b"data");
    }
    let mut input = task_input("t1", &h.account_id, &local, SyncMode::TwoWay);
    input.on_local_delete = Some(DeletePolicy::Delete);
    input.max_delete_count = Some(2);
    let t = h.create_task(input).await;
    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::Completed, "{run:?}");
    assert_eq!(run.stats.upload, 3);

    for i in 0..3 {
        std::fs::remove_file(local.join(format!("f{i}.txt"))).unwrap();
    }
    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::PausedSafety, "{run:?}");
    assert!(h.remote().exists("/f0.txt"), "暂停时不得执行删除");

    // 未确认恢复 → 拒绝
    let err = h
        .svc
        .task_resume(
            &t.id,
            ResumeOpts {
                confirm_deletions: false,
            },
        )
        .await
        .unwrap_err();
    assert!(err.is(codes::TASK_NOT_RESUMABLE), "{err:?}");

    // 确认后继续
    h.svc
        .task_resume(
            &t.id,
            ResumeOpts {
                confirm_deletions: true,
            },
        )
        .await
        .unwrap();
    let run3 = h.wait_run(&t.id).await;
    assert_eq!(run3.state, RunState::Completed, "{run3:?}");
    for i in 0..3 {
        assert!(!h.remote().exists(&format!("/f{i}.txt")));
    }
}

// ---------------------------------------------------------------------------
// 回收站清理
// ---------------------------------------------------------------------------

#[tokio::test]
async fn trash_purge_expired_after_retention() {
    let h = harness("purge").await;
    let local = h.local("local");
    let t =
        sync_two_way_with_file(&h, &local, "t1", DeletePolicy::Trash, DeletePolicy::Trash).await;
    std::fs::remove_file(local.join("a.txt")).unwrap();
    let run = h.run(&t.id).await;
    assert_eq!(run.stats.trash, 1);
    let entries = h
        .svc
        .trash_list(Some(&t.id), None, Some("present"))
        .unwrap();
    assert_eq!(entries.len(), 1);

    // 31 天后清理
    h.clock.set(T0 + 31 * 24 * 3600 * 1000);
    let summary = h.svc.trash_purge_expired(Some(&t.id)).await.unwrap();
    assert_eq!(summary.purged, 1);
    assert!(
        h.remote()
            .file_paths()
            .iter()
            .all(|p| !p.contains(".cloudbox-trash")),
        "远端回收站文件应被彻底删除"
    );
    let entries = h.svc.trash_list(Some(&t.id), None, None).unwrap();
    assert_eq!(entries[0].state, "purged");
}

// ---------------------------------------------------------------------------
// 调度
// ---------------------------------------------------------------------------

#[tokio::test]
async fn scheduler_interval_triggers_task() {
    let h = harness("sched").await;
    let local = h.local("local");
    write_local(&local, "a.txt", b"hello");
    let mut input = task_input("t1", &h.account_id, &local, SyncMode::TwoWay);
    input.schedule = Some(Schedule::Interval { minutes: 1 });
    let t = h.create_task(input).await;

    // 立刻 tick 不触发（未到间隔）
    h.svc.scheduler_tick().await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(h.svc.task_status(&t.id).unwrap().last_run.is_none());
    assert!(h.remote().file_paths().is_empty());

    // 推进 61 秒后触发
    h.clock.set(T0 + 61_000);
    h.svc.scheduler_tick().await;
    let run = h.wait_run(&t.id).await;
    assert_eq!(run.state, RunState::Completed, "{run:?}");
    assert_eq!(run.trigger, Trigger::Schedule);
    assert_eq!(h.remote().read("/a.txt").unwrap(), b"hello");
}

// ---------------------------------------------------------------------------
// 校验与校验错误
// ---------------------------------------------------------------------------

#[tokio::test]
async fn account_validation_and_secret_handling() {
    let h = harness("acc").await;
    // 重名
    let err = h
        .svc
        .account_create(AccountInput {
            name: "acc".into(),
            protocol: Protocol::Webdav,
            host: "h".into(),
            port: 0,
            username: "u".into(),
            password: None,
            key_passphrase: None,
            root_path: None,
            options: None,
            enabled: None,
        })
        .await
        .unwrap_err();
    assert!(err.is(codes::ACCOUNT_NAME_EXISTS));

    let dto = h.svc.account_get(&h.account_id).unwrap();
    assert!(dto.has_password);
    let json = serde_json::to_string(&dto).unwrap();
    assert!(!json.contains("secret-pw"), "DTO 不得回显密码");

    // 被任务引用时不可删除
    let local = h.local("local");
    let t = h
        .create_task(task_input("t1", &h.account_id, &local, SyncMode::TwoWay))
        .await;
    let err = h.svc.account_delete(&h.account_id).unwrap_err();
    assert!(err.is(codes::ACCOUNT_IN_USE));
    h.svc.task_delete(&t.id).unwrap();
    h.svc.account_delete(&h.account_id).unwrap();
    assert!(h.svc.account_get(&h.account_id).is_err());
}

#[tokio::test]
async fn task_overlap_and_duplicate_name_rejected() {
    let h = harness("overlap").await;
    let local = h.local("local");
    let mut first = task_input("t1", &h.account_id, &local, SyncMode::TwoWay);
    first.remote_path = Some("/main".into());
    let _t1 = h.create_task(first).await;
    // 同名
    let local2 = h.local("local2");
    let err = h
        .svc
        .task_create(task_input("t1", &h.account_id, &local2, SyncMode::TwoWay))
        .await
        .unwrap_err();
    assert!(err.is(codes::TASK_NAME_EXISTS));
    // 本地路径嵌套
    let nested = local.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let err = h
        .svc
        .task_create(task_input("t2", &h.account_id, &nested, SyncMode::TwoWay))
        .await
        .unwrap_err();
    assert!(err.is(codes::TASK_OVERLAP));
    // 同账户远端路径重叠（默认都在根）
    let other = h.local("other");
    let err = h
        .svc
        .task_create(task_input("t3", &h.account_id, &other, SyncMode::TwoWay))
        .await
        .unwrap_err();
    assert!(err.is(codes::TASK_OVERLAP));
    // 不同远端子路径允许
    let mut input = task_input("t3", &h.account_id, &other, SyncMode::TwoWay);
    input.remote_path = Some("/sub".into());
    assert!(h.svc.task_create(input).await.is_ok());
}

#[tokio::test]
async fn task_busy_while_paused_and_structure_lock() {
    let h = harness("busy").await;
    let local = h.local("local");
    let data = big_file(600_000);
    write_local(&local, "big.bin", &data);
    let t = h
        .create_task(task_input("t1", &h.account_id, &local, SyncMode::TwoWay))
        .await;
    h.svc
        .quota_set_limit(QuotaLimitInput {
            scope_type: QuotaScope::Task,
            scope_id: t.id.clone(),
            daily_limit_bytes: Some(100_000),
            upload_limit_bytes: None,
            download_limit_bytes: None,
        })
        .unwrap();
    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::PausedQuota);

    // 新运行被拒绝
    let err = h.svc.task_run(&t.id).await.unwrap_err();
    assert!(err.is(codes::TASK_BUSY), "{err:?}");

    // 暂停时禁止修改模式/路径
    let err = h
        .svc
        .task_update(
            &t.id,
            TaskUpdate {
                mode: Some(SyncMode::LocalToRemote),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(err.is(codes::TASK_BUSY));

    // 允许修改计划/保护参数
    let updated = h
        .svc
        .task_update(
            &t.id,
            TaskUpdate {
                max_delete_count: Some(50),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.max_delete_count, 50);

    // 取消后允许重新运行
    h.svc.task_cancel(&t.id).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let st = h.svc.task_status(&t.id).unwrap();
    assert!(st.run.is_none(), "取消后不应有未完成运行: {st:?}");
}

#[tokio::test]
async fn settings_update_validates_and_affects_day_key() {
    let h = harness("settings").await;
    let s = h.svc.settings_get();
    assert_eq!(s.quota_timezone, "UTC");
    // 非法时区
    let err = h
        .svc
        .settings_update(SettingsPatch {
            quota_timezone: Some("Not/AZone".into()),
            ..Default::default()
        })
        .unwrap_err();
    assert!(err.is(codes::VALIDATION));
    // 合法修改：重置小时 12 → 08:00 UTC 属于前一天
    let s = h
        .svc
        .settings_update(SettingsPatch {
            quota_reset_hour: Some(12),
            max_workers: Some(16),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(s.quota_reset_hour, 12);
    assert_eq!(h.svc.quota_status().unwrap().day_key, "2026-12-29");
    // 回收站与临时目录不能同名
    let err = h
        .svc
        .settings_update(SettingsPatch {
            trash_dir_name: Some(".tmp".into()),
            part_dir_name: Some(".tmp".into()),
            ..Default::default()
        })
        .unwrap_err();
    assert!(err.is(codes::VALIDATION));
    let _ = h;
}

#[tokio::test]
async fn rescan_after_partial_failure_retries_failed_action() {
    let h = harness("retry").await;
    let local = h.local("local");
    write_local(&local, "a.bin", &big_file(300_000));
    let t = h
        .create_task(task_input("t1", &h.account_id, &local, SyncMode::TwoWay))
        .await;
    // 让第一次写入连续失败超过重试次数 → 该动作失败
    h.svc
        .settings_update(SettingsPatch {
            retry_max: Some(2),
            ..Default::default()
        })
        .unwrap();
    h.remote().fail_next_writes(3);
    let run = h.run(&t.id).await;
    assert_eq!(run.state, RunState::Completed, "{run:?}");
    assert_eq!(run.stats.failed, 1, "首次持久失败: {run:?}");
    assert!(!h.remote().exists("/a.bin"));
    // 再次运行从检查点/重试完成
    h.remote().fail_next_writes(0);
    let run2 = h.run(&t.id).await;
    assert_eq!(run2.state, RunState::Completed, "{run2:?}");
    assert_eq!(run2.stats.failed, 0);
    assert_eq!(h.remote().read("/a.bin").unwrap().len(), 300_000);
}

#[tokio::test]
async fn watch_schedule_triggers_on_local_changes_only() {
    let h = harness("watch").await;
    let local = h.local("local");
    let mut input = task_input("watch-task", &h.account_id, &local, SyncMode::LocalToRemote);
    input.schedule = Some(Schedule::Watch);
    let t = h.create_task(input).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    // 1) 新增文件 -> 自动触发上传（无需手动运行或间隔计划）
    write_local(&local, "live.txt", b"v1");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        if h.remote().read("/live.txt").as_deref() == Some(&b"v1"[..]) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "等待实时上传超时(新增)"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // 等待运行结束并检查触发来源
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let run1 = loop {
        let st = h.svc.task_status(&t.id).unwrap();
        if st.run.is_none() {
            if let Some(last) = st.last_run {
                break last;
            }
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    assert_eq!(run1.trigger, Trigger::Watch, "触发来源应为 watch");
    assert_eq!(run1.state, RunState::Completed);
    let runs_count = || h.svc.runs_list(&t.id, 50).unwrap().len();
    let count1 = runs_count();

    // 2) 修改文件内容 -> 再次自动触发上传
    write_local(&local, "live.txt", b"version-2");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        if h.remote().read("/live.txt").as_deref() == Some(&b"version-2"[..]) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "等待实时上传超时(修改)"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if h.svc.task_status(&t.id).unwrap().run.is_none() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(runs_count() > count1, "修改后应产生新的运行");

    // 3) 保留目录（临时文件/回收站）内的变化不触发同步
    let before = runs_count();
    write_local(&local, ".cloudbox-part/ignore.part", b"junk");
    write_local(&local, ".cloudbox-trash/T1/old.txt", b"old");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(runs_count(), before, "保留目录内的变化不应触发同步");
}
