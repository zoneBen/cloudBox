//! 根据账户配置构造具体协议的 `RemoteFs` 实现。

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use cloudbox_proto::ftp::{FtpConfig, FtpFs, FtpTls};
use cloudbox_proto::paths::RemotePath;
use cloudbox_proto::sftp::{HostKeyPolicy, SftpConfig, SftpFs};
use cloudbox_proto::webdav::{WebDavAuth, WebDavConfig, WebDavFs};
use cloudbox_proto::RemoteFs;

use crate::domain::{Account, Protocol};
use crate::error::{CoreError, Result};

#[async_trait]
pub trait RemoteFactory: Send + Sync {
    async fn build(
        &self,
        account: &Account,
        password: Option<String>,
        passphrase: Option<String>,
        data_dir: &Path,
    ) -> Result<Arc<dyn RemoteFs>>;
}

pub struct RealRemoteFactory;

fn norm_root(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        "/".to_string()
    } else if t.starts_with('/') {
        t.trim_end_matches('/').to_string().max("/".to_string())
    } else {
        format!("/{}", t.trim_end_matches('/'))
    }
}

#[async_trait]
impl RemoteFactory for RealRemoteFactory {
    async fn build(
        &self,
        account: &Account,
        password: Option<String>,
        passphrase: Option<String>,
        data_dir: &Path,
    ) -> Result<Arc<dyn RemoteFs>> {
        let root_str = norm_root(&account.root_path);
        let root_path = RemotePath::new(&root_str)
            .map_err(|e| CoreError::validation(format!("远端根路径非法: {e}")))?;
        let pw = password.unwrap_or_default();
        let io_timeout = account.options.io_timeout_secs.max(1);
        let connect_timeout = account.options.connect_timeout_secs.max(1);

        match account.protocol {
            Protocol::Webdav => {
                let scheme = if account.options.webdav.scheme.eq_ignore_ascii_case("http") {
                    "http"
                } else {
                    "https"
                };
                let encoded_root = root_path.encoded();
                let base_url = if encoded_root == "/" {
                    format!("{scheme}://{}:{}", account.host, account.port)
                } else {
                    format!(
                        "{scheme}://{}:{}{}",
                        account.host, account.port, encoded_root
                    )
                };
                let cfg = WebDavConfig {
                    base_url,
                    username: account.username.clone(),
                    password: pw,
                    auth: WebDavAuth::parse(&account.options.webdav.auth),
                    verify_tls: account.options.webdav.verify_tls,
                    ca_cert_path: account.options.webdav.ca_cert_path.clone(),
                    io_timeout_secs: io_timeout,
                    connect_timeout_secs: connect_timeout,
                };
                let fs = WebDavFs::new(cfg)?;
                Ok(Arc::new(fs))
            }
            Protocol::Ftp | Protocol::Ftps => {
                let tls = if account.protocol == Protocol::Ftps {
                    FtpTls::Explicit
                } else {
                    FtpTls::parse(&account.options.ftp.tls)
                };
                let cfg = FtpConfig {
                    host: account.host.clone(),
                    port: account.port,
                    username: account.username.clone(),
                    password: pw,
                    root_path: if root_str == "/" {
                        String::new()
                    } else {
                        root_str.clone()
                    },
                    tls,
                    verify_tls: account.options.ftp.verify_tls,
                    io_timeout_secs: io_timeout,
                    connect_timeout_secs: connect_timeout,
                };
                let fs = FtpFs::new(cfg)?;
                Ok(Arc::new(fs))
            }
            Protocol::Sftp => {
                let known_hosts = account
                    .options
                    .sftp
                    .known_hosts_path
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| Some(data_dir.join("known_hosts").to_string_lossy().to_string()));
                let cfg = SftpConfig {
                    host: account.host.clone(),
                    port: account.port,
                    username: account.username.clone(),
                    password: if pw.is_empty() { None } else { Some(pw) },
                    key_path: account
                        .options
                        .sftp
                        .key_path
                        .clone()
                        .filter(|s| !s.trim().is_empty()),
                    key_passphrase: passphrase.filter(|s| !s.is_empty()),
                    root_path: if root_str == "/" {
                        String::new()
                    } else {
                        root_str.clone()
                    },
                    host_key_policy: HostKeyPolicy::parse(&account.options.sftp.host_key_policy),
                    known_hosts_path: known_hosts,
                    io_timeout_secs: io_timeout,
                    connect_timeout_secs: connect_timeout,
                };
                let fs = SftpFs::new(cfg)?;
                Ok(Arc::new(fs))
            }
        }
    }
}

/// 常用默认端口（创建账户时 port=0 时补齐）。
pub fn default_port(protocol: Protocol, tls_explicit: bool) -> u16 {
    match protocol {
        Protocol::Webdav => 443,
        Protocol::Ftp => 21,
        Protocol::Ftps => {
            if tls_explicit {
                21
            } else {
                990
            }
        }
        Protocol::Sftp => 22,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AccountOptions, Protocol};
    use cloudbox_proto::model::UploadResume;

    fn acc(protocol: Protocol, root: &str) -> Account {
        Account {
            id: "a1".into(),
            name: "acc".into(),
            protocol,
            host: "localhost".into(),
            port: default_port(protocol, true),
            username: "u".into(),
            root_path: root.into(),
            options: AccountOptions::default(),
            enabled: true,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[tokio::test]
    async fn builds_all_protocols() {
        let f = RealRemoteFactory;
        let dir = std::env::temp_dir();
        let w = f
            .build(&acc(Protocol::Webdav, "/dav"), Some("p".into()), None, &dir)
            .await
            .unwrap();
        assert_eq!(w.capabilities().upload_resume, UploadResume::None);
        let ftp = f
            .build(&acc(Protocol::Ftp, "/data"), Some("p".into()), None, &dir)
            .await
            .unwrap();
        assert_eq!(ftp.capabilities().upload_resume, UploadResume::Append);
        let sftp = f
            .build(&acc(Protocol::Sftp, "/"), Some("p".into()), None, &dir)
            .await
            .unwrap();
        assert_eq!(sftp.capabilities().upload_resume, UploadResume::Append);
    }

    #[test]
    fn default_ports() {
        assert_eq!(default_port(Protocol::Webdav, true), 443);
        assert_eq!(default_port(Protocol::Ftp, true), 21);
        assert_eq!(default_port(Protocol::Ftps, true), 21);
        assert_eq!(default_port(Protocol::Ftps, false), 990);
        assert_eq!(default_port(Protocol::Sftp, true), 22);
    }
}
