// SPDX-License-Identifier: AGPL-3.0-or-later
//! 接收侧：`Connection::recv*` → `Message::Bytes` → `LinkMessage::from_frame`
//! → `Media` 按 `codec` 分派（1 = H.264 经 [`VideoDecoder`] 解码；2 = Opus 音频原样
//! 交付为 [`Incoming::Audio`]）/ `Input` 原样交付 / 其它 `LinkMessage` 作为
//! [`Incoming::Other`]。
//!
//! 入站 API 分两类：
//!
//! - [`StreamReceiver::next_message`] / [`StreamReceiver::next_message_timeout`]：
//!   按到达顺序返回下一条 [`Incoming`]（`Video` / `Audio` / `Input` / `Other`）；
//! - [`StreamReceiver::recv_video`] / [`StreamReceiver::recv_audio`] /
//!   [`StreamReceiver::recv_input`]（及 `_timeout` 变体）：只等待指定类型，期间读到的
//!   不匹配消息会缓存在内部队列里，之后由 `next_message`（或对应类型的 `recv_*`）
//!   按到达顺序交付，不会丢失。

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sglink_flow::{Connection, FlowError, Message};
use sglink_interconnect::channel::{InputEvent, LinkMessage, MediaPacket};
use sglink_media::VideoDecoder;

use crate::error::StreamError;
use crate::protocol::{
    CODEC_H264, CODEC_OPUS, DecodedFrame, Incoming, OpusFrame, opus_frame_from_media,
};

/// 一个 [`StreamReceiver`] 的累计接收统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReceiverStats {
    /// 收到的 H.264 视频 `LinkMessage::Media`（codec=1）帧数（含未能解出画面的帧，如仅 SPS/PPS）。
    pub frames_received: u64,
    /// 成功解码并交付的视频帧数（`Incoming::Video` / `recv_video` 返回的帧）。
    pub frames_decoded: u64,
    /// 收到的 Opus 音频 `LinkMessage::Media`（codec=2）帧数（`Incoming::Audio`）。
    pub audio_frames_received: u64,
    /// 收到的媒体帧中 `MediaPacket.flags` bit0 标记为关键帧的数量。
    pub keyframes_received: u64,
    /// 收到但 `VideoDecoder::decode` 返回 `Ok(None)` 的媒体帧数（例如仅参数集）。
    pub undecoded_media: u64,
    /// 收到的 `LinkMessage::Input` 事件数。
    pub input_events: u64,
    /// 收到的其它 `LinkMessage` 数（`Chat` / `Pong` / `Event` …）。
    pub other_messages: u64,
    /// 从连接收到的二进制帧总字节数（`Message::Bytes` 长度之和）。
    pub wire_bytes_received: u64,
}

/// 屏幕流接收端：持有 [`VideoDecoder`] 与不匹配消息的缓存队列。
#[derive(Debug)]
pub struct StreamReceiver {
    decoder: VideoDecoder,
    pending: VecDeque<Incoming>,
    stats: ReceiverStats,
}

impl StreamReceiver {
    /// 创建接收端（初始化 OpenH264 解码器）。
    ///
    /// # Errors
    ///
    /// 解码器初始化失败时返回 [`StreamError::Media`]。
    pub fn new() -> Result<Self, StreamError> {
        Ok(Self {
            decoder: VideoDecoder::new()?,
            pending: VecDeque::new(),
            stats: ReceiverStats::default(),
        })
    }

    /// 当前累计统计。
    #[must_use]
    pub const fn stats(&self) -> ReceiverStats {
        self.stats
    }

    /// 内部缓存中尚未交付的消息数（`recv_video` / `recv_input` 跳过并暂存的消息）。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// 读取下一条入站消息（阻塞直到有数据或对端关闭）。
    ///
    /// 返回 `Ok(None)` 表示对端关闭/连接结束。媒体帧会先经 `VideoDecoder` 解码；
    /// 若解码器返回 `Ok(None)`（例如只收到 SPS/PPS）则继续读下一条。
    ///
    /// # Errors
    ///
    /// flow 错误、帧解码错误、未知 codec、文本消息（协议只使用二进制帧）等。
    pub async fn next_message(
        &mut self,
        conn: &mut Connection,
    ) -> Result<Option<Incoming>, StreamError> {
        self.next_message_deadline(conn, None).await
    }

    /// 同 [`StreamReceiver::next_message`]，但整个等待过程有 `timeout` 上限。
    ///
    /// # Errors
    ///
    /// 超时返回 [`StreamError::Timeout`]；其它同 [`StreamReceiver::next_message`]。
    pub async fn next_message_timeout(
        &mut self,
        conn: &mut Connection,
        timeout: Duration,
    ) -> Result<Option<Incoming>, StreamError> {
        self.next_message_deadline(conn, Some((Instant::now() + timeout, timeout)))
            .await
    }

    /// 等待下一帧视频并解码；期间读到的 `Input` / `Other` 会缓存在内部队列。
    ///
    /// 返回 `Ok(None)` 表示对端关闭。若缓存里已有视频帧则立即返回。
    ///
    /// # Errors
    ///
    /// 同 [`StreamReceiver::next_message`]。
    pub async fn recv_video(
        &mut self,
        conn: &mut Connection,
    ) -> Result<Option<DecodedFrame>, StreamError> {
        self.recv_video_deadline(conn, None).await
    }

    /// 同 [`StreamReceiver::recv_video`]，但整个等待过程有 `timeout` 上限。
    ///
    /// # Errors
    ///
    /// 超时返回 [`StreamError::Timeout`]；其它同 [`StreamReceiver::next_message`]。
    pub async fn recv_video_timeout(
        &mut self,
        conn: &mut Connection,
        timeout: Duration,
    ) -> Result<Option<DecodedFrame>, StreamError> {
        self.recv_video_deadline(conn, Some((Instant::now() + timeout, timeout)))
            .await
    }

    /// 等待下一帧 Opus 音频（`Incoming::Audio`）；期间读到的视频 / 输入 / 其它消息会
    /// 缓存在内部队列（不丢）。
    ///
    /// 返回 `Ok(None)` 表示对端关闭；若缓存里已有音频帧则立即返回。
    ///
    /// # Errors
    ///
    /// 同 [`StreamReceiver::next_message`]。
    pub async fn recv_audio(
        &mut self,
        conn: &mut Connection,
    ) -> Result<Option<OpusFrame>, StreamError> {
        self.recv_audio_deadline(conn, None).await
    }

    /// 同 [`StreamReceiver::recv_audio`]，但整个等待过程有 `timeout` 上限。
    ///
    /// # Errors
    ///
    /// 超时返回 [`StreamError::Timeout`]；其它同 [`StreamReceiver::next_message`]。
    pub async fn recv_audio_timeout(
        &mut self,
        conn: &mut Connection,
        timeout: Duration,
    ) -> Result<Option<OpusFrame>, StreamError> {
        self.recv_audio_deadline(conn, Some((Instant::now() + timeout, timeout)))
            .await
    }

    /// 等待下一条输入事件；期间读到的视频帧 / 其它消息会缓存在内部队列。
    ///
    /// 返回 `Ok(None)` 表示对端关闭。
    ///
    /// # Errors
    ///
    /// 同 [`StreamReceiver::next_message`]。
    pub async fn recv_input(
        &mut self,
        conn: &mut Connection,
    ) -> Result<Option<InputEvent>, StreamError> {
        self.recv_input_deadline(conn, None).await
    }

    /// 同 [`StreamReceiver::recv_input`]，但整个等待过程有 `timeout` 上限。
    ///
    /// # Errors
    ///
    /// 超时返回 [`StreamError::Timeout`]；其它同 [`StreamReceiver::next_message`]。
    pub async fn recv_input_timeout(
        &mut self,
        conn: &mut Connection,
        timeout: Duration,
    ) -> Result<Option<InputEvent>, StreamError> {
        self.recv_input_deadline(conn, Some((Instant::now() + timeout, timeout)))
            .await
    }

    async fn next_message_deadline(
        &mut self,
        conn: &mut Connection,
        deadline: Option<(Instant, Duration)>,
    ) -> Result<Option<Incoming>, StreamError> {
        if let Some(item) = self.pending.pop_front() {
            return Ok(Some(item));
        }
        self.read_from_connection(conn, deadline).await
    }

    async fn recv_video_deadline(
        &mut self,
        conn: &mut Connection,
        deadline: Option<(Instant, Duration)>,
    ) -> Result<Option<DecodedFrame>, StreamError> {
        // 先看缓存里是否已有视频帧（例如之前调用 recv_input 时暂存的）。
        if let Some(Incoming::Video(frame)) =
            self.take_pending(|item| matches!(item, Incoming::Video(_)))
        {
            return Ok(Some(frame));
        }
        loop {
            match self.read_from_connection(conn, deadline).await? {
                None => return Ok(None),
                Some(Incoming::Video(frame)) => return Ok(Some(frame)),
                Some(other) => self.pending.push_back(other),
            }
        }
    }

    async fn recv_audio_deadline(
        &mut self,
        conn: &mut Connection,
        deadline: Option<(Instant, Duration)>,
    ) -> Result<Option<OpusFrame>, StreamError> {
        // 先看缓存里是否已有音频帧（例如之前调用 recv_video / recv_input 时暂存的）。
        if let Some(Incoming::Audio(frame)) =
            self.take_pending(|item| matches!(item, Incoming::Audio(_)))
        {
            return Ok(Some(frame));
        }
        loop {
            match self.read_from_connection(conn, deadline).await? {
                None => return Ok(None),
                Some(Incoming::Audio(frame)) => return Ok(Some(frame)),
                Some(other) => self.pending.push_back(other),
            }
        }
    }

    async fn recv_input_deadline(
        &mut self,
        conn: &mut Connection,
        deadline: Option<(Instant, Duration)>,
    ) -> Result<Option<InputEvent>, StreamError> {
        if let Some(Incoming::Input(event)) =
            self.take_pending(|item| matches!(item, Incoming::Input(_)))
        {
            return Ok(Some(event));
        }
        loop {
            match self.read_from_connection(conn, deadline).await? {
                None => return Ok(None),
                Some(Incoming::Input(event)) => return Ok(Some(event)),
                Some(other) => self.pending.push_back(other),
            }
        }
    }

    /// 从缓存队列中取走第一条满足 `pred` 的消息（保持其余消息顺序）。
    fn take_pending(&mut self, pred: impl Fn(&Incoming) -> bool) -> Option<Incoming> {
        let index = self.pending.iter().position(pred)?;
        self.pending.remove(index)
    }

    /// 从连接读取下一条消息，直到产出一个可交付的 [`Incoming`]（或对端关闭）。
    async fn read_from_connection(
        &mut self,
        conn: &mut Connection,
        deadline: Option<(Instant, Duration)>,
    ) -> Result<Option<Incoming>, StreamError> {
        loop {
            let Some(message) = recv_raw(conn, deadline).await? else {
                return Ok(None);
            };
            let Message::Bytes(bytes) = message else {
                return Err(StreamError::Protocol(
                    "expected a binary LinkMessage frame, got a text message".to_owned(),
                ));
            };
            self.stats.wire_bytes_received += bytes.len() as u64;
            let message = LinkMessage::from_frame(&bytes)?;
            if let Some(incoming) = self.handle_link_message(message)? {
                return Ok(Some(incoming));
            }
        }
    }

    /// 分类并处理一条已解帧的 `LinkMessage`。
    ///
    /// 返回 `Ok(None)` 仅当媒体帧未解出画面（例如只含 SPS/PPS），调用方应继续读取。
    fn handle_link_message(
        &mut self,
        message: LinkMessage,
    ) -> Result<Option<Incoming>, StreamError> {
        match message {
            LinkMessage::Media(packet) => self.decode_media(packet),
            LinkMessage::Input(event) => {
                self.stats.input_events += 1;
                Ok(Some(Incoming::Input(event)))
            }
            other => {
                self.stats.other_messages += 1;
                Ok(Some(Incoming::Other(other)))
            }
        }
    }

    fn decode_media(&mut self, packet: MediaPacket) -> Result<Option<Incoming>, StreamError> {
        match packet.codec {
            CODEC_H264 => self.decode_video(packet),
            CODEC_OPUS => self.decode_audio(packet),
            other => Err(StreamError::Protocol(format!(
                "unsupported media codec {other} (supported: 1 = H.264 Annex-B, 2 = Opus audio)"
            ))),
        }
    }

    /// codec=2：校验音频元数据并交付原始 Opus 包（不在这里解码）。
    ///
    /// 校验失败（声道 / 帧长非法、空包）时不增加任何音频统计。
    fn decode_audio(&mut self, packet: MediaPacket) -> Result<Option<Incoming>, StreamError> {
        let sequence = self.stats.audio_frames_received;
        let frame = opus_frame_from_media(packet, sequence)?;
        self.stats.audio_frames_received += 1;
        Ok(Some(Incoming::Audio(frame)))
    }

    fn decode_video(&mut self, packet: MediaPacket) -> Result<Option<Incoming>, StreamError> {
        self.stats.frames_received += 1;
        if packet.is_keyframe() {
            self.stats.keyframes_received += 1;
        }
        let payload_len = packet.payload.len();
        let Some(yuv) = self.decoder.decode(&packet.payload)? else {
            self.stats.undecoded_media += 1;
            return Ok(None);
        };
        let width = u32::try_from(yuv.width).map_err(|_| {
            StreamError::Protocol(format!("decoded width {} does not fit u32", yuv.width))
        })?;
        let height = u32::try_from(yuv.height).map_err(|_| {
            StreamError::Protocol(format!("decoded height {} does not fit u32", yuv.height))
        })?;
        self.stats.frames_decoded += 1;
        let sequence = self.stats.frames_decoded - 1;
        Ok(Some(Incoming::Video(DecodedFrame {
            yuv,
            width,
            height,
            keyframe: packet.is_keyframe(),
            pts_ms: packet.pts_ms,
            codec: packet.codec,
            payload_len,
            sequence,
        })))
    }
}

/// 带可选截止时间地从 flow 连接读一条消息。
///
/// `deadline` 为 `Some((instant, total_timeout))` 时，整个调用（含内部重试循环）
/// 共享同一个截止时间；超时映射为 [`StreamError::Timeout`]。
async fn recv_raw(
    conn: &mut Connection,
    deadline: Option<(Instant, Duration)>,
) -> Result<Option<Message>, StreamError> {
    let Some((deadline, timeout)) = deadline else {
        return Ok(conn.recv().await?);
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(StreamError::Timeout {
            operation: "stream message",
            elapsed: timeout,
        });
    }
    match conn.recv_timeout(remaining).await {
        Ok(message) => Ok(message),
        Err(FlowError::Timeout { .. }) => Err(StreamError::Timeout {
            operation: "stream message",
            elapsed: timeout,
        }),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{media_packet_from_encoded, media_packet_from_opus};
    use sglink_audio::AudioConfig;
    use sglink_interconnect::channel::ChatMessage;
    use sglink_media::{VideoEncoder, VideoEncoderConfig, YuvFrame};

    fn encoder() -> VideoEncoder {
        VideoEncoder::new(VideoEncoderConfig::new(320, 240, 30, 1_000_000).with_skip_frames(false))
            .expect("create encoder")
    }

    fn luma_mae(expected: &YuvFrame, actual: &YuvFrame) -> f64 {
        assert_eq!(expected.y.len(), actual.y.len());
        let total: u64 = expected
            .y
            .iter()
            .zip(&actual.y)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        total as f64 / expected.y.len() as f64
    }

    #[test]
    fn handle_link_message_decodes_video_and_classifies_others() {
        let mut encoder = encoder();
        let mut receiver = StreamReceiver::new().expect("receiver");

        // 第 0 帧：关键帧。
        let first = encoder
            .encode(&YuvFrame::test_pattern(320, 240, 0))
            .expect("encode frame 0");
        let first_packet = media_packet_from_encoded(first, 0).expect("packet 0");
        let first_len = first_packet.payload.len();
        let incoming = receiver
            .handle_link_message(LinkMessage::Media(first_packet))
            .expect("handle frame 0")
            .expect("frame 0 decoded");
        let Incoming::Video(frame) = incoming else {
            panic!("expected Video, got {incoming:?}");
        };
        assert_eq!(frame.dimensions(), (320, 240));
        assert_eq!(frame.yuv.dimensions(), (320, 240));
        frame.yuv.validate().expect("decoded yuv valid");
        assert!(frame.keyframe, "first frame keeps its keyframe flag");
        assert_eq!(frame.pts_ms, 0);
        assert_eq!(frame.codec, CODEC_H264);
        assert_eq!(frame.payload_len, first_len);
        assert_eq!(frame.sequence, 0);
        let min = *frame.yuv.y.iter().min().expect("non-empty luma");
        let max = *frame.yuv.y.iter().max().expect("non-empty luma");
        assert!(max - min > 32, "luma range too narrow: {min}..={max}");
        let reference = YuvFrame::test_pattern(320, 240, 0);
        let mae = luma_mae(&reference, &frame.yuv);
        assert!(mae < 20.0, "luma MAE too large: {mae:.2}");

        // 第 1 帧：应为增量帧（或至少后续帧可继续解码），序号递增。
        let second = encoder
            .encode(&YuvFrame::test_pattern(320, 240, 1))
            .expect("encode frame 1");
        let second_keyframe = second.is_keyframe();
        let second_packet = media_packet_from_encoded(second, 33).expect("packet 1");
        let incoming = receiver
            .handle_link_message(LinkMessage::Media(second_packet))
            .expect("handle frame 1")
            .expect("frame 1 decoded");
        let Incoming::Video(frame) = incoming else {
            panic!("expected Video, got {incoming:?}");
        };
        assert_eq!(frame.keyframe, second_keyframe);
        assert_eq!(frame.pts_ms, 33);
        assert_eq!(frame.sequence, 1);
        assert_eq!(frame.dimensions(), (320, 240));

        // 输入事件原样交付。
        let tap = InputEvent::Tap { x: 0.25, y: 0.75 };
        assert_eq!(
            receiver
                .handle_link_message(LinkMessage::Input(tap.clone()))
                .expect("handle input"),
            Some(Incoming::Input(tap))
        );

        // 其它 LinkMessage 原样进入 Other。
        let chat = ChatMessage::new("alice", "hi", 7);
        assert_eq!(
            receiver
                .handle_link_message(LinkMessage::Chat(chat.clone()))
                .expect("handle chat"),
            Some(Incoming::Other(LinkMessage::Chat(chat)))
        );
        assert_eq!(
            receiver
                .handle_link_message(LinkMessage::Pong("keepalive".into()))
                .expect("handle pong"),
            Some(Incoming::Other(LinkMessage::Pong("keepalive".into())))
        );

        let stats = receiver.stats();
        assert_eq!(stats.frames_received, 2);
        assert_eq!(stats.frames_decoded, 2);
        assert_eq!(stats.keyframes_received, 1 + u64::from(second_keyframe));
        assert_eq!(stats.input_events, 1);
        assert_eq!(stats.other_messages, 2);
        assert_eq!(stats.undecoded_media, 0);
        assert_eq!(
            stats.wire_bytes_received, 0,
            "direct handle_* bypasses wire"
        );
    }

    #[test]
    fn empty_or_parameter_set_only_media_is_counted_as_undecoded() {
        let mut receiver = StreamReceiver::new().expect("receiver");
        let empty = MediaPacket {
            codec: CODEC_H264,
            flags: 0,
            width: 320,
            height: 240,
            pts_ms: 0,
            payload: Vec::new(),
        };
        let result = receiver
            .handle_link_message(LinkMessage::Media(empty))
            .expect("empty media is not an error");
        assert!(result.is_none(), "empty media yields no frame");
        let stats = receiver.stats();
        assert_eq!(stats.frames_received, 1);
        assert_eq!(stats.frames_decoded, 0);
        assert_eq!(stats.undecoded_media, 1);
    }

    #[test]
    fn audio_media_packets_are_delivered_as_opus_frames_without_decoding() {
        let mut receiver = StreamReceiver::new().expect("receiver");
        let config = AudioConfig::stereo();
        let packets = [vec![0x78, 0x01, 0x02], vec![0xaa, 0xbb, 0xcc, 0xdd]];
        let mut frames = Vec::new();
        for (index, packet) in packets.iter().enumerate() {
            let media = media_packet_from_opus(config, packet.clone(), 20 * index as u64)
                .expect("audio media packet");
            let incoming = receiver
                .handle_link_message(LinkMessage::Media(media))
                .expect("handle audio")
                .expect("audio frame delivered");
            let Incoming::Audio(frame) = incoming else {
                panic!("expected Audio, got {incoming:?}");
            };
            assert_eq!(
                frame.packet, *packet,
                "raw Opus packet must be forwarded unchanged"
            );
            assert_eq!(frame.config, config);
            assert_eq!(frame.pts_ms, 20 * index as u64);
            assert_eq!(frame.sequence, index as u64);
            frames.push(frame);
        }
        assert_eq!(frames.len(), 2);

        let stats = receiver.stats();
        assert_eq!(stats.audio_frames_received, 2);
        assert_eq!(
            stats.frames_received, 0,
            "audio is not counted as video frames"
        );
        assert_eq!(stats.frames_decoded, 0);
        assert_eq!(stats.undecoded_media, 0);
        assert_eq!(stats.input_events, 0);
        assert_eq!(stats.other_messages, 0);
    }

    #[test]
    fn invalid_audio_media_packets_are_protocol_errors_and_uncounted() {
        let mut receiver = StreamReceiver::new().expect("receiver");
        // 3 声道 / 25 ms / 空负载：都在元数据校验阶段被拒，且不计数。
        let invalid = [
            MediaPacket {
                codec: CODEC_OPUS,
                flags: 0,
                width: 3,
                height: 20,
                pts_ms: 0,
                payload: vec![1],
            },
            MediaPacket {
                codec: CODEC_OPUS,
                flags: 0,
                width: 1,
                height: 25,
                pts_ms: 0,
                payload: vec![1],
            },
            MediaPacket {
                codec: CODEC_OPUS,
                flags: 0,
                width: 1,
                height: 20,
                pts_ms: 0,
                payload: Vec::new(),
            },
        ];
        for packet in invalid {
            let error = receiver
                .handle_link_message(LinkMessage::Media(packet))
                .expect_err("invalid audio media must fail");
            assert!(
                matches!(error, StreamError::Protocol(_)),
                "unexpected error: {error}"
            );
        }
        assert_eq!(receiver.stats().audio_frames_received, 0);
    }

    #[test]
    fn unsupported_codec_is_a_protocol_error() {
        let mut receiver = StreamReceiver::new().expect("receiver");
        let packet = MediaPacket {
            codec: 9,
            flags: 0,
            width: 320,
            height: 240,
            pts_ms: 0,
            payload: vec![0, 0, 0, 1, 0x65],
        };
        let error = receiver
            .handle_link_message(LinkMessage::Media(packet))
            .expect_err("unknown codec must fail");
        assert!(
            matches!(error, StreamError::Protocol(ref message) if message.contains("codec 9")),
            "unexpected error: {error}"
        );
        // 未知 codec 的帧不计入任何帧统计。
        let stats = receiver.stats();
        assert_eq!(stats.frames_received, 0);
        assert_eq!(stats.frames_decoded, 0);
    }

    #[test]
    fn receiver_stats_serde_roundtrip() {
        let stats = ReceiverStats {
            frames_received: 8,
            frames_decoded: 8,
            audio_frames_received: 3,
            keyframes_received: 1,
            undecoded_media: 0,
            input_events: 2,
            other_messages: 1,
            wire_bytes_received: 12_345,
        };
        let json = serde_json::to_string(&stats).expect("serialize stats");
        let decoded: ReceiverStats = serde_json::from_str(&json).expect("deserialize stats");
        assert_eq!(decoded, stats);
        let partial: ReceiverStats =
            serde_json::from_str(r#"{"frames_decoded":4}"#).expect("partial stats");
        assert_eq!(partial.frames_decoded, 4);
        assert_eq!(partial.frames_received, 0);
    }
}
