# cloudBox

Rust 文件同步工具：在本地目录与 **WebDAV / FTP(S) / SFTP** 远端存储之间同步。
Windows 使用 Rust + Tauri v2 桌面端；Linux 使用 Rust 无头服务 + 内嵌 Web 管理界面；两端共享同一 `cloudbox-core`。

- 设计文档：[`docs/README.md`](docs/README.md)（实现差异见 [`docs/12-实现说明与偏差.md`](docs/12-实现说明与偏差.md)）
- 项目规范：[`CLAUDE.md`](CLAUDE.md)

## 功能概览

- 账户：远端存储凭证（加密存储，绝不回显）；支持 WebDAV(Basic/Bearer)、FTP、FTPS(显式 TLS)、SFTP(密码/私钥)。
- 同步任务：`two_way` / `local_to_remote` / `remote_to_local`；冲突策略 `keep_both | newer_wins | local_wins | remote_wins | ask`。
- 执行计划：手动 / 间隔 N 分钟 / 每日定时 / **实时监听本地变化**（文件新增、修改、删除停止约 10 秒后自动同步、连续写入合并，无变化不扫描不访问远端）。
- 删除策略：`keep`（保留不传播，墓碑防回拉）/ `delete`（传播删除）/ `trash`（移入回收站，可恢复；默认 30 天 / 可设容量）。
- 每日流量额度：全局 / 账户 / 任务 三个作用域，每个作用域支持 **总流量（上行+下行）/ 上行 / 下行** 三个独立限额（可随时修改，留空=不限），同时生效取最严；用尽后在分块边界暂停并保存检查点，次日自动续传；支持一次性调整（作用于总流量）与带宽限速（令牌桶）。
- 桌面端：系统托盘常驻（关闭/最小化隐藏到托盘继续同步，托盘左键恢复、右键退出）、设置页开关“开机自启”、云朵图标。
- 安全闸门：批量删除保护、删除前确认、磁盘/路径校验、任务路径互斥。
- 管理界面：同步任务（预演差异/进度/冲突/设置）、账户、回收站、流量统计、运行记录、设置。

## 目录结构

```
crates/cloudbox-proto     RemoteFs 抽象 + WebDAV / FTP / SFTP 实现 + FakeRemoteFs + 契约测试
crates/cloudbox-core      领域模型 / SQLite 存储 / 同步引擎 / 配额 / 回收站 / 调度 / AppService
crates/cloudbox-server    axum HTTP API + SSE + 内嵌 Web UI（bin: cloudbox-server）
apps/desktop/src-tauri    Tauri v2 桌面端（独立 Cargo 工程，薄命令层 1:1 暴露 AppService）
web/                      React + TypeScript + Vite 前端（两端共用同一 dist）
packaging/                nFPM 模板、systemd、install/uninstall、config 示例
.github/workflows/        ci.yml / release.yml
docs/                     设计文档
```

## 开发与测试

```bash
# Rust 核心 + 协议 + 服务端
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 前端（构建产物同时被 cloudbox-server rust-embed 与 Tauri 使用）
pnpm -C web install          # 首次安装依赖
pnpm -C web build

# 桌面端（需安装 tauri-cli：cargo install tauri-cli --version "^2"）
cd apps/desktop/src-tauri
cargo check
cargo tauri dev              # 需先完成 pnpm -C web install
```

## 运行

### Linux 无头服务（Web 管理端）

```bash
cargo run -p cloudbox-server -- --config /path/to/config.toml
# 或通过 CLOUDBOX_HOME 指定根目录（内含 config/config.toml、data/、logs/）
CLOUDBOX_HOME=/opt/apps/cloudbox ./target/release/cloudbox-server
```

- 默认监听 `http://127.0.0.1:8787/`，直接打开浏览器即可管理。
- 若将 `server.bind` 改为非回环地址，必须同时设置 `server.api_token`，否则拒绝启动；前端“设置”页可填写 Token。

### 打包与发布

- 推送 tag `vX.Y.Z` 自动触发 `.github/workflows/release.yml`，产出：
  - `cloudbox_<ver>_amd64.deb`、`_arm64.deb`、`_armhf.deb`（`ubuntu:18.04` 容器构建，glibc 2.27 基线）
  - `cloudbox-<ver>-1.el7.x86_64.rpm`、`-1.el7.aarch64.rpm`（`centos:7` 容器构建，glibc 2.17 基线）
  - `cloudbox-<ver>-linux-x86_64.tar.gz`、`-linux-aarch64.tar.gz`（含 `install.sh` / `uninstall.sh` / `cloudbox.service`）
  - `cloudbox_<ver>_x64-setup.exe`（Windows 10+ x64，Tauri NSIS）
  - `SHA256SUMS`
- 也可在 Actions 页面手动触发 `release` 工作流并填写 `tag`（可选 `publish=true` 创建 Release）。
- Linux 安装布局：`/opt/apps/cloudbox/{bin,config,data,logs}`，systemd 服务 `cloudbox.service` 默认开机自启；卸载默认保留数据与配置（`--purge` 或 deb purge 完全清除）。
