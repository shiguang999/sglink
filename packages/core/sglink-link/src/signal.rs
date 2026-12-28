// SPDX-License-Identifier: AGPL-3.0-or-later
//! WebSocket `/ws` signaling client for sglink-server, plus the relay-token
//! exchange that joins signaling with the L3 `/relay` connection.
//!
//! sglink-server's `/ws` endpoint speaks JSON text frames
//! (`docs/deploy/连接与端口方案-v7-四级回落.md`, server README §8):
//!
//! | request | server reply |
//! |---|---|
//! | `{"type":"register","device_id":"alice"}` | `{"type":"ack","op":"register","device_id":"alice","connections":1}` |
//! | `{"type":"lookup","device_id":"bob"}` | `{"type":"lookup_result","device_id":"bob","online":true,"connections":1}` |
//! | `{"type":"signal","to":"bob","data":<json>}` | sender: `{"type":"ack","op":"signal","to":"bob","delivered":1}`; receiver: `{"type":"signal","from":"alice","to":"bob","data":<json>}` |
//! | `{"type":"unregister"}` | `{"type":"ack","op":"unregister","device_id":"alice"}` |
//!
//! Failures arrive as `{"type":"error","code":..,"message":..,"op":..}` and are
//! surfaced as [`LinkError::Signal`] (`signal_code()` returns the code).
//!
//! [`SignalClient`] owns a background task that serializes requests on the
//! socket, matches replies to the in-flight requests in order (the server sends
//! exactly one reply per client frame, in order), and forwards incoming
//! `signal` frames to an async queue read by [`SignalClient::recv_signal`].
//! Because the server's replies carry no request id, the queue is FIFO: a
//! timed-out request stays in the queue until its reply arrives (or the socket
//! closes) so later replies never get mis-matched to the wrong request.
//!
//! # Relay token exchange
//!
//! [`SignalClient::offer_relay_token`] requests a single-use token from
//! `POST /api/relay-token`, sends it to the peer as
//! `{"type":"relay_token","token":"...","relay_path":"/relay?token=..."}`
//! ([`RelayTokenOffer`]), and opens `/relay`; [`SignalClient::accept_relay_token`]
//! waits for that signal and opens `/relay` with the received token. Both
//! return a paired [`RelayConnection`]. [`pair_via_signal`] is a symmetric
//! convenience wrapper (it elects the offerer by registered device id order).
//! Signals that are not relay-token offers are kept in an internal backlog and
//! returned by the next [`SignalClient::recv_signal`] call.

use std::collections::VecDeque;
use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::error::LinkError;
use crate::relay::{
    DEFAULT_CONNECT_TIMEOUT, RelayClient, RelayConnection, RelayToken, parse_endpoint,
};
use crate::tls;

/// Default timeout for one signaling request (register / lookup / signal /
/// unregister ack, ping or close).
pub const DEFAULT_SIGNAL_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Default timeout for waiting for the peer's relay-token offer in
/// [`SignalClient::accept_relay_token`] / [`pair_via_signal`].
pub const DEFAULT_SIGNAL_PAIR_TIMEOUT: Duration = Duration::from_secs(30);

/// A `signal` frame forwarded by sglink-server:
/// `{"type":"signal","from":"alice","to":"bob","data":<json>}`.
///
/// `data` is arbitrary JSON chosen by the sender; the server forwards it
/// verbatim. This crate uses [`RelayTokenOffer`] as one convention for
/// `data`, but callers may send any value (SDP/ICE candidates, chat, ...).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Signal {
    /// Device id the server recorded for the sending connection.
    pub from: String,
    /// Target device id from the original `signal` request.
    pub to: String,
    /// Sender-supplied payload, forwarded verbatim.
    pub data: Value,
}

/// Successful reply to a `lookup` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupResult {
    /// Device id that was looked up.
    pub device_id: String,
    /// Whether the device has at least one registered connection. The current
    /// server only sends `lookup_result` when the device is online; an offline
    /// device instead yields [`LinkError::Signal`] with `device_not_found`.
    pub online: bool,
    /// Number of live WS connections registered as this device.
    pub connections: usize,
}

impl LookupResult {
    /// Whether the device is currently online (`online` and at least one
    /// registered connection).
    pub fn is_online(&self) -> bool {
        self.online && self.connections > 0
    }
}

/// Successful reply to a `register` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterAck {
    /// Device id the connection is now registered as.
    pub device_id: String,
    /// Number of live connections registered as this device, including this
    /// one. A duplicate `register` on the same connection keeps it at 1.
    pub connections: usize,
}

/// Successful reply to a `send_signal` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalAck {
    /// Target device id echoed by the server.
    pub to: String,
    /// Number of target connections the signal was queued to. The server
    /// replies with `device_offline` instead of a zero delivery count.
    pub delivered: usize,
}

/// Successful reply to an `unregister` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnregisterAck {
    /// Device id that was unregistered from this connection.
    pub device_id: String,
}

/// JSON payload carried in `signal.data` to hand a relay token to the peer.
///
/// Wire shape:
///
/// ```json
/// {
///   "type": "relay_token",
///   "token": "0123456789abcdef0123456789abcdef",
///   "relay_path": "/relay?token=0123456789abcdef0123456789abcdef",
///   "expires_in_secs": 30,
///   "pair_timeout_secs": 15,
///   "device_id": "alice"
/// }
/// ```
///
/// Only `type` and `token` are required on the receiving side; the metadata
/// fields are optional and omitted when `None`. [`RelayTokenOffer::from_token`]
/// fills them from the `POST /api/relay-token` reply. The `relay_path` is
/// informational: the accept side always opens `/relay?token=<token>` itself.
///
/// `Debug` redacts `token` and `relay_path`, mirroring [`RelayToken`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayTokenOffer {
    /// Always [`RelayTokenOffer::KIND`] (`relay_token`) for payloads produced
    /// by this crate.
    #[serde(rename = "type")]
    pub kind: String,
    /// Single-use relay pairing token.
    pub token: String,
    /// Relay path embedded in the token reply (`/relay?token=<token>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_path: Option<String>,
    /// Token validity window reported by `/api/relay-token`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_secs: Option<u64>,
    /// Pairing wait timeout reported by `/api/relay-token`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_timeout_secs: Option<u64>,
    /// Device id echoed by `/api/relay-token`, when one was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
}

impl fmt::Debug for RelayTokenOffer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RelayTokenOffer")
            .field("kind", &self.kind)
            .field("token", &"<redacted>")
            .field(
                "relay_path",
                &self.relay_path.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_in_secs", &self.expires_in_secs)
            .field("pair_timeout_secs", &self.pair_timeout_secs)
            .field("device_id", &self.device_id)
            .finish()
    }
}

impl RelayTokenOffer {
    /// `type` value that marks a relay-token signal payload.
    pub const KIND: &'static str = "relay_token";

    /// Build the payload from a `POST /api/relay-token` reply.
    pub fn from_token(token: &RelayToken) -> Self {
        Self {
            kind: Self::KIND.to_string(),
            token: token.token.clone(),
            relay_path: Some(token.relay_path.clone()),
            expires_in_secs: Some(token.expires_in_secs),
            pair_timeout_secs: Some(token.pair_timeout_secs),
            device_id: token.device_id.clone(),
        }
    }

    /// Parse `signal.data` as a relay-token offer.
    ///
    /// Returns `None` when `data` is not a JSON object with
    /// `type == "relay_token"` and a non-empty `token`, so callers can keep
    /// using `signal.data` for other message kinds.
    pub fn parse(data: &Value) -> Option<Self> {
        let offer: Self = serde_json::from_value(data.clone()).ok()?;
        if offer.kind != Self::KIND || offer.token.trim().is_empty() {
            return None;
        }
        Some(offer)
    }

    /// The relay token carried by this offer.
    pub fn token(&self) -> &str {
        &self.token
    }
}

/// Builder + live connection for the `/ws` signaling endpoint.
///
/// `new` / `from_addr` validate the endpoint and configure timeouts without
/// touching the network; `open` (or the associated [`SignalClient::connect`])
/// performs the WebSocket upgrade and spawns the background dispatcher.
///
/// The endpoint follows exactly the same rules as [`RelayClient`]: a
/// `host:port` authority optionally prefixed with `http://`, `https://`,
/// `ws://` or `wss://`. A path is rejected; the client always opens
/// `ws://<authority>/ws` (or `wss://<authority>/ws` when TLS is selected).
/// TLS uses the system roots plus an optional `SGLINK_TLS_EXTRA_CA` PEM file
/// (or an explicit [`SignalClient::with_tls_extra_ca`] path).
///
/// After `open`, request methods (`register`, `lookup`, `send_signal`,
/// `unregister`, `ping`) take `&mut self`, await the matching server reply and
/// return [`LinkError::Signal`] for server error frames. Incoming signals are
/// delivered through [`SignalClient::recv_signal`] /
/// [`SignalClient::recv_signal_timeout`]. All methods apply the configured
/// request timeout (default 5 s, [`DEFAULT_SIGNAL_REQUEST_TIMEOUT`]).
pub struct SignalClient {
    endpoint: String,
    authority: String,
    tls: bool,
    tls_extra_ca: Option<PathBuf>,
    connect_timeout: Duration,
    request_timeout: Duration,
    pair_timeout: Duration,
    heartbeat: Option<Duration>,
    inner: Option<SignalInner>,
    registered_device: Option<String>,
    /// Signals received while a `pair_via_signal` helper was waiting for a
    /// relay-token offer; handed out by the next `recv_signal` call.
    backlog: VecDeque<Signal>,
}

impl fmt::Debug for SignalClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SignalClient")
            .field("endpoint", &self.endpoint)
            .field("connected", &self.inner.is_some())
            .field("closed", &self.is_closed())
            .field("registered_device", &self.registered_device)
            .field("queued_signals", &self.backlog.len())
            .finish_non_exhaustive()
    }
}

struct SignalInner {
    commands: mpsc::UnboundedSender<Command>,
    incoming: mpsc::UnboundedReceiver<Inbound>,
    closed: Arc<AtomicBool>,
}

impl SignalClient {
    /// Validate `endpoint` and return an unconnected client.
    ///
    /// `endpoint` is `host:port`, `http://host:port`, `https://host:port`,
    /// `ws://host:port` or `wss://host:port` (the port is required). The `/ws`
    /// path is appended by the client; a trailing `/ws` on the input is
    /// accepted and stripped, any other path/query is rejected. Call
    /// [`SignalClient::open`] to connect, or use [`SignalClient::connect`] to
    /// do both in one step.
    ///
    /// # Errors
    ///
    /// [`LinkError::Endpoint`] for an invalid endpoint or an unsupported scheme.
    pub fn new(endpoint: impl AsRef<str>) -> Result<Self, LinkError> {
        let parsed = parse_endpoint(strip_ws_path(endpoint.as_ref()))?;
        Ok(Self {
            endpoint: parsed.normalized(),
            authority: parsed.authority,
            tls: parsed.tls,
            tls_extra_ca: None,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            request_timeout: DEFAULT_SIGNAL_REQUEST_TIMEOUT,
            pair_timeout: DEFAULT_SIGNAL_PAIR_TIMEOUT,
            heartbeat: None,
            inner: None,
            registered_device: None,
            backlog: VecDeque::new(),
        })
    }

    /// Create an unconnected client from an already-resolved socket address.
    pub fn from_addr(addr: SocketAddr) -> Self {
        let authority = addr.to_string();
        Self {
            endpoint: authority.clone(),
            authority,
            tls: false,
            tls_extra_ca: None,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            request_timeout: DEFAULT_SIGNAL_REQUEST_TIMEOUT,
            pair_timeout: DEFAULT_SIGNAL_PAIR_TIMEOUT,
            heartbeat: None,
            inner: None,
            registered_device: None,
            backlog: VecDeque::new(),
        }
    }

    /// Parse `endpoint`, connect `ws://<endpoint>/ws` and return the live
    /// client. Equivalent to `SignalClient::new(endpoint)?.open().await`.
    ///
    /// # Errors
    ///
    /// [`LinkError::Endpoint`] for a bad endpoint, [`LinkError::Timeout`]
    /// (`operation: "signal websocket connect"`) when the TCP connect + WS
    /// upgrade exceeds the connect timeout (default 10 s), and
    /// [`LinkError::WebSocket`] for transport or handshake failures (for
    /// example a non-101 response).
    pub async fn connect(endpoint: impl AsRef<str>) -> Result<Self, LinkError> {
        Self::new(endpoint)?.open().await
    }

    /// Override the TCP connect + WebSocket upgrade timeout (default 10 s).
    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Override the per-request timeout (default 5 s).
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Override how long `accept_relay_token` / `pair_via_signal` waits for
    /// the peer's relay-token offer (default 30 s).
    pub fn with_pair_timeout(mut self, timeout: Duration) -> Self {
        self.pair_timeout = timeout;
        self
    }

    /// Send a WebSocket Ping every `interval` while connected (default: no
    /// periodic ping). A zero interval disables the heartbeat. This keeps
    /// idle NAT/proxy mappings alive; it does not implement a pong deadline or
    /// automatic reconnect. [`SignalClient::ping`] sends a single ping.
    pub fn with_heartbeat_interval(mut self, interval: Duration) -> Self {
        self.heartbeat = (!interval.is_zero()).then_some(interval);
        self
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

    /// The normalized endpoint: `host:port` for plaintext, `wss://host:port`
    /// when TLS is selected.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// The device id registered on this connection, if any (the last successful
    /// [`SignalClient::register`] that has not been unregistered).
    pub fn registered_device(&self) -> Option<&str> {
        self.registered_device.as_deref()
    }

    /// Whether the client is connected (has a live dispatcher handle).
    pub fn is_connected(&self) -> bool {
        self.inner.is_some()
    }

    /// Whether the client is not connected, was closed, or the socket died.
    /// A fresh, never-opened client also reports `true`.
    pub fn is_closed(&self) -> bool {
        match &self.inner {
            None => true,
            Some(inner) => inner.closed.load(Ordering::Relaxed),
        }
    }

    /// Perform the WebSocket upgrade and start the background dispatcher.
    ///
    /// Consumes the builder and returns it in the connected state. On failure
    /// the client is dropped; nothing is left running.
    ///
    /// # Errors
    ///
    /// [`LinkError::Timeout`] (`operation: "signal websocket connect"`) or
    /// [`LinkError::WebSocket`], plus [`LinkError::SignalProtocol`] if the
    /// client is already connected.
    pub async fn open(mut self) -> Result<Self, LinkError> {
        if self.inner.is_some() {
            return Err(LinkError::SignalProtocol(
                "signal client is already connected".to_string(),
            ));
        }
        let scheme = if self.tls { "wss" } else { "ws" };
        let url = format!("{scheme}://{}/ws", self.authority);
        let upgrade = tls::connect_websocket(&url, self.tls, self.tls_extra_ca.as_deref());
        let stream = tokio::time::timeout(self.connect_timeout, upgrade)
            .await
            .map_err(|_| LinkError::Timeout {
                operation: "signal websocket connect",
                elapsed: self.connect_timeout,
            })??;
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (inbound_tx, inbound_rx) = mpsc::unbounded_channel();
        let closed = Arc::new(AtomicBool::new(false));
        let task_closed = Arc::clone(&closed);
        let heartbeat = self.heartbeat.map(tokio::time::interval);
        tokio::spawn(run_signal_loop(
            stream,
            command_rx,
            inbound_tx,
            task_closed,
            heartbeat,
        ));
        self.inner = Some(SignalInner {
            commands,
            incoming: inbound_rx,
            closed,
        });
        self.backlog.clear();
        Ok(self)
    }

    /// Register this connection as `device_id` and await the server `ack`.
    ///
    /// Registering the same id again on this connection is idempotent (the
    /// ack reports the device's connection count, typically still 1);
    /// registering a different id first unregisters the old one. On a server
    /// error the previous registration is left unchanged.
    ///
    /// # Errors
    ///
    /// [`LinkError::Signal`] for `invalid_request` (bad device id) and other
    /// server errors, [`LinkError::Timeout`], [`LinkError::SignalClosed`], or
    /// [`LinkError::SignalProtocol`] for a malformed ack.
    pub async fn register(
        &mut self,
        device_id: impl Into<String>,
    ) -> Result<RegisterAck, LinkError> {
        let device_id = device_id.into();
        let payload = json!({ "type": "register", "device_id": device_id });
        let value = self.request("signal register", "register", payload).await?;
        let context = "register ack";
        if value.get("type").and_then(Value::as_str) != Some("ack") {
            return Err(unexpected_reply(context, &value));
        }
        let ack = RegisterAck {
            device_id: required_str(&value, "device_id", context)?.to_string(),
            connections: required_usize(&value, "connections", context)?,
        };
        self.registered_device = Some(ack.device_id.clone());
        Ok(ack)
    }

    /// Look up whether `device_id` is online and how many connections it has.
    ///
    /// Lookup works on an unregistered connection. An offline device is a
    /// server error (`device_not_found`), not an `online: false` result.
    ///
    /// # Errors
    ///
    /// [`LinkError::Signal`] with `device_not_found` or `invalid_request`;
    /// transport/timeout/closed errors as for [`SignalClient::register`].
    pub async fn lookup(
        &mut self,
        device_id: impl Into<String>,
    ) -> Result<LookupResult, LinkError> {
        let device_id = device_id.into();
        let payload = json!({ "type": "lookup", "device_id": device_id });
        let value = self.request("signal lookup", "lookup", payload).await?;
        let context = "lookup_result";
        if value.get("type").and_then(Value::as_str) != Some("lookup_result") {
            return Err(unexpected_reply(context, &value));
        }
        Ok(LookupResult {
            device_id: required_str(&value, "device_id", context)?.to_string(),
            online: value
                .get("online")
                .and_then(Value::as_bool)
                .ok_or_else(|| missing_field(context, "online", &value))?,
            connections: required_usize(&value, "connections", context)?,
        })
    }

    /// Send `data` to every online connection of device `to`.
    ///
    /// `data` is any JSON value (`serde_json::json!`, a `Value`, a string,
    /// ...). The server requires this connection to have registered; it
    /// forwards `{"type":"signal","from":<self>,"to":<to>,"data":<data>}` to
    /// the target and replies with an ack carrying `delivered`.
    ///
    /// # Errors
    ///
    /// [`LinkError::Signal`] with `not_registered` (call [`SignalClient::register`]
    /// first), `device_offline` (target has no connection), or
    /// `invalid_request` (bad target id); transport/timeout/closed errors as
    /// for [`SignalClient::register`].
    pub async fn send_signal(
        &mut self,
        to: impl Into<String>,
        data: impl Into<Value>,
    ) -> Result<SignalAck, LinkError> {
        let to = to.into();
        let payload = json!({ "type": "signal", "to": to, "data": data.into() });
        let value = self.request("signal send", "signal", payload).await?;
        let context = "signal ack";
        if value.get("type").and_then(Value::as_str) != Some("ack") {
            return Err(unexpected_reply(context, &value));
        }
        Ok(SignalAck {
            to: value
                .get("to")
                .and_then(Value::as_str)
                .unwrap_or(&to)
                .to_string(),
            delivered: required_usize(&value, "delivered", context)?,
        })
    }

    /// Receive the next `signal` forwarded to this device by the server.
    ///
    /// Returns `Ok(None)` after a clean close (`SignalClient::close`, the
    /// server closing the socket, or the connection dropping). Server error
    /// frames that are not replies to a pending request are returned as
    /// `Err(LinkError::Signal { .. })`; malformed server frames as
    /// `Err(LinkError::SignalProtocol(_))`.
    ///
    /// Signals skipped by `accept_relay_token` / `pair_via_signal` (for
    /// example chat or candidate signals that arrived before the relay-token
    /// offer) are returned first, in arrival order.
    pub async fn recv_signal(&mut self) -> Result<Option<Signal>, LinkError> {
        if let Some(signal) = self.backlog.pop_front() {
            return Ok(Some(signal));
        }
        self.recv_raw_signal().await
    }

    /// [`SignalClient::recv_signal`] with a caller-supplied timeout.
    ///
    /// # Errors
    ///
    /// [`LinkError::Timeout`] with `operation: "signal recv"` when no signal
    /// arrives in time; otherwise like [`SignalClient::recv_signal`].
    pub async fn recv_signal_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<Signal>, LinkError> {
        tokio::time::timeout(timeout, self.recv_signal())
            .await
            .map_err(|_| LinkError::Timeout {
                operation: "signal recv",
                elapsed: timeout,
            })?
    }

    /// Unregister this connection from its current device id and await the ack.
    ///
    /// # Errors
    ///
    /// [`LinkError::Signal`] with `not_registered` when the connection is not
    /// registered; otherwise like [`SignalClient::register`].
    pub async fn unregister(&mut self) -> Result<UnregisterAck, LinkError> {
        let value = self
            .request(
                "signal unregister",
                "unregister",
                json!({ "type": "unregister" }),
            )
            .await?;
        self.finish_unregister(value)
    }

    /// Unregister only if the connection is currently registered as
    /// `device_id` (the server rejects a mismatch with `not_registered`).
    ///
    /// # Errors
    ///
    /// [`LinkError::Signal`] with `not_registered` for no registration or a
    /// mismatched id; otherwise like [`SignalClient::unregister`].
    pub async fn unregister_device(
        &mut self,
        device_id: impl Into<String>,
    ) -> Result<UnregisterAck, LinkError> {
        let payload = json!({ "type": "unregister", "device_id": device_id.into() });
        let value = self
            .request("signal unregister", "unregister", payload)
            .await?;
        self.finish_unregister(value)
    }

    fn finish_unregister(&mut self, value: Value) -> Result<UnregisterAck, LinkError> {
        let context = "unregister ack";
        if value.get("type").and_then(Value::as_str) != Some("ack") {
            return Err(unexpected_reply(context, &value));
        }
        let ack = UnregisterAck {
            device_id: required_str(&value, "device_id", context)?.to_string(),
        };
        if self.registered_device.as_deref() == Some(ack.device_id.as_str()) {
            self.registered_device = None;
        }
        Ok(ack)
    }

    /// Send one WebSocket Ping frame and wait until it has been written to the
    /// socket. sglink-server ignores Ping/Pong frames at the signaling layer;
    /// this is a keepalive / transport check, not a pong round-trip.
    ///
    /// # Errors
    ///
    /// [`LinkError::Timeout`] (`operation: "signal ping"`),
    /// [`LinkError::SignalClosed`], or [`LinkError::WebSocket`].
    pub async fn ping(&mut self) -> Result<(), LinkError> {
        let timeout = self.request_timeout;
        let (reply_tx, reply_rx) = oneshot::channel();
        {
            let inner = self.inner.as_ref().ok_or(LinkError::SignalClosed)?;
            if inner.closed.load(Ordering::Relaxed) {
                return Err(LinkError::SignalClosed);
            }
            inner
                .commands
                .send(Command::Ping { reply: reply_tx })
                .map_err(|_| LinkError::SignalClosed)?;
        }
        tokio::time::timeout(timeout, reply_rx)
            .await
            .map_err(|_| LinkError::Timeout {
                operation: "signal ping",
                elapsed: timeout,
            })?
            .map_err(|_| LinkError::SignalClosed)?
    }

    /// Close the `/ws` WebSocket and stop the dispatcher. Idempotent: closing
    /// an already-closed client returns `Ok(())`. Unread signals, in-flight
    /// requests and the backlog are discarded.
    ///
    /// # Errors
    ///
    /// [`LinkError::Timeout`] (`operation: "signal close"`) when the Close
    /// frame cannot be written within the request timeout; the client is
    /// marked closed either way. [`LinkError::WebSocket`] if the Close frame
    /// write fails.
    pub async fn close(&mut self) -> Result<(), LinkError> {
        let Some(inner) = self.inner.take() else {
            self.backlog.clear();
            return Ok(());
        };
        self.backlog.clear();
        if inner.closed.load(Ordering::Relaxed) {
            return Ok(());
        }
        let timeout = self.request_timeout;
        let (reply_tx, reply_rx) = oneshot::channel();
        if inner
            .commands
            .send(Command::Close { reply: reply_tx })
            .is_err()
        {
            return Ok(());
        }
        match tokio::time::timeout(timeout, reply_rx).await {
            Err(_) => Err(LinkError::Timeout {
                operation: "signal close",
                elapsed: timeout,
            }),
            Ok(Err(_)) => Ok(()),
            Ok(Ok(result)) => result,
        }
    }

    /// Offer side of the relay-token exchange.
    ///
    /// Requests a fresh token via `relay.request_token()` (the `RelayClient`
    /// may carry a `device_id` for the token API), sends a [`RelayTokenOffer`]
    /// payload to `peer_id` over `/ws` signaling, then opens the paired
    /// `/relay` connection with `relay.connect_with_token(token)`. Returns
    /// once the `/relay` upgrade completes (the server may still be waiting
    /// for the accepting peer to arrive).
    ///
    /// The returned connection was opened with `connect_with_token`, so
    /// [`RelayConnection::token`] is `None` and the token is not retained.
    ///
    /// # Errors
    ///
    /// Everything [`RelayClient::request_token`] and
    /// [`SignalClient::send_signal`] can return (including `device_offline`
    /// when the peer is not registered), plus [`RelayClient::connect_with_token`]
    /// errors.
    pub async fn offer_relay_token(
        &mut self,
        relay: &RelayClient,
        peer_id: &str,
    ) -> Result<RelayConnection, LinkError> {
        let token = relay.request_token().await?;
        let offer = RelayTokenOffer::from_token(&token);
        let data = serde_json::to_value(&offer).map_err(|error| {
            LinkError::SignalProtocol(format!("encode relay token offer: {error}"))
        })?;
        let ack = self.send_signal(peer_id, data).await?;
        if ack.delivered == 0 {
            return Err(LinkError::Signal {
                code: "device_offline".to_string(),
                message: format!("relay token offer to `{peer_id}` was not delivered"),
            });
        }
        relay.connect_with_token(&token.token).await
    }

    /// Accept side of the relay-token exchange.
    ///
    /// Waits up to the configured pair timeout (default 30 s,
    /// [`DEFAULT_SIGNAL_PAIR_TIMEOUT`]) for a signal from `peer_id` whose
    /// `data` parses as a [`RelayTokenOffer`], then opens `/relay` with
    /// `relay.connect_with_token(token)`. Signals from other devices or with
    /// non-offer `data` are kept in the backlog for a later
    /// [`SignalClient::recv_signal`] call.
    ///
    /// # Errors
    ///
    /// [`LinkError::Timeout`] (`operation: "relay token exchange"`) when no
    /// offer from `peer_id` arrives in time, [`LinkError::SignalClosed`] if
    /// the socket closes first, plus [`RelayClient::connect_with_token`]
    /// errors.
    pub async fn accept_relay_token(
        &mut self,
        relay: &RelayClient,
        peer_id: &str,
    ) -> Result<RelayConnection, LinkError> {
        let timeout = self.pair_timeout;
        let token = tokio::time::timeout(timeout, self.wait_for_relay_token(peer_id))
            .await
            .map_err(|_| LinkError::Timeout {
                operation: "relay token exchange",
                elapsed: timeout,
            })??;
        relay.connect_with_token(&token).await
    }

    async fn wait_for_relay_token(&mut self, peer_id: &str) -> Result<String, LinkError> {
        loop {
            let Some(signal) = self.recv_raw_signal().await? else {
                return Err(LinkError::SignalClosed);
            };
            if signal.from == peer_id
                && let Some(offer) = RelayTokenOffer::parse(&signal.data)
            {
                return Ok(offer.token);
            }
            // Not the offer we are waiting for: keep it for the next
            // `recv_signal` call instead of dropping user data.
            self.backlog.push_back(signal);
        }
    }

    /// Read the next queued signal from the dispatcher, ignoring the backlog.
    async fn recv_raw_signal(&mut self) -> Result<Option<Signal>, LinkError> {
        let Some(inner) = self.inner.as_mut() else {
            return Ok(None);
        };
        match inner.incoming.recv().await {
            Some(Inbound::Signal(signal)) => Ok(Some(signal)),
            Some(Inbound::Error(error)) => Err(error),
            Some(Inbound::Closed) | None => Ok(None),
        }
    }

    async fn request(
        &mut self,
        operation: &'static str,
        op: &'static str,
        payload: Value,
    ) -> Result<Value, LinkError> {
        let timeout = self.request_timeout;
        let (reply_tx, reply_rx) = oneshot::channel();
        {
            let inner = self.inner.as_ref().ok_or(LinkError::SignalClosed)?;
            if inner.closed.load(Ordering::Relaxed) {
                return Err(LinkError::SignalClosed);
            }
            inner
                .commands
                .send(Command::Request {
                    op,
                    payload,
                    reply: reply_tx,
                })
                .map_err(|_| LinkError::SignalClosed)?;
        }
        tokio::time::timeout(timeout, reply_rx)
            .await
            .map_err(|_| LinkError::Timeout {
                operation,
                elapsed: timeout,
            })?
            .map_err(|_| LinkError::SignalClosed)?
    }
}

/// Symmetric relay-token exchange over `/ws` signaling.
///
/// Call this on both peers concurrently (for example with `tokio::join!`)
/// after both have registered and looked each other up:
///
/// ```no_run
/// # use sglink_link::{RelayClient, SignalClient, pair_via_signal};
/// # async fn run() -> Result<(), sglink_link::LinkError> {
/// # let mut alice = SignalClient::connect("127.0.0.1:9585").await?;
/// # let mut bob = SignalClient::connect("127.0.0.1:9585").await?;
/// # alice.register("alice").await?;
/// # bob.register("bob").await?;
/// # let (relay_a, relay_b) = (RelayClient::new("127.0.0.1:9585")?, RelayClient::new("127.0.0.1:9585")?);
/// let (conn_a, conn_b) = tokio::join!(
///     pair_via_signal(&mut alice, &relay_a, "bob"),
///     pair_via_signal(&mut bob, &relay_b, "alice"),
/// );
/// let (mut conn_a, mut conn_b) = (conn_a?, conn_b?);
/// # let _ = (&mut conn_a, &mut conn_b);
/// # Ok(())
/// # }
/// ```
///
/// Both sides must be registered (the local device id is compared with
/// `peer_id`); the peer with the lexicographically smaller registered device
/// id takes the offer side ([`SignalClient::offer_relay_token`]), the other
/// the accept side ([`SignalClient::accept_relay_token`]). This deterministic
/// election means the two peers always pick opposite roles without an extra
/// round trip. To choose the role explicitly, call the two methods directly.
///
/// # Errors
///
/// [`LinkError::SignalProtocol`] when the client is not registered or
/// `peer_id` equals the local device id; otherwise the errors of
/// [`SignalClient::offer_relay_token`] or [`SignalClient::accept_relay_token`].
pub async fn pair_via_signal(
    signal: &mut SignalClient,
    relay: &RelayClient,
    peer_id: &str,
) -> Result<RelayConnection, LinkError> {
    let Some(local_id) = signal.registered_device().map(str::to_string) else {
        return Err(LinkError::SignalProtocol(
            "pair_via_signal requires a registered SignalClient (call register first)".to_string(),
        ));
    };
    if local_id == peer_id {
        return Err(LinkError::SignalProtocol(
            "pair_via_signal requires a peer_id that differs from the local device_id".to_string(),
        ));
    }
    if local_id.as_str() < peer_id {
        signal.offer_relay_token(relay, peer_id).await
    } else {
        signal.accept_relay_token(relay, peer_id).await
    }
}

// ---------------------------------------------------------------------------
// Background dispatcher
// ---------------------------------------------------------------------------

enum Command {
    Request {
        op: &'static str,
        payload: Value,
        reply: oneshot::Sender<Result<Value, LinkError>>,
    },
    Ping {
        reply: oneshot::Sender<Result<(), LinkError>>,
    },
    Close {
        reply: oneshot::Sender<Result<(), LinkError>>,
    },
}

struct Pending {
    op: &'static str,
    reply: oneshot::Sender<Result<Value, LinkError>>,
}

#[derive(Debug)]
enum Inbound {
    Signal(Signal),
    Error(LinkError),
    Closed,
}

/// Own the WebSocket and multiplex requests/replies and incoming signals.
async fn run_signal_loop(
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    inbound: mpsc::UnboundedSender<Inbound>,
    closed: Arc<AtomicBool>,
    mut heartbeat: Option<tokio::time::Interval>,
) {
    let (mut sink, mut source) = stream.split();
    let mut pending: VecDeque<Pending> = VecDeque::new();
    let mut terminal_error: Option<LinkError> = None;
    let has_heartbeat = heartbeat.is_some();
    if let Some(interval) = heartbeat.as_mut() {
        // The first `Interval::tick` completes immediately; consume it so the
        // first Ping goes out after one full interval.
        let _ = interval.tick().await;
    }

    'dispatch: loop {
        tokio::select! {
            command = commands.recv() => {
                match command {
                    Some(Command::Request { op, payload, reply }) => {
                        if let Err(error) = sink.send(WsMessage::Text(payload.to_string().into())).await {
                            let _ = reply.send(Err(LinkError::WebSocket(error)));
                            break 'dispatch;
                        }
                        pending.push_back(Pending { op, reply });
                    }
                    Some(Command::Ping { reply }) => {
                        let result = sink
                            .send(WsMessage::Ping(Vec::new().into()))
                            .await
                            .map_err(LinkError::from);
                        let failed = result.is_err();
                        let _ = reply.send(result);
                        if failed {
                            break 'dispatch;
                        }
                    }
                    Some(Command::Close { reply }) => {
                        let result = sink
                            .send(WsMessage::Close(None))
                            .await
                            .map_err(LinkError::from);
                        let _ = reply.send(result);
                        break 'dispatch;
                    }
                    None => {
                        // Every client handle was dropped: close the socket
                        // gracefully so the server unregisters the device.
                        let _ = sink.send(WsMessage::Close(None)).await;
                        break 'dispatch;
                    }
                }
            }
            incoming = source.next() => {
                match incoming {
                    Some(Ok(WsMessage::Text(text))) => {
                        dispatch_server_frame(text.as_str(), &mut pending, &inbound);
                    }
                    Some(Ok(WsMessage::Binary(_))) => {
                        fail_or_report(
                            LinkError::SignalProtocol(
                                "server sent a binary frame on /ws; signaling is JSON text only".to_string(),
                            ),
                            &mut pending,
                            &inbound,
                        );
                    }
                    Some(Ok(WsMessage::Close(_))) | None => break 'dispatch,
                    Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_))) => {}
                    Some(Err(error)) => {
                        terminal_error = Some(LinkError::WebSocket(error));
                        break 'dispatch;
                    }
                }
            }
            _ = heartbeat_tick(&mut heartbeat), if has_heartbeat => {
                if sink.send(WsMessage::Ping(Vec::new().into())).await.is_err() {
                    break 'dispatch;
                }
            }
        }
    }

    closed.store(true, Ordering::Relaxed);
    if let Some(error) = terminal_error {
        // Hand the transport error to the waiting request (if any); otherwise
        // let the next recv_signal surface it.
        if let Some(first) = pending.pop_front() {
            let _ = first.reply.send(Err(error));
        } else {
            let _ = inbound.send(Inbound::Error(error));
        }
    }
    for request in pending.drain(..) {
        let _ = request.reply.send(Err(LinkError::SignalClosed));
    }
    let _ = inbound.send(Inbound::Closed);
}

async fn heartbeat_tick(heartbeat: &mut Option<tokio::time::Interval>) {
    match heartbeat {
        Some(interval) => {
            let _ = interval.tick().await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// Route one server text frame to the oldest pending request or the inbound
/// signal queue.
fn dispatch_server_frame(
    text: &str,
    pending: &mut VecDeque<Pending>,
    inbound: &mpsc::UnboundedSender<Inbound>,
) {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            fail_or_report(
                LinkError::SignalProtocol(format!("server sent invalid JSON on /ws: {error}")),
                pending,
                inbound,
            );
            return;
        }
    };
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_string);
    match kind.as_deref() {
        Some("signal") => match serde_json::from_value::<Signal>(value) {
            Ok(signal) => {
                let _ = inbound.send(Inbound::Signal(signal));
            }
            Err(error) => fail_or_report(
                LinkError::SignalProtocol(format!("invalid signal frame from server: {error}")),
                pending,
                inbound,
            ),
        },
        Some("ack") => {
            let Some(op) = value.get("op").and_then(Value::as_str).map(str::to_string) else {
                fail_or_report(
                    LinkError::SignalProtocol(format!("ack frame is missing `op`: {value}")),
                    pending,
                    inbound,
                );
                return;
            };
            complete_request("ack", &op, value, pending, inbound);
        }
        Some("lookup_result") => {
            complete_request("lookup_result", "lookup", value, pending, inbound);
        }
        Some("error") => handle_error_frame(value, pending, inbound),
        other => fail_or_report(
            LinkError::SignalProtocol(format!("unexpected /ws message type {other:?}: {value}")),
            pending,
            inbound,
        ),
    }
}

fn complete_request(
    reply_type: &str,
    expected_op: &str,
    value: Value,
    pending: &mut VecDeque<Pending>,
    inbound: &mpsc::UnboundedSender<Inbound>,
) {
    if let Some(front) = pending.front()
        && front.op == expected_op
    {
        if let Some(request) = pending.pop_front() {
            let _ = request.reply.send(Ok(value));
        }
        return;
    }
    let waiting_for = pending.front().map_or("none", |front| front.op);
    fail_or_report(
        LinkError::SignalProtocol(format!(
            "received a `{reply_type}` reply for `{expected_op}` while the oldest pending request is `{waiting_for}`"
        )),
        pending,
        inbound,
    );
}

fn handle_error_frame(
    value: Value,
    pending: &mut VecDeque<Pending>,
    inbound: &mpsc::UnboundedSender<Inbound>,
) {
    let code = value
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let error = LinkError::Signal { code, message };
    match value.get("op").and_then(Value::as_str) {
        Some(op) => {
            if let Some(front) = pending.front()
                && front.op == op
            {
                if let Some(request) = pending.pop_front() {
                    let _ = request.reply.send(Err(error));
                }
            } else {
                // Unsolicited or for a request that is no longer at the front:
                // do not disturb the pending queue, surface it to recv_signal.
                let _ = inbound.send(Inbound::Error(error));
            }
        }
        None => {
            // `invalid_json` / `unsupported_binary` do not echo an `op`; they
            // answer the oldest in-flight frame.
            if let Some(request) = pending.pop_front() {
                let _ = request.reply.send(Err(error));
            } else {
                let _ = inbound.send(Inbound::Error(error));
            }
        }
    }
}

fn fail_or_report(
    error: LinkError,
    pending: &mut VecDeque<Pending>,
    inbound: &mpsc::UnboundedSender<Inbound>,
) {
    if let Some(request) = pending.pop_front() {
        let _ = request.reply.send(Err(error));
    } else {
        let _ = inbound.send(Inbound::Error(error));
    }
}

fn unexpected_reply(context: &str, value: &Value) -> LinkError {
    LinkError::SignalProtocol(format!("unexpected {context}: {value}"))
}

fn missing_field(context: &str, field: &str, value: &Value) -> LinkError {
    LinkError::SignalProtocol(format!("{context} is missing field `{field}`: {value}"))
}

fn required_str<'a>(value: &'a Value, field: &str, context: &str) -> Result<&'a str, LinkError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| missing_field(context, field, value))
}

fn required_usize(value: &Value, field: &str, context: &str) -> Result<usize, LinkError> {
    let raw = value
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| missing_field(context, field, value))?;
    usize::try_from(raw)
        .map_err(|_| LinkError::SignalProtocol(format!("{context} `{field}` is too large: {raw}")))
}

/// Strip an optional trailing `/ws` path (and any trailing slash) from a
/// signaling endpoint, leaving the authority for `parse_endpoint`.
fn strip_ws_path(input: &str) -> &str {
    let trimmed = input.trim().trim_end_matches('/');
    trimmed.strip_suffix("/ws").unwrap_or(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_token_offer_roundtrips_and_redacts() {
        let token = RelayToken {
            token: "0123456789abcdef0123456789abcdef".to_string(),
            relay_path: "/relay?token=0123456789abcdef0123456789abcdef".to_string(),
            expires_in_secs: 30,
            pair_timeout_secs: 15,
            device_id: Some("alice".to_string()),
        };
        let offer = RelayTokenOffer::from_token(&token);
        assert_eq!(offer.kind, RelayTokenOffer::KIND);
        let value = serde_json::to_value(&offer).expect("encode offer");
        assert_eq!(value["type"], json!("relay_token"));
        assert_eq!(value["token"], json!(token.token));
        assert_eq!(value["relay_path"], json!(token.relay_path));
        assert_eq!(value["expires_in_secs"], json!(30));
        assert_eq!(value["pair_timeout_secs"], json!(15));
        assert_eq!(value["device_id"], json!("alice"));

        let parsed = RelayTokenOffer::parse(&value).expect("parse offer");
        assert_eq!(parsed, offer);
        assert_eq!(parsed.token(), token.token);

        let debug = format!("{offer:?}");
        assert!(!debug.contains(&token.token), "Debug leaked token: {debug}");
        assert!(debug.contains("<redacted>"));

        // Only `type` and `token` are required; metadata is optional.
        let minimal = json!({"type": "relay_token", "token": "abc"});
        let parsed = RelayTokenOffer::parse(&minimal).expect("minimal offer");
        assert_eq!(parsed.token, "abc");
        assert_eq!(parsed.expires_in_secs, None);

        for not_an_offer in [
            json!({"type": "ice", "token": "abc"}),
            json!({"token": "abc"}),
            json!({"type": "relay_token"}),
            json!({"type": "relay_token", "token": "   "}),
            json!("abc"),
            json!(null),
        ] {
            assert!(
                RelayTokenOffer::parse(&not_an_offer).is_none(),
                "must not parse as an offer: {not_an_offer}"
            );
        }
    }

    #[test]
    fn signal_and_lookup_result_deserialize_from_server_frames() {
        let signal: Signal = serde_json::from_value(json!({
            "type": "signal",
            "from": "alice",
            "to": "bob",
            "data": {"kind": "offer", "nested": {"seq": 7}},
        }))
        .expect("signal frame");
        assert_eq!(signal.from, "alice");
        assert_eq!(signal.to, "bob");
        assert_eq!(signal.data["kind"], json!("offer"));

        let lookup = LookupResult {
            device_id: "bob".to_string(),
            online: true,
            connections: 2,
        };
        assert!(lookup.is_online());
        assert!(
            !LookupResult {
                device_id: "bob".to_string(),
                online: true,
                connections: 0,
            }
            .is_online()
        );

        assert_eq!(
            required_usize(&json!({"connections": 2}), "connections", "ack")
                .expect("numeric field"),
            2
        );
        assert!(matches!(
            required_usize(&json!({"connections": -1}), "connections", "ack"),
            Err(LinkError::SignalProtocol(_))
        ));
        assert!(matches!(
            required_str(&json!({}), "device_id", "ack"),
            Err(LinkError::SignalProtocol(_))
        ));
    }

    #[test]
    fn endpoint_validation_matches_relay_client() {
        let client = SignalClient::new("http://127.0.0.1:9585/").expect("http base accepted");
        assert_eq!(client.endpoint(), "127.0.0.1:9585");
        assert!(client.is_closed());
        assert!(!client.is_connected());
        assert_eq!(client.registered_device(), None);
        let client = SignalClient::new("ws://signal.example.com:9585").expect("ws base accepted");
        assert_eq!(client.endpoint(), "signal.example.com:9585");
        for full in [
            "http://127.0.0.1:9585/ws",
            "ws://signal.example.com:9585/ws",
            "ws://signal.example.com:9585/ws/",
            "127.0.0.1:9585/ws",
        ] {
            let client =
                SignalClient::new(full).unwrap_or_else(|error| panic!("{full:?}: {error}"));
            assert!(
                client.endpoint() == "127.0.0.1:9585"
                    || client.endpoint() == "signal.example.com:9585",
                "unexpected normalized endpoint for {full:?}: {}",
                client.endpoint()
            );
        }
        assert_eq!(
            SignalClient::from_addr("127.0.0.1:9585".parse().expect("addr")).endpoint(),
            "127.0.0.1:9585"
        );

        // TLS schemes are accepted and normalized to wss:// (https:// included).
        for tls_input in [
            "wss://signal.example.com:9585",
            "https://signal.example.com:9585",
            "wss://signal.example.com:9585/ws",
            "https://signal.example.com:9585/ws/",
        ] {
            let client = SignalClient::new(tls_input)
                .unwrap_or_else(|error| panic!("{tls_input:?}: {error}"));
            assert_eq!(client.endpoint(), "wss://signal.example.com:9585");
            assert!(client.is_tls(), "{tls_input:?}");
        }
        for plain_input in [
            "http://127.0.0.1:9585",
            "ws://127.0.0.1:9585",
            "127.0.0.1:9585",
        ] {
            let client = SignalClient::new(plain_input).expect("plain endpoint accepted");
            assert_eq!(client.endpoint(), "127.0.0.1:9585");
            assert!(!client.is_tls(), "{plain_input:?}");
        }
        for bad in [
            "",
            "signal.example.com",
            "http://127.0.0.1:9585/path",
            "wss://signal.example.com:9585/relay",
            "ws://signal.example.com:9585/ws/extra",
            "ws://signal.example.com:9585/relay",
            "ws://signal.example.com:9585/ws?token=1",
            "ftp://signal.example.com:9585",
        ] {
            assert!(SignalClient::new(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn dispatcher_routes_acks_errors_and_signals() {
        let (inbound_tx, mut inbound_rx) = mpsc::unbounded_channel::<Inbound>();
        let mut pending: VecDeque<Pending> = VecDeque::new();

        // A forwarded signal goes to the inbound queue, not to pending requests.
        dispatch_server_frame(
            r#"{"type":"signal","from":"alice","to":"bob","data":{"n":1}}"#,
            &mut pending,
            &inbound_tx,
        );
        match inbound_rx.try_recv() {
            Ok(Inbound::Signal(signal)) => {
                assert_eq!(signal.from, "alice");
                assert_eq!(signal.to, "bob");
                assert_eq!(signal.data, json!({"n": 1}));
            }
            other => panic!("expected a forwarded signal, got {other:?}"),
        }
        assert!(pending.is_empty());

        // A matching error frame resolves the oldest request with its code.
        let (reply_tx, mut reply_rx) = oneshot::channel();
        pending.push_back(Pending {
            op: "signal",
            reply: reply_tx,
        });
        dispatch_server_frame(
            r#"{"type":"error","code":"device_offline","message":"device `bob` is not online","op":"signal","to":"bob"}"#,
            &mut pending,
            &inbound_tx,
        );
        let error = reply_rx
            .try_recv()
            .expect("error frame must answer the pending request")
            .expect_err("error frame must fail the request");
        assert_eq!(error.signal_code(), Some("device_offline"));
        assert!(error.to_string().contains("device `bob` is not online"));
        assert!(pending.is_empty());

        // A matching lookup_result resolves the request with the raw JSON value.
        let (reply_tx, mut reply_rx) = oneshot::channel();
        pending.push_back(Pending {
            op: "lookup",
            reply: reply_tx,
        });
        dispatch_server_frame(
            r#"{"type":"lookup_result","device_id":"bob","online":true,"connections":1}"#,
            &mut pending,
            &inbound_tx,
        );
        let value = reply_rx
            .try_recv()
            .expect("lookup_result must answer the pending request")
            .expect("lookup_result is a success reply");
        assert_eq!(value["type"], json!("lookup_result"));
        assert_eq!(value["online"], json!(true));
        assert!(pending.is_empty());

        // A reply for a different op is a protocol error, not a mis-matched ack.
        let (reply_tx, mut reply_rx) = oneshot::channel();
        pending.push_back(Pending {
            op: "signal",
            reply: reply_tx,
        });
        dispatch_server_frame(
            r#"{"type":"ack","op":"register","device_id":"x","connections":1}"#,
            &mut pending,
            &inbound_tx,
        );
        let error = reply_rx
            .try_recv()
            .expect("mismatched ack must answer the pending request")
            .expect_err("mismatched ack must fail");
        assert!(
            matches!(error, LinkError::SignalProtocol(_)),
            "unexpected error: {error:?}"
        );

        // Error frames without an `op` and with no pending request surface as
        // an inbound error for `recv_signal`.
        dispatch_server_frame(
            r#"{"type":"error","code":"invalid_json","message":"bad frame"}"#,
            &mut pending,
            &inbound_tx,
        );
        match inbound_rx.try_recv() {
            Ok(Inbound::Error(error)) => assert_eq!(error.signal_code(), Some("invalid_json")),
            other => panic!("expected an inbound error, got {other:?}"),
        }

        // Malformed JSON and unknown frame types are reported as protocol
        // errors when there is no pending request to blame.
        dispatch_server_frame("not json", &mut pending, &inbound_tx);
        match inbound_rx.try_recv() {
            Ok(Inbound::Error(LinkError::SignalProtocol(message))) => {
                assert!(message.contains("invalid JSON"), "{message}");
            }
            other => panic!("expected a protocol error, got {other:?}"),
        }
        dispatch_server_frame(r#"{"type":"mystery"}"#, &mut pending, &inbound_tx);
        match inbound_rx.try_recv() {
            Ok(Inbound::Error(LinkError::SignalProtocol(message))) => {
                assert!(message.contains("mystery"), "{message}");
            }
            other => panic!("expected a protocol error, got {other:?}"),
        }
        assert!(pending.is_empty());
    }
}
