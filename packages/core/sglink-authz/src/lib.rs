// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 授权模型。
//!
//! 远程会话要么通过交互方式授权（宿主弹出提示），
//! 要么通过可离线校验的、**宿主签名的限时票据**授权。
//! 票据永远不能授予超出其 `Scope` 的权限；宿主还会在其
//! 之上按设备执行策略。

use serde::{Deserialize, Serialize};
use sglink_identity::{DeviceId, DeviceKey};
use thiserror::Error;

/// 票据签发/验证的错误。
#[derive(Debug, Error)]
pub enum AuthzError {
    /// 票据签名与宿主密钥不匹配。
    #[error("invalid ticket signature")]
    BadSignature,
    /// 票据已过期。
    #[error("ticket expired")]
    Expired,
    /// 票据尚未生效。
    #[error("ticket not yet valid")]
    NotYetValid,
    /// 该票据是签发给另一个对端的。
    #[error("ticket audience mismatch")]
    WrongAudience,
    /// 请求的能力超出票据范围。
    #[error("capability not granted by ticket")]
    ScopeViolation,
    /// 票据编码无效。
    #[error("malformed ticket")]
    Malformed,
}

/// 票据可授予的能力。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    /// 可查看远程屏幕。
    pub view: bool,
    /// 可注入输入（鼠标/键盘/触摸）。
    pub control: bool,
    /// 可使用文件传输。
    pub files: bool,
    /// 可同步剪贴板。
    pub clipboard: bool,
    /// 可听到远程音频。
    pub audio: bool,
}

impl Scope {
    /// 只读范围（仅查看）。
    pub const VIEW_ONLY: Self = Self {
        view: true,
        control: false,
        files: false,
        clipboard: false,
        audio: false,
    };

    /// 完整交互范围。
    pub const FULL: Self = Self {
        view: true,
        control: true,
        files: true,
        clipboard: true,
        audio: true,
    };
}

/// 未签名的票据主体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketBody {
    /// 票据格式的协议版本。
    pub version: u16,
    /// 唯一的票据 ID（十六进制，16 字节）。
    pub ticket_id: [u8; 16],
    /// 签发宿主设备。
    pub host: DeviceId,
    /// 票据面向的控制端设备。
    pub peer: DeviceId,
    /// 授予的范围。
    pub scope: Scope,
    /// Unix 秒，生效起始时间。
    pub not_before: u64,
    /// Unix 秒，生效截止时间。
    pub expires_at: u64,
    /// 用于重放记录的随机 nonce。
    pub nonce: [u8; 16],
    /// Human-readable purpose (e.g. "临时协助").
    pub label: String,
}

/// 票据主体，加上宿主对它的 CBOR 编码所做的 Ed25519 签名。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    /// 未签名的主体。
    pub body: TicketBody,
    /// 对 CBOR(body) 的 Ed25519 签名，64 字节。
    pub signature: Vec<u8>,
}

/// 由交互授权或已验证票据得到的远程会话授权。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionGrant {
    /// 谁可以控制本次会话。
    pub peer: DeviceId,
    /// 对端可以做什么。
    pub scope: Scope,
    /// 授权来源。
    pub source: GrantSource,
}

/// 授权是如何获得的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrantSource {
    /// 宿主用户交互批准。
    Interactive,
    /// 已验证的宿主签名票据。
    Ticket,
}

/// 一行审计日志（只追加，默认本地存储）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    /// 会话标识。
    pub session_id: [u8; 16],
    /// 控制端设备。
    pub peer: DeviceId,
    /// 宿主设备。
    pub host: DeviceId,
    /// 路径类型：lan / direct / relay。
    pub path: String,
    /// 经中继时的中继 ID。
    pub relay_id: Option<String>,
    /// 会话开始（Unix 秒）。
    pub started_at: u64,
    /// 会话结束（Unix 秒），已结束时有值。
    pub ended_at: Option<u64>,
    /// 宿主发出的字节数。
    pub bytes_out: u64,
    /// 宿主收到的字节数。
    pub bytes_in: u64,
    /// 授权来源。
    pub grant: GrantSource,
    /// 会话是否正常结束。
    pub clean_end: bool,
}

/// 用宿主密钥签发并校验票据。
#[derive(Debug)]
pub struct TicketSigner {
    host: DeviceId,
    key: DeviceKey,
}

impl TicketSigner {
    /// 为给定宿主密钥创建签名器。
    pub fn new(key: DeviceKey) -> Self {
        let host = key.device_id();
        Self { host, key }
    }

    /// 宿主设备 ID。
    pub fn host(&self) -> DeviceId {
        self.host
    }

    /// 签署票据主体（会填入 `host` 与 `version`）。
    pub fn sign(&self, mut body: TicketBody) -> Result<Ticket, AuthzError> {
        body.version = 1;
        body.host = self.host;
        let encoded = encode(&body)?;
        Ok(Ticket {
            signature: self.key.sign(&encoded).to_vec(),
            body,
        })
    }

    /// 签发一张可直接使用的票据。
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        &self,
        peer: DeviceId,
        scope: Scope,
        ticket_id: [u8; 16],
        nonce: [u8; 16],
        not_before: u64,
        expires_at: u64,
        label: impl Into<String>,
    ) -> Result<Ticket, AuthzError> {
        self.sign(TicketBody {
            version: 1,
            ticket_id,
            host: self.host,
            peer,
            scope,
            not_before,
            expires_at,
            nonce,
            label: label.into(),
        })
    }
}

/// 用预期的宿主公钥校验票据。
#[derive(Debug, Clone)]
pub struct TicketVerifier {
    host_public_key: [u8; 32],
}

impl TicketVerifier {
    /// 为宿主公钥创建校验器。
    pub fn new(host_public_key: [u8; 32]) -> Self {
        Self { host_public_key }
    }

    /// 在 `now`（Unix 秒）校验面向 `peer` 的票据，并返回它所携带的
    /// 会话授权。
    pub fn verify(
        &self,
        ticket: &Ticket,
        peer: DeviceId,
        now: u64,
    ) -> Result<SessionGrant, AuthzError> {
        if ticket.body.host
            != DeviceId::from_public_key_bytes(&self.host_public_key)
                .map_err(|_| AuthzError::Malformed)?
        {
            return Err(AuthzError::Malformed);
        }
        if ticket.body.peer != peer {
            return Err(AuthzError::WrongAudience);
        }
        if now < ticket.body.not_before {
            return Err(AuthzError::NotYetValid);
        }
        if now > ticket.body.expires_at {
            return Err(AuthzError::Expired);
        }
        let encoded = encode(&ticket.body)?;
        let sig: [u8; 64] = ticket
            .signature
            .as_slice()
            .try_into()
            .map_err(|_| AuthzError::Malformed)?;
        sglink_identity::verify(&self.host_public_key, &encoded, &sig)
            .map_err(|_| AuthzError::BadSignature)?;
        Ok(SessionGrant {
            peer,
            scope: ticket.body.scope,
            source: GrantSource::Ticket,
        })
    }
}

impl SessionGrant {
    /// 对请求的能力强制执行范围检查。
    pub fn require(&self, requested: Scope) -> Result<(), AuthzError> {
        let ok = (!requested.view || self.scope.view)
            && (!requested.control || self.scope.control)
            && (!requested.files || self.scope.files)
            && (!requested.clipboard || self.scope.clipboard)
            && (!requested.audio || self.scope.audio);
        if ok {
            Ok(())
        } else {
            Err(AuthzError::ScopeViolation)
        }
    }
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, AuthzError> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).map_err(|_| AuthzError::Malformed)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (DeviceKey, DeviceKey, TicketSigner, TicketVerifier) {
        let host = DeviceKey::from_seed([1u8; 32]);
        let peer = DeviceKey::from_seed([2u8; 32]);
        let verifier = TicketVerifier::new(host.public_key_bytes());
        let signer = TicketSigner::new(host);
        (DeviceKey::from_seed([1u8; 32]), peer, signer, verifier)
    }

    #[test]
    fn ticket_roundtrip_and_scope() {
        let (_host, peer, signer, verifier) = fixture();
        let ticket = signer
            .issue(
                peer.device_id(),
                Scope::VIEW_ONLY,
                [3u8; 16],
                [4u8; 16],
                100,
                200,
                "demo",
            )
            .unwrap();
        let grant = verifier.verify(&ticket, peer.device_id(), 150).unwrap();
        grant
            .require(Scope {
                view: true,
                ..Scope::default()
            })
            .unwrap();
        assert!(
            grant
                .require(Scope {
                    control: true,
                    ..Scope::default()
                })
                .is_err()
        );
    }

    #[test]
    fn expired_and_wrong_audience_are_rejected() {
        let (_host, peer, signer, verifier) = fixture();
        let ticket = signer
            .issue(
                peer.device_id(),
                Scope::FULL,
                [3u8; 16],
                [4u8; 16],
                100,
                200,
                "demo",
            )
            .unwrap();
        assert!(matches!(
            verifier.verify(&ticket, peer.device_id(), 201),
            Err(AuthzError::Expired)
        ));
        let stranger = DeviceKey::from_seed([9u8; 32]);
        assert!(matches!(
            verifier.verify(&ticket, stranger.device_id(), 150),
            Err(AuthzError::WrongAudience)
        ));
    }

    #[test]
    fn tampered_ticket_is_rejected() {
        let (_host, peer, signer, verifier) = fixture();
        let mut ticket = signer
            .issue(
                peer.device_id(),
                Scope::VIEW_ONLY,
                [3u8; 16],
                [4u8; 16],
                100,
                200,
                "demo",
            )
            .unwrap();
        ticket.body.scope.control = true;
        assert!(matches!(
            verifier.verify(&ticket, peer.device_id(), 150),
            Err(AuthzError::BadSignature)
        ));
    }
}
