// SPDX-License-Identifier: AGPL-3.0-or-later
//! 会话密钥：两个方向各一把。

use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::KEY_LEN;

/// 一条会话的双向密钥。
///
/// 两个方向**必须**用不同密钥：否则同一计数器在两个方向复用 nonce，会直接
/// 破坏 XChaCha20-Poly1305 的机密性。这是最容易被写错的点，因此这里用类型
/// 区分方向，而不是让调用方自己记「哪个是发送」。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SessionKeys {
    /// 本端 → 对端的密钥。
    c2s: [u8; KEY_LEN],
    /// 对端 → 本端的密钥。
    s2c: [u8; KEY_LEN],
}

impl SessionKeys {
    /// 从两个方向的密钥字节构造。
    pub fn new(c2s: [u8; KEY_LEN], s2c: [u8; KEY_LEN]) -> Self {
        Self { c2s, s2c }
    }

    /// 本端发送用的密钥。
    pub(crate) fn send_key(&self) -> &[u8; KEY_LEN] {
        &self.c2s
    }

    /// 本端接收用的密钥。
    pub(crate) fn recv_key(&self) -> &[u8; KEY_LEN] {
        &self.s2c
    }

    /// 交换收发方向。用于从「发起方视角」转成「响应方视角」。
    pub fn swapped(self) -> Self {
        Self { c2s: self.s2c, s2c: self.c2s }
    }
}

impl std::fmt::Debug for SessionKeys {
    /// 绝不打印密钥内容——日志泄露密钥是最常见的真实事故。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionKeys(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapped_exchanges_directions() {
        let a = SessionKeys::new([1u8; KEY_LEN], [2u8; KEY_LEN]);
        let b = a.clone().swapped();
        assert_eq!(a.send_key(), b.recv_key());
        assert_eq!(a.recv_key(), b.send_key());
    }

    #[test]
    fn swap_is_its_own_inverse() {
        let a = SessionKeys::new([7u8; KEY_LEN], [9u8; KEY_LEN]);
        let back = a.clone().swapped().swapped();
        assert_eq!(a.send_key(), back.send_key());
        assert_eq!(a.recv_key(), back.recv_key());
    }

    #[test]
    fn debug_never_leaks_key_material() {
        let keys = SessionKeys::new([0xABu8; KEY_LEN], [0xCDu8; KEY_LEN]);
        let text = format!("{keys:?}");
        assert!(text.contains("redacted"));
        assert!(!text.contains("ab"), "must not print key bytes: {text}");
        assert!(!text.contains("cd"), "must not print key bytes: {text}");
    }

    #[test]
    fn directions_differ_for_fresh_keys() {
        // 两个方向若相同，nonce 会在两个方向复用——必须能检测出这种误用。
        let same = SessionKeys::new([5u8; KEY_LEN], [5u8; KEY_LEN]);
        assert_eq!(same.send_key(), same.recv_key());
        let proper = SessionKeys::new([5u8; KEY_LEN], [6u8; KEY_LEN]);
        assert_ne!(proper.send_key(), proper.recv_key());
    }
}
