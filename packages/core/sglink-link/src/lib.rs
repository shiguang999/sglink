// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink client-side link helpers: the **`/ws` signaling client** and the
//! **L3 self-hosted TCP relay client** for sglink-server's 9585/TCP listener.
//!
//! The crate implements the client half of the v7 L3 path
//! (`docs/deploy/连接与端口方案-v7-四级回落.md`):
//!
//! 0. [`SignalClient`] connects to `ws://<host>:9585/ws` and speaks
//!    sglink-server's JSON signaling protocol: `register` (own device id),
//!    `lookup` (is the peer online?), `signal` (send / receive arbitrary JSON
//!    `data`), `unregister`, `ping` and `close`. Requests are awaited with a
//!    timeout and replies are matched by a background dispatcher; incoming
//!    signals arrive through [`SignalClient::recv_signal`].
//! 1. [`RelayClient::request_token`] calls `POST /api/relay-token` and returns
//!    a short-lived, single-use [`RelayToken`] (the token/`relay_path` are
//!    normally shared with the peer over the `/ws` signaling channel). The
//!    high-level helpers [`SignalClient::offer_relay_token`] /
//!    [`SignalClient::accept_relay_token`] (or the symmetric
//!    [`pair_via_signal`]) do this exchange for you and return a paired
//!    [`RelayConnection`].
//! 2. Both peers open `ws://<host>:9585/relay?token=<token>` through
//!    [`RelayClient::connect_with_token`] (or [`RelayClient::connect`] for the
//!    side that also requests a fresh token).
//! 3. Once paired, [`RelayConnection::send_message`] /
//!    [`RelayConnection::recv_message`] exchange
//!    [`sglink_interconnect::channel::LinkMessage`] values (Media, Input,
//!    Chat, ...) as binary WebSocket frames encoded with `to_frame` /
//!    `from_frame`. Raw binary frames are available through
//!    [`RelayConnection::send_raw`] / [`RelayConnection::recv_raw`].
//! 4. Optional extras: [`TcpRelayProbe`] plugs the relay into the
//!    `sglink-connect` four-level fallback engine, and
//!    [`RelayConnection::handshake_initiator_with_code`] /
//!    [`RelayConnection::handshake_responder_with_code`] run the
//!    connection-code `Hello` / `AuthChallenge` / `AuthResponse` handshake
//!    inside the relay connection.
//!
//! Endpoints may also use TLS: `wss://host:port` / `https://host:port` (both
//! select TLS for WebSocket and HTTP; see [`tls`]). `ws://` / `http://` and
//! plain `host:port` remain plaintext. Root certificates come from the system
//! store, plus an optional PEM file named by `SGLINK_TLS_EXTRA_CA` (or an
//! explicit `with_tls_extra_ca` path) for private / self-signed CAs.
//!
//! # Example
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
//! # Signaling and relay-token exchange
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
