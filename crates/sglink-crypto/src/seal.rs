// SPDX-License-Identifier: AGPL-3.0-or-later
//! 消息加解密：XChaCha20-Poly1305 + 计数器 nonce。
//!
//! # nonce 构造
//!
//! XChaCha20-Poly1305 的 nonce 是 24 字节。这里用 **16 字节固定前缀 + 8 字节
//! 大端计数器**：
//!
//! ```text
//! nonce = prefix(16) || counter_be(8)
//! ```
//!
//! 前缀在会话建立时随机生成，双方各持一个（发送用自己前缀，接收用对端前缀）。
//! 这样即使两个方向用同一把密钥也不会 nonce 冲突——不过我们仍然用两把密钥，
//! 属于纵深防御。
//!
//! **为什么用计数器而不是随机 nonce**：随机 nonce 在 2^32 条消息后有碰撞风险
//! （生日界），而长连接（互联模式常驻）完全可能超过。计数器是确定性唯一的，
//! 只要不重复使用同一计数器即可——这由会话层保证（每方向单调递增）。

use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};

use crate::{KEY_LEN, NONCE_PREFIX_LEN, SessionKeys};

/// 加解密错误。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SealError {
    /// 密文太短，连 tag 都不够。
    #[error("ciphertext is too short")]
    Truncated,
    /// 认证失败：密文被篡改、密钥不对，或 AAD 不匹配。
    #[error("message authentication failed")]
    AuthFailed,
    /// 计数器已耗尽（2^64 条消息，实践中不会发生）。
    #[error("nonce counter exhausted")]
    CounterExhausted,
}

/// 一条加密后的消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedMessage {
    /// 计数器值（接收方据此构造 nonce）。
    pub counter: u64,
    /// 密文（含 16 字节 Poly1305 tag）。
    pub ciphertext: Vec<u8>,
}

/// 发送侧状态：跟踪下一个计数器。
#[derive(Debug)]
pub struct Sealer {
    cipher: XChaCha20Poly1305,
    prefix: [u8; NONCE_PREFIX_LEN],
    counter: u64,
}

impl Sealer {
    /// 用发送密钥与本端 nonce 前缀构造。
    pub fn new(keys: &SessionKeys, prefix: [u8; NONCE_PREFIX_LEN]) -> Self {
        Self {
            cipher: XChaCha20Poly1305::new(keys.send_key().into()),
            prefix,
            counter: 0,
        }
    }

    /// 加密一条消息。
    ///
    /// `aad` 是附加认证数据：不加密但参与认证。用它绑定「这条密文属于哪个通道/
    /// 哪个方向」，防止攻击者把一条合法密文搬到另一个上下文里重放。
    pub fn seal(&mut self, plaintext: &[u8], aad: &[u8]) -> Result<SealedMessage, SealError> {
        let counter = self.counter;
        self.counter = self.counter.checked_add(1).ok_or(SealError::CounterExhausted)?;
        let nonce = build_nonce(&self.prefix, counter);
        let ciphertext = self
            .cipher
            .encrypt(&nonce, Payload { msg: plaintext, aad })
            .map_err(|_| SealError::AuthFailed)?;
        Ok(SealedMessage { counter, ciphertext })
    }

    /// 已用掉的计数器数量。
    pub fn sent(&self) -> u64 {
        self.counter
    }
}

/// 接收侧状态。
#[derive(Debug)]
pub struct Opener {
    cipher: XChaCha20Poly1305,
    prefix: [u8; NONCE_PREFIX_LEN],
}

impl Opener {
    /// 用接收密钥与**对端**的 nonce 前缀构造。
    pub fn new(keys: &SessionKeys, peer_prefix: [u8; NONCE_PREFIX_LEN]) -> Self {
        Self {
            cipher: XChaCha20Poly1305::new(keys.recv_key().into()),
            prefix: peer_prefix,
        }
    }

    /// 解密一条消息。`counter` 来自对端声明的 [`SealedMessage::counter`]。
    pub fn open(
        &self,
        counter: u64,
        ciphertext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, SealError> {
        if ciphertext.len() < 16 {
            return Err(SealError::Truncated);
        }
        let nonce = build_nonce(&self.prefix, counter);
        self.cipher
            .decrypt(&nonce, Payload { msg: ciphertext, aad })
            .map_err(|_| SealError::AuthFailed)
    }
}

/// 无状态加解密（供测试与一次性消息使用）。
pub fn seal(
    keys: &SessionKeys,
    prefix: &[u8; NONCE_PREFIX_LEN],
    counter: u64,
    plaintext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, SealError> {
    let cipher = XChaCha20Poly1305::new(keys.send_key().into());
    let nonce = build_nonce(prefix, counter);
    cipher
        .encrypt(&nonce, Payload { msg: plaintext, aad })
        .map_err(|_| SealError::AuthFailed)
}

/// 无状态解密。
pub fn open(
    keys: &SessionKeys,
    prefix: &[u8; NONCE_PREFIX_LEN],
    counter: u64,
    ciphertext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, SealError> {
    if ciphertext.len() < 16 {
        return Err(SealError::Truncated);
    }
    let cipher = XChaCha20Poly1305::new(keys.recv_key().into());
    let nonce = build_nonce(prefix, counter);
    cipher
        .decrypt(&nonce, Payload { msg: ciphertext, aad })
        .map_err(|_| SealError::AuthFailed)
}

/// 构造 24 字节 nonce。
fn build_nonce(prefix: &[u8; NONCE_PREFIX_LEN], counter: u64) -> XNonce {
    let mut nonce = [0u8; 24];
    nonce[..NONCE_PREFIX_LEN].copy_from_slice(prefix);
    nonce[NONCE_PREFIX_LEN..].copy_from_slice(&counter.to_be_bytes());
    XNonce::from(nonce)
}

/// 密钥长度常量校验（编译期保证与 `chacha20poly1305` 期望一致）。
const _: () = assert!(KEY_LEN == 32);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SessionKeys;

    fn keys() -> SessionKeys {
        SessionKeys::new([0x11u8; KEY_LEN], [0x22u8; KEY_LEN])
    }

    const PREFIX_A: [u8; NONCE_PREFIX_LEN] = [0xA1; NONCE_PREFIX_LEN];
    const PREFIX_B: [u8; NONCE_PREFIX_LEN] = [0xB2; NONCE_PREFIX_LEN];

    #[test]
    fn round_trip_between_peers() {
        let a = keys();
        let b = a.clone().swapped();
        let mut sealer = Sealer::new(&a, PREFIX_A);
        let opener = Opener::new(&b, PREFIX_A);

        let sealed = sealer.seal(b"hello sglink", b"chan-1").unwrap();
        let opened = opener.open(sealed.counter, &sealed.ciphertext, b"chan-1").unwrap();
        assert_eq!(opened, b"hello sglink");
    }

    #[test]
    fn counter_increments_per_message() {
        let a = keys();
        let mut sealer = Sealer::new(&a, PREFIX_A);
        let first = sealer.seal(b"one", b"").unwrap();
        let second = sealer.seal(b"two", b"").unwrap();
        assert_eq!(first.counter, 0);
        assert_eq!(second.counter, 1);
        assert_eq!(sealer.sent(), 2);
        // 不同计数器 ⇒ 不同 nonce ⇒ 相同明文也得到不同密文。
        assert_ne!(first.ciphertext, second.ciphertext);
    }

    #[test]
    fn tampered_ciphertext_is_rejected() {
        let a = keys();
        let b = a.clone().swapped();
        let mut sealer = Sealer::new(&a, PREFIX_A);
        let opener = Opener::new(&b, PREFIX_A);
        let mut sealed = sealer.seal(b"secret", b"").unwrap();
        sealed.ciphertext[0] ^= 0xFF;
        assert_eq!(opener.open(sealed.counter, &sealed.ciphertext, b""), Err(SealError::AuthFailed));
    }

    #[test]
    fn wrong_aad_is_rejected() {
        let a = keys();
        let b = a.clone().swapped();
        let mut sealer = Sealer::new(&a, PREFIX_A);
        let opener = Opener::new(&b, PREFIX_A);
        let sealed = sealer.seal(b"payload", b"channel-screen").unwrap();
        assert_eq!(
            opener.open(sealed.counter, &sealed.ciphertext, b"channel-input"),
            Err(SealError::AuthFailed),
            "a ciphertext must not be replayable into another channel"
        );
    }

    #[test]
    fn wrong_counter_is_rejected() {
        let a = keys();
        let b = a.clone().swapped();
        let mut sealer = Sealer::new(&a, PREFIX_A);
        let opener = Opener::new(&b, PREFIX_A);
        let sealed = sealer.seal(b"x", b"").unwrap();
        assert_eq!(opener.open(sealed.counter + 1, &sealed.ciphertext, b""), Err(SealError::AuthFailed));
    }

    #[test]
    fn wrong_key_is_rejected() {
        let a = keys();
        let other = SessionKeys::new([0x99u8; KEY_LEN], [0x88u8; KEY_LEN]);
        let mut sealer = Sealer::new(&a, PREFIX_A);
        let opener = Opener::new(&other, PREFIX_A);
        let sealed = sealer.seal(b"x", b"").unwrap();
        assert_eq!(opener.open(sealed.counter, &sealed.ciphertext, b""), Err(SealError::AuthFailed));
    }

    #[test]
    fn truncated_ciphertext_is_rejected_before_decrypt() {
        let a = keys();
        let b = a.clone().swapped();
        let opener = Opener::new(&b, PREFIX_A);
        assert_eq!(opener.open(0, &[0u8; 10], b""), Err(SealError::Truncated));
    }

    #[test]
    fn empty_plaintext_round_trips() {
        let a = keys();
        let b = a.clone().swapped();
        let mut sealer = Sealer::new(&a, PREFIX_A);
        let opener = Opener::new(&b, PREFIX_A);
        let sealed = sealer.seal(b"", b"").unwrap();
        assert_eq!(opener.open(sealed.counter, &sealed.ciphertext, b"").unwrap(), b"");
    }

    #[test]
    fn large_payload_round_trips() {
        let a = keys();
        let b = a.clone().swapped();
        let mut sealer = Sealer::new(&a, PREFIX_A);
        let opener = Opener::new(&b, PREFIX_A);
        let payload = vec![0x5Au8; 1 << 20];
        let sealed = sealer.seal(&payload, b"media").unwrap();
        assert_eq!(opener.open(sealed.counter, &sealed.ciphertext, b"media").unwrap(), payload);
    }

    #[test]
    fn different_prefixes_give_different_ciphertexts() {
        let a = keys();
        let first = seal(&a, &PREFIX_A, 0, b"same", b"").unwrap();
        let second = seal(&a, &PREFIX_B, 0, b"same", b"").unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn stateless_helpers_agree_with_stateful_ones() {
        let a = keys();
        let b = a.clone().swapped();
        let mut sealer = Sealer::new(&a, PREFIX_A);
        let sealed = sealer.seal(b"payload", b"aad").unwrap();
        let opener = Opener::new(&b, PREFIX_A);
        let via_helper = open(&b, &PREFIX_A, sealed.counter, &sealed.ciphertext, b"aad").unwrap();
        assert_eq!(via_helper, opener.open(sealed.counter, &sealed.ciphertext, b"aad").unwrap());
    }

    #[test]
    fn nonce_layout_is_prefix_then_big_endian_counter() {
        let nonce = build_nonce(&PREFIX_A, 0x0102_0304_0506_0708);
        let raw: [u8; 24] = *nonce.as_ref();
        assert_eq!(&raw[..16], &PREFIX_A);
        assert_eq!(&raw[16..], &[1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn counter_exhaustion_is_reported() {
        let a = keys();
        let mut sealer = Sealer::new(&a, PREFIX_A);
        // 计数器停在 MAX-2：还能成功用掉 MAX-2 与 MAX-1 两个值，
        // 之后再取号就溢出（用掉 MAX 会让下一个计数器无法表示）。
        sealer.counter = u64::MAX - 2;
        assert!(sealer.seal(b"x", b"").is_ok());
        assert!(sealer.seal(b"y", b"").is_ok());
        assert_eq!(sealer.seal(b"z", b""), Err(SealError::CounterExhausted));
    }
}
