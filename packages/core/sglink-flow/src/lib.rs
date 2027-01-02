// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 端到端连接编排：把 **`/ws` 信令**、**四级回落引擎**、
//! **WebRTC（L2/L4）** 与 **自研 TCP 中继（L3）** 串成 `connect_peer`（主动发起）、
//! `connect_peer_as_offerer`（强制 offerer）与 `accept_incoming`（被动接收）调用。
//!
//! 对应 [`docs/deploy/连接与端口方案-v7-四级回落.md`] 与
//! [`docs/ai/计划-v8-实施计划.md`] §11。许可：AGPL-3.0-or-later。
//!
//! [`docs/deploy/连接与端口方案-v7-四级回落.md`]: ../../../docs/deploy/连接与端口方案-v7-四级回落.md
//! [`docs/ai/计划-v8-实施计划.md`]: ../../../docs/ai/计划-v8-实施计划.md
//!
//! # 组成
//!
//! - [`Endpoint`]：本地端点（信令服务器 + `device_id` + [`FlowConfig`]）。`connect()`
//!   连接 `ws://<server>/ws` 并 `register`，得到 [`FlowClient`]。
//! - [`FlowClient::connect_peer`]：按 [`sglink_connect::ConnectConfig`] 的顺序回落
//!   （`connect_with` + 探针）：
//!   - **L1 `LanDirect`**：`FlowConfig::with_lan_target(addr)` + `with_lan_code(code)`
//!     时走 [`lan::lan_connect`]（9587/TCP + 6 位连接码握手 → [`Connection::Lan`]）；
//!     未配置 `lan_target` 时经 `/ws` 信令交换 LAN 候选（控制端发
//!     `lan_candidate_request`，对端 `accept_incoming` 回 `lan_candidate`：本机 LAN
//!     IPv4 列表 + 监听端口），再对所有候选并行 `lan_connect`；被控端的数据连接由
//!     独立 [`lan::LanListener`] 接受（flow 不监听 9587），超时/失败照常回落 L2；
//!   - **L2 `P2p`**：`RtcConfig::l2(stun_host)` → offer/answer 经 `/ws` signal 交换 →
//!     等 `ChannelOpen` → [`Connection::Rtc`]（`level() == Level::P2p`）；
//!   - **L3 `TcpRelay`**：双方从信令 `relay_token` 得到同一随机 token → 房间键
//!     `sha256("mxpyrd-room-v1\0sglink\0" + token)`。offerer（控制端）是 **viewer**
//!     （`connect_viewer` → `paired` → `RELAY` → `RELAY_ACK`），answerer（被控端）是
//!     **host**（`register_host` → `incoming` → `accept_session` → `RELAY` → `RELAY_ACK`）
//!     → [`Connection::Mxpyrd`]（9585/TCP 同端口的 mxpyrd 原生帧）。默认 `auto` 失败后
//!     回退旧 WS `/relay?token=`（[`Connection::Relay`]）；`FlowConfig::relay_proto`
//!     或 `SGLINK_RELAY_PROTO` 可选 `auto` / `mxpyrd` / `legacy`。
//!   - **L4 `Turn`**：`POST /api/turn-credentials` 取临时凭据 →
//!     `RtcConfig::l4`（`Relay` 策略）→ 同一套 SDP 交换（`level: "turn"`）→
//!     [`Connection::Rtc`]（`level() == Level::Turn`）。
//! - [`FlowClient::accept_incoming`]：被动接收入站连接（真实「被控端」）。等待任意
//!   peer 发来的 L2/L4 `rtc_offer` 或 L3 `relay_token`，自动以 **answerer** 角色建连，
//!   返回 [`IncomingConnection`]（`peer_id` + [`Connection`]）；`timeout` 内没有合适
//!   请求 → `Ok(None)`。无关信令（聊天 / `rtc_answer` / 未知 level / 被禁用层级）被
//!   忽略并缓存，不误接。应答当前候选的同时继续接收后续候选（含 backlog 里已排队的），
//!   多个候选并发尝试、先成功者胜——慢的 L2 应答不会堵住随后的 L3 `relay_token`。
//! - [`FlowClient::connect_peer_as_offerer`]：`connect_peer` 的强制 offerer 版本
//!   （不按 `device_id` 字典序选举）。控制端主动连被控端时用
//!   `connect_peer_as_offerer` + 对方 `accept_incoming`，与被控端 `device_id` 大小
//!   无关；对等双端并发仍用 `connect_peer`（按字典序自动分工）。
//! - [`Connection`]：统一句柄，`send_text` / `send_bytes` / `recv` / `recv_timeout` /
//!   `close` / `level` / `transport_label` / `is_mxpyrd`；RTC / 中继（旧 WS 或 mxpyrd）/
//!   LAN 语义一致。
//! - [`lan`]：L1 局域网直连模块 —— [`LanListener`]（被控端 9587 监听）与
//!   [`lan_connect`]（控制端直连），连接码握手 + `tag||len||payload` 帧。
//! - [`FlowClient::last_report`]：最近一次回落的 [`sglink_connect::ConnectReport`]
//!   （每级 `attempts`、`final_level`、耗时、失败原因）。
//!
//! # 信令约定（`signal.data` JSON）
//!
//! ```json
//! {"type":"lan_candidate_request"}
//! {"type":"lan_candidate","device_id":"bob","ips":["192.168.1.20"],"port":9587}
//! {"type":"rtc_offer","sdp":"..."}
//! {"type":"rtc_answer","sdp":"..."}
//! ```
//!
//! - **L1 局域网候选**（S9 候选交换）：控制端在 L1 探针里发 `lan_candidate_request`；
//!   对端在 `accept_incoming` 的读取循环里后台回 `lan_candidate`（[`LanCandidate`]：
//!   `ips` + `port`，`port` 来自 [`FlowConfig::lan_listen_port`] 默认
//!   [`DEFAULT_LAN_PORT`] = 9587；`ips` 来自 [`lan::lan_local_ipv4_addresses`] 或
//!   `FlowConfig::lan_candidate_ips` 覆盖）。`lan_candidate_request` 不会被当成入站
//!   连接候选；旧版对端收到这两种信令会忽略并缓存（向后兼容，只是拿不到 L1 加速）。
//! - **offerer 由 `device_id` 字典序决定**（较小者 offer，与 `pair_via_signal` 一致）；
//!   两端同时 `connect_peer` 时角色自动互补。
//! - L4 复用 `rtc_offer` / `rtc_answer`，但额外带 `"level":"turn"`；L2 不带 `level`。
//! - L3 的 `relay_token` 由 offerer 取（`POST /api/relay-token`；legacy 端点被服务端
//!   关闭时本地生成随机 token）并发给 answerer；answerer 只用它派生房间键。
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
//! assert!(matches!(a, Connection::Mxpyrd(_) | Connection::Relay(_)));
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
//! 被动接收（被控端）：`bob.accept_incoming(timeout)` 与 `alice.connect_peer("bob")`
//! 并发即可（`alice < bob`；若发起方 id 更大，发起方改用
//! `connect_peer_as_offerer("bob")`）；`accept_incoming` 返回发起方 `peer_id` 与已建立
//! 的连接。
//!
//! ```no_run
//! use std::time::Duration;
//! use sglink_flow::{Endpoint, FlowConfig, IncomingConnection};
//!
//! # async fn run(addr: std::net::SocketAddr) -> Result<(), sglink_flow::FlowError> {
//! let mut alice = Endpoint::new(addr.to_string(), "alice")
//!     .with_config(FlowConfig::default())
//!     .connect()
//!     .await?;
//! let mut bob = Endpoint::new(addr.to_string(), "bob")
//!     .with_config(FlowConfig::default())
//!     .connect()
//!     .await?;
//!
//! let (a, incoming) = tokio::join!(
//!     alice.connect_peer("bob"),
//!     bob.accept_incoming(Duration::from_secs(10)),
//! );
//! let mut a = a?;
//! let Some(IncomingConnection { peer_id, mut connection }) = incoming? else {
//!     return Ok(());
//! };
//! assert_eq!(peer_id, "alice");
//! a.send_text("hello").await?;
//! let _ = connection.recv_timeout(Duration::from_secs(5)).await?;
//! a.close().await?;
//! connection.close().await?;
//! alice.close().await?;
//! bob.close().await?;
//! # Ok(())
//! # }
//! ```
//!
//! # 已知限制
//!
//! - **L1 候选只来自信令**：不做 mDNS / UDP 广播发现；两端都必须注册在同一信令服务器
//!   才能交换候选（跨网段、不同服务器、对端旧版时 L1 失败回落 L2）。`getifaddrs` 枚举
//!   可能包含 VPN/TUN 虚拟接口地址，控制端并行拨号、不可达候选由 TCP 失败 / 2s 预算兜底。
//!   被控端改监听端口时须同步 `FlowConfig::with_lan_listen_port`。
//! - **真实 STUN / coturn 未验证**：默认 L2 用 `RtcConfig::l2(host)`（`stun:<host>:9585`）、
//!   L4 用 `/api/turn-credentials` + `RtcConfig::l4_url(...)`（`Relay` 策略）；测试用
//!   `RtcConfig::loopback()`（L2）与仓库内 mock TURN（L4）验证编排与数据收发，
//!   未连真实 coturn 9586/UDP。详见 crate README。
//! - **TLS（`wss://` / `https://`）**：`Endpoint::new("wss://host:port", ...)` /
//!   `"https://host:port"` 已支持（wss 信令与中继、https TURN 凭据；系统 roots +
//!   可选 `SGLINK_TLS_EXTRA_CA` / `FlowConfig::with_tls_extra_ca`）；未做真实公网 /
//!   nginx 反代实测、mTLS、证书 pinning、自定义 SNI。明文 `ws://` / `http://` 行为不变。
//! - **无自动重连 / 无会话 id**：重连由调用方再次 `connect_peer`；一次成功连接后
//!   重新连接是干净的；若上一次尝试失败并残留 `rtc_offer` / `rtc_answer`，下一次
//!   尝试可能先读到残留信令（协议未带 session id）。需要严格隔离时请为每次尝试
//!   新建 `FlowClient`。
//! - **中继帧带 flow 私有 framing**：`Connection::Relay`（旧 WS）的 `send_text` /
//!   `send_bytes` 用 `0x01` / `0x02` 前缀区分文本与二进制；`Connection::Mxpyrd` 在裸
//!   TCP 管道上用 `tag(1) || len(u32 BE) || payload`（同 L1）。需要直接收发
//!   `LinkMessage` 时用 `Connection::as_relay_mut()`（不要混用两种 framing）。
//! - **L3 mxpyrd 的已知限制**：明文裸 TCP（不走 TLS）；阻塞 `Pipe` 由专属线程按 5ms
//!   读轮询（写请求最迟约 5ms 被处理）；`auto` 回退原因见 `FlowClient::last_relay_fallback`。

mod auth;
mod config;
mod connection;
mod error;
mod flow;
mod http;
pub mod lan;
pub mod mxpyrd;
mod rtc_frag;

pub use config::{
    DEFAULT_LAN_PORT, DEFAULT_STUN_PORT, DEFAULT_TURN_HTTP_TIMEOUT, DEFAULT_TURN_PORT, Endpoint,
    FlowConfig, RelayProto,
};
pub use connection::{Connection, Message, RELAY_BYTES_TAG, RELAY_TEXT_TAG, RtcConnection};
pub use error::FlowError;
pub use flow::{FlowClient, IncomingConnection, RTC_ANSWER_TYPE, RTC_OFFER_TYPE, RTC_TURN_LEVEL};
pub use http::TurnCredentials;
pub use lan::{
    LAN_BYTES_TAG, LAN_CANDIDATE_REQUEST_TYPE, LAN_CANDIDATE_TYPE, LAN_HANDSHAKE_TIMEOUT,
    LAN_MAX_CANDIDATES, LAN_MAX_FRAME, LAN_TEXT_TAG, LanAccept, LanCandidate, LanConnection,
    LanListener, is_lan_candidate_request, lan_connect, lan_local_ipv4_addresses,
};
pub use mxpyrd::{
    MXPYRD_BYTES_TAG, MXPYRD_MAX_MESSAGE, MXPYRD_ROOM, MXPYRD_TEXT_TAG, MXPYRD_VIEWER_MODE,
    MXPYRD_VIEWER_RETRY_INTERVAL, MxpyrdConnection, mxpyrd_room_key, mxpyrd_room_key_for,
};
