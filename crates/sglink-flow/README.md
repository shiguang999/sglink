<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-flow

> SgLink 端到端连接编排（S3 / WP7f）：把 **`/ws` 信令**、**四级回落引擎**、
> **WebRTC（L2 P2P / L4 TURN）** 与 **自研 TCP 中继（L3）** 串成一次
> `connect_peer(peer_id)` 调用。
> 对应 [连接与端口方案 v7 · 四级回落](../../docs/连接与端口方案-v7-四级回落.md)、
> [实施计划 v8 · §11 WP7f](../../docs/计划-v8-实施计划.md)。许可：AGPL-3.0-or-later。

## 1. 这一版做了什么

| 能力 | API |
|---|---|
| 本地端点：`SignalClient` 连接 `ws://<server>/ws` + `register(device_id)` | `Endpoint::new(server, device_id)` / `Endpoint::from_addr` / `Endpoint::connect() -> FlowClient` |
| 回落配置：四级计划/超时 + L2/L4 的 RTC 参数 + TURN 凭据地址 | `FlowConfig`（`with_connect_config` / `disable_level` / `force_level` / `with_stun_host` / `with_turn_host` / `with_turn_url` / `with_udp_addrs` / `with_l2_rtc` / …） |
| **L1 `LanDirect`** | 未实现（9587/mDNS 未接入）：探针直接返回 `UnimplementedLevel`，引擎继续 L2 |
| **L2 `P2p`（WebRTC）** | `RtcConfig::l2(stun_host)`（`stun:<host>:9585`，策略 `All`，不带 TURN）；SDP/ICE 经 `/ws` `signal` 交换；等 `ChannelOpen` → `Connection::Rtc`（`level() == P2p`） |
| **L3 `TcpRelay`** | 复用 `sglink_link::pair_via_signal`（字典序分角、`relay_token` 经 signal 交换）→ `Connection::Relay(RelayConnection)`；等待 SDP 时暂存的 `relay_token` 优先复用 |
| **L4 `Turn`（WebRTC，Relay 策略）** | `POST /api/turn-credentials` 取临时凭据 → `RtcConfig::l4_url(url, username, password)`（等价于 `RtcConfig::l4`，策略 `Relay`）→ 同一套 SDP 交换（带 `"level":"turn"`）→ `Connection::Rtc`（`level() == Turn`） |
| 统一连接句柄 | `Connection::{Rtc, Relay}`：`send_text` / `send_bytes` / `recv` / `recv_timeout` / `close` / `level` / `transport_label` / `is_closed` / `as_rtc[_mut]` / `as_relay[_mut]` |
| 连接报告 | `FlowClient::last_report() -> Option<&ConnectReport>`；全部失败返回 `FlowError::ConnectFailed(ConnectReport)`（`attempts` / `final_level` / `elapsed_ms`） |
| TURN 凭据 | `TurnCredentials { username, password, urls, ttl, expires_at }`；`FlowClient::last_turn_credentials()` 可观测；`Debug` 对密码打码 |
| 错误模型 | `FlowError`：`Link` / `Rtc` / `Io` / `PeerOffline` / `ConnectFailed(ConnectReport)` / `Protocol` / `UnimplementedLevel` / `TurnCredentials{status,body}` / `TurnResponse` / `ConnectionFailed` / `Timeout` |
| 预检 | `connect_peer` 默认先 `lookup(peer_id)`：离线快速返回 `FlowError::PeerOffline`（可用 `with_preflight_lookup(false)` 关闭） |

**没有引入新的第三方运行时依赖**：新增 dev-dependency `sglink-server`（真实服务端回环测试）、
`tokio` 的 `rt-multi-thread` feature（测试 runtime）以及 `rtc = "=0.21.5"`（mock TURN 夹具的
STUN/TURN 协议类型；与 `sglink-rtc` 锁步、已在 `Cargo.lock` 中）。

## 2. 快速开始

```rust
use sglink_flow::{Endpoint, FlowConfig};

async fn run(addr: std::net::SocketAddr) -> Result<(), sglink_flow::FlowError> {
// 两端各自注册（device_id 不同；字典序决定 SDP 角色）。
let config = FlowConfig::default();
let mut alice = Endpoint::new(addr.to_string(), "alice")
    .with_config(config.clone())
    .connect()
    .await?;
let mut bob = Endpoint::new(addr.to_string(), "bob")
    .with_config(config)
    .connect()
    .await?;

// 两端必须并发调用；默认顺序 L1(失败) → L2 → L3 → L4。
let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
let (mut a, mut b) = (a?, b?);

// a.level() 即最终层级：Level::P2p / Level::TcpRelay / Level::Turn。
assert_eq!(a.transport_label(), a.level().label());
assert_eq!(alice.last_report().unwrap().final_level, Some(a.level()));

// 统一句柄：RTC 与中继语义一致。
a.send_text("hello").await?;
let message = b.recv_timeout(std::time::Duration::from_secs(5)).await?;
a.send_bytes(&[0, 1, 2, 255]).await?;

a.close().await?;
b.close().await?;
alice.close().await?;
bob.close().await?;
let _ = message;
Ok(())
}
```

强制/禁用层级与测试用配置：

```rust
use std::time::Duration;
use sglink_connect::{ConnectConfig, Level};
use sglink_flow::FlowConfig;
use sglink_rtc::RtcConfig;

// 禁用 L2：L1 失败后直接 L3（本机回环测试里 L2 用 RtcConfig::loopback() 跳过 STUN）。
let l3_only = FlowConfig::default().with_connect_config(
    ConnectConfig::new()
        .disable(Level::P2p)
        .with_timeout(Level::TcpRelay, Duration::from_secs(10)),
);

// L2 用回环 RTC（不访问 STUN）；L4 指向 mock TURN 并绑定 127.0.0.1:0。
let l2_loopback = FlowConfig::default().with_l2_rtc(RtcConfig::loopback());
let l4_only = FlowConfig::default()
    .with_connect_config(
        ConnectConfig::new()
            .disable(Level::P2p)
            .disable(Level::TcpRelay)
            .with_timeout(Level::Turn, Duration::from_secs(20)),
    )
    .with_turn_url("turn:127.0.0.1:3478?transport=udp")
    .with_udp_addrs(["127.0.0.1:0"]);
```

## 3. API

### 3.1 `Endpoint`（本地端点）

```rust
pub struct Endpoint { /* server, device_id, FlowConfig */ }

impl Endpoint {
    /// server: "host:port" / "http://host:port" / "ws://host:port"（端口必填，无路径）
    pub fn new(server: impl Into<String>, device_id: impl Into<String>) -> Self;
    pub fn from_addr(addr: SocketAddr, device_id: impl Into<String>) -> Self;
    pub fn with_config(self, config: FlowConfig) -> Self;
    pub fn server(&self) -> &str;
    pub fn device_id(&self) -> &str;
    pub fn config(&self) -> &FlowConfig;

    /// 连接 ws://<server>/ws 并 register(device_id) → 已注册的 FlowClient。
    pub async fn connect(self) -> Result<FlowClient, FlowError>;
}
```

`Endpoint::connect` 用 `SignalClient::new(server)` 校验/规范化 endpoint，再 `open()` +
`register(device_id)`；同时用同一 `host:port` 构造 `RelayClient`（`with_device_id` 仅随
`/api/relay-token` 回显）。`server` 只接受明文 `ws://` / `http://`（TLS 由外部 nginx 终止，
本 crate 沿用 `sglink-link` 的 `wss://` 限制，见 §11）。

### 3.2 `FlowConfig`

| 字段 | 默认 | 说明 |
|---|---|---|
| `connect: ConnectConfig` | 默认（L1 2s → L2 5s → L3 5s → L4 8s） | 传给 `sglink_connect::connect_with` 的计划/超时 |
| `stun_host: Option<String>` | `None` → 信令 endpoint 的 host | L2：`RtcConfig::l2(stun_host)` → `stun:<host>:9585` |
| `turn_host: Option<String>` | `None` → 信令 endpoint 的 host | L4：无主机 URL 时回退 `turn:<host>:9586?transport=udp` |
| `turn_url: Option<String>` | `None` | 覆盖 L4 的 TURN URL（优先于服务端返回的 `urls`） |
| `turn_credentials_url: Option<String>` | `None` → `http://<信令 endpoint>/api/turn-credentials` | TURN 凭据 HTTP 地址 |
| `udp_addrs: Option<Vec<String>>` | `None` → `RtcConfig` 默认 `0.0.0.0:0` | L2/L4 的 RTC 本地 UDP 绑定（测试用 `127.0.0.1:0`） |
| `l2_rtc: Option<RtcConfig>` | `None` | 完整覆盖 L2 的 `RtcConfig`（例如 `RtcConfig::loopback()`，忽略 `stun_host` / `udp_addrs`） |
| `turn_http_timeout: Duration` | 5s | TURN 凭据 HTTP 超时 |
| `preflight_lookup: bool` | `true` | `connect_peer` 前 `lookup` 对端是否在线 |

便捷构造：`FlowConfig::new()`、`with_connect_config`、`force_level`、`disable_level`、
`with_stun_host`、`with_turn_host`、`with_turn_url`、`with_turn_credentials_url`、
`with_udp_addrs`、`with_l2_rtc`、`with_turn_http_timeout`、`with_preflight_lookup`。

**L4 TURN URL 选择**（`ResolvedFlowConfig::turn_url`）：

1. `FlowConfig::turn_url` 若设置，直接使用；
2. 否则用 `/api/turn-credentials` 返回的 `urls` 中第一条**带主机**的 URL
   （例如 `turn:relay.example.com:9586?transport=udp`）；
3. 否则回退 `turn:<turn_host>:9586?transport=udp`（服务端默认
   `turn:9586?transport=udp` 不带主机，因此需要 host 推导）。

`POST /api/turn-credentials` 的请求体：`device_id` 满足服务端 `name` 规则
（1–64 字节 ASCII 字母数字与 `. _ -`）时发 `{"name":"<device_id>"}`，否则发 `{}`。
成功响应解析为 `TurnCredentials`（`username` / `password` / `urls` / `ttl` / `expires_at`）。

### 3.3 `FlowClient`

```rust
pub struct FlowClient { /* 已注册的 SignalClient + RelayClient + 配置 + 最近报告 */ }

impl FlowClient {
    pub async fn connect(endpoint: Endpoint) -> Result<Self, FlowError>; // = endpoint.connect()
    pub fn device_id(&self) -> &str;
    pub fn server(&self) -> &str;                 // 规范化后的 host:port
    pub fn config(&self) -> &FlowConfig;
    pub fn last_report(&self) -> Option<&ConnectReport>;
    pub async fn last_turn_credentials(&self) -> Option<TurnCredentials>;
    pub fn signal_client(&self) -> &tokio::sync::Mutex<SignalClient>; // 高级用法

    pub async fn send_signal(&self, to: &str, data: impl Into<Value>) -> Result<SignalAck, FlowError>;
    pub async fn recv_signal(&self) -> Result<Option<Signal>, FlowError>;
    pub async fn recv_signal_timeout(&self, timeout: Duration) -> Result<Option<Signal>, FlowError>;

    /// 与对端建立连接：L1(未实现) → L2 → L3 → L4，按 FlowConfig::connect 计划回落。
    pub async fn connect_peer(&mut self, peer_id: &str) -> Result<Connection, FlowError>;

    /// 关闭 /ws 信令连接（幂等）；未取走的连接句柄也会关闭。
    pub async fn close(&mut self) -> Result<(), FlowError>;
}
```

`connect_peer` 的保证：

- 两端**并发**调用（`tokio::join!` / 各自 spawn）即可；offerer 由 `device_id` 字典序决定
  （较小者 offer，与 `sglink_link::pair_via_signal` 一致），不需要额外协商。
- 每次调用都会清空上一次残留的 flow backlog 与连接槽，并刷新 `last_report()`。
- 任一级成功即停止；后续层级不尝试。`last_report().attempts` 只含实际尝试过的层级。
- 全部失败 → `FlowError::ConnectFailed(report)`；`FlowError::connect_report()` 可取回报告。
- `peer_id` 为空或等于本机 `device_id` → 本地 `FlowError::Protocol`，不发起网络请求。
- 默认预检：`lookup(peer_id)` 返回 `device_not_found` → `FlowError::PeerOffline(peer_id)`，
  此时 `last_report()` 为 `None`（引擎未运行）。预检本身失败（信令错误/关闭）→
  `FlowError::Link`。

`connect_peer` 内部用 `Arc<Shared>` 把 `SignalClient` / backlog / 连接槽共享给
`sglink_connect` 的 `'static` 探针闭包；`FlowClient` 的方法需串行调用（`connect_peer`
取 `&mut self`；`send_signal` / `recv_signal` 取 `&self`，内部用 `tokio::sync::Mutex`）。

### 3.4 `Connection` / `Message` / `RtcConnection`

```rust
pub enum Message {
    Text(String),
    Bytes(Vec<u8>),
}

pub enum Connection {
    Rtc(RtcConnection),          // L2 P2P 或 L4 TURN（看 level()）
    Relay(RelayConnection),      // L3 /relay
}

impl Connection {
    pub fn level(&self) -> Level;                  // P2p / TcpRelay / Turn
    pub fn transport_label(&self) -> &'static str; // "P2P 直连" / "TCP 中继" / "TURN 中继"
    pub fn is_rtc(&self) -> bool;
    pub fn is_relay(&self) -> bool;
    pub fn is_closed(&self) -> bool;
    pub fn as_rtc(&self) -> Option<&RtcConnection>;
    pub fn as_rtc_mut(&mut self) -> Option<&mut RtcConnection>;
    pub fn as_relay(&self) -> Option<&RelayConnection>;
    pub fn as_relay_mut(&mut self) -> Option<&mut RelayConnection>;

    pub async fn send_text(&mut self, text: &str) -> Result<(), FlowError>;
    pub async fn send_bytes(&mut self, data: &[u8]) -> Result<(), FlowError>;
    /// Ok(None) = 对端关闭 / 连接结束；错误见 FlowError。
    pub async fn recv(&mut self) -> Result<Option<Message>, FlowError>;
    pub async fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<Message>, FlowError>;
    pub async fn close(&mut self) -> Result<(), FlowError>;
}
```

- **RTC（L2 / L4）**：`send_text` / `send_bytes` 直接映射 DataChannel 文本/二进制；
  `recv()` 把 `PeerEvent::Data { binary: false }` 变成 `Message::Text`（非法 UTF-8 →
  `FlowError::Protocol`）、`binary: true` 变成 `Message::Bytes`；跳过 `Connected` /
  `ConnectionState` / `ChannelOpen` 等事件；`ChannelClose` / `Closed` / 流结束 →
  `Ok(None)`；`Failed` → `FlowError::ConnectionFailed`。
- **Relay（L3）**：见 §5 的 1 字节标记；`recv()` 读 `recv_raw()` 后解码。
- `recv_timeout` 是取消安全的（RTC 的 mpsc 与中继的 WebSocket 读取都不会丢已到达消息）。
- `RtcConnection` 暴露 `peer() -> &RtcPeer`（事件流 / 媒体轨 / SDP 调试等高级用法）。
- **关闭与清理**：`close().await` 幂等。`RtcConnection` / 探针内部的 `RtcPeer` 在 `Drop`
  时若尚未关闭会 spawn 一个任务调用 `RtcPeer::close()`（webrtc-rs 的 driver task 只有
  `close()` 才可靠退出）；L2/L4 超时被回落引擎取消时同样会触发清理。显式 `close().await`
  仍是确定性关闭的首选。

### 3.5 `FlowError`

| 变体 | 何时 |
|---|---|
| `Link(LinkError)` | 信令 / 中继 / `pair_via_signal` / relay token HTTP 错误 |
| `Rtc(PeerError)` | `RtcPeer` 创建 / SDP / gathering / DataChannel 错误（L2/L4） |
| `Io(std::io::Error)` | TURN 凭据 HTTP 的 TCP 读写 |
| `PeerOffline(String)` | 预检 `lookup` 返回 `device_not_found` |
| `ConnectFailed(ConnectReport)` | 四级回落全部失败；`Display` 列出每级结果与 detail |
| `Protocol(String)` | 信令缺少 `sdp` / 非法 `peer_id` / 报告与连接层级不一致等 |
| `UnimplementedLevel(Level)` | 当前仅 L1（`LanDirect`） |
| `TurnCredentials { status, body }` | `/api/turn-credentials` 非 200（如 503 `turn_disabled`、429 `rate_limited`） |
| `TurnResponse(String)` | TURN 凭据 HTTP 响应格式 / JSON 非法 |
| `ConnectionFailed(String)` | RTC `Failed` 或通道打开前关闭 |
| `Timeout { operation, elapsed }` | `recv_timeout` / `recv_signal_timeout` / TURN 凭据 HTTP 超时 |

`FlowError::connect_report()` 仅在 `ConnectFailed` 时返回 `Some`。

## 4. 信令协议（`signal.data` JSON）

### 4.1 角色选举

与 `sglink_link::pair_via_signal` 一致：**已注册 `device_id` 字典序较小者**是 offerer
（`create_offer` → 发 `rtc_offer` → 等 `rtc_answer` → `accept_answer`），较大者是
answerer（等 `rtc_offer` → `accept_offer` → 发 `rtc_answer`）。两端同时 `connect_peer`
时角色自动互补，不会出现双方同时 offer 或同时等 offer。

### 4.2 L2 / L4 SDP 交换

| 阶段 | `signal.data` |
|---|---|
| L2 offer | `{"type":"rtc_offer","sdp":"<完整 SDP>"}` |
| L2 answer | `{"type":"rtc_answer","sdp":"<完整 SDP>"}` |
| L4 offer | `{"type":"rtc_offer","sdp":"<完整 SDP>","level":"turn"}` |
| L4 answer | `{"type":"rtc_answer","sdp":"<完整 SDP>","level":"turn"}` |

- **L2 的 JSON 只有 `type` + `sdp` 两个字段**，与任务约定完全一致。
- L4 复用同一对 `type`，额外带 `"level":"turn"`：这样 L2 失败后 L4 的 SDP 不会被仍在等
  L2 信令的一端误收（反之亦然）。等待谓词：L2 只匹配**没有 `level`** 的 `rtc_*`；L4 只匹配
  `level == "turn"` 的 `rtc_*`。
- SDP 是**非 trickle** 的完整 SDP（`RtcPeer::create_offer` / `accept_offer` 等 ICE
  gathering `Complete` 后才返回，候选已包含在 SDP 里）。
- 等 `ChannelOpen`（或 `is_channel_open()`）后才返回连接；`Failed` / `Closed` / 流结束都算
  该级失败。超时由 `sglink_connect` 的该级超时包住探针 future 实现。
- `signal.data` 的其它类型（例如 L3 的 `relay_token`、应用自定义 signal）不匹配 RTC 谓词，
  会被暂存而不是丢弃（见 §4.4）。

### 4.3 L3 relay token

- 复用 `sglink_link::pair_via_signal(&mut signal, &relay, peer_id)`：字典序较小者
  `POST /api/relay-token` → 发 `RelayTokenOffer`（`{"type":"relay_token",...}`）→
  `connect_with_token`；较大者等 `relay_token` → `connect_with_token`。
- **暂存复用**：若在 L2/L4 等待 SDP 期间已经收到对端的 `relay_token`（例如 offerer 的 L2
  快速失败先进入 L3），它会被暂存进 flow backlog。进入 L3 时先查 backlog：有就直接
  `relay.connect_with_token(token)`，不再等第二次；没有才调 `pair_via_signal`。
  这样 L2→L3 回落时不会因为信令被提前消费而互相等死。

### 4.4 等待期间的 backlog 与回落

`Shared::wait_for_signal(predicate)` 从 flow backlog 与 `SignalClient::recv_signal()` 读取
信令，把不匹配当前谓词的信令按到达顺序放回 flow backlog（不丢）。因此：

- L2/L4 等 SDP 时先到的 `relay_token` 会留给 L3；
- L2 的残留 `rtc_answer` 在 L4 等 `rtc_answer` 时因 `level` 不匹配而被忽略并暂存；
- 每次 `connect_peer` 开头清空 flow backlog（上次尝试的残留不会进入本次）；
- `SignalClient` 自己的内部 backlog（`accept_relay_token` 跳过的非 offer 信令）仍由
  `sglink-link` 管理；`FlowClient::recv_signal()` 会先返回 flow backlog，再返回
  `SignalClient` 的 backlog。

### 4.5 L4 的 TURN 凭据

- 地址：`FlowConfig::turn_credentials_url` 或 `http://<信令 endpoint>/api/turn-credentials`。
- 请求：`POST` + `Content-Type: application/json` + `Connection: close`；手写 HTTP/1.1
  over `tokio::net::TcpStream`（不引入 `reqwest` / `hyper`），响应支持 `Content-Length`、
  `Transfer-Encoding: chunked` 与连接关闭。
- 非 200 → `FlowError::TurnCredentials { status, body }`（探针 detail 会带 HTTP 状态与
  `turn_disabled` 等错误码）；200 但 JSON 非法 → `TurnResponse`。
- 成功凭据：`RtcConfig::l4_url(resolved_url, username, password)` + `Relay` 策略 +
  `FlowConfig::udp_addrs`（若设置）。
- 凭据按 L4 尝试获取，不缓存/不预取；失败时不会提前发 TURN 凭据（符合 v7「L4 才发凭据」）。

## 5. 中继帧 framing（`Connection::Relay`）

`/relay` 是透明二进制 WebSocket 管道（`sglink-link` 用 `LinkMessage::to_frame()` 或裸
`send_raw`）。为了让统一句柄在 L3 上也能区分文本/二进制，`Connection::Relay` 的
`send_text` / `send_bytes` 在原始帧前加 1 字节标记：

| 标记 | 含义 |
|---|---|
| `0x01`（`RELAY_TEXT_TAG`） | 后接 UTF-8 文本 |
| `0x02`（`RELAY_BYTES_TAG`） | 后接任意二进制 |
| 其它首字节 / 空帧 | `recv()` 原样作为 `Message::Bytes` 交付（与裸 `send_raw` 对端的最小互通） |

- 首字节为 `0x01` 但后续不是合法 UTF-8 → `FlowError::Protocol`。
- 需要直接收发 `LinkMessage`（Media/Input/Chat/…）时用 `Connection::as_relay_mut()`；
  **不要混用**两种 framing（裸 `LinkMessage` 帧首字节是 ULEB128 长度，可能被误判为标记）。
- RTC 侧没有这层标记：直接映射 DataChannel 的文本/二进制。

## 6. 四级回落行为与报告

| 级 | 探针实现 | 成功结果 |
|---|---|---|
| L1 `LanDirect` | 未实现：`Err(UnimplementedLevel)` | — |
| L2 `P2p` | `RtcConfig::l2(stun_host)`（或 `l2_rtc` 覆盖）→ SDP 交换 → `ChannelOpen` | `Connection::Rtc`，`level() == P2p` |
| L3 `TcpRelay` | 复用暂存 `relay_token` 或 `pair_via_signal` → `/relay` 配对 | `Connection::Relay` |
| L4 `Turn` | `/api/turn-credentials` → `RtcConfig::l4_url`（`Relay`）→ SDP 交换（`level:"turn"`）→ `ChannelOpen` | `Connection::Rtc`，`level() == Turn` |

- 计划/超时/禁用/强制全部由 `sglink_connect::ConnectConfig` 决定（`connect_with` +
  `Probe` 闭包）。`ConnectConfig::force(level)` 只尝试该级（不回落）；`disable(level)`
  在顺序回落中跳过该级。
- 每次尝试都从计划首级开始；成功即停。超时由引擎取消探针 future（`RtcPeer` 由
  `PeerGuard` / `RtcConnection::Drop` 清理）。
- 报告：`FlowClient::last_report()`；`ConnectReport` 的 `attempts[].detail` 是各探针的
  错误字符串（例如 `level `局域网直连` is not implemented yet`、L4 的
  `turn credentials request returned HTTP 503: {...}`）。
- 全部失败：`FlowError::ConnectFailed(report)`，`Display` 形如
  `connection failed at every level: L1 局域网直连=失败 (...); L2 P2P 直连=超时 (...); ...`。

## 7. 测试

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home

cargo test -p sglink-flow
cargo clippy -p sglink-flow --all-targets -- -D warnings
cargo fmt -p sglink-flow -- --check
```

最近一次结果：**27 unit + 7 e2e + 2 L4(mock TURN) + 2 doctest = 38 passed, 0 failed**
（`cargo test -p sglink-flow`；e2e 约 0.65s、L4 约 2.1s）。clippy / fmt 干净。

### 7.1 单元测试（`src/**`，27 个）

- `config`：authority → host 提取（含 `[::1]`）、TURN URL 是否带主机、默认 host / 凭据地址
  推导、`stun_host` / `turn_host` / `turn_url` / `turn_credentials_url` 覆盖、默认 L2 配置
  （`stun:<host>:9585` + 策略 `All` + 无 TURN 凭据）与 `l2_rtc` 覆盖、L4 配置（`Relay` +
  临时凭据 + URL 选择）、`turn_request_body` name 校验、`Endpoint` builder。
- `connection`：中继 `0x01` / `0x02` 标记往返（含空 payload）、未知标记 / 空帧按原始
  `Bytes`、非法 UTF-8 文本 → `Protocol`、层级中文文案。
- `flow`：L2 payload 恰为 `type`+`sdp`；L4 payload 带 `level:"turn"`；RTC 信令谓词
  （peer / type / level）；无关信令不匹配；`sdp` 字段校验。
- `http`：URL 解析（拒绝 `https://`、缺主机）、`Content-Length` / 503 / chunked 响应、
  畸形输入、`TurnCredentials` 反序列化、`Debug` 密码打码。
- `error`：`ConnectFailed` 的 Display 汇总、空报告、`connect_report()`。

### 7.2 端到端（`tests/e2e.rs`，7 个；真实 `sglink-server`）

夹具：`RunningServer::start_with(ServerConfig { role: Role::Signal, bind_signal: 127.0.0.1:0, ..Default::default() }, ServerOptions { db_path: ":memory:", ..Default::default() })`
→ `signal_addr()` 随机端口；不读 `SGLINK_*` 环境变量、不落盘。两端各注册一个
`FlowClient` 后 `tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"))`。

| 测试 | 覆盖 |
|---|---|
| `l2_p2p_connects_and_exchanges_text_and_bytes` | L1 失败 → L2 WebRTC（`RtcConfig::loopback()` 覆盖，同一套 SDP 交换/DataChannel）→ 双向文本 + 二进制；`Connection::Rtc`、`level == P2p`、`transport_label == "P2P 直连"`；报告 `attempts = [L1 Failed, L2 Succeeded]`、`final_level = P2p`、`to_json()` |
| `l3_tcp_relay_when_l2_disabled` | 禁用 L2 → L1 失败 → L3 `pair_via_signal` → `/relay`；双向文本 + 二进制；对端 close 后 `recv_timeout` 返回 `Ok(None)`；报告无 L2 记录 |
| `l2_failure_on_answerer_falls_back_to_l3` | answerer 的 L2 指向不可达 STUN（`192.0.2.1`），gathering 在 500ms 预算内未完成 → L2 超时 → 两端自动回落 L3；报告含 L2 TimedOut + L3 Succeeded |
| `l2_failure_on_offerer_stashes_relay_token_for_l3` | offerer 的 L2 因非法 UDP 绑定立即失败 → 先进入 L3 发 `relay_token`；answerer 还在 L2 等 `rtc_offer`，把它暂存；answerer L2 超时后从 backlog 复用该 token → 两端 L3 成功（覆盖 §4.3 暂存路径） |
| `flow_clients_can_connect_again_after_closing_a_relay_connection` | 同一对 `FlowClient` 关闭 L3 连接后再次 `connect_peer`：信令连接保持、backlog/槽清空、报告刷新、消息可收发 |
| `connecting_to_an_offline_peer_fails_fast` | 预检 `lookup` → `FlowError::PeerOffline`（< 2s）、`last_report()` 为 `None` |
| `invalid_peer_ids_are_rejected_locally` | 空 `peer_id` / 自身 `device_id` → 本地 `FlowError::Protocol`，不发网络请求、`last_report()` 为 `None` |

### 7.3 L4（`tests/l4_mock_turn.rs` + `tests/support/mock_turn.rs`，2 个）

夹具：`tests/support/mock_turn.rs` 是仓库内最小 TURN UDP relay（Allocate / Refresh /
CreatePermission / ChannelBind / Send / Data / ChannelData 转发；不校验请求签名）。
与 `crates/sglink-rtc/tests/mock_turn.rs` 同源（同一仓库 AGPL；交互思路参考 webrtc-rs
自带测试，MIT/Apache-2.0，Copyright webrtc-rs contributors），按 flow 需要改为**按请求
username 动态派生密码**（`sglink_server::turn_password(secret, username)`），从而直接
消费 `/api/turn-credentials` 签发的临时凭据。L4 测试起两个夹具（offerer / answerer 各一，
各自作为自己的 TURN server），因为该最小夹具只服务一个 TURN 客户端。

| 测试 | 覆盖 |
|---|---|
| `l4_turn_forced_relay_through_mock_turn` | 服务端 `turn_secret` 已配置；两端禁用 L2/L3 → L4；各自 `POST /api/turn-credentials`（凭据 username `<expires>:<device_id>`、password 与 `turn_password` 一致）→ `RtcConfig::l4_url(mock_url, user, pass)`（`Relay` 策略）→ SDP（`level:"turn"`）→ 两个 mock TURN 转发 → DataChannel 双向文本/二进制；报告 `[L1 Failed, L4 Succeeded]`、`level == Turn`、`transport_label == "TURN 中继"` |
| `l4_reports_turn_disabled_when_server_has_no_secret` | 服务端未配置 `turn_secret` → L4 凭据请求 503 `turn_disabled` → 两端 `FlowError::ConnectFailed`，报告 L4 Failed 且 detail 含 `503` + `turn_disabled` |

### 7.4 测试说明

- **L2 本机测试用 `RtcConfig::loopback()` 覆盖**：本机没有 9585/UDP STUN 服务，
  默认 `RtcConfig::l2("127.0.0.1")` 的 STUN 无法响应。默认 L2 配置构造（`stun:<host>:9585`、
  策略 `All`、无 TURN 凭据）由 `config` 单测覆盖；`RtcConfig::loopback()` 与 `l2` 使用同一套
  `RtcPeer` offer/answer + DataChannel 路径。生产/真实 STUN 的 L2 见 §11「未验证」。
- **L4 用 mock TURN 验证**：覆盖凭据获取、`Relay` 策略、SDP `level` 隔离与 DataChannel；
  **真实 coturn 9586/UDP（multiplex-peer 补丁）未验证**。
- 回落测试的 L2 失败用「不可达 STUN / 非法 UDP 绑定」确定性触发，不依赖 sleep 竞态；
  测试实际耗时远小于默认超时（e2e 约 0.65s）。
- 全部测试不读 `SGLINK_*` 环境变量；`ServerOptions { db_path: ":memory:" }` 不落盘。

## 8. 设计 / 实现要点

- **复用 `sglink_connect` 的回落引擎**：`connect_with(&probe, &config)`；探针闭包捕获
  `Arc<Shared>`（`SignalClient` / backlog / 连接槽）、`RelayClient` 与解析后的配置，
  满足 `Probe: Sync` + future `Send + 'static`。每级成功时把 `Connection` 放入槽，引擎
  停止后由 `connect_peer` 取走并核对 `level()` 与 `report.final_level` 一致。
- **角色选举**与 `pair_via_signal` 完全一致（`device_id` 字典序）；L2/L4 使用同一比较。
- **L2/L4 信号隔离**：L4 带 `level:"turn"`，L2 不带；避免回落过程中 L4 SDP 被 L2 等待者
  误收。L3 的 `relay_token` 是第三种 `type`，天然隔离。
- **不丢信令**：flow 级 backlog + `wait_for_signal`；L3 进入时先复用暂存 token。
- **L4 才取 TURN 凭据**（符合 v7）：L2 的 `RtcConfig::l2` 不含 TURN 用户名/凭据；
  `Relay` 策略只在 L4 的 `RtcConfig::l4_url` 使用。
- **清理**：`PeerGuard`（探针内）/ `RtcConnection::Drop`（成功后）在未显式关闭时 spawn
  `RtcPeer::close()`；`FlowClient::close` 关闭信令。
- **安全**：`TurnCredentials` 的 `Debug` 对 `password` 打码；`RelayConnection` 的 `Debug`
  由 `sglink-link` 对 token 打码。凭据字段本身公开（要交给 `RtcConfig`），不要写日志。
- **错误上下文**：每级探针的错误字符串进入 `AttemptRecord.detail`；`ConnectFailed` 的
  `Display` 汇总每级结果，便于 UI/日志直接展示。

## 9. 文件结构

```text
crates/sglink-flow/
├── Cargo.toml
├── README.md
├── src/
│   ├── lib.rs        # crate 文档 + re-export
│   ├── config.rs     # FlowConfig / ResolvedFlowConfig / Endpoint / host 与 TURN URL 解析
│   ├── connection.rs # Connection / RtcConnection / Message / 中继帧标记与编解码
│   ├── error.rs      # FlowError + ConnectReport 汇总
│   ├── flow.rs       # FlowClient / Shared / 探针（L2、L3、L4）/ 信令谓词与 backlog
│   └── http.rs       # 手写 HTTP POST + TurnCredentials + chunked 解析
└── tests/
    ├── e2e.rs               # 真实 sglink-server 回环：L2 / L3 / L2→L3 回落 / 重连 / 预检 / 非法 peer_id（7）
    ├── l4_mock_turn.rs      # L4 mock TURN 端到端 + TURN 未配置（2）
    └── support/
        ├── mod.rs
        └── mock_turn.rs     # 最小 TURN UDP relay 夹具（按 username 派生密码）
```

## 10. 依赖与许可

- 许可：**AGPL-3.0-or-later**（与仓库一致；所有源文件首行带 SPDX 头）。
- 运行时依赖（crate 内部）：`sglink-connect`、`sglink-link`、`sglink-rtc`、
  `serde` / `serde_json`、`thiserror`、`tokio`（`net` / `rt` / `macros` / `time` / `sync` /
  `io-util`）。**没有引入新的第三方运行时 crate**。
- dev-dependencies：`sglink-server`（端到端测试）、`tokio` 的 `rt-multi-thread`、
  `rtc = "=0.21.5"`（mock TURN 夹具的 STUN/TURN 协议类型；与 `sglink-rtc` 同版本，
  已在 `Cargo.lock` 中）。`Cargo.lock` 因新增 `sglink-flow` 包条目而更新（自动生成）。
- mock TURN 夹具与 `crates/sglink-rtc/tests/mock_turn.rs` 同源（同仓库 AGPL）；其交互
  思路参考 webrtc-rs 0.21.5 自带测试（MIT/Apache-2.0，Copyright webrtc-rs contributors）。
  若需在 `third_party/ATTRIBUTION.md` 登记，由仓库维护者补充（本任务写入范围不含该文件）。

## 11. 遗留 / 未验证

1. **L1 未实现**：`LanDirect`（9587/TCP+UDP / mDNS / 手工 IP）探针直接返回
   `UnimplementedLevel`；v7 的 L1 仍待接入。
2. **真实 STUN / coturn 未验证**：默认 L2 使用 `RtcConfig::l2(host)`（`stun:<host>:9585`），
   L4 使用 `/api/turn-credentials` + `RtcConfig::l4_url`（`Relay` 策略）。本仓库测试用
   `RtcConfig::loopback()`（L2）与 mock TURN（L4）验证编排与数据收发；**未连真实 coturn
   9586/UDP（multiplex-peer 补丁）、未做跨机 NAT 打洞**。真实环境需部署 STUN（9585/UDP）
   与 coturn（9586/UDP）后实测。
3. **仅明文 `ws://` / `http://`**：沿用 `sglink-link`，不支持 `wss://` / `https://`
   （`turn_credentials_url` 也只能是 `http://`）。公网部署需在 nginx 终止 TLS 或后续给
   `sglink-link` / 本 crate 增加 TLS 客户端。
4. **无自动重连 / 无会话 id**：一次 `connect_peer` 只做一轮回落；断线后由调用方再次
   `connect_peer`。一次**成功**连接后重连是干净的（已有测试）；但若上一次尝试**失败**并
   残留 `rtc_offer` / `rtc_answer`（协议未带 session id），下一次尝试可能先读到残留信令
   （answerer 可能接受残留 offer 并超时，随后回落 L3/L4；L4 有 `level` 隔离）。需要严格
   隔离时请为每次尝试新建 `FlowClient`。
5. **L4 凭据不缓存 / 不预取**：每次进入 L4 都 `POST /api/turn-credentials`（受服务端
   30 次/分钟/IP 限速约束）；没有 TURN 凭据刷新循环（单次连接期间凭据 TTL 默认 600s）。
6. **单 `FlowClient` 串行**：`connect_peer` 取 `&mut self`，一次只跑一轮回落；同一
   `FlowClient` 并发 `connect_peer` 不同对端不支持（需要多个客户端或多个 `Endpoint`）。
   同一 `FlowClient` 可顺序重连（已有测试）。
7. **中继 framing 是 flow 私有约定**：`Connection::Relay` 的 `send_text` / `send_bytes`
   带 `0x01` / `0x02` 标记；与直接 `LinkMessage` / `send_raw` 对端互通需使用
   `as_relay_mut()` 并自行保持 framing 一致（见 §5）。
8. **仅 DataChannel**：`RtcConfig` 未开启媒体（`data_channel_only = true`）；媒体轨
   （`sglink-media` ↔ `sglink-rtc`）不在本 crate 范围。
9. **TURN URL 推断**：服务端默认 `urls: ["turn:9586?transport=udp"]` 不含主机，客户端
   用信令 endpoint 的 host 拼 `turn:<host>:9586?transport=udp`；若 TURN 与信令不在同一
   主机/端口，请用 `FlowConfig::with_turn_url` 或服务端返回带主机的 URL（`SGLINK_TURN_URLS`）。
10. **`preflight_lookup` 的竞态**：默认先 `lookup` 再建连；若对端恰在此刻注册，会得到
    `PeerOffline`，由调用方重试。关闭预检（`with_preflight_lookup(false)`）则 acceptor 在
    对端离线时会等满各级超时。
11. **未与 UI / `link_service` 接线**：本 crate 只提供库 API 与端到端测试；UI 连接流程
    接入四级引擎 / 新信令仍待后续工作。
12. **无指标/日志**：没有 tracing 埋点；报告可通过 `last_report()` 序列化为 JSON 供上层
    记录。`SignalClient` / `RelayClient` 的心跳、自动重连等限制沿用 `sglink-link` README。
