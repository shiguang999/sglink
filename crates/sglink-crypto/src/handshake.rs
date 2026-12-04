// SPDX-License-Identifier: AGPL-3.0-or-later
//! 握手：临时 X25519 ECDH，密钥由长期 Ed25519 身份签名绑定。
//!
//! # 为什么需要签名绑定
//!
//! 裸 ECDH 无法防 MITM：攻击者可以与两侧各做一次 ECDH。绑定长期身份后，
//! 攻击者必须伪造一方的 Ed25519 签名才能插入中间——而双方已通过配对交换过
//! 对方的长期公钥（见 `sglink-identity`），伪造不可行。
//!
//! # 为什么用临时密钥
//!
//! 提供**前向保密**：即使长期身份私钥日后泄露，历史会话的密钥也无法重算，
//! 因为 ECDH 用的是用完即弃的临时私钥。

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::{KDF_INFO, KEX_DOMAIN, KEY_LEN, SessionKeys};

/// 握手错误。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum HandshakeError {
    /// 对端声明的设备 ID 与本端预期的对端不一致。
    #[error("handshake is for a different peer")]
    WrongPeer,
    /// 长期身份签名验证失败：可能被 MITM 或被篡改。
    #[error("handshake signature is invalid")]
    BadSignature,
    /// 对端公钥格式非法。
    #[error("handshake key material is malformed")]
    Malformed,
    /// 双方算出的共享密钥为空（低阶点攻击）。
    #[error("handshake produced a degenerate shared secret")]
    DegenerateSecret,
}

/// 握手中传输的一条 `kex` 消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KexMessage {
    /// 发送方的临时 X25519 公钥（32 字节）。
    pub ephemeral: [u8; 32],
    /// 发送方的长期设备 ID（Ed25519 公钥，32 字节）。
    pub device_id: [u8; 32],
    /// 对端设备 ID 被签入签名，防止签名被移植到另一条会话。
    pub peer_id: [u8; 32],
    /// 对 `KEX_DOMAIN || ephemeral || device_id || peer_id` 的 Ed25519 签名。
    pub signature: [u8; 64],
}

impl KexMessage {
    /// 待签名字节：域分隔 + 临时公钥 + 本端 ID + 对端 ID。
    ///
    /// 把双方 ID 都签进去，攻击者就无法把 A 的签名重放到 B 的会话上。
    pub fn signing_bytes(ephemeral: &[u8; 32], device_id: &[u8; 32], peer_id: &[u8; 32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(KEX_DOMAIN.len() + 96);
        out.extend_from_slice(KEX_DOMAIN);
        out.extend_from_slice(ephemeral);
        out.extend_from_slice(device_id);
        out.extend_from_slice(peer_id);
        out
    }

    /// 构造本端消息。
    pub fn new(
        identity: &SigningKey,
        ephemeral: &StaticSecret,
        peer_id: [u8; 32],
    ) -> Self {
        let ephemeral_pub = PublicKey::from(ephemeral).to_bytes();
        let device_id = identity.verifying_key().to_bytes();
        let sig = identity.sign(&Self::signing_bytes(&ephemeral_pub, &device_id, &peer_id));
        Self { ephemeral: ephemeral_pub, device_id, peer_id, signature: sig.to_bytes() }
    }

    /// 校验签名与身份。
    ///
    /// `expected_peer` 是本端预期的对端设备 ID；消息里的 `device_id` 必须等于它。
    pub fn verify(&self, expected_peer: [u8; 32]) -> Result<(), HandshakeError> {
        if self.device_id != expected_peer {
            return Err(HandshakeError::WrongPeer);
        }
        let key = VerifyingKey::from_bytes(&self.device_id).map_err(|_| HandshakeError::Malformed)?;
        let sig = Signature::from_bytes(&self.signature);
        key.verify(
            &Self::signing_bytes(&self.ephemeral, &self.device_id, &self.peer_id),
            &sig,
        )
        .map_err(|_| HandshakeError::BadSignature)
    }
}

/// 握手状态机（发起方或响应方）。
///
/// 用法：
/// 1. 调用 [`HandshakeState::new`] 生成本端临时密钥；
/// 2. 用 [`HandshakeState::message`] 发出 `KexMessage`；
/// 3. 收到对端消息后调用 [`HandshakeState::finish`] 得到 [`SessionKeys`]。
pub struct HandshakeState {
    identity: SigningKey,
    ephemeral: StaticSecret,
    peer_id: [u8; 32],
    /// 发起方在密钥派生中排在前面，保证双方算出的密钥顺序一致。
    is_initiator: bool,
}

impl std::fmt::Debug for HandshakeState {
    /// 不打印临时私钥。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandshakeState")
            .field("peer_id", &self.peer_id)
            .field("is_initiator", &self.is_initiator)
            .finish_non_exhaustive()
    }
}

impl HandshakeState {
    /// 新建握手。
    ///
    /// `peer_id` 是**本端预期的对端**设备 ID（来自已配对列表），不是自己的。
    pub fn new(identity: SigningKey, peer_id: [u8; 32], is_initiator: bool) -> Self {
        let mut seed = [0u8; 32];
        rand::fill(&mut seed);
        let ephemeral = StaticSecret::from(seed);
        Self { identity, ephemeral, peer_id, is_initiator }
    }

    /// 本端的设备 ID。
    pub fn local_id(&self) -> [u8; 32] {
        self.identity.verifying_key().to_bytes()
    }

    /// 生成要发给对端的握手消息。
    pub fn message(&self) -> KexMessage {
        KexMessage::new(&self.identity, &self.ephemeral, self.peer_id)
    }

    /// 校验对端消息并派生会话密钥。
    pub fn finish(self, remote: &KexMessage) -> Result<SessionKeys, HandshakeError> {
        remote.verify(self.peer_id)?;
        // 签名里绑定了 peer_id，因此一条签名合法的消息也只对它所声称的对端有效。
        // 这里再核对一次「这条消息是不是发给我的」，把重放攻击挡在密钥派生之前。
        if remote.peer_id != self.local_id() {
            return Err(HandshakeError::WrongPeer);
        }

        let remote_pub = PublicKey::from(remote.ephemeral);
        let shared = self.ephemeral.diffie_hellman(&remote_pub);
        // 全零共享密钥意味着对端用了低阶点，必须拒绝。
        if shared.as_bytes().iter().all(|&b| b == 0) {
            return Err(HandshakeError::DegenerateSecret);
        }

        // 盐必须**双方算出同一份**。若按「本端在前、对端在后」拼接，双方会得到
        // 相反的字节序，派生出的密钥完全不同（这个 bug 会让握手静默失败）。
        // 因此按「发起方在前、响应方在后」排序，与 is_initiator 无关地确定顺序。
        let local_eph = PublicKey::from(&self.ephemeral).to_bytes();
        let local_id = self.local_id();
        let (init_id, init_eph, resp_id, resp_eph) = if self.is_initiator {
            (local_id, local_eph, remote.device_id, remote.ephemeral)
        } else {
            (remote.device_id, remote.ephemeral, local_id, local_eph)
        };
        let mut salt = Vec::with_capacity(128);
        salt.extend_from_slice(&init_id);
        salt.extend_from_slice(&resp_id);
        salt.extend_from_slice(&init_eph);
        salt.extend_from_slice(&resp_eph);

        let hk = Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes());
        let mut okm = Zeroizing::new([0u8; KEY_LEN * 2]);
        hk.expand(KDF_INFO, okm.as_mut()).map_err(|_| HandshakeError::Malformed)?;

        let mut first = [0u8; KEY_LEN];
        let mut second = [0u8; KEY_LEN];
        first.copy_from_slice(&okm[..KEY_LEN]);
        second.copy_from_slice(&okm[KEY_LEN..]);

        // 双方必须对「哪一半是谁发」达成一致。用 is_initiator 而不是本地/远端
        // 公钥比较：公钥比较在实现上容易写反，布尔标志没有歧义。
        Ok(if self.is_initiator {
            SessionKeys::new(first, second)
        } else {
            SessionKeys::new(second, first)
        })
    }
}

/// 从共享密钥直接派生（供测试与确定性场景使用）。
pub fn derive_session_keys(
    shared: &[u8; 32],
    salt: &[u8],
    initiator_sends_first: bool,
) -> SessionKeys {
    let hk = Hkdf::<Sha256>::new(Some(salt), shared);
    let mut okm = Zeroizing::new([0u8; KEY_LEN * 2]);
    hk.expand(KDF_INFO, okm.as_mut()).expect("32*2 bytes is a valid HKDF output length");
    let mut first = [0u8; KEY_LEN];
    let mut second = [0u8; KEY_LEN];
    first.copy_from_slice(&okm[..KEY_LEN]);
    second.copy_from_slice(&okm[KEY_LEN..]);
    if initiator_sends_first {
        SessionKeys::new(first, second)
    } else {
        SessionKeys::new(second, first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    /// 跑一次完整握手，返回双方的密钥。
    fn run_handshake(a_seed: u8, b_seed: u8) -> (SessionKeys, SessionKeys) {
        let a_id = identity(a_seed);
        let b_id = identity(b_seed);
        let a_pub = a_id.verifying_key().to_bytes();
        let b_pub = b_id.verifying_key().to_bytes();

        let alice = HandshakeState::new(a_id, b_pub, true);
        let bob = HandshakeState::new(b_id, a_pub, false);

        let alice_msg = alice.message();
        let bob_msg = bob.message();

        let alice_keys = alice.finish(&bob_msg).unwrap();
        let bob_keys = bob.finish(&alice_msg).unwrap();
        (alice_keys, bob_keys)
    }

    #[test]
    fn both_sides_agree_on_directional_keys() {
        let (a, b) = run_handshake(1, 2);
        // A 的发送密钥 == B 的接收密钥，反之亦然。
        assert_eq!(a.send_key(), b.recv_key());
        assert_eq!(a.recv_key(), b.send_key());
    }

    #[test]
    fn directions_are_independent() {
        let (a, _) = run_handshake(1, 2);
        assert_ne!(a.send_key(), a.recv_key(), "the two directions must differ");
    }

    #[test]
    fn sessions_are_unique_even_for_the_same_peers() {
        // 临时密钥随机，两次握手必须得到不同密钥（前向保密的前提）。
        let (first, _) = run_handshake(1, 2);
        let (second, _) = run_handshake(1, 2);
        assert_ne!(first.send_key(), second.send_key());
    }

    #[test]
    fn wrong_peer_id_is_rejected() {
        let a_id = identity(1);
        let b_id = identity(2);
        let a_pub = a_id.verifying_key().to_bytes();
        // A 以为对端是别人（ID 3），但实际连到 B。
        let wrong_peer = identity(3).verifying_key().to_bytes();
        let alice = HandshakeState::new(a_id, wrong_peer, true);
        let bob = HandshakeState::new(b_id, a_pub, false);
        let bob_msg = bob.message();
        assert_eq!(alice.finish(&bob_msg).unwrap_err(), HandshakeError::WrongPeer);
    }

    #[test]
    fn tampered_ephemeral_key_breaks_signature() {
        let a_id = identity(1);
        let b_id = identity(2);
        let a_pub = a_id.verifying_key().to_bytes();
        let b_pub = b_id.verifying_key().to_bytes();
        let alice = HandshakeState::new(a_id, b_pub, true);
        let bob = HandshakeState::new(b_id, a_pub, false);
        let mut bob_msg = bob.message();
        // 攻击者替换临时公钥（典型的 MITM 手法）。
        bob_msg.ephemeral[0] ^= 0xFF;
        assert_eq!(alice.finish(&bob_msg).unwrap_err(), HandshakeError::BadSignature);
    }

    #[test]
    fn tampered_signature_is_rejected() {
        let a_id = identity(1);
        let b_id = identity(2);
        let a_pub = a_id.verifying_key().to_bytes();
        let b_pub = b_id.verifying_key().to_bytes();
        let alice = HandshakeState::new(a_id, b_pub, true);
        let bob = HandshakeState::new(b_id, a_pub, false);
        let mut bob_msg = bob.message();
        bob_msg.signature[0] ^= 0xFF;
        assert_eq!(alice.finish(&bob_msg).unwrap_err(), HandshakeError::BadSignature);
    }

    #[test]
    fn replayed_signature_for_another_peer_is_rejected() {
        // 攻击者把 A→B 的握手消息重放给 C。签名覆盖的 peer_id 是 B，
        // C 校验「这条消息是否发给我」时必须拒绝。
        let a_id = identity(1);
        let b_pub = identity(2).verifying_key().to_bytes();
        let c_pub = identity(3).verifying_key().to_bytes();

        let for_b = HandshakeState::new(a_id, b_pub, true).message();
        // C 期待的对端是 A，于是它接受 device_id == A；但消息是发给 B 的。
        let c = HandshakeState::new(identity(3), for_b.device_id, false);
        assert_eq!(c.finish(&for_b).unwrap_err(), HandshakeError::WrongPeer);
        assert_eq!(for_b.peer_id, b_pub);
        assert_ne!(for_b.peer_id, c_pub);
    }

    #[test]
    fn signing_bytes_bind_both_identities() {
        let eph = [1u8; 32];
        let a = [2u8; 32];
        let b = [3u8; 32];
        let base = KexMessage::signing_bytes(&eph, &a, &b);
        assert_ne!(base, KexMessage::signing_bytes(&eph, &a, &[4u8; 32]));
        assert_ne!(base, KexMessage::signing_bytes(&eph, &[4u8; 32], &b));
        assert_ne!(base, KexMessage::signing_bytes(&[9u8; 32], &a, &b));
        assert!(base.starts_with(KEX_DOMAIN));
    }

    #[test]
    fn derive_session_keys_is_deterministic() {
        let shared = [42u8; 32];
        let a = derive_session_keys(&shared, b"salt", true);
        let b = derive_session_keys(&shared, b"salt", true);
        assert_eq!(a.send_key(), b.send_key());

        let responder = derive_session_keys(&shared, b"salt", false);
        assert_eq!(a.send_key(), responder.recv_key());
    }

    #[test]
    fn different_salts_give_different_keys() {
        let shared = [42u8; 32];
        let a = derive_session_keys(&shared, b"salt-a", true);
        let b = derive_session_keys(&shared, b"salt-b", true);
        assert_ne!(a.send_key(), b.send_key());
    }
}
