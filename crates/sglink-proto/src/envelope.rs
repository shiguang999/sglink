// SPDX-License-Identifier: AGPL-3.0-or-later
//! 信封层：复用上游 CBOR 信封，补充 SgLink 的请求/响应辅助方法。
//!
//! 上游 `Envelope` 已实现 `{t, id, re, b}` 的编解码与未知字段容忍，本模块只补
//! 上层真正需要的能力：
//!
//! * 请求 ID 的分配与关联（`RequestId` 单调递增，避免复用导致迟到响应错配）；
//! * 响应的成功/失败统一构造；
//! * 一批 SgLink 扩展消息的构造与解析入口。

pub use nectarlink_protocol::Envelope;

use crate::{ProtoError, messages};

/// 请求 ID 分配器。
///
/// 单调递增而非随机：便于日志追踪，且 64 位空间在实践中不会回绕。回绕时从 1
/// 重新开始（跳过 0，因为 0 常被当作「无 ID」）。
#[derive(Debug, Clone)]
pub struct RequestIds {
    next: u64,
}

impl Default for RequestIds {
    fn default() -> Self {
        Self::new()
    }
}

impl RequestIds {
    pub fn new() -> Self {
        Self { next: 1 }
    }

    /// 取下一个请求 ID。
    pub fn next(&mut self) -> u64 {
        let id = self.next;
        self.next = self.next.wrapping_add(1);
        if self.next == 0 {
            self.next = 1;
        }
        id
    }
}

/// 构造一个成功的 `ok` 响应。
pub fn ok_reply(reply_to: u64) -> Envelope {
    Envelope::empty(messages::types::OK).reply_to(Some(reply_to))
}

/// 构造一个带体的成功响应。
pub fn body_reply<T: serde::Serialize>(t: &str, body: &T, reply_to: u64) -> Result<Envelope, ProtoError> {
    let env = Envelope::new(t, body).map_err(ProtoError::Upstream)?;
    Ok(env.reply_to(Some(reply_to)))
}

/// 构造一个错误响应。
pub fn error_reply(reply_to: u64, code: nectarlink_protocol::ErrorCode, msg: impl Into<String>) -> Envelope {
    Envelope::error(code, msg).reply_to(Some(reply_to))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nectarlink_protocol::ErrorCode;

    #[test]
    fn request_ids_are_monotonic_and_skip_zero() {
        let mut ids = RequestIds::new();
        let a = ids.next();
        let b = ids.next();
        assert_eq!(a, 1);
        assert_eq!(b, 2);
        assert!(a != 0 && b != 0);
    }

    #[test]
    fn request_ids_wrap_without_emitting_zero() {
        let mut ids = RequestIds { next: u64::MAX };
        assert_eq!(ids.next(), u64::MAX);
        // 回绕后必须跳过 0。
        assert_eq!(ids.next(), 1);
    }

    #[test]
    fn ok_reply_carries_reply_id() {
        let env = ok_reply(42);
        assert_eq!(env.t, messages::types::OK);
        assert_eq!(env.re, Some(42));
        assert!(env.id.is_none());
    }

    #[test]
    fn error_reply_carries_code_and_message() {
        let env = error_reply(7, ErrorCode::Denied, "not allowed");
        assert_eq!(env.t, messages::types::ERROR);
        assert_eq!(env.re, Some(7));
        let body: nectarlink_protocol::messages::ErrorBody = env.body().unwrap();
        assert_eq!(body.code, ErrorCode::Denied);
        assert_eq!(body.msg.as_deref(), Some("not allowed"));
    }

    #[test]
    fn body_reply_round_trips_through_cbor() {
        let env = body_reply(messages::types::PING, &messages::Ping { ts: 99 }, 5).unwrap();
        let decoded = Envelope::from_cbor(&env.to_cbor()).unwrap();
        assert_eq!(decoded.expect_body::<messages::Ping>(messages::types::PING).unwrap().ts, 99);
        assert_eq!(decoded.re, Some(5));
    }
}
