// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 会话加密层（PRD FR-6.4、NFR-6）。
//!
//! # 设计
//!
//! 目标是**端到端加密，中继零知识**：中继只转发密文块，无法解密也无法伪造。
//!
//! 握手用临时 X25519 ECDH，密钥由双方长期 Ed25519 身份签名绑定（防 MITM）；
//! 派生出的两个方向各有一把独立密钥，计数器作为 nonce，配合滑动窗口防重放。
//!
//! ```text
//! 主控 C                                        被控 H
//!   |  ephemeral X25519 (c_eph)                    |
//!   |  签名 = Ed25519_C("sglink-kex-v0"||c_eph||H) |
//!   |--------------------------------------------->|
//!   |                     ephemeral X25519 (h_eph) |
//!   |  签名 = Ed25519_H("sglink-kex-v0"||h_eph||C) |
//!   |<---------------------------------------------|
//!   |  shared = X25519(c_eph_priv, h_eph_pub)      |
//!   |  k_c2h, k_h2c = HKDF-SHA256(shared, salt, info) |
//! ```
//!
//! # 为什么不用 TLS
//!
//! iroh 已提供 TLS 1.3 的传输加密，但它终止于端点——中继可见明文（中继是
//! QUIC 连接的一端）。PRD 要求「中继不可解密」，因此必须有**应用层**加密，
//! 与传输层加密叠加。这不是冗余：两层解决不同威胁（传输层防链路窃听，
//! 应用层防中继与信令服务）。

pub mod handshake;
pub mod keys;
pub mod replay;
pub mod seal;

pub use handshake::{HandshakeError, HandshakeState, KexMessage, derive_session_keys};
pub use keys::SessionKeys;
pub use replay::{ReplayError, ReplayWindow};
pub use seal::{SealError, SealedMessage, open, seal};

/// HKDF 的 info 前缀：把本协议的密钥派生与任何其它用途隔开。
pub(crate) const KDF_INFO: &[u8] = b"sglink-session-v0";

/// 握手签名的域分隔前缀。
pub(crate) const KEX_DOMAIN: &[u8] = b"sglink-kex-v0";

/// 单向密钥长度（XChaCha20-Poly1305 密钥 32 字节）。
pub const KEY_LEN: usize = 32;

/// 每个方向的 nonce 前缀长度。XChaCha20 的 24 字节 nonce = 16 字节随机前缀
/// + 8 字节计数器，见 [`seal`]。
pub const NONCE_PREFIX_LEN: usize = 16;
