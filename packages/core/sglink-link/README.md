<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-link

> SgLink 客户端侧连接库（WP7b + WP7d）：**`/ws` 信令客户端 + L3 自研 TCP 中继客户端**。
> `SignalClient` 连 sglink-server 9585/TCP 的 `ws://<host>:9585/ws` 做
> `register` / `lookup` / `signal`；经信令交换 relay token 后，双方连
> `ws://<host>:9585/relay?token=...` 配对，然后用 `sglink-interconnect` 的
> `LinkMessage`（Media / Input / Chat / …）经二进制 WebSocket 帧收发。
> **TLS（WP7r）**：上述 `ws://` 与 `POST /api/relay-token` 都可换成
> `wss://host:port` / `https://host:port`（rustls + 系统 roots，另支持
> `SGLINK_TLS_EXTRA_CA` 追加私有 CA）。
> 对应 [连接与端口方案 v7 · L3](../../../docs/deploy/连接与端口方案-v7-四级回落.md)、
> [实施计划 v8 · S1 WP7b / S2 WP7d](../../../docs/ai/计划-v8-实施计划.md)。
> 许可：AGPL-3.0-or-later。

## 1. 这一版做了什么

| 能力 | API |
|---|---|
| `POST /api/relay-token`（手写 HTTP/1.1；明文 `TcpStream`，`https://` 用 `tokio-rustls`；不引入 `reqwest`） | `RelayClient::request_token() -> Result<RelayToken, LinkError>` |
| 连接 `ws://` / `wss://<host>:9585/relay?token=...`（`tokio-tungstenite 0.29` + `rustls-tls-native-roots`） | `RelayClient::connect_with_token(token)`、`RelayClient::connect()` |
| 配对后收发 `LinkMessage`（`to_frame` / `from_frame`，二进制帧） | `RelayConnection::send_message(&LinkMessage)`、`recv_message() -> Result<Option<LinkMessage>, LinkError>` |
| 底层裸二进制帧 | `RelayConnection::send_raw(&[u8])`、`recv_raw() -> Result<Option<Vec<u8>>, LinkError>` |
| 关闭 | `RelayConnection::close()`；对端关闭时 `recv_*` 返回 `Ok(None)` |
| 错误类型 | `LinkError`（含 `relay_code()`，可判断 `relay_token_invalid` / `relay_token_expired` / `relay_pair_timeout`） |
| 接入四级回落引擎（可选） | `TcpRelayProbe` 实现 `sglink_connect::Probe`；`connect_with(&probe, &config)` 回落到 L3 后 `take_connection()` |
| 连接码握手（可选） | `RelayConnection::handshake_initiator_with_code()` / `handshake_responder_with_code()` |
| `/ws` 信令（JSON 文本帧，`ws://` / `wss://`，`tokio-tungstenite 0.29`） | `SignalClient::connect(endpoint)`；`register` / `lookup` / `send_signal` / `recv_signal` / `unregister` / `ping` / `close`（每个请求带超时） |
| TLS / 私有 CA（WP7r） | endpoint 接受 `wss://` / `https://`（与 `ws://` / `http://` / `host:port`）；`SGLINK_TLS_EXTRA_CA=<pem>` 或 `with_tls_extra_ca(path)` 追加受信任 root；`RelayClient::is_tls()` / `SignalClient::is_tls()`、`endpoint()` 对 TLS 归一化为 `wss://host:port` |
| relay token 经信令交换 | `RelayTokenOffer`（`signal.data` 的 JSON 约定）；`SignalClient::offer_relay_token(&relay, peer)` / `accept_relay_token(&relay, peer)`；对称便捷入口 `pair_via_signal(&mut signal, &relay, peer)` |
| 信令错误 | `LinkError::Signal { code, message }`（`signal_code()` 判 `device_not_found` / `device_offline` / `not_registered` / `invalid_request`）、`SignalClosed`、`SignalProtocol` |

不依赖 `reqwest`；依赖只有 `tokio-tungstenite 0.29`、`futures-util 0.3`、
`rustls 0.23` / `tokio-rustls 0.26` / `rustls-native-certs 0.8` / `rustls-pemfile 2`
（TLS，WP7r），以及同仓库的 `sglink-connect`（Probe 适配，可选能力）和
dev-dependency `sglink-server`（端到端测试）、`rcgen` / `tempfile`（自签证书与临时 CA 文件）。
信令客户端复用同一个 `tokio-tungstenite` / `serde_json`。

## 2. 协议流程（v7 L3）

```text
发起方 A                                 sglink-server 9585                        对端 B
  │  POST /api/relay-token  ───────────────▶ │
  │  ◀── { token, relay_path, ... }          │
  │                                          │
  │  （token 经 /ws 信令等带外通道共享给 B）  │
  │                                          │
  │  ws://host:9585/relay?token=T ─────────▶ │ 第一个连入：等待
  │                                          │ ◀───────── ws://host:9585/relay?token=T
  │                                          │ 配对成功，双向转发
  │  Binary(LinkMessage::to_frame()) ───────▶ │ ─────────▶ Binary(同一帧)
  │  ◀──────── Binary(LinkMessage::to_frame()) │ ◀───────── Binary(同一帧)
```

要点（与 sglink-server README §5 一致）：

- **同一个 token 只能配一对连接**：一方调用 `request_token()`，把 `token.token` /
  `relay_path` 交给对端，双方用**同一个 token** 调 `connect_with_token()`。
  两边各自调 `connect()` 会拿到两个不同 token，永远不会配对。
- token 一次性、短时：第一方须在 `expires_in_secs` 内连入，第二方须在
  `pair_timeout_secs` 内连入；过期/超时/未知 token 时，服务端先发一条 JSON 文本
  错误帧再发 Close。
- **服务端不发 "ready" 帧**：第一方的 WebSocket 升级在等待配对前就已完成，
  第二方连入即配对。第一方等待期间先发的帧由服务端缓冲，配对后转发。
  因此 `connect_with_token()` 返回只代表 WS 升级完成，不代表对端已到；
  对端是否到达由首次 `recv_message()`（收到 Hello/媒体/错误/Close）体现。
- 配对后：**Binary 帧原样双向转发**（本 crate 用 `LinkMessage::to_frame()` 的
  `uleb128(len) || CBOR` 帧作为一帧 Binary）；Text 帧服务端也转发，但本 crate
  把 Text 视为服务端错误帧（见 §5）。
- 一方 Close / 断开 → 服务端向另一方发 Close 并关闭两边；本 crate 收到 Close 后
  `recv_message()` / `recv_raw()` 返回 `Ok(None)`，后续 `send_*` 返回
  `LinkError::Closed`。

### 2.1 信令协议（`ws://<host>:9585/ws`，JSON 文本帧）

与 sglink-server README §8 一致；每条客户端消息得到一条服务端回复，`signal`
额外转发给目标设备的所有在线连接。`data` 原样转发，服务端不解释。

| 客户端发送 | 服务端回复 |
|---|---|
| `{"type":"register","device_id":"alice"}` | `{"type":"ack","op":"register","device_id":"alice","connections":1}` |
| `{"type":"lookup","device_id":"bob"}` | 在线：`{"type":"lookup_result","device_id":"bob","online":true,"connections":1}`；不在线：`{"type":"error","code":"device_not_found","op":"lookup",...}` |
| `{"type":"signal","to":"bob","data":<任意 JSON>}` | 发送方：`{"type":"ack","op":"signal","to":"bob","delivered":1}`；接收方（所有在线连接）：`{"type":"signal","from":"alice","to":"bob","data":<原样>}` |
| `{"type":"unregister"}` / `{"type":"unregister","device_id":"alice"}` | `{"type":"ack","op":"unregister","device_id":"alice"}` |

错误帧：`{"type":"error","code":...,"message":...,"op":...}`。客户端映射为
`LinkError::Signal { code, message }`，`error.signal_code()` 取 code：
`not_registered`（未注册就 `signal` / `unregister`）、`device_not_found`（lookup
不在线）、`device_offline`（signal 目标不在线）、`invalid_request`（非法
`device_id` / 缺字段）、`invalid_json` / `unknown_type` / `unsupported_binary`。

客户端实现要点：

- `SignalClient` 在 `open()` 时启动后台 task 独占 WebSocket：请求经 mpsc 入队、
  按序写出；服务端回复（`ack` / `lookup_result` / `error`）按 FIFO 匹配到最早的
  未完成请求（服务端每个客户端帧恰好回一帧，顺序一致；回复不带 request id）。
- 请求超时（默认 5 s）不会打乱 FIFO：超时的请求仍留在队列里等它的回复到达后
  被丢弃，后续回复不会串位；连接关闭时所有等待中的请求得到 `SignalClosed`。
- 收到的 `signal` 帧进入入站队列，由 `recv_signal()` / `recv_signal_timeout()`
  取出；连接关闭时返回 `Ok(None)`。
- 同一设备允许多条连接（多端 / 重连）：`register` 回 `connections` 计数；
  同一连接重复 `register` 同一 id 是幂等的，改注册另一个 id 会先解除旧 id。
- 心跳：`with_heartbeat_interval(d)` 定期发 WS Ping，`ping()` 单次发送。服务端
  对 Ping/Pong 不回复（ignored），所以这是保活/传输探测，不是 pong 超时判断；
  不自动重连。

### 2.2 relay token 经信令交换（WP7d）

`signal.data` 约定为 `RelayTokenOffer`：

```json
{
  "type": "relay_token",
  "token": "0123456789abcdef0123456789abcdef",
  "relay_path": "/relay?token=0123456789abcdef0123456789abcdef",
  "expires_in_secs": 30,
  "pair_timeout_secs": 15,
  "device_id": "alice"
}
```

只有 `type`（必须为 `"relay_token"`）和 `token` 必填；其余字段可选，由
`RelayTokenOffer::from_token(&RelayToken)` 从 `/api/relay-token` 的返回填充。
接收侧用 `RelayTokenOffer::parse(&signal.data)` 解析（非 offer 返回 `None`）；
`relay_path` 仅作信息，接受方总是自己拼 `/relay?token=<token>`。

```text
A（发起方）                 sglink-server /ws                  B（响应方）
  │ pair 前：双方 register + A lookup B                          │
  │ POST /api/relay-token ──▶ 发短时 token                       │
  │ {"type":"signal","to":"bob","data":{type:relay_token,...}} ─▶ 转发 signal
  │ ◀─ ack delivered:1                                           │ 解析 token
  │ ws://host:9585/relay?token=T ──▶ 配对等待 ◀── ws://host:9585/relay?token=T
  │ ◀──────────────── 双向二进制 LinkMessage（Media/Input/…） ────────────────▶ │
```

两套用法：

- 显式角色（推荐，顺序可控）：发起方 `signal.offer_relay_token(&relay, "bob")`，
  响应方 `signal.accept_relay_token(&relay, "alice")`，两者可 `tokio::join!`。
- 对称入口：双方都调 `pair_via_signal(&mut signal, &relay, peer_id)`；按已注册
  `device_id` 字典序决定角色（较小者 offer，较大者 accept），无需额外协商。

`accept_relay_token` 等待 `peer_id` 发来的 relay-token offer，超时
`pair_timeout`（默认 30 s，`with_pair_timeout`）；期间收到的其它 signal（其它
设备、或 non-offer data）**不丢弃**，进入 backlog，由下一次 `recv_signal()`
按到达顺序返回。

## 3. API

### 3.1 `RelayClient`

```rust
pub struct RelayClient { /* endpoint, tls, extra CA, device_id, http/connect timeouts */ }

impl RelayClient {
    /// "127.0.0.1:9585" / "http://..." / "https://..." / "ws://..." / "wss://..."（端口必填）
    /// https:// 与 wss:// 都选 TLS；TLS endpoint 归一化为 wss://host:port
    pub fn new(endpoint: impl AsRef<str>) -> Result<Self, LinkError>;
    pub fn from_addr(addr: SocketAddr) -> Self;
    pub fn with_device_id(self, device_id: impl Into<String>) -> Self; // 仅随 token 请求回显
    pub fn with_http_timeout(self, timeout: Duration) -> Self;       // 默认 5s
    pub fn with_connect_timeout(self, timeout: Duration) -> Self;    // 默认 10s
    pub fn with_tls_extra_ca(self, path: impl Into<PathBuf>) -> Self; // 追加私有 CA，优先于 SGLINK_TLS_EXTRA_CA
    pub fn endpoint(&self) -> &str;  // 明文 host:port；TLS 为 wss://host:port
    pub fn is_tls(&self) -> bool;

    pub async fn request_token(&self) -> Result<RelayToken, LinkError>;
    /// = request_token() + connect_with_token()；token 保留在 connection.token()
    pub async fn connect(&self) -> Result<RelayConnection, LinkError>;
    pub async fn connect_with_token(&self, token: &str) -> Result<RelayConnection, LinkError>;
}
```

`RelayToken` 与 `POST /api/relay-token` 的 JSON 字段一致：

```rust
pub struct RelayToken {
    pub token: String,
    pub relay_path: String,        // "/relay?token=<token>"
    pub expires_in_secs: u64,
    pub pair_timeout_secs: u64,
    pub device_id: Option<String>,
}
```

### 3.2 `RelayConnection`

```rust
impl RelayConnection {
    pub fn relay_path(&self) -> &str;         // 含 token，勿写日志
    pub fn token(&self) -> Option<&RelayToken>; // 仅 connect() 打开的连接有
    pub fn is_closed(&self) -> bool;

    pub async fn send_message(&mut self, message: &LinkMessage) -> Result<(), LinkError>;
    pub async fn recv_message(&mut self) -> Result<Option<LinkMessage>, LinkError>;
    pub async fn send_raw(&mut self, payload: &[u8]) -> Result<(), LinkError>;
    pub async fn recv_raw(&mut self) -> Result<Option<Vec<u8>>, LinkError>;
    pub async fn close(&mut self) -> Result<(), LinkError>; // 幂等
}
```

`LinkMessage`、`MediaPacket`、`InputEvent`、`ChatMessage` 在 crate 根重新导出
（来自 `sglink_interconnect::channel`），也可直接从 `sglink-interconnect` 引入。

### 3.3 用法

发起方（取 token 的一侧）：

```rust
use sglink_link::{LinkMessage, MediaPacket, RelayClient};

let client = RelayClient::new("127.0.0.1:9585")?;
let token = client.request_token().await?;
// 通过 /ws 信令把 token.token（或 token.relay_path）发给对端，然后：
let mut conn = client.connect_with_token(&token.token).await?;

let frame = MediaPacket {
    codec: 1,
    flags: 0b1,
    width: 1920,
    height: 1080,
    pts_ms: 1_767_000_000_123,
    payload: h264_annex_b_bytes,
};
conn.send_message(&LinkMessage::Media(frame)).await?;
if let Some(message) = conn.recv_message().await? {
    // 对端发来的 Input / Media / ...
}
conn.close().await?;
```

对端（拿到共享 token 的一侧）：

```rust
let client = RelayClient::from_addr(server_addr); // 或 RelayClient::new("host:9585")?
let mut conn = client.connect_with_token(&shared_token).await?;
let incoming = conn.recv_message().await?; // Ok(None) = 对端关闭
```

也可以让发起方一步完成取 token + 连接（token 从连接上取回后再分享）：

```rust
let mut conn = client.connect().await?;
let token = conn.token().expect("connect() fetched a token").token.clone();
// 把 token 发给对端；对端 connect_with_token(&token)
```

> 生产上 token 的传递走 `/ws` 信令（`sglink-server` 的 `signal` 消息，`data` 原样
> 转发）；本 crate 现提供 `SignalClient` 及 §3.6 的 `offer_relay_token` /
> `accept_relay_token` / `pair_via_signal` 完成这一步（也可按 §2.2 自行发
> `RelayTokenOffer` 的 JSON）。

### 3.4 四级回落：`TcpRelayProbe`

```rust
use sglink_connect::{ConnectConfig, Level, connect_with};
use sglink_link::TcpRelayProbe;

// token 已通过信令拿到，双方使用同一个
let probe_a = TcpRelayProbe::new(RelayClient::from_addr(addr), &shared_token);
let probe_b = TcpRelayProbe::new(RelayClient::from_addr(addr), &shared_token);

let config = ConnectConfig::new()
    .with_timeout(Level::LanDirect, Duration::from_millis(200))
    .with_timeout(Level::P2p, Duration::from_secs(3));
let (report_a, report_b) = tokio::join!(
    connect_with(&probe_a, &config),
    connect_with(&probe_b, &config),
);
assert_eq!(report_a.final_level, Some(Level::TcpRelay));
let mut a = probe_a.take_connection().await.expect("L3 established");
let mut b = probe_b.take_connection().await.expect("L3 established");
```

- `probe(Level::TcpRelay)` 调 `RelayClient::connect_with_token()`，成功把
  `RelayConnection` 存进内部槽；`probe()` 对其他层级立即返回
  `ProbeError`（让引擎按顺序降级到 L3）。
- `take_connection()` 取走连接；`connection_slot()` 可拿到共享槽。
- 引擎的超时包住 probe：若 L3 超时/取消，future 被丢弃，槽里不会留下连接。
- 同一 token 必须由调用方提前取好并共享；`TcpRelayProbe` 不负责发 token。

### 3.5 连接码握手（可选）

配对后的中继是透明字节管道，可以在同一连接上先跑 `sglink-interconnect` 的
连接码握手（`Hello` → `AuthChallenge` → `AuthResponse`），成功后继续发
Media / Input：

```rust
use sglink_interconnect::InterconnectHello;

let hello_a = InterconnectHello::new(LinkRole::Pc, "00112233445566778899aabbccddeeff", "pc");
let hello_b = InterconnectHello::new(LinkRole::Phone, "ffeeddccbbaa99887766554433221100", "phone");

// 双方必须并发进行（例如 tokio::join! 或各自 spawn）
let (a_link, b_link) = tokio::join!(
    a.handshake_initiator_with_code(&hello_a, "ABCDEF"),
    b.handshake_responder_with_code(&hello_b, "ABCDEF"),
);
let a_link = a_link?; // sglink_interconnect::channel::Link { local, peer_role, peer }
let b_link = b_link?;
```

- 复用 `sglink-identity` 的 `ClientAuthState` / `ServerAuthState` 与
  `sglink-interconnect` 的 `AUTH_CONTEXT`（`"sglink.interconnect/1"`）、
  `InterconnectHello::VERSION` 校验；challenge 绑定双方 device id、nonce 与
  context，响应单次使用。
- 错误码用错时，发起方在发送 `AuthResponse` 前就以
  `LinkError::Auth(AuthError::InvalidChallengeProof)` 失败；响应方在连接被关闭后
  以 `LinkError::Protocol` 失败。
- 若不需要连接码认证，可直接 `send_message(LinkMessage::Hello(..))` 或直接发
  Media；中继层不关心内容。

### 3.6 信令客户端 `SignalClient`（WP7d）

```rust
pub struct SignalClient { /* endpoint, timeouts, dispatcher, backlog */ }

impl SignalClient {
    // 构造（不连网）；endpoint: "host:port" / "http://..." / "https://..." / "ws://..." / "wss://..."
    // （端口必填；可带尾部 /ws，客户端自动拼 /ws；其它路径拒绝；TLS endpoint 归一化为 wss://host:port）
    pub fn new(endpoint: impl AsRef<str>) -> Result<Self, LinkError>;
    pub fn from_addr(addr: SocketAddr) -> Self;
    pub fn with_connect_timeout(self, timeout: Duration) -> Self;     // 默认 10s
    pub fn with_request_timeout(self, timeout: Duration) -> Self;     // 默认 5s
    pub fn with_pair_timeout(self, timeout: Duration) -> Self;        // 默认 30s
    pub fn with_heartbeat_interval(self, interval: Duration) -> Self; // 默认不发
    pub fn with_tls_extra_ca(self, path: impl Into<PathBuf>) -> Self; // 追加私有 CA，优先于 SGLINK_TLS_EXTRA_CA
    pub fn endpoint(&self) -> &str;  // 明文 host:port；TLS 为 wss://host:port
    pub fn is_tls(&self) -> bool;
    pub fn registered_device(&self) -> Option<&str>;
    pub fn is_connected(&self) -> bool;
    pub fn is_closed(&self) -> bool;

    // 连接：consume builder；connect(endpoint) == new(endpoint)?.open().await
    pub async fn connect(endpoint: impl AsRef<str>) -> Result<Self, LinkError>;
    pub async fn open(self) -> Result<Self, LinkError>;

    // 请求：每个都 await 服务端对应回复，超时用 request_timeout
    pub async fn register(&mut self, device_id: impl Into<String>) -> Result<RegisterAck, LinkError>;
    pub async fn lookup(&mut self, device_id: impl Into<String>) -> Result<LookupResult, LinkError>;
    pub async fn send_signal(&mut self, to: impl Into<String>, data: impl Into<Value>) -> Result<SignalAck, LinkError>;
    pub async fn unregister(&mut self) -> Result<UnregisterAck, LinkError>;
    pub async fn unregister_device(&mut self, device_id: impl Into<String>) -> Result<UnregisterAck, LinkError>;
    pub async fn ping(&mut self) -> Result<(), LinkError>;

    // 收信号
    pub async fn recv_signal(&mut self) -> Result<Option<Signal>, LinkError>;
    pub async fn recv_signal_timeout(&mut self, timeout: Duration) -> Result<Option<Signal>, LinkError>;

    // 关闭（幂等；未读 signal / in-flight 请求丢弃）
    pub async fn close(&mut self) -> Result<(), LinkError>;

    // 经信令交换 relay token → 返回配对的 RelayConnection
    pub async fn offer_relay_token(&mut self, relay: &RelayClient, peer_id: &str) -> Result<RelayConnection, LinkError>;
    pub async fn accept_relay_token(&mut self, relay: &RelayClient, peer_id: &str) -> Result<RelayConnection, LinkError>;
}

/// 对称入口：双方并发调用；按已注册 device_id 字典序较小者 offer、较大者 accept。
pub async fn pair_via_signal(signal: &mut SignalClient, relay: &RelayClient, peer_id: &str) -> Result<RelayConnection, LinkError>;
```

消息与回执类型：

```rust
pub struct Signal { pub from: String, pub to: String, pub data: serde_json::Value }
pub struct LookupResult { pub device_id: String, pub online: bool, pub connections: usize }
pub struct RegisterAck { pub device_id: String, pub connections: usize }
pub struct SignalAck { pub to: String, pub delivered: usize }
pub struct UnregisterAck { pub device_id: String }
pub struct RelayTokenOffer {
    pub kind: String, // "relay_token"
    pub token: String,
    pub relay_path: Option<String>,
    pub expires_in_secs: Option<u64>,
    pub pair_timeout_secs: Option<u64>,
    pub device_id: Option<String>,
}
```

`RelayTokenOffer::from_token(&RelayToken)` 生成；`RelayTokenOffer::parse(&Value)`
解析（非 relay-token 返回 `None`）；`Debug` 对 `token` / `relay_path` 打码。
`LookupResult` 的 `online` 字段来自 server（当前 server 对离线设备回
`device_not_found` 错误，而非 `online:false`）。`Signal` / `LookupResult` /
`RegisterAck` / `SignalAck` / `UnregisterAck` / `RelayTokenOffer` /
`SignalClient` / `pair_via_signal` 都在 crate 根 re-export。

端到端用法（双方先注册；A lookup B 后经信令交换 token 并配对）：

```rust
use sglink_link::{LookupResult, RelayClient, SignalClient, pair_via_signal};
use serde_json::json;

# async fn run(addr: std::net::SocketAddr) -> Result<(), sglink_link::LinkError> {
let mut alice = SignalClient::connect(addr.to_string()).await?;
let mut bob = SignalClient::from_addr(addr).open().await?;
alice.register("alice").await?;
bob.register("bob").await?;

let found: LookupResult = alice.lookup("bob").await?;
assert!(found.is_online());

alice.send_signal("bob", json!({"kind": "chat", "text": "hi"})).await?;
let signal = bob.recv_signal().await?.expect("signal before close");
assert_eq!(signal.from, "alice");

// 经信令交换 relay token：A 取 token → signal 给 B → 双方连 /relay
let relay_a = RelayClient::from_addr(addr);
let relay_b = RelayClient::from_addr(addr);
let (a, b) = tokio::join!(
    pair_via_signal(&mut alice, &relay_a, "bob"),
    pair_via_signal(&mut bob, &relay_b, "alice"),
);
let (mut conn_a, mut conn_b) = (a?, b?);
// 之后用 conn_a/conn_b 收发 LinkMessage；alice/bob 仍可继续收发 signal
conn_a.close().await?;
conn_b.close().await?;
alice.close().await?;
bob.close().await?;
# Ok(())
# }
```

角色可显式控制（不用自动选举时）：

```rust
let (a, b) = tokio::join!(
    alice.offer_relay_token(&relay_a, "bob"),   // 发起：取 token + signal + connect_with_token
    bob.accept_relay_token(&relay_b, "alice"),  // 响应：等 peer 的 relay_token signal + connect_with_token
);
```

注意：

- `offer_relay_token` 以 `relay.request_token()` 取 token（`RelayClient::with_device_id`
  会随请求回显并编码进 `RelayTokenOffer.device_id`），`send_signal` 成功（`delivered >= 1`）
  后才 `connect_with_token`；若对端不在线，返回 `LinkError::Signal { code: "device_offline" }`。
  返回的连接由 `connect_with_token` 打开，`connection.token()` 为 `None`。
- `accept_relay_token` 只消费来自 `peer_id` 且 `data` 能解析为 `RelayTokenOffer` 的
  signal；其它 signal 留在 backlog，由后续 `recv_signal()` 返回。等待上限
  `with_pair_timeout`（默认 30 s），超时 `Timeout { operation: "relay token exchange" }`。
- `pair_via_signal` 要求双方都已 `register()` 且 `peer_id != 本地 device_id`；
  按字典序（如 `"alice" < "bob"` → alice offer、bob accept）自动分角。
- 所有请求方法在未连接 / 已关闭时返回 `SignalClosed`；服务端错误帧返回
  `LinkError::Signal`；`recv_signal` 在 clean close 后 `Ok(None)`。

### 3.7 TLS（`wss://` / `https://`，WP7r）

`RelayClient` 与 `SignalClient` 都接受 5 种 endpoint 写法：

| 输入 | TLS | 实际连接 |
|---|---|---|
| `host:port` | 否 | `ws://host:port/...` + `http://host:port/api/relay-token` |
| `ws://host:port` | 否 | 同上 |
| `http://host:port` | 否 | 同上 |
| `wss://host:port` | 是 | `wss://host:port/...` + `https://host:port/api/relay-token` |
| `https://host:port` | 是 | 同上（`https://` 与 `wss://` 等价，均选 TLS） |

`endpoint()` 返回归一化字符串：明文仍是 `host:port`，TLS 是 `wss://host:port`
（所以 `flow` 等上层可以把它直接再传给 `RelayClient::new` 或用于推导 `https://`
TURN 凭据地址）。`is_tls()` 可直接判断。

**根证书**：默认使用系统信任库（`rustls-native-certs`：macOS Keychain / Linux
CA bundle）。私有 CA / 自签证书用以下任一方式追加（系统 roots 仍保留）：

```rust
// 1) 环境变量（所有新连接生效；每次建连时读取，不缓存）：
//    SGLINK_TLS_EXTRA_CA=/etc/sglink/private-ca.pem
let client = RelayClient::new("wss://relay.example.com:9585")?;

// 2) 显式路径（优先于环境变量）：
let client = RelayClient::new("wss://relay.example.com:9585")?
    .with_tls_extra_ca("/etc/sglink/private-ca.pem");
let signal = SignalClient::new("wss://relay.example.com:9585")?
    .with_tls_extra_ca("/etc/sglink/private-ca.pem");
```

`SGLINK_TLS_EXTRA_CA` 指向 PEM 文件（可含多个 `CERTIFICATE` 块）；文件不存在 /
为空 / 证书不可解析时连接失败并返回 `LinkError::Tls`。证书按标准 rustls 规则校验
（主机名 / IP SAN、有效期、链），不会跳过验证。

**实现**：

- WebSocket：`tokio-tungstenite 0.29` 开 `rustls-tls-native-roots` feature；
  明文仍用 `connect_async`，TLS 用 `connect_async_tls_with_config` +
  `Connector::Rustls(自建 ClientConfig)`（以便注入额外 CA）。
- HTTP（`POST /api/relay-token`）：手写 HTTP/1.1 逻辑不变；`https://` 先用
  `sglink_link::tls::connect_stream`（`tokio-rustls`）建立 TLS 字节流，再写同一份
  请求 / 读响应。明文仍直接用 `tokio::net::TcpStream`，行为与错误类型不变。
- rustls 使用 `ring` crypto provider（与 workspace 其它 crate 一致，便于
  Android/OHOS 交叉编译）；启用 TLS 1.2 + 1.3。
- `sglink_link::tls` 模块公开了 `client_config(extra_ca)`、`connect_stream(...)`、
  `split_authority(...)` 与 `AsyncStream`，供 `sglink-flow` 的 TURN 凭据 HTTPS
  请求复用同一套 TLS 配置（同一能力只有一套实现）。

**未做**：客户端证书（mTLS）、证书固定（pinning）、自定义 SNI 覆盖；未对公网
nginx 反代做实测（本地用自签 CA + TLS 终结代理验证，见 §5）。

## 4. 错误模型（`LinkError`）

| 变体 | 何时 |
|---|---|
| `Endpoint { input, reason }` | endpoint 非法 / 缺端口 / 带路径 / 用了不支持的 scheme（`https://`、`wss://` 已支持） |
| `Http(String)` | token 请求的 TCP 连接、写、读失败 |
| `Tls(String)` | `https://` token 请求的 TLS 配置 / 握手失败（私有 CA 缺失、证书不受信任等）；`wss://` 握手失败表现为 `WebSocket` |
| `TokenHttp { status, body }` | `/api/relay-token` 非 200（如 400 `invalid_request`） |
| `TokenResponse(String)` | 200 但响应不是预期 JSON / HTTP 格式坏 |
| `Timeout { operation, elapsed }` | token HTTP 或 WS 连接超过配置超时 |
| `WebSocket(tungstenite::Error)` | WS 传输 / 握手错误（含缺 token 的 HTTP 400） |
| `Relay { code, message }` | 服务端错误文本帧（`relay_token_invalid`、`relay_token_expired`、`relay_pair_timeout`）；`relay_code()` 取 code |
| `UnexpectedText(String)` | 配对后收到非错误 JSON 的文本帧 |
| `Frame(ChannelError)` | `to_frame` / `from_frame` 失败（帧超长、CBOR 坏、长度前缀坏） |
| `Protocol(String)` | 握手消息顺序/版本不对，或握手未完成对端就关闭 |
| `Auth(AuthError)` | 连接码无效 / challenge 或 response proof 校验失败 / 重放 |
| `Closed` | 已关闭的连接上再 `send_*` |
| `Signal { code, message }` | `/ws` 服务端错误帧：`device_not_found`、`device_offline`、`not_registered`、`invalid_request`、`invalid_json`、`unknown_type`、`unsupported_binary`；`signal_code()` 取 code |
| `SignalClosed` | 信令连接已关闭（本地 `close()`、服务端关闭、dispatcher 结束）后仍要发请求，或等待中的请求因连接关闭而失败 |
| `SignalProtocol(String)` | `/ws` 帧不是合法 JSON / 缺字段，或回复与待处理请求不匹配；`pair_via_signal` 未注册 / 自配对也返回它 |

说明：

- 未知 / 过期 / 配对超时 token：服务端先升级 WS，再发 JSON 文本错误帧 + Close；
  因此 `connect_with_token()` 可能返回 `Ok`，随后 `recv_message()` 返回
  `Err(LinkError::Relay { .. })`。
- 缺 token（空 token）：`/relay` 直接 HTTP 400，不升级；表现为
  `LinkError::WebSocket`（Display 含 `HTTP error: 400`）。
- 配对后 Binary 帧都是 `LinkMessage`；本 crate 不把 Text 帧当作业务数据。
- `connection.closed` 与 `SignalClosed` 是两套：前者是 `/relay` 配对连接，后者是 `/ws` 信令连接；两者独立关闭。
- 信令请求超时用 `Timeout { operation: "signal register" | "signal lookup" | "signal send" | "signal unregister" | "signal ping" | "signal close" | "signal recv" }`；
  relay token 等待超时用 `operation: "relay token exchange"`；连接超时用
  `operation: "signal websocket connect"`。

## 5. 测试

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -p sglink-link
cargo clippy -p sglink-link --all-targets -- -D warnings
cargo fmt -p sglink-link -- --check
```

`tests/relay_e2e.rs` 启动真实 `sglink-server`（`RunningServer::start_with`，
`ServerOptions { db_path: ":memory:", ..Default::default() }`，`Role::Signal`，
`bind_signal = 127.0.0.1:0` 取随机端口；不读 `SGLINK_*` 环境变量、不落盘），
全部走真实 TCP / WebSocket：

| 测试 | 覆盖 |
|---|---|
| `relay_pairs_and_exchanges_media_and_input` | `connect()` 取 token + 配对；A→B `Media`（H.264 Annex-B 32 KiB payload、1920×1080、`pts_ms`、关键帧）逐字段断言；B→A `Input(Swipe)`；`close()` 后对端 `Ok(None)`、再发报 `Closed` |
| `relay_raw_frames_roundtrip_and_reject_malformed_message` | `send_raw`/`recv_raw` 原样往返；坏 `LinkMessage` 帧返回 `LinkError::Frame` |
| `relay_reports_invalid_and_missing_tokens` | 未知 token → `relay_token_invalid` + Close；空 token → 握手 HTTP 400 |
| `relay_reports_pair_timeout_and_cancelled_token` | 单端等待 `pair_timeout`（250 ms）→ `relay_pair_timeout`；迟到第二方 → `relay_token_invalid` |
| `relay_reports_expired_token` | TTL 150 ms 过期后首次连入 → `relay_token_expired` |
| `relay_reports_unreachable_server_and_timeouts` | 端口已关闭 → token 请求 `LinkError::Http` / WS `LinkError::WebSocket`；只 listen 不 accept 的端口 → 两个客户端侧 `LinkError::Timeout` |
| `token_request_echoes_device_id_and_validates_endpoint` | `device_id` 回显；非法 `device_id` → 400 `invalid_request`；endpoint 解析（`http://`/`ws://`/`host:port`、`wss://`/`https://` 归一化为 `wss://host:port`、拒绝带路径） |
| `auth_handshake_succeeds_then_media_flows` | `Hello`/`AuthChallenge`/`AuthResponse` 成功；返回 `Link` 对端信息；同一连接继续收发 `Media` |
| `auth_handshake_rejects_wrong_connection_code` | 发起方错码 → `Auth(InvalidChallengeProof)`；响应方不通过握手 |
| `connect_with_falls_back_to_tcp_relay_probe` | `sglink-connect::connect_with`：L1/L2 失败 → L3 成功；`TcpRelayProbe` 取回连接并收发 `Media` |

`tests/signal_e2e.rs` 同样对真实 `sglink-server`（`RunningServer::start_with` +
`:memory:`，随机端口）全链路 TCP/WebSocket 测试：

| 测试 | 覆盖 |
|---|---|
| `signal_register_lookup_and_bidirectional_forwarding` | `ws://` 与 `host:port` 两种 endpoint 连接；register ack；lookup 结果；A→B / B→A signal `data` 原样转发、`from/to`；空闲 `recv_signal_timeout`；unregister 后 `device_not_found` / `device_offline` / `not_registered`；重新 register；`close()` 幂等、`recv_signal` 回 `None`、再发 `SignalClosed`、服务端清理注册（lookup 转 offline） |
| `signal_errors_for_unregistered_offline_and_invalid_requests` | 未注册 send/unregister → `not_registered`；lookup 不存在 → `device_not_found`；非法 device id（空 / 含空格 / 129 字节）→ `invalid_request`；重复 register 幂等（connections 仍 1）；signal 离线 → `device_offline`、非法目标 → `invalid_request`；`unregister_device` 不匹配 → `not_registered`；改注册另一个 id（旧 id 离线、新 id 在线、signal `from` 变化）；按 device_id unregister、再次 unregister 报错 |
| `signal_fans_out_to_every_connection_of_a_device` | 同设备两条连接 register（connections 1→2）；lookup connections=2；signal `delivered=2` 且两条连接都收到；一条 unregister 后 connections=1、`delivered=1`、另一条不再收到（recv timeout）；最后一条 unregister → `device_not_found` |
| `relay_token_signal_pairs_relay_and_exchanges_media_input` | `RelayClient::with_device_id` 取 token 回显；`RelayTokenOffer` 的 JSON 字段（`type=relay_token`、token、relay_path、device_id）逐项断言；经 `send_signal`/`recv_signal` 传递并由接收方 parse；双方 `connect_with_token` 连 `/relay`；A→B `Media`（32 KiB H.264 Annex-B）、B→A `Input(Swipe)`；clean close |
| `relay_token_offer_and_accept_helpers_pair_and_exchange_media_input` | `tokio::join!(offer_relay_token, accept_relay_token)`：A 取 token→signal→连 `/relay`，B 收 offer→连 `/relay`；返回 `RelayConnection` 配对；`Media`/`Input` 往返；配对后信令仍可用 |
| `pair_via_signal_auto_elects_offerer_and_preserves_other_signals` | 未注册 / 自配对 → `SignalProtocol`；双方并发 `pair_via_signal` 自动分角（alice offer、bob accept）；配对前发的 chat signal 在 accept 后仍由 `recv_signal` 取回（backlog）；`Media`/`Input` 往返 |
| `accept_relay_token_times_out_without_an_offer` | 无 offer 时 `accept_relay_token` 在 `with_pair_timeout(150ms)` 后 `Timeout { operation: "relay token exchange" }`；超时后信令仍可 lookup；offer 给离线 peer → `device_offline` |
| `connect_reports_unreachable_server_and_validates_endpoint` | endpoint 解析（http/ws/host:port、接受尾部 `/ws` 并归一化为 authority、`wss://`/`https://` 归一化为 `wss://host:port`、拒绝其它路径与 ftp）；端口关闭 → `LinkError::WebSocket`；只 listen 不 accept → `connect` 超时（`signal websocket connect`） |
| `heartbeat_and_ping_keep_idle_signaling_usable` | `with_heartbeat_interval(20ms)` 空闲期间持续发 WS Ping；`ping()` 成功；随后 lookup / signal 正常 |

`tests/tls_e2e.rs` / `tests/tls_env_e2e.rs` 使用 `tests/support/mod.rs` 的夹具：`rcgen`
即时生成测试 CA + `127.0.0.1`/`localhost` 服务器证书（写临时 PEM），`tokio-rustls`
起 TLS 终结代理（接受 TLS 后把明文字节双向转发到真实 `RunningServer` 端口），
因此 `wss://127.0.0.1:<proxy>` 的 `/ws`、`/relay` 与 `https://.../api/relay-token`
都走完整真实流程（不 mock 协议）：

| 测试 | 覆盖 |
|---|---|
| `tls_e2e::wss_signal_and_relay_roundtrip_through_tls_proxy` | `wss://` 与 `https://` endpoint 各连一条信令；`endpoint()` 归一化为 `wss://host:port`、`is_tls()`；register / lookup / 双向 signal；`pair_via_signal` 经 wss 交换 token → `RelayClient` 走 **https token 请求 + wss `/relay`** 配对 → 双向 `Media`（8 KiB H.264 Annex-B）/`Input(Swipe)`；unregister + close |
| `tls_e2e::tls_rejects_untrusted_ca_for_wss_and_https` | 用**另一个 CA** 信任：wss 握手失败 → `LinkError::WebSocket`；https token 请求失败 → `LinkError::Tls`；额外 CA 文件不存在 → `LinkError::Tls`；同时验证明文 `ws://` 行为未变 |
| `tls_env_e2e::wss_and_https_trust_extra_ca_from_environment` | 只设 `SGLINK_TLS_EXTRA_CA=<CA PEM>`（不传 `with_tls_extra_ca`）：`SignalClient::connect` 走 wss、`RelayClient::connect()` 走 https token + wss relay 并配对收发；测试结束后移除环境变量（该文件只有 1 个测试，避免进程内 env 竞争） |

`src/relay.rs` 内另有 5 个纯单测：endpoint 解析、query 编码、token HTTP 响应解析、
relay 错误文本帧解析、`relay_path` 规范化；`src/signal.rs` 内 4 个纯单测：
`RelayTokenOffer` 序列化/解析/Debug 打码与拒绝非 offer、`Signal`/lookup 字段与
ack 字段解析、`SignalClient` endpoint 校验与 relay 风格一致、dispatcher 对
`signal` / `ack` / `lookup_result` / `error` / malformed / 未知帧的路由与错位检测；
`src/tls.rs` 内 4 个纯单测：authority 拆分（IPv4/DNS/IPv6/非法）、额外 CA 缺失、
非 PEM 文件、合法 CA PEM 构建 `ClientConfig`。

## 6. 文件结构

```text
packages/core/sglink-link/
├── Cargo.toml
├── README.md
├── src/
│   ├── lib.rs        # crate 文档、re-export（SignalClient/...、LinkMessage/MediaPacket/...）
│   ├── error.rs      # LinkError + relay_code() / signal_code()
│   ├── relay.rs      # RelayClient / RelayToken / RelayConnection、手写 HTTP token 请求、endpoint 解析
│   ├── signal.rs     # SignalClient（/ws 后台 dispatcher + 请求/收 signal）、RelayTokenOffer、pair_via_signal
│   ├── tls.rs        # rustls ClientConfig（系统 roots + SGLINK_TLS_EXTRA_CA）、HTTP/TLS 流、wss 连接
│   ├── handshake.rs  # 连接码握手（RelayConnection 上的 async 方法）
│   └── probe.rs      # TcpRelayProbe（sglink-connect::Probe 适配）
└── tests/
    ├── relay_e2e.rs   # 对真实 sglink-server 的 L3 中继端到端测试（10 个）
    ├── signal_e2e.rs  # 信令 + relay token 经信令交换 + /relay 联合端到端测试（9 个）
    ├── tls_e2e.rs     # wss/https + 自签 CA + TLS 终结代理（2 个）
    ├── tls_env_e2e.rs # SGLINK_TLS_EXTRA_CA 环境变量（1 个）
    └── support/
        └── mod.rs     # rcgen 测试 CA / 服务器证书 + tokio-rustls TLS 终结代理
```

## 7. 遗留 / 已知限制

1. **TLS 覆盖范围与未做项**：`wss://` / `https://` 已支持，测试用自签 CA + 本地 TLS
   终结代理验证了真实 `sglink-server` 的 `/ws`、`/relay`、`/api/relay-token`。
   未做：客户端证书（mTLS）、证书固定（pinning）、自定义 SNI 覆盖；**未在真实公网 /
   nginx 反代上实测**（测试代理终结 TLS 后转发明文到 server）。`SGLINK_TLS_EXTRA_CA`
   是进程级环境变量（每次建连读取，不缓存），生产需保证 CA 文件可读；测试/内网可用
   `with_tls_extra_ca(path)` 显式覆盖。明文 `ws://` / `http://` 行为不变。
2. **信令 `register` 未认证**：sglink-server 的 `/ws` 不要求登录 token，也不校验
   `device_id` 归属；`online` / `lookup_result` 只表示"有人用这个 id 在线"。
   客户端按协议发送，不做身份绑定（server 侧限制，后续要接 Bearer / 设备挑战响应）。
3. **无自动重连 / 无 pong 超时**（明文与 TLS 均适用）：`with_heartbeat_interval` 只是
   定期发 WS Ping 保活，**不检查 pong 超时**，也不自动重连 / 重新 register / 刷新
   token；断线后由上层重新走 register + lookup + pair 流程。`SignalClient` 的请求
   带单独超时，断线时在途请求得到 `SignalClosed`。
4. **信令回复依赖服务端 FIFO**：`/ws` 回复不带 request id；本客户端按"每个客户端
   文本帧恰好一条回复、且按请求顺序"匹配（sglink-server 当前实现如此）。若服务端
   改为乱序或一请求多回复，需要协议加 id 并扩展 `dispatch_server_frame`。
5. **`pair_via_signal` 的自动分角**：按已注册 `device_id` 的字典序决定谁 offer；双方
   都必须在 `register()` 之后调用，且传对方的 device_id。若想显式指定角色（或接入
   非对称流程），用 `offer_relay_token` / `accept_relay_token`。
6. **`accept_relay_token` 一次等一个 offer**：等待期间收到的其它 signal 会保留在
   backlog（无上限，随入站队列累积），由后续 `recv_signal()` 取回；来自 `peer_id`
   的首个合法 relay-token offer 生效。`recv_signal()` 同一时刻只应有一个等待者
   （接口是 `&mut self`）。
7. **relay token 仍是一次性**：`connect()` 两边各调会各拿一个新 token，不会配对；
   `offer_relay_token` 失败（例如对端 `device_offline`）时已取出的 token 不会被
   复用，需要重新发起。
8. **无自动重连 / token 刷新（中继层）**：断线后由上层（`sglink-connect` 或调用方）
   重新从 L1 走回落；`RelayConnection` 不内置 keepalive（WS Ping/Pong 由
   tungstenite 自动处理，服务端忽略）。
9. **无 "ready" 帧**：`connect_with_token()` 在 WS 升级完成即返回；第一方在对端
   连入前即可 `send_*`（服务端缓冲）。需要确认对端在线时，用应用层首帧握手
   （如 `Hello` + 应答）或等待对端消息。
10. **大帧不分片**：一帧 `LinkMessage` 必须放进一个 WS Binary 消息（服务端默认
   单消息 64 MiB / 单帧 16 MiB 上限）；上层若需更大媒体块应自行分片/重组。
11. **HTTP 响应仅支持 `Content-Length` / 连接关闭**：未实现 chunked 解析；
   sglink-server（axum `Json`）当前返回 `Content-Length`，如前置代理改写为
   chunked 需扩展 `parse_token_response()`。
12. **连接码握手仅覆盖认证本身**：没有额外的设备公钥/身份绑定，也没有失败限速；
   6 位连接码的离线猜测风险见 `sglink-identity` 文档。服务端对中继内容不感知。
13. **未做真实公网 / nginx TLS 实测**（本地 TLS 终结代理测试见 §5）；未与 UI 的 `link_service` 接线（本 crate
   只提供库 API 与测试）。信令客户端也未与 UI / 连接流程（L1/L2 候选交换）接线，
   目前只提供库 API 与对真实 sglink-server 的测试。

`RelayToken` / `RelayConnection` / `RelayTokenOffer` 的 `Debug` 输出不包含 token
明文；但 `RelayToken::token`、`RelayConnection::relay_path()`、
`RelayTokenOffer::token` 字段本身是公开的（`RelayTokenOffer` 的 `Serialize` 也会
输出 token，因为要发送），`Signal::data` 原样保存对方发来的 JSON，调用方不要
把它们写进日志或遥测。
