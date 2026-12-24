// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink client-side link helpers (WP7b): the **L3 self-hosted TCP relay
//! client** for sglink-server's 9585/TCP listener.
//!
//! The crate implements the client half of the v7 L3 path
//! (`docs/连接与端口方案-v7-四级回落.md`):
//!
//! 1. [`RelayClient::request_token`] calls `POST /api/relay-token` and returns
//!    a short-lived, single-use [`RelayToken`] (the token/`relay_path` are
//!    normally shared with the peer over the `/ws` signaling channel).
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
//! The crate only speaks plain `ws://`; TLS termination (`wss://`) is a known
//! limitation described in `README.md`.
//!
//! # Example
//!
//! ```no_run
//! use sglink_link::{LinkMessage, MediaPacket, RelayClient};
//!
//! # async fn run() -> Result<(), sglink_link::LinkError> {
//! let client = RelayClient::new("127.0.0.1:9585")?;
//! // The initiator requests a token and shares `token.token` with the peer
//! // (for example over the /ws signaling channel).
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

mod error;
mod handshake;
mod probe;
mod relay;

pub use error::LinkError;
pub use probe::TcpRelayProbe;
pub use relay::{
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_HTTP_TIMEOUT, RelayClient, RelayConnection, RelayToken,
};
pub use sglink_interconnect::channel::{ChatMessage, InputEvent, LinkMessage, MediaPacket};
