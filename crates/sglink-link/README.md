<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-link

> SgLink 客户端侧连接库（WP7b）：**L3 自研 TCP 中继客户端**。
> 通过 sglink-server 9585/TCP 的 `POST /api/relay-token` 取短时 token，双方连
> `ws://<host>:9585/relay?token=...` 配对，然后用 `sglink-interconnect` 的
> `LinkMessage`（Media / Input / Chat / …）经二进制 WebSocket 帧收发。
> 对应 [连接与端口方案 v7 · L3](../../docs/连接与端口方案-v7-四级回落.md)、
> [实施计划 v8 · S1 WP7b](../../docs/计划-v8-实施计划.md)。
> 许可：AGPL-3.0-or-later。

## 1. 这一版做了什么

| 能力 | API |
|---|---|
| `POST /api/relay-token`（手写 HTTP/1.1 over `tokio::net::TcpStream`，不引入 `reqwest`） | `RelayClient::request_token() -> Result<RelayToken, LinkError>` |
| 连接 `ws://<host>:9585/relay?token=...`（`tokio-tungstenite 0.29`） | `RelayClient::connect_with_token(token)`、`RelayClient::connect()` |
| 配对后收发 `LinkMessage`（`to_frame` / `from_frame`，二进制帧） | `RelayConnection::send_message(&LinkMessage)`、`recv_message() -> Result<Option<LinkMessage>, LinkError>` |
| 底层裸二进制帧 | `RelayConnection::send_raw(&[u8])`、`recv_raw() -> Result<Option<Vec<u8>>, LinkError>` |
| 关闭 | `RelayConnection::close()`；对端关闭时 `recv_*` 返回 `Ok(None)` |
| 错误类型 | `LinkError`（含 `relay_code()`，可判断 `relay_token_invalid` / `relay_token_expired` / `relay_pair_timeout`） |
| 接入四级回落引擎（可选） | `TcpRelayProbe` 实现 `sglink_connect::Probe`；`connect_with(&probe, &config)` 回落到 L3 后 `take_connection()` |
| 连接码握手（可选） | `RelayConnection::handshake_initiator_with_code()` / `handshake_responder_with_code()` |

不依赖 `reqwest`；新增依赖只有 `tokio-tungstenite 0.29`、`futures-util 0.3`，以及同仓库的
`sglink-connect`（Probe 适配，可选能力）和 dev-dependency `sglink-server`（端到端测试）。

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

## 3. API

### 3.1 `RelayClient`

```rust
pub struct RelayClient { /* endpoint, device_id, http/connect timeouts */ }

impl RelayClient {
    /// "127.0.0.1:9585" / "http://127.0.0.1:9585" / "ws://host:9585"（端口必填）
    pub fn new(endpoint: impl AsRef<str>) -> Result<Self, LinkError>;
    pub fn from_addr(addr: SocketAddr) -> Self;
    pub fn with_device_id(self, device_id: impl Into<String>) -> Self; // 仅随 token 请求回显
    pub fn with_http_timeout(self, timeout: Duration) -> Self;       // 默认 5s
    pub fn with_connect_timeout(self, timeout: Duration) -> Self;    // 默认 10s
    pub fn endpoint(&self) -> &str;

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
> 转发）；本 crate 不包含 `/ws` 信令客户端，这一步由调用方负责。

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

## 4. 错误模型（`LinkError`）

| 变体 | 何时 |
|---|---|
| `Endpoint { input, reason }` | endpoint 非法 / 缺端口 / 带路径 / 用了不支持的 `https://`、`wss://` |
| `Http(String)` | token 请求的 TCP 连接、写、读失败 |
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

说明：

- 未知 / 过期 / 配对超时 token：服务端先升级 WS，再发 JSON 文本错误帧 + Close；
  因此 `connect_with_token()` 可能返回 `Ok`，随后 `recv_message()` 返回
  `Err(LinkError::Relay { .. })`。
- 缺 token（空 token）：`/relay` 直接 HTTP 400，不升级；表现为
  `LinkError::WebSocket`（Display 含 `HTTP error: 400`）。
- 配对后 Binary 帧都是 `LinkMessage`；本 crate 不把 Text 帧当作业务数据。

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
| `token_request_echoes_device_id_and_validates_endpoint` | `device_id` 回显；非法 `device_id` → 400 `invalid_request`；endpoint 解析（`http://`/`ws://`/`host:port`、拒绝 `wss://` 与带路径） |
| `auth_handshake_succeeds_then_media_flows` | `Hello`/`AuthChallenge`/`AuthResponse` 成功；返回 `Link` 对端信息；同一连接继续收发 `Media` |
| `auth_handshake_rejects_wrong_connection_code` | 发起方错码 → `Auth(InvalidChallengeProof)`；响应方不通过握手 |
| `connect_with_falls_back_to_tcp_relay_probe` | `sglink-connect::connect_with`：L1/L2 失败 → L3 成功；`TcpRelayProbe` 取回连接并收发 `Media` |

`src/relay.rs` 内另有 5 个纯单测：endpoint 解析、query 编码、token HTTP 响应解析、
relay 错误文本帧解析、`relay_path` 规范化。

## 6. 文件结构

```text
crates/sglink-link/
├── Cargo.toml
├── README.md
├── src/
│   ├── lib.rs        # crate 文档、re-export（LinkMessage/MediaPacket/InputEvent/ChatMessage）
│   ├── error.rs      # LinkError + relay_code()
│   ├── relay.rs      # RelayClient / RelayToken / RelayConnection、手写 HTTP token 请求
│   ├── handshake.rs  # 连接码握手（RelayConnection 上的 async 方法）
│   └── probe.rs      # TcpRelayProbe（sglink-connect::Probe 适配）
└── tests/
    └── relay_e2e.rs  # 对真实 sglink-server 的端到端测试
```

## 7. 遗留 / 已知限制

1. **不支持 `wss://`（TLS）**：本 crate 只编译了明文 `ws://`，`RelayClient::new`
   会显式拒绝 `https://` / `wss://`。v7 生产部署由 nginx 在 9585 终止 TLS，
   公网客户端应连 `wss://`；要补齐需给 `tokio-tungstenite` 开
   `rustls-tls-webpki-roots`（或 `native-tls`）并扩展 `RelayClient::open()`，
   本轮未做、未测。当前适用于本机 / 内网直连 `ws://host:9585` 或本地 TLS 隧道。
2. **token 的获取与分发**：`/ws` 信令客户端不在本 crate；调用方需自行用信令把
   `token` 发给对端。`connect()` 两边各调会各拿一个新 token，不会配对。
3. **无自动重连 / 心跳 / token 刷新**：断线后由上层（`sglink-connect` 或调用方）
   重新从 L1 走回落；`RelayConnection` 不内置 keepalive（WS Ping/Pong 由
   tungstenite 自动处理，服务端忽略）。
4. **无 "ready" 帧**：`connect_with_token()` 在 WS 升级完成即返回；第一方在对端
   连入前即可 `send_*`（服务端缓冲）。需要确认对端在线时，用应用层首帧握手
   （如 `Hello` + 应答）或等待对端消息。
5. **大帧不分片**：一帧 `LinkMessage` 必须放进一个 WS Binary 消息（服务端默认
   单消息 64 MiB / 单帧 16 MiB 上限）；上层若需更大媒体块应自行分片/重组。
6. **HTTP 响应仅支持 `Content-Length` / 连接关闭**：未实现 chunked 解析；
   sglink-server（axum `Json`）当前返回 `Content-Length`，如前置代理改写为
   chunked 需扩展 `parse_token_response()`。
7. **连接码握手仅覆盖认证本身**：没有额外的设备公钥/身份绑定，也没有失败限速；
   6 位连接码的离线猜测风险见 `sglink-identity` 文档。服务端对中继内容不感知。
8. **未做真实公网 / nginx TLS 实测**；未与 UI 的 `link_service` 接线（本 crate
   只提供库 API 与测试）。

`RelayToken` / `RelayConnection` 的 `Debug` 输出不包含 token 明文；但
`RelayToken::token`、`RelayConnection::relay_path()` 字段本身是公开的，调用方
不要把它们写进日志或遥测。
