// SPDX-License-Identifier: AGPL-3.0-or-later
//! # sglink-stream
//!
//! SgLink 屏幕流（WP7j + WP7n + WP8b/8c）：把**媒体帧**（H.264 Annex-B 视频 + Opus 音频）
//! 与**输入事件**经
//! [`sglink_flow::Connection`]（WebRTC DataChannel，L2 P2P / L4 TURN；也兼容 L3
//! 中继的 `send_bytes` 语义）端到端传输，并提供把
//! `帧源 → 编码 → 发送` / `接收 → 解码` / `输入 → 映射 → 注入` 串起来的**会话循环**
//! （[`HostSession`] / [`ControllerSession`]）。
//!
//! ```text
//! 发端（视频）：YuvFrame ──VideoEncoder::encode──▶ EncodedFrame(Annex-B)
//!        ──MediaPacket{codec:1, flags, width, height, pts_ms, payload}──
//!        ──LinkMessage::Media──▶ to_frame()（uleb128(len)||CBOR）──▶ conn.send_bytes
//! 发端（音频）：Opus 包（sglink-audio 编码）──MediaPacket{codec:2, width=channels,
//!        height=frame_duration_ms, payload=Opus}──▶ LinkMessage::Media ──▶ send_bytes
//!
//! 收端：conn.recv* ──Message::Bytes──▶ LinkMessage::from_frame
//!        ├─ Media(codec=1) ──VideoDecoder::decode──▶ DecodedFrame（I420 + 元数据）
//!        ├─ Media(codec=2) ───────────────────────▶ OpusFrame（原始包，未解码）
//!        ├─ Input  ────────────────────────────────▶ InputEvent
//!        └─ 其它   ────────────────────────────────▶ Incoming::Other(LinkMessage)
//!
//! 会话：HostSession：FrameSource → 编码 → 发送；AudioSource → Opus → send_audio；
//!                   同时 InputEvent → map → InputInjector
//!       ControllerSession：StreamReceiver → DecodedFrame / OpusFrame（可选解码 PCM）；
//!                         send_input → LinkMessage::Input
//! ```
//!
//! 对应 [实施计划 v8 · §15 S5 WP7j / §17 S6 WP7n](../../../docs/计划-v8-实施计划.md) 与
//! [连接与端口方案 v7 · 四级回落](../../../docs/连接与端口方案-v7-四级回落.md)。
//! 许可：AGPL-3.0-or-later。
//!
//! 除 [`XcapFrameSource`] 对 `sglink-media::capture::ScreenCapture` 的薄适配外，
//! 不实现采集后端、不做渲染、不打包 RTP、不实现信令/建连——这些分别属于采集层、
//! `sglink-ui`、`sglink-rtc` 与 `sglink-flow`。
//!
//! ## 快速开始
//!
//! ```
//! use sglink_interconnect::channel::InputEvent;
//! use sglink_media::{VideoEncoder, VideoEncoderConfig, YuvFrame};
//! use sglink_stream::{StreamReceiver, StreamSender, send_input};
//!
//! # async fn demo(conn: &mut sglink_flow::Connection) -> Result<(), sglink_stream::StreamError> {
//! // 发端：编码器 + 发送端（PTS 自动按 fps 推进：0, 33, 66, …）。
//! let encoder = VideoEncoder::new(
//!     VideoEncoderConfig::new(320, 240, 30, 1_000_000).with_skip_frames(false),
//! )?;
//! let mut sender = StreamSender::new(encoder);
//! let stats = sender
//!     .send_video(conn, &YuvFrame::test_pattern(320, 240, 0))
//!     .await?;
//! assert_eq!(stats.frames_sent, 1);
//! assert!(stats.last_was_keyframe);
//!
//! // 输入事件：自由函数或 `StreamSender::send_input`。
//! send_input(conn, &InputEvent::Tap { x: 0.5, y: 0.5 }).await?;
//!
//! // 收端（对端的 Connection）：`next_message` 按到达顺序给出 Video/Input/Other；
//! // `recv_video` / `recv_input` 只等指定类型，并把不匹配消息缓存起来。
//! let mut receiver = StreamReceiver::new()?;
//! let _ = &mut receiver;
//! # Ok(())
//! # }
//! ```
//!
//! ## API 一览
//!
//! | 类型 / 函数 | 作用 |
//! |---|---|
//! | [`StreamSender::new`] / [`StreamSender::from_config`] | 持有 [`sglink_media::VideoEncoder`]；自动 PTS |
//! | [`StreamSender::send_video`] / [`send_video_at`](StreamSender::send_video_at) | 编码 → `MediaPacket` → `LinkMessage::Media` → `send_bytes`；返回 [`MediaStats`] |
//! | [`StreamSender::send_audio`] / [`send_audio_at`](StreamSender::send_audio_at) | Opus 包 → `MediaPacket{codec:2}` → `LinkMessage::Media` → `send_bytes`；自动音频 PTS（20 ms 步进）；返回 [`AudioStats`] |
//! | [`send_opus_frame`] | 无状态发送一帧 Opus 音频（显式 PTS），返回整帧字节数 |
//! | [`send_input`] | `LinkMessage::Input(event).to_frame()` → `send_bytes` |
//! | [`send_link_message`] | 发送任意 `LinkMessage`（`Chat` 等） |
//! | [`StreamReceiver::new`] | 持有 [`sglink_media::VideoDecoder`] + 缓存队列 |
//! | [`StreamReceiver::next_message`] / [`next_message_timeout`](StreamReceiver::next_message_timeout) | 下一条 [`Incoming`]（`Video` / `Input` / `Other`） |
//! | [`StreamReceiver::recv_video`] / [`recv_video_timeout`](StreamReceiver::recv_video_timeout) | 只等视频帧（返回 [`DecodedFrame`]） |
//! | [`StreamReceiver::recv_audio`] / [`recv_audio_timeout`](StreamReceiver::recv_audio_timeout) | 只等 Opus 音频帧（返回 [`OpusFrame`]） |
//! | [`StreamReceiver::recv_input`] / [`recv_input_timeout`](StreamReceiver::recv_input_timeout) | 只等输入事件 |
//! | [`media_packet_from_encoded`] | `EncodedFrame` → `MediaPacket`（H.264 字段映射） |
//! | [`media_packet_from_opus`] | `AudioConfig` + Opus 包 → `MediaPacket{codec:2}`（`width=channels`、`height=frame_duration_ms`） |
//! | [`MediaStats`] / [`AudioStats`] / [`ReceiverStats`] | 收发统计（可 serde JSON） |
//! | [`StreamError`] | flow / 帧 / 媒体 / 协议 / 超时错误 |
//! | [`FrameSource`] / [`TestPatternSource`] / [`XcapFrameSource`] | 会话帧源：N 帧测试图案 / xcap 屏幕采集 |
//! | [`AudioSource`] / [`SineToneSource`] / [`TestToneSource`] | 会话音频源：48 kHz 2ch 16-bit PCM 正弦测试音（可配置帧数 / 频率 / 帧格式） |
//! | [`HostSession::with_audio_source`] / [`HostSession::run`] | 被控端循环：按 fps 取视频帧→编码→发送；按帧长（20ms）取音频帧→`AudioPipe` Opus 编码→`send_audio`；读 `InputEvent`→映射→注入；返回 [`HostSummary`] |
//! | [`ControllerSession::recv_frame_timeout`] / [`recv_audio_timeout`](ControllerSession::recv_audio_timeout) / [`recv_audio_pcm_timeout`](ControllerSession::recv_audio_pcm_timeout) / [`send_input`](ControllerSession::send_input) | 控制端循环：收视频解码 / 收 Opus 音频（可选解码为 PCM）（`None`=关闭 / 超时错误）；发输入事件 |
//! | [`HostSessionConfig`] / [`HostAudioConfig`] / [`HostStopReason`] / [`HostStats`] / [`HostSummary`] | 会话配置（含音频选项）、结束原因与统计（含 `audio_frames_sent`） |
//!
//! ## 线上协议（摘要）
//!
//! - 一帧 = `uleb128(len) || CBOR(LinkMessage)`（`LinkMessage::to_frame()`），作为
//!   **一条二进制消息** 交给 `Connection::send_bytes`；接收端必须拿到
//!   `Message::Bytes` 再 `LinkMessage::from_frame`。
//! - 视频：`LinkMessage::Media(MediaPacket { codec: 1, flags, width, height, pts_ms,
//!   payload })`；`flags` bit0 = 关键帧；`payload` = H.264 Annex-B。
//! - 音频：`LinkMessage::Media(MediaPacket { codec: 2, flags: 0, width: channels,
//!   height: frame_duration_ms, pts_ms, payload: Opus 包 })`；48 kHz，一包一帧；
//!   收端交付 [`Incoming::Audio`]（[`OpusFrame`]，原始包不在这里解码）。
//! - 输入：`LinkMessage::Input(InputEvent)`（`Tap` / `Swipe` / `Key` / `Text`）。
//! - 其它 `LinkMessage` 原样透传为 [`Incoming::Other`]。
//! - RTC（L2/L4）DataChannel 直接是 binary；L3 中继的 `send_bytes` 会加 `0x02` 标记、
//!   `recv` 会自动去掉——本 crate 只走 `Connection::send_bytes` / `recv*`，**不要**混用
//!   `as_relay_mut()` 的裸 `LinkMessage` framing。
//!
//! ## 限制（务必阅读 README §6）
//!
//! - 整帧受 `sglink-interconnect::channel::MAX_INTERCONNECT_FRAME`（**256 KiB**）限制，
//!   没有分片/重组；高分辨率关键帧可能超限（`StreamError::Frame`）。
//! - 视频 codec 1（H.264 Annex-B 软件编解码）+ 音频 codec 2（Opus 原始包；会话层
//!   用 `sglink-audio::AudioPipe` 编码 / 可选解码，底层收发仍是原始包透传）；
//!   无渲染 / 采集 / 硬编；音频帧不参与音画同步（PTS 独立时间线，`pts_ms` 仅透传）。
//! - 会话音频**无 AEC / NS / AGC、无抖动缓冲、无音画同步**；测试用合成正弦
//!   [`SineToneSource`]（非真实麦克风），真实 `MicCapture` 尚未接入会话循环。
//! - 无 NACK/FEC/PLI/抖动缓冲/QoS 反馈；依赖 DataChannel 的可靠有序传输。
//! - 端到端测试只覆盖本机 L2 loopback（`RtcConfig::loopback()`），未验证真实
//!   STUN/TURN、跨机网络、浏览器 WebCodecs 互通。
//! - 会话循环**无背压**（逐帧 `send_video().await`，不补帧/不丢帧/无发送队列）；
//!   真实采集（[`XcapFrameSource`]）与真实注入（`EnigoInjector`）**未在真机联调**，
//!   UI 数据面接线仍待后续；详见 README §5.3 / §6。

mod audio_source;
mod error;
mod protocol;
mod receiver;
mod sender;
mod session;
mod source;

pub use audio_source::{AudioSource, SineToneSource, TestToneSource};
pub use error::StreamError;
pub use protocol::{
    CODEC_H264, CODEC_OPUS, DecodedFrame, FLAG_KEYFRAME, Incoming, OpusFrame,
    media_packet_from_encoded, media_packet_from_opus,
};
pub use receiver::{ReceiverStats, StreamReceiver};
pub use sender::{
    AudioStats, MediaStats, StreamSender, send_input, send_link_message, send_opus_frame,
};
pub use session::{
    ControllerSession, HostAudioConfig, HostSession, HostSessionConfig, HostStats, HostStopReason,
    HostSummary,
};
pub use source::{FrameSource, TestPatternSource, XcapFrameSource};
