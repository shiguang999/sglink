// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 协议层（L0）。
//!
//! 本 crate 在 `nectarlink-protocol`（MPL-2.0，见 `third_party/ATTRIBUTION.md`）
//! 之上提供 SgLink 自己的协议面：
//!
//! * **分帧与信封**：直接复用上游的 LEB128 分帧与 CBOR 信封，不重复实现；
//! * **SgLink 扩展消息**：远程控制票据、设备互联开关、诊断等上游没有的类型；
//! * **能力协商**：把 PRD 的 FR-1/FR-2/FR-3 映射为可判定的能力位；
//! * **协议常量**：ALPN、版本、上限，集中在此，避免散落各处。
//!
//! 设计原则：**只做类型与校验，不做 I/O**。所有 I/O 在 `sglink-transport`
//! 与 `sglink-session`，这样协议层可被 100% 单元测试覆盖。

pub mod caps;
pub mod envelope;
pub mod error;
pub mod frame;
pub mod messages;
pub mod ticket;

pub use caps::{Capability, CapabilitySet};
pub use error::ProtoError;
pub use ticket::{TicketError, RemoteTicket, TicketScope};

/// SgLink 会话的 ALPN。与上游 NectarLink 不同，避免误连。
pub const ALPN_SESSION: &[u8] = b"sglink/0";
/// 配对流程的 ALPN。
pub const ALPN_PAIR: &[u8] = b"sglink-pair/0";

/// 当前协议版本。
pub const PROTOCOL_VERSION: u32 = 0;
/// 仍接受的最老协议版本。
pub const MIN_PROTOCOL_VERSION: u32 = 0;

/// 控制面单帧负载上限（1 MiB），与上游一致。
pub const MAX_FRAME_LEN: usize = 1 << 20;
/// 媒体面单帧负载上限（8 MiB）：视频/音频/文件块走独立通道。
pub const MAX_MEDIA_FRAME_LEN: usize = 8 << 20;

/// 协商双方都能说的协议版本。
///
/// 取双方声明版本的较小值；若低于任一方的 `min`，则无法通信。
pub fn negotiate_version(local: (u32, u32), remote: (u32, u32)) -> Option<u32> {
    let (local_proto, local_min) = local;
    let (remote_proto, remote_min) = remote;
    let version = local_proto.min(remote_proto);
    (version >= local_min && version >= remote_min).then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiates_lowest_common_version() {
        assert_eq!(negotiate_version((3, 1), (2, 0)), Some(2));
        assert_eq!(negotiate_version((0, 0), (0, 0)), Some(0));
    }

    #[test]
    fn rejects_incompatible_versions() {
        assert_eq!(negotiate_version((5, 4), (3, 0)), None);
        assert_eq!(negotiate_version((1, 0), (4, 2)), None);
    }

    #[test]
    fn alpn_is_distinct_from_upstream() {
        // 绝不能与 NectarLink 的 ALPN 相同，否则两个产品会互相误连。
        assert_ne!(ALPN_SESSION, nectarlink_protocol::ALPN_SESSION);
        assert_ne!(ALPN_PAIR, nectarlink_protocol::ALPN_PAIR);
        assert!(ALPN_SESSION.starts_with(b"sglink/"));
    }
}
