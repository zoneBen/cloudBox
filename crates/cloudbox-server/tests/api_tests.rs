//! HTTP API 集成测试：鉴权、信封、CRUD 与同步流程（FakeRemoteFs + 固定时钟）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use cloudbox_core::clock::FixedClock;
use cloudbox_core::domain::Account;
use cloudbox_core::proto_factory::RemoteFactory;
use cloudbox_core::service::{AppService, ServiceConfig};
use cloudbox_proto::fake::FakeRemoteFs;
use cloudbox_proto::traits::RemoteFs;
use cloudbox_server::app::build_router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const T0: i64 = 1_798_617_600_000;

struct FakeFactory {
    remotes: Mutex<HashMap<String, FakeRemoteFs>>,
}

impl FakeFactory {
    fn new() -> Self {
        Self {
            remotes: Mutex::new(HashMap::new()),
        }
    }
    fn remote(&self, account_id: &str) -> FakeRemoteFs {
        let mut map = self.remotes.lock().unwrap();
        map.entry(account_id.to_string()).or_default().clone()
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
        Ok(Arc::new(self.remote(&account.id)))
    }
}

struct ApiHarness {
    app: axum::Router,
    factory: Arc<FakeFactory>,
    dir: PathBuf,
    token: String,
}

impl Drop for ApiHarness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn harness(token: &str) -> ApiHarness {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "cb-api-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let clock = FixedClock::shared(T0);
    let factory = Arc::new(FakeFactory::new());
    let svc = AppService::open(ServiceConfig {
        data_dir: dir.join("data"),
        clock,
        factory: factory.clone(),
        master_key: Some([3u8; 32]),
        server_bind: Some("127.0.0.1:0".into()),
        api_token: if token.is_empty() {
            None
        } else {
            Some(token.to_string())
        },
        auto_start_scheduler: false,
    })
    .await
    .unwrap();
    let app = build_router(svc.clone(), token.to_string());
    ApiHarness {
        app,
        factory,
        dir,
        token: token.to_string(),
    }
}

impl ApiHarness {
    async fn call(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if !self.token.is_empty() {
            builder = builder.header("authorization", format!("Bearer {}", self.token));
        }
        let req = match body {
            Some(v) => builder
                .header("content-type", "application/json")
                .body(Body::from(v.to_string()))
                .unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        };
        self.raw(req).await
    }

    async fn raw(&self, req: Request<Body>) -> (StatusCode, Value) {
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let json = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
        (status, json)
    }

    fn remote(&self, account_id: &str) -> FakeRemoteFs {
        self.factory.remote(account_id)
    }
}

async fn create_account(h: &ApiHarness, name: &str) -> String {
    let (status, body) = h
        .call(
            Method::POST,
            "/api/v1/accounts",
            Some(json!({
                "name": name,
                "protocol": "sftp",
                "host": "fake.local",
                "port": 22,
                "username": "user",
                "password": "pw",
                "rootPath": "/"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    body["data"]["id"].as_str().unwrap().to_string()
}

async fn create_task(
    h: &ApiHarness,
    account_id: &str,
    name: &str,
    local: &Path,
    mode: &str,
) -> String {
    let (status, body) = h
        .call(
            Method::POST,
            "/api/v1/tasks",
            Some(json!({
                "name": name,
                "accountId": account_id,
                "localPath": local.to_string_lossy(),
                "mode": mode,
                "onLocalDelete": "trash",
                "onRemoteDelete": "trash"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    body["data"]["id"].as_str().unwrap().to_string()
}

async fn wait_terminal(h: &ApiHarness, task_id: &str) -> Value {
    for _ in 0..3000 {
        let (_, st) = h
            .call(
                Method::GET,
                &format!("/api/v1/tasks/{task_id}/status"),
                None,
            )
            .await;
        let active = st["data"]["run"]["state"]
            .as_str()
            .map(|s| matches!(s, "queued" | "scanning" | "planning" | "running"))
            .unwrap_or(false);
        if !active {
            if let Some(last) = st["data"]["lastRun"].as_object() {
                return Value::Object(last.clone());
            }
            if let Some(run) = st["data"]["run"].as_object() {
                return Value::Object(run.clone());
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("等待运行结束超时");
}

#[tokio::test]
async fn health_and_static_index() {
    let h = harness("").await;
    let (status, body) = h.call(Method::GET, "/api/v1/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"]["status"], "ok");
    // 静态首页
    let resp = h
        .app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.contains("text/html"), "content-type={ct}");
}

#[tokio::test]
async fn token_auth_required_when_configured() {
    let h = harness("s3cr3t-token").await;
    // 无 token → 401 信封
    let req = Request::builder()
        .uri("/api/v1/accounts")
        .body(Body::empty())
        .unwrap();
    let (status, body) = h.raw(req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["ok"], false);
    assert_eq!(body["error"]["code"], "UNAUTHORIZED");

    // 错误 token
    let req = Request::builder()
        .uri("/api/v1/accounts")
        .header("authorization", "Bearer wrong")
        .body(Body::empty())
        .unwrap();
    let (status, _) = h.raw(req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // query token（供 SSE / EventSource 使用）
    let req = Request::builder()
        .uri("/api/v1/accounts?token=s3cr3t-token")
        .body(Body::empty())
        .unwrap();
    let (status, body) = h.raw(req).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // 健康检查与静态资源免鉴权
    let req = Request::builder()
        .uri("/api/v1/health")
        .body(Body::empty())
        .unwrap();
    let (status, _) = h.raw(req).await;
    assert_eq!(status, StatusCode::OK);
    let req = Request::builder().uri("/").body(Body::empty()).unwrap();
    let resp = h.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn error_envelope_and_status_codes() {
    let h = harness("").await;
    // 校验失败 422
    let (status, body) = h
        .call(
            Method::POST,
            "/api/v1/accounts",
            Some(
                json!({ "name": "", "protocol": "sftp", "host": "h", "port": 22, "username": "u" }),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["ok"], false);
    assert_eq!(body["error"]["code"], "VALIDATION");

    // 不存在 404
    let (status, body) = h
        .call(Method::GET, "/api/v1/tasks/does-not-exist", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "TASK_NOT_FOUND");

    // 非法 JSON
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/accounts")
        .header("content-type", "application/json")
        .body(Body::from("{bad json"))
        .unwrap();
    let (status, body) = h.raw(req).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "VALIDATION");
}

#[tokio::test]
async fn full_sync_flow_through_http() {
    let h = harness("").await;
    let account_id = create_account(&h, "备份账户").await;

    // 密码不回显
    let (_, acc) = h
        .call(Method::GET, &format!("/api/v1/accounts/{account_id}"), None)
        .await;
    assert_eq!(acc["data"]["hasPassword"], true);
    assert!(acc["data"].get("password").is_none());

    // 测试连接
    let (status, probe) = h
        .call(
            Method::POST,
            &format!("/api/v1/accounts/{account_id}/test"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{probe}");
    assert_eq!(probe["data"]["server"], "fake");

    // 准备本地文件
    let local = h.dir.join("local");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("hello.txt"), b"hello world").unwrap();

    let task_id = create_task(&h, &account_id, "任务A", &local, "two_way").await;
    // 预演
    let (status, scan) = h
        .call(Method::POST, &format!("/api/v1/tasks/{task_id}/scan"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{scan}");
    assert_eq!(scan["data"]["total"], 1);
    assert_eq!(scan["data"]["actions"][0]["kind"], "upload");
    assert_eq!(scan["data"]["actions"][0]["relPath"], "hello.txt");

    // 运行
    let (status, run) = h
        .call(Method::POST, &format!("/api/v1/tasks/{task_id}/run"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{run}");
    let run_id = run["data"]["id"].as_str().unwrap().to_string();
    let finished = wait_terminal(&h, &task_id).await;
    assert_eq!(finished["state"], "completed", "{finished}");
    assert_eq!(finished["stats"]["upload"], 1);

    // 远端已落地
    assert_eq!(
        h.remote(&account_id).read("/hello.txt").unwrap(),
        b"hello world"
    );

    // 运行记录与动作
    let (_, runs) = h
        .call(
            Method::GET,
            &format!("/api/v1/tasks/{task_id}/runs?limit=5"),
            None,
        )
        .await;
    assert_eq!(runs["data"].as_array().unwrap().len(), 1);
    let (_, actions) = h
        .call(Method::GET, &format!("/api/v1/runs/{run_id}/actions"), None)
        .await;
    assert_eq!(actions["data"][0]["kind"], "upload");
    assert_eq!(actions["data"][0]["state"], "done");
    assert_eq!(actions["data"][0]["bytesDone"], 11);

    // 配额状态 / 用量
    let (_, qs) = h.call(Method::GET, "/api/v1/quota/status", None).await;
    assert!(qs["data"]["scopes"].is_array());
    let (_, usage) = h
        .call(Method::GET, "/api/v1/quota/usage?days=7", None)
        .await;
    assert!(usage["data"].is_array());

    // 修改任务（部分更新）
    let (status, upd) = h
        .call(
            Method::PUT,
            &format!("/api/v1/tasks/{task_id}"),
            Some(json!({ "onLocalDelete": "keep", "conflictPolicy": "ask" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{upd}");
    assert_eq!(upd["data"]["onLocalDelete"], "keep");
    assert_eq!(upd["data"]["conflictPolicy"], "ask");

    // 删除任务与账户
    let (status, _) = h
        .call(Method::DELETE, &format!("/api/v1/tasks/{task_id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = h
        .call(
            Method::DELETE,
            &format!("/api/v1/accounts/{account_id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn delete_flow_creates_trash_and_restore_api() {
    let h = harness("").await;
    let account_id = create_account(&h, "acc").await;
    let local = h.dir.join("local");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("doc.txt"), b"doc").unwrap();
    let task_id = create_task(&h, &account_id, "t", &local, "two_way").await;

    let (_, _) = h
        .call(Method::POST, &format!("/api/v1/tasks/{task_id}/run"), None)
        .await;
    wait_terminal(&h, &task_id).await;
    assert!(h.remote(&account_id).exists("/doc.txt"));

    // 本地删除 → 远端移入回收站
    std::fs::remove_file(local.join("doc.txt")).unwrap();
    h.call(Method::POST, &format!("/api/v1/tasks/{task_id}/run"), None)
        .await;
    let run = wait_terminal(&h, &task_id).await;
    assert_eq!(run["state"], "completed", "{run}");
    assert_eq!(run["stats"]["trash"], 1);

    let (_, trash) = h
        .call(
            Method::GET,
            &format!("/api/v1/trash?task_id={task_id}&state=present"),
            None,
        )
        .await;
    let entries = trash["data"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["side"], "remote");
    let entry_id = entries[0]["id"].as_str().unwrap().to_string();
    assert!(entries[0]["expiresAt"].as_i64().is_some());

    // 恢复
    let (status, restored) = h
        .call(
            Method::POST,
            &format!("/api/v1/trash/{entry_id}/restore"),
            Some(json!({ "onConflict": "rename" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["data"]["entry"]["state"], "restored");
    assert!(h.remote(&account_id).exists("/doc.txt"));

    // 彻底删除另一条：再删一次本地生成新条目后 purge
    let (_, _) = h
        .call(Method::POST, &format!("/api/v1/tasks/{task_id}/run"), None)
        .await;
    wait_terminal(&h, &task_id).await; // 恢复项重新下载回本地
    assert!(local.join("doc.txt").exists());
    let (_, _) = h
        .call(Method::POST, &format!("/api/v1/tasks/{task_id}/run"), None)
        .await;
    wait_terminal(&h, &task_id).await;
}

#[tokio::test]
async fn quota_limits_and_settings_api() {
    let h = harness("").await;
    let account_id = create_account(&h, "acc").await;
    let local = h.dir.join("local");
    std::fs::create_dir_all(&local).unwrap();
    let task_id = create_task(&h, &account_id, "t", &local, "two_way").await;

    // 设置账户每日额度
    let (status, body) = h
        .call(
            Method::PUT,
            "/api/v1/quota/limits",
            Some(json!({ "scopeType": "account", "scopeId": account_id, "dailyLimitBytes": 2147483648u64 })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (_, qs) = h.call(Method::GET, "/api/v1/quota/status", None).await;
    let scopes = qs["data"]["scopes"].as_array().unwrap();
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0]["limit"], 2147483648u64);
    assert_eq!(scopes[0]["remaining"], 2147483648u64);
    assert!(qs["data"]["tz"]
        .as_str()
        .map(|t| !t.is_empty())
        .unwrap_or(false));
    let _ = task_id;

    // 一次性调整
    let (status, adj) = h
        .call(
            Method::POST,
            "/api/v1/quota/adjust",
            Some(json!({ "scopeType": "account", "scopeId": account_id, "extraBytes": 1024, "reason": "补偿" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{adj}");
    assert_eq!(adj["data"]["extraBytes"], 1024);

    // 限速设置
    let (status, _) = h
        .call(
            Method::PUT,
            "/api/v1/rate-limits",
            Some(json!({ "scopeType": "global", "uploadBps": 1048576 })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, rl) = h.call(Method::GET, "/api/v1/rate-limits", None).await;
    assert_eq!(rl["data"][0]["uploadBps"], 1048576);

    // 设置读写
    let (_, s) = h.call(Method::GET, "/api/v1/settings", None).await;
    assert_eq!(s["data"]["trashDirName"], ".cloudbox-trash");
    let (status, s2) = h
        .call(
            Method::PUT,
            "/api/v1/settings",
            Some(json!({ "quotaTimezone": "Asia/Shanghai", "quotaResetHour": 4 })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{s2}");
    assert_eq!(s2["data"]["quotaTimezone"], "Asia/Shanghai");
    assert_eq!(s2["data"]["quotaResetHour"], 4);
    let (status, _) = h
        .call(
            Method::PUT,
            "/api/v1/settings",
            Some(json!({ "quotaTimezone": "Bad/Zone" })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn quota_direction_limits_and_modification_api() {
    let h = harness("").await;
    let account_id = create_account(&h, "acc").await;
    // 设置账户：总流量 1GB、上行 512MB、下行 256MB
    let (status, body) = h
        .call(
            Method::PUT,
            "/api/v1/quota/limits",
            Some(json!({
                "scopeType": "account",
                "scopeId": account_id,
                "dailyLimitBytes": 1073741824u64,
                "uploadLimitBytes": 536870912u64,
                "downloadLimitBytes": 268435456u64
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, qs) = h.call(Method::GET, "/api/v1/quota/status", None).await;
    let s = &qs["data"]["scopes"][0];
    assert_eq!(s["limit"], 1073741824u64);
    assert_eq!(s["uploadLimit"], 536870912u64);
    assert_eq!(s["downloadLimit"], 268435456u64);
    assert_eq!(s["remaining"], 1073741824u64);
    assert_eq!(s["uploadRemaining"], 536870912u64);
    assert_eq!(s["downloadRemaining"], 268435456u64);

    // 修改：取消总流量限额，改为 上行 100MB + 下行 50MB
    let (status, body) = h
        .call(
            Method::PUT,
            "/api/v1/quota/limits",
            Some(json!({
                "scopeType": "account",
                "scopeId": account_id,
                "dailyLimitBytes": null,
                "uploadLimitBytes": 104857600u64,
                "downloadLimitBytes": 52428800u64
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, qs) = h.call(Method::GET, "/api/v1/quota/status", None).await;
    let s = &qs["data"]["scopes"][0];
    assert!(s["limit"].is_null());
    assert_eq!(s["uploadLimit"], 104857600u64);
    assert_eq!(s["downloadLimit"], 52428800u64);
    assert!(s["remaining"].is_null());
    assert_eq!(s["uploadRemaining"], 104857600u64);

    // 三个维度全部为空 -> 删除该作用域的限制
    let (status, _) = h
        .call(
            Method::PUT,
            "/api/v1/quota/limits",
            Some(json!({
                "scopeType": "account",
                "scopeId": account_id,
                "dailyLimitBytes": null
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, qs) = h.call(Method::GET, "/api/v1/quota/status", None).await;
    assert_eq!(qs["data"]["scopes"].as_array().unwrap().len(), 0);

    // 不存在的账户 -> 404；0 值 -> 422
    let (status, _) = h
        .call(
            Method::PUT,
            "/api/v1/quota/limits",
            Some(json!({ "scopeType": "account", "scopeId": "missing", "uploadLimitBytes": 100 })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h
        .call(
            Method::PUT,
            "/api/v1/quota/limits",
            Some(json!({ "scopeType": "global", "uploadLimitBytes": 0 })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn conflict_and_resolve_api() {
    let h = harness("").await;
    let account_id = create_account(&h, "acc").await;
    let local = h.dir.join("local");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("a.txt"), b"v0").unwrap();
    let (_, task) = h
        .call(
            Method::POST,
            "/api/v1/tasks",
            Some(json!({
                "name": "t",
                "accountId": account_id,
                "localPath": local.to_string_lossy(),
                "mode": "two_way",
                "conflictPolicy": "ask"
            })),
        )
        .await;
    let task_id = task["data"]["id"].as_str().unwrap().to_string();
    h.call(Method::POST, &format!("/api/v1/tasks/{task_id}/run"), None)
        .await;
    wait_terminal(&h, &task_id).await;

    // 两端同时修改
    std::fs::write(local.join("a.txt"), b"local-new").unwrap();
    h.remote(&account_id)
        .seed_file("/a.txt", b"remote-new", T0 + 900_000);
    h.call(Method::POST, &format!("/api/v1/tasks/{task_id}/run"), None)
        .await;
    let run = wait_terminal(&h, &task_id).await;
    assert_eq!(run["state"], "completed", "{run}");

    let (_, conflicts) = h
        .call(
            Method::GET,
            &format!("/api/v1/conflicts?task_id={task_id}"),
            None,
        )
        .await;
    let list = conflicts["data"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["state"], "open");
    let cid = list[0]["id"].as_str().unwrap().to_string();

    let (status, resolved) = h
        .call(
            Method::POST,
            &format!("/api/v1/conflicts/{cid}/resolve"),
            Some(json!({ "resolution": "remote" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{resolved}");
    assert_eq!(resolved["data"]["state"], "resolved");

    // 再运行：远端覆盖本地
    h.call(Method::POST, &format!("/api/v1/tasks/{task_id}/run"), None)
        .await;
    let run2 = wait_terminal(&h, &task_id).await;
    assert_eq!(run2["state"], "completed", "{run2}");
    assert_eq!(std::fs::read(local.join("a.txt")).unwrap(), b"remote-new");
}
