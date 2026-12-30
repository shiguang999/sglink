// SPDX-License-Identifier: MPL-2.0
//! SgLink 线协议（版本 0）。
//!
//! 源自 NectarLink 协议 crate（MPL-2.0）；见 `third_party/ATTRIBUTION.md`。
//! 改动：crate 改名、ALPN/label/URI `nectarlink` -> `sglink`、Android 辅助包 id。
//!
//! 本 crate 是纯协议逻辑，不含网络：设备 ID、消息类型、
//! CBOR 信封、长度前缀分帧以及配对
//! 原语。规范见 `docs/dev/protocol/v0.md`。

mod envelope;
mod error;
mod frame;
mod id;
pub mod messages;
pub mod pairing;
mod video;
#[cfg(test)]
mod wire_compat;

pub use envelope::Envelope;
pub use error::{ErrorCode, ProtocolError};
pub use frame::{
    MAX_FRAME_LEN, MAX_FRAME_PREFIX_LEN, decode_frame, encode_frame, encode_frame_prefix,
    read_frame, read_frame_buf, write_frame,
};
pub use id::{DeviceId, ParseDeviceIdError};
pub use messages::LinuxUnlockChallenge;
pub use video::{
    MAX_VIDEO_PACKET, PacketKind, VideoPacket, read_video_packet, video_packet_header,
};

/// 已配对设备间普通会话的 ALPN。
pub const ALPN_SESSION: &[u8] = b"sglink/0";
/// 配对流程的 ALPN。
pub const ALPN_PAIR: &[u8] = b"sglink-pair/0";

/// 本实现使用的协议版本。
pub const PROTOCOL_VERSION: u32 = 0;
/// 本实现仍接受的最旧协议版本。
pub const MIN_PROTOCOL_VERSION: u32 = 0;

/// 为一次会话协商协议版本。
///
/// 返回双方将使用的版本；若任一方的最低版本高于
/// 另一方使用的版本，则返回 `None`。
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
    fn rejects_versions_below_minimum() {
        // 本地支持 5 但至少需要 4；对端只支持 3。
        assert_eq!(negotiate_version((5, 4), (3, 0)), None);
        // 对端至少需要 2；本地只支持 1。
        assert_eq!(negotiate_version((1, 0), (4, 2)), None);
    }
}
