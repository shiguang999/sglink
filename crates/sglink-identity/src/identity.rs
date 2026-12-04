// SPDX-License-Identifier: AGPL-3.0-or-later
//! 设备身份：Ed25519 长期密钥 + 设备 ID。

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

/// 设备 ID：32 字节，即 Ed25519 公钥。
///
/// 直接用上游 `nectarlink_protocol::DeviceId` 的 z-base-32 编码规则：52 字符、
/// 小写、人类可读。复用它而不是自造格式，是为了让两套系统的 ID 在视觉与解析上
/// 一致，减少用户困惑。
pub use nectarlink_protocol::DeviceId;

/// 从 Ed25519 公钥字节构造设备 ID。
fn device_id_from_key(key: &VerifyingKey) -> DeviceId {
    nectarlink_protocol::DeviceId(key.to_bytes())
}

/// 身份错误。
#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    /// 私钥字节长度不对。
    #[error("private key must be 32 bytes, got {0}")]
    BadKeyLength(usize),
    /// 公钥/签名格式非法。
    #[error("malformed key material")]
    Malformed,
    /// 签名验证失败。
    #[error("signature verification failed")]
    BadSignature,
}

/// 一台设备的长期身份。
///
/// 内部持有签名私钥。**没有 `Clone`**：身份应只有一份，复制会让密钥生命周期
/// 变得难以推理（尤其涉及零化时）。
pub struct Identity {
    signing: SigningKey,
    device_id: DeviceId,
    name: String,
}

impl std::fmt::Debug for Identity {
    /// 不打印私钥。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("device_id", &self.device_id)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Identity {
    /// 生成一个全新的身份。
    pub fn generate(name: impl Into<String>) -> Self {
        let mut seed = [0u8; 32];
        rand::fill(&mut seed);
        let signing = SigningKey::from_bytes(&seed);
        let device_id = device_id_from_key(&signing.verifying_key());
        Self { signing, device_id, name: name.into() }
    }

    /// 从已有的 32 字节私钥种子恢复。
    pub fn from_seed(seed: &[u8], name: impl Into<String>) -> Result<Self, IdentityError> {
        let bytes: [u8; 32] = seed.try_into().map_err(|_| IdentityError::BadKeyLength(seed.len()))?;
        let signing = SigningKey::from_bytes(&bytes);
        let device_id = device_id_from_key(&signing.verifying_key());
        Ok(Self { signing, device_id, name: name.into() })
    }

    /// 设备 ID。
    pub fn device_id(&self) -> DeviceId {
        self.device_id
    }

    /// 设备显示名。
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 改名。
    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    /// 公钥。
    pub fn verifying_key(&self) -> VerifyingKey {
        self.signing.verifying_key()
    }

    /// 私钥种子（32 字节）。**仅供存储层使用**，调用方必须尽快清零。
    pub(crate) fn seed(&self) -> [u8; 32] {
        self.signing.to_bytes()
    }

    /// 用身份私钥签名。
    pub fn sign(&self, message: &[u8]) -> Signature {
        self.signing.sign(message)
    }

    /// 为另一个模块构造签名密钥的克隆（用于握手等需要持有 `SigningKey` 的场景）。
    ///
    /// 返回 `SigningKey` 而非引用，是因为握手状态机会被移动进异步任务。
    pub fn signing_key(&self) -> SigningKey {
        self.signing.clone()
    }

    /// 验证某个公钥对消息的签名。
    pub fn verify(
        public: &VerifyingKey,
        message: &[u8],
        signature: &Signature,
    ) -> Result<(), IdentityError> {
        public.verify_strict(message, signature).map_err(|_| IdentityError::BadSignature)
    }

    /// 从设备 ID 还原公钥。
    pub fn public_from_id(id: DeviceId) -> Result<VerifyingKey, IdentityError> {
        VerifyingKey::from_bytes(id.as_bytes()).map_err(|_| IdentityError::Malformed)
    }
}

/// 可序列化的身份表示（供存储层落盘）。
///
/// 单独定义而不是给 `Identity` 加 `Serialize`：序列化私钥是危险操作，让它需要
/// **显式**经过这个类型，读代码时一眼能看见「这里在碰私钥」。
#[derive(Serialize, Deserialize)]
pub(crate) struct StoredIdentity {
    /// 私钥种子（明文或已被 DPAPI 加密，由存储层决定）。
    pub seed: Vec<u8>,
    pub name: String,
}

impl StoredIdentity {
    pub fn from_identity(identity: &Identity) -> Self {
        Self { seed: identity.seed().to_vec(), name: identity.name().to_owned() }
    }

    pub fn into_identity(self) -> Result<Identity, IdentityError> {
        Identity::from_seed(&self.seed, self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_identity_is_self_consistent() {
        let identity = Identity::generate("Test PC");
        let id = identity.device_id();
        assert_eq!(id.as_bytes(), &identity.verifying_key().to_bytes());
        // 设备 ID 的字符串形式是 52 字符的 z-base-32。
        assert_eq!(id.to_string().len(), 52);
    }

    #[test]
    fn sign_and_verify_round_trip() {
        let identity = Identity::generate("A");
        let msg = b"sglink device hello";
        let sig = identity.sign(msg);
        assert!(Identity::verify(&identity.verifying_key(), msg, &sig).is_ok());
    }

    #[test]
    fn tampered_message_fails_verification() {
        let identity = Identity::generate("A");
        let sig = identity.sign(b"original");
        assert!(Identity::verify(&identity.verifying_key(), b"tampered", &sig).is_err());
    }

    #[test]
    fn another_identity_cannot_forge() {
        let a = Identity::generate("A");
        let b = Identity::generate("B");
        let sig = a.sign(b"payload");
        assert!(Identity::verify(&b.verifying_key(), b"payload", &sig).is_err());
    }

    #[test]
    fn restore_from_seed_preserves_device_id() {
        let original = Identity::generate("PC");
        let seed = original.seed();
        let restored = Identity::from_seed(&seed, "PC").unwrap();
        assert_eq!(restored.device_id(), original.device_id());
    }

    #[test]
    fn bad_seed_length_is_rejected() {
        assert!(matches!(
            Identity::from_seed(&[1u8; 16], "x"),
            Err(IdentityError::BadKeyLength(16))
        ));
    }

    #[test]
    fn two_generated_identities_differ() {
        let a = Identity::generate("A");
        let b = Identity::generate("B");
        assert_ne!(a.device_id(), b.device_id());
    }

    #[test]
    fn public_key_round_trips_through_device_id() {
        let identity = Identity::generate("A");
        let id = identity.device_id();
        let public = Identity::public_from_id(id).unwrap();
        assert_eq!(public.to_bytes(), identity.verifying_key().to_bytes());
    }

    #[test]
    fn debug_never_prints_secret() {
        let identity = Identity::generate("Secret PC");
        let text = format!("{identity:?}");
        assert!(text.contains("Secret PC"));
        let seed_hex: String = identity.seed().iter().map(|b| format!("{b:02x}")).collect();
        assert!(!text.contains(&seed_hex));
    }

    #[test]
    fn name_can_change_without_changing_identity() {
        let mut identity = Identity::generate("Old Name");
        let id = identity.device_id();
        identity.set_name("New Name");
        assert_eq!(identity.name(), "New Name");
        assert_eq!(identity.device_id(), id);
    }

    #[test]
    fn stored_identity_round_trips() {
        let identity = Identity::generate("Stored");
        let stored = StoredIdentity::from_identity(&identity);
        let back = stored.into_identity().unwrap();
        assert_eq!(back.device_id(), identity.device_id());
        assert_eq!(back.name(), identity.name());
    }
}
