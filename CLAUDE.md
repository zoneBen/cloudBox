# cloudBox — 项目规范

Rust 文件同步工具：在本地目录与 WebDAV / FTP(S) / SFTP 远端存储之间同步。
Windows 用 Rust + Tauri v2 桌面端；Linux 用 Rust 无头服务 + 内嵌 Web 管理界面；两端共享同一核心。
完整设计见 `docs/`（索引：`docs/README.md`）。本文件记录**已确认的核心规范**，实现与评审以本文件与 docs 为准；二者冲突时以 docs 详细条款为准并同步修正本文件。

## 已确认的产品决策

- 架构：**同一核心，两种外壳**。Linux 端管理本机同步任务（非中心调度多客户端）。外壳只做协议翻译，禁止业务逻辑。
- 账户 = 远端存储凭证（协议、主机、端口、用户名、密码/密钥、根路径、选项）；无管理端用户体系。`cloudbox-server` 监听非回环地址时必须配置 `api_token` 否则拒绝启动。
- 流量限制：**全局 / 账户 / 任务** 三个作用域都可设置每日额度，同时生效取最严；每个作用域支持 **总流量（上行+下行）/ 上行 / 下行** 三个独立可空限额（v0.1.3，一次性调整只作用于总流量）；上行与下行流量都记账、总流量按合计校验。
- 删除策略：可配置 `keep | delete | trash`（默认 `trash`），并有回收站（可恢复、按天数和容量清理）。
- 同步模式：`two_way`、`local_to_remote`、`remote_to_local`。执行计划：`manual`、`interval`、`daily`、`watch`（实时监听本地变化，notify + 10 秒防抖，触发来源 `Trigger::Watch`）。
- UI 风格：清爽风（浅灰底、白卡片、蓝主色、三栏布局），遵循 `docs/09-UI设计规范.md` 的设计令牌。
- 桌面端：Windows 托盘常驻（关闭/最小化隐藏到托盘，左键恢复、右键退出），设置页提供“开机自启”开关（tauri-plugin-autostart）；应用图标为云朵。
- 打包发布：GitHub Actions，tag `v*` 自动触发 + `workflow_dispatch` 手动触发，8 类制品（deb×3、rpm×2、tar.gz×2、Windows exe×1），见 `docs/11-打包与发布.md`。

## 工作区与分层（硬性）

```
crates/cloudbox-proto    # RemoteFs trait + webdav/ftp/sftp 实现；不依赖 core
crates/cloudbox-core     # domain / store(SQLite) / engine / trash / quota / throttle / scheduler / AppService
crates/cloudbox-server   # axum HTTP API + SSE + rust-embed 前端；bin: cloudbox-server
apps/desktop/            # Tauri v2（src-tauri 为薄命令层）
web/                     # React + TS + Vite 前端，两端共用同一 dist
packaging/               # nfpm、systemd、install/uninstall 脚本
.github/workflows/       # ci.yml、release.yml
docs/                    # 设计文档
```

- 依赖方向：`cloudbox-server → cloudbox-core → cloudbox-proto`；`src-tauri → cloudbox-core`；核心禁止依赖 tauri/axum/HTTP 框架；协议细节只存在于 `cloudbox-proto`。
- 外壳与前端只能经 `AppService`（或 `CloudboxClient` 接口）访问功能，禁止直接调 `store`/`engine`。
- Rust DTO 一律 `#[serde(rename_all = "camelCase")]`；枚举值、错误码为 `snake_case` / `UPPER_SNAKE_CASE` 字符串。
- 错误：核心用 `thiserror` 的 `CoreError` + 稳定错误码（见 docs/08 §3.3）；HTTP 响应信封 `{ok, data}` / `{ok:false, error:{code,message,details}}`；Tauri 命令 1:1 包装同一 `AppService` 方法与 DTO。

## 数据与时间规范

- SQLite（rusqlite `bundled`，WAL、`foreign_keys=ON`、`busy_timeout=5000`），迁移 `store/migrations/NNNN_*.sql` **只追加不改旧文件**。
- ID 用 UUIDv7 字符串；时间戳存 UTC 毫秒；路径相对形式统一 POSIX `/`，拒绝 `..`/绝对路径/保留目录。
- 保留目录（自动排除出扫描，用户过滤器不可覆盖）：`.cloudbox-trash/`（回收站）、`.cloudbox-part/`（传输临时文件），名称可经 settings 覆盖。
- 数据库表与字段以 `docs/03-数据模型.md` 为准；新增字段用新迁移。
- 凭证绝不明文落库/落日志/回显 API：AES-256-GCM 密文存 `secrets` 表；主密钥 Windows 用 `keyring`，Linux 用 `CLOUDBOX_MASTER_KEY` 或 `data/master.key`（0600）。

## 同步引擎核心不变量

- 三方比较：基线 `sync_entries` vs 本地当前 vs 远端当前；变化判定 `size` 不同或 `|mtime 差| > 2000ms`（`verify_content=true` 时相同大小不同 mtime 再比 SHA-256）。决策矩阵见 `docs/04-同步引擎.md` §2，**实现必须逐条对应并有测试**。
- 单向模式：源端恒胜；`keep` = 增量（不删目标端），`delete`/`trash` = 镜像（目标端多余项被删/入回收站）；不使用冲突策略。
- 冲突策略默认 `keep_both`（原路径=本地版本，副本名 `<stem>.conflict-remote-<UTC时间戳>.<ext>`）；`ask` 记入 `conflicts` 并跳过该文件，不阻塞任务。
- `keep` 删除策略通过墓碑 `tombstone=local_deleted_kept|remote_deleted_kept` 实现；远端/本地对应快照不变则不回拉，变了则视为新文件重新同步。
- 传输：256 KiB 分块（`TRANSFER_CHUNK`）；先写 `.cloudbox-part/` 临时文件再原子重命名落地；上传保留源 mtime（filetime）；重试 3 次指数退避（250ms/1s/4s），仅 `Transient` 类错误重试；认证失败暂停该账户全部任务。
- 同一任务同时只允许一个活动 Run；无活动 Run 才允许修改模式/路径/账户。
- 安全闸门：删除/入回收站动作数 > `max_delete_count`(100) 或比例 > `max_delete_ratio`(0.2) 且 > 10 → Run 进入 `PausedSafety`，需 `confirm_deletions=true` 才继续。
- 进度事件：每 500ms 聚合推送；所有 Run 状态、动作、检查点必须持久化以支持崩溃恢复。

## 配额与流量（硬性口径）

- `quota_limits` 每作用域有 `daily_limit_bytes`（总流量）、`upload_limit_bytes`（上行）、`download_limit_bytes`（下行），任一 `NULL` 即该维度不限；预扣时同时校验总流量与当前方向限额；耗尽 `details.dimension = total|upload|download`。

- 计量 = **文件内容负载字节**（远端写入/读取的数据流）；不统计控制流量、本地 IO、哈希、服务器端 rename/move（含移入远端回收站）。
- 记账采用**预扣-回滚**：`reserve(want)` 在事务内同时给 global/account/task 三维度加账（`traffic_usage` 按 `day_key+scope+direction`）；`want = min(256KiB, 文件剩余, 各启用维度剩余)`；失败 `rollback`。崩溃最多多计在途分块，不允许少计。
- `day_key = (now(quota.timezone) - reset_hour 小时) 的 YYYY-MM-DD`；默认 `quota.timezone` = 系统本地时区、`reset_hour=0`。日切由调度器 tick（30s）比较 `day_key` 检测，把 `PausedQuota` 且 `auto_resume=1` 的 Run 自动恢复。
- 额度耗尽：在分块边界暂停整个 Run（`PausedQuota`），保存检查点；次日从检查点续传。WebDAV 上传不支持续传 → 从头重传并重新计费，UI 必须提前警示。
- 一次性调整 `quota_adjustments.extra_bytes` 可正可负；有效额度 `= max(0, daily_limit + Σ调整)`。
- 带宽限速（令牌桶）与每日额度独立：global 与 account 两层、上传/下载分别配置，`NULL`=不限。

## 协议能力要点（v1）

| 能力 | WebDAV | FTP/FTPS | SFTP |
|------|--------|----------|------|
| 上传续传 | ❌ 从 0 重传 | ✅ REST+STOR 写临时文件 | ✅ 偏移随机写 |
| 下载续传 | ✅ Range | ✅ REST+RETR | ✅ seek |
| 原子重命名覆盖 | ✅ MOVE Overwrite:T | ⚠️ 先删后改名 | ✅ posix-rename（退回先删后改） |
| 服务器端移动（回收站） | ✅ MOVE | ✅ RNFR/RNTO | ✅ rename |
| mtime 精度 | 1s | 1s（MLSD；LIST 回退为分钟） | 1s |

- 所有协议实现必须通过 `cloudbox-proto::conformance` 契约测试（真实服务可用 `tests/live_webdav.rs` 等 `#[ignore]` 用例 + 环境变量凭据验证）；SFTP 主机指纹默认 `strict`；WebDAV 默认 rustls 校验 TLS；FTP 默认被动模式 + UTF-8。
- WebDAV 兼容性（v0.1.1 实测）：`MOVE` 的 `Destination` 先发绝对 URI，400/502 时回退带部署前缀的绝对路径；解析 PROPFIND `href` 时剥离 `base_url` 路径前缀；`delete_file`/`delete_dir` 先校验类型、`delete_dir` 先确认空目录（网关 DELETE 集合可能递归删除）。详见 `docs/05-协议适配层.md` §8。
- `FakeRemoteFs`（内存）用于核心集成测试，不依赖网络与真实时钟（注入时钟）。

## Linux 运行布局与打包（硬性）

- 软件名 `cloudbox`；安装根 `/opt/apps/cloudbox/`：`bin/cloudbox-server`、`config/config.toml`、`data/`、`logs/`；所有默认运行/日志/配置目录都在 `/opt/apps/cloudbox/` 下；env `CLOUDBOX_HOME` 可覆盖根。
- 系统用户 `cloudbox`，目录 750；systemd unit 安装到 `/usr/lib/systemd/system/cloudbox.service`，**默认 enable 开机自启**，默认监听 `127.0.0.1:8787`。
- 制品（版本 = tag 去 `v`）：
  - `cloudbox_<ver>_amd64.deb`、`_arm64.deb`、`_armhf.deb`（Ubuntu 18.04+，在 `ubuntu:18.04` 容器构建，glibc 2.27 基线）
  - `cloudbox-<ver>-1.el7.x86_64.rpm`（`centos:7` 容器构建，glibc 2.17 基线）、`...aarch64.rpm`（原生 arm64 runner + alpine 静态 musl 构建，兼容 CentOS 7+ aarch64）
  - `cloudbox-<ver>-linux-x86_64.tar.gz`、`-linux-aarch64.tar.gz`（内含 `install.sh`、`uninstall.sh`、`cloudbox.service`、`config/config.toml.example`）
  - `cloudbox_<ver>_x64-setup.exe`（Windows 10+ x64，Tauri NSIS）
  - `SHA256SUMS`
- deb/rpm 用 nFPM 生成；维护脚本在 `packaging/scripts/`；卸载默认保留 `data/`、`config/`，`--purge`/显式配置才清除。
- GitHub Actions：`.github/workflows/release.yml`，`on: push: tags: ["v*"]` 与 `workflow_dispatch`（输入 `tag`、`publish`）；tag 触发时创建 Release 并上传全部制品；手动触发默认仅产出 artifacts，`publish=true` 才发 Release。版本号校验 `^v\d+\.\d+\.\d+`。

## 前端规范

- React + TypeScript + Vite + TanStack Query；`web/src/api/types.ts` 与 Rust DTO 对齐；`CloudboxClient` 双实现（HTTP / Tauri）；路由页面见 docs/09 §5。
- 样式只用 `web/src/styles/tokens.css` 中的设计令牌（颜色、间距 4 的倍数、圆角 6/8/12、字体 ≤ 2 族）；不得引入默认模板观感或额外 UI 组件库；状态不只用颜色区分；不加载外网资源。
- 动效仅 transform/opacity，120–200ms；`prefers-reduced-motion` 关闭。

## 测试与提交

- TDD：先写失败测试；核心/协议 crate 覆盖率 ≥ 80%（`cargo llvm-cov`）；协议实现过共享契约测试；三协议 docker 集成测试 `#[ignore]` 在 CI 单独 job 运行。
- **提交节奏（硬性）：每完成并验证一小步就立即提交到 git。** "一小步"= 一个可编译、测试通过的功能增量（一个模块、一组接口、一个页面、一个打包配置）。验证 = 至少运行相关的 `cargo test` / `cargo check` / `pnpm build`；验证通过后立刻 `git add` + `git commit`（Conventional Commits），不要攒大提交，不要提交未验证或半成品代码。
- 每次提交前：`cargo fmt --check`、`cargo clippy --workspace -- -D warnings`、`cargo test --workspace`、`pnpm -C web build`（阶段性与全量按范围执行）。
- Conventional Commits（`feat:` `fix:` `refactor:` `docs:` `test:` `chore:` `ci:` `perf:`），不加署名尾注。
- 修改领域枚举、决策矩阵、配额口径、API 契约、目录布局或打包规范时，必须同步更新 `docs/` 与本文件。

## 实现现状与高频命令（v0.1.3）

- 代码已落地：`cloudbox-proto`（Fake/WebDAV/FTP/FTPS/SFTP + 契约测试）、`cloudbox-core`（领域/存储/引擎/配额/回收站/调度/AppService + 单测与端到端集成测试）、`cloudbox-server`（axum API + SSE + 内嵌前端 + 鉴权 + API 测试）、`web/`（React+TS 六页面，`pnpm build` 通过）、`apps/desktop/src-tauri`（Tauri v2 薄命令层，`cargo check` 通过）、`packaging/` 与 `.github/workflows/{ci,release}.yml`。
- 与设计文档的已知偏差与简化（WebDAV Digest、FTPS implicit、verify_content 远端哈希、单 Run 串行执行、冲突 resolve 语义、预演不落库、仅配置额度时记账等）统一记录在 `docs/12-实现说明与偏差.md`，修改相关逻辑时同步更新该文档。
- `apps/desktop/src-tauri` 为独立 Cargo 工程（不在根 workspace，`apps/desktop/src-tauri/Cargo.lock` 单独提交）；`web/` 为独立 pnpm 工程（pnpm v12 需 `web/pnpm-workspace.yaml` 的 `allowBuilds: { esbuild: true }`）。
- 本机（Windows）默认使用 `stable-x86_64-pc-windows-msvc` 工具链（已 `rustup override set`）；仓库 `.cargo/config.toml` 仅配置 Linux 交叉链接器。
- 常用验证：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`pnpm -C web build`、`(cd apps/desktop/src-tauri && cargo check)`。
