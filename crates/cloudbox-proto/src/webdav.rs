//! WebDAV 客户端实现（基于 `reqwest` + 手写 PROPFIND 多状态 XML 解析）。
//!
//! 能力：下载支持 Range 续传、写临时文件后 MOVE 原子改名、服务器端 MOVE/回收站移动；
//! 上传不支持按偏移续传（`UploadResume::None`），续传时从 0 重传。

use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use bytes::Bytes;
use futures::StreamExt;
use quick_xml::events::Event;
use quick_xml::Reader;
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, RANGE};
use reqwest::{Client, Method, StatusCode};

use crate::error::{ProtoError, ProtoResult};
use crate::model::{Capabilities, EntryKind, RemoteInfo, RemoteMeta, UploadResume};
use crate::paths::RemotePath;
use crate::traits::{ByteStream, RemoteFs};

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/><d:getetag/></d:prop></d:propfind>"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebDavAuth {
    Basic,
    Digest,
    Bearer,
}

impl WebDavAuth {
    pub fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "bearer" => Self::Bearer,
            "digest" => Self::Digest,
            _ => Self::Basic,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WebDavConfig {
    /// 形如 `https://host:8443/remote.php/dav/files/user`，末尾不带 `/`；已包含账户根路径。
    pub base_url: String,
    pub username: String,
    pub password: String,
    pub auth: WebDavAuth,
    pub verify_tls: bool,
    pub ca_cert_path: Option<String>,
    pub io_timeout_secs: u64,
    pub connect_timeout_secs: u64,
}

#[derive(Debug, Clone, Default)]
struct DavProps {
    href: String,
    is_collection: bool,
    size: Option<u64>,
    mtime_ms: Option<i64>,
    etag: Option<String>,
}

pub struct WebDavFs {
    client: Client,
    config: WebDavConfig,
    auth_header: Option<HeaderValue>,
    caps: Capabilities,
    /// base_url 的路径前缀（百分号编码形式，无尾斜杠；根为 ""），如 `/dav`
    base_path_enc: String,
    /// 同上，解码后的形式，用于剥离服务器返回 href 中的部署前缀
    base_path_dec: String,
}

impl WebDavFs {
    pub fn new(config: WebDavConfig) -> ProtoResult<Self> {
        if config.auth == WebDavAuth::Digest {
            return Err(ProtoError::Unsupported(
                "WebDAV Digest 认证暂不支持，请使用 basic 或 bearer".to_string(),
            ));
        }
        let mut builder = Client::builder()
            .connect_timeout(Duration::from_secs(config.connect_timeout_secs.max(1)))
            .timeout(Duration::from_secs(config.io_timeout_secs.max(1)));
        if !config.verify_tls {
            builder = builder.danger_accept_invalid_certs(true);
        }
        if let Some(ca) = &config.ca_cert_path {
            let pem = std::fs::read(ca)
                .map_err(|e| ProtoError::Local(format!("读取 CA 证书失败 {ca}: {e}")))?;
            let cert = reqwest::Certificate::from_pem(&pem)
                .map_err(|e| ProtoError::Protocol(format!("解析 CA 证书失败: {e}")))?;
            builder = builder.add_root_certificate(cert);
        }
        let client = builder
            .build()
            .map_err(|e| ProtoError::Protocol(format!("构建 HTTP 客户端失败: {e}")))?;

        let auth_header = match config.auth {
            WebDavAuth::Basic => {
                let raw = format!("{}:{}", config.username, config.password);
                let encoded = base64::engine::general_purpose::STANDARD.encode(raw.as_bytes());
                Some(
                    HeaderValue::from_str(&format!("Basic {encoded}"))
                        .map_err(|e| ProtoError::Auth(format!("无效的 Basic 认证头: {e}")))?,
                )
            }
            WebDavAuth::Bearer => Some(
                HeaderValue::from_str(&format!("Bearer {}", config.password))
                    .map_err(|e| ProtoError::Auth(format!("无效的 Bearer 令牌: {e}")))?,
            ),
            WebDavAuth::Digest => unreachable!("已在前面拒绝"),
        };

        let (base_path_enc, base_path_dec) = extract_base_path(&config.base_url);
        Ok(Self {
            client,
            config,
            auth_header,
            base_path_enc,
            base_path_dec,
            caps: Capabilities {
                upload_resume: UploadResume::None,
                download_resume: true,
                atomic_rename: true,
                server_side_move: true,
                mtime_precision_ms: 1000,
                etag_strong: false,
                max_connections: 4,
            },
        })
    }

    fn url(&self, path: &RemotePath) -> String {
        let base = self.config.base_url.trim_end_matches('/');
        format!("{base}{}", path.encoded())
    }

    /// 含部署前缀的绝对路径形式（用于回退的 `Destination` 头）。
    fn destination_path(&self, path: &RemotePath) -> String {
        format!("{}{}", self.base_path_enc, path.encoded())
    }

    /// MOVE 请求：优先发送 RFC 4918 推荐绝对 URI 形式的 `Destination`；
    /// 部分 WebDAV 网关（如 nginx + 对象存储代理）会对绝对 URI 返回 400/502，
    /// 此时按绝对路径形式（`/dav/...`）再试一次。
    async fn move_item(
        &self,
        from: &RemotePath,
        to: &RemotePath,
        overwrite: bool,
    ) -> ProtoResult<()> {
        let ov = if overwrite { "T" } else { "F" };
        let send = |dest: String| {
            let req = self
                .client
                .request(
                    Method::from_bytes(b"MOVE").expect("MOVE 合法"),
                    self.url(from),
                )
                .header("Destination", dest)
                .header("Overwrite", ov);
            self.apply_auth(req).send()
        };
        let resp = send(self.url(to)).await.map_err(map_reqwest_err)?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        if matches!(status.as_u16(), 400 | 502) {
            let path_dest = self.destination_path(to);
            if path_dest != self.url(to) {
                let resp2 = send(path_dest).await.map_err(map_reqwest_err)?;
                let st2 = resp2.status();
                if st2.is_success() {
                    return Ok(());
                }
                if st2 == StatusCode::PRECONDITION_FAILED {
                    return Err(ProtoError::AlreadyExists(to.to_string()));
                }
                return Err(map_status(st2, "MOVE"));
            }
        }
        if status == StatusCode::PRECONDITION_FAILED {
            return Err(ProtoError::AlreadyExists(to.to_string()));
        }
        Err(map_status(status, "MOVE"))
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.auth_header {
            Some(h) => req.header(AUTHORIZATION, h.clone()),
            None => req,
        }
    }

    async fn propfind(
        &self,
        path: &RemotePath,
        depth: &str,
        body: bool,
    ) -> ProtoResult<reqwest::Response> {
        let mut req = self
            .client
            .request(
                Method::from_bytes(b"PROPFIND").expect("PROPFIND 合法"),
                self.url(path),
            )
            .header("Depth", depth);
        if body {
            req = req
                .header(CONTENT_TYPE, "application/xml; charset=utf-8")
                .body(PROPFIND_BODY);
        }
        let resp = self.apply_auth(req).send().await.map_err(map_reqwest_err)?;
        Ok(resp)
    }
}

fn reqwest_err_chain(e: &reqwest::Error) -> String {
    let mut msg = e.to_string();
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        src = s.source();
    }
    msg
}

fn map_reqwest_err(e: reqwest::Error) -> ProtoError {
    let text = reqwest_err_chain(&e);
    if e.is_timeout() {
        ProtoError::Transient(format!("请求超时: {text}"))
    } else if e.is_connect() {
        ProtoError::Transient(format!("连接失败: {text}"))
    } else if e.is_redirect() {
        ProtoError::Protocol(format!("重定向错误: {text}"))
    } else if e.is_builder() {
        ProtoError::Protocol(format!("请求构建错误: {text}"))
    } else if e.is_body() || e.is_decode() || e.is_request() {
        ProtoError::Transient(format!("传输中断: {text}"))
    } else {
        ProtoError::Protocol(format!("HTTP 请求错误: {text}"))
    }
}

fn map_status(status: StatusCode, ctx: &str) -> ProtoError {
    match status.as_u16() {
        401 => ProtoError::Auth(format!("{ctx}: HTTP 401")),
        403 => ProtoError::PermissionDenied(format!("{ctx}: HTTP 403")),
        404 => ProtoError::NotFound(format!("{ctx}: HTTP 404")),
        409 => ProtoError::AlreadyExists(format!("{ctx}: HTTP 409")),
        429 => ProtoError::TooManyRequests(format!("{ctx}: HTTP 429")),
        507 => ProtoError::QuotaExceeded(format!("{ctx}: HTTP 507")),
        500..=599 => ProtoError::Transient(format!("{ctx}: HTTP {}", status.as_u16())),
        _ => ProtoError::Protocol(format!("{ctx}: HTTP {}", status.as_u16())),
    }
}

fn resolve_xml_ref(name: &str) -> String {
    if let Some(rest) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
        if let Ok(cp) = u32::from_str_radix(rest, 16) {
            return char::from_u32(cp)
                .map(|c| c.to_string())
                .unwrap_or_default();
        }
    } else if let Some(rest) = name.strip_prefix('#') {
        if let Ok(cp) = rest.parse::<u32>() {
            return char::from_u32(cp)
                .map(|c| c.to_string())
                .unwrap_or_default();
        }
    }
    quick_xml::escape::resolve_predefined_entity(name)
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn parse_http_date_ms(v: &str) -> Option<i64> {
    httpdate::parse_http_date(v.trim())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
}

/// 从 base_url 提取部署路径前缀：`(编码形式, 解码形式)`，根路径返回空串。
fn extract_base_path(base_url: &str) -> (String, String) {
    let after = match base_url.find("://") {
        Some(i) => &base_url[i + 3..],
        None => base_url,
    };
    let path = match after.find('/') {
        Some(j) => &after[j..],
        None => "",
    };
    let enc = path.trim_end_matches('/').to_string();
    let dec = percent_encoding::percent_decode_str(&enc)
        .decode_utf8_lossy()
        .to_string();
    (enc, dec)
}

/// 剥离 href 中的部署前缀（账户根路径已包含在 base_url 内，内部路径均相对账户根）。
fn strip_base_path(path: RemotePath, base_path: &str) -> RemotePath {
    if base_path.is_empty() || base_path == "/" {
        return path;
    }
    let s = path.as_str();
    if s == base_path {
        return RemotePath::root();
    }
    let prefix = format!("{base_path}/");
    if let Some(rest) = s.strip_prefix(&prefix) {
        if let Ok(p) = RemotePath::new(rest) {
            return p;
        }
    }
    path
}

/// 解析 PROPFIND 207 响应（href 视为账户根内路径，不剥离前缀）。
pub fn parse_multistatus(xml: &str) -> ProtoResult<Vec<RemoteMeta>> {
    parse_multistatus_base(xml, "")
}

fn parse_multistatus_base(xml: &str, base_path: &str) -> ProtoResult<Vec<RemoteMeta>> {
    let mut reader = Reader::from_reader(xml.as_bytes());
    reader.config_mut().trim_text(true);

    let mut out = Vec::new();
    let mut cur = DavProps::default();
    let mut tmp = DavProps::default();
    let mut in_response = false;
    let mut in_propstat = false;
    let mut status_text = String::new();
    let mut last_tag = String::new();
    let mut buf = Vec::new();

    let local_name = |e: &quick_xml::events::BytesStart<'_>| -> String {
        String::from_utf8_lossy(e.local_name().as_ref()).to_string()
    };

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = local_name(&e);
                match name.as_str() {
                    "response" => {
                        cur = DavProps::default();
                        in_response = true;
                    }
                    "propstat" => {
                        tmp = DavProps::default();
                        in_propstat = true;
                        status_text.clear();
                    }
                    "collection" => tmp.is_collection = true,
                    _ => {}
                }
                last_tag = name;
            }
            Ok(Event::Empty(e)) => {
                if local_name(&e) == "collection" {
                    tmp.is_collection = true;
                }
            }
            Ok(Event::Text(t)) => {
                let raw = String::from_utf8_lossy(t.as_ref());
                let text = quick_xml::escape::unescape(&raw)
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| raw.to_string());
                match last_tag.as_str() {
                    "href" if in_response && !in_propstat => cur.href.push_str(&text),
                    "status" if in_propstat => status_text.push_str(&text),
                    "getcontentlength" if in_propstat => tmp.size = text.trim().parse::<u64>().ok(),
                    "getlastmodified" if in_propstat => tmp.mtime_ms = parse_http_date_ms(&text),
                    "getetag" if in_propstat => {
                        let e = text.trim().trim_matches('"').to_string();
                        if !e.is_empty() {
                            tmp.etag = Some(e);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::GeneralRef(r)) => {
                // quick-xml 会把 &amp; 等实体拆成独立事件
                let name = String::from_utf8_lossy(r.as_ref()).to_string();
                let resolved = resolve_xml_ref(&name);
                match last_tag.as_str() {
                    "href" if in_response && !in_propstat => cur.href.push_str(&resolved),
                    "status" if in_propstat => status_text.push_str(&resolved),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                match name.as_str() {
                    "propstat" => {
                        if in_propstat && status_text.contains(" 200") {
                            cur.is_collection |= tmp.is_collection;
                            cur.size = cur.size.or(tmp.size);
                            cur.mtime_ms = cur.mtime_ms.or(tmp.mtime_ms);
                            cur.etag = cur.etag.take().or_else(|| tmp.etag.take());
                        }
                        in_propstat = false;
                    }
                    "response" => {
                        if in_response && !cur.href.is_empty() {
                            if let Some(meta) = dav_props_to_meta(&cur, base_path)? {
                                out.push(meta);
                            }
                        }
                        in_response = false;
                    }
                    _ => {}
                }
                last_tag.clear();
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ProtoError::Protocol(format!("解析 WebDAV XML 失败: {e}")));
            }
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

fn dav_props_to_meta(p: &DavProps, base_path: &str) -> ProtoResult<Option<RemoteMeta>> {
    let Some(path) = href_to_remote_path(&p.href)? else {
        return Ok(None);
    };
    let path = strip_base_path(path, base_path);
    // 集合通常带尾部 `/`：视为目录
    let kind = if p.is_collection {
        EntryKind::Dir
    } else {
        EntryKind::File
    };
    let size = if kind == EntryKind::File {
        p.size.unwrap_or(0)
    } else {
        0
    };
    Ok(Some(RemoteMeta {
        path,
        kind,
        size,
        mtime_ms: p.mtime_ms.unwrap_or(0),
        etag: p.etag.clone(),
    }))
}

/// href 可能是绝对 URL 或绝对路径，需剥离 scheme+host 并做百分号解码。
fn href_to_remote_path(href: &str) -> ProtoResult<Option<RemotePath>> {
    let trimmed = href.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let path_part = if let Some(pos) = trimmed.find("://") {
        let after = &trimmed[pos + 3..];
        match after.find('/') {
            Some(i) => &after[i..],
            None => "/",
        }
    } else {
        trimmed
    };
    let path_only = path_part.split(['?', '#']).next().unwrap_or("/");
    let decoded = percent_encoding::percent_decode_str(path_only)
        .decode_utf8()
        .map_err(|e| ProtoError::Protocol(format!("WebDAV href 解码失败: {e}")))?;
    Ok(Some(RemotePath::new(&decoded)?))
}

fn skip_bytes(stream: ByteStream, skip: u64) -> ByteStream {
    use futures::stream;
    Box::pin(stream::unfold(
        (stream, skip),
        |(mut s, mut skip)| async move {
            loop {
                match s.next().await? {
                    Ok(bytes) => {
                        if skip >= bytes.len() as u64 {
                            skip -= bytes.len() as u64;
                            continue;
                        }
                        let out = if skip > 0 {
                            bytes.slice(skip as usize..)
                        } else {
                            bytes
                        };
                        return Some((Ok(out), (s, 0)));
                    }
                    Err(e) => return Some((Err(e), (s, 0))),
                }
            }
        },
    ))
}

fn take_bytes(stream: ByteStream, max: u64) -> ByteStream {
    use futures::stream;
    Box::pin(stream::unfold(
        (stream, max),
        |(mut s, mut left)| async move {
            if left == 0 {
                return None;
            }
            match s.next().await? {
                Ok(bytes) => {
                    let b = if bytes.len() as u64 > left {
                        bytes.slice(..left as usize)
                    } else {
                        bytes
                    };
                    left -= b.len() as u64;
                    Some((Ok(b), (s, left)))
                }
                Err(e) => Some((Err(e), (s, 0))),
            }
        },
    ))
}

#[async_trait]
impl RemoteFs for WebDavFs {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    async fn probe(&self) -> ProtoResult<RemoteInfo> {
        let resp = self.propfind(&RemotePath::root(), "0", false).await?;
        let status = resp.status();
        let server = resp
            .headers()
            .get("server")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("webdav")
            .to_string();
        if status == StatusCode::NOT_FOUND {
            return Ok(RemoteInfo {
                server,
                root_exists: false,
                capabilities: self.caps.clone(),
            });
        }
        if status == StatusCode::MULTI_STATUS || status.is_success() {
            return Ok(RemoteInfo {
                server,
                root_exists: true,
                capabilities: self.caps.clone(),
            });
        }
        Err(map_status(status, "PROPFIND /"))
    }

    async fn stat(&self, path: &RemotePath) -> ProtoResult<Option<RemoteMeta>> {
        let resp = self.propfind(path, "0", true).await?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if status != StatusCode::MULTI_STATUS && !status.is_success() {
            return Err(map_status(status, "stat"));
        }
        let text = resp.text().await.map_err(map_reqwest_err)?;
        let metas = parse_multistatus_base(&text, &self.base_path_dec)?;
        // 有些服务器对目录返回带尾斜杠的 href，已归一化为同路径
        Ok(metas.into_iter().find(|m| &m.path == path))
    }

    async fn list(&self, path: &RemotePath) -> ProtoResult<Vec<RemoteMeta>> {
        let resp = self.propfind(path, "1", true).await?;
        let status = resp.status();
        if status != StatusCode::MULTI_STATUS && !status.is_success() {
            return Err(map_status(status, "list"));
        }
        let text = resp.text().await.map_err(map_reqwest_err)?;
        let metas = parse_multistatus_base(&text, &self.base_path_dec)?;
        Ok(metas.into_iter().filter(|m| &m.path != path).collect())
    }

    async fn create_dir_all(&self, path: &RemotePath) -> ProtoResult<()> {
        for dir in path
            .ancestors_dirs()
            .into_iter()
            .chain(std::iter::once(path.clone()))
        {
            if dir.is_root() {
                continue;
            }
            let req = self.client.request(
                Method::from_bytes(b"MKCOL").expect("MKCOL 合法"),
                self.url(&dir),
            );
            let resp = self.apply_auth(req).send().await.map_err(map_reqwest_err)?;
            let status = resp.status();
            match status.as_u16() {
                200 | 201 | 204 | 301 | 405 => {}
                409 => {
                    // 父目录缺失：继续建父目录后重试一次
                    if let Some(parent) = dir.parent() {
                        if !parent.is_root() {
                            let req = self.client.request(
                                Method::from_bytes(b"MKCOL").expect("MKCOL 合法"),
                                self.url(&parent),
                            );
                            let _ = self.apply_auth(req).send().await;
                            let req = self.client.request(
                                Method::from_bytes(b"MKCOL").expect("MKCOL 合法"),
                                self.url(&dir),
                            );
                            let resp2 =
                                self.apply_auth(req).send().await.map_err(map_reqwest_err)?;
                            if !resp2.status().is_success() && resp2.status().as_u16() != 405 {
                                return Err(map_status(resp2.status(), "MKCOL"));
                            }
                        }
                    }
                }
                _ => return Err(map_status(status, "MKCOL")),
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
        let mut req = self.client.get(self.url(path));
        if offset > 0 || len.is_some() {
            let range = match len {
                Some(l) => format!("bytes={}-{}", offset, offset + l - 1),
                None => format!("bytes={}-", offset),
            };
            req = req.header(RANGE, range);
        }
        let resp = self.apply_auth(req).send().await.map_err(map_reqwest_err)?;
        let status = resp.status();
        if status != StatusCode::PARTIAL_CONTENT && !status.is_success() {
            return Err(map_status(status, "GET"));
        }
        let stream: ByteStream = Box::pin(
            resp.bytes_stream()
                .map(|r: reqwest::Result<Bytes>| r.map_err(map_reqwest_err)),
        );
        let stream = if status == StatusCode::PARTIAL_CONTENT {
            stream
        } else if offset > 0 {
            skip_bytes(stream, offset)
        } else {
            stream
        };
        let stream = match len {
            Some(l) => take_bytes(stream, l),
            None => stream,
        };
        Ok(stream)
    }

    async fn write_chunk(&self, path: &RemotePath, offset: u64, data: Bytes) -> ProtoResult<()> {
        if offset != 0 {
            return Err(ProtoError::Unsupported(
                "WebDAV 不支持按偏移写入".to_string(),
            ));
        }
        let total = data.len() as u64;
        let stream: ByteStream = Box::pin(futures::stream::once(async move { Ok(data) }));
        self.upload_stream(path, total, stream).await
    }

    async fn upload_stream(
        &self,
        path: &RemotePath,
        total_size: u64,
        body: ByteStream,
    ) -> ProtoResult<()> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_LENGTH, HeaderValue::from(total_size));
        let req = self
            .client
            .put(self.url(path))
            .headers(headers)
            .body(reqwest::Body::wrap_stream(body));
        let resp = self.apply_auth(req).send().await.map_err(map_reqwest_err)?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(map_status(status, "PUT"))
        }
    }

    async fn finish_upload(
        &self,
        tmp: &RemotePath,
        dest: &RemotePath,
        _total_size: u64,
    ) -> ProtoResult<()> {
        self.move_item(tmp, dest, true).await
    }

    async fn rename(&self, from: &RemotePath, to: &RemotePath, overwrite: bool) -> ProtoResult<()> {
        if !overwrite && self.stat(to).await?.is_some() {
            return Err(ProtoError::AlreadyExists(to.to_string()));
        }
        self.move_item(from, to, overwrite).await
    }

    async fn delete_file(&self, path: &RemotePath) -> ProtoResult<()> {
        match self.stat(path).await? {
            None => return Err(ProtoError::NotFound(path.to_string())),
            Some(m) if m.is_dir() => return Err(ProtoError::IsADirectory(path.to_string())),
            Some(_) => {}
        }
        self.raw_delete(path).await
    }

    async fn delete_dir(&self, path: &RemotePath) -> ProtoResult<()> {
        if path.is_root() {
            return Err(ProtoError::Protocol("不能删除根目录".into()));
        }
        match self.stat(path).await? {
            None => return Err(ProtoError::NotFound(path.to_string())),
            Some(m) if !m.is_dir() => return Err(ProtoError::NotADirectory(path.to_string())),
            Some(_) => {}
        }
        // WebDAV 的 DELETE 对集合是递归删除；按 trait 契约这里只允许删除空目录，避免误删整棵子树
        let children = self.list(path).await?;
        if !children.is_empty() {
            return Err(ProtoError::Protocol(format!("目录非空: {path}")));
        }
        self.raw_delete(path).await
    }
}

impl WebDavFs {
    async fn raw_delete(&self, path: &RemotePath) -> ProtoResult<()> {
        let req = self.client.delete(self.url(path));
        let resp = self.apply_auth(req).send().await.map_err(map_reqwest_err)?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(map_status(status, "DELETE"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/dav/root/</d:href>
    <d:propstat>
      <d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/dav/root/a%20b.txt</d:href>
    <d:propstat>
      <d:prop>
        <d:resourcetype/>
        <d:getcontentlength>1234</d:getcontentlength>
        <d:getlastmodified>Wed, 21 Oct 2015 07:28:00 GMT</d:getlastmodified>
        <d:getetag>"abc123"</d:getetag>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>https://example.com/dav/root/sub/</d:href>
    <d:propstat>
      <d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;

    #[test]
    fn parse_multistatus_entries() {
        let metas = parse_multistatus(SAMPLE).unwrap();
        assert_eq!(metas.len(), 3);
        assert_eq!(metas[0].path.as_str(), "/dav/root");
        assert_eq!(metas[0].kind, EntryKind::Dir);

        let f = &metas[1];
        assert_eq!(f.path.as_str(), "/dav/root/a b.txt");
        assert_eq!(f.kind, EntryKind::File);
        assert_eq!(f.size, 1234);
        assert_eq!(f.etag.as_deref(), Some("abc123"));
        // 2015-10-21T07:28:00Z
        assert_eq!(f.mtime_ms, 1_445_412_480_000);

        assert_eq!(metas[2].path.as_str(), "/dav/root/sub");
        assert_eq!(metas[2].kind, EntryKind::Dir);
    }

    #[test]
    fn parse_handles_and_entities() {
        let xml = r#"<multistatus xmlns="DAV:"><response><href>/r/a&amp;b.txt</href>
        <propstat><prop><getcontentlength>5</getcontentlength></prop><status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#;
        let metas = parse_multistatus(xml).unwrap();
        assert_eq!(metas[0].path.as_str(), "/r/a&b.txt");
        assert_eq!(metas[0].size, 5);
    }

    #[test]
    fn skip_and_take_streams() {
        use futures::StreamExt;
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            let chunks: Vec<Result<Bytes, ProtoError>> = vec![
                Ok(Bytes::from_static(b"abcde")),
                Ok(Bytes::from_static(b"fghij")),
            ];
            let s: ByteStream = Box::pin(futures::stream::iter(chunks));
            let out: Vec<u8> = skip_bytes(take_bytes(s, 9), 3)
                .map(|c| c.unwrap().to_vec())
                .concat()
                .await;
            // take 9 -> abcdefghi, skip 3 -> defghi
            assert_eq!(out, b"defghi");
        });
    }

    #[test]
    fn base_path_extraction_and_stripping() {
        assert_eq!(
            extract_base_path("http://f.mrcong.cn:300/dav"),
            ("/dav".to_string(), "/dav".to_string())
        );
        assert_eq!(
            extract_base_path("https://example.com"),
            ("".to_string(), "".to_string())
        );
        assert_eq!(
            extract_base_path("https://example.com/"),
            ("".to_string(), "".to_string())
        );
        assert_eq!(
            extract_base_path("https://example.com/my%20dav/root/"),
            ("/my%20dav/root".to_string(), "/my dav/root".to_string())
        );
        let p = RemotePath::new("/dav").unwrap();
        assert_eq!(strip_base_path(p, "/dav").as_str(), "/");
        let p = RemotePath::new("/dav/tmp/a.txt").unwrap();
        assert_eq!(strip_base_path(p, "/dav").as_str(), "/tmp/a.txt");
        // 仅有相似前缀不算命中
        let p = RemotePath::new("/davx/a.txt").unwrap();
        assert_eq!(strip_base_path(p, "/dav").as_str(), "/davx/a.txt");
        let p = RemotePath::new("/tmp/a.txt").unwrap();
        assert_eq!(strip_base_path(p, "").as_str(), "/tmp/a.txt");
    }

    #[test]
    fn parse_multistatus_strips_deployment_prefix() {
        let xml = r#"<D:multistatus xmlns:D="DAV:">
          <D:response><D:href>/dav/tmp/</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>
          <D:response><D:href>/dav/tmp/key.txt</D:href><D:propstat><D:prop><D:resourcetype/><D:getcontentlength>8</D:getcontentlength></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>
        </D:multistatus>"#;
        let metas = parse_multistatus_base(xml, "/dav").unwrap();
        assert_eq!(metas.len(), 2);
        assert_eq!(metas[0].path.as_str(), "/tmp");
        assert_eq!(metas[0].kind, EntryKind::Dir);
        assert_eq!(metas[1].path.as_str(), "/tmp/key.txt");
        assert_eq!(metas[1].size, 8);
    }

    #[test]
    fn digest_auth_rejected() {
        let cfg = WebDavConfig {
            base_url: "http://localhost/dav".into(),
            username: "u".into(),
            password: "p".into(),
            auth: WebDavAuth::Digest,
            verify_tls: true,
            ca_cert_path: None,
            io_timeout_secs: 10,
            connect_timeout_secs: 5,
        };
        assert!(matches!(
            WebDavFs::new(cfg).err(),
            Some(ProtoError::Unsupported(_))
        ));
    }
}
