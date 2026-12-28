// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink WebRTC transport（S2 主实现）：基于 **webrtc 0.21.5（webrtc-rs）** 的
//! async（tokio）ICE/STUN/TURN → DTLS → SCTP DataChannel 封装，附带最小媒体轨 smoke 能力。
//!
//! 本 crate 是 v7 四级回落中 **L2（STUN 9585 / P2P）** 与 **L4（TURN 控制 9585/UDP、中继 9586/UDP，强制中继）**
//! 的 Rust 侧传输实现：webrtc-rs 内置 STUN/TURN 客户端，`RtcConfig::l2` / `RtcConfig::l4`
//! 直接生成对应的 ICE 配置（L2 不带 TURN 凭据；L4 用 `Relay` 强制走中继）。
//!
//! # 快速示例
//!
//! 两 peer 本机回环（完整可运行版本见 `tests/loopback.rs`）：
//!
//! ```no_run
//! use sglink_rtc::{PeerEvent, RtcConfig, RtcPeer};
//!
//! # async fn run() -> Result<(), sglink_rtc::PeerError> {
//! let a = RtcPeer::new(RtcConfig::loopback()).await?;
//! let offer = a.create_offer().await?; // 等 ICE gathering 完成，返回完整 SDP
//!
//! let b = RtcPeer::new(RtcConfig::loopback()).await?;
//! let answer = b.accept_offer(&offer).await?;
//! a.accept_answer(&answer).await?;
//!
//! // 双方各自循环 recv() 处理事件
//! if let Some(PeerEvent::ChannelOpen { label }) = a.recv().await {
//!     println!("channel {label} open");
//!     a.send_text("hello").await?;
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # 能力（S2，2026-12-25）
//!
//! - ✅ ICE/STUN/TURN（webrtc-rs 内置）：`RtcConfig::l2` 只给 STUN 9585；
//!   `RtcConfig::l4` 给 `turn:<host>:9585?transport=udp`（控制端口）+ 凭据 + `Relay` 策略；
//! - ✅ 非 trickle SDP 交换（等 gathering 完成）、offerer / answerer 两种角色；
//! - ✅ DataChannel：打开/关闭事件、`send_text`/`send_bytes`、`recv()` 事件流；
//! - ✅ 连接状态事件（Connected/Disconnected/Failed/Closed + 原始状态 + ICE 状态）；
//! - ✅ 本机回环测试 + mock TURN 强制 relay 测试（`tests/loopback.rs`、`tests/mock_turn.rs`）；
//! - ⚠️ 媒体轨（可选 smoke）：`data_channel_only = false` 时注册默认编解码器，
//!   `add_opus_track` / `add_h264_track` 发送已编码样本；`recv_track()` 收远端轨。
//!   同机回环已测（见 `tests/media.rs`），未验证浏览器互通/真实编解码。
//! - ❌ 未封装：trickle ICE、ICE restart/重协商、多通道路由、真实 coturn 联调、IPv6、
//!   GCC/TWCC 调参、统计事件。详见 `packages/core/sglink-rtc/README.md` 与
//!   `docs/ai/调研-WebRTC选型与实施.md` 的「S2 实施结果」。
//!
//! # 线程/运行时
//!
//! 必须在 **tokio runtime** 内调用 `RtcPeer::new` 与所有 async 方法。webrtc-rs 的后台
//! driver 负责协议推进，`RtcPeer` 本身是 `Send + Sync`，可 `Arc` 共享。

mod config;
mod media;
mod peer;

pub use config::{IceServer, RTCIceTransportPolicy, Reliability, RtcConfig};
pub use media::{H264_PAYLOAD_TYPE, OPUS_PAYLOAD_TYPE, SampleTrack};
pub use peer::{PeerError, PeerEvent, RtcPeer, RtcTransport};

// 方便上层匹配事件/处理远端轨，无需直接依赖 webrtc/rtc crate。
pub use rtc::rtp_transceiver::rtp_sender::RtpCodecKind;
pub use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};
pub use webrtc::peer_connection::{
    RTCIceConnectionState, RTCIceGatheringState, RTCPeerConnectionState,
};
