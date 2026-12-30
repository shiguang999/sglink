// SPDX-License-Identifier: AGPL-3.0-or-later
//! 9585/TCP 监听：WebSocket 信令（`GET /ws`）、自托管中继
//! 升级（`GET /relay?token=...`）、中继 token 签发
//! （`POST /api/relay-token`）、账号/设备/TURN API 以及 `/health`。
//!
//! 每个 `/api/*` 响应都带有宽松的 CORS 头，使 9589 的 Web
//! 客户端（同主机、不同端口）能在浏览器中调用 9585 API；
//! `/api/*` 下的 `OPTIONS` 预检会在路由之前以 204 应答。
//! WebSocket 端点（`/ws`、`/relay`）不受 CORS 保护，保持
//! 原样。
//!
//! 信令消息是 JSON 文本帧（协议对照表见 `README.md`）。
//! 在线设备目录只存在于内存中。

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

/// 构建在 9585/TCP 监听上提供的路由。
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

/// 仅对 `/api/*` 启用 CORS。9589 的 Web 客户端跨源调用 9585 API
/// （同主机、不同端口）；这里 `Access-Control-Allow-Origin: *` 是安全的，
/// 因为 API 使用显式的 `Authorization: Bearer`
/// 头认证，从不使用 Cookie/环境凭据。
///
/// 预检（`OPTIONS /api/...`）以 204 以及允许的
/// 方法/头应答。注意 axum 的 `Router::layer` 包裹整个路由，
/// 因此这会在路由匹配之前运行，即使没有注册 `OPTIONS` 路由，
/// 也能先短路处理预检。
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
// 信令：GET /ws
// ---------------------------------------------------------------------------

/// 在线设备目录：`device_id` → 注册为该设备的实时连接。
/// 只要还存在至少一个连接，设备就处于在线状态。
#[derive(Debug, Default)]
pub(crate) struct SignalHub {
    devices: Mutex<HashMap<String, DeviceConnections>>,
    next_conn_id: AtomicU64,
}

impl SignalHub {
    pub(crate) fn next_conn_id(&self) -> u64 {
        self.next_conn_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// 为 `conn_id` 注册 `device_id`；返回该设备的连接数。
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

    /// 从设备移除一个连接；返回该连接此前是否存在。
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

    /// `device_id` 的在线连接数，离线时为 `None`。
    pub(crate) fn lookup(&self, device_id: &str) -> Option<usize> {
        let devices = self.lock();
        devices
            .get(device_id)
            .map(DeviceConnections::len)
            .filter(|count| *count > 0)
    }

    /// 向 `device_id` 的每个在线连接发送 `message`；返回
    /// 成功接收的连接数（0 表示设备离线）。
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

    /// 所有设备的实时 `/ws` 连接总数。
    pub(crate) fn online_connections(&self) -> usize {
        self.lock().values().map(HashMap::len).sum()
    }

    /// 每台设备的连接数（设备 id → 实时连接数），按设备 id
    /// 排序，保证页面和测试结果确定。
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
                    // hub 丢弃了我们的发送端（注册期间不应发生）。
                    None => subscribed = false,
                }
            }
        }
    }

    if let Some(device_id) = current.as_deref() {
        hub.unregister(device_id, conn_id);
    }
}

/// 处理一帧客户端文本消息，并生成回送给该客户端的
/// 单条应答。转发的信令通过 `tx`/hub 推送到目标连接。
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
            // 手动风控规则：被限制的设备在规则解除或过期之前
            // 不能注册（见管理台的风控页面）。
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
// 中继 token 签发：POST /api/relay-token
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
// 中继配对：GET /relay?token=...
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
            // 把我们的 socket 交给等待中的第一个客户端；它会在两个 socket
            // 之间转发。如果第一个客户端已经放弃，我们会拿回
            // socket，并同样向这个客户端报告超时。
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

/// 在两个已配对的中继 socket 之间转发帧，直到任一侧关闭
/// 或出错；此时另一侧会收到 Close 帧，两者都被丢弃。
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

/// 发送一帧 JSON 错误文本，然后发送 Close 帧，再给对端
/// 短暂时间确认关闭（以免错误文本在 socket 被丢弃时
/// 因 TCP reset 而丢失）。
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
