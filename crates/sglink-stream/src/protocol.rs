// SPDX-License-Identifier: AGPL-3.0-or-later
//! 线上协议辅助：`EncodedFrame` → `MediaPacket`、`LinkMessage` ↔ 二进制帧、入站枚举。
//!
//! 线上格式沿用 `sglink-interconnect`：`uleb128(len) || CBOR(LinkMessage)`，
//! 整帧作为一条 DataChannel 二进制消息（`Connection::send_bytes`）发送。
//! 媒体帧对应 [`LinkMessage::Media`]（[`MediaPacket`]），输入事件对应
//! [`LinkMessage::Input`]（[`InputEvent`]），其余 `LinkMessage` 原样作为
//! [`Incoming::Other`] 交付。

use sglink_interconnect::channel::{InputEvent, LinkMessage, MediaPacket};
use sglink_media::{EncodedFrame, YuvFrame};

use crate::error::StreamError;

/// [`MediaPacket::codec`] 的取值：1 = H.264 Annex-B（与 `sglink-interconnect` 一致）。
pub const CODEC_H264: u8 = 1;

/// [`MediaPacket::flags`] 的 bit0：本帧为关键帧（IDR，含 SPS/PPS）。
pub const FLAG_KEYFRAME: u8 = 0b0000_0001;

/// 把一帧 [`EncodedFrame`] 转成线上 [`MediaPacket`]，并写入给定 PTS（毫秒）。
///
/// - `codec` 固定为 [`CODEC_H264`]（1）；
/// - `flags` 的 bit0 在关键帧时置 1；
/// - `width` / `height` 取自编码器输出（必须能放进 `u16`）；
/// - `payload` 为 Annex-B 字节流（`EncodedFrame::data`）。
///
/// 被编码器跳过的帧（[`EncodedFrame::is_skipped`]）不应调用本函数发送：
/// [`crate::StreamSender::send_video`] 会先判断并计入 `frames_skipped`。
///
/// # Errors
///
/// 宽/高超出 `u16` 范围时返回 [`StreamError::Protocol`]。
pub fn media_packet_from_encoded(
    encoded: EncodedFrame,
    pts_ms: u64,
) -> Result<MediaPacket, StreamError> {
    let width = u16::try_from(encoded.width).map_err(|_| {
        StreamError::Protocol(format!(
            "frame width {} does not fit MediaPacket::width (u16)",
            encoded.width
        ))
    })?;
    let height = u16::try_from(encoded.height).map_err(|_| {
        StreamError::Protocol(format!(
            "frame height {} does not fit MediaPacket::height (u16)",
            encoded.height
        ))
    })?;
    let flags = if encoded.is_keyframe() {
        FLAG_KEYFRAME
    } else {
        0
    };
    Ok(MediaPacket {
        codec: CODEC_H264,
        flags,
        width,
        height,
        pts_ms,
        payload: encoded.into_bytes(),
    })
}

/// 接收端解出的一帧视频（Annex-B 经 [`sglink_media::VideoDecoder`] 解码后的 I420）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFrame {
    /// 解码得到的紧凑 I420 帧（`yuv.width`/`yuv.height` 与 `width`/`height` 一致）。
    pub yuv: YuvFrame,
    /// 解码后的宽（像素）。
    pub width: u32,
    /// 解码后的高（像素）。
    pub height: u32,
    /// 发送端在 `MediaPacket.flags` bit0 标记的关键帧。
    pub keyframe: bool,
    /// 发送端的时间戳（毫秒，原样透传）。
    pub pts_ms: u64,
    /// 发送端使用的 codec（当前恒为 [`CODEC_H264`] = 1）。
    pub codec: u8,
    /// 收到的 Annex-B 负载字节数。
    pub payload_len: usize,
    /// 本接收端解出的帧序号，从 0 开始单调递增（按解码成功顺序）。
    pub sequence: u64,
}

impl DecodedFrame {
    /// 解码尺寸 `(width, height)`（像素）。
    #[must_use]
    pub const fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// 从流连接收到的下一条应用层消息。
///
/// 不派生 `Eq`：`InputEvent` 含 `f32` 坐标，`LinkMessage` 只实现 `PartialEq`。
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// 一帧已解码的视频（`LinkMessage::Media` 经 `VideoDecoder` 解码）。
    Video(DecodedFrame),
    /// 一条反向控制输入事件（`LinkMessage::Input`）。
    Input(InputEvent),
    /// 其它 `LinkMessage`（`Chat` / `Pong` / `Event` / `Hello` …），原样交付。
    Other(LinkMessage),
}

#[cfg(test)]
mod tests {
    use super::*;
    use sglink_interconnect::channel::{ChannelError, ChatMessage};
    use sglink_media::{VideoEncoder, VideoEncoderConfig, YuvFrame};

    fn encoder() -> VideoEncoder {
        VideoEncoder::new(VideoEncoderConfig::new(320, 240, 30, 1_000_000).with_skip_frames(false))
            .expect("create encoder")
    }

    #[test]
    fn encoded_frames_map_to_media_packets() {
        let mut encoder = encoder();
        let first = encoder
            .encode(&YuvFrame::test_pattern(320, 240, 0))
            .expect("encode first frame");
        assert!(first.is_keyframe(), "first frame must be IDR");

        let packet = media_packet_from_encoded(first, 123).expect("media packet");
        assert_eq!(packet.codec, CODEC_H264);
        assert_eq!(packet.flags & FLAG_KEYFRAME, FLAG_KEYFRAME);
        assert!(packet.is_keyframe());
        assert_eq!((packet.width, packet.height), (320, 240));
        assert_eq!(packet.pts_ms, 123);
        assert!(!packet.payload.is_empty());
        assert!(
            packet.payload.starts_with(&[0, 0, 0, 1]) || packet.payload.starts_with(&[0, 0, 1]),
            "H.264 Annex-B payload should start with a start code"
        );

        // 多帧里应出现非关键帧（flags bit0 = 0），用于校验 flags 映射。
        let mut delta_packet = None;
        for phase in 1..8 {
            let pts_ms = 33 * phase as u64;
            let encoded = encoder
                .encode(&YuvFrame::test_pattern(320, 240, phase))
                .expect("encode frame");
            if !encoded.is_keyframe() {
                delta_packet = Some(media_packet_from_encoded(encoded, pts_ms).unwrap());
                break;
            }
        }
        let delta = delta_packet.expect("at least one delta frame in 8 frames");
        assert_eq!(delta.flags & FLAG_KEYFRAME, 0);
        assert!(!delta.is_keyframe());
        assert_eq!(delta.pts_ms % 33, 0);
        assert!(delta.pts_ms >= 33);
    }

    #[test]
    fn media_packet_roundtrips_through_link_frame() {
        let packet = MediaPacket {
            codec: CODEC_H264,
            flags: FLAG_KEYFRAME,
            width: 320,
            height: 240,
            pts_ms: 66,
            payload: vec![0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21],
        };
        let message = LinkMessage::Media(packet.clone());
        let frame = message.to_frame().expect("encode frame");
        assert_eq!(
            LinkMessage::from_frame(&frame).expect("decode frame"),
            message
        );
    }

    #[test]
    fn all_input_events_roundtrip_through_link_frame() {
        let events = [
            InputEvent::Tap { x: 0.25, y: 0.75 },
            InputEvent::Swipe {
                from_x: 0.1,
                from_y: 0.2,
                to_x: 0.9,
                to_y: 0.8,
                duration_ms: 120,
            },
            InputEvent::Key {
                code: 66,
                down: true,
            },
            InputEvent::Text {
                text: "hello 世界".into(),
            },
        ];
        for event in events {
            let message = LinkMessage::Input(event.clone());
            let frame = message.to_frame().expect("encode input frame");
            assert_eq!(
                LinkMessage::from_frame(&frame).expect("decode input frame"),
                message
            );
        }
    }

    #[test]
    fn other_link_messages_roundtrip_through_link_frame() {
        let chat = ChatMessage::new("alice", "hello", 1_700_000_000_000);
        let message = LinkMessage::Chat(chat);
        let frame = message.to_frame().expect("encode chat frame");
        assert_eq!(
            LinkMessage::from_frame(&frame).expect("decode chat frame"),
            message
        );
    }

    #[test]
    fn oversized_media_payload_is_rejected_by_frame_limit() {
        // 256 KiB 是 sglink-interconnect 的整帧上限；超出的媒体帧必须显式失败，
        // 不能悄悄截断（分片是后续工作，见 README「限制」）。
        let packet = MediaPacket {
            codec: CODEC_H264,
            flags: FLAG_KEYFRAME,
            width: 1920,
            height: 1080,
            pts_ms: 0,
            payload: vec![0u8; 300 * 1024],
        };
        let error = LinkMessage::Media(packet)
            .to_frame()
            .expect_err("oversized frame must fail");
        assert!(matches!(error, ChannelError::Protocol(_)), "{error:?}");
        let stream_error = StreamError::from(error);
        assert!(matches!(stream_error, StreamError::Frame(_)));
    }
}
