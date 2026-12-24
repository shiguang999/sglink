// SPDX-License-Identifier: AGPL-3.0-or-later
//! Error type shared by the relay client, its connections, the signaling
//! client and the auth helper.

use std::time::Duration;

use thiserror::Error;

/// Anything that can go wrong while requesting a relay token, opening the
/// `/relay` WebSocket or exchanging frames on it, or while using the `/ws`
/// signaling client.
#[derive(Debug, Error)]
pub enum LinkError {
    /// The relay endpoint string is not a usable `host:port` / `http://` /
    /// `https://` / `ws://` / `wss://` base.
    #[error("invalid relay endpoint {input:?}: {reason}")]
    Endpoint {
        /// The endpoint string as supplied by the caller.
        input: String,
        /// Why it was rejected.
        reason: &'static str,
    },
    /// Transport-level failure while talking to `POST /api/relay-token`.
    #[error("relay token request failed: {0}")]
    Http(String),
    /// TLS setup or handshake failure while talking to an `https://` /
    /// `wss://` endpoint (for example an untrusted certificate or a missing
    /// `SGLINK_TLS_EXTRA_CA` file).
    #[error("TLS error: {0}")]
    Tls(String),
    /// `POST /api/relay-token` answered with a non-200 status.
    #[error("relay token request returned HTTP {status}: {body}")]
    TokenHttp {
        /// HTTP status code.
        status: u16,
        /// Raw response body (JSON error payload from sglink-server).
        body: String,
    },
    /// `POST /api/relay-token` returned something that is not the expected JSON.
    #[error("invalid relay token response: {0}")]
    TokenResponse(String),
    /// An HTTP / WebSocket step exceeded its configured timeout.
    #[error("relay {operation} timed out after {elapsed:?}")]
    Timeout {
        /// Which step timed out.
        operation: &'static str,
        /// The timeout that elapsed.
        elapsed: Duration,
    },
    /// WebSocket transport or handshake error (including a non-101 HTTP reply,
    /// for example the `400 missing_token` response).
    #[error("websocket error: {0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),
    /// The relay server rejected the session with a JSON error text frame
    /// (`relay_token_invalid`, `relay_token_expired`, `relay_pair_timeout`).
    #[error("relay error `{code}`: {message}")]
    Relay {
        /// Machine-readable error code from the server.
        code: String,
        /// Human-readable explanation from the server.
        message: String,
    },
    /// A text frame arrived that is not a relay error JSON object. Paired
    /// relay traffic is binary; text is reserved for server error frames.
    #[error("unexpected text frame on relay: {0}")]
    UnexpectedText(String),
    /// `LinkMessage::to_frame` / `LinkMessage::from_frame` failed.
    #[error("link frame error: {0}")]
    Frame(#[from] sglink_interconnect::channel::ChannelError),
    /// The peer did not follow the expected handshake message order, or closed
    /// before the handshake completed.
    #[error("protocol error: {0}")]
    Protocol(String),
    /// Connection-code challenge-response authentication failed.
    #[error("authentication failed: {0}")]
    Auth(#[from] sglink_identity::AuthError),
    /// The connection was closed locally (or by the peer) and can no longer
    /// send frames.
    #[error("relay connection is closed")]
    Closed,
    /// sglink-server answered a `/ws` signaling request with an error frame
    /// (`type: "error"`), for example `device_not_found` (lookup),
    /// `device_offline` (signal), `not_registered` or `invalid_request`.
    #[error("signaling error `{code}`: {message}")]
    Signal {
        /// Machine-readable error code from the server.
        code: String,
        /// Human-readable explanation from the server.
        message: String,
    },
    /// The signaling WebSocket was closed locally (or the server closed it,
    /// or the dispatcher task ended) and can no longer carry requests.
    #[error("signaling connection is closed")]
    SignalClosed,
    /// The server sent a `/ws` frame that the client could not parse, or a
    /// reply that does not match the pending request (for example an `ack`
    /// for a different `op`).
    #[error("signaling protocol error: {0}")]
    SignalProtocol(String),
}

impl From<crate::tls::TlsError> for LinkError {
    fn from(error: crate::tls::TlsError) -> Self {
        Self::Tls(error.to_string())
    }
}

impl LinkError {
    /// The relay server's error code, when the failure is a `Relay` error
    /// frame (`relay_token_invalid`, `relay_token_expired`,
    /// `relay_pair_timeout`).
    pub fn relay_code(&self) -> Option<&str> {
        match self {
            Self::Relay { code, .. } => Some(code),
            _ => None,
        }
    }

    /// The sglink-server `/ws` signaling error code, when the failure is a
    /// `Signal` error frame (`device_not_found`, `device_offline`,
    /// `not_registered`, `invalid_request`, `invalid_json`, `unknown_type`,
    /// `unsupported_binary`).
    pub fn signal_code(&self) -> Option<&str> {
        match self {
            Self::Signal { code, .. } => Some(code),
            _ => None,
        }
    }
}
