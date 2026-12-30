//! 真实 WebDAV 服务契约测试（默认 #[ignore]）。
//!
//! 运行方式（凭据只通过环境变量传入，不落库）：
//! ```bash
//! CLOUDBOX_TEST_WEBDAV_URL=http://host:port \
//! CLOUDBOX_TEST_WEBDAV_USER=user \
//! CLOUDBOX_TEST_WEBDAV_PASS=pass \
//! CLOUDBOX_TEST_WEBDAV_ROOT=/dav \
//! cargo test -p cloudbox-proto --test live_webdav -- --ignored --nocapture
//! ```

use cloudbox_proto::conformance::run_conformance;
use cloudbox_proto::webdav::{WebDavAuth, WebDavConfig, WebDavFs};
use cloudbox_proto::RemoteFs;

#[tokio::test]
#[ignore = "需要真实 WebDAV 服务，通过 CLOUDBOX_TEST_WEBDAV_* 环境变量启用"]
async fn live_webdav_conformance() {
    let url = std::env::var("CLOUDBOX_TEST_WEBDAV_URL").expect("CLOUDBOX_TEST_WEBDAV_URL");
    let user = std::env::var("CLOUDBOX_TEST_WEBDAV_USER").expect("CLOUDBOX_TEST_WEBDAV_USER");
    let pass = std::env::var("CLOUDBOX_TEST_WEBDAV_PASS").expect("CLOUDBOX_TEST_WEBDAV_PASS");
    // 说明：URL 已包含账户根路径（如 http://host:300/dav）；Git Bash 下传 /xxx 形式的环境变量
    // 前需设置 MSYS_NO_PATHCONV=1，否则 MSYS 会把以 / 开头的值转成 Windows 路径。
    let base = url.trim_end_matches('/').to_string();
    let fs = WebDavFs::new(WebDavConfig {
        base_url: base,
        username: user,
        password: pass,
        auth: WebDavAuth::Basic,
        verify_tls: false,
        ca_cert_path: None,
        io_timeout_secs: 30,
        connect_timeout_secs: 10,
    })
    .expect("构建 WebDavFs");
    let info = fs.probe().await.expect("probe");
    println!("probe: {info:?}");
    assert!(info.root_exists);
    run_conformance(&fs, "/cb-conformance").await;
}
