// SPDX-License-Identifier: AGPL-3.0-or-later
//! 9585/TCP listener: WebSocket signaling (`GET /ws`), the self-hosted relay
//! upgrade (`GET /relay?token=...`), relay token issuance
//! (`POST /api/relay-token`), account/device/TURN APIs and `/health`.
//!
//! Every `/api/*` response carries permissive CORS headers so the 9589 web
//! client (same host, different port) can call the 9585 API from the browser;
//! `OPTIONS` preflights under `/api/*` are answered with 204 before routing.
//! WebSocket endpoints (`/ws`, `/relay`) are not CORS-protected and stay
//! untouched.
//!
//! Signaling messages are JSON text frames (see `README.md` for the protocol
//! table). The online-device directory lives in memory only.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::api;
use crate::auth;
use crate::db::Store;
use crate::devices;
use crate::health_json;
use crate::relay::{ClaimError, RelayClaim, RelayHub};
use crate::state::AppState;
use crate::turn;
use crate::unix_secs;

type DeviceConnections = HashMap<u64, mpsc::UnboundedSender<String>>;

/// Build the router served on the 9585/TCP listener.
pub(crate) fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .route("/ws", get(signal_ws))
        .route("/relay", get(relay_ws))
        .merge(crate::mxpyrd_ws::router())
        .route("/api/relay-token", post(issue_relay_token))
        .merge(auth::routes())
        .merge(devices::routes())
        .merge(turn::routes())
        .layer(middleware::from_fn(api_cors))
        .with_state(state)
}

/// CORS for `/api/*` only. The 9589 web client calls the 9585 API cross-origin
/// (same host, different port); `Access-Control-Allow-Origin: *` is safe here
/// because the API authenticates with an explicit `Authorization: Bearer`
/// header, never with cookies/ambient credentials.
///
/// Preflights (`OPTIONS /api/...`) are answered with 204 and the allowed
/// methods/headers. Note that axum's `Router::layer` wraps the whole router,
/// so this runs before route matching and can short-circuit preflights even
/// though no `OPTIONS` route is registered.
async fn api_cors(request: Request, next: Next) -> Response {
    if !request.uri().path().starts_with("/api/") {
        return next.run(request).await;
    }
    if request.method() == Method::OPTIONS {
        let mut response = StatusCode::NO_CONTENT.into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST, OPTIONS"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Authorization, Content-Type"),
        );
        headers.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("600"),
        );
        return response;
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

async fn root() -> Json<Value> {
    Json(json!({
        "service": "sglink-server",
        "version": env!("CARGO_PKG_VERSION"),
        "health": "/health",
        "signal": "/ws",
        "relay": "/relay?token=<token>",
        "relay_token": "POST /api/relay-token",
        "auth": "/api/auth/register, /api/auth/login, /api/auth/me, /api/auth/logout",
        "devices": "/api/devices, /api/devices/{id}",
        "turn_credentials": "POST /api/turn-credentials",
    }))
}

async fn health(State(state): State<AppState>) -> Json<Value> {
    let mut payload = health_json("sglink-server", state.role, state.started_at);
    payload["online_devices"] = json!(state.signal.online_devices());
    Json(payload)
}

// ---------------------------------------------------------------------------
// Signaling: GET /ws
// ---------------------------------------------------------------------------

/// Online-device directory: `device_id` → the live connections registered as
/// that device. A device is online while at least one connection is present.
#[derive(Debug, Default)]
pub(crate) struct SignalHub {
    devices: Mutex<HashMap<String, DeviceConnections>>,
    next_conn_id: AtomicU64,
}

impl SignalHub {
    pub(crate) fn next_conn_id(&self) -> u64 {
        self.next_conn_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Register `device_id` for `conn_id`; returns the device's connection count.
    pub(crate) fn register(
        &self,
        device_id: &str,
        conn_id: u64,
        tx: mpsc::UnboundedSender<String>,
    ) -> usize {
        let mut devices = self.lock();
        let connections = devices.entry(device_id.to_string()).or_default();
        connections.insert(conn_id, tx);
        connections.len()
    }

    /// Remove one connection from a device; returns whether it was present.
    pub(crate) fn unregister(&self, device_id: &str, conn_id: u64) -> bool {
        let mut devices = self.lock();
        let Some(connections) = devices.get_mut(device_id) else {
            return false;
        };
        let removed = connections.remove(&conn_id).is_some();
        if connections.is_empty() {
            devices.remove(device_id);
        }
        removed
    }

    /// Number of online connections for `device_id`, or `None` if offline.
    pub(crate) fn lookup(&self, device_id: &str) -> Option<usize> {
        let devices = self.lock();
        devices
            .get(device_id)
            .map(DeviceConnections::len)
            .filter(|count| *count > 0)
    }

    /// Send `message` to every online connection of `device_id`; returns how
    /// many connections accepted it (0 means the device is offline).
    pub(crate) fn send_to(&self, device_id: &str, message: &str) -> usize {
        let devices = self.lock();
        let Some(connections) = devices.get(device_id) else {
            return 0;
        };
        let mut delivered = 0;
        for tx in connections.values() {
            if tx.send(message.to_string()).is_ok() {
                delivered += 1;
            }
        }
        delivered
    }

    pub(crate) fn online_devices(&self) -> usize {
        self.lock().len()
    }

    /// Total number of live `/ws` connections across all devices.
    pub(crate) fn online_connections(&self) -> usize {
        self.lock().values().map(HashMap::len).sum()
    }

    /// Per-device connection counts (device id → live connections), sorted by
    /// device id so pages and tests are deterministic.
    pub(crate) fn snapshot(&self) -> Vec<(String, usize)> {
        let mut entries: Vec<(String, usize)> = self
            .lock()
            .iter()
            .map(|(device_id, connections)| (device_id.clone(), connections.len()))
            .collect();
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        entries
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, DeviceConnections>> {
        self.devices
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientRequest {
    Register {
        device_id: String,
    },
    Lookup {
        device_id: String,
    },
    Signal {
        to: String,
        data: Value,
    },
    Unregister {
        #[serde(default)]
        device_id: Option<String>,
    },
}

async fn signal_ws(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| signal_session(socket, state))
}

async fn signal_session(mut ws: WebSocket, state: AppState) {
    let hub = &state.signal;
    let conn_id = hub.next_conn_id();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let mut current: Option<String> = None;
    let mut subscribed = false;

    loop {
        tokio::select! {
            incoming = ws.recv() => {
                let Some(incoming) = incoming else { break; };
                let Ok(message) = incoming else { break; };
                match message {
                    Message::Text(text) => {
                        let reply = handle_text(
                            text.as_str(),
                            hub,
                            &state.store,
                            conn_id,
                            &tx,
                            &mut current,
                            &mut subscribed,
                        );
                        if ws.send(Message::Text(reply.into())).await.is_err() { break; }
                    }
                    Message::Binary(_) => {
                        let reply = error_message(
                            "unsupported_binary",
                            "signaling only accepts JSON text frames",
                            None,
                        )
                        .to_string();
                        if ws.send(Message::Text(reply.into())).await.is_err() { break; }
                    }
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => {}
                }
            }
            outbound = rx.recv(), if subscribed => {
                match outbound {
                    Some(text) => {
                        if ws.send(Message::Text(text.into())).await.is_err() { break; }
                    }
                    // The hub dropped our sender (should not happen while registered).
                    None => subscribed = false,
                }
            }
        }
    }

    if let Some(device_id) = current.as_deref() {
        hub.unregister(device_id, conn_id);
    }
}

/// Handle one client text frame and produce the single reply sent back to that
/// client. Forwarded signals are pushed into target connections via `tx`/hub.
fn handle_text(
    text: &str,
    hub: &SignalHub,
    store: &Store,
    conn_id: u64,
    tx: &mpsc::UnboundedSender<String>,
    current: &mut Option<String>,
    subscribed: &mut bool,
) -> String {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            return error_message(
                "invalid_json",
                &format!("invalid JSON text frame: {error}"),
                None,
            )
            .to_string();
        }
    };
    let Some(kind) = value
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return error_message("invalid_request", "missing string field `type`", None).to_string();
    };
    let request = match kind.as_str() {
        "register" | "lookup" | "signal" | "unregister" => {
            match serde_json::from_value::<ClientRequest>(value) {
                Ok(request) => request,
                Err(error) => {
                    return error_message(
                        "invalid_request",
                        &format!("invalid `{kind}` request: {error}"),
                        Some(kind.as_str()),
                    )
                    .to_string();
                }
            }
        }
        other => {
            return error_message(
                "unknown_type",
                &format!(
                    "unknown message type `{other}`; expected register | lookup | signal | unregister"
                ),
                None,
            )
            .to_string();
        }
    };

    match request {
        ClientRequest::Register { device_id } => {
            if let Err(reason) = api::validate_device_id(&device_id) {
                return error_message("invalid_request", reason, Some("register")).to_string();
            }
            // Manual risk rules: a restricted device cannot register until the
            // rule is cleared or expires (see the admin console's risk page).
            match store.device_is_restricted(&device_id, unix_secs()) {
                Ok(true) => {
                    return error_message(
                        "device_restricted",
                        &format!("device `{device_id}` is restricted by the server administrator"),
                        Some("register"),
                    )
                    .to_string();
                }
                Ok(false) => {}
                Err(error) => {
                    eprintln!("[sglink-server] risk check failed: {error}");
                    return error_message(
                        "internal_error",
                        "failed to evaluate device risk rules",
                        Some("register"),
                    )
                    .to_string();
                }
            }
            if let Some(previous) = current.take() {
                hub.unregister(&previous, conn_id);
            }
            let connections = hub.register(&device_id, conn_id, tx.clone());
            *current = Some(device_id.clone());
            *subscribed = true;
            json!({
                "type": "ack",
                "op": "register",
                "device_id": device_id,
                "connections": connections,
            })
            .to_string()
        }
        ClientRequest::Lookup { device_id } => {
            if let Err(reason) = api::validate_device_id(&device_id) {
                return error_message("invalid_request", reason, Some("lookup")).to_string();
            }
            match hub.lookup(&device_id) {
                Some(connections) => json!({
                    "type": "lookup_result",
                    "device_id": device_id,
                    "online": true,
                    "connections": connections,
                })
                .to_string(),
                None => {
                    let mut error = error_message(
                        "device_not_found",
                        &format!("device `{device_id}` is not online"),
                        Some("lookup"),
                    );
                    error["device_id"] = json!(device_id);
                    error.to_string()
                }
            }
        }
        ClientRequest::Signal { to, data } => {
            let Some(from) = current.as_deref() else {
                return error_message(
                    "not_registered",
                    "register a device_id on this connection before sending signals",
                    Some("signal"),
                )
                .to_string();
            };
            if let Err(reason) = api::validate_device_id(&to) {
                return error_message("invalid_request", reason, Some("signal")).to_string();
            }
            let forwarded = json!({
                "type": "signal",
                "from": from,
                "to": to,
                "data": data,
            })
            .to_string();
            let delivered = hub.send_to(&to, &forwarded);
            if delivered == 0 {
                let mut error = error_message(
                    "device_offline",
                    &format!("device `{to}` is not online"),
                    Some("signal"),
                );
                error["to"] = json!(to);
                return error.to_string();
            }
            json!({
                "type": "ack",
                "op": "signal",
                "to": to,
                "delivered": delivered,
            })
            .to_string()
        }
        ClientRequest::Unregister { device_id } => {
            let Some(registered) = current.as_deref() else {
                return error_message(
                    "not_registered",
                    "this connection has not registered a device_id",
                    Some("unregister"),
                )
                .to_string();
            };
            if let Some(requested) = device_id.as_deref()
                && requested != registered
            {
                return error_message(
                    "not_registered",
                    &format!(
                        "device `{requested}` is not registered on this connection (registered: `{registered}`)"
                    ),
                    Some("unregister"),
                )
                .to_string();
            }
            let ack = json!({
                "type": "ack",
                "op": "unregister",
                "device_id": registered,
            })
            .to_string();
            hub.unregister(registered, conn_id);
            *current = None;
            *subscribed = false;
            ack
        }
    }
}

fn error_message(code: &str, message: &str, op: Option<&str>) -> Value {
    let mut payload = json!({
        "type": "error",
        "code": code,
        "message": message,
    });
    if let Some(op) = op {
        payload["op"] = json!(op);
    }
    payload
}

// ---------------------------------------------------------------------------
// Relay token issuance: POST /api/relay-token
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RelayTokenRequest {
    #[serde(default)]
    device_id: Option<String>,
}

async fn issue_relay_token(State(state): State<AppState>, body: Bytes) -> Response {
    if !state.legacy_relay {
        return api::gone(
            "legacy_relay_disabled",
            "the legacy WebSocket relay is disabled (--legacy-relay off); use the native mxpyrd relay on this same port",
        );
    }
    let device_id = if body.is_empty() {
        None
    } else {
        match serde_json::from_slice::<RelayTokenRequest>(&body) {
            Ok(request) => request.device_id,
            Err(error) => {
                return api::bad_request("invalid_json", format!("invalid JSON body: {error}"));
            }
        }
    };
    if let Some(device_id) = &device_id
        && let Err(reason) = api::validate_device_id(device_id)
    {
        return api::bad_request("invalid_request", reason);
    }

    let token = state.relay.issue_token();
    let relay_path = format!("/relay?token={token}");
    Json(json!({
        "ok": true,
        "token": token,
        "relay_path": relay_path,
        "expires_in_secs": state.relay.token_ttl().as_secs(),
        "pair_timeout_secs": state.relay.pair_timeout().as_secs(),
        "device_id": device_id,
    }))
    .into_response()
}

// ---------------------------------------------------------------------------
// Relay pairing: GET /relay?token=...
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RelayQuery {
    #[serde(default)]
    token: Option<String>,
}

async fn relay_ws(
    ws: WebSocketUpgrade,
    Query(query): Query<RelayQuery>,
    State(state): State<AppState>,
) -> Response {
    if !state.legacy_relay {
        return api::gone(
            "legacy_relay_disabled",
            "the WebSocket /relay path is disabled (--legacy-relay off); use the native mxpyrd relay on this same port",
        );
    }
    let Some(token) = query.token.filter(|token| !token.is_empty()) else {
        return api::bad_request("missing_token", "query parameter `token` is required");
    };
    let relay = Arc::clone(&state.relay);
    // 9585 的 WS 中继会话也计入 mxpyrd 的 `status.n`（与 9586 共享负载计数）。
    let load = state.relay_load();
    ws.on_upgrade(move |socket| relay_session(socket, relay, load, token))
}

async fn relay_session(
    mut socket: WebSocket,
    relay: Arc<RelayHub>,
    load: Option<Arc<sglink_relay::mxpyrd::RelayLoad>>,
    token: String,
) {
    // 会话期间占一个中继名额；`Drop` 时归还。
    let _load_guard = crate::relay::RelayLoadGuard::acquire(load.as_ref());
    match relay.claim(&token) {
        Err(ClaimError::Invalid) => {
            close_with_error(
                &mut socket,
                "relay_token_invalid",
                "relay token is unknown, already used, or was cancelled",
            )
            .await;
        }
        Err(ClaimError::Expired) => {
            close_with_error(
                &mut socket,
                "relay_token_expired",
                "relay token has expired; request a new one from POST /api/relay-token",
            )
            .await;
        }
        Ok(RelayClaim::Wait(rx)) => {
            let pair_timeout = relay.pair_timeout();
            match tokio::time::timeout(pair_timeout, rx).await {
                Ok(Ok(peer)) => forward_pair(socket, peer).await,
                Ok(Err(_)) => {
                    relay.cancel_waiting(&token);
                    close_with_error(
                        &mut socket,
                        "relay_token_invalid",
                        "relay pairing was cancelled",
                    )
                    .await;
                }
                Err(_) => {
                    relay.cancel_waiting(&token);
                    close_with_error(
                        &mut socket,
                        "relay_pair_timeout",
                        "no second client connected with this token before the pairing timeout",
                    )
                    .await;
                }
            }
        }
        Ok(RelayClaim::Join(waiter)) => {
            // Hand our socket to the waiting first client; it forwards between
            // the two sockets. If the first client already gave up we get the
            // socket back and report the timeout to this client as well.
            if let Err(mut socket) = waiter.send(socket) {
                close_with_error(
                    &mut socket,
                    "relay_pair_timeout",
                    "the waiting client stopped waiting before pairing completed",
                )
                .await;
            }
        }
    }
}

enum RelayAction {
    Forward(Message),
    Close,
    Ignore,
}

fn relay_action(message: Message) -> RelayAction {
    match message {
        Message::Binary(data) => RelayAction::Forward(Message::Binary(data)),
        Message::Text(text) => RelayAction::Forward(Message::Text(text)),
        Message::Close(_) => RelayAction::Close,
        Message::Ping(_) | Message::Pong(_) => RelayAction::Ignore,
    }
}

/// Pipe frames between the two paired relay sockets until either side closes
/// or errors; the other side then receives a Close frame and both are dropped.
async fn forward_pair(mut first: WebSocket, mut second: WebSocket) {
    loop {
        tokio::select! {
            incoming = first.recv() => match incoming {
                Some(Ok(message)) => match relay_action(message) {
                    RelayAction::Forward(payload) => {
                        if second.send(payload).await.is_err() { break; }
                    }
                    RelayAction::Close => {
                        let _ = second.send(Message::Close(None)).await;
                        break;
                    }
                    RelayAction::Ignore => {}
                },
                Some(Err(_)) | None => {
                    let _ = second.send(Message::Close(None)).await;
                    break;
                }
            },
            incoming = second.recv() => match incoming {
                Some(Ok(message)) => match relay_action(message) {
                    RelayAction::Forward(payload) => {
                        if first.send(payload).await.is_err() { break; }
                    }
                    RelayAction::Close => {
                        let _ = first.send(Message::Close(None)).await;
                        break;
                    }
                    RelayAction::Ignore => {}
                },
                Some(Err(_)) | None => {
                    let _ = first.send(Message::Close(None)).await;
                    break;
                }
            },
        }
    }
}

/// Send one JSON error text frame, then a Close frame, then give the peer a
/// brief moment to acknowledge the close (so the error text is not lost to a
/// TCP reset when the socket is dropped).
async fn close_with_error(socket: &mut WebSocket, code: &str, message: &str) {
    let payload = error_message(code, message, None).to_string();
    let _ = socket.send(Message::Text(payload.into())).await;
    let _ = socket.send(Message::Close(None)).await;
    let _ = tokio::time::timeout(Duration::from_millis(250), async {
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    })
    .await;
}
