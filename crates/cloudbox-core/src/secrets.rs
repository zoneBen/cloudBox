//! 凭证加密：AES-256-GCM 密文存 `secrets` 表；主密钥来自环境变量 / OS 凭据库（Windows）/ 密钥文件（0600）。

use std::path::Path;
use std::sync::Arc;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::rngs::OsRng;
use rand::RngCore;

use crate::clock::Clock;
use crate::error::{CoreError, Result};
use crate::store::Store;

pub const ENV_MASTER_KEY: &str = "CLOUDBOX_MASTER_KEY";
#[cfg_attr(not(windows), allow(dead_code))]
const KEYRING_SERVICE: &str = "cloudbox";
#[cfg_attr(not(windows), allow(dead_code))]
const KEYRING_USER: &str = "master-key";

pub fn account_password_ref(account_id: &str) -> String {
    format!("account:{account_id}:password")
}

pub fn account_passphrase_ref(account_id: &str) -> String {
    format!("account:{account_id}:key_passphrase")
}

fn parse_key_hex(s: &str) -> Result<[u8; 32]> {
    let raw = hex::decode(s.trim())
        .map_err(|_| CoreError::validation("主密钥必须是 64 位十六进制字符串"))?;
    let arr: [u8; 32] = raw
        .try_into()
        .map_err(|_| CoreError::validation("主密钥长度必须为 32 字节"))?;
    Ok(arr)
}

fn random_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    OsRng.fill_bytes(&mut key);
    key
}

/// 按来源加载主密钥：环境变量 > Windows 凭据库 > 密钥文件。
pub fn load_or_create_master_key(data_dir: &Path) -> Result<([u8; 32], String)> {
    if let Ok(v) = std::env::var(ENV_MASTER_KEY) {
        if !v.trim().is_empty() {
            return Ok((parse_key_hex(&v)?, "env".to_string()));
        }
    }

    #[cfg(windows)]
    {
        match load_or_store_keyring() {
            Ok(Some(v)) => return Ok((parse_key_hex(&v)?, "keyring".to_string())),
            Ok(None) => {
                let key = random_key();
                match keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
                    .and_then(|e| e.set_password(&hex::encode(key)))
                {
                    Ok(()) => return Ok((key, "keyring".to_string())),
                    Err(e) => {
                        tracing::warn!(error = %e, "写入 Windows 凭据库失败，回退到密钥文件");
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "读取 Windows 凭据库失败，回退到密钥文件");
            }
        }
    }

    let key_path = data_dir.join("master.key");
    if key_path.exists() {
        let content = std::fs::read_to_string(&key_path)
            .map_err(|e| CoreError::internal(format!("读取主密钥文件失败: {e}")))?;
        return Ok((parse_key_hex(&content)?, "file".to_string()));
    }
    std::fs::create_dir_all(data_dir)?;
    let key = random_key();
    write_key_file(&key_path, &hex::encode(key))?;
    tracing::info!(path = %key_path.display(), "已生成新的主密钥文件");
    Ok((key, "file".to_string()))
}

#[cfg(windows)]
fn load_or_store_keyring() -> std::result::Result<Option<String>, keyring::Error> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)?;
    match entry.get_password() {
        Ok(v) => Ok(Some(v)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e),
    }
}

fn write_key_file(path: &Path, content: &str) -> Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(path)
        .map_err(|e| CoreError::internal(format!("写入主密钥文件失败: {e}")))?;
    f.write_all(content.as_bytes())
        .map_err(|e| CoreError::internal(format!("写入主密钥文件失败: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// 凭证加解密器。
pub struct SecretBox {
    store: Arc<Store>,
    cipher: Aes256Gcm,
    clock: Arc<dyn Clock>,
}

impl SecretBox {
    pub fn new(store: Arc<Store>, key: [u8; 32], clock: Arc<dyn Clock>) -> Self {
        let cipher = Aes256Gcm::new_from_slice(&key).expect("32 字节密钥");
        Self {
            store,
            cipher,
            clock,
        }
    }

    pub fn load_or_create(
        store: Arc<Store>,
        data_dir: &Path,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        let (key, _source) = load_or_create_master_key(data_dir)?;
        Ok(Self::new(store, key, clock))
    }

    pub fn put(&self, secret_ref: &str, plaintext: &str) -> Result<()> {
        let mut nonce_bytes = [0u8; 12];
        OsRng.fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = self
            .cipher
            .encrypt(nonce, plaintext.as_bytes())
            .map_err(|_| CoreError::internal("加密凭证失败"))?;
        self.store
            .put_secret(secret_ref, &nonce_bytes, &ciphertext, self.clock.now_ms())
    }

    pub fn get(&self, secret_ref: &str) -> Result<Option<String>> {
        let Some((nonce_bytes, ciphertext)) = self.store.get_secret(secret_ref)? else {
            return Ok(None);
        };
        if nonce_bytes.len() != 12 {
            return Err(CoreError::internal("凭证密文 nonce 损坏"));
        }
        let plaintext = self
            .cipher
            .decrypt(Nonce::from_slice(&nonce_bytes), ciphertext.as_ref())
            .map_err(|_| CoreError::internal("解密凭证失败（主密钥可能已变更）"))?;
        let s = String::from_utf8(plaintext)
            .map_err(|_| CoreError::internal("凭证明文不是合法 UTF-8"))?;
        Ok(Some(s))
    }

    pub fn delete(&self, secret_ref: &str) -> Result<()> {
        self.store.delete_secret(secret_ref)
    }

    pub fn has(&self, secret_ref: &str) -> Result<bool> {
        Ok(self.store.get_secret(secret_ref)?.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FixedClock;

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let clock = Arc::new(FixedClock::new(1000));
        let sb = SecretBox::new(store.clone(), [7u8; 32], clock);
        sb.put("account:a1:password", "s3cr3t-密码").unwrap();
        assert!(sb.has("account:a1:password").unwrap());
        assert_eq!(
            sb.get("account:a1:password").unwrap().as_deref(),
            Some("s3cr3t-密码")
        );
        // 密文不包含明文
        let (_, ct) = store.get_secret("account:a1:password").unwrap().unwrap();
        assert!(!ct.windows(6).any(|w| w == b"s3cr3t"));
        sb.delete("account:a1:password").unwrap();
        assert!(!sb.has("account:a1:password").unwrap());
    }

    #[test]
    fn wrong_key_fails_to_decrypt() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let clock = Arc::new(FixedClock::new(1000));
        SecretBox::new(store.clone(), [1u8; 32], clock.clone())
            .put("ref", "value")
            .unwrap();
        let other = SecretBox::new(store, [2u8; 32], clock);
        assert!(other.get("ref").is_err());
    }

    #[test]
    fn key_file_created_with_roundtrip() {
        let dir = std::env::temp_dir().join(format!("cb-key-test-{}", uuid::Uuid::now_v7()));
        let (k1, _src1) = load_or_create_master_key(&dir).unwrap();
        let (k2, _src2) = load_or_create_master_key(&dir).unwrap();
        assert_eq!(k1, k2);
        #[cfg(not(windows))]
        {
            assert_eq!(_src1, "file");
            assert_eq!(_src2, "file");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_key_hex_rejected() {
        assert!(parse_key_hex("zz").is_err());
        assert!(parse_key_hex("abcd").is_err());
        assert!(parse_key_hex(&"00".repeat(32)).is_ok());
    }
}
