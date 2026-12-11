//! 本地保存令牌和状态：系统钥匙串（macOS Keychain / Windows 凭据管理器）+ 一份加密的本地文件副本。
//!
//! 文件副本用 ChaCha20-Poly1305 加密，避免令牌以明文落盘，被改动时也能发现。
//! 令牌本身有服务端签名并绑定设备指纹，所以副本被复制到别的机器上也用不了。

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("读写本地文件失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("本地文件已损坏或被改动")]
    Corrupted,
    #[error("系统钥匙串不可用：{0}")]
    Keyring(String),
}

/// 一段需要持久保存的字节。实现必须是线程安全的。
pub trait Storage: Send + Sync {
    fn load(&self) -> Result<Option<Vec<u8>>, StorageError>;
    fn save(&self, data: &[u8]) -> Result<(), StorageError>;
    fn clear(&self) -> Result<(), StorageError>;
}

/// 内存存储：测试用，或者不需要持久化的场景。
#[derive(Default)]
pub struct MemoryStorage(Mutex<Option<Vec<u8>>>);

impl Storage for MemoryStorage {
    fn load(&self) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, data: &[u8]) -> Result<(), StorageError> {
        *self.0.lock().unwrap() = Some(data.to_vec());
        Ok(())
    }
    fn clear(&self) -> Result<(), StorageError> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

const FILE_VERSION: u8 = 1;

/// 加密的本地文件。
pub struct FileStorage {
    path: PathBuf,
    cipher: ChaCha20Poly1305,
}

impl FileStorage {
    /// `secret` 用于派生加密密钥，通常传 `app_key` 加 `fingerprint_salt`。
    pub fn new(path: impl Into<PathBuf>, secret: &str) -> Self {
        let key = Sha256::new()
            .chain_update(b"license-sdk/file/v1:")
            .chain_update(secret.as_bytes())
            .finalize();
        Self {
            path: path.into(),
            cipher: ChaCha20Poly1305::new(Key::from_slice(&key)),
        }
    }
}

impl Storage for FileStorage {
    fn load(&self) -> Result<Option<Vec<u8>>, StorageError> {
        let raw = match fs::read(&self.path) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if raw.len() < 13 || raw[0] != FILE_VERSION {
            return Err(StorageError::Corrupted);
        }
        let (nonce, ct) = raw[1..].split_at(12);
        self.cipher
            .decrypt(Nonce::from_slice(nonce), ct)
            .map(Some)
            .map_err(|_| StorageError::Corrupted)
    }

    fn save(&self, data: &[u8]) -> Result<(), StorageError> {
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce)
            .map_err(|e| StorageError::Io(std::io::Error::other(e.to_string())))?;
        let ct = self
            .cipher
            .encrypt(Nonce::from_slice(&nonce), data)
            .map_err(|_| StorageError::Corrupted)?;
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        // 先写临时文件再改名，避免写到一半断电留下坏文件
        let tmp = self.path.with_extension("tmp");
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&[FILE_VERSION])?;
        f.write_all(&nonce)?;
        f.write_all(&ct)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    fn clear(&self) -> Result<(), StorageError> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

/// 系统钥匙串（macOS Keychain、Windows 凭据管理器）。
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub struct KeyringStorage {
    entry: keyring::Entry,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl KeyringStorage {
    pub fn new(service: &str, account: &str) -> Result<Self, StorageError> {
        keyring::Entry::new(service, account)
            .map(|entry| Self { entry })
            .map_err(|e| StorageError::Keyring(e.to_string()))
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Storage for KeyringStorage {
    fn load(&self) -> Result<Option<Vec<u8>>, StorageError> {
        match self.entry.get_secret() {
            Ok(s) => Ok(Some(s)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(StorageError::Keyring(e.to_string())),
        }
    }
    fn save(&self, data: &[u8]) -> Result<(), StorageError> {
        self.entry
            .set_secret(data)
            .map_err(|e| StorageError::Keyring(e.to_string()))
    }
    fn clear(&self) -> Result<(), StorageError> {
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(StorageError::Keyring(e.to_string())),
        }
    }
}

/// 主存储 + 镜像：写两份；读时优先主存储，主存储不可用或没有数据时读镜像。
pub struct MirroredStorage<P: Storage, M: Storage> {
    pub primary: P,
    pub mirror: M,
}

impl<P: Storage, M: Storage> Storage for MirroredStorage<P, M> {
    fn load(&self) -> Result<Option<Vec<u8>>, StorageError> {
        match self.primary.load() {
            Ok(Some(d)) => Ok(Some(d)),
            Ok(None) | Err(_) => self.mirror.load(),
        }
    }
    fn save(&self, data: &[u8]) -> Result<(), StorageError> {
        // 钥匙串失败（如用户拒绝授权）不影响使用，以文件副本为准
        let _ = self.primary.save(data);
        self.mirror.save(data)
    }
    fn clear(&self) -> Result<(), StorageError> {
        let p = self.primary.clear();
        self.mirror.clear()?;
        p
    }
}

/// 默认存储：macOS / Windows 上是「钥匙串 + 加密文件」，其他系统只有加密文件。
/// `dir` 为空时使用系统的应用数据目录（如 ~/Library/Application Support/license-sdk/<app_key>）。
pub fn default_storage(app_key: &str, secret: &str, dir: Option<PathBuf>) -> Box<dyn Storage> {
    let dir = dir.unwrap_or_else(|| {
        dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("license-sdk")
            .join(app_key)
    });
    let file = FileStorage::new(dir.join("license.bin"), secret);
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if let Ok(primary) = KeyringStorage::new("license-sdk", app_key) {
        return Box::new(MirroredStorage {
            primary,
            mirror: file,
        });
    }
    Box::new(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let mut b = [0u8; 8];
        getrandom::fill(&mut b).unwrap();
        std::env::temp_dir().join(format!("license-sdk-test-{}-{name}", hex::encode(b)))
    }

    #[test]
    fn file_roundtrip_and_tamper() {
        let p = temp_path("state.bin");
        let s = FileStorage::new(&p, "ak_x:fs_y");
        assert!(s.load().unwrap().is_none());
        s.save(b"hello token").unwrap();
        assert_eq!(s.load().unwrap().unwrap(), b"hello token");
        let raw = fs::read(&p).unwrap();
        assert!(!raw.windows(5).any(|w| w == b"hello"), "plaintext on disk");

        // 别的产品（不同密钥）读不出来
        assert!(matches!(
            FileStorage::new(&p, "ak_other").load(),
            Err(StorageError::Corrupted)
        ));
        // 被改动的文件会被发现
        let mut bad = raw.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        fs::write(&p, bad).unwrap();
        assert!(matches!(s.load(), Err(StorageError::Corrupted)));
        s.clear().unwrap();
        assert!(s.load().unwrap().is_none());
        s.clear().unwrap();
    }

    #[test]
    fn mirror_falls_back() {
        let m = MirroredStorage {
            primary: MemoryStorage::default(),
            mirror: MemoryStorage::default(),
        };
        m.save(b"x").unwrap();
        m.primary.clear().unwrap();
        assert_eq!(m.load().unwrap().unwrap(), b"x");
        m.clear().unwrap();
        assert!(m.load().unwrap().is_none());
    }
}
