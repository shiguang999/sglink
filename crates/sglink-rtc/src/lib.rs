// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink WebRTC transport (WP7a spike)：基于 [`str0m`] 的 ICE/DTLS/SCTP DataChannel 封装。
//!
//! 本 crate 目前是一个**可运行的最小 spike**，用于验证 Rust 侧 WebRTC 选型与
//! 两 peer 本机回环建连（ICE → DTLS → SCTP → DataChannel 双向收发）。它**还没有**
//! 接入 STUN/TURN、媒体轨、拥塞控制与正式信令。
//!
//! # 快速示例
//!
//! 两 peer 回环（完整可运行版本见 `tests/loopback.rs`）：
//!
//! ```no_run
//! use std::time::Duration;
//! use sglink_rtc::{PeerConfig, PeerEvent, RtcPeer};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // offerer
//! let mut a = RtcPeer::new(PeerConfig::loopback())?;
//! let offer = a.create_offer()?;
//!
//! // answerer（通常在另一个线程 / 另一台设备）
//! let mut b = RtcPeer::new(PeerConfig::loopback())?;
//! let answer = b.accept_offer(&offer)?;
//! a.accept_answer(&answer)?;
//!
//! // 双方循环 poll 驱动 ICE/DTLS/SCTP
//! let events = a.poll(Duration::from_millis(100))?;
//! if events.iter().any(|e| matches!(e, PeerEvent::ChannelOpen { .. })) {
//!     a.send_text("hello")?;
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # 能力边界（截至 2026-12-24 spike）
//!
//! - ✅ 本机 host 候选（真实 UDP socket，127.0.0.1 回环）、ICE、DTLS、SCTP、DataChannel
//!   双向文本/二进制消息；
//! - ❌ STUN srflx 收集、TURN relay 收集（`str0m` 不内置 TURN 客户端）、NIC 枚举；
//! - ❌ 媒体轨（H.264/Opus RTP）封装；`str0m` 本身支持 RTP/TWCC/BWE/NACK，但本 crate
//!   尚未暴露 API；
//! - 结论与建议见 `docs/调研-WebRTC-spike.md`。
//!
//! [`str0m`]: https://docs.rs/str0m

mod peer;

pub use peer::{PeerConfig, PeerError, PeerEvent, Reliability, RtcPeer};
