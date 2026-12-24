// SPDX-License-Identifier: AGPL-3.0-or-later
//! # sglink-stream
//!
//! SgLink 屏幕流（WP7j）：把**媒体帧**（H.264 Annex-B）与**输入事件**经
//! [`sglink_flow::Connection`]（WebRTC DataChannel，L2 P2P / L4 TURN；也兼容 L3
//! 中继的 `send_bytes` 语义）端到端传输。
//!
//! ```text
//! 发端：YuvFrame ──VideoEncoder::encode──▶ EncodedFrame(Annex-B)
//!        ──MediaPacket{codec:1, flags, width, height, pts_ms, payload}──
//!        ──LinkMessage::Media──▶ to_frame()（uleb128(len)||CBOR）──▶ conn.send_bytes
//!
//! 收端：conn.recv* ──Message::Bytes──▶ LinkMessage::from_frame
//!        ├─ Media  ──VideoDecoder::decode──▶ DecodedFrame（I420 + 元数据）
//!        ├─ Input  ────────────────────────▶ InputEvent
//!        └─ 其它   ────────────────────────▶ Incoming::Other(LinkMessage)
//! ```
//!
//! 对应 [实施计划 v8 · §15 S5 WP7j](../../docs/计划-v8-实施计划.md) 与
//! [连接与端口方案 v7 · 四级回落](../../docs/连接与端口方案-v7-四级回落.md)。
//! 许可：AGPL-3.0-or-later。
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
//! | [`send_input`] | `LinkMessage::Input(event).to_frame()` → `send_bytes` |
//! | [`send_link_message`] | 发送任意 `LinkMessage`（`Chat` 等） |
//! | [`StreamReceiver::new`] | 持有 [`sglink_media::VideoDecoder`] + 缓存队列 |
//! | [`StreamReceiver::next_message`] / [`next_message_timeout`](StreamReceiver::next_message_timeout) | 下一条 [`Incoming`]（`Video` / `Input` / `Other`） |
//! | [`StreamReceiver::recv_video`] / [`recv_video_timeout`](StreamReceiver::recv_video_timeout) | 只等视频帧（返回 [`DecodedFrame`]） |
//! | [`StreamReceiver::recv_input`] / [`recv_input_timeout`](StreamReceiver::recv_input_timeout) | 只等输入事件 |
//! | [`media_packet_from_encoded`] | `EncodedFrame` → `MediaPacket`（协议字段映射） |
//! | [`MediaStats`] / [`ReceiverStats`] | 收发统计（可 serde JSON） |
//! | [`StreamError`] | flow / 帧 / 媒体 / 协议 / 超时错误 |
//!
//! ## 线上协议（摘要）
//!
//! - 一帧 = `uleb128(len) || CBOR(LinkMessage)`（`LinkMessage::to_frame()`），作为
//!   **一条二进制消息** 交给 `Connection::send_bytes`；接收端必须拿到
//!   `Message::Bytes` 再 `LinkMessage::from_frame`。
//! - 媒体：`LinkMessage::Media(MediaPacket { codec: 1, flags, width, height, pts_ms,
//!   payload })`；`flags` bit0 = 关键帧；`payload` = H.264 Annex-B。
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
//! - 只支持 codec 1（H.264 Annex-B 软件编解码）；无音频、无渲染/采集/硬编。
//! - 无 NACK/FEC/PLI/抖动缓冲/QoS 反馈；依赖 DataChannel 的可靠有序传输。
//! - 端到端测试只覆盖本机 L2 loopback（`RtcConfig::loopback()`），未验证真实
//!   STUN/TURN、跨机网络、浏览器 WebCodecs 互通。

mod error;
mod protocol;
mod receiver;
mod sender;

pub use error::StreamError;
pub use protocol::{CODEC_H264, DecodedFrame, FLAG_KEYFRAME, Incoming, media_packet_from_encoded};
pub use receiver::{ReceiverStats, StreamReceiver};
pub use sender::{MediaStats, StreamSender, send_input, send_link_message};
