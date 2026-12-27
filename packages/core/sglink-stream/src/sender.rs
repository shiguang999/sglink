// SPDX-License-Identifier: AGPL-3.0-or-later
//! 发送侧：`YuvFrame` → [`VideoEncoder`] → [`MediaPacket`] → `LinkMessage::Media`
//! → [`Connection::send_bytes`]；Opus 音频帧（`MediaPacket.codec = 2`）；以及
//! `InputEvent` 的发送辅助。
//!
//! 协议见 [`crate`] 与 `README.md`：每帧编码为 Annex-B，包成
//! `uleb128(len) || CBOR(LinkMessage)` 二进制帧，经 flow 的 DataChannel 发送。
//! **不要**与 `Connection::Relay` 的裸 `LinkMessage` framing 混用：本 crate 始终走
//! `Connection::send_bytes` / `recv*`（RTC 直接 binary；中继自动加/去 `0x02` 标记）。

use serde::{Deserialize, Serialize};
use sglink_audio::AudioConfig;
use sglink_flow::Connection;
use sglink_interconnect::channel::{InputEvent, LinkMessage};
use sglink_media::{VideoEncoder, VideoEncoderConfig, YuvFrame};

use crate::error::StreamError;
use crate::protocol::{media_packet_from_encoded, media_packet_from_opus};

/// 一个 [`StreamSender`] 的累计发送统计（每次 `send_video*` 返回当前快照）。
///
/// `last_*` 字段描述**最近一次成功发送**的帧；被编码器跳过的帧只增加
/// `frames_skipped`，不改变 `last_*`。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaStats {
    /// 实际发送的编码帧数（不含被跳过的帧）。
    pub frames_sent: u64,
    /// 编码器为达码率跳过、未发送的帧数（`EncodedFrameKind::Skipped`）。
    pub frames_skipped: u64,
    /// 已发送的关键帧数（`MediaPacket.flags` bit0 = 1）。
    pub keyframes_sent: u64,
    /// 已发送的 Annex-B 负载总字节数（`MediaPacket.payload` 之和）。
    pub payload_bytes_sent: u64,
    /// 已发送的整帧字节数（含 ULEB128 长度与 CBOR 封装，即传给 `send_bytes` 的长度）。
    pub wire_bytes_sent: u64,
    /// 最近一次发送帧的 Annex-B 负载字节数。
    pub last_payload_bytes: usize,
    /// 最近一次发送帧的 PTS（毫秒）。
    pub last_pts_ms: u64,
    /// 最近一次发送帧的编码器帧序号（`EncodedFrame::frame_index`）。
    pub last_frame_index: u64,
    /// 最近一次发送帧是否为关键帧。
    pub last_was_keyframe: bool,
}

/// 音频发送统计（[`StreamSender::send_audio`] / [`StreamSender::send_audio_at`] 累计；与视频的 [`MediaStats`] 独立）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioStats {
    /// 实际发送的 Opus 音频帧数。
    pub frames_sent: u64,
    /// 已发送的 Opus 负载总字节数（`MediaPacket.payload` 之和）。
    pub payload_bytes_sent: u64,
    /// 已发送的整帧字节数（含 ULEB128 长度与 CBOR 封装）。
    pub wire_bytes_sent: u64,
    /// 最近一次发送帧的 Opus 负载字节数。
    pub last_payload_bytes: usize,
    /// 最近一次发送帧的 PTS（毫秒）。
    pub last_pts_ms: u64,
}

/// 屏幕流发送端：持有 [`VideoEncoder`] 与下一帧的自动 PTS（视频 / 音频各一条时间线）。
///
/// `send_video` 按编码器配置的 fps 自动分配 PTS：首帧 0，之后每帧
/// `max(1, 1000 / fps)` 毫秒递增（30 fps → 0, 33, 66, …）。需要精确控制时用
/// [`StreamSender::send_video_at`]。
///
/// `send_audio` 发送**已编码**的 Opus 包（`sglink-audio` 编码），自动 PTS 首帧 0，
/// 之后按 `config.frame_duration_ms`（默认 20 ms）递增；包内帧长 / 声道来自 `config`。
/// 音频与视频的 PTS 互相独立（`next_pts_ms` / `next_audio_pts_ms`）。
#[derive(Debug)]
pub struct StreamSender {
    encoder: VideoEncoder,
    next_pts_ms: u64,
    stats: MediaStats,
    next_audio_pts_ms: u64,
    audio_stats: AudioStats,
}

impl StreamSender {
    /// 用已配置好的编码器创建发送端。
    ///
    /// PTS 步长按 `encoder.config().fps` 计算；之后通过
    /// [`StreamSender::encoder_mut`] 改 fps 会自动跟随新值（`next_pts_ms` 保留）。
    #[must_use]
    pub fn new(encoder: VideoEncoder) -> Self {
        Self {
            encoder,
            next_pts_ms: 0,
            stats: MediaStats::default(),
            next_audio_pts_ms: 0,
            audio_stats: AudioStats::default(),
        }
    }

    /// 按 [`VideoEncoderConfig`] 创建编码器与发送端。
    ///
    /// # Errors
    ///
    /// 编码器配置非法或 OpenH264 初始化失败时返回 [`StreamError::Media`]。
    pub fn from_config(config: VideoEncoderConfig) -> Result<Self, StreamError> {
        Ok(Self::new(VideoEncoder::new(config)?))
    }

    /// 底层编码器（只读；可查看 `config()` 等）。
    #[must_use]
    pub fn encoder(&self) -> &VideoEncoder {
        &self.encoder
    }

    /// 底层编码器（可变；例如 `force_keyframe()` / `apply_qos_target()` / `set_fps()`）。
    pub fn encoder_mut(&mut self) -> &mut VideoEncoder {
        &mut self.encoder
    }

    /// 当前累计视频统计。
    #[must_use]
    pub const fn stats(&self) -> MediaStats {
        self.stats
    }

    /// 当前累计音频统计（[`StreamSender::send_audio`] / [`StreamSender::send_audio_at`]）。
    #[must_use]
    pub const fn audio_stats(&self) -> AudioStats {
        self.audio_stats
    }

    /// 下一帧 `send_audio` 将使用的音频 PTS（毫秒）；首帧 0，按帧长推进。
    #[must_use]
    pub const fn next_audio_pts_ms(&self) -> u64 {
        self.next_audio_pts_ms
    }

    /// 下一帧 `send_video` 将使用的 PTS（毫秒）。
    #[must_use]
    pub const fn next_pts_ms(&self) -> u64 {
        self.next_pts_ms
    }

    /// 自动 PTS 步长（毫秒）：`max(1, 1000 / fps)`，随编码器当前 fps 变化。
    #[must_use]
    pub fn pts_step_ms(&self) -> u64 {
        let fps = self.encoder.config().fps.max(1);
        (1000 / u64::from(fps)).max(1)
    }

    /// 编码并发送一帧：`frame → VideoEncoder::encode → MediaPacket → LinkMessage::Media`
    /// → `Connection::send_bytes`。
    ///
    /// PTS 自动取 [`StreamSender::next_pts_ms`] 并推进。若编码器为达码率跳过了该帧
    /// （`EncodedFrameKind::Skipped`），不发送、只增加 `frames_skipped`，返回 `Ok(stats)`
    /// （调用方可用 `stats.frames_sent` 是否增加判断是否真的发出）。
    ///
    /// # Errors
    ///
    /// 编码失败（[`StreamError::Media`]）、帧过大（[`StreamError::Frame`]）或
    /// flow 发送失败（[`StreamError::Flow`]）。
    pub async fn send_video(
        &mut self,
        conn: &mut Connection,
        frame: &YuvFrame,
    ) -> Result<MediaStats, StreamError> {
        let pts_ms = self.next_pts_ms;
        self.send_video_at(conn, frame, pts_ms).await
    }

    /// 同 [`StreamSender::send_video`]，但显式指定 PTS（毫秒）。
    ///
    /// 发送后把 `next_pts_ms` 设为 `pts_ms + pts_step_ms()`（饱和加法），
    /// 便于混合使用两种入口。
    ///
    /// # Errors
    ///
    /// 同 [`StreamSender::send_video`]。
    pub async fn send_video_at(
        &mut self,
        conn: &mut Connection,
        frame: &YuvFrame,
        pts_ms: u64,
    ) -> Result<MediaStats, StreamError> {
        let step = self.pts_step_ms();
        let encoded = self.encoder.encode(frame)?;
        // 无论是否被跳过，下一帧的自动 PTS 都从本次 PTS 继续推进。
        self.next_pts_ms = pts_ms.saturating_add(step);

        if encoded.is_skipped() {
            self.stats.frames_skipped += 1;
            return Ok(self.stats);
        }

        let frame_index = encoded.frame_index;
        let keyframe = encoded.is_keyframe();
        let payload_len = encoded.len();
        let packet = media_packet_from_encoded(encoded, pts_ms)?;
        let wire = LinkMessage::Media(packet).to_frame()?;
        conn.send_bytes(&wire).await?;

        self.stats.frames_sent += 1;
        if keyframe {
            self.stats.keyframes_sent += 1;
        }
        self.stats.payload_bytes_sent += payload_len as u64;
        self.stats.wire_bytes_sent += wire.len() as u64;
        self.stats.last_payload_bytes = payload_len;
        self.stats.last_pts_ms = pts_ms;
        self.stats.last_frame_index = frame_index;
        self.stats.last_was_keyframe = keyframe;
        Ok(self.stats)
    }

    /// 发送一帧已编码的 Opus 包（自动 PTS：`0, frame_duration_ms, 2×…`）。
    ///
    /// 包由 `sglink-audio::OpusEncoder` 编码；本函数只负责 `MediaPacket{codec:2}` 打包
    /// 与发送。`config` 必须与编码器一致（48 kHz、1/2 声道、5–60 ms 帧长），`packet`
    /// 非空。音频 PTS 独立于视频 PTS 时间线。
    ///
    /// # Errors
    ///
    /// 音频配置非法 / 空包 → [`StreamError::Protocol`]；整帧超过 256 KiB →
    /// [`StreamError::Frame`]；发送失败 → [`StreamError::Flow`]。
    pub async fn send_audio(
        &mut self,
        conn: &mut Connection,
        packet: &[u8],
        config: AudioConfig,
    ) -> Result<AudioStats, StreamError> {
        let pts_ms = self.next_audio_pts_ms;
        self.send_audio_at(conn, packet, config, pts_ms).await
    }

    /// 同 [`StreamSender::send_audio`]，但显式指定 PTS（毫秒）。
    ///
    /// 发送后把 `next_audio_pts_ms` 设为 `pts_ms + config.frame_duration_ms`（饱和加法）。
    ///
    /// # Errors
    ///
    /// 同 [`StreamSender::send_audio`]。
    pub async fn send_audio_at(
        &mut self,
        conn: &mut Connection,
        packet: &[u8],
        config: AudioConfig,
        pts_ms: u64,
    ) -> Result<AudioStats, StreamError> {
        let payload_len = packet.len();
        let media = media_packet_from_opus(config, packet.to_vec(), pts_ms)?;
        let wire = LinkMessage::Media(media).to_frame()?;
        conn.send_bytes(&wire).await?;

        self.next_audio_pts_ms = pts_ms.saturating_add(u64::from(config.frame_duration_ms));
        self.audio_stats.frames_sent += 1;
        self.audio_stats.payload_bytes_sent += payload_len as u64;
        self.audio_stats.wire_bytes_sent += wire.len() as u64;
        self.audio_stats.last_payload_bytes = payload_len;
        self.audio_stats.last_pts_ms = pts_ms;
        Ok(self.audio_stats)
    }

    /// 发送一条输入事件（委托给自由函数 [`send_input`]）。
    ///
    /// # Errors
    ///
    /// 同 [`send_input`]。
    pub async fn send_input(
        &mut self,
        conn: &mut Connection,
        event: &InputEvent,
    ) -> Result<usize, StreamError> {
        send_input(conn, event).await
    }
}

/// 发送一帧 Opus 音频（无状态便捷函数；PTS 由调用方给出）。
///
/// 与 [`StreamSender::send_audio_at`] 相同，但不维护自动 PTS / 统计；适合临时发一帧
/// 或没有视频编码器的纯音频发送端。返回整帧字节数（含 ULEB128 + CBOR 封装）。
///
/// # Errors
///
/// 音频配置非法 / 空包 → [`StreamError::Protocol`]；整帧超过 256 KiB →
/// [`StreamError::Frame`]；发送失败 → [`StreamError::Flow`]。
pub async fn send_opus_frame(
    conn: &mut Connection,
    packet: &[u8],
    config: AudioConfig,
    pts_ms: u64,
) -> Result<usize, StreamError> {
    let media = media_packet_from_opus(config, packet.to_vec(), pts_ms)?;
    let wire = LinkMessage::Media(media).to_frame()?;
    conn.send_bytes(&wire).await?;
    Ok(wire.len())
}

/// 发送一条任意 [`LinkMessage`]：`to_frame()` → `Connection::send_bytes`。
///
/// 返回整帧字节数（含 ULEB128 长度与 CBOR 封装）。
///
/// # Errors
///
/// 帧编码失败（[`StreamError::Frame`]，例如超过 256 KiB）或发送失败
/// （[`StreamError::Flow`]）。
pub async fn send_link_message(
    conn: &mut Connection,
    message: &LinkMessage,
) -> Result<usize, StreamError> {
    let frame = message.to_frame()?;
    conn.send_bytes(&frame).await?;
    Ok(frame.len())
}

/// 发送一条反向控制输入事件：`LinkMessage::Input(event).to_frame()` →
/// `Connection::send_bytes`。
///
/// 返回整帧字节数。接收端用 [`crate::StreamReceiver::next_message`] 或
/// [`crate::StreamReceiver::recv_input`] 取回（[`crate::Incoming::Input`]）。
///
/// # Errors
///
/// 帧编码失败（[`StreamError::Frame`]）或发送失败（[`StreamError::Flow`]）。
pub async fn send_input(conn: &mut Connection, event: &InputEvent) -> Result<usize, StreamError> {
    send_link_message(conn, &LinkMessage::Input(event.clone())).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sglink_media::{H264Profile, YuvFrame};

    fn encoder(fps: u32) -> VideoEncoder {
        VideoEncoder::new(
            VideoEncoderConfig::new(320, 240, fps, 1_000_000)
                .with_skip_frames(false)
                .with_profile(H264Profile::High),
        )
        .expect("create encoder")
    }

    #[test]
    fn pts_step_follows_encoder_fps() {
        let mut sender = StreamSender::new(encoder(30));
        assert_eq!(sender.next_pts_ms(), 0);
        assert_eq!(sender.pts_step_ms(), 33);
        assert_eq!(sender.encoder().config().fps, 30);

        // fps 变化（重建编码器）后步长自动跟随；next_pts_ms 保留。
        sender.encoder_mut().set_fps(60).expect("set_fps(60)");
        assert_eq!(sender.pts_step_ms(), 16);
        assert_eq!(sender.next_pts_ms(), 0);

        let sender = StreamSender::from_config(
            VideoEncoderConfig::new(320, 240, 15, 1_000_000).with_skip_frames(false),
        )
        .expect("sender from config");
        assert_eq!(sender.pts_step_ms(), 66);
        assert_eq!(sender.stats(), MediaStats::default());
    }

    #[test]
    fn media_stats_serde_roundtrip_and_partial_json() {
        let stats = MediaStats {
            frames_sent: 8,
            frames_skipped: 1,
            keyframes_sent: 2,
            payload_bytes_sent: 4096,
            wire_bytes_sent: 4400,
            last_payload_bytes: 512,
            last_pts_ms: 231,
            last_frame_index: 7,
            last_was_keyframe: false,
        };
        let json = serde_json::to_string(&stats).expect("serialize stats");
        let decoded: MediaStats = serde_json::from_str(&json).expect("deserialize stats");
        assert_eq!(decoded, stats);

        // 缺省字段回落到 Default（`#[serde(default)]`）。
        let partial: MediaStats = serde_json::from_str(r#"{"frames_sent":3}"#).expect("partial");
        assert_eq!(partial.frames_sent, 3);
        assert_eq!(partial.frames_skipped, 0);
        assert_eq!(
            partial,
            MediaStats {
                frames_sent: 3,
                ..Default::default()
            }
        );
    }

    #[test]
    fn encode_works_through_public_encoder_accessor() {
        // 发送前的编码能力仍可经 encoder_mut 使用（例如 QoS 重建后强制关键帧）。
        let mut sender = StreamSender::new(encoder(30));
        let frame = YuvFrame::test_pattern(320, 240, 0);
        let encoded = sender.encoder_mut().encode(&frame).expect("encode");
        assert!(encoded.is_keyframe());
        sender.encoder_mut().force_keyframe();
    }
}
