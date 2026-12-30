// SPDX-License-Identifier: AGPL-3.0-or-later
//! sglink-server 的 WebSocket `/ws` 信令客户端，以及把信令与 L3 `/relay`
//! 连接衔接起来的 relay token 交换逻辑。
//!
//! sglink-server 的 `/ws` 端点使用 JSON 文本帧
//! (`docs/deploy/连接与端口方案-v7-四级回落.md`, server README §8):
//!
//! | 请求 | 服务端回复 |
//! |---|---|
//! | `{"type":"register","device_id":"alice"}` | `{"type":"ack","op":"register","device_id":"alice","connections":1}` |
//! | `{"type":"lookup","device_id":"bob"}` | `{"type":"lookup_result","device_id":"bob","online":true,"connections":1}` |
//! | `{"type":"signal","to":"bob","data":<json>}` | 发送方：`{"type":"ack","op":"signal","to":"bob","delivered":1}`；接收方：`{"type":"signal","from":"alice","to":"bob","data":<json>}` |
//! | `{"type":"unregister"}` | `{"type":"ack","op":"unregister","device_id":"alice"}` |
//!
//! 失败以 `{"type":"error","code":..,"message":..,"op":..}` 返回，并
//! 以 [`LinkError::Signal`] 暴露（`signal_code()` 返回错误码）。
//!
//! [`SignalClient`] 拥有一个后台任务，在 socket 上串行发送请求，
//! 并按顺序把回复匹配到在途请求（服务端对每个客户端帧恰好
//! 回复一条，且保序），同时把入站的 `signal` 帧转发到
//! 由 [`SignalClient::recv_signal`] 读取的异步队列。
//! 由于服务端回复不带请求 ID，队列是先进先出的：
//! 超时的请求会留在队列里直到其回复到达（或 socket 关闭），
//! 这样后续回复永远不会错配到错误的请求上。
//!
//! # Relay token 交换
//!
//! [`SignalClient::offer_relay_token`] 向 `POST /api/relay-token` 请求一个
//! 一次性 token，把它作为
//! `{"type":"relay_token","token":"...","relay_path":"/relay?token=..."}`
//! （[`RelayTokenOffer`]）发给对端，并打开 `/relay`；
//! [`SignalClient::accept_relay_token`] 则等待这个信令，并用收到的 token
//! 打开 `/relay`。两者都返回已配对的 [`RelayConnection`]。
//! [`pair_via_signal`] 是对称的便捷封装（按已注册设备 ID 的顺序选出
//! offerer）。不是 relay-token offer 的信令会留在内部 backlog 中，
//! 由下一次 [`SignalClient::recv_signal`] 调用返回。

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

/// 单个信令请求的默认超时（register / lookup / signal /
/// unregister 的 ack、ping 或 close）。
pub const DEFAULT_SIGNAL_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// 在 [`SignalClient::accept_relay_token`] /
/// [`pair_via_signal`] 中等待对端 relay-token offer 的默认超时。
pub const DEFAULT_SIGNAL_PAIR_TIMEOUT: Duration = Duration::from_secs(30);

/// sglink-server 转发的 `signal` 帧：
/// `{"type":"signal","from":"alice","to":"bob","data":<json>}`。
///
/// `data` 是发送方任意选择的 JSON；服务端原样转发。
/// 本 crate 把 [`RelayTokenOffer`] 用作 `data` 的一种约定，
/// 但调用方可以发送任意值（SDP/ICE 候选、聊天、……）。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Signal {
    /// 服务端为发送方连接记录的设备 ID。
    pub from: String,
    /// 原 `signal` 请求中的目标设备 ID。
    pub to: String,
    /// 发送方提供的 payload，原样转发。
    pub data: Value,
}

/// `lookup` 请求的成功回复。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupResult {
    /// 被查询的设备 ID。
    pub device_id: String,
    /// 该设备是否至少有一个已注册连接。当前服务端只在设备在线时
    /// 才发送 `lookup_result`；离线设备反而会得到
    /// 带 `device_not_found` 的 [`LinkError::Signal`]。
    pub online: bool,
    /// 注册为该设备的活跃 WS 连接数。
    pub connections: usize,
}

impl LookupResult {
    /// 设备当前是否在线（`online` 为真且至少有一个
    /// 已注册连接）。
    pub fn is_online(&self) -> bool {
        self.online && self.connections > 0
    }
}

/// `register` 请求的成功回复。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterAck {
    /// 该连接现在注册成的设备 ID。
    pub device_id: String,
    /// 注册为该设备的活跃连接数，包含本连接。
    /// 同一连接重复 `register` 时仍保持为 1。
    pub connections: usize,
}

/// `send_signal` 请求的成功回复。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalAck {
    /// 服务端回显的目标设备 ID。
    pub to: String,
    /// 该信令被排入的目标连接数。目标离线时服务端会回复
    /// `device_offline`，而不会给出 0 的投递计数。
    pub delivered: usize,
}

/// `unregister` 请求的成功回复。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnregisterAck {
    /// 已从本连接注销的设备 ID。
    pub device_id: String,
}

/// 放在 `signal.data` 中、用于把 relay token 交给对端的 JSON payload。
///
/// 线格式：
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
/// 接收方只要求 `type` 与 `token` 必填；元数据字段是可选的，
/// 为 `None` 时省略。[`RelayTokenOffer::from_token`]
/// 会从 `POST /api/relay-token` 的回复中填充它们。`relay_path` 只是
/// 说明性的：接受方始终自己打开 `/relay?token=<token>`。
///
/// `Debug` 会对 `token` 与 `relay_path` 做脱敏，与 [`RelayToken`] 一致。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayTokenOffer {
    /// 对由本 crate 产生的 payload，始终为 [`RelayTokenOffer::KIND`]
    /// （`relay_token`）。
    #[serde(rename = "type")]
    pub kind: String,
    /// 一次性 relay 配对 token。
    pub token: String,
    /// token 回复中内嵌的 relay 路径（`/relay?token=<token>`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_path: Option<String>,
    /// `/api/relay-token` 报告的 token 有效期。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_secs: Option<u64>,
    /// `/api/relay-token` 报告的配对等待超时。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_timeout_secs: Option<u64>,
    /// `/api/relay-token` 回显的设备 ID（请求时提供才有）。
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
    /// 标记 relay-token 信令 payload 的 `type` 值。
    pub const KIND: &'static str = "relay_token";

    /// 由 `POST /api/relay-token` 的回复构造 payload。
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

    /// 把 `signal.data` 解析为 relay-token offer。
    ///
    /// 当 `data` 不是带 `type == "relay_token"` 且 `token` 非空的 JSON 对象时
    /// 返回 `None`，以便调用方继续把 `signal.data`
    /// 用于其它消息类型。
    pub fn parse(data: &Value) -> Option<Self> {
        let offer: Self = serde_json::from_value(data.clone()).ok()?;
        if offer.kind != Self::KIND || offer.token.trim().is_empty() {
            return None;
        }
        Some(offer)
    }

    /// 本 offer 携带的 relay token。
    pub fn token(&self) -> &str {
        &self.token
    }
}

/// `/ws` 信令端点的构造器兼活动连接。
///
/// `new` / `from_addr` 只校验端点并配置超时，不触碰网络；
/// `open`（或关联函数 [`SignalClient::connect`]）执行
/// WebSocket 升级并启动后台分发器。
///
/// 端点规则与 [`RelayClient`] 完全相同：一个 `host:port` 形式的
/// authority，可选带 `http://`、`https://`、`ws://` 或 `wss://`
/// 前缀。路径会被拒绝；客户端始终打开
/// `ws://<authority>/ws`（选中 TLS 时是 `wss://<authority>/ws`）。
/// TLS 使用系统根证书外加可选的 `SGLINK_TLS_EXTRA_CA` PEM 文件
/// （或显式的 [`SignalClient::with_tls_extra_ca`] 路径）。
///
/// `open` 之后，请求方法（`register`、`lookup`、`send_signal`、
/// `unregister`、`ping`）接收 `&mut self`，等待对应的服务端回复，
/// 服务端错误帧则返回 [`LinkError::Signal`]。入站信令通过
/// [`SignalClient::recv_signal`] /
/// [`SignalClient::recv_signal_timeout`] 交付。所有方法都会应用
/// 配置的请求超时（默认 5 秒，[`DEFAULT_SIGNAL_REQUEST_TIMEOUT`]）。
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
    /// 在 `pair_via_signal` 辅助函数等待 relay-token offer 期间收到的
    /// 信令；由下一次 `recv_signal` 调用交出。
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
    /// 校验 `endpoint` 并返回未连接的客户端。
    ///
    /// `endpoint` 为 `host:port`、`http://host:port`、`https://host:port`、
    /// `ws://host:port` 或 `wss://host:port`（端口必填）。`/ws`
    /// 路径由客户端追加；输入末尾的 `/ws` 会被接受并去掉，
    /// 其它任何路径/查询串都会被拒绝。调用 [`SignalClient::open`] 连接，
    /// 或使用 [`SignalClient::connect`] 一步
    /// 完成这两件事。
    ///
    /// # 错误
    ///
    /// 端点无效或不支持的 scheme 时返回 [`LinkError::Endpoint`]。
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

    /// 从已经解析好的 socket 地址创建未连接的客户端。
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

    /// 解析 `endpoint`，连接 `ws://<endpoint>/ws` 并返回活动
    /// 客户端。等价于 `SignalClient::new(endpoint)?.open().await`。
    ///
    /// # 错误
    ///
    /// 端点有误时返回 [`LinkError::Endpoint`]；TCP 连接 + WS 升级
    /// 超过连接超时（默认 10 秒）时返回 [`LinkError::Timeout`]
    /// （`operation: "signal websocket connect"`）；
    /// 传输或握手失败（例如非 101 响应）时返回
    /// [`LinkError::WebSocket`]。
    pub async fn connect(endpoint: impl AsRef<str>) -> Result<Self, LinkError> {
        Self::new(endpoint)?.open().await
    }

    /// 覆盖 TCP 连接 + WebSocket 升级超时（默认 10 秒）。
    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// 覆盖单次请求超时（默认 5 秒）。
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// 覆盖 `accept_relay_token` / `pair_via_signal` 等待对端
    /// relay-token offer 的时间（默认 30 秒）。
    pub fn with_pair_timeout(mut self, timeout: Duration) -> Self {
        self.pair_timeout = timeout;
        self
    }

    /// 连接期间每隔 `interval` 发送一次 WebSocket Ping（默认不定期发送
    /// ping）。间隔为 0 则禁用心跳。它用于保持空闲的
    /// NAT/代理映射存活；并不实现 pong 超时或
    /// 自动重连。[`SignalClient::ping`] 发送单次 ping。
    pub fn with_heartbeat_interval(mut self, interval: Duration) -> Self {
        self.heartbeat = (!interval.is_zero()).then_some(interval);
        self
    }

    /// 为 TLS 连接使用指定的额外受信任根证书 PEM 文件（在
    /// 系统根证书之外）。优先于
    /// `SGLINK_TLS_EXTRA_CA`。
    pub fn with_tls_extra_ca(mut self, path: impl Into<PathBuf>) -> Self {
        self.tls_extra_ca = Some(path.into());
        self
    }

    /// 本端点是否选择 TLS（`wss://` / `https://`）。
    pub fn is_tls(&self) -> bool {
        self.tls
    }

    /// 规范化后的端点：明文为 `host:port`，选中 TLS 时为
    /// `wss://host:port`。
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// 本连接上注册的设备 ID（若有；取最近一次成功且尚未注销的
    /// [`SignalClient::register`]）。
    pub fn registered_device(&self) -> Option<&str> {
        self.registered_device.as_deref()
    }

    /// 客户端是否已连接（持有活动的分发器句柄）。
    pub fn is_connected(&self) -> bool {
        self.inner.is_some()
    }

    /// 客户端是否未连接、已关闭或 socket 已死。
    /// 全新、从未打开过的客户端也返回 `true`。
    pub fn is_closed(&self) -> bool {
        match &self.inner {
            None => true,
            Some(inner) => inner.closed.load(Ordering::Relaxed),
        }
    }

    /// 执行 WebSocket 升级并启动后台分发器。
    ///
    /// 消耗构造器并返回已连接状态的客户端。失败时
    /// 客户端被丢弃，不会留下任何运行中的东西。
    ///
    /// # 错误
    ///
    /// [`LinkError::Timeout`]（`operation: "signal websocket connect"`）或
    /// [`LinkError::WebSocket`]；如果客户端已经连接，
    /// 则返回 [`LinkError::SignalProtocol`]。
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

    /// 把本连接注册为 `device_id` 并等待服务端 `ack`。
    ///
    /// 在同一连接上再次注册相同 ID 是幂等的（ack 会报告
    /// 该设备的连接数，通常仍为 1）；
    /// 注册不同 ID 会先注销旧的。服务端
    /// 报错时，之前的注册保持不变。
    ///
    /// # 错误
    ///
    /// `invalid_request`（设备 ID 有误）及其它服务端错误返回
    /// [`LinkError::Signal`]；还可能返回 [`LinkError::Timeout`]、[`LinkError::SignalClosed`]，
    /// 或对格式错误的 ack 返回 [`LinkError::SignalProtocol`]。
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

    /// 查询 `device_id` 是否在线以及它有多少个连接。
    ///
    /// 未注册的连接也可以 lookup。离线设备会是
    /// 服务端错误（`device_not_found`），而不是 `online: false` 的结果。
    ///
    /// # 错误
    ///
    /// 返回带 `device_not_found` 或 `invalid_request` 的 [`LinkError::Signal`]；
    /// 传输/超时/已关闭错误同 [`SignalClient::register`]。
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

    /// 向设备 `to` 的所有在线连接发送 `data`。
    ///
    /// `data` 是任意 JSON 值（`serde_json::json!`、`Value`、字符串、……）。
    /// 服务端要求本连接已经注册；它会把
    /// `{"type":"signal","from":<self>,"to":<to>,"data":<data>}` 转发给
    /// 目标，并回复一个携带 `delivered` 的 ack。
    ///
    /// # 错误
    ///
    /// 返回带 `not_registered`（先调用 [`SignalClient::register`]）、
    /// `device_offline`（目标没有连接）或 `invalid_request`（目标 ID 有误）的
    /// [`LinkError::Signal`]；传输/超时/已关闭错误同
    /// [`SignalClient::register`]。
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

    /// 接收服务端转发给本设备的下一条 `signal`。
    ///
    /// 干净关闭后返回 `Ok(None)`（`SignalClient::close`、服务端关闭
    /// socket，或连接断开）。不是待处理请求回复的服务端
    /// 错误帧会以 `Err(LinkError::Signal { .. })` 返回；
    /// 格式错误的服务端帧则返回
    /// `Err(LinkError::SignalProtocol(_))`。
    ///
    /// 被 `accept_relay_token` / `pair_via_signal` 跳过的信令
    /// （例如在 relay-token offer 之前到达的聊天或候选
    /// 信令）会最先按到达顺序返回。
    pub async fn recv_signal(&mut self) -> Result<Option<Signal>, LinkError> {
        if let Some(signal) = self.backlog.pop_front() {
            return Ok(Some(signal));
        }
        self.recv_raw_signal().await
    }

    /// 带调用方指定超时的 [`SignalClient::recv_signal`]。
    ///
    /// # 错误
    ///
    /// 超时内没有信令到达时返回 [`LinkError::Timeout`]
    /// （`operation: "signal recv"`）；其余同 [`SignalClient::recv_signal`]。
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

    /// 把本连接从其当前设备 ID 注销并等待 ack。
    ///
    /// # 错误
    ///
    /// 连接未注册时返回带 `not_registered` 的 [`LinkError::Signal`]；
    /// 其余同 [`SignalClient::register`]。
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

    /// 仅当连接当前注册为 `device_id` 时才注销
    /// （不匹配时服务端会拒绝并返回 `not_registered`）。
    ///
    /// # 错误
    ///
    /// 没有注册或 ID 不匹配时返回带 `not_registered` 的
    /// [`LinkError::Signal`]；其余同 [`SignalClient::unregister`]。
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

    /// 发送一个 WebSocket Ping 帧，并等到它已写入
    /// socket。sglink-server 在信令层忽略 Ping/Pong 帧；
    /// 这是保活/传输检查，不是 pong 往返。
    ///
    /// # 错误
    ///
    /// [`LinkError::Timeout`]（`operation: "signal ping"`）、
    /// [`LinkError::SignalClosed`] 或 [`LinkError::WebSocket`]。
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

    /// 关闭 `/ws` WebSocket 并停止分发器。幂等：关闭一个已关闭的
    /// 客户端返回 `Ok(())`。未读取的信令、在途请求
    /// 和 backlog 都会被丢弃。
    ///
    /// # 错误
    ///
    /// 请求超时内无法写出 Close 帧时返回 [`LinkError::Timeout`]
    /// （`operation: "signal close"`）；无论哪种情况客户端都会
    /// 标记为已关闭。Close 帧写入失败时返回
    /// [`LinkError::WebSocket`]。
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

    /// relay-token 交换的提供方一侧。
    ///
    /// 通过 `relay.request_token()` 请求一个新 token（`RelayClient` 可能
    /// 携带 `device_id` 用于 token API），经 `/ws` 信令把 [`RelayTokenOffer`]
    /// payload 发给 `peer_id`，然后用 `relay.connect_with_token(token)`
    /// 打开配对好的 `/relay` 连接。`/relay` 升级完成就
    /// 返回（服务端可能仍在等待
    /// 接受方对端到来）。
    ///
    /// 返回的连接是用 `connect_with_token` 打开的，因此
    /// [`RelayConnection::token`] 为 `None`，不会保留 token。
    ///
    /// # 错误
    ///
    /// [`RelayClient::request_token`] 与 [`SignalClient::send_signal`] 可能返回的
    /// 一切错误（包括对端未注册时的
    /// `device_offline`），再加上
    /// [`RelayClient::connect_with_token`] 的错误。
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

    /// relay-token 交换的接受方一侧。
    ///
    /// 等待来自 `peer_id`、且 `data` 可解析为 [`RelayTokenOffer`] 的信令，
    /// 最长等待配置的配对超时（默认 30 秒，[`DEFAULT_SIGNAL_PAIR_TIMEOUT`]），
    /// 然后用 `relay.connect_with_token(token)` 打开 `/relay`。
    /// 来自其它设备的信令，或 `data` 不是 offer 的信令，
    /// 会留在 backlog 中，供之后的一次
    /// [`SignalClient::recv_signal`] 调用处理。
    ///
    /// # 错误
    ///
    /// 超时内没有来自 `peer_id` 的 offer 到达时返回 [`LinkError::Timeout`]
    /// （`operation: "relay token exchange"`）；socket 先关闭则返回
    /// [`LinkError::SignalClosed`]；此外还有
    /// [`RelayClient::connect_with_token`] 的错误。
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
            // 不是我们要等的 offer：保留下来给下一次 `recv_signal` 调用，
            // 而不是丢弃用户数据。
            self.backlog.push_back(signal);
        }
    }

    /// 从分发器读取下一条已排队的信令，忽略 backlog。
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

/// 经 `/ws` 信令的对称 relay-token 交换。
///
/// 在双方都注册并互相 lookup 之后，于两端并发调用
/// （例如用 `tokio::join!`）：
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
/// 双方都必须已注册（本地设备 ID 会与
/// `peer_id` 比较）；已注册设备 ID 字典序较小的一方承担提供方角色
/// （[`SignalClient::offer_relay_token`]），另一方承担接受方角色
/// （[`SignalClient::accept_relay_token`]）。这种确定性的
/// 选举让两端总能选到相反角色，且不需要额外的往返。
/// 若想显式指定角色，直接调用那两个方法。
///
/// # 错误
///
/// 客户端未注册，或 `peer_id` 等于本地设备 ID 时返回
/// [`LinkError::SignalProtocol`]；其余是
/// [`SignalClient::offer_relay_token`] 或 [`SignalClient::accept_relay_token`] 的错误。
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
// 后台分发器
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

/// 持有 WebSocket，并多路复用请求/回复与入站信令。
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
        // `Interval::tick` 第一次会立即完成；把它消耗掉，
        // 这样第一个 Ping 会在一整个间隔之后发出。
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
                        // 客户端句柄已全部被丢弃：优雅地关闭 socket，
                        // 以便服务端注销该设备。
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
        // 把传输错误交给等待中的请求（若有）；否则
        // 留给下一次 recv_signal 抛出。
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

/// 把一个服务端文本帧路由到最旧的待处理请求，或入站
/// 信令队列。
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
                // 主动到达的帧，或对应已不在队首的请求：不要触动
                // 待处理队列，而是交给 recv_signal。
                let _ = inbound.send(Inbound::Error(error));
            }
        }
        None => {
            // `invalid_json` / `unsupported_binary` 不回显 `op`；
            // 它们应答最旧的在途帧。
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

/// 剥掉信令端点上可选的末尾 `/ws` 路径（以及任何末尾斜杠），
/// 把 authority 留给 `parse_endpoint`。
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

        // 只要求 `type` 与 `token`；元数据是可选的。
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

        // 接受 TLS scheme 并规范化为 wss://（也包括 https://）。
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

        // 转发的信令进入入站队列，而不是待处理请求队列。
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

        // 匹配的错误帧用其错误码解决最旧的请求。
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

        // 匹配的 lookup_result 用原始 JSON 值解决该请求。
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

        // 对应不同 op 的回复是协议错误，而不是错配的 ack。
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

        // 没有 `op` 且没有待处理请求的错误帧，会作为
        // 入站错误交由 `recv_signal` 抛出。
        dispatch_server_frame(
            r#"{"type":"error","code":"invalid_json","message":"bad frame"}"#,
            &mut pending,
            &inbound_tx,
        );
        match inbound_rx.try_recv() {
            Ok(Inbound::Error(error)) => assert_eq!(error.signal_code(), Some("invalid_json")),
            other => panic!("expected an inbound error, got {other:?}"),
        }

        // 没有待处理请求可以归咎时，非法 JSON 与未知帧类型
        // 被报告为协议错误。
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
