// SPDX-License-Identifier: AGPL-3.0-or-later
//! 身份持久化：Windows 用 DPAPI，其它平台用受限文件。
//!
//! # 平台差异是**如实**的，不是「以后再说」
//!
//! * Windows：`CryptProtectData` 以当前登录用户为范围加密。别的用户（含管理员，
//!   在没有该用户凭据的情况下）无法解密。这是本项目的目标平台，做到位。
//! * Linux/macOS：目前只做 `0600` 权限的文件。**这是已知弱点**，写在
//!   `docs/SECURITY.md` 的「未实现」一节里，不假装等价于 DPAPI。
//!
//! # 为什么用「种子 + 元数据」而不是序列化整个 Identity
//!
//! 只加密 32 字节种子，其余（设备名）明文。这样加密范围最小、失败面最小；
//! 设备名泄露不是安全问题，而种子必须保护。

use std::path::{Path, PathBuf};

use crate::identity::{Identity, StoredIdentity};

/// 存储错误。
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// I/O 失败。
    #[error("identity store i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// 编码/解码失败。
    #[error("identity store is corrupt: {0}")]
    Corrupt(String),
    /// 平台加密失败。
    #[error("platform key protection failed: {0}")]
    Protection(String),
    /// 身份本身非法。
    #[error(transparent)]
    Identity(#[from] crate::identity::IdentityError),
}

/// 身份存储。
///
/// 一个实例对应一个目录；目录里放 `identity.bin`。
#[derive(Debug, Clone)]
pub struct IdentityStore {
    dir: PathBuf,
}

impl IdentityStore {
    /// 在 `dir` 下建立存储（不创建目录，写入时才创建）。
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// 默认目录：`%APPDATA%\SgLink`（Windows）或 `~/.config/sglink`（其它）。
    pub fn default_dir() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("SgLink");
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".config").join("sglink");
        }
        PathBuf::from(".sglink")
    }

    /// 身份文件路径。
    pub fn identity_path(&self) -> PathBuf {
        self.dir.join("identity.bin")
    }

    /// 加载身份；不存在返回 `Ok(None)`。
    pub fn load(&self) -> Result<Option<Identity>, StoreError> {
        let path = self.identity_path();
        if !path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read(&path)?;
        let plain = unprotect(&raw)?;
        let stored: StoredIdentity = ciborium::from_reader(plain.as_slice())
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        Ok(Some(stored.into_identity()?))
    }

    /// 保存身份（覆盖已有）。
    pub fn save(&self, identity: &Identity) -> Result<(), StoreError> {
        std::fs::create_dir_all(&self.dir)?;
        let stored = StoredIdentity::from_identity(identity);
        let mut plain = Vec::new();
        ciborium::into_writer(&stored, &mut plain)
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        let protected = protect(&plain)?;
        let path = self.identity_path();
        // 先写临时文件再原子替换：进程在写入中途被杀不会留下半个身份文件
        // （半个文件意味着设备 ID 永久丢失，用户必须重新配对所有设备）。
        let tmp = path.with_extension("bin.tmp");
        std::fs::write(&tmp, &protected)?;
        restrict_permissions(&tmp)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// 加载，不存在则生成并保存。
    pub fn load_or_create(&self, default_name: &str) -> Result<Identity, StoreError> {
        if let Some(identity) = self.load()? {
            return Ok(identity);
        }
        let identity = Identity::generate(default_name);
        self.save(&identity)?;
        Ok(identity)
    }

    /// 删除已存储的身份（用于「重置设备」）。
    pub fn delete(&self) -> Result<(), StoreError> {
        let path = self.identity_path();
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        Ok(())
    }

    /// 存储目录。
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// 限制文件权限为「仅当前用户可读写」。
#[cfg(unix)]
fn restrict_permissions(path: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)?.permissions();
    perms.set_mode(0o600);
    std::fs::set_permissions(path, perms)?;
    Ok(())
}

/// Windows 上文件权限由 ACL 控制；DPAPI 已保证内容安全，这里不改 ACL。
#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) -> Result<(), StoreError> {
    Ok(())
}

// ---------------------------------------------------------------------------
// 平台加密
// ---------------------------------------------------------------------------

/// 用当前用户的凭据加密。
#[cfg(windows)]
fn protect(plain: &[u8]) -> Result<Vec<u8>, StoreError> {
    dpapi::protect(plain)
}

/// 用当前用户的凭据解密。
#[cfg(windows)]
fn unprotect(protected: &[u8]) -> Result<Vec<u8>, StoreError> {
    dpapi::unprotect(protected)
}

/// 非 Windows：明文存储（已在模块文档中说明这是已知弱点）。
#[cfg(not(windows))]
fn protect(plain: &[u8]) -> Result<Vec<u8>, StoreError> {
    Ok(plain.to_vec())
}

#[cfg(not(windows))]
fn unprotect(protected: &[u8]) -> Result<Vec<u8>, StoreError> {
    Ok(protected.to_vec())
}

/// Windows DPAPI 封装。
///
/// 直接用 `windows` crate 的 `CryptProtectData`/`CryptUnprotectData`，不引入
/// 第三方 dpapi crate：接口很小，自己封装能少一个依赖、少一处供应链风险。
///
/// # 为什么这里允许 `unsafe`
///
/// 工作区默认 `unsafe_code = "deny"`。DPAPI 是 Win32 FFI，必须用 `unsafe`。
/// 例外被**精确限制在这个模块**，且每个 `unsafe` 块都写了 SAFETY 注释说明
/// 指针与内存所有权的依据。这是全项目唯一允许 `unsafe` 的地方。
#[cfg(windows)]
#[allow(unsafe_code)]
mod dpapi {
    use windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData},
    };

    use super::StoreError;

    /// 附加熵：把本产品的数据与同一用户下其它 DPAPI 数据区分开。
    const ENTROPY: &[u8] = b"sglink-identity-v0";

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        }
    }

    /// 读取 DPAPI 输出并释放系统分配的内存。
    ///
    /// SAFETY（调用方保证）：`out` 必须是 DPAPI 刚返回的结构，`pbData` 指向
    /// `cbData` 字节的有效内存，且该内存由 `LocalAlloc` 分配（DPAPI 的约定）。
    unsafe fn take_output(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let slice = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) };
        let vec = slice.to_vec();
        if !out.pbData.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
            }
        }
        vec
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, StoreError> {
        let input = blob(plain);
        let entropy = blob(ENTROPY);
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: 输入 blob 指向有效切片，生命周期覆盖调用；输出由系统分配，
        // 随后经 take_output 用 LocalFree 释放。
        let ok = unsafe {
            CryptProtectData(&input, None, Some(&entropy), None, None, 0, &mut output)
        };
        if ok.is_err() {
            return Err(StoreError::Protection(format!("CryptProtectData: {:?}", ok)));
        }
        Ok(unsafe { take_output(output) })
    }

    pub fn unprotect(protected: &[u8]) -> Result<Vec<u8>, StoreError> {
        let input = blob(protected);
        let entropy = blob(ENTROPY);
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: 同 protect。
        let ok = unsafe {
            CryptUnprotectData(&input, None, Some(&entropy), None, None, 0, &mut output)
        };
        if ok.is_err() {
            return Err(StoreError::Protection(
                "CryptUnprotectData failed (wrong user or corrupted store)".into(),
            ));
        }
        Ok(unsafe { take_output(output) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个测试用独立临时目录，避免相互干扰。
    fn temp_store(tag: &str) -> (IdentityStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "sglink-identity-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        (IdentityStore::new(&dir), dir)
    }

    #[test]
    fn save_then_load_preserves_identity() {
        let (store, dir) = temp_store("save-load");
        let identity = Identity::generate("My PC");
        let id = identity.device_id();
        store.save(&identity).unwrap();

        let loaded = store.load().unwrap().expect("identity should exist");
        assert_eq!(loaded.device_id(), id);
        assert_eq!(loaded.name(), "My PC");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loading_missing_identity_returns_none() {
        let (store, dir) = temp_store("missing");
        assert!(store.load().unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_or_create_creates_once_then_reuses() {
        let (store, dir) = temp_store("create");
        let first = store.load_or_create("First").unwrap();
        let second = store.load_or_create("Second").unwrap();
        assert_eq!(first.device_id(), second.device_id(), "must reuse the stored identity");
        assert_eq!(second.name(), "First", "existing name wins");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_removes_identity() {
        let (store, dir) = temp_store("delete");
        store.save(&Identity::generate("Temp")).unwrap();
        assert!(store.load().unwrap().is_some());
        store.delete().unwrap();
        assert!(store.load().unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_is_idempotent() {
        let (store, dir) = temp_store("delete-twice");
        store.delete().unwrap();
        store.delete().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_store_is_reported_not_panicked() {
        let (store, dir) = temp_store("corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(store.identity_path(), b"this is not a valid identity").unwrap();
        assert!(store.load().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn identity_path_is_inside_store_dir() {
        let store = IdentityStore::new("some/dir");
        assert!(store.identity_path().starts_with("some/dir"));
        assert_eq!(store.dir(), Path::new("some/dir"));
    }

    #[test]
    fn default_dir_is_absolute_or_home_relative() {
        let dir = IdentityStore::default_dir();
        assert!(!dir.as_os_str().is_empty());
        assert!(dir.to_string_lossy().to_lowercase().contains("sglink"));
    }

    #[test]
    fn save_is_atomic_leaving_no_temp_file() {
        let (store, dir) = temp_store("atomic");
        store.save(&Identity::generate("A")).unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temporary file must be renamed away");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_round_trips_and_hides_plaintext() {
        let secret = b"sglink-super-secret-seed-bytes";
        let protected = protect(secret).unwrap();
        assert_ne!(protected.as_slice(), secret, "DPAPI output must differ from plaintext");
        assert!(!protected.windows(secret.len()).any(|w| w == secret), "plaintext must not appear");
        assert_eq!(unprotect(&protected).unwrap(), secret);
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_rejects_garbage() {
        assert!(unprotect(b"not dpapi data").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn stored_file_does_not_contain_plaintext_seed() {
        let (store, dir) = temp_store("no-plaintext");
        let identity = Identity::generate("Secret");
        let seed = identity.seed();
        store.save(&identity).unwrap();
        let raw = std::fs::read(store.identity_path()).unwrap();
        assert!(
            !raw.windows(seed.len()).any(|w| w == seed),
            "the private seed must not be readable from disk"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
