// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 客户端侧链路辅助：**`/ws` 信令客户端** 与
//! **L3 自研 TCP 中继客户端**，面向 sglink-server 的 9585/TCP 监听。
//!
//! 本 crate 实现 v7 L3 路径的客户端一半
//! (`docs/deploy/连接与端口方案-v7-四级回落.md`):
//!
//! 0. [`SignalClient`] 连接 `ws://<host>:9585/ws`，并用
//!    sglink-server 的 JSON 信令协议通信：`register`（自己的设备 ID）、
//!    `lookup`（对端是否在线？）、`signal`（收发任意 JSON
//!    `data`）、`unregister`、`ping` 与 `close`。请求带超时等待，
//!    回复由后台分发器匹配；入站信令通过
//!    [`SignalClient::recv_signal`] 到达。
//! 1. [`RelayClient::request_token`] 调用 `POST /api/relay-token` 并返回
//!    一个短时、一次性的 [`RelayToken`]（token/`relay_path` 通常
//!    通过 `/ws` 信令通道与对端共享）。高层辅助函数
//!    [`SignalClient::offer_relay_token`] /
//!    [`SignalClient::accept_relay_token`]（或对称的
//!    [`pair_via_signal`]）会替你完成这次交换，并返回一对已配对的
//!    [`RelayConnection`]。
//! 2. 双方通过 [`RelayClient::connect_with_token`] 打开
//!    `ws://<host>:9585/relay?token=<token>`（也自己请求新 token 的
//!    一侧用 [`RelayClient::connect`]）。
//! 3. 配对之后，[`RelayConnection::send_message`] /
//!    [`RelayConnection::recv_message`] 交换
//!    [`sglink_interconnect::channel::LinkMessage`] 值（Media、Input、
//!    Chat、……），编码为二进制 WebSocket 帧（`to_frame` /
//!    `from_frame`）。原始二进制帧可通过
//!    [`RelayConnection::send_raw`] / [`RelayConnection::recv_raw`] 使用。
//! 4. 可选项：[`TcpRelayProbe`] 把中继接入
//!    `sglink-connect` 四级回落引擎，而
//!    [`RelayConnection::handshake_initiator_with_code`] /
//!    [`RelayConnection::handshake_responder_with_code`] 在
//!    中继连接内运行连接码 `Hello` / `AuthChallenge` / `AuthResponse`
//!    握手。
//!
//! 端点也可以使用 TLS：`wss://host:port` / `https://host:port`（两者都会
//! 为 WebSocket 与 HTTP 选择 TLS；见 [`tls`]）。`ws://` / `http://` 与
//! 纯 `host:port` 仍是明文。根证书来自系统
//! 证书库，另外可选一个由 `SGLINK_TLS_EXTRA_CA` 指定的 PEM 文件（或显式
//! `with_tls_extra_ca` 路径），用于私有/自签名 CA。
//!
//! # 示例
//!
//! ```no_run
//! use sglink_link::{LinkMessage, MediaPacket, RelayClient};
//!
//! # async fn run() -> Result<(), sglink_link::LinkError> {
//! let client = RelayClient::new("127.0.0.1:9585")?;
//! // The initiator requests a token and shares `token.token` with the peer
//! // (for example over the /ws signaling channel, or with `pair_via_signal`).
//! let token = client.request_token().await?;
//! let mut connection = client.connect_with_token(&token.token).await?;
//! connection
//!     .send_message(&LinkMessage::Media(MediaPacket::default()))
//!     .await?;
//! if let Some(message) = connection.recv_message().await? {
//!     println!("received {message:?}");
//! }
//! connection.close().await?;
//! # Ok(())
//! # }
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! #     run().await.expect("relay example");
//! # }
//! ```
//!
//! # 信令与 relay token 交换
//!
//! ```no_run
//! use sglink_link::{RelayClient, SignalClient, pair_via_signal};
//!
//! # async fn run() -> Result<(), sglink_link::LinkError> {
//! let mut alice = SignalClient::connect("127.0.0.1:9585").await?;
//! let mut bob = SignalClient::connect("127.0.0.1:9585").await?;
//! alice.register("alice").await?;
//! bob.register("bob").await?;
//! assert!(alice.lookup("bob").await?.is_online());
//!
//! let relay = RelayClient::new("127.0.0.1:9585")?;
//! // Both peers call `pair_via_signal` concurrently; the registered device
//! // ids decide who offers the token ("alice" offers, "bob" accepts).
//! let (conn_a, conn_b) = tokio::join!(
//!     pair_via_signal(&mut alice, &relay, "bob"),
//!     pair_via_signal(&mut bob, &relay, "alice"),
//! );
//! let (mut conn_a, mut conn_b) = (conn_a?, conn_b?);
//! conn_a.close().await?;
//! conn_b.close().await?;
//! # Ok(())
//! # }
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! #     run().await.expect("signaling example");
//! # }
//! ```

mod error;
mod handshake;
mod probe;
mod relay;
mod signal;
pub mod tls;

pub use error::LinkError;
pub use probe::TcpRelayProbe;
pub use relay::{
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_HTTP_TIMEOUT, RelayClient, RelayConnection, RelayToken,
};
pub use sglink_interconnect::channel::{ChatMessage, InputEvent, LinkMessage, MediaPacket};
pub use signal::{
    DEFAULT_SIGNAL_PAIR_TIMEOUT, DEFAULT_SIGNAL_REQUEST_TIMEOUT, LookupResult, RegisterAck,
    RelayTokenOffer, Signal, SignalAck, SignalClient, UnregisterAck, pair_via_signal,
};
