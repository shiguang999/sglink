// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 设备身份、配对记录与信任库。
//!
//! 设备由一对 Ed25519 密钥标识。`DeviceId` 是由公钥（BLAKE3）派生的
//! 短显示/索引 ID，不是安全边界：认证始终使用
//! 完整公钥。
//!
//! 密钥材料只存在于设备上（操作系统安全存储的集成是
//! 平台相关的；本 crate 定义可移植的模型）。
//!
//! 连接码挑战-响应认证位于 [`auth`]（也在 crate 根
//! 重新导出）。

pub mod auth;

pub use auth::{
    AUTH_PROTOCOL_VERSION, AuthChallenge, AuthError, AuthResponse, CONNECTION_CODE_ALPHABET,
    CONNECTION_CODE_LEN, ClientAuthState, NONCE_LEN, PROOF_LEN, ServerAuthState, answer_challenge,
    constant_time_eq, is_valid_connection_code, normalize_connection_code, random_connection_code,
    verify_challenge, verify_response,
};

use std::collections::HashMap;
use std::fmt;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroize;

/// 短设备 ID 的长度。
pub const DEVICE_ID_LEN: usize = 16;

/// 身份操作的错误。
#[derive(Debug, Error)]
pub enum IdentityError {
    /// 编码后的密钥材料无效。
    #[error("invalid device key material")]
    InvalidKey,
    /// 签名验证失败。
    #[error("signature verification failed")]
    BadSignature,
    /// 在信任库中未找到该对端。
    #[error("unknown peer device")]
    UnknownPeer,
}

/// 展示给用户的短设备标识（BLAKE3(public key)[..16]）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DeviceId([u8; DEVICE_ID_LEN]);

impl DeviceId {
    /// 从公钥派生 ID。
    pub fn from_public_key(key: &VerifyingKey) -> Self {
        let digest = blake3::hash(key.as_bytes());
        let mut id = [0u8; DEVICE_ID_LEN];
        id.copy_from_slice(&digest.as_bytes()[..DEVICE_ID_LEN]);
        Self(id)
    }

    /// 从原始公钥字节派生 ID。
    pub fn from_public_key_bytes(key: &[u8; 32]) -> Result<Self, IdentityError> {
        let vk = VerifyingKey::from_bytes(key).map_err(|_| IdentityError::InvalidKey)?;
        Ok(Self::from_public_key(&vk))
    }

    /// 原始字节。
    pub fn as_bytes(&self) -> &[u8; DEVICE_ID_LEN] {
        &self.0
    }

    /// 小写十六进制形式（用于日志、地址簿、票据）。
    pub fn to_hex(&self) -> String {
        data_encoding::HEXLOWER.encode(&self.0)
    }

    /// 解析 32 个小写十六进制字符的设备 ID。
    pub fn from_hex(text: &str) -> Result<Self, IdentityError> {
        let bytes = data_encoding::HEXLOWER_PERMISSIVE
            .decode(text.as_bytes())
            .map_err(|_| IdentityError::InvalidKey)?;
        let id: [u8; DEVICE_ID_LEN] = bytes.try_into().map_err(|_| IdentityError::InvalidKey)?;
        Ok(Self(id))
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId({})", self.to_hex())
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// 设备的 Ed25519 密钥对。seed 在 Drop 时清零。
pub struct DeviceKey {
    seed: [u8; 32],
    signing: SigningKey,
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceKey")
            .field("device_id", &self.device_id())
            .finish_non_exhaustive()
    }
}

impl Drop for DeviceKey {
    fn drop(&mut self) {
        self.seed.zeroize();
    }
}

impl DeviceKey {
    /// 生成新的随机设备密钥。
    pub fn generate() -> Self {
        let mut seed = [0u8; 32];
        rand::rng().fill_bytes(&mut seed);
        Self::from_seed(seed)
    }

    /// 由 32 字节 seed 重建密钥（例如从安全存储加载）。
    pub fn from_seed(seed: [u8; 32]) -> Self {
        let signing = SigningKey::from_bytes(&seed);
        Self { seed, signing }
    }

    /// 当前 seed（用于持久化到操作系统安全存储）。
    ///
    /// 调用方不得记录或传输它。
    pub fn seed(&self) -> [u8; 32] {
        self.seed
    }

    /// 公钥字节。
    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    /// 短设备 ID。
    pub fn device_id(&self) -> DeviceId {
        DeviceId::from_public_key(&self.signing.verifying_key())
    }

    /// 对消息签名。
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.signing.sign(message).to_bytes()
    }
}

/// 验证由 `public_key` 对 `message` 所做的签名。
pub fn verify(
    public_key: &[u8; 32],
    message: &[u8],
    signature: &[u8; 64],
) -> Result<(), IdentityError> {
    let key = VerifyingKey::from_bytes(public_key).map_err(|_| IdentityError::InvalidKey)?;
    let sig = Signature::from_bytes(signature);
    key.verify_strict(message, &sig)
        .map_err(|_| IdentityError::BadSignature)
}

/// 授予已配对对端的每项能力权限（默认：保守）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerPermissions {
    /// 对端可发起远程会话（仍需会话审批）。
    pub allow_remote: bool,
    /// 对端可在远程会话中查看屏幕。
    pub allow_screen: bool,
    /// 对端可在远程会话中注入输入。
    pub allow_input: bool,
    /// 对端可使用 interconnect 文件传输。
    pub allow_files: bool,
    /// 对端可同步剪贴板。
    pub allow_clipboard: bool,
    /// 对端可转发通知。
    pub allow_notifications: bool,
}

/// 持久化在信任库中的已配对设备记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingRecord {
    /// 对端短 ID。
    pub peer: DeviceId,
    /// 对端长期公钥。
    pub public_key: [u8; 32],
    /// 用户可见名称（可选）。
    pub display_name: String,
    /// 配对确认时的 Unix 秒。
    pub paired_at: u64,
    /// 已授予的权限。
    pub permissions: PeerPermissions,
}

impl PairingRecord {
    /// 为对端公钥创建记录，使用保守默认值。
    pub fn new(public_key: [u8; 32], display_name: impl Into<String>, paired_at: u64) -> Self {
        Self {
            peer: DeviceId::from_public_key(
                &VerifyingKey::from_bytes(&public_key).expect("valid public key"),
            ),
            public_key,
            display_name: display_name.into(),
            paired_at,
            permissions: PeerPermissions::default(),
        }
    }
}

/// 信任库抽象（默认内存实现；平台存储负责持久化）。
pub trait TrustStore {
    /// 插入或替换配对记录。
    fn upsert(&mut self, record: PairingRecord);
    /// 删除记录。
    fn remove(&mut self, peer: &DeviceId) -> Option<PairingRecord>;
    /// 查找对端。
    fn get(&self, peer: &DeviceId) -> Result<&PairingRecord, IdentityError>;
    /// 所有已配对的对端。
    fn list(&self) -> Vec<&PairingRecord>;
}

/// 简单的内存信任库（测试、可移植模式、首次启动）。
#[derive(Debug, Default)]
pub struct MemoryTrustStore {
    peers: HashMap<DeviceId, PairingRecord>,
}

impl TrustStore for MemoryTrustStore {
    fn upsert(&mut self, record: PairingRecord) {
        self.peers.insert(record.peer, record);
    }

    fn remove(&mut self, peer: &DeviceId) -> Option<PairingRecord> {
        self.peers.remove(peer)
    }

    fn get(&self, peer: &DeviceId) -> Result<&PairingRecord, IdentityError> {
        self.peers.get(peer).ok_or(IdentityError::UnknownPeer)
    }

    fn list(&self) -> Vec<&PairingRecord> {
        self.peers.values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_is_stable_and_key_dependent() {
        let a = DeviceKey::from_seed([7u8; 32]);
        let b = DeviceKey::from_seed([7u8; 32]);
        let c = DeviceKey::from_seed([8u8; 32]);
        assert_eq!(a.device_id(), b.device_id());
        assert_ne!(a.device_id(), c.device_id());
        assert_eq!(a.device_id().to_hex().len(), DEVICE_ID_LEN * 2);
    }

    #[test]
    fn signature_roundtrip_and_rejection() {
        let key = DeviceKey::generate();
        let msg = b"sg-link hello";
        let sig = key.sign(msg);
        verify(&key.public_key_bytes(), msg, &sig).expect("valid signature");
        assert!(verify(&key.public_key_bytes(), b"other", &sig).is_err());
        let other = DeviceKey::generate();
        assert!(verify(&other.public_key_bytes(), msg, &sig).is_err());
    }

    #[test]
    fn trust_store_roundtrip() {
        let peer = DeviceKey::generate();
        let mut store = MemoryTrustStore::default();
        let rec = PairingRecord {
            peer: peer.device_id(),
            public_key: peer.public_key_bytes(),
            display_name: "phone".into(),
            paired_at: 1,
            permissions: PeerPermissions::default(),
        };
        store.upsert(rec.clone());
        assert_eq!(store.get(&peer.device_id()).unwrap(), &rec);
        assert_eq!(store.list().len(), 1);
        store.remove(&peer.device_id()).expect("removed");
        assert!(store.get(&peer.device_id()).is_err());
    }
}
