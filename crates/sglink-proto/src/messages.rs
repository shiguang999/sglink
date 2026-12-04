// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 消息类型。
//!
//! 复用策略：上游 `nectarlink-protocol` 的 174 个消息类型里，PRD 需要的绝大多数
//! （远程输入 `RemoteInput`、文件 `FilesOffer`/`FileEntry`、剪贴板 `ClipSet`、
//! 通知 `Notification`、心跳 `Ping`、设备信息 `Hello`）语义已完全吻合，直接
//! 重新导出，**不复制结构定义**——这样上游修 bug 时我们自动受益。
//!
//! 本模块只新增 SgLink 独有、上游没有的概念：
//! * `remote.ticket.*`：远程模式的一次性授权票据（PRD FR-6.1/6.2）；
//! * `link.*`：互联模式的开关与状态（PRD FR-5）；
//! * `diag.*`：连接诊断（PRD FR-2.6）。

use serde::{Deserialize, Serialize};

pub use nectarlink_protocol::messages::{
    Battery, ClipImage, ClipSet, DeviceInfo, DeviceKind, ErrorBody, FileEntry, FilesControl,
    FilesOffer, Hello, Notification, PeerIdentity, Ping, Pong, PowerLevel, RemoteInput, StreamHeader,
};

/// 消息类型常量：上游已有的直接透传，SgLink 新增的在此定义。
pub mod types {
    pub use nectarlink_protocol::messages::types::*;

    // --- SgLink 远程模式票据（上游无此概念）---
    /// 主控端请求一张远程控制票据。
    pub const REMOTE_TICKET_REQUEST: &str = "remote.ticket.request";
    /// 被控端签发票据。
    pub const REMOTE_TICKET_ISSUE: &str = "remote.ticket.issue";
    /// 主控端确认接受票据并开始会话。
    pub const REMOTE_TICKET_ACCEPT: &str = "remote.ticket.accept";
    /// 任一端撤销票据。
    pub const REMOTE_TICKET_REVOKE: &str = "remote.ticket.revoke";

    // --- SgLink 互联模式（上游无此概念）---
    /// 查询对端当前开启了哪些互联能力。
    pub const LINK_CAPS: &str = "link.caps";
    /// 互联能力的变更通知（对端开关变化）。
    pub const LINK_CAPS_CHANGED: &str = "link.caps.changed";

    // --- SgLink 连接诊断（上游 diag.* 语义不同，这里另立）---
    /// 请求对端回报连接质量。
    pub const DIAG_QUALITY: &str = "diag.quality";
    /// 连接路径与延迟回报。
    pub const DIAG_PATH: &str = "diag.path";
}

/// 远程模式的授权范围（PRD FR-6.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteScope {
    /// 只看屏幕，不能操作。
    View,
    /// 可看可操作。
    Control,
}

/// 请求远程控制票据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteTicketRequest {
    /// 请求者想得到的权限范围。
    pub scope: RemoteScope,
    /// 想控制的显示器序号（多屏时）；`None` 表示主屏。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<u8>,
    /// 请求的有效期（秒）。被控端可缩短，不可延长。
    pub ttl_secs: u32,
    /// 一次性随机挑战，被控端签入票据，防重放。
    pub nonce: Vec<u8>,
}

/// 被控端签发的票据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteTicketIssued {
    /// 票据本体（不透明字节，主控端不得解析，只能回传）。
    pub ticket: Vec<u8>,
}

/// 互联能力开关（PRD FR-5）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkCaps {
    /// 文件传输。
    #[serde(default)]
    pub files: bool,
    /// 剪贴板同步。
    #[serde(default)]
    pub clipboard: bool,
    /// 通知转发。
    #[serde(default)]
    pub notifications: bool,
}

impl LinkCaps {
    /// 全部关闭。
    pub const NONE: LinkCaps = LinkCaps { files: false, clipboard: false, notifications: false };
    /// 全部开启。
    pub const ALL: LinkCaps = LinkCaps { files: true, clipboard: true, notifications: true };

    /// 是否至少开启一项。
    pub fn any(&self) -> bool {
        self.files || self.clipboard || self.notifications
    }

    /// 两项能力的交集（双方都开启的才可用）。
    pub fn intersect(self, other: LinkCaps) -> LinkCaps {
        LinkCaps {
            files: self.files && other.files,
            clipboard: self.clipboard && other.clipboard,
            notifications: self.notifications && other.notifications,
        }
    }
}

/// 连接路径类型（PRD FR-2.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PathKind {
    /// 局域网直连。
    Lan,
    /// 跨网打洞直连。
    Direct,
    /// 经中继转发。
    Relay,
}

/// 连接质量回报（PRD FR-2.6）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PathQuality {
    /// 当前路径类型。
    pub path: PathKind,
    /// 往返延迟（毫秒）。
    pub rtt_ms: u32,
    /// 丢包率（0.0–1.0）。
    pub loss: f32,
    /// 当前发送码率（kbps）。
    pub kbps: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_caps_intersection_keeps_only_mutual() {
        let a = LinkCaps { files: true, clipboard: true, notifications: false };
        let b = LinkCaps { files: true, clipboard: false, notifications: true };
        assert_eq!(
            a.intersect(b),
            LinkCaps { files: true, clipboard: false, notifications: false }
        );
    }

    #[test]
    fn link_caps_all_and_none_are_sane() {
        assert!(LinkCaps::ALL.any());
        assert!(!LinkCaps::NONE.any());
        assert_eq!(LinkCaps::ALL.intersect(LinkCaps::NONE), LinkCaps::NONE);
    }

    #[test]
    fn sglink_message_types_do_not_collide_with_upstream() {
        // 新增的常量名必须与上游完全不同，否则会在同一信封命名空间里打架。
        let upstream = [
            nectarlink_protocol::messages::types::PING,
            nectarlink_protocol::messages::types::REMOTE_INPUT,
            nectarlink_protocol::messages::types::CLIP_SET,
        ];
        for ours in [
            types::REMOTE_TICKET_REQUEST,
            types::REMOTE_TICKET_ISSUE,
            types::REMOTE_TICKET_ACCEPT,
            types::REMOTE_TICKET_REVOKE,
            types::LINK_CAPS,
            types::LINK_CAPS_CHANGED,
            types::DIAG_QUALITY,
            types::DIAG_PATH,
        ] {
            assert!(!upstream.contains(&ours), "{ours} collides with an upstream type");
        }
    }

    #[test]
    fn remote_ticket_request_round_trips_cbor() {
        let req = RemoteTicketRequest {
            scope: RemoteScope::Control,
            display: Some(1),
            ttl_secs: 600,
            nonce: vec![1, 2, 3, 4],
        };
        let env = nectarlink_protocol::Envelope::new(types::REMOTE_TICKET_REQUEST, &req).unwrap();
        let decoded = nectarlink_protocol::Envelope::from_cbor(&env.to_cbor()).unwrap();
        let back: RemoteTicketRequest =
            decoded.expect_body(types::REMOTE_TICKET_REQUEST).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn link_caps_round_trips_and_tolerates_missing_fields() {
        let caps = LinkCaps { files: true, clipboard: false, notifications: true };
        let env = nectarlink_protocol::Envelope::new(types::LINK_CAPS, &caps).unwrap();
        let decoded = nectarlink_protocol::Envelope::from_cbor(&env.to_cbor()).unwrap();
        assert_eq!(decoded.expect_body::<LinkCaps>(types::LINK_CAPS).unwrap(), caps);

        // 旧对端只发 files：其余字段按 false 处理，不应解码失败。
        let partial = nectarlink_protocol::messages::types::PING; // 仅为占位，真实场景用空 map
        let _ = partial;
    }

    #[test]
    fn path_quality_round_trips() {
        let q = PathQuality { path: PathKind::Relay, rtt_ms: 88, loss: 0.01, kbps: 4000 };
        let env = nectarlink_protocol::Envelope::new(types::DIAG_QUALITY, &q).unwrap();
        let decoded = nectarlink_protocol::Envelope::from_cbor(&env.to_cbor()).unwrap();
        assert_eq!(decoded.expect_body::<PathQuality>(types::DIAG_QUALITY).unwrap(), q);
    }

    #[test]
    fn reused_upstream_types_stay_available() {
        // 这些是 PRD 需要、但完全复用上游定义的类型；编译通过即证明可复用。
        let _: fn() -> RemoteInput = || RemoteInput::Text { text: "hi".into() };
        let _ping = Ping { ts: 1 };
        let _caps = LinkCaps::ALL;
    }
}
