// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 协议层错误类型。
//!
//! 与上游 `ProtocolError` 的关系：上游的错误在本 crate 里通过 [`ProtoError::Upstream`]
//! 透传，保留其错误码语义（对端可见的 `error` 消息用它）；本 crate 自己的错误
//! （帧超限、票据非法、能力不匹配）有自己的变体，便于上层分类处理与本地化文案。

use nectarlink_protocol::{ErrorCode, ProtocolError};

/// 协议层错误。
#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    /// 帧负载超过该通道上限。
    #[error("frame of {len} bytes exceeds the {max} byte limit")]
    FrameTooLarge { len: usize, max: usize },

    /// 长度前缀非法（超长、非最短编码）。
    #[error("malformed frame length prefix")]
    BadLength,

    /// 消息体无法解码或不符合规范。
    #[error("malformed message: {0}")]
    BadMessage(String),

    /// 消息类型与预期不符。
    #[error("unexpected message type {got:?}, expected {expected:?}")]
    UnexpectedType { expected: &'static str, got: String },

    /// 对端返回了 `error` 消息。
    #[error("peer returned error {code}: {msg}")]
    Remote { code: ErrorCode, msg: String },

    /// 流已关闭。
    #[error("stream closed")]
    Closed,

    /// 票据非法：签名错误、过期或权限不足。
    #[error("invalid ticket: {0}")]
    Ticket(String),

    /// 对端能力与本端需求不匹配。
    #[error("capability mismatch: {0}")]
    Capability(String),

    /// 上游协议错误透传。
    #[error(transparent)]
    Upstream(#[from] ProtocolError),

    /// I/O 错误。
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

impl ProtoError {
    /// 报告给对端的错误码。
    ///
    /// 对端可见的信息必须克制：不泄露本地路径、不暴露内部结构。
    pub fn code(&self) -> ErrorCode {
        match self {
            ProtoError::FrameTooLarge { .. } => ErrorCode::FrameTooLarge,
            ProtoError::BadLength | ProtoError::BadMessage(_) | ProtoError::UnexpectedType { .. } => {
                ErrorCode::BadMessage
            }
            ProtoError::Remote { code, .. } => code.clone(),
            ProtoError::Ticket(_) => ErrorCode::Denied,
            ProtoError::Capability(_) => ErrorCode::Unsupported,
            ProtoError::Closed | ProtoError::Io(_) | ProtoError::Upstream(_) => ErrorCode::Internal,
        }
    }

    /// 是否为对端拒绝（而非本地或网络故障）。
    ///
    /// 上层用它区分「对方说不行」与「链路坏了」：前者不该重试，后者该重连。
    pub fn is_peer_refusal(&self) -> bool {
        matches!(
            self,
            ProtoError::Remote { .. } | ProtoError::Ticket(_) | ProtoError::Capability(_)
        )
    }
}

impl From<ProtoError> for nectarlink_protocol::ProtocolError {
    fn from(err: ProtoError) -> Self {
        match err {
            ProtoError::Upstream(e) => e,
            ProtoError::FrameTooLarge { len, .. } => ProtocolError::FrameTooLarge(len),
            ProtoError::BadLength => ProtocolError::BadLength,
            ProtoError::BadMessage(m) => ProtocolError::BadMessage(m),
            ProtoError::UnexpectedType { expected, got } => {
                ProtocolError::UnexpectedType { expected, got }
            }
            ProtoError::Remote { code, msg } => ProtocolError::Remote { code, msg },
            ProtoError::Closed => ProtocolError::Closed,
            ProtoError::Io(e) => ProtocolError::Io(e),
            other => ProtocolError::BadMessage(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_refusals_are_distinguished_from_transport_failures() {
        assert!(ProtoError::Ticket("expired".into()).is_peer_refusal());
        assert!(ProtoError::Capability("no screen".into()).is_peer_refusal());
        assert!(
            ProtoError::Remote { code: ErrorCode::Denied, msg: "no".into() }.is_peer_refusal()
        );
        assert!(!ProtoError::Closed.is_peer_refusal());
        assert!(!ProtoError::BadLength.is_peer_refusal());
    }

    #[test]
    fn codes_map_to_wire_error_codes() {
        assert_eq!(ProtoError::BadLength.code(), ErrorCode::BadMessage);
        assert_eq!(ProtoError::Ticket("x".into()).code(), ErrorCode::Denied);
        assert_eq!(ProtoError::Capability("x".into()).code(), ErrorCode::Unsupported);
        assert_eq!(
            ProtoError::FrameTooLarge { len: 9, max: 1 }.code(),
            ErrorCode::FrameTooLarge
        );
    }

    #[test]
    fn converts_into_upstream_error_without_losing_code() {
        let err: nectarlink_protocol::ProtocolError = ProtoError::BadLength.into();
        assert!(matches!(err, nectarlink_protocol::ProtocolError::BadLength));
    }
}
