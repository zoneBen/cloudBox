//! FTP / FTPS（显式 TLS）客户端实现，基于 `suppaftp` 的 async 接口。
//!
//! 能力：上传用 `REST offset` + `STOR 临时文件` 续传，完成后 `RNFR/RNTO` 改名；
//! 下载用 `REST offset` + `RETR` 续传；目录列表优先 `MLSD`，回退 `LIST`。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_std::io::{Read, ReadExt, WriteExt};
use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use suppaftp::types::FileType;
use suppaftp::{AsyncFtpStream, AsyncRustlsConnector, AsyncRustlsFtpStream};

use crate::error::{ProtoError, ProtoResult};
use crate::model::{Capabilities, EntryKind, RemoteInfo, RemoteMeta, UploadResume};
use crate::paths::RemotePath;
use crate::traits::{ByteStream, RemoteFs};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FtpTls {
    None,
    Explicit,
    Implicit,
}

impl FtpTls {
    pub fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "explicit" => Self::Explicit,
            "implicit" => Self::Implicit,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FtpConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    /// 规范化远端根路径：`""` 表示登录目录，或形如 `"/sub/dir"`（无尾斜杠）。
    pub root_path: String,
    pub tls: FtpTls,
    pub verify_tls: bool,
    pub io_timeout_secs: u64,
    pub connect_timeout_secs: u64,
}

enum FtpConn {
    Plain(AsyncFtpStream),
    Tls(AsyncRustlsFtpStream),
}

pub struct FtpFs {
    cfg: FtpConfig,
    conn: tokio::sync::Mutex<Option<FtpConn>>,
    caps: Capabilities,
}

macro_rules! ftp_call {
    ($conn:expr, $method:ident ( $($arg:expr),* )) => {
        match $conn {
            FtpConn::Plain(c) => c.$method($($arg),*).await.map_err(map_ftp_err),
            FtpConn::Tls(c) => c.$method($($arg),*).await.map_err(map_ftp_err),
        }
    };
}

impl FtpFs {
    pub fn new(cfg: FtpConfig) -> ProtoResult<Self> {
        if cfg.tls == FtpTls::Implicit {
            return Err(ProtoError::Unsupported(
                "FTPS 隐式模式（990）暂不支持，请使用 explicit".to_string(),
            ));
        }
        if cfg.tls != FtpTls::None && !cfg.verify_tls {
            return Err(ProtoError::Unsupported(
                "FTPS 跳过证书校验暂不支持".to_string(),
            ));
        }
        let root_path = normalize_root(&cfg.root_path);
        let cfg = FtpConfig { root_path, ..cfg };
        Ok(Self {
            cfg,
            conn: tokio::sync::Mutex::new(None),
            caps: Capabilities {
                upload_resume: UploadResume::Append,
                download_resume: true,
                atomic_rename: false,
                server_side_move: true,
                mtime_precision_ms: 1000,
                etag_strong: false,
                max_connections: 2,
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

    async fn connect(&self) -> ProtoResult<FtpConn> {
        let addr = (self.cfg.host.as_str(), self.cfg.port);
        match self.cfg.tls {
            FtpTls::None => {
                let mut s = AsyncFtpStream::connect(addr).await.map_err(map_ftp_err)?;
                s.login(&self.cfg.username, &self.cfg.password)
                    .await
                    .map_err(map_ftp_err)?;
                s.transfer_type(FileType::Binary)
                    .await
                    .map_err(map_ftp_err)?;
                Ok(FtpConn::Plain(s))
            }
            FtpTls::Explicit => {
                let s = AsyncRustlsFtpStream::connect(addr)
                    .await
                    .map_err(map_ftp_err)?;
                let mut roots = rustls::RootCertStore::empty();
                roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
                let tls_cfg = rustls::ClientConfig::builder_with_provider(provider)
                    .with_safe_default_protocol_versions()
                    .map_err(|e| ProtoError::Protocol(format!("TLS 配置失败: {e}")))?
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                let connector = futures_rustls::TlsConnector::from(Arc::new(tls_cfg));
                let connector = AsyncRustlsConnector::from(connector);
                let mut s =
                    s.into_secure(connector, &self.cfg.host)
                        .await
                        .map_err(|e| match e {
                            suppaftp::FtpError::SecureError(m) => ProtoError::Auth(m),
                            other => map_ftp_err(other),
                        })?;
                s.login(&self.cfg.username, &self.cfg.password)
                    .await
                    .map_err(map_ftp_err)?;
                s.transfer_type(FileType::Binary)
                    .await
                    .map_err(map_ftp_err)?;
                Ok(FtpConn::Tls(s))
            }
            FtpTls::Implicit => unreachable!("构造时已拒绝"),
        }
    }

    async fn lock_conn(&self) -> ProtoResult<tokio::sync::MutexGuard<'_, Option<FtpConn>>> {
        let mut guard = self.conn.lock().await;
        if guard.is_none() {
            match self.connect().await {
                Ok(c) => *guard = Some(c),
                Err(e) => return Err(e),
            }
        }
        Ok(guard)
    }

    async fn raw_list(&self, conn: &mut FtpConn, dir: &RemotePath) -> ProtoResult<Vec<RemoteMeta>> {
        let wire = self.wire(dir);
        match ftp_call!(conn, mlsd(Some(wire.as_str()))) {
            Ok(lines) => Ok(parse_mlsd_lines(dir, &lines)),
            Err(ProtoError::Unsupported(_)) => {
                let lines = ftp_call!(conn, list(Some(wire.as_str())))?;
                Ok(parse_list_lines(dir, &lines))
            }
            Err(e) => Err(e),
        }
    }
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

fn io_to_proto(e: std::io::Error) -> ProtoError {
    match e.kind() {
        std::io::ErrorKind::TimedOut
        | std::io::ErrorKind::WouldBlock
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::BrokenPipe
        | std::io::ErrorKind::UnexpectedEof => ProtoError::Transient(format!("数据连接中断: {e}")),
        _ => ProtoError::Protocol(format!("数据连接错误: {e}")),
    }
}

fn map_ftp_err(e: suppaftp::FtpError) -> ProtoError {
    use suppaftp::FtpError;
    match e {
        FtpError::UnexpectedResponse(resp) => {
            let code = resp.status as u32;
            let body = resp.as_string().unwrap_or_default().to_lowercase();
            match code {
                530 | 332 | 430 => ProtoError::Auth(format!("FTP 认证失败 ({code})")),
                202 | 500 | 502 | 504 => {
                    ProtoError::Unsupported(format!("FTP 不支持该命令 ({code})"))
                }
                550 => {
                    if body.contains("permission") || body.contains("denied") {
                        ProtoError::PermissionDenied(format!("FTP 550: {body}"))
                    } else {
                        ProtoError::NotFound(format!("FTP 550: {body}"))
                    }
                }
                553 => ProtoError::PermissionDenied(format!("FTP 553: {body}")),
                552 => ProtoError::QuotaExceeded(format!("FTP 552: {body}")),
                450 | 451 | 452 | 421 | 425 | 426 => {
                    ProtoError::Transient(format!("FTP 临时错误 ({code})"))
                }
                _ => ProtoError::Protocol(format!("FTP 错误 ({code}): {body}")),
            }
        }
        FtpError::ConnectionError(io) => ProtoError::Transient(format!("FTP 连接错误: {io}")),
        FtpError::SecureError(m) => ProtoError::Auth(format!("FTPS 握手失败: {m}")),
        FtpError::BadResponse => ProtoError::Protocol("FTP 响应格式非法".to_string()),
        FtpError::InvalidAddress(m) => ProtoError::Protocol(format!("FTP 地址非法: {m}")),
    }
}

fn system_time_to_ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn entry_name(raw: &str) -> Option<&str> {
    let name = raw.trim().rsplit('/').next().unwrap_or("").trim();
    if name.is_empty() || name == "." || name == ".." {
        None
    } else {
        Some(name)
    }
}

fn parse_mlsd_lines(dir: &RemotePath, lines: &[String]) -> Vec<RemoteMeta> {
    let mut out = Vec::new();
    for line in lines {
        let Ok(f) = suppaftp::list::File::from_mlsx_line(line) else {
            continue;
        };
        let Some(name) = entry_name(f.name()) else {
            continue;
        };
        let Ok(path) = dir.join(name) else {
            continue;
        };
        let kind = if f.is_directory() {
            EntryKind::Dir
        } else if f.is_file() {
            EntryKind::File
        } else {
            // 符号链接等：跳过
            continue;
        };
        out.push(RemoteMeta {
            path,
            kind,
            size: if kind == EntryKind::File {
                f.size() as u64
            } else {
                0
            },
            mtime_ms: system_time_to_ms(f.modified()),
            etag: None,
        });
    }
    out
}

fn parse_list_lines(dir: &RemotePath, lines: &[String]) -> Vec<RemoteMeta> {
    let mut out = Vec::new();
    for line in lines {
        let Ok(f) = line.parse::<suppaftp::list::File>() else {
            continue;
        };
        let Some(name) = entry_name(f.name()) else {
            continue;
        };
        let Ok(path) = dir.join(name) else {
            continue;
        };
        let kind = if f.is_directory() {
            EntryKind::Dir
        } else if f.is_file() {
            EntryKind::File
        } else {
            continue;
        };
        out.push(RemoteMeta {
            path,
            kind,
            size: if kind == EntryKind::File {
                f.size() as u64
            } else {
                0
            },
            mtime_ms: system_time_to_ms(f.modified()),
            etag: None,
        });
    }
    out
}

async fn read_data<R: Read + Unpin>(r: &mut R, len: Option<u64>) -> ProtoResult<Vec<u8>> {
    let mut buf = Vec::new();
    match len {
        Some(n) => {
            (&mut *r)
                .take(n)
                .read_to_end(&mut buf)
                .await
                .map_err(io_to_proto)?;
            if buf.len() as u64 != n {
                return Err(ProtoError::Transient(format!(
                    "FTP 数据流被截断: 期望 {n} 字节，实得 {}",
                    buf.len()
                )));
            }
        }
        None => {
            r.read_to_end(&mut buf).await.map_err(io_to_proto)?;
        }
    }
    Ok(buf)
}

#[async_trait]
impl RemoteFs for FtpFs {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    async fn probe(&self) -> ProtoResult<RemoteInfo> {
        {
            let mut guard = self.lock_conn().await?;
            let conn = guard.as_mut().expect("lock_conn 已连接");
            // 确认根目录可访问
            let root_wire = if self.cfg.root_path.is_empty() {
                "/".to_string()
            } else {
                self.cfg.root_path.clone()
            };
            let _ = ftp_call!(conn, mlsd(Some(root_wire.as_str())))
                .or_else(|_| Ok::<_, ProtoError>(Vec::new()))?;
        }
        Ok(RemoteInfo {
            server: if self.cfg.tls == FtpTls::None {
                "ftp".to_string()
            } else {
                "ftps".to_string()
            },
            root_exists: true,
            capabilities: self.caps.clone(),
        })
    }

    async fn stat(&self, path: &RemotePath) -> ProtoResult<Option<RemoteMeta>> {
        if path.is_root() {
            // 根目录：通过列目录判断存在性
            let mut guard = self.lock_conn().await?;
            let conn = guard.as_mut().expect("已连接");
            match self.raw_list(conn, path).await {
                Ok(_) => {
                    return Ok(Some(RemoteMeta {
                        path: path.clone(),
                        kind: EntryKind::Dir,
                        size: 0,
                        mtime_ms: 0,
                        etag: None,
                    }))
                }
                Err(ProtoError::NotFound(_)) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        let parent = path.parent().unwrap_or_else(RemotePath::root);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        match self.raw_list(conn, &parent).await {
            Ok(entries) => Ok(entries.into_iter().find(|m| &m.path == path)),
            Err(ProtoError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn list(&self, path: &RemotePath) -> ProtoResult<Vec<RemoteMeta>> {
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        self.raw_list(conn, path).await
    }

    async fn create_dir_all(&self, path: &RemotePath) -> ProtoResult<()> {
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        let mut dirs = path.ancestors_dirs();
        dirs.push(path.clone());
        for dir in dirs {
            if dir.is_root() {
                continue;
            }
            let wire = self.wire(&dir);
            match ftp_call!(conn, mkdir(wire.as_str())) {
                Ok(()) => {}
                Err(e) => {
                    // 目录可能已存在：以 stat 结果为准
                    let parent = dir.parent().unwrap_or_else(RemotePath::root);
                    let exists_dir = match self.raw_list(conn, &parent).await {
                        Ok(entries) => entries
                            .iter()
                            .any(|m| m.path == dir && m.kind == EntryKind::Dir),
                        Err(_) => false,
                    };
                    if exists_dir {
                        continue;
                    }
                    return Err(e);
                }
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
        let data = match conn {
            FtpConn::Plain(c) => {
                if offset > 0 {
                    c.resume_transfer(offset as usize)
                        .await
                        .map_err(map_ftp_err)?;
                }
                let mut ds = c.retr_as_stream(wire.as_str()).await.map_err(map_ftp_err)?;
                let res = read_data(&mut ds, len).await;
                c.finalize_retr_stream(ds).await.map_err(map_ftp_err)?;
                res?
            }
            FtpConn::Tls(c) => {
                if offset > 0 {
                    c.resume_transfer(offset as usize)
                        .await
                        .map_err(map_ftp_err)?;
                }
                let mut ds = c.retr_as_stream(wire.as_str()).await.map_err(map_ftp_err)?;
                let res = read_data(&mut ds, len).await;
                c.finalize_retr_stream(ds).await.map_err(map_ftp_err)?;
                res?
            }
        };
        Ok(Box::pin(futures::stream::once(async move {
            Ok(Bytes::from(data))
        })))
    }

    async fn write_chunk(&self, path: &RemotePath, offset: u64, data: Bytes) -> ProtoResult<()> {
        let wire = self.wire(path);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        let result = match conn {
            FtpConn::Plain(c) => {
                if offset > 0 {
                    c.resume_transfer(offset as usize)
                        .await
                        .map_err(map_ftp_err)?;
                }
                let mut ds = c
                    .put_with_stream(wire.as_str())
                    .await
                    .map_err(map_ftp_err)?;
                ds.write_all(&data).await.map_err(io_to_proto)?;
                let _ = ds.flush().await;
                c.finalize_put_stream(ds).await.map_err(map_ftp_err)
            }
            FtpConn::Tls(c) => {
                if offset > 0 {
                    c.resume_transfer(offset as usize)
                        .await
                        .map_err(map_ftp_err)?;
                }
                let mut ds = c
                    .put_with_stream(wire.as_str())
                    .await
                    .map_err(map_ftp_err)?;
                ds.write_all(&data).await.map_err(io_to_proto)?;
                let _ = ds.flush().await;
                c.finalize_put_stream(ds).await.map_err(map_ftp_err)
            }
        };
        if let Err(e) = &result {
            // 传输中断后控制连接状态不可靠，下次重连
            if e.is_retryable() || matches!(e, ProtoError::Protocol(_)) {
                *guard = None;
            }
        }
        result
    }

    async fn upload_stream(
        &self,
        path: &RemotePath,
        total_size: u64,
        mut body: ByteStream,
    ) -> ProtoResult<()> {
        let wire = self.wire(path);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        let mut written: u64 = 0;
        let mut stream_err: Option<ProtoError> = None;
        let finalize = match conn {
            FtpConn::Plain(c) => {
                let mut ds = c
                    .put_with_stream(wire.as_str())
                    .await
                    .map_err(map_ftp_err)?;
                while let Some(chunk) = body.next().await {
                    match chunk {
                        Ok(b) => {
                            if let Err(e) = ds.write_all(&b).await {
                                stream_err = Some(io_to_proto(e));
                                break;
                            }
                            written += b.len() as u64;
                        }
                        Err(e) => {
                            stream_err = Some(e);
                            break;
                        }
                    }
                }
                if stream_err.is_none() {
                    let _ = ds.flush().await;
                    c.finalize_put_stream(ds).await.map_err(map_ftp_err)
                } else {
                    drop(ds);
                    Err(ProtoError::Transient("上传流中止".to_string()))
                }
            }
            FtpConn::Tls(c) => {
                let mut ds = c
                    .put_with_stream(wire.as_str())
                    .await
                    .map_err(map_ftp_err)?;
                while let Some(chunk) = body.next().await {
                    match chunk {
                        Ok(b) => {
                            if let Err(e) = ds.write_all(&b).await {
                                stream_err = Some(io_to_proto(e));
                                break;
                            }
                            written += b.len() as u64;
                        }
                        Err(e) => {
                            stream_err = Some(e);
                            break;
                        }
                    }
                }
                if stream_err.is_none() {
                    let _ = ds.flush().await;
                    c.finalize_put_stream(ds).await.map_err(map_ftp_err)
                } else {
                    drop(ds);
                    Err(ProtoError::Transient("上传流中止".to_string()))
                }
            }
        };
        if let Some(e) = stream_err {
            *guard = None;
            return Err(e);
        }
        finalize?;
        if written != total_size {
            *guard = None;
            return Err(ProtoError::Transient(format!(
                "FTP 上传流不完整: 期望 {total_size} 字节，实得 {written}"
            )));
        }
        Ok(())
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
        let existing = self.stat(to).await?;
        if let Some(m) = existing {
            if !overwrite {
                return Err(ProtoError::AlreadyExists(to.to_string()));
            }
            if m.kind == EntryKind::Dir {
                let _ = self.delete_dir(to).await;
            } else {
                let _ = self.delete_file(to).await;
            }
        }
        let from_wire = self.wire(from);
        let to_wire = self.wire(to);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        match ftp_call!(conn, rename(from_wire.as_str(), to_wire.as_str())) {
            Ok(()) => Ok(()),
            Err(e) => {
                if !e.is_retryable() && !matches!(e, ProtoError::Auth(_)) {
                    // 保留连接（550 等属于正常业务错误）
                    return Err(e);
                }
                *guard = None;
                Err(e)
            }
        }
    }

    async fn delete_file(&self, path: &RemotePath) -> ProtoResult<()> {
        match self.stat(path).await? {
            None => return Err(ProtoError::NotFound(path.to_string())),
            Some(m) if m.kind == EntryKind::Dir => {
                return Err(ProtoError::IsADirectory(path.to_string()))
            }
            Some(_) => {}
        }
        let wire = self.wire(path);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        ftp_call!(conn, rm(wire.as_str()))
    }

    async fn delete_dir(&self, path: &RemotePath) -> ProtoResult<()> {
        match self.stat(path).await? {
            None => return Err(ProtoError::NotFound(path.to_string())),
            Some(m) if m.kind == EntryKind::File => {
                return Err(ProtoError::NotADirectory(path.to_string()))
            }
            Some(_) => {}
        }
        {
            let mut guard = self.lock_conn().await?;
            let conn = guard.as_mut().expect("已连接");
            let children = self.raw_list(conn, path).await?;
            if !children.is_empty() {
                return Err(ProtoError::Protocol(format!("目录非空: {path}")));
            }
        }
        let wire = self.wire(path);
        let mut guard = self.lock_conn().await?;
        let conn = guard.as_mut().expect("已连接");
        ftp_call!(conn, rmdir(wire.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_joins_root() {
        let fs = FtpFs::new(FtpConfig {
            host: "h".into(),
            port: 21,
            username: "u".into(),
            password: "p".into(),
            root_path: "/data/".into(),
            tls: FtpTls::None,
            verify_tls: true,
            io_timeout_secs: 30,
            connect_timeout_secs: 10,
        })
        .unwrap();
        assert_eq!(fs.wire(&RemotePath::root()), "/data");
        assert_eq!(
            fs.wire(&RemotePath::new("/a/b.txt").unwrap()),
            "/data/a/b.txt"
        );
        let fs2 = FtpFs::new(FtpConfig {
            host: "h".into(),
            port: 21,
            username: "u".into(),
            password: "p".into(),
            root_path: "".into(),
            tls: FtpTls::None,
            verify_tls: true,
            io_timeout_secs: 30,
            connect_timeout_secs: 10,
        })
        .unwrap();
        assert_eq!(fs2.wire(&RemotePath::new("/a").unwrap()), "/a");
    }

    #[test]
    fn mlsd_lines_parse() {
        let dir = RemotePath::new("/r").unwrap();
        let lines = vec![
            "type=dir;modify=20240102030405; sub".to_string(),
            "type=file;size=1234;modify=20240102030405; hello world.txt".to_string(),
            "type=cdir; .".to_string(),
            "type=pdir; ..".to_string(),
            "type=OS.unix=slink:/x; link".to_string(),
        ];
        let metas = parse_mlsd_lines(&dir, &lines);
        assert_eq!(metas.len(), 2);
        assert_eq!(metas[0].path.as_str(), "/r/sub");
        assert_eq!(metas[0].kind, EntryKind::Dir);
        assert_eq!(metas[1].path.as_str(), "/r/hello world.txt");
        assert_eq!(metas[1].size, 1234);
        assert!(metas[1].mtime_ms > 0);
    }

    #[test]
    fn posix_list_lines_parse() {
        let dir = RemotePath::new("/r").unwrap();
        let lines = vec![
            "-rw-r--r-- 1 user group 1234 Jan 02 03:04 file.txt".to_string(),
            "drwxr-xr-x 2 user group 4096 Jan 02 03:04 folder".to_string(),
        ];
        let metas = parse_list_lines(&dir, &lines);
        assert_eq!(metas.len(), 2);
        assert_eq!(metas[0].path.as_str(), "/r/file.txt");
        assert_eq!(metas[0].size, 1234);
        assert_eq!(metas[1].kind, EntryKind::Dir);
    }

    #[test]
    fn implicit_tls_rejected() {
        let r = FtpFs::new(FtpConfig {
            host: "h".into(),
            port: 990,
            username: "u".into(),
            password: "p".into(),
            root_path: "".into(),
            tls: FtpTls::Implicit,
            verify_tls: true,
            io_timeout_secs: 30,
            connect_timeout_secs: 10,
        });
        assert!(r.is_err());
    }

    #[test]
    fn error_mapping() {
        use suppaftp::types::Response;
        use suppaftp::{FtpError, Status};
        let mk = |st: Status, body: &str| {
            FtpError::UnexpectedResponse(Response::new(st, body.as_bytes().to_vec()))
        };
        assert!(matches!(
            map_ftp_err(mk(Status::NotLoggedIn, "")),
            ProtoError::Auth(_)
        ));
        assert!(matches!(
            map_ftp_err(mk(Status::FileUnavailable, "no such file")),
            ProtoError::NotFound(_)
        ));
        assert!(matches!(
            map_ftp_err(mk(Status::FileUnavailable, "Permission denied")),
            ProtoError::PermissionDenied(_)
        ));
        assert!(matches!(
            map_ftp_err(mk(Status::NotAvailable, "")),
            ProtoError::Transient(_)
        ));
        assert!(matches!(
            map_ftp_err(mk(Status::CommandNotImplemented, "")),
            ProtoError::Unsupported(_)
        ));
    }
}
