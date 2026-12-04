// SPDX-License-Identifier: AGPL-3.0-or-later
//! 远程模式的一次性授权票据（PRD FR-6.1/6.2、AC-5）。
//!
//! **威胁模型**：主控端不可信。它能拿到票据字节，但**不能伪造也不能修改**——
//! 否则它可以把「只看」改成「可控」、把「10 分钟」改成「永久」、把「1 号屏」
//! 改成「全部屏幕」。
//!
//! **对策**：票据是被控端用长期身份私钥签名的自包含凭证。主控端只负责回传，
//! 每次使用前由被控端重新验签。签名覆盖**规范化编码**（见 [`RemoteTicket::signing_bytes`]），
//! 而不是 CBOR 字节——CBOR 允许 map 键顺序变化，直接签序列化结果会留下篡改空间。
//!
//! **与上游的关系**：上游没有票据概念（它靠 iroh 的 TLS 身份 + 已配对列表授权）。
//! SgLink 的远程模式需要「同一对已配对设备之间、按次授权」，因此自建这一层。

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::messages::RemoteScope;

/// 票据有效期上限：24 小时。超过此值的请求被拒绝（不是截断——静默截断会让
/// 用户以为自己拿到的是 7 天授权）。
pub const MAX_TTL_SECS: u32 = 24 * 60 * 60;

/// 票据签名的域分隔前缀。防止票据签名被复用到其它签名场景。
const TICKET_DOMAIN: &[u8] = b"sglink-remote-ticket-v0";

/// 票据错误。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TicketError {
    #[error("ticket has expired")]
    Expired,
    #[error("ticket is not valid yet")]
    NotYetValid,
    #[error("ticket signature is invalid")]
    BadSignature,
    #[error("ticket was issued for a different peer")]
    WrongPeer,
    #[error("ticket was issued for a different device")]
    WrongDevice,
    #[error("ticket scope {0:?} is not sufficient")]
    InsufficientScope(RemoteScope),
    #[error("ticket requests {0} seconds, above the {MAX_TTL_SECS} second limit")]
    TtlTooLong(u32),
    #[error("ticket is malformed: {0}")]
    Malformed(String),
}

/// 票据授权的具体范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketScope {
    /// 只看 / 可控。
    pub scope: RemoteScope,
    /// 允许控制的显示器序号；`None` 表示主屏。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<u8>,
}

impl TicketScope {
    /// 本范围是否覆盖 `requested`。
    ///
    /// 可控覆盖只看；指定屏只覆盖同一屏；主屏（`None`）不覆盖其它屏。
    pub fn covers(&self, requested: TicketScope) -> bool {
        let scope_ok = match (self.scope, requested.scope) {
            (RemoteScope::Control, _) => true,
            (RemoteScope::View, RemoteScope::View) => true,
            (RemoteScope::View, RemoteScope::Control) => false,
        };
        scope_ok && self.display == requested.display
    }
}

/// 一张远程控制票据。
///
/// 自包含：验签只需要被控端的长期公钥，不需要查库。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteTicket {
    /// 票据版本，当前为 0。
    pub version: u32,
    /// 被控端设备 ID（签发者）。
    pub issuer: [u8; 32],
    /// 主控端设备 ID（持有者）。票据**只对这一个主控端有效**。
    pub subject: [u8; 32],
    /// 授权范围。
    pub scope: TicketScope,
    /// 生效时间（Unix 秒）。
    pub not_before: i64,
    /// 失效时间（Unix 秒）。
    pub not_after: i64,
    /// 主控端在请求里给的随机挑战，签进票据防重放。
    pub nonce: Vec<u8>,
    /// 签发者签名（64 字节）。
    pub signature: Vec<u8>,
}

impl RemoteTicket {
    /// 当前票据版本。
    pub const VERSION: u32 = 0;

    /// 构造并签名一张票据。
    ///
    /// `now` 为当前 Unix 秒；有效期由调用方给定，超过 [`MAX_TTL_SECS`] 报错。
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        issuer_key: &SigningKey,
        issuer_id: [u8; 32],
        subject_id: [u8; 32],
        scope: TicketScope,
        nonce: Vec<u8>,
        now: i64,
        ttl_secs: u32,
    ) -> Result<Self, TicketError> {
        if ttl_secs > MAX_TTL_SECS {
            return Err(TicketError::TtlTooLong(ttl_secs));
        }
        let mut ticket = RemoteTicket {
            version: Self::VERSION,
            issuer: issuer_id,
            subject: subject_id,
            scope,
            not_before: now,
            not_after: now.saturating_add(i64::from(ttl_secs)),
            nonce,
            signature: Vec::new(),
        };
        let sig = issuer_key.sign(&ticket.signing_bytes());
        ticket.signature = sig.to_bytes().to_vec();
        Ok(ticket)
    }

    /// 待签名的规范化字节。
    ///
    /// 手工拼接而非 CBOR：字段顺序、整数编码完全固定，任何实现都产出同样字节。
    /// 这也是「签名覆盖语义而非编码」的实现方式。
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(160);
        out.extend_from_slice(TICKET_DOMAIN);
        out.extend_from_slice(&self.version.to_be_bytes());
        out.extend_from_slice(&self.issuer);
        out.extend_from_slice(&self.subject);
        out.push(match self.scope.scope {
            RemoteScope::View => 0,
            RemoteScope::Control => 1,
        });
        // display 用 0xFF 表示「主屏」，避免 Option 编码差异。
        out.push(self.scope.display.unwrap_or(0xFF));
        out.extend_from_slice(&self.not_before.to_be_bytes());
        out.extend_from_slice(&self.not_after.to_be_bytes());
        out.extend_from_slice(&(self.nonce.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.nonce);
        out
    }

    /// 验签 + 校验有效期 + 校验持有者。
    ///
    /// `expected_subject` 是**当前连接的对端** ID：票据必须正是发给它的，
    /// 否则一个拿到票据的第三方也能用。
    pub fn verify(
        &self,
        issuer_public: &VerifyingKey,
        expected_issuer: [u8; 32],
        expected_subject: [u8; 32],
        now: i64,
    ) -> Result<(), TicketError> {
        if self.version != Self::VERSION {
            return Err(TicketError::Malformed(format!("version {}", self.version)));
        }
        if self.issuer != expected_issuer {
            return Err(TicketError::WrongDevice);
        }
        if self.subject != expected_subject {
            return Err(TicketError::WrongPeer);
        }
        if now < self.not_before {
            return Err(TicketError::NotYetValid);
        }
        if now >= self.not_after {
            return Err(TicketError::Expired);
        }
        let sig_bytes: [u8; 64] = self
            .signature
            .as_slice()
            .try_into()
            .map_err(|_| TicketError::Malformed("signature length".into()))?;
        let sig = Signature::from_bytes(&sig_bytes);
        issuer_public
            .verify(&self.signing_bytes(), &sig)
            .map_err(|_| TicketError::BadSignature)
    }

    /// 票据是否覆盖所需范围。
    pub fn grants(&self, needed: TicketScope) -> Result<(), TicketError> {
        if self.scope.covers(needed) {
            Ok(())
        } else {
            Err(TicketError::InsufficientScope(needed.scope))
        }
    }

    /// 剩余有效秒数（`now` 时点）。
    pub fn remaining_secs(&self, now: i64) -> i64 {
        (self.not_after - now).max(0)
    }

    /// 编码为字节（CBOR），用于放进 `remote.ticket.issue` 的体。
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = ciborium::into_writer(self, &mut out);
        out
    }

    /// 从字节解码。
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, TicketError> {
        ciborium::from_reader(bytes).map_err(|e| TicketError::Malformed(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn setup() -> (SigningKey, [u8; 32], [u8; 32]) {
        let issuer = key(1);
        let issuer_id = issuer.verifying_key().to_bytes();
        let subject_id = key(2).verifying_key().to_bytes();
        (issuer, issuer_id, subject_id)
    }

    fn view_ticket(ttl: u32) -> RemoteTicket {
        let (issuer, issuer_id, subject_id) = setup();
        RemoteTicket::issue(
            &issuer,
            issuer_id,
            subject_id,
            TicketScope { scope: RemoteScope::View, display: None },
            vec![9, 9, 9],
            1000,
            ttl,
        )
        .unwrap()
    }

    #[test]
    fn issued_ticket_verifies() {
        let (issuer, issuer_id, subject_id) = setup();
        let ticket = RemoteTicket::issue(
            &issuer,
            issuer_id,
            subject_id,
            TicketScope { scope: RemoteScope::Control, display: Some(1) },
            vec![1, 2, 3],
            1000,
            600,
        )
        .unwrap();
        assert!(ticket.verify(&issuer.verifying_key(), issuer_id, subject_id, 1001).is_ok());
    }

    #[test]
    fn expired_and_not_yet_valid_are_rejected() {
        let (issuer, issuer_id, subject_id) = setup();
        let ticket = RemoteTicket::issue(
            &issuer,
            issuer_id,
            subject_id,
            TicketScope { scope: RemoteScope::View, display: None },
            vec![],
            1000,
            60,
        )
        .unwrap();
        assert_eq!(
            ticket.verify(&issuer.verifying_key(), issuer_id, subject_id, 999),
            Err(TicketError::NotYetValid)
        );
        assert_eq!(
            ticket.verify(&issuer.verifying_key(), issuer_id, subject_id, 1060),
            Err(TicketError::Expired)
        );
    }

    #[test]
    fn tampered_scope_is_rejected() {
        // 攻击者拿到「只看」票据，想把 display 改成 1 号屏。
        let (issuer, issuer_id, subject_id) = setup();
        let mut ticket = RemoteTicket::issue(
            &issuer,
            issuer_id,
            subject_id,
            TicketScope { scope: RemoteScope::View, display: None },
            vec![7],
            1000,
            600,
        )
        .unwrap();
        ticket.scope.display = Some(1);
        assert_eq!(
            ticket.verify(&issuer.verifying_key(), issuer_id, subject_id, 1001),
            Err(TicketError::BadSignature)
        );
    }

    #[test]
    fn tampered_scope_view_to_control_is_rejected() {
        let (issuer, issuer_id, subject_id) = setup();
        let mut ticket = RemoteTicket::issue(
            &issuer,
            issuer_id,
            subject_id,
            TicketScope { scope: RemoteScope::View, display: None },
            vec![],
            1000,
            600,
        )
        .unwrap();
        ticket.scope.scope = RemoteScope::Control;
        assert_eq!(
            ticket.verify(&issuer.verifying_key(), issuer_id, subject_id, 1001),
            Err(TicketError::BadSignature)
        );
    }

    #[test]
    fn tampered_expiry_is_rejected() {
        let (issuer, issuer_id, subject_id) = setup();
        let mut ticket = RemoteTicket::issue(
            &issuer,
            issuer_id,
            subject_id,
            TicketScope { scope: RemoteScope::View, display: None },
            vec![],
            1000,
            60,
        )
        .unwrap();
        ticket.not_after = i64::MAX;
        assert_eq!(
            ticket.verify(&issuer.verifying_key(), issuer_id, subject_id, 1001),
            Err(TicketError::BadSignature)
        );
    }

    #[test]
    fn ticket_for_another_peer_is_rejected() {
        let (issuer, issuer_id, _subject_id) = setup();
        let attacker = key(9).verifying_key().to_bytes();
        let ticket = RemoteTicket::issue(
            &issuer,
            issuer_id,
            attacker,
            TicketScope { scope: RemoteScope::Control, display: None },
            vec![],
            1000,
            600,
        )
        .unwrap();
        let real_subject = key(2).verifying_key().to_bytes();
        assert_eq!(
            ticket.verify(&issuer.verifying_key(), issuer_id, real_subject, 1001),
            Err(TicketError::WrongPeer)
        );
    }

    #[test]
    fn ticket_claiming_another_issuer_id_is_rejected() {
        // 攻击者把自己的 ID 写进 issuer 字段，想让验签方以为是别人签的。
        let (issuer, issuer_id, subject_id) = setup();
        let attacker = key(5);
        let mut ticket = RemoteTicket::issue(
            &attacker,
            attacker.verifying_key().to_bytes(),
            subject_id,
            TicketScope { scope: RemoteScope::Control, display: None },
            vec![],
            1000,
            600,
        )
        .unwrap();
        // 伪造 issuer 字段为真实被控端。
        ticket.issuer = issuer_id;
        assert_eq!(
            ticket.verify(&issuer.verifying_key(), issuer_id, subject_id, 1001),
            Err(TicketError::BadSignature)
        );
    }

    #[test]
    fn ticket_signed_by_another_key_is_rejected() {
        // 票据自称由 issuer 签发，但实际是别人签的：签名验证必须失败。
        let (issuer, issuer_id, subject_id) = setup();
        let ticket = RemoteTicket::issue(
            &issuer,
            issuer_id,
            subject_id,
            TicketScope { scope: RemoteScope::View, display: None },
            vec![],
            1000,
            600,
        )
        .unwrap();
        let impostor = key(5);
        assert_eq!(
            ticket.verify(&impostor.verifying_key(), issuer_id, subject_id, 1001),
            Err(TicketError::BadSignature)
        );
    }

    #[test]
    fn ttl_above_limit_is_refused() {
        let (issuer, issuer_id, subject_id) = setup();
        let err = RemoteTicket::issue(
            &issuer,
            issuer_id,
            subject_id,
            TicketScope { scope: RemoteScope::View, display: None },
            vec![],
            1000,
            MAX_TTL_SECS + 1,
        )
        .unwrap_err();
        assert_eq!(err, TicketError::TtlTooLong(MAX_TTL_SECS + 1));
    }

    #[test]
    fn scope_coverage_rules() {
        let control = TicketScope { scope: RemoteScope::Control, display: None };
        let view = TicketScope { scope: RemoteScope::View, display: None };
        assert!(control.covers(view), "control implies view");
        assert!(!view.covers(control), "view must not grant control");
        assert!(view.covers(view));

        let other_display = TicketScope { scope: RemoteScope::Control, display: Some(1) };
        assert!(!control.covers(other_display), "primary display only");
        assert!(other_display.covers(other_display));
    }

    #[test]
    fn grants_reports_insufficient_scope() {
        let ticket = view_ticket(600);
        assert!(ticket.grants(TicketScope { scope: RemoteScope::View, display: None }).is_ok());
        assert_eq!(
            ticket.grants(TicketScope { scope: RemoteScope::Control, display: None }),
            Err(TicketError::InsufficientScope(RemoteScope::Control))
        );
    }

    #[test]
    fn ticket_round_trips_through_bytes() {
        let ticket = view_ticket(600);
        let bytes = ticket.to_bytes();
        let back = RemoteTicket::from_bytes(&bytes).unwrap();
        assert_eq!(back, ticket);
        // 往返之后签名仍然有效（字节编码不影响签名覆盖的规范化内容）。
        let (issuer, issuer_id, subject_id) = setup();
        assert!(back.verify(&issuer.verifying_key(), issuer_id, subject_id, 1001).is_ok());
    }

    #[test]
    fn remaining_time_never_negative() {
        let ticket = view_ticket(60);
        assert_eq!(ticket.remaining_secs(1000), 60);
        assert_eq!(ticket.remaining_secs(1060), 0);
        assert_eq!(ticket.remaining_secs(9999), 0);
    }

    #[test]
    fn signing_bytes_are_deterministic() {
        let ticket = view_ticket(600);
        assert_eq!(ticket.signing_bytes(), ticket.signing_bytes());
        // 任一字段变化都必须改变待签名内容。
        let mut other = ticket.clone();
        other.nonce = vec![1];
        assert_ne!(ticket.signing_bytes(), other.signing_bytes());
    }

    #[test]
    fn malformed_signature_length_is_rejected() {
        let (issuer, issuer_id, subject_id) = setup();
        let mut ticket = view_ticket(600);
        ticket.signature.truncate(10);
        assert!(matches!(
            ticket.verify(&issuer.verifying_key(), issuer_id, subject_id, 1001),
            Err(TicketError::Malformed(_))
        ));
    }
}
