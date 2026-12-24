// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 端到端连接编排（WP7f）：把 **`/ws` 信令**、**四级回落引擎**、
//! **WebRTC（L2/L4）** 与 **自研 TCP 中继（L3）** 串成一次 `connect_peer` 调用。
//!
//! 对应 [`docs/连接与端口方案-v7-四级回落.md`] 与
//! [`docs/计划-v8-实施计划.md`] §11（WP7f）。许可：AGPL-3.0-or-later。
//!
//! [`docs/连接与端口方案-v7-四级回落.md`]: ../../docs/连接与端口方案-v7-四级回落.md
//! [`docs/计划-v8-实施计划.md`]: ../../docs/计划-v8-实施计划.md
//!
//! # 组成
//!
//! - [`Endpoint`]：本地端点（信令服务器 + `device_id` + [`FlowConfig`]）。`connect()`
//!   连接 `ws://<server>/ws` 并 `register`，得到 [`FlowClient`]。
//! - [`FlowClient::connect_peer`]：按 [`sglink_connect::ConnectConfig`] 的顺序回落
//!   （`connect_with` + 探针）：
//!   - **L1 `LanDirect`**：尚未实现（9587/mDNS 未接入），探针直接返回错误；
//!   - **L2 `P2p`**：`RtcConfig::l2(stun_host)` → offer/answer 经 `/ws` signal 交换 →
//!     等 `ChannelOpen` → [`Connection::Rtc`]（`level() == Level::P2p`）；
//!   - **L3 `TcpRelay`**：`pair_via_signal`（或复用已暂存的 `relay_token`）→
//!     [`Connection::Relay`]；
//!   - **L4 `Turn`**：`POST /api/turn-credentials` 取临时凭据 →
//!     `RtcConfig::l4`（`Relay` 策略）→ 同一套 SDP 交换（`level: "turn"`）→
//!     [`Connection::Rtc`]（`level() == Level::Turn`）。
//! - [`Connection`]：统一句柄，`send_text` / `send_bytes` / `recv` / `recv_timeout` /
//!   `close` / `level` / `transport_label`；RTC 与中继语义一致。
//! - [`FlowClient::last_report`]：最近一次回落的 [`sglink_connect::ConnectReport`]
//!   （每级 `attempts`、`final_level`、耗时、失败原因）。
//!
//! # 信令约定（`signal.data` JSON）
//!
//! ```json
//! {"type":"rtc_offer","sdp":"..."}
//! {"type":"rtc_answer","sdp":"..."}
//! ```
//!
//! - **offerer 由 `device_id` 字典序决定**（较小者 offer，与 `pair_via_signal` 一致）；
//!   两端同时 `connect_peer` 时角色自动互补。
//! - L4 复用 `rtc_offer` / `rtc_answer`，但额外带 `"level":"turn"`；L2 不带 `level`。
//! - L3 的 `relay_token` 仍由 `sglink_link::pair_via_signal` 生成/消费。
//! - 等待 SDP 时收到的其它信令（例如先到的 `relay_token`）不会丢：进入 flow backlog，
//!   进入 L3 时优先复用。
//!
//! # 快速开始
//!
//! ```no_run
//! use sglink_connect::{ConnectConfig, Level};
//! use sglink_flow::{Connection, Endpoint, FlowConfig};
//!
//! # async fn run(addr: std::net::SocketAddr) -> Result<(), sglink_flow::FlowError> {
//! // 两端各自构造 Endpoint（device_id 不同）并注册。
//! let config = FlowConfig::default()
//!     .with_connect_config(ConnectConfig::new().disable(Level::P2p));
//! let mut alice = Endpoint::new(addr.to_string(), "alice")
//!     .with_config(config.clone())
//!     .connect()
//!     .await?;
//! let mut bob = Endpoint::new(addr.to_string(), "bob")
//!     .with_config(config)
//!     .connect()
//!     .await?;
//!
//! // 并发连接：L2 被禁用 → 落到 L3 TCP 中继。
//! let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
//! let (mut a, mut b) = (a?, b?);
//! assert!(matches!(a, Connection::Relay(_)));
//! assert_eq!(a.level(), Level::TcpRelay);
//!
//! a.send_text("hello").await?;
//! let message = b.recv_timeout(std::time::Duration::from_secs(5)).await?;
//! # let _ = message;
//! a.close().await?;
//! b.close().await?;
//! alice.close().await?;
//! bob.close().await?;
//! # Ok(())
//! # }
//! ```
//!
//! # 已知限制
//!
//! - **L1 未实现**（9587/mDNS）：探针直接失败，回落引擎会继续 L2。
//! - **真实 STUN / coturn 未验证**：默认 L2 用 `RtcConfig::l2(host)`（`stun:<host>:9585`）、
//!   L4 用 `/api/turn-credentials` + `RtcConfig::l4_url(...)`（`Relay` 策略）；测试用
//!   `RtcConfig::loopback()`（L2）与仓库内 mock TURN（L4）验证编排与数据收发，
//!   未连真实 coturn 9586/UDP。详见 crate README。
//! - **仅明文 `ws://` / `http://`**：沿用 `sglink-link`，不支持 `wss://` / `https://`。
//! - **无自动重连 / 无会话 id**：重连由调用方再次 `connect_peer`；一次成功连接后
//!   重新连接是干净的；若上一次尝试失败并残留 `rtc_offer` / `rtc_answer`，下一次
//!   尝试可能先读到残留信令（协议未带 session id）。需要严格隔离时请为每次尝试
//!   新建 `FlowClient`。
//! - **中继帧带 1 字节 flow 标记**：`Connection::Relay` 的 `send_text` / `send_bytes`
//!   用 `0x01` / `0x02` 前缀区分文本与二进制；需要直接收发 `LinkMessage` 时用
//!   `Connection::as_relay_mut()`（不要混用两种 framing）。

mod config;
mod connection;
mod error;
mod flow;
mod http;

pub use config::{
    DEFAULT_STUN_PORT, DEFAULT_TURN_HTTP_TIMEOUT, DEFAULT_TURN_PORT, Endpoint, FlowConfig,
};
pub use connection::{Connection, Message, RELAY_BYTES_TAG, RELAY_TEXT_TAG, RtcConnection};
pub use error::FlowError;
pub use flow::{FlowClient, RTC_ANSWER_TYPE, RTC_OFFER_TYPE, RTC_TURN_LEVEL};
pub use http::TurnCredentials;
