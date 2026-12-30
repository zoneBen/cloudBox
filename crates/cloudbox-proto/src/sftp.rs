//! SFTP 客户端实现（`russh` + `russh-sftp`，纯 Rust）。
//!
//! 能力：上传按偏移随机写临时文件后续传，下载 seek 续传，`posix-rename` 原子覆盖（退回先删后改），
//! 主机指纹默认 `strict`（对照 known_hosts），`accept_new` 仅在显式配置时学习新主机密钥。

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use russh::client::Handler;
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileType, OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::error::{ProtoError, ProtoResult};
use crate::model::{Capabilities, EntryKind, RemoteInfo, RemoteMeta, UploadResume};
use crate::paths::RemotePath;
use crate::traits::{ByteStream, RemoteFs};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyPolicy {
    /// 必须存在于 known_hosts，且不可变更
    Strict,
    /// 未知主机接受并写入 known_hosts；已存在但变更仍拒绝
    AcceptNew,
}

impl HostKeyPolicy {
    pub fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "accept_new" | "accept-new" => Self::AcceptNew,
            _ => Self::Strict,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SftpConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: Option<String>,
    pub key_path: Option<String>,
    pub key_passphrase: Option<String>,
    /// 规范化远端根路径：`""` 或 `"/sub/dir"`；为空表示以 `/` 为根。
    pub root_path: String,
    pub host_key_policy: HostKeyPolicy,
    /// 应用私有 known_hosts 路径（位于数据目录下）
    pub known_hosts_path: Option<String>,
    pub io_timeout_secs: u64,
    pub connect_timeout_secs: u64,
}

struct SftpHandler {
    host: String,
    port: u16,
    policy: HostKeyPolicy,
    known_hosts_path: Option<PathBuf>,
}

impl Handler for SftpHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = server_public_key else {
            tracing::warn!("SFTP 拒绝证书形式的服务器密钥");
            return Ok(false);
        };
        let check = |path: &std::path::Path| {
            russh::keys::check_known_hosts_path(&self.host, self.port, key, path)
        };
        let known = match &self.known_hosts_path {
            Some(p) if p.exists() => match check(p) {
                Ok(true) => true,
                Ok(false) => false,
                Err(e) => {
                    tracing::warn!("SFTP 主机密钥校验失败: {e}");
                    return Ok(false);
                }
            },
            _ => false,
        };
        let known = known
            || match russh::keys::check_known_hosts(&self.host, self.port, key) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("SFTP 校验 ~/.ssh/known_hosts 失败: {e}");
                    false
                }
            };
        if known {
            return Ok(true);
        }
        match self.policy {
            HostKeyPolicy::Strict => {
                tracing::warn!(
                    "SFTP 主机 {}:{} 不在 known_hosts 中，已拒绝",
                    self.host,
                    self.port
                );
                Ok(false)
            }
            HostKeyPolicy::AcceptNew => {
                let path = match &self.known_hosts_path {
                    Some(p) => p.clone(),
                    None => default_known_hosts_path(),
                };
                if let Err(e) = append_known_host(&path, &self.host, self.port, key) {
                    tracing::warn!("SFTP 写入 known_hosts 失败: {e}");
                    return Ok(false);
                }
                Ok(true)
            }
        }
    }
}

struct SftpConn {
    _handle: russh::client::Handle<SftpHandler>,
    sftp: SftpSession,
}

pub struct SftpFs {
    cfg: SftpConfig,
    conn: tokio::sync::Mutex<Option<SftpConn>>,
    caps: Capabilities,
}

impl SftpFs {
    pub fn new(cfg: SftpConfig) -> ProtoResult<Self> {
        let cfg = SftpConfig {
            root_path: normalize_root(&cfg.root_path),
            ..cfg
        };
        Ok(Self {
            cfg,
            conn: tokio::sync::Mutex::new(None),
            caps: Capabilities {
                upload_resume: UploadResume::Append,
                download_resume: true,
                atomic_rename: true,
                server_side_move: true,
                mtime_precision_ms: 1000,
                etag_strong: false,
                max_connections: 4,
            },
        })
    }

    fn wire(&self, path: &RemotePath) -> String {
        if self.cfg.root_path.is_empty() {
            path.as_str().to_string()
        } else if path.is_root() {
            self.cfg.root_path.clone()
        } else {
            format!("{}{}", self.cfg.root_path, path.as_str())
        }
    }

    async fn connect(&self) -> ProtoResult<SftpConn> {
        let host_key_policy = self.cfg.host_key_policy;
        let known_hosts_path = self.cfg.known_hosts_path.as_ref().map(PathBuf::from);
        let server_host = self.cfg.host.clone();
        let server_port = self.cfg.port;
        let handler = SftpHandler {
            host: server_host,
            port: server_port,
            policy: host_key_policy,
            known_hosts_path,
        };
        let mut raw_cfg = russh::client::Config::default();
        raw_cfg.inactivity_timeout = Some(std::time::Duration::from_secs(
            self.cfg.io_timeout_secs.max(5),
        ));
        let config = Arc::new(raw_cfg);
        let mut session =
            russh::client::connect(config, (self.cfg.host.as_str(), self.cfg.port), handler)
                .await
                .map_err(map_russh_err)?;

        let auth = match (&self.cfg.key_path, &self.cfg.password) {
            (Some(key_path), _) if !key_path.is_empty() => {
                let key =
                    russh::keys::load_secret_key(key_path, self.cfg.key_passphrase.as_deref())
                        .map_err(|e| ProtoError::Auth(format!("加载 SSH 私钥失败: {e}")))?;
                let hash_alg = session
                    .best_supported_rsa_hash()
                    .await
                    .map_err(map_russh_err)?
                    .flatten();
                let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg);
                session
                    .authenticate_publickey(self.cfg.username.as_str(), key)
                    .await
                    .map_err(map_russh_err)?
            }
            (_, Some(pw)) if !pw.is_empty() => session
                .authenticate_password(self.cfg.username.as_str(), pw.as_str())
                .await
                .map_err(map_russh_err)?,
            _ => return Err(ProtoError::Auth("SFTP 账户未配置密码或私钥".to_string())),
        };
        if !auth.success() {
            return Err(ProtoError::Auth(format!(
                "SFTP 认证失败: {}",
                self.cfg.username
            )));
        }

        let channel = session
            .channel_open_session()
            .await
            .map_err(map_russh_err)?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(map_russh_err)?;
        let sftp = SftpSession::new(channel.into_stream())
            .await
            .map_err(map_sftp_err)?;
        let timeout = self.cfg.io_timeout_secs.max(1);
        sftp.set_timeout(timeout);
        // 确保根目录可访问
        let root = if self.cfg.root_path.is_empty() {
            "/".to_string()
        } else {
            self.cfg.root_path.clone()
        };
        match sftp.metadata(root.as_str()).await {
            Ok(_) => {}
            Err(e) => {
                let err = map_sftp_err(e);
                if !matches!(err, ProtoError::NotFound(_)) {
                    return Err(err);
                }
            }
        }
        Ok(SftpConn {
            _handle: session,
            sftp,
        })
    }

    async fn lock_conn(&self) -> ProtoResult<tokio::sync::MutexGuard<'_, Option<SftpConn>>> {
        let mut guard = self.conn.lock().await;
        if guard.is_none() {
            let conn = self.connect().await?;
            *guard = Some(conn);
        }
        Ok(guard)
    }
}

fn default_known_hosts_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".ssh").join("known_hosts")
}

/// 追加主机公钥到 known_hosts（非 22 端口使用 `[host]:port` 形式）。
fn append_known_host(
    path: &std::path::Path,
    host: &str,
    port: u16,
    key: &russh::keys::PublicKey,
) -> Result<(), String> {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let openssh = key.to_openssh().map_err(|e| e.to_string())?;
    let entry = if port == 22 {
        format!(
            "{host} {openssh}
"
        )
    } else {
        format!(
            "[{host}]:{port} {openssh}
"
        )
    };
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path).map_err(|e| e.to_string())?;
    f.write_all(entry.as_bytes()).map_err(|e| e.to_string())
}

fn normalize_root(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    }
}

fn map_russh_err(e: russh::Error) -> ProtoError {
    use russh::Error as E;
    match &e {
        E::NotAuthenticated
        | E::WrongServerSig
        | E::NoCommonAlgo { .. }
        | E::UnknownKey
        | E::KeyChanged { .. }
        | E::NoAuthMethod
        | E::UnsupportedAuthMethod => ProtoError::Auth(format!("SSH 错误: {e}")),
        E::IO(_)
        | E::Disconnect
        | E::ConnectionTimeout
        | E::KeepaliveTimeout
        | E::InactivityTimeout
        | E::HUP
        | E::Pending => ProtoError::Transient(format!("SSH 连接错误: {e}")),
        _ => ProtoError::Protocol(format!("SSH 协议错误: {e}")),
    }
}

fn map_sftp_err(e: russh_sftp::client::error::Error) -> ProtoError {
    use russh_sftp::client::error::Error as E;
    match e {
        E::Status(st) => {
            let msg = st.error_message.to_lowercase();
            match st.status_code {
                StatusCode::NoSuchFile => ProtoError::NotFound(format!("SFTP: {msg}")),
                StatusCode::PermissionDenied => {
                    ProtoError::PermissionDenied(format!("SFTP: {msg}"))
                }
                StatusCode::OpUnsupported => ProtoError::Unsupported(format!("SFTP: {msg}")),
                StatusCode::NoConnection | StatusCode::ConnectionLost => {
                    ProtoError::Transient(format!("SFTP 连接丢失: {msg}"))
                }
                StatusCode::Failure => {
                    if msg.contains("exist") {
                        ProtoError::AlreadyExists(format!("SFTP: {msg}"))
                    } else if msg.contains("not empty") {
                        ProtoError::Protocol(format!("目录非空: {msg}"))
                    } else if msg.contains("is a directory") {
                        ProtoError::IsADirectory(format!("SFTP: {msg}"))
                    } else if msg.contains("not a directory") {
                        ProtoError::NotADirectory(format!("SFTP: {msg}"))
                    } else if msg.contains("no space") || msg.contains("quota") {
                        ProtoError::QuotaExceeded(format!("SFTP: {msg}"))
                    } else {
                        ProtoError::Protocol(format!("SFTP 失败: {msg}"))
                    }
                }
                other => ProtoError::Protocol(format!("SFTP {other:?}: {msg}")),
            }
        }
        E::Timeout => ProtoError::Transient("SFTP 请求超时".to_string()),
        E::IO(m) => ProtoError::Transient(format!("SFTP IO 错误: {m}")),
        E::Limited(m) => ProtoError::TooManyRequests(format!("SFTP 限制: {m}")),
        E::UnexpectedPacket | E::UnexpectedBehavior(_) => {
            ProtoError::Protocol(format!("SFTP 协议错误: {e}"))
        }
    }
}

fn shim_meta(path: RemotePath, attrs: &russh_sftp::protocol::FileAttributes) -> Option<RemoteMeta> {
    let kind = if attrs.is_dir() {
        EntryKind::Dir
    } else if attrs.is_regular() || attrs.permissions.is_none() {
        EntryKind::File
    } else {
        // 符号链接/设备等跳过
        return None;
    };
    Some(RemoteMeta {
        path,
        kind,
        size: if kind == EntryKind::File {
            attrs.size.unwrap_or(0)
        } else {
            0
        },
        mtime_ms: attrs.mtime.map(|s| s as i64 * 1000).unwrap_or(0),
        etag: None,
    })
}

#[async_trait]
impl RemoteFs for SftpFs {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    async fn probe(&self) -> ProtoResult<RemoteInfo> {
        {
            let guard = self.lock_conn().await?;
            let conn = guard.as_ref().expect("已连接");
            let root = if self.cfg.root_path.is_empty() {
                "/".to_string()
            } else {
                self.cfg.root_path.clone()
            };
            let root_exists = conn
                .sftp
                .metadata(root.as_str())
                .await
                .map(|m| m.is_dir())
                .unwrap_or(false);
            Ok(RemoteInfo {
                server: "sftp".to_string(),
                root_exists,
                capabilities: self.caps.clone(),
            })
        }
    }

    async fn stat(&self, path: &RemotePath) -> ProtoResult<Option<RemoteMeta>> {
        let wire = self.wire(path);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        match conn.sftp.symlink_metadata(wire.as_str()).await {
            Ok(attrs) => Ok(shim_meta(path.clone(), &attrs)),
            Err(russh_sftp::client::error::Error::Status(st))
                if st.status_code == StatusCode::NoSuchFile =>
            {
                Ok(None)
            }
            Err(e) => Err(map_sftp_err(e)),
        }
    }

    async fn list(&self, path: &RemotePath) -> ProtoResult<Vec<RemoteMeta>> {
        let wire = self.wire(path);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        let rd = match conn.sftp.read_dir(wire.as_str()).await {
            Ok(rd) => rd,
            Err(e) => return Err(map_sftp_err(e)),
        };
        let mut out = Vec::new();
        for entry in rd {
            let name = entry.file_name().to_string();
            if name == "." || name == ".." || name.is_empty() {
                continue;
            }
            let ft = entry.file_type();
            if ft == FileType::Symlink || ft == FileType::Other {
                continue;
            }
            let Ok(p) = path.join(&name) else {
                continue;
            };
            let attrs = entry.metadata();
            if let Some(meta) = shim_meta(p, &attrs) {
                out.push(meta);
            }
        }
        Ok(out)
    }

    async fn create_dir_all(&self, path: &RemotePath) -> ProtoResult<()> {
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        let mut dirs = path.ancestors_dirs();
        dirs.push(path.clone());
        for dir in dirs {
            if dir.is_root() && self.cfg.root_path.is_empty() {
                continue;
            }
            let wire = self.wire(&dir);
            match conn.sftp.create_dir(wire.as_str()).await {
                Ok(()) => {}
                Err(russh_sftp::client::error::Error::Status(st))
                    if st.status_code == StatusCode::Failure =>
                {
                    // 已存在：确认是否为目录
                    match conn.sftp.metadata(wire.as_str()).await {
                        Ok(attrs) if attrs.is_dir() => continue,
                        Ok(_) => return Err(ProtoError::AlreadyExists(dir.to_string())),
                        Err(e) => return Err(map_sftp_err(e)),
                    }
                }
                Err(e) => return Err(map_sftp_err(e)),
            }
        }
        Ok(())
    }

    async fn read_range(
        &self,
        path: &RemotePath,
        offset: u64,
        len: Option<u64>,
    ) -> ProtoResult<ByteStream> {
        if len == Some(0) {
            return Ok(Box::pin(futures::stream::empty()));
        }
        let wire = self.wire(path);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        let mut file = conn.sftp.open(wire.as_str()).await.map_err(map_sftp_err)?;
        if offset > 0 {
            file.seek(std::io::SeekFrom::Start(offset))
                .await
                .map_err(|e| ProtoError::Transient(format!("SFTP seek 失败: {e}")))?;
        }
        let mut data = Vec::new();
        match len {
            Some(n) => {
                data.resize(n as usize, 0);
                file.read_exact(&mut data)
                    .await
                    .map_err(|e| match e.kind() {
                        std::io::ErrorKind::UnexpectedEof => {
                            ProtoError::Transient("SFTP 读取被截断".to_string())
                        }
                        _ => ProtoError::Transient(format!("SFTP 读取失败: {e}")),
                    })?;
            }
            None => {
                file.read_to_end(&mut data)
                    .await
                    .map_err(|e| ProtoError::Transient(format!("SFTP 读取失败: {e}")))?;
            }
        }
        let _ = file.close().await;
        Ok(Box::pin(futures::stream::once(async move {
            Ok(Bytes::from(data))
        })))
    }

    async fn write_chunk(&self, path: &RemotePath, offset: u64, data: Bytes) -> ProtoResult<()> {
        let wire = self.wire(path);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        let mut flags = OpenFlags::CREATE | OpenFlags::WRITE;
        if offset == 0 {
            flags |= OpenFlags::TRUNCATE;
        }
        let res: ProtoResult<()> = async {
            let mut file = conn
                .sftp
                .open_with_flags(wire.as_str(), flags)
                .await
                .map_err(map_sftp_err)?;
            if offset > 0 {
                file.seek(std::io::SeekFrom::Start(offset))
                    .await
                    .map_err(|e| ProtoError::Transient(format!("SFTP seek 失败: {e}")))?;
            }
            file.write_all(&data)
                .await
                .map_err(|e| ProtoError::Transient(format!("SFTP 写入失败: {e}")))?;
            let _ = file.flush().await;
            let _ = file.close().await;
            Ok(())
        }
        .await;
        if let Err(e) = &res {
            if e.is_retryable() {
                *guard = None;
            }
        }
        res
    }

    async fn upload_stream(
        &self,
        path: &RemotePath,
        total_size: u64,
        mut body: ByteStream,
    ) -> ProtoResult<()> {
        use futures::StreamExt;
        let wire = self.wire(path);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        let res: ProtoResult<()> = async {
            let mut file = conn
                .sftp
                .open_with_flags(
                    wire.as_str(),
                    OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::TRUNCATE,
                )
                .await
                .map_err(map_sftp_err)?;
            let mut written: u64 = 0;
            while let Some(chunk) = body.next().await {
                let chunk = chunk?;
                file.write_all(&chunk)
                    .await
                    .map_err(|e| ProtoError::Transient(format!("SFTP 写入失败: {e}")))?;
                written += chunk.len() as u64;
            }
            let _ = file.flush().await;
            let _ = file.close().await;
            if written != total_size {
                return Err(ProtoError::Transient(format!(
                    "SFTP 上传流不完整: 期望 {total_size} 字节，实得 {written}"
                )));
            }
            Ok(())
        }
        .await;
        if let Err(e) = &res {
            if e.is_retryable() {
                *guard = None;
            }
        }
        res
    }

    async fn finish_upload(
        &self,
        tmp: &RemotePath,
        dest: &RemotePath,
        _total_size: u64,
    ) -> ProtoResult<()> {
        self.rename(tmp, dest, true).await
    }

    async fn rename(&self, from: &RemotePath, to: &RemotePath, overwrite: bool) -> ProtoResult<()> {
        if from == to {
            return Ok(());
        }
        let from_wire = self.wire(from);
        let to_wire = self.wire(to);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        if !overwrite {
            match conn.sftp.symlink_metadata(to_wire.as_str()).await {
                Ok(_) => return Err(ProtoError::AlreadyExists(to.to_string())),
                Err(russh_sftp::client::error::Error::Status(st))
                    if st.status_code == StatusCode::NoSuchFile => {}
                Err(e) => return Err(map_sftp_err(e)),
            }
        }
        // 优先 posix-rename（原子覆盖）
        match conn
            .sftp
            .posix_rename(from_wire.as_str(), to_wire.as_str())
            .await
        {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(russh_sftp::client::error::Error::Status(st))
                if st.status_code == StatusCode::NoSuchFile =>
            {
                return Err(ProtoError::NotFound(from.to_string()))
            }
            Err(russh_sftp::client::error::Error::Status(st))
                if st.status_code == StatusCode::OpUnsupported => {}
            Err(e) => {
                let err = map_sftp_err(e);
                if err.is_retryable() {
                    *guard = None;
                }
                return Err(err);
            }
        }
        // 回退：先删目标（仅文件/空目录）再改名
        if overwrite {
            if let Ok(attrs) = conn.sftp.symlink_metadata(to_wire.as_str()).await {
                if attrs.is_dir() {
                    let _ = conn.sftp.remove_dir(to_wire.as_str()).await;
                } else {
                    let _ = conn.sftp.remove_file(to_wire.as_str()).await;
                }
            }
        }
        match conn.sftp.rename(from_wire.as_str(), to_wire.as_str()).await {
            Ok(()) => Ok(()),
            Err(russh_sftp::client::error::Error::Status(st))
                if st.status_code == StatusCode::NoSuchFile =>
            {
                Err(ProtoError::NotFound(from.to_string()))
            }
            Err(e) => {
                let err = map_sftp_err(e);
                if err.is_retryable() {
                    *guard = None;
                }
                Err(err)
            }
        }
    }

    async fn delete_file(&self, path: &RemotePath) -> ProtoResult<()> {
        let wire = self.wire(path);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        match conn.sftp.remove_file(wire.as_str()).await {
            Ok(()) => Ok(()),
            Err(russh_sftp::client::error::Error::Status(st)) => {
                if st.status_code == StatusCode::NoSuchFile {
                    Err(ProtoError::NotFound(path.to_string()))
                } else {
                    Err(map_sftp_err(russh_sftp::client::error::Error::Status(st)))
                }
            }
            Err(e) => {
                let err = map_sftp_err(e);
                if err.is_retryable() {
                    *guard = None;
                }
                Err(err)
            }
        }
    }

    async fn delete_dir(&self, path: &RemotePath) -> ProtoResult<()> {
        let wire = self.wire(path);
        {
            let mut guard = self.lock_conn().await?;
            let conn = guard.as_mut().expect("已连接");
            let mut rd = conn
                .sftp
                .read_dir(wire.as_str())
                .await
                .map_err(map_sftp_err)?;
            let has_children = rd.any(|entry| {
                let n = entry.file_name().to_string();
                n != "." && n != ".."
            });
            if has_children {
                return Err(ProtoError::Protocol(format!("目录非空: {path}")));
            }
            match conn.sftp.remove_dir(wire.as_str()).await {
                Ok(()) => Ok(()),
                Err(russh_sftp::client::error::Error::Status(st)) => {
                    if st.status_code == StatusCode::NoSuchFile {
                        Err(ProtoError::NotFound(path.to_string()))
                    } else {
                        Err(map_sftp_err(russh_sftp::client::error::Error::Status(st)))
                    }
                }
                Err(e) => Err(map_sftp_err(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_root_paths() {
        assert_eq!(normalize_root(""), "");
        assert_eq!(normalize_root("/"), "");
        assert_eq!(normalize_root("/data/"), "/data");
        assert_eq!(normalize_root("data"), "/data");
    }

    #[test]
    fn wire_paths() {
        let fs = SftpFs::new(SftpConfig {
            host: "h".into(),
            port: 22,
            username: "u".into(),
            password: Some("p".into()),
            key_path: None,
            key_passphrase: None,
            root_path: "/srv/data/".into(),
            host_key_policy: HostKeyPolicy::Strict,
            known_hosts_path: None,
            io_timeout_secs: 30,
            connect_timeout_secs: 10,
        })
        .unwrap();
        assert_eq!(fs.wire(&RemotePath::root()), "/srv/data");
        assert_eq!(fs.wire(&RemotePath::new("/a/b").unwrap()), "/srv/data/a/b");
    }

    #[test]
    fn status_code_mapping() {
        use russh_sftp::client::error::Error as E;
        use russh_sftp::protocol::Status;
        let st = |code: StatusCode, msg: &str| {
            E::Status(Status {
                id: 0,
                status_code: code,
                error_message: msg.to_string(),
                language_tag: String::new(),
            })
        };
        assert!(matches!(
            map_sftp_err(st(StatusCode::NoSuchFile, "no such file")),
            ProtoError::NotFound(_)
        ));
        assert!(matches!(
            map_sftp_err(st(StatusCode::PermissionDenied, "denied")),
            ProtoError::PermissionDenied(_)
        ));
        assert!(matches!(
            map_sftp_err(st(StatusCode::OpUnsupported, "unsupported")),
            ProtoError::Unsupported(_)
        ));
        assert!(matches!(
            map_sftp_err(st(StatusCode::Failure, "File already exists")),
            ProtoError::AlreadyExists(_)
        ));
        assert!(matches!(
            map_sftp_err(st(StatusCode::ConnectionLost, "lost")),
            ProtoError::Transient(_)
        ));
        assert!(matches!(
            map_sftp_err(st(StatusCode::Failure, "Directory not empty")),
            ProtoError::Protocol(_)
        ));
        assert!(matches!(map_sftp_err(E::Timeout), ProtoError::Transient(_)));
    }

    #[test]
    fn host_key_policy_parse() {
        assert_eq!(HostKeyPolicy::parse("strict"), HostKeyPolicy::Strict);
        assert_eq!(HostKeyPolicy::parse("accept_new"), HostKeyPolicy::AcceptNew);
        assert_eq!(HostKeyPolicy::parse("unknown"), HostKeyPolicy::Strict);
    }
}
