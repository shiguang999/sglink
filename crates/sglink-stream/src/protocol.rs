// SPDX-License-Identifier: AGPL-3.0-or-later
//! 线上协议辅助：`EncodedFrame` → `MediaPacket`、`LinkMessage` ↔ 二进制帧、入站枚举。
//!
//! 线上格式沿用 `sglink-interconnect`：`uleb128(len) || CBOR(LinkMessage)`，
//! 整帧作为一条 DataChannel 二进制消息（`Connection::send_bytes`）发送。
//! 媒体帧对应 [`LinkMessage::Media`]（[`MediaPacket`]），输入事件对应
//! [`LinkMessage::Input`]（[`InputEvent`]），其余 `LinkMessage` 原样作为
//! [`Incoming::Other`] 交付。
//!
//! 媒体帧按 `MediaPacket.codec` 区分：**1 = H.264 Annex-B**（[`CODEC_H264`]）、
//! **2 = Opus 音频帧**（[`CODEC_OPUS`]，见 [`media_packet_from_opus`]）。音频没有
//! 音频专用字段，复用 `MediaPacket.width` / `height`：`width = channels`、
//! `height = frame_duration_ms`（48 kHz 固定）；`flags` 恒 0。
//! 收端把 codec=2 的帧交付为 [`Incoming::Audio`]（[`OpusFrame`]，不解码），
//! codec=1 仍走 `VideoDecoder` → [`Incoming::Video`]。

use sglink_audio::{AudioConfig, SAMPLE_RATE};
use sglink_interconnect::channel::{InputEvent, LinkMessage, MediaPacket};
use sglink_media::{EncodedFrame, YuvFrame};

use crate::error::StreamError;

/// [`MediaPacket::codec`] 的取值：1 = H.264 Annex-B（与 `sglink-interconnect` 一致）。
pub const CODEC_H264: u8 = 1;

/// [`MediaPacket::codec`] 的取值：2 = Opus 音频帧（48 kHz，一个包 = 一帧）。
///
/// 字段映射见 [`media_packet_from_opus`]：`width = channels`、`height = frame_duration_ms`。
pub const CODEC_OPUS: u8 = 2;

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

/// 把一帧已编码的 Opus 包打成线上 [`MediaPacket`]（`codec = CODEC_OPUS`）。
///
/// `MediaPacket` 没有音频专用字段，约定复用：
///
/// | `MediaPacket` 字段 | 音频含义 |
/// |---|---|
/// | `codec` | [`CODEC_OPUS`]（2） |
/// | `flags` | 0（音频没有关键帧概念） |
/// | `width` | `config.channels`（1 或 2） |
/// | `height` | `config.frame_duration_ms`（5 / 10 / 20 / 40 / 60） |
/// | `pts_ms` | 发送端时间戳（毫秒，原样透传） |
/// | `payload` | 原始 Opus 包（一个帧；默认 20 ms） |
///
/// # Errors
///
/// `config` 非法（非 48 kHz / 声道不是 1–2 / 不支持帧长）或 `packet` 为空 →
/// [`StreamError::Protocol`]。
pub fn media_packet_from_opus(
    config: AudioConfig,
    packet: Vec<u8>,
    pts_ms: u64,
) -> Result<MediaPacket, StreamError> {
    config
        .validate()
        .map_err(|error| StreamError::Protocol(format!("invalid Opus audio config: {error}")))?;
    if packet.is_empty() {
        return Err(StreamError::Protocol(
            "empty Opus audio packet (a frame needs at least 1 byte)".to_owned(),
        ));
    }
    let frame_duration_ms = u16::try_from(config.frame_duration_ms).map_err(|_| {
        StreamError::Protocol(format!(
            "frame duration {} ms does not fit MediaPacket::height (u16)",
            config.frame_duration_ms
        ))
    })?;
    Ok(MediaPacket {
        codec: CODEC_OPUS,
        flags: 0,
        width: config.channels,
        height: frame_duration_ms,
        pts_ms,
        payload: packet,
    })
}

/// 把 `codec = 2` 的 [`MediaPacket`] 还原为 [`OpusFrame`]（校验音频元数据与负载）。
///
/// `sequence` 由接收端按到达顺序分配（从 0 起）。
pub(crate) fn opus_frame_from_media(
    packet: MediaPacket,
    sequence: u64,
) -> Result<OpusFrame, StreamError> {
    let config = AudioConfig::new(SAMPLE_RATE, packet.width, u32::from(packet.height));
    config.validate().map_err(|error| {
        StreamError::Protocol(format!(
            "invalid Opus audio metadata (width/channels={}, height/frame_duration_ms={}): {error}",
            packet.width, packet.height
        ))
    })?;
    if packet.payload.is_empty() {
        return Err(StreamError::Protocol(
            "empty Opus audio packet (a frame needs at least 1 byte)".to_owned(),
        ));
    }
    Ok(OpusFrame {
        packet: packet.payload,
        pts_ms: packet.pts_ms,
        config,
        sequence,
    })
}

/// 接收端收到的一帧 Opus 音频（`MediaPacket.codec = 2`，**未解码**的原始包）。
///
/// 用 `sglink_audio::OpusDecoder::decode(Some(&frame.packet), frame.config.samples_per_frame())`
/// 解码；丢包时用 `decode(None, ...)` 做 PLC。本 crate 不依赖具体解码器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpusFrame {
    /// 原始 Opus 包（一个音频帧，默认 20 ms）。
    pub packet: Vec<u8>,
    /// 发送端时间戳（毫秒，原样透传）。
    pub pts_ms: u64,
    /// 音频帧格式：48 kHz、1 / 2 声道、5–60 ms。
    pub config: AudioConfig,
    /// 本接收端收到的音频帧序号，从 0 开始单调递增（按到达顺序）。
    pub sequence: u64,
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
    /// 一帧已解码的视频（`LinkMessage::Media`，codec=1，经 `VideoDecoder` 解码）。
    Video(DecodedFrame),
    /// 一帧 Opus 音频（`LinkMessage::Media`，codec=2；原始包，未解码）。
    Audio(OpusFrame),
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
    fn opus_packets_map_to_media_packets_and_roundtrip() {
        let config = AudioConfig::mono();
        let packet = vec![0x78, 0x01, 0x02, 0x03, 0x04];
        let media = media_packet_from_opus(config, packet.clone(), 40).expect("opus media");
        assert_eq!(media.codec, CODEC_OPUS);
        assert_eq!(media.flags, 0);
        assert_eq!(media.width, 1, "width carries channels");
        assert_eq!(media.height, 20, "height carries frame duration in ms");
        assert_eq!(media.pts_ms, 40);
        assert_eq!(media.payload, packet);

        let message = LinkMessage::Media(media);
        let frame = message.to_frame().expect("encode audio frame");
        let decoded = LinkMessage::from_frame(&frame).expect("decode audio frame");
        assert_eq!(decoded, message);

        // 40 ms / 立体声同样映射正确。
        let stereo_40ms = AudioConfig::new(48_000, 2, 40);
        let media = media_packet_from_opus(stereo_40ms, vec![0xaa; 100], 80).expect("stereo 40ms");
        assert_eq!(
            (media.codec, media.width, media.height),
            (CODEC_OPUS, 2, 40)
        );

        // 还原为 OpusFrame（接收端内部路径）。
        let frame = opus_frame_from_media(
            media_packet_from_opus(config, packet.clone(), 40).unwrap(),
            7,
        )
        .expect("opus frame");
        assert_eq!(frame.packet, packet);
        assert_eq!(frame.pts_ms, 40);
        assert_eq!(frame.config, config);
        assert_eq!(frame.sequence, 7);
    }

    #[test]
    fn invalid_opus_packets_are_rejected() {
        // 非法 config / 空包：发送侧转换报 Protocol。
        let err = media_packet_from_opus(AudioConfig::new(44_100, 2, 20), vec![1], 0)
            .expect_err("44.1 kHz audio config must be rejected");
        assert!(matches!(err, StreamError::Protocol(_)));
        let err = media_packet_from_opus(AudioConfig::new(48_000, 3, 20), vec![1], 0)
            .expect_err("3 channels must be rejected");
        assert!(matches!(err, StreamError::Protocol(_)));
        let err = media_packet_from_opus(AudioConfig::mono(), Vec::new(), 0)
            .expect_err("empty Opus packet must be rejected");
        assert!(matches!(err, StreamError::Protocol(_)));

        // 收端元数据校验：width/height 不是合法音频配置、空负载都报 Protocol。
        let bad_channels = MediaPacket {
            codec: CODEC_OPUS,
            flags: 0,
            width: 3,
            height: 20,
            pts_ms: 0,
            payload: vec![1],
        };
        let err = opus_frame_from_media(bad_channels, 0).expect_err("3 channels metadata");
        assert!(matches!(err, StreamError::Protocol(_)));

        let bad_duration = MediaPacket {
            codec: CODEC_OPUS,
            flags: 0,
            width: 1,
            height: 25,
            pts_ms: 0,
            payload: vec![1],
        };
        let err = opus_frame_from_media(bad_duration, 0).expect_err("25 ms metadata");
        assert!(matches!(err, StreamError::Protocol(_)));

        let empty_payload = MediaPacket {
            codec: CODEC_OPUS,
            flags: 0,
            width: 1,
            height: 20,
            pts_ms: 0,
            payload: Vec::new(),
        };
        let err = opus_frame_from_media(empty_payload, 0).expect_err("empty audio payload");
        assert!(matches!(err, StreamError::Protocol(_)));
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
