// SPDX-License-Identifier: AGPL-3.0-or-later
//! L3 self-hosted TCP relay client: token issuance and WebSocket `/relay` pairing.
//!
//! Wire flow (see `docs/deploy/连接与端口方案-v7-四级回落.md`, L3):
//!
//! 1. One side calls `POST /api/relay-token` on sglink-server 9585
//!    ([`RelayClient::request_token`]) and shares the returned
//!    [`RelayToken::token`] with the peer (for example over the `/ws`
//!    signaling channel).
//! 2. Both sides open `ws://<host>:9585/relay?token=<token>`
//!    ([`RelayClient::connect_with_token`], or [`RelayClient::connect`] for a
//!    side that also wants to request a fresh token).
//! 3. The server pairs the two WebSockets and forwards frames verbatim. This
//!    client sends each [`LinkMessage`] as one binary WebSocket frame encoded
//!    with [`LinkMessage::to_frame`], and decodes incoming binary frames with
//!    [`LinkMessage::from_frame`].
//!
//! The server does not send a "ready" frame: the first client's WebSocket
//! upgrade succeeds before the second client arrives, and the second client's
//! upgrade completes at pairing time. Frames sent by the first client while it
//! waits are buffered by the server and forwarded once the peer is present.

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use sglink_interconnect::channel::LinkMessage;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::error::LinkError;
use crate::tls;

/// Default timeout for `POST /api/relay-token`.
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(5);
/// Default timeout for the TCP connect + WebSocket upgrade of `/relay`.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Successful response of `POST /api/relay-token`.
///
/// Field names match the JSON emitted by sglink-server (`token`, `relay_path`,
/// `expires_in_secs`, `pair_timeout_secs`, `device_id`). The server's `ok`
/// marker is implied by the HTTP 200 status.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayToken {
    /// Single-use pairing token (32 hex characters from sglink-server).
    pub token: String,
    /// Path to use on the relay listener: `/relay?token=<token>`.
    pub relay_path: String,
    /// Seconds the token stays valid for the first client's connect.
    pub expires_in_secs: u64,
    /// Seconds the first client waits for the second client to pair.
    pub pair_timeout_secs: u64,
    /// Device id echoed from the token request, when one was supplied.
    #[serde(default)]
    pub device_id: Option<String>,
}

impl fmt::Debug for RelayToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Do not print the token or the path that embeds it.
        formatter
            .debug_struct("RelayToken")
            .field("token", &"<redacted>")
            .field("relay_path", &"<redacted>")
            .field("expires_in_secs", &self.expires_in_secs)
            .field("pair_timeout_secs", &self.pair_timeout_secs)
            .field("device_id", &self.device_id)
            .finish()
    }
}

/// Client for the L3 self-hosted TCP relay on sglink-server's 9585 listener.
///
/// The endpoint is a plain `host:port` authority (the port is required), or
/// the same authority with an `http://` / `https://` / `ws://` / `wss://`
/// prefix. `https://` and `wss://` both select TLS: the token request uses
/// `https://` and the `/relay` WebSocket uses `wss://`. Root certificates come
/// from the system store plus an optional `SGLINK_TLS_EXTRA_CA` PEM file (or
/// an explicit [`RelayClient::with_tls_extra_ca`] path).
#[derive(Debug, Clone)]
pub struct RelayClient {
    endpoint: String,
    authority: String,
    tls: bool,
    tls_extra_ca: Option<PathBuf>,
    device_id: Option<String>,
    http_timeout: Duration,
    connect_timeout: Duration,
}

impl RelayClient {
    /// Create a client for `endpoint`, e.g. `127.0.0.1:9585`,
    /// `http://127.0.0.1:9585`, `ws://relay.example.com:9585`,
    /// `wss://relay.example.com:9585` or `https://relay.example.com:9585`.
    /// TLS schemes are normalized to a `wss://` [`RelayClient::endpoint`].
    ///
    /// # Errors
    ///
    /// Returns [`LinkError::Endpoint`] when the string has no usable host and
    /// port, carries a path/query, or uses an unsupported scheme.
    pub fn new(endpoint: impl AsRef<str>) -> Result<Self, LinkError> {
        let parsed = parse_endpoint(endpoint.as_ref())?;
        Ok(Self {
            endpoint: parsed.normalized(),
            authority: parsed.authority,
            tls: parsed.tls,
            tls_extra_ca: None,
            device_id: None,
            http_timeout: DEFAULT_HTTP_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        })
    }

    /// Create a client from an already-resolved socket address.
    pub fn from_addr(addr: SocketAddr) -> Self {
        let authority = addr.to_string();
        Self {
            endpoint: authority.clone(),
            authority,
            tls: false,
            tls_extra_ca: None,
            device_id: None,
            http_timeout: DEFAULT_HTTP_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        }
    }

    /// Use a specific PEM file of extra trusted root certificates (in addition
    /// to the system roots) for TLS connections. Takes precedence over
    /// `SGLINK_TLS_EXTRA_CA`.
    pub fn with_tls_extra_ca(mut self, path: impl Into<PathBuf>) -> Self {
        self.tls_extra_ca = Some(path.into());
        self
    }

    /// Whether this endpoint selects TLS (`wss://` / `https://`).
    pub fn is_tls(&self) -> bool {
        self.tls
    }

    /// Include `device_id` in the `/api/relay-token` request body. The server
    /// validates and echoes it; it does not bind the token to the device.
    pub fn with_device_id(mut self, device_id: impl Into<String>) -> Self {
        self.device_id = Some(device_id.into());
        self
    }

    /// Override the timeout for `POST /api/relay-token` (default 5 s).
    pub fn with_http_timeout(mut self, timeout: Duration) -> Self {
        self.http_timeout = timeout;
        self
    }

    /// Override the timeout for the `/relay` TCP connect + WebSocket upgrade
    /// (default 10 s).
    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// The normalized endpoint: `host:port` for plaintext, `wss://host:port`
    /// when TLS is selected.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Request a fresh single-use relay token with `POST /api/relay-token`.
    ///
    /// Share the returned token with the peer over signaling; both sides then
    /// call [`RelayClient::connect_with_token`] with the same value.
    ///
    /// # Errors
    ///
    /// [`LinkError::Http`] / [`LinkError::Timeout`] for transport failures,
    /// [`LinkError::TokenHttp`] for a non-200 reply (for example a rejected
    /// `device_id`) and [`LinkError::TokenResponse`] for a malformed body.
    pub async fn request_token(&self) -> Result<RelayToken, LinkError> {
        let body = match &self.device_id {
            Some(device_id) => serde_json::json!({ "device_id": device_id }).to_string(),
            None => "{}".to_string(),
        };
        let request = format!(
            "POST /api/relay-token HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            self.authority,
            body.len(),
            body
        );
        let exchange = async {
            let mut stream =
                tls::connect_stream(&self.authority, self.tls, self.tls_extra_ca.as_deref())
                    .await
                    .map_err(|error| {
                        if self.tls {
                            LinkError::Tls(error.to_string())
                        } else {
                            LinkError::Http(error.to_string())
                        }
                    })?;
            stream
                .write_all(request.as_bytes())
                .await
                .map_err(|error| LinkError::Http(format!("write token request: {error}")))?;
            stream
                .flush()
                .await
                .map_err(|error| LinkError::Http(format!("flush token request: {error}")))?;
            let mut response = Vec::new();
            stream
                .read_to_end(&mut response)
                .await
                .map_err(|error| LinkError::Http(format!("read token response: {error}")))?;
            Ok::<Vec<u8>, LinkError>(response)
        };
        let response = tokio::time::timeout(self.http_timeout, exchange)
            .await
            .map_err(|_| LinkError::Timeout {
                operation: "relay token request",
                elapsed: self.http_timeout,
            })??;
        parse_token_response(&response)
    }

    /// Request a fresh token and immediately open the `/relay` WebSocket with
    /// it.
    ///
    /// This is the convenience path for the side that issues the token; the
    /// token stays available through [`RelayConnection::token`] so it can be
    /// shared with the peer before the peer calls
    /// [`RelayClient::connect_with_token`].
    ///
    /// # Errors
    ///
    /// Everything [`RelayClient::request_token`] can return, plus the
    /// WebSocket errors of [`RelayClient::connect_with_token`].
    pub async fn connect(&self) -> Result<RelayConnection, LinkError> {
        let token = self.request_token().await?;
        let path = normalize_relay_path(&token.relay_path);
        let mut connection = self.open(&path).await?;
        connection.token = Some(token);
        Ok(connection)
    }

    /// Open `ws://<endpoint>/relay?token=<token>` with a token obtained
    /// elsewhere (signaling, a shared token slot, a test).
    ///
    /// Returns as soon as the WebSocket upgrade completes. For the first
    /// client this happens before the peer arrives; for the second client it
    /// happens when the server pairs the two sockets. Server-side rejection
    /// (unknown / expired / timed-out token) arrives later as a text error
    /// frame, surfaced by [`RelayConnection::recv_message`] /
    /// [`RelayConnection::recv_raw`] as [`LinkError::Relay`].
    ///
    /// # Errors
    ///
    /// [`LinkError::Timeout`] if the TCP connect + upgrade exceeds the
    /// configured connect timeout, [`LinkError::WebSocket`] for transport or
    /// handshake failures (including HTTP 400 for an empty token).
    pub async fn connect_with_token(&self, token: &str) -> Result<RelayConnection, LinkError> {
        let path = format!("/relay?token={}", encode_query_value(token));
        self.open(&path).await
    }

    async fn open(&self, relay_path: &str) -> Result<RelayConnection, LinkError> {
        let scheme = if self.tls { "wss" } else { "ws" };
        let url = format!("{scheme}://{}{relay_path}", self.authority);
        let upgrade = tls::connect_websocket(&url, self.tls, self.tls_extra_ca.as_deref());
        let stream = tokio::time::timeout(self.connect_timeout, upgrade)
            .await
            .map_err(|_| LinkError::Timeout {
                operation: "relay websocket connect",
                elapsed: self.connect_timeout,
            })??;
        Ok(RelayConnection {
            // Box the WebSocket stream: the TLS variant of `MaybeTlsStream` is
            // large, and keeping `RelayConnection` small keeps downstream enums
            // such as `sglink-flow`'s `Connection` compact.
            stream: Box::new(stream),
            relay_path: relay_path.to_string(),
            token: None,
            closed: false,
        })
    }
}

/// A paired `/relay` WebSocket carrying [`LinkMessage`] frames.
///
/// Binary WebSocket frames are the `LinkMessage` wire format
/// (`uleb128(len) || CBOR`, produced by [`LinkMessage::to_frame`]); use
/// [`RelayConnection::send_raw`] / [`RelayConnection::recv_raw`] when the
/// caller wants to own framing. Text frames are reserved for relay error
/// frames from sglink-server.
pub struct RelayConnection {
    stream: Box<WebSocketStream<MaybeTlsStream<TcpStream>>>,
    relay_path: String,
    token: Option<RelayToken>,
    closed: bool,
}

impl fmt::Debug for RelayConnection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print the relay path: it embeds the single-use token.
        formatter
            .debug_struct("RelayConnection")
            .field("closed", &self.closed)
            .field("has_token", &self.token.is_some())
            .finish_non_exhaustive()
    }
}

impl RelayConnection {
    /// The relay path (including `?token=...`) used to open this connection.
    pub fn relay_path(&self) -> &str {
        &self.relay_path
    }

    /// The token fetched by [`RelayClient::connect`], if this connection was
    /// opened that way. Connections opened with
    /// [`RelayClient::connect_with_token`] do not retain the token.
    pub fn token(&self) -> Option<&RelayToken> {
        self.token.as_ref()
    }

    /// Whether the connection has been closed locally or by the peer.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Encode `message` with [`LinkMessage::to_frame`] and send it as one
    /// binary WebSocket frame.
    ///
    /// # Errors
    ///
    /// [`LinkError::Frame`] if encoding fails, [`LinkError::Closed`] after
    /// [`RelayConnection::close`] or a received Close, and
    /// [`LinkError::WebSocket`] for transport failures.
    pub async fn send_message(&mut self, message: &LinkMessage) -> Result<(), LinkError> {
        let frame = message.to_frame()?;
        self.send_raw(&frame).await
    }

    /// Send one raw binary WebSocket frame. The relay server forwards the
    /// payload verbatim to the paired peer.
    ///
    /// # Errors
    ///
    /// [`LinkError::Closed`] when the connection is already closed, otherwise
    /// [`LinkError::WebSocket`].
    pub async fn send_raw(&mut self, payload: &[u8]) -> Result<(), LinkError> {
        if self.closed {
            return Err(LinkError::Closed);
        }
        self.stream
            .send(WsMessage::Binary(payload.to_vec().into()))
            .await?;
        Ok(())
    }

    /// Receive the next raw binary WebSocket frame, or `Ok(None)` when the
    /// peer closed the relay session.
    ///
    /// Ping/Pong control frames are handled by the WebSocket stack and
    /// skipped. A text frame is interpreted as a relay error JSON frame and
    /// returned as [`LinkError::Relay`]; any other text is
    /// [`LinkError::UnexpectedText`].
    ///
    /// # Errors
    ///
    /// [`LinkError::Relay`] / [`LinkError::UnexpectedText`] for server error
    /// text frames, [`LinkError::WebSocket`] for transport failures.
    pub async fn recv_raw(&mut self) -> Result<Option<Vec<u8>>, LinkError> {
        match self.next_incoming().await? {
            Some(Incoming::Binary(payload)) => Ok(Some(payload)),
            Some(Incoming::Text(text)) => Err(relay_error_from_text(text)),
            None => Ok(None),
        }
    }

    /// Receive one binary frame and decode it with [`LinkMessage::from_frame`].
    ///
    /// Returns `Ok(None)` on a clean close (Close frame or end of stream), so
    /// callers can treat the end of a relay session as a normal event.
    ///
    /// # Errors
    ///
    /// [`LinkError::Frame`] for malformed `LinkMessage` bytes,
    /// [`LinkError::Relay`] for a server error frame, and
    /// [`LinkError::WebSocket`] for transport failures.
    pub async fn recv_message(&mut self) -> Result<Option<LinkMessage>, LinkError> {
        let Some(frame) = self.recv_raw().await? else {
            return Ok(None);
        };
        Ok(Some(LinkMessage::from_frame(&frame)?))
    }

    /// Send a WebSocket Close frame. Calling this more than once, or after the
    /// peer already closed, is a no-op.
    ///
    /// # Errors
    ///
    /// [`LinkError::WebSocket`] if the Close frame cannot be written.
    pub async fn close(&mut self) -> Result<(), LinkError> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        WebSocketStream::close(&mut self.stream, None).await?;
        Ok(())
    }

    async fn next_incoming(&mut self) -> Result<Option<Incoming>, LinkError> {
        loop {
            let message = match self.stream.next().await {
                None => {
                    self.closed = true;
                    return Ok(None);
                }
                Some(Ok(message)) => message,
                Some(Err(error)) => {
                    self.closed = true;
                    return Err(error.into());
                }
            };
            match message {
                WsMessage::Binary(payload) => {
                    return Ok(Some(Incoming::Binary(payload.to_vec())));
                }
                WsMessage::Text(text) => {
                    return Ok(Some(Incoming::Text(text.as_str().to_owned())));
                }
                WsMessage::Close(_) => {
                    self.closed = true;
                    return Ok(None);
                }
                WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => {}
            }
        }
    }
}

/// One data frame after skipping WebSocket control traffic.
enum Incoming {
    Binary(Vec<u8>),
    Text(String),
}

/// A parsed endpoint: normalized `host:port` authority plus whether TLS
/// (`https://` / `wss://`) was requested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedEndpoint {
    pub(crate) authority: String,
    pub(crate) tls: bool,
}

impl ParsedEndpoint {
    /// Canonical endpoint string: `host:port` for plaintext, `wss://host:port`
    /// for TLS.
    pub(crate) fn normalized(&self) -> String {
        if self.tls {
            format!("wss://{}", self.authority)
        } else {
            self.authority.clone()
        }
    }
}

/// Parse a `host:port` authority, optionally prefixed with `http://`,
/// `https://`, `ws://` or `wss://`. `https://` and `wss://` both select TLS;
/// plaintext schemes keep `tls = false`.
///
/// Shared with the `/ws` signaling client in [`crate::signal`] so both
/// endpoints are parsed the same way.
pub(crate) fn parse_endpoint(input: &str) -> Result<ParsedEndpoint, LinkError> {
    let trimmed = input.trim();
    let (endpoint, tls) = match trimmed.split_once("://") {
        Some((scheme, rest)) => match scheme.to_ascii_lowercase().as_str() {
            "http" | "ws" => (rest, false),
            "https" | "wss" => (rest, true),
            _ => {
                return Err(LinkError::Endpoint {
                    input: trimmed.to_string(),
                    reason: "unsupported scheme; expected http://, https://, ws://, wss:// or host:port",
                });
            }
        },
        None => (trimmed, false),
    };
    let authority = endpoint.trim_end_matches('/');
    if authority.is_empty()
        || authority.contains('/')
        || authority.contains('?')
        || authority.contains('#')
        || authority.chars().any(char::is_whitespace)
    {
        return Err(LinkError::Endpoint {
            input: trimmed.to_string(),
            reason: "expected `host:port` with no path, query or whitespace",
        });
    }
    let Some((host, port)) = authority.rsplit_once(':') else {
        return Err(LinkError::Endpoint {
            input: trimmed.to_string(),
            reason: "missing port; expected `host:port`",
        });
    };
    if host.is_empty() || port.parse::<u16>().is_err() {
        return Err(LinkError::Endpoint {
            input: trimmed.to_string(),
            reason: "invalid host or port; expected `host:port`",
        });
    }
    Ok(ParsedEndpoint {
        authority: authority.to_string(),
        tls,
    })
}

/// Make sure a server-supplied `relay_path` is an absolute path before
/// appending it to the `ws://<authority>` base.
fn normalize_relay_path(relay_path: &str) -> String {
    if relay_path.starts_with('/') {
        relay_path.to_string()
    } else {
        format!("/{relay_path}")
    }
}

/// Percent-encode a query value (tokens from sglink-server are hex and pass
/// through unchanged).
fn encode_query_value(value: &str) -> String {
    use std::fmt::Write as _;

    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(&mut encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// Parse the raw HTTP/1.1 reply of `POST /api/relay-token`.
fn parse_token_response(raw: &[u8]) -> Result<RelayToken, LinkError> {
    let text = std::str::from_utf8(raw)
        .map_err(|error| LinkError::TokenResponse(format!("response is not UTF-8: {error}")))?;
    let (head, body) = text.split_once("\r\n\r\n").ok_or_else(|| {
        LinkError::TokenResponse("malformed HTTP response (no header terminator)".to_string())
    })?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| LinkError::TokenResponse("malformed HTTP status line".to_string()))?;
    if status != 200 {
        return Err(LinkError::TokenHttp {
            status,
            body: body.to_string(),
        });
    }
    serde_json::from_str::<RelayToken>(body)
        .map_err(|error| LinkError::TokenResponse(format!("invalid JSON body ({error}): {body}")))
}

/// Turn a server text frame into a typed error: relay error JSON becomes
/// [`LinkError::Relay`], anything else [`LinkError::UnexpectedText`].
fn relay_error_from_text(text: String) -> LinkError {
    #[derive(Deserialize)]
    struct ErrorFrame {
        #[serde(rename = "type")]
        kind: Option<String>,
        code: Option<String>,
        message: Option<String>,
    }

    if let Ok(frame) = serde_json::from_str::<ErrorFrame>(&text)
        && frame.kind.as_deref() == Some("error")
        && let (Some(code), Some(message)) = (frame.code, frame.message)
    {
        return LinkError::Relay { code, message };
    }
    LinkError::UnexpectedText(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_parsing_normalizes_supported_forms() {
        let parsed = parse_endpoint("127.0.0.1:9585").unwrap();
        assert_eq!(parsed.authority, "127.0.0.1:9585");
        assert!(!parsed.tls);
        assert_eq!(parsed.normalized(), "127.0.0.1:9585");
        assert_eq!(
            parse_endpoint("http://127.0.0.1:9585/").unwrap().authority,
            "127.0.0.1:9585"
        );
        assert_eq!(
            parse_endpoint(" ws://relay.example.com:9585 ")
                .unwrap()
                .authority,
            "relay.example.com:9585"
        );
        assert_eq!(
            parse_endpoint("[::1]:9585").unwrap().authority,
            "[::1]:9585"
        );

        // TLS schemes: https:// and wss:// both set tls, normalized to wss://.
        for tls_input in [
            "wss://127.0.0.1:9585",
            "https://127.0.0.1:9585",
            "WSS://127.0.0.1:9585/",
            " https://127.0.0.1:9585 ",
        ] {
            let parsed = parse_endpoint(tls_input).unwrap_or_else(|e| panic!("{tls_input:?}: {e}"));
            assert_eq!(parsed.authority, "127.0.0.1:9585", "{tls_input:?}");
            assert!(parsed.tls, "{tls_input:?}");
            assert_eq!(parsed.normalized(), "wss://127.0.0.1:9585", "{tls_input:?}");
        }
        // Plaintext schemes never select TLS.
        for plain_input in [
            "127.0.0.1:9585",
            "http://127.0.0.1:9585",
            "ws://127.0.0.1:9585",
        ] {
            let parsed = parse_endpoint(plain_input).unwrap();
            assert!(!parsed.tls, "{plain_input:?}");
            assert_eq!(parsed.normalized(), "127.0.0.1:9585", "{plain_input:?}");
        }
        for bad in [
            "",
            "127.0.0.1",
            "127.0.0.1:notaport",
            "127.0.0.1:9585/relay",
            "http://127.0.0.1:9585/path",
            "https://127.0.0.1:9585/path",
            "wss://127.0.0.1:9585/relay",
            "ftp://127.0.0.1:9585",
            "relay host:9585",
        ] {
            assert!(parse_endpoint(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn query_values_are_percent_encoded() {
        assert_eq!(encode_query_value("0123abcdef"), "0123abcdef");
        assert_eq!(encode_query_value("a b&c=d/e"), "a%20b%26c%3Dd%2Fe");
    }

    #[test]
    fn token_response_parser_handles_success_and_errors() {
        let ok = concat!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n",
            r#"{"ok":true,"token":"abc123","relay_path":"/relay?token=abc123","expires_in_secs":30,"pair_timeout_secs":15,"device_id":null}"#
        );
        let token = parse_token_response(ok.as_bytes()).unwrap();
        assert_eq!(token.token, "abc123");
        assert_eq!(token.relay_path, "/relay?token=abc123");
        assert_eq!(token.expires_in_secs, 30);
        assert_eq!(token.pair_timeout_secs, 15);
        assert_eq!(token.device_id, None);

        let bad_request = concat!(
            "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\n\r\n",
            r#"{"ok":false,"error":"invalid_request","message":"device_id must not be empty"}"#
        );
        match parse_token_response(bad_request.as_bytes()).unwrap_err() {
            LinkError::TokenHttp { status, body } => {
                assert_eq!(status, 400);
                assert!(body.contains("invalid_request"));
            }
            other => panic!("unexpected error: {other:?}"),
        }

        assert!(matches!(
            parse_token_response(b"HTTP/1.1 200 OK\r\n\r\nnot json").unwrap_err(),
            LinkError::TokenResponse(_)
        ));
        assert!(matches!(
            parse_token_response(b"garbage").unwrap_err(),
            LinkError::TokenResponse(_)
        ));
    }

    #[test]
    fn relay_error_frames_are_typed() {
        let error = relay_error_from_text(
            r#"{"type":"error","code":"relay_pair_timeout","message":"no second client"}"#
                .to_string(),
        );
        assert_eq!(error.relay_code(), Some("relay_pair_timeout"));
        assert!(matches!(
            relay_error_from_text("plain text".to_string()),
            LinkError::UnexpectedText(_)
        ));
        assert!(matches!(
            relay_error_from_text(r#"{"type":"other","code":"x","message":"y"}"#.to_string()),
            LinkError::UnexpectedText(_)
        ));
    }

    #[test]
    fn relay_paths_are_made_absolute() {
        assert_eq!(normalize_relay_path("/relay?token=a"), "/relay?token=a");
        assert_eq!(normalize_relay_path("relay?token=a"), "/relay?token=a");
    }
}
