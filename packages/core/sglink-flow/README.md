<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-flow

> SgLink 端到端连接编排（S3 / WP7f，S6 / WP7m 补被动接收）：把 **`/ws` 信令**、
> **四级回落引擎**、**WebRTC（L2 P2P / L4 TURN）** 与 **自研 TCP 中继（L3）** 串成
> `connect_peer(peer_id)`（对等主动发起）、`connect_peer_as_offerer(peer_id)`（强制
> offerer）与 `accept_incoming(timeout)`（被动接收）三种调用方式。
> **TLS（WP7r）**：`Endpoint::new("wss://host:port", ...)` / `"https://host:port"` 走
> `wss://` 信令与中继、`https://` TURN 凭据；系统 roots + 可选
> `SGLINK_TLS_EXTRA_CA` / `FlowConfig::with_tls_extra_ca` 私有 CA。
> **L3 原生帧（WP19k）**：默认把 L3 中继从旧 WS `/relay?token=` 迁到 **9585/TCP
> 同端口的 mxpyrd 原生帧**（`Connection::Mxpyrd`，`sglink-relay` 的 `register_host` /
> `connect_viewer` / `accept_session` 客户端助手）；旧 WS 保留为 `auto` 的回退与
> `legacy` 强制路径（`Connection::Relay`）。
> 对应 [连接与端口方案 v7 · 四级回落](../../../docs/deploy/连接与端口方案-v7-四级回落.md)、
> [实施计划 v8 · §11 WP7f / §17 WP7m](../../../docs/ai/计划-v8-实施计划.md)。许可：AGPL-3.0-or-later。

## 1. 这一版做了什么

| 能力 | API |
|---|---|
| 本地端点：`SignalClient` 连接 `ws://<server>/ws`（TLS 时 `wss://`）+ `register(device_id)` | `Endpoint::new(server, device_id)` / `Endpoint::from_addr` / `Endpoint::connect() -> FlowClient` |
| 回落配置：四级计划/超时 + L2/L4 的 RTC 参数 + TURN 凭据地址 + TLS 额外 CA | `FlowConfig`（`with_connect_config` / `disable_level` / `force_level` / `with_stun_host` / `with_turn_host` / `with_turn_url` / `with_udp_addrs` / `with_l2_rtc` / `with_tls_extra_ca` / …） |
| **TLS（WP7r）** | `Endpoint::new("wss://host:port", ...)` 或 `"https://host:port"`：信令 `wss://`、中继 `wss://`、TURN 凭据 `https://`；系统 roots + `SGLINK_TLS_EXTRA_CA`（PEM）或 `FlowConfig::with_tls_extra_ca(path)`；`FlowClient::server()` 返回归一化 endpoint（TLS 为 `wss://host:port`） |
| **L1 `LanDirect`（9587/TCP，S9 / WP7s / 信令候选交换）** | 两种模式：① `FlowConfig::with_lan_target(addr)` + `with_lan_code(code)` → 直接 `lan_connect`（6 位连接码握手，`Connection::Lan`）；② 默认经 `/ws` 信令候选交换：L1 探针发 `lan_candidate_request` → 对端（`accept_incoming` 或并发 `connect_peer`）回 `lan_candidate`（本机 LAN IPv4 列表 + 监听端口）→ 控制端对所有候选并行 `lan_connect`，先成功者胜；被控端由独立 `LanListener` 接受（flow 不监听 9587）。另有 `LanListener` 被控端监听（`accept()`，错码继续等）与 `lan_local_ipv4_addresses()`（getifaddrs 枚举 + 过滤） |
| **L2 `P2p`（WebRTC）** | `RtcConfig::l2(stun_host)`（`stun:<host>:9585`，策略 `All`，不带 TURN）；SDP/ICE 经 `/ws` `signal` 交换；等 `ChannelOpen` → `Connection::Rtc`（`level() == P2p`） |
| **L3 `TcpRelay`（mxpyrd 原生帧 + legacy 回退，WP19k）** | 两端从信令 `relay_token` 得到同一随机 token → 房间键 `sha256("mxpyrd-room-v1\0" + "sglink" + "\0" + token)`。offerer（控制端）= **viewer**：`connect_viewer` → `paired` → 发 `RELAY` → 收 `RELAY_ACK` → 裸字节管道；answerer（被控端）= **host**：`register_host` → `incoming` → `accept_session` → 收 `RELAY` → 回 `RELAY_ACK` → 管道。成功即 `Connection::Mxpyrd`；auto 先试 mxpyrd，失败记录原因后回退旧 WS `/relay?token=`（`Connection::Relay`） |
| **L4 `Turn`（WebRTC，Relay 策略）** | `POST /api/turn-credentials` 取临时凭据 → `RtcConfig::l4_url(url, username, password)`（等价于 `RtcConfig::l4`，策略 `Relay`）→ 同一套 SDP 交换（带 `"level":"turn"`）→ `Connection::Rtc`（`level() == Turn`） |
| 统一连接句柄 | `Connection::{Rtc, Relay, Mxpyrd, Lan}`：`send_text` / `send_bytes` / `recv` / `recv_timeout` / `close` / `level` / `transport_label` / `is_closed` / `is_relay` / `is_mxpyrd` / `as_rtc[_mut]` / `as_relay[_mut]` / `as_mxpyrd[_mut]` |
| 连接报告 | `FlowClient::last_report() -> Option<&ConnectReport>`；全部失败返回 `FlowError::ConnectFailed(ConnectReport)`（`attempts` / `final_level` / `elapsed_ms`） |
| **L3 协议选择 / 回退可观测** | `FlowConfig::with_relay_proto(RelayProto)`（`Auto` 默认 / `Mxpyrd` 强制 / `Legacy` 强制；`None` 时读 `SGLINK_RELAY_PROTO`）；`FlowClient::last_relay_fallback()` 给出最近一次 auto 回退时 mxpyrd 的失败原因 |
| **被动接收入站（被控端，S6 / WP7m）** | `FlowClient::accept_incoming(timeout)`：等待任意 peer 的 L2/L4 `rtc_offer` 或 L3 `relay_token` → 强制以 **answerer** 建连 → `IncomingConnection { peer_id, connection }`；超时 `Ok(None)`；无关 / 计划外信令忽略并缓存 |
| **强制 offerer（控制端连被控端，S6 / WP7m）** | `FlowClient::connect_peer_as_offerer(peer_id)`：与 `connect_peer` 同计划/预检/报告，但强制 offerer（L2/L4 `rtc_offer`、L3 发 `relay_token` 并作为 mxpyrd viewer），不按 `device_id` 字典序选举；与 `accept_incoming` 配对时被控端 id 大小无关 |
| TURN 凭据 | `TurnCredentials { username, password, urls, ttl, expires_at }`；`FlowClient::last_turn_credentials()` 可观测；`Debug` 对密码打码 |
| 错误模型 | `FlowError`：`Link` / `Rtc` / `Io` / `Tls` / `PeerOffline` / `ConnectFailed(ConnectReport)` / `Protocol` / `UnimplementedLevel` / `TurnCredentials{status,body}` / `TurnResponse` / `ConnectionFailed` / `Timeout` |
| 预检 | `connect_peer` 默认先 `lookup(peer_id)`：离线快速返回 `FlowError::PeerOffline`（可用 `with_preflight_lookup(false)` 关闭） |


### L1 局域网直连（9587/TCP，S9 / WP7s）

- **被控端**：`LanListener::bind("0.0.0.0:9587", code, device_id, name).await` →
  `accept().await` → `LanAccept { peer_id, peer_name, connection }`（`Connection::Lan`）。
  `accept` 在一次握手失败（错码等）后继续等下一个；可顺序多次 `accept`。
- **控制端**：`lan_connect(target, code, device_id, name).await` → `Connection::Lan`。
- **帧格式**（握手后）：`tag(1) || len(u32 BE) || payload`；`0x01` = UTF-8 文本，
  `0x02` = 二进制（`sglink-stream` 的 `LinkMessage` 帧作为二进制负载）。TCP 流无消息
  边界，所以比 L3 relay 的 `tag||bytes` 多了 4 字节长度。
- **握手**：复用 `sglink-interconnect` 的 `Link::handshake_with_code` /
  `handshake_responder_with_code`（6 位连接码、BLAKE3 challenge-response、防重放）。
- **回落**：`connect_peer` / `connect_peer_as_offerer` 的 L1 探针先试局域网直连；成功即停
  （report `final_level=LanDirect`），失败/超时自动回落 L2→L3→L4。整级预算为
  `ConnectConfig::timeout_for(Level::LanDirect)`（默认 **2s**）。

#### 自动候选交换（默认；无需配置 `lan_target`）

可用于「ID 连接」：控制端只知道对端 device_id 和 6 位连接码，二者都在同一局域网时
L1 直接成功，不再必然落到 L3 TCP 中继。

1. **请求**：L1 探针用 `/ws` 信令向对端发
   `{"type":"lan_candidate_request"}`（任意 JSON `signal.data`，服务器原样转发）。
2. **应答**：对端在 `accept_incoming` 的信令读取循环里识别该类型（也支持并发
   `connect_peer` 的对端在 L1 等待中识别），**后台**回一条：
   ```json
   {"type":"lan_candidate","device_id":"bob","ips":["192.168.1.20","10.0.0.8"],"port":9587}
   ```
   - `ips`：本机 LAN IPv4 列表（`lan_local_ipv4_addresses()`：`getifaddrs(3)` 枚举 UP 且
     非 loopback 的 `AF_INET`；过滤 loopback / link-local(169.254/16) / 未指定 / 广播 /
     组播；去重；私网 10/8、172.16/12、192.168/16 优先，其余其后，组内按数值升序）。
     可用 `FlowConfig::with_lan_candidate_ips([...])` 覆盖（测试 / 手动选网卡；**不过滤**
     loopback，仅去重，便于本机回环测试）。
   - `port`：对端 `LanListener` 监听端口；来自 `FlowConfig::lan_listen_port`（默认
     `DEFAULT_LAN_PORT` = 9587，可用 `with_lan_listen_port(port)` 修改，须与 UI 实际 bind
     的端口一致）。
   - `device_id`：可选；存在时必须与信令 `from` 一致，否则控制端忽略该条。
   - 回复是 `tokio::spawn` 的后台发送，不阻塞 `accept_incoming` 的候选读取（每次读只持
     `Shared::signal` 锁 `SIGNAL_READ_SLICE` = 20ms）。
3. **拨号**：控制端收齐候选后，对每个 `ip:port` **并行** `lan_connect`（6 位连接码握手）；
   **先成功者胜**，其余取消。成功回来的连接要核对握手 `Hello` 的 device_id 等于目标
   `peer_id`（同一端口上的其它设备视为失败）。候选为空/全部不可达/候选交换把 2s 预算
   耗尽 → L1 失败，照常回落 L2。
4. **数据连接由谁接受**：被控端的 `LanListener`（UI 的 `spawn_lan_listener`，独立循环，
   监听 `0.0.0.0:9587`）接受该连接并交给 `HostSession`。**flow 自身不监听 9587**，
   `accept_incoming` 收到 `lan_candidate_request` 只回候选、不返回连接（L1 不在
   `IncomingConnection` 里；`accept_incoming` 的候选仍是 L2/L3/L4）。
5. **连接码**：`lan_connect` 用单个 6 位码：`FlowConfig::lan_code` 优先，否则
   `FlowConfig::connection_code`（归一化）。`extra_connection_codes`（临时码）只参与
   L2/L3/L4 建连后的认证，**不参与 L1 握手**。
6. **兼容性**：新信令只是普通 `signal.data` JSON。旧版对端收到 `lan_candidate_request` /
   `lan_candidate` 时 `classify_incoming` 不识别 → 视为无关信令**忽略并缓存进 flow
   backlog**（不误接、不报错，可用 `recv_signal()` 取回）；不回复候选 → 新版控制端 L1
   等满 2s 超时后回落 L2，与改造前行为一致。旧版控制端不会发请求，新版被控端也不会
   主动发候选 → 旧控制端 + 新被控端走 L2 及以下。**旧控制端不会承受额外的 2s 等待**
   （旧版 L1 探针直接 `UnimplementedLevel` 失败）。

手动指定目标仍可用（跳过信令候选交换，也跳过 `lookup` 预检）：
`FlowConfig::default().with_lan_target("192.168.1.20:9587").with_lan_code("ABC234")`。
只设置 `with_connection_code` 时也会回退作 L1 握手码（含 `lan_target` 路径）。

- **限制**：mDNS/UDP 多播发现未做（候选来自信令，不依赖发现）；VPN/TUN 等虚拟接口的
  私网地址也可能被枚举进候选，控制端并行拨号，不可达候选由 TCP 失败或 2s 预算兜底；
  未做端口转发 / NAT 穿透。被控端 UI 修改监听端口 / 多网卡选择时，需同时把新的端口传入
  `FlowConfig::with_lan_listen_port`（与 `LanListener::bind` 同值）。**对等双端
  `connect_peer` 时两端都会拨号对端候选**：若只有一端运行 `LanListener`，只有那端会
  L1 成功，另一端会继续回落（它的 L2 请求已无人应答而失败）；对等模式建议两端都开
  `LanListener`，或采用「控制端 `connect_peer_as_offerer` + 被控端 `accept_incoming`」。

**没有引入新的第三方运行时依赖**：TLS 复用 `sglink-link` 的 `rustls` / `tokio-rustls`
实现（`sglink_link::tls`）。dev-dependency 新增 `rcgen`（自签 CA / 服务器证书）、
`rustls` / `tokio-rustls`（TLS HTTP 测试服务器）与 `tempfile`（CA PEM 临时文件）；
另有 `sglink-server`（真实服务端回环测试）、`tokio` 的 `rt-multi-thread` feature
（测试 runtime）以及 `rtc = "=0.21.5"`（mock TURN 夹具的 STUN/TURN 协议类型；
与 `sglink-rtc` 锁步、已在 `Cargo.lock` 中）。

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

// 两端必须并发调用；默认顺序 L1(信令候选交换 → 并行 lan_connect) → L2 → L3 → L4。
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

被动接收（被控端，S6 / WP7m）：控制端照常 `connect_peer`，被控端注册后
`accept_incoming` 等待入站请求。

```rust
use std::time::Duration;
use sglink_flow::{Endpoint, FlowConfig};

async fn run(addr: std::net::SocketAddr) -> Result<(), sglink_flow::FlowError> {
    // 被控端：注册后等待入站连接（与 alice.connect_peer("bob") 并发）。
    let mut bob = Endpoint::new(addr.to_string(), "bob")
        .with_config(FlowConfig::default())
        .connect()
        .await?;
    match bob.accept_incoming(Duration::from_secs(30)).await? {
        Some(incoming) => {
            let peer = incoming.peer_id;        // 发起方 device_id（如 "alice"）
            let mut conn = incoming.connection; // 已建立：L2 P2p / L3 TcpRelay / L4 Turn
            assert_eq!(peer, "alice");
            let _ = conn.recv_timeout(Duration::from_secs(5)).await?;
            conn.close().await?;
        }
        None => { /* 30s 内没有入站请求：继续循环 */ }
    }
    bob.close().await?;
    Ok(())
}
```

> **角色 / 适用场景**：对等双端并发用 `connect_peer`（双方都调用，按 `device_id`
> 字典序自动分工，较小者 offer）；控制端主动连被控端用
> `connect_peer_as_offerer("bob")` + `bob.accept_incoming(...)`——控制端强制 offerer，
> 与被控端 `device_id` 大小无关。若控制端仍用 `connect_peer` 且其 `device_id` 更大，
> 双方会各自等待对方发 offer（`accept_incoming` 最终 `Ok(None)`）。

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
    /// server: "host:port" / "http://host:port" / "https://host:port" /
    ///         "ws://host:port" / "wss://host:port"（端口必填，无路径）
    pub fn new(server: impl Into<String>, device_id: impl Into<String>) -> Self;
    pub fn from_addr(addr: SocketAddr, device_id: impl Into<String>) -> Self;
    pub fn with_config(self, config: FlowConfig) -> Self;
    pub fn server(&self) -> &str;
    pub fn device_id(&self) -> &str;
    pub fn config(&self) -> &FlowConfig;

    /// 连接 ws://<server>/ws（TLS 时 wss://）并 register(device_id) → 已注册的 FlowClient。
    pub async fn connect(self) -> Result<FlowClient, FlowError>;
}
```

`Endpoint::connect` 用 `SignalClient::new(server)` 校验/规范化 endpoint，再 `open()` +
`register(device_id)`；同时用同一 endpoint 构造 `RelayClient`（`with_device_id` 仅随
`/api/relay-token` 回显）。`server` 接受 `host:port` / `http://` / `ws://`（明文）与
`https://` / `wss://`（TLS）；TLS endpoint 归一化为 `wss://host:port`，`FlowClient::server()`
返回该归一化值。TLS 时：信令与 `/relay` 走 `wss://`，TURN 凭据默认走
`https://<同一 host:port>/api/turn-credentials`。额外 CA 通过
`FlowConfig::with_tls_extra_ca(path)`（优先）或 `SGLINK_TLS_EXTRA_CA=<pem>` 提供；
系统 roots 始终保留。

### 3.2 `FlowConfig`

| 字段 | 默认 | 说明 |
|---|---|---|
| `connect: ConnectConfig` | 默认（L1 2s → L2 5s → L3 5s → L4 8s） | 传给 `sglink_connect::connect_with` 的计划/超时 |
| `stun_host: Option<String>` | `None` → 信令 endpoint 的 host | L2：`RtcConfig::l2(stun_host)` → `stun:<host>:9585` |
| `turn_host: Option<String>` | `None` → 信令 endpoint 的 host | L4：无主机 URL 时回退 `turn:<host>:9586?transport=udp` |
| `turn_url: Option<String>` | `None` | 覆盖 L4 的 TURN URL（优先于服务端返回的 `urls`） |
| `turn_credentials_url: Option<String>` | `None` → `http://<信令 endpoint>/api/turn-credentials`（TLS endpoint 时为 `https://`） | TURN 凭据 HTTP(S) 地址；支持 `http://` 与 `https://` |
| `udp_addrs: Option<Vec<String>>` | `None` → `RtcConfig` 默认 `0.0.0.0:0` | L2/L4 的 RTC 本地 UDP 绑定（测试用 `127.0.0.1:0`） |
| `l2_rtc: Option<RtcConfig>` | `None` | 完整覆盖 L2 的 `RtcConfig`（例如 `RtcConfig::loopback()`，忽略 `stun_host` / `udp_addrs`） |
| `tls_extra_ca: Option<PathBuf>` | `None` | TLS 额外受信任 root 的 PEM 文件（优先于 `SGLINK_TLS_EXTRA_CA`）；同时用于 wss 信令 / 中继与 https TURN 凭据 |
| `turn_http_timeout: Duration` | 5s | TURN 凭据 HTTP 超时 |
| `preflight_lookup: bool` | `true` | `connect_peer` 前 `lookup` 对端是否在线 |
| `lan_target: Option<String>` | `None` | L1 手动直连目标 `ip:port`；设置后跳过信令候选交换与 `lookup` 预检 |
| `lan_code: Option<String>` | `None` | L1 握手码（6 位）；`None` 时回退 `connection_code`（单个码，不含额外码） |
| `lan_candidate_ips: Option<Vec<IpAddr>>` | `None` → `lan_local_ipv4_addresses()` | `lan_candidate.ips` 覆盖（测试 / 手动选网卡；仅去重、**不过滤** loopback） |
| `lan_listen_port: u16` | `9587`（`DEFAULT_LAN_PORT`） | `lan_candidate.port`；须与 `LanListener::bind` 的实际端口一致 |
| `relay_proto: Option<RelayProto>` | `None` | L3 客户端协议：`None` → 读 `SGLINK_RELAY_PROTO`（`mxpyrd` / `legacy` / `auto`，未设置时 `auto`）；显式 `Some(...)` 优先于环境变量。`auto` = 先 mxpyrd，失败回退旧 WS `/relay` |

便捷构造：`FlowConfig::new()`、`with_connect_config`、`force_level`、`disable_level`、
`with_stun_host`、`with_turn_host`、`with_turn_url`、`with_turn_credentials_url`、
`with_udp_addrs`、`with_l2_rtc`、`with_tls_extra_ca`、`with_turn_http_timeout`、
`with_preflight_lookup`、`with_relay_proto`（`RelayProto::{Auto, Mxpyrd, Legacy}`）、
`with_lan_target`、`with_lan_code`、`with_lan_candidate_ips`、`with_lan_listen_port`。
`RelayProto::parse` 接受 `auto` / `mxpyrd`（别名 `native`）/ `legacy`（别名 `old`、`sglink`）；
未知的 `SGLINK_RELAY_PROTO` 按 `auto` 处理并打印提示。`FlowClient::config().relay_proto`
仍保留原始配置（`None`）；实际走哪条传输看 `Connection::is_mxpyrd()`，是否发生过 auto
回退看 `FlowClient::last_relay_fallback()`。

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
    pub fn server(&self) -> &str;                 // 明文 host:port；TLS 为 wss://host:port
    pub fn config(&self) -> &FlowConfig;
    pub fn last_report(&self) -> Option<&ConnectReport>;
    pub fn last_relay_fallback(&self) -> Option<&str>; // auto 回退 legacy 时 mxpyrd 的失败原因
    pub async fn last_turn_credentials(&self) -> Option<TurnCredentials>;
    pub fn signal_client(&self) -> &tokio::sync::Mutex<SignalClient>; // 高级用法

    pub async fn send_signal(&self, to: &str, data: impl Into<Value>) -> Result<SignalAck, FlowError>;
    pub async fn recv_signal(&self) -> Result<Option<Signal>, FlowError>;
    pub async fn recv_signal_timeout(&self, timeout: Duration) -> Result<Option<Signal>, FlowError>;

    /// 与对端建立连接：L1(可选) → L2 → L3 → L4，按 FlowConfig::connect 计划回落。
    pub async fn connect_peer(&mut self, peer_id: &str) -> Result<Connection, FlowError>;

    /// 强制 offerer 的 connect_peer：不按 device_id 字典序选举（控制端连被控端用）。
    pub async fn connect_peer_as_offerer(&mut self, peer_id: &str) -> Result<Connection, FlowError>;

    /// 被动接收入站连接：等待任意 peer 的 L2/L4 rtc_offer 或 L3 relay_token，
    /// 以 answerer 建连；timeout 内无合适请求 → Ok(None)。
    pub async fn accept_incoming(&mut self, timeout: Duration) -> Result<Option<IncomingConnection>, FlowError>;

    /// 关闭 /ws 信令连接（幂等）；未取走的连接句柄也会关闭。
    pub async fn close(&mut self) -> Result<(), FlowError>;
}

pub struct IncomingConnection {
    pub peer_id: String,      // 发起方 device_id（signal.from）
    pub connection: Connection,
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
- L3 的 `auto` 回退（mxpyrd 失败 → 旧 WS 成功）不改变 `last_report()` 的 L3 成功记录；
  回退原因（mxpyrd 的错误文本）单独放在 `last_relay_fallback()`，最终传输用
  `connection.is_mxpyrd()` 判断。`last_report()` 仍只记录该级整体结果。

`connect_peer_as_offerer` 的保证：

- 与 `connect_peer` 同一套参数校验、`lookup` 预检、回落计划/超时、`last_report()` 与
  错误模型；唯一区别是角色：L2/L4 总是 offerer（`create_offer` → 发 `rtc_offer` →
  等 `rtc_answer`），L3 总是**发 token 的一方**（取 token → 发 `relay_token` →
  mxpyrd viewer / legacy `/relay`），不按 `device_id` 字典序选举。
- 与 `accept_incoming` 配对时，控制端 `device_id` 可大于被控端（真实「被控端」场景）。
- 对等双端并发仍用 `connect_peer`：若双方都调 `connect_peer_as_offerer` 会同时 offer，
  不是受支持的用法。

`accept_incoming` 的保证：

- 等待任意 peer 的**连接请求**：L2 `rtc_offer`（无 `level`）、L4 `rtc_offer`
  （`level:"turn"`）、L3 `relay_token`；`timeout` 内没有 → `Ok(None)`。
- 收到后**强制作为 answerer**（不按 `device_id` 重新选举）：L2/L4 复用 `connect_peer`
  的 SDP 交换 + DataChannel 等待；L4 answerer 同样先 `POST /api/turn-credentials`；
  L3 用 `relay_token` 作为 **mxpyrd host**（`register_host` → `incoming` →
  `accept_session` → `RELAY`/`RELAY_ACK`）；auto 失败时回退旧 `/relay`。
- 只接受 `FlowConfig::connect.plan()` 内的层级；普通聊天、`rtc_answer`、未知 `level`、
  缺字符串 `sdp` 的 offer、以及被禁用层级的请求都被忽略并按到达顺序缓存（之后
  `recv_signal()` 可取回），不会误接。
- 应答当前候选的同时**继续接收后续入站请求**：backlog 里已有的候选与随后到达的候选
  各自起并发尝试，**先成功者胜**、其余取消。因此发起方 L2 超时后发来的 `relay_token`
  不会被仍在进行的慢 L2 应答堵住（不会等 `timeout_for(P2p)` 才处理 L3）；有尝试在途
  期间继续监听，即使调用方传的 `timeout` 只是轮询间隔（如桌面被控端 500ms）。
- 单次应答用 `ConnectConfig::timeout_for(level)` 超时；失败后在剩余 `timeout` 内继续
  等待下一个入站请求（承接发起方 L2→L3→L4 回落）。超时前收到过请求但都失败 →
  `Err(最后一次到达的候选的失败原因)`；等待期间信令连接关闭 →
  `FlowError::Link(SignalClosed)`。截止后仍在途的尝试会等其结束（成功仍返回
  `Ok(Some(..))`）。
- `timeout` 只限定**空闲时**「等待入站请求」（有尝试在途时继续接收后续候选，不受该
  截止时间限制）；拿到请求后的建连最长 `timeout_for(level)`。
- `last_report()` 被刷新为 `None`（被动接收不走四级回落引擎）；层级看
  `incoming.connection.level()`。
- 同一个 `FlowClient` 可以**顺序** `accept_incoming` 多次（每次返回的连接独立）；
  `accept_incoming` 与 `connect_peer` 都取 `&mut self`，不能并发。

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
    Relay(RelayConnection),      // L3 旧 WS /relay（legacy / auto 回退）
    Mxpyrd(MxpyrdConnection),    // L3 mxpyrd 原生帧（9585/TCP 同端口，默认）
    Lan(LanConnection),          // L1 局域网直连（9587/TCP）
}

impl Connection {
    pub fn level(&self) -> Level;                  // P2p / TcpRelay / Turn
    pub fn transport_label(&self) -> &'static str; // "P2P 直连" / "TCP 中继" / "TURN 中继"
    pub fn is_rtc(&self) -> bool;
    pub fn is_relay(&self) -> bool;               // Relay | Mxpyrd（都是 L3）
    pub fn is_mxpyrd(&self) -> bool;
    pub fn is_closed(&self) -> bool;
    pub fn as_rtc(&self) -> Option<&RtcConnection>;
    pub fn as_rtc_mut(&mut self) -> Option<&mut RtcConnection>;
    pub fn as_relay(&self) -> Option<&RelayConnection>;       // 仅旧 WS
    pub fn as_relay_mut(&mut self) -> Option<&mut RelayConnection>;
    pub fn as_mxpyrd(&self) -> Option<&MxpyrdConnection>;
    pub fn as_mxpyrd_mut(&mut self) -> Option<&mut MxpyrdConnection>;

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
- **Mxpyrd（L3）**：见 §5 的 `tag || len || payload` 帧；`send_text` / `send_bytes` 与
  `recv()` 的 `Message::Text` / `Message::Bytes` 语义和 RTC 一致。`level()` 仍是
  `TcpRelay`、`transport_label()` 仍是 `"TCP 中继"`；`is_relay()` 为 `true`、
  `is_mxpyrd()` 为 `true`，而 `as_relay()` 返回 `None`（旧 WS 专属）。
- `recv_timeout` 是取消安全的（RTC 的 mpsc、旧中继的 WebSocket 读取与 mxpyrd 的
  `mpsc` + 持久缓冲都不会丢已到达消息）。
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
| `Tls(String)` | `https://` TURN 凭据请求的 TLS 配置 / 握手失败（额外 CA 缺失、证书不受信任等） |
| `PeerOffline(String)` | 预检 `lookup` 返回 `device_not_found` |
| `ConnectFailed(ConnectReport)` | 四级回落全部失败；`Display` 列出每级结果与 detail |
| `Protocol(String)` | 信令缺少 `sdp` / 非法 `peer_id` / 报告与连接层级不一致等 |
| `UnimplementedLevel(Level)` | 内部探针收到不支持的层级（如对非 P2P/TURN 走 RTC）；L1 不再返回该错误 |
| `LanHandshake(String)` | L1 连接码握手失败（错码/协议不匹配） |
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

`relay_token` 信令（`RelayTokenOffer`：`{"type":"relay_token","token":"..."}`）只负责
把两端共享的**同一个随机 token** 传给 answerer；真正的传输按
`FlowConfig::relay_proto` 选择：

- **角色**：offerer（`connect_peer_as_offerer`，或 `connect_peer` 中 `device_id` 字典序
  较小者）是 **viewer**；answerer（`accept_incoming`，或 `connect_peer` 的较大者）是
  **host**。等待 L2/L4 SDP 时先收到对端 `relay_token` 的 backlog 一侧自动成为 host
  （与旧 `pair_via_signal` / accept 侧一致）。
- **token 获取**（offerer）：先 `POST /api/relay-token`（与 legacy 共用的单次 token，
  这样 auto 回退旧 WS 仍有效）。若服务端已经 `--legacy-relay off`（`/api/relay-token`
  返回 404/405/410）且协议不是强制 legacy，则 offerer **本地生成** 64 位十六进制随机
  token（32 字节熵）——mxpyrd 房间键只需要两端共享随机 token，不依赖服务端签发。
  offerer 发 `relay_token` 信令（`delivered == 0` → `device_offline` 错误）。
- **房间键**：`sha256("mxpyrd-room-v1\0" + "sglink" + "\0" + token)` 的小写十六进制
  （`mxpyrd_room_key(token)`，room 常量 `MXPYRD_ROOM = "sglink"`；与 mxpyrd 客户端
  `Config.roomKey` 一致）。两端从同一 token 得到同一 64 字符键。
- **viewer（offerer）**：`connect_viewer(addr, key, "relay", None)` → 收 `paired` →
  发 `RELAY` → 收 `RELAY_ACK` → `Pipe`。host 还没注册时服务器回 `offline`，viewer 按
  `MXPYRD_VIEWER_RETRY_INTERVAL`（200ms）重试到该级预算用完。
- **host（answerer）**：`register_host(addr, key, instance, None)`（instance 用本机
  `device_id`）→ 等 `incoming`（带 `sid`）→ `accept_session(addr, key, sid)` →
  等 `RELAY` → 回 `RELAY_ACK` → `Pipe`。等 `incoming` / `RELAY` 用剩余预算做读超时。
- **服务器地址**：信令 endpoint 的 `host:port` 部分（`ResolvedFlowConfig::mxpyrd_addr`；
  TLS 信令 endpoint 也去掉 scheme，mxpyrd 是 9585/TCP 裸帧不走 TLS）。
- **预算**：整体 deadline = `ConnectConfig::timeout_for(TcpRelay)` 留 10%（最多 150ms）
  余量；`auto` 的 mxpyrd 子预算 = 该级超时的 3/5，剩下时间留给 legacy 回退；强制
  `mxpyrd` 用满。全部握手在 `tokio::task::spawn_blocking` 里复用
  `sglink_relay::mxpyrd` 的阻塞客户端助手，切到 `Pipe` 后交给专属线程做裸字节搬运。
- **回退**：`auto` 下 mxpyrd 失败（非 `offline` 的服务器错误、协议错误/HTTP 400 之类、
  超时）→ 把 `mxpyrd failed: <原因>` 写入 `FlowClient::last_relay_fallback()` 的可观测槽
  → 用**同一个 token** `RelayClient::connect_with_token` 连旧 WS `/relay?token=`。
  `mxpyrd` 强制模式失败即该级失败（不回退）；`legacy` 强制模式完全不试 mxpyrd。
  若两边都失败，probe 错误文本同时包含 mxpyrd 与 legacy 两条原因（进
  `last_report().attempts[].detail`）。
- **暂存复用**：若在 L2/L4 等待 SDP 期间已经收到对端的 `relay_token`（例如 offerer 的 L2
  快速失败先进入 L3），它会被暂存进 flow backlog。进入 L3 时先查 backlog：有就直接作为
  host 用该 token，不再等第二次；这样 L2→L3 回落时不会因为信令被提前消费而互相等死。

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

- 地址：`FlowConfig::turn_credentials_url` 或默认
  `http://<信令 endpoint>/api/turn-credentials`（信令 endpoint 为 TLS 的
  `wss://` / `https://` 时为 `https://<同一 host:port>/api/turn-credentials`）。
- 请求：`POST` + `Content-Type: application/json` + `Connection: close`；手写 HTTP/1.1
  over `tokio::net::TcpStream`（`https://` 时先用 `sglink_link::tls::connect_stream`
  建 TLS 流；不引入 `reqwest` / `hyper`），响应支持 `Content-Length`、
  `Transfer-Encoding: chunked` 与连接关闭。
- 非 200 → `FlowError::TurnCredentials { status, body }`（探针 detail 会带 HTTP 状态与
  `turn_disabled` 等错误码）；200 但 JSON 非法 → `TurnResponse`。
- 成功凭据：`RtcConfig::l4_url(resolved_url, username, password)` + `Relay` 策略 +
  `FlowConfig::udp_addrs`（若设置）。
- 凭据按 L4 尝试获取，不缓存/不预取；失败时不会提前发 TURN 凭据（符合 v7「L4 才发凭据」）。

### 4.6 被动接收（`accept_incoming`）

| 入站 `signal.data` | 层级 | answerer 动作 |
|---|---|---|
| `{"type":"rtc_offer","sdp":"..."}`（无 `level`） | L2 `P2p` | `accept_offer` → 回 `rtc_answer`（无 level）→ 等 `ChannelOpen` |
| `{"type":"rtc_offer","sdp":"...","level":"turn"}` | L4 `Turn` | 先 `POST /api/turn-credentials` → `RtcConfig::l4_url`（`Relay`）→ 同上（answer 带 `level:"turn"`） |
| `{"type":"relay_token","token":"..."}`（`RelayTokenOffer`） | L3 `TcpRelay` | 作为 mxpyrd **host**：`register_host` → `incoming` → `accept_session` → `RELAY`/`RELAY_ACK` → `Connection::Mxpyrd`；auto 失败回退旧 `/relay`（`Connection::Relay`） |

- **不重新选举角色**：`connect_peer` 的 offerer 由 `device_id` 字典序决定；`accept_incoming`
  收到 offer 后直接作为 answerer 应答（`exchange_rtc` 的 answerer 分支抽成
  `answer_rtc_offer`，与 `connect_peer` 共用）。L4 answerer 与 `connect_peer` 一样先取
  `/api/turn-credentials` 凭据。控制端可用 `connect_peer_as_offerer` 强制 offerer
  （L2/L4 `create_offer`；L3 发 `relay_token` 并作为 viewer），因此被控端 `device_id`
  更小时也能接。入站 L3 只用 `relay_token`（`classify_incoming` 不关心它是 mxpyrd 还是
  legacy）。
- **候选判定**：`classify_incoming` 只认上表三种；`is_incoming_candidate` 再要求层级在
  `ConnectConfig::plan()` 内。其它信令（聊天 / `rtc_answer` / 未知 level / 缺 `sdp` /
  被禁用层级）进 flow backlog（按到达顺序），不丢也不误接。
- **backlog 复用**：`accept_incoming` 开始时会先按到达顺序取出 backlog 中已有的入站候选
  （例如上一次 `connect_peer` 等待期间收到的其它 peer offer / `relay_token`），并立刻
  为它们各起一个并发尝试。
- **并发尝试、先成功者胜**：应答当前候选的同时继续接收后续入站请求（读信令按 20ms
  时间片释放 `Shared::signal` 锁，在途 RTC 尝试仍能回发 `rtc_answer`）；每个候选以
  `timeout_for(level)` 为上限，先成功的连接胜出，其余尝试取消。慢的 L2 应答不会堵住
  随后到达的 `relay_token`（反之亦然）。
- **失败继续等**：空闲时继续接收/等待新候选直到 `timeout` 到期（发起方 L2 失败后回落
  L3/L4 时，接收方能承接）；有尝试在途时继续监听，**不受** `timeout` 截止限制。若超时
  前收到过请求但都失败，返回最后一次**到达**的候选的错误；一个请求都没收到才返回
  `Ok(None)`。
- **L4 answerer 也取凭据**：与 `connect_peer` 相同，进入 L4 就
  `POST /api/turn-credentials`（`last_turn_credentials()` 可观测；测试断言 username 以
  `:bob` 结尾）。

## 5. L3 中继帧 framing（`Connection::Relay` 与 `Connection::Mxpyrd`）

### 5.1 旧 WS `/relay`（`Connection::Relay`，legacy）

`/relay` 是透明二进制 WebSocket 管道（`sglink-link` 用 `LinkMessage::to_frame()` 或裸
`send_raw`），**每个 WebSocket 消息就是一个边界**。为了让统一句柄在 L3 上也能区分
文本/二进制，`Connection::Relay` 的 `send_text` / `send_bytes` 在原始帧前加 1 字节标记：

| 标记 | 含义 |
|---|---|
| `0x01`（`RELAY_TEXT_TAG`） | 后接 UTF-8 文本 |
| `0x02`（`RELAY_BYTES_TAG`） | 后接任意二进制 |
| 其它首字节 / 空帧 | `recv()` 原样作为 `Message::Bytes` 交付（与裸 `send_raw` 对端的最小互通） |

- 首字节为 `0x01` 但后续不是合法 UTF-8 → `FlowError::Protocol`。
- 需要直接收发 `LinkMessage`（Media/Input/Chat/…）时用 `Connection::as_relay_mut()`；
  **不要混用**两种 framing（裸 `LinkMessage` 帧首字节是 ULEB128 长度，可能被误判为标记）。

### 5.2 mxpyrd 裸管道（`Connection::Mxpyrd`）

mxpyrd 切中继后是**裸 TCP 字节流**，没有消息边界。`Connection::Mxpyrd` 在管道上再包
一层与 L1 相同的帧（`tag(1) || length(u32 BE) || payload`）：

| 字段 | 含义 |
|---|---|
| `tag = 0x01`（`MXPYRD_TEXT_TAG`） | 后接 UTF-8 文本（`Message::Text`） |
| `tag = 0x02`（`MXPYRD_BYTES_TAG`） | 后接任意二进制（`Message::Bytes`） |
| `length` | `u32` 大端负载长度；单条最大 `MXPYRD_MAX_MESSAGE = 16 MiB` |

- `send_text` / `send_bytes` 各写一条完整帧；`recv()` 拼出完整帧再返回一条 `Message`
  （未知 tag → `FlowError::Protocol`；超长 → `FlowError::Protocol`）。
- **安全**：`as_mxpyrd_mut()` 只暴露 `send_text/send_bytes/recv/close` 这些带 framing 的
  方法，没有“裸写管道”的入口；想直接收发 `LinkMessage` 字节时用 `send_bytes` 把
  `LinkMessage::to_frame()` 结果作为二进制负载。
- 帧格式是 flow 私有约定（与 LAN 的 `tag || len || payload` 相同）——**Web/其它语言**
  客户端接入 mxpyrd 时必须实现同样的 framing；它不是 mxpyrd 的帧协议（握手帧才是
  mxpyrd 的 `protocol::{Frame, read_frame, write_frame}`）。
- RTC 侧没有这层标记：直接映射 DataChannel 的文本/二进制。

## 6. 四级回落行为与报告

| 级 | 探针实现 | 成功结果 |
|---|---|---|
| L1 `LanDirect` | `lan_target` 已设 → `lan_connect(target, 握手码, local_id)`（跳过 lookup）；否则发 `lan_candidate_request` → 等 `lan_candidate` → 对所有候选并行 `lan_connect`（6 位码握手，先成功者胜）。握手码 = `lan_code` 否则 `connection_code`；整级 2s 预算 | `Connection::Lan`，`level() == LanDirect` |
| L2 `P2p` | `RtcConfig::l2(stun_host)`（或 `l2_rtc` 覆盖）→ SDP 交换 → `ChannelOpen` | `Connection::Rtc`，`level() == P2p` |
| L3 `TcpRelay` | 经信令取/发 `relay_token`；`auto` 先 mxpyrd（viewer/host 握手），失败回退旧 `/relay`；`mxpyrd`/`legacy` 强制对应一条 | `Connection::Mxpyrd`（或 auto 回退后的 `Connection::Relay`） |
| L4 `Turn` | `/api/turn-credentials` → `RtcConfig::l4_url`（`Relay`）→ SDP 交换（`level:"turn"`）→ `ChannelOpen` | `Connection::Rtc`，`level() == Turn` |

- 计划/超时/禁用/强制全部由 `sglink_connect::ConnectConfig` 决定（`connect_with` +
  `Probe` 闭包）。`ConnectConfig::force(level)` 只尝试该级（不回落）；`disable(level)`
  在顺序回落中跳过该级。
- 每次尝试都从计划首级开始；成功即停。超时由引擎取消探针 future（`RtcPeer` 由
  `PeerGuard` / `RtcConnection::Drop` 清理）。
- 报告：`FlowClient::last_report()`；`ConnectReport` 的 `attempts[].detail` 是各探针的
  错误字符串（例如 L1 的 `LAN direct requires `lan_code` or `connection_code` …` 或
  `peer `bob` advertised no usable LAN IPv4 candidates` / `LAN candidate exchange timed out …`；L4 的
  `turn credentials request returned HTTP 503: {...}`）。
- 全部失败：`FlowError::ConnectFailed(report)`，`Display` 形如
  `connection failed at every level: L1 局域网直连=失败 (...); L2 P2P 直连=超时 (...); ...`。
- L3 的 auto 回退成功时，L3 仍是 `Succeeded`（report 不区分传输，回退原因见
  `FlowClient::last_relay_fallback()`）；`mxpyrd` 强制失败、`legacy` 不可用等错误文本都
  进 `attempts[].detail`（例如 `mxpyrd failed: protocol: ...` 或
  `mxpyrd failed: ...; legacy /relay fallback failed: ...`）。

## 7. 测试

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home

cargo test -p sglink-flow
cargo clippy -p sglink-flow --all-targets -- -D warnings
cargo fmt -p sglink-flow -- --check
```

最近一次结果：**43 unit + 6 code_auth + 16 e2e + 4 L4(mock TURN) + 4 LAN + 10 mxpyrd
+ 2 TLS + 3 doctest = 88 passed, 0 failed**（`cargo test -p sglink-flow`；e2e 约 8s、
L4 约 2s、mxpyrd 约 1.4s、TLS 约 6s）；同轮 `cargo test -p sglink-link` 为
**13 unit + 10 relay + 9 signal + 2 TLS + 1 TLS-env + 4 doctest = 39 passed**。
clippy / fmt 干净。

### 7.1 单元测试（`src/**`，43 个）

- `config`：authority → host 提取（含 `[::1]`）、TURN URL 是否带主机、默认 host / 凭据地址
  推导、`stun_host` / `turn_host` / `turn_url` / `turn_credentials_url` 覆盖、默认 L2 配置
  （`stun:<host>:9585` + 策略 `All` + 无 TURN 凭据）与 `l2_rtc` 覆盖、L4 配置（`Relay` +
  临时凭据 + URL 选择）、`turn_request_body` name 校验、`Endpoint` builder；
  TLS endpoint（`wss://` / `https://`）推导 `https://` TURN 凭据地址、`with_tls_extra_ca`；
  `RelayProto::parse` / `.name()` 与别名、`with_relay_proto` 覆盖、`mxpyrd_addr()` 从
  `wss://host:port` / `127.0.0.1:9585` / `[::1]:9585` 取 authority；
  L1 配置默认值（`lan_listen_port == DEFAULT_LAN_PORT == 9587`）、
  `with_lan_candidate_ips` 覆盖（保留 loopback + 去重）、`lan_handshake_code`
  （`lan_code` 优先 / 回退单个 `connection_code`（归一化）/ 额外码不参与）。
- `connection`：中继 `0x01` / `0x02` 标记往返（含空 payload）、未知标记 / 空帧按原始
  `Bytes`、非法 UTF-8 文本 → `Protocol`、层级中文文案。
- `mxpyrd`：房间键公式（`sha256("mxpyrd-room-v1\0"+"sglink"\0+token)`，64 位十六进制，
  room 不同 / token 不同 → 键不同，room 首尾空白 trim）、本地随机 token（64 位 hex、唯一）、
  `MxpyrdConnectError` 的 Display。
- `flow`：L2 payload 恰为 `type`+`sdp`；L4 payload 带 `level:"turn"`；RTC 信令谓词
  （peer / type / level）；无关信令不匹配；`sdp` 字段校验；入站分类（只认 L2/L4
  `rtc_offer` 与 `relay_token`，拒绝 `rtc_answer` / 聊天 / 未知 level / 缺 sdp）与
  `ConnectConfig::plan()` 过滤（L2-only / L3-only / L4-only / L1-only）；
  L1 控制信令（`lan_candidate_request` / `lan_candidate`）不会被当成入站连接候选。
- `lan`：`normalize_lan_ipv4`（过滤 / 去重 / 私网优先 / 边界）、`dedup_ip_addrs`、
  `LanCandidate` JSON round-trip / 缺省端口 / 坏 IP 跳过 / 端口与候选数上限、
  `is_lan_candidate_request`、`lan_local_ipv4_addresses()` 不变量。
- `http`：URL 解析（`http://` 与 `https://`、缺主机 / 非法 scheme）、`Content-Length` / 503 /
  chunked 响应、畸形输入、`TurnCredentials` 反序列化、`Debug` 密码打码；
  **https TURN 凭据**：自签 CA + `tokio-rustls` 一次性 HTTPS 服务器，`fetch_turn_credentials`
  带额外 CA 成功、用错 CA 失败为 `FlowError::Tls`。
- `error`：`ConnectFailed` 的 Display 汇总、空报告、`connect_report()`。

### 7.2 端到端（`tests/e2e.rs`，16 个；真实 `sglink-server`）

夹具：`RunningServer::start_with(ServerConfig { role: Role::Signal, bind_signal: 127.0.0.1:0, ..Default::default() }, ServerOptions { db_path: ":memory:", ..Default::default() })`
→ `signal_addr()` 随机端口；不读 `SGLINK_*` 环境变量、不落盘。两端各注册一个
`FlowClient` 后 `tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"))`。
本文件用 `RelayTcp::Off`（没有 mxpyrd 分派），所有 flow 测试客户端显式
`RelayProto::Auto` → L3 都会先尝试 mxpyrd、失败后回退旧 WS `/relay`；因此下表的
`Connection::Relay` 断言在 WP19k 后仍然成立（mxpyrd 路径的测试见 §7.5）。

| 测试 | 覆盖 |
|---|---|
| `l2_p2p_connects_and_exchanges_text_and_bytes` | L1 失败 → L2 WebRTC（`RtcConfig::loopback()` 覆盖，同一套 SDP 交换/DataChannel）→ 双向文本 + 二进制；`Connection::Rtc`、`level == P2p`、`transport_label == "P2P 直连"`；报告 `attempts = [L1 Failed, L2 Succeeded]`、`final_level = P2p`、`to_json()` |
| `l3_tcp_relay_when_l2_disabled` | 禁用 L2 → L1 失败 → L3 auto（mxpyrd 失败 → 回退旧 `/relay`）→ `Connection::Relay`；双向文本 + 二进制；对端 close 后 `recv_timeout` 返回 `Ok(None)`；报告无 L2 记录 |
| `l2_failure_on_answerer_falls_back_to_l3` | answerer 的 L2 指向不可达 STUN（`192.0.2.1`），gathering 在 500ms 预算内未完成 → L2 超时 → 两端自动回落 L3；报告含 L2 TimedOut + L3 Succeeded |
| `l2_failure_on_offerer_stashes_relay_token_for_l3` | offerer 的 L2 因非法 UDP 绑定立即失败 → 先进入 L3 发 `relay_token`；answerer 还在 L2 等 `rtc_offer`，把它暂存；answerer L2 超时后从 backlog 复用该 token → 两端 L3 成功（覆盖 §4.3 暂存路径） |
| `flow_clients_can_connect_again_after_closing_a_relay_connection` | 同一对 `FlowClient` 关闭 L3 连接后再次 `connect_peer`：信令连接保持、backlog/槽清空、报告刷新、消息可收发 |
| `connecting_to_an_offline_peer_fails_fast` | 预检 `lookup` → `FlowError::PeerOffline`（< 2s）、`last_report()` 为 `None` |
| `invalid_peer_ids_are_rejected_locally` | 空 `peer_id` / 自身 `device_id` → 本地 `FlowError::Protocol`，不发网络请求、`last_report()` 为 `None` |
| `accept_incoming_accepts_l2_offer_and_exchanges_messages` | 被动接收 L2：`alice.connect_peer("bob")` 并发 `bob.accept_incoming(10s)` → `IncomingConnection.peer_id == "alice"`、`level == P2p`、双向文本+二进制；bob 的 `last_report()` 为 `None` |
| `accept_incoming_times_out_without_any_signal` | 无入站信号：`accept_incoming(300ms)` → `Ok(None)`（约 300ms 返回，< 3s） |
| `accept_incoming_ignores_unrelated_signals_and_caches_them` | 先发其它 peer 聊天 / 迟到 `rtc_answer` / 未知 level / 缺 sdp / 计划外 L4 offer（bob 仅 `force_level(P2p)`）→ 均被忽略且 `recv_signal_timeout` 按序取回；随后真正 L2 offer 仍接上 |
| `accept_incoming_handles_sequential_connections` | 同一对 `FlowClient` 连续两轮 `alice.connect_peer` + `bob.accept_incoming` → 两轮都 L2 成功、收发正常 |
| `accept_incoming_answers_l3_relay_token` | 被动接收 L3：禁用 L2 → alice 发 `relay_token` → bob `accept_incoming` 用它作 host（auto 回退 `/relay`）→ 双向文本/二进制 |
| `accept_incoming_falls_back_to_l3_after_l2_answer_times_out` | accept 侧 L2 应答 500ms 超时（不可达 STUN）→ `accept_incoming` 继续等待 → 承接 alice 回落的 `relay_token` → 两端 L3 成功 |
| `accept_incoming_reports_last_answer_error_after_timeout` | 收到 offer 但应答失败（非法 UDP 绑定）、之后无新请求 → 等到 `timeout` 后返回最后一次失败原因（非 `Ok(None)`）；发起方单级 L2 失败返回 `ConnectFailed` |
| `forced_offerer_connects_to_smaller_id_acceptor` | 发起方 id 更大（"zoe" > "alex"）：`zoe.connect_peer_as_offerer("alex")` 强制 offerer + `alex.accept_incoming` → L2 成功、双向收发；报告 `[L1 Failed, L2 Succeeded]` |
| `forced_offerer_connects_to_smaller_id_acceptor_l3` | 同上但禁用 L2 → L3 发 `relay_token`（强制 offerer/viewer）→ 被控端 `accept_incoming` 用 `relay_token` 作 host 配对成功（auto 回退旧 `/relay`） |

### 7.3 L4（`tests/l4_mock_turn.rs` + `tests/support/mock_turn.rs`，4 个）

夹具：`tests/support/mock_turn.rs` 是仓库内最小 TURN UDP relay（Allocate / Refresh /
CreatePermission / ChannelBind / Send / Data / ChannelData 转发；不校验请求签名）。
与 `packages/core/sglink-rtc/tests/mock_turn.rs` 同源（同一仓库 AGPL；交互思路参考 webrtc-rs
自带测试，MIT/Apache-2.0，Copyright webrtc-rs contributors），按 flow 需要改为**按请求
username 动态派生密码**（`sglink_server::turn_password(secret, username)`），从而直接
消费 `/api/turn-credentials` 签发的临时凭据。L4 测试起两个夹具（offerer / answerer 各一，
各自作为自己的 TURN server），因为该最小夹具只服务一个 TURN 客户端。

| 测试 | 覆盖 |
|---|---|
| `l4_turn_forced_relay_through_mock_turn` | 服务端 `turn_secret` 已配置；两端禁用 L2/L3 → L4；各自 `POST /api/turn-credentials`（凭据 username `<expires>:<device_id>`、password 与 `turn_password` 一致）→ `RtcConfig::l4_url(mock_url, user, pass)`（`Relay` 策略）→ SDP（`level:"turn"`）→ 两个 mock TURN 转发 → DataChannel 双向文本/二进制；报告 `[L1 Failed, L4 Succeeded]`、`level == Turn`、`transport_label == "TURN 中继"` |
| `l4_reports_turn_disabled_when_server_has_no_secret` | 服务端未配置 `turn_secret` → L4 凭据请求 503 `turn_disabled` → 两端 `FlowError::ConnectFailed`，报告 L4 Failed 且 detail 含 `503` + `turn_disabled` |
| `accept_incoming_answers_l4_turn_offer_with_credentials` | 被动接收 L4：L4-only 两端；bob `accept_incoming` 作为 answerer 也 `POST /api/turn-credentials`（`last_turn_credentials().username` 以 `:bob` 结尾）→ mock TURN → 双向文本/二进制；`level == Turn` |
| `forced_offerer_connects_to_smaller_id_acceptor_l4` | 发起方 id 更大（"zoe" > "alex"）的 L4：`connect_peer_as_offerer` 强制 offerer + 被控端 `accept_incoming`（answerer 也取凭据）→ mock TURN → 双向文本/二进制 |

### 7.4 TLS（`tests/tls_e2e.rs` + `tests/support/tls_proxy.rs`，2 个）

夹具：`tests/support/tls_proxy.rs` 用 `rcgen` 即时生成测试 CA + `127.0.0.1`/`localhost`
服务器证书（CA PEM 写临时文件），`tokio-rustls` 起 TLS 终结代理，把解密后的字节转发到
真实 `RunningServer` 的明文端口。两端 `Endpoint::new("wss://127.0.0.1:<proxy>", ...)`
并 `FlowConfig::with_tls_extra_ca(ca_path)`；因此 wss 信令、https TURN 凭据都走真实
`sglink-server`（不是 mock）。

| 测试 | 覆盖 |
|---|---|
| `wss_l3_relay_through_tls_proxy` | `Endpoint::new("wss://...")` → 两端注册成功、`FlowClient::server() == wss://...`；禁用 L2/L4 → L3：wss 信令交换 relay token、**https `/api/relay-token`**、wss `/relay` → `Connection::Relay`；双向文本/二进制；报告 `[L1 Failed, L3 Succeeded]` |
| `wss_l4_turn_fetches_https_credentials_through_tls_proxy` | L4-only：wss 信令 + **https `/api/turn-credentials`** 取凭据（`last_turn_credentials()` 的 username / password 与 `turn_password` 校验）→ mock TURN → DataChannel 双向文本/二进制；`level == Turn` |

另在 `src/http.rs` 的单元测试里直接对 `fetch_turn_credentials("https://...")` 验证
额外 CA 成功 / 错 CA 失败（见 §7.1）。**未做真实公网 / nginx TLS 实测**（见 §11）。

### 7.5 mxpyrd 原生帧（`tests/relay_mxpyrd_e2e.rs`，10 个）

夹具：`RunningServer::start_with_relay_tcp_mode(config, options, RelayTcp::SamePort)` →
9585 同端口：首字节 `0x00` 走 mxpyrd 状态机，其余按 HTTP/WS 交给 axum（`/ws`、`/health`）。
`start_with(...)`（`RelayTcp::Off`）模拟尚未启用 mxpyrd 的旧 server。所有 flow 测试客户端的
`FlowConfig` 都显式 `.with_relay_proto(RelayProto::Auto)`（不依赖进程环境变量
`SGLINK_RELAY_PROTO`）。

| 测试 | 覆盖 |
|---|---|
| `mxpyrd_l3_connect_peer_exchanges_text_and_bytes` | SamePort + 强制 mxpyrd：`connect_peer` 双端 → alice(offerer)=viewer、bob(answerer)=host → 双方 `Connection::Mxpyrd`、`level()==TcpRelay`、`transport_label=="TCP 中继"`、`is_relay() && is_mxpyrd()`、`as_relay().is_none()`、`as_mxpyrd().is_some()`；报告 L3 Succeeded、无回退记录；双向文本+二进制；`recv_timeout(150ms)` 超时后连接仍可用；`close()` 后对端 `recv_timeout` 返回 `Ok(None)`、关闭后 `send_bytes` 报错 |
| `mxpyrd_forced_offerer_connects_to_accept_incoming` | `zoe`(>"alex") `connect_peer_as_offerer` → viewer + `alex.accept_incoming` → host：双方 `Connection::Mxpyrd`、`IncomingConnection.peer_id=="zoe"`、双向收发 |
| `mxpyrd_viewer_retries_until_host_registers` | offerer 先发 token 并 `connect_viewer`（host 还没注册 → `offline`），host 延迟 700ms 才 `accept_incoming`；viewer 每 200ms 重试到成功（耗时 ≥700ms）→ 双向收发 |
| `mxpyrd_auto_prefers_native_when_server_supports_it` | `RelayProto::Auto` + SamePort：双端直接 `Connection::Mxpyrd`，`last_relay_fallback()` 为 `None` |
| `mxpyrd_auto_falls_back_to_legacy_ws` | `Auto` + 旧 server（`Off`）：mxpyrd 失败 → `last_relay_fallback()` 含 mxpyrd 原因 → 双端 `Connection::Relay` 旧 WS 成功、双向收发；报告 L3 Succeeded |
| `mxpyrd_legacy_forced_uses_ws_relay` | `RelayProto::Legacy` + SamePort：双端 `Connection::Relay`（`!is_mxpyrd()`）、无回退记录 |
| `mxpyrd_works_with_legacy_relay_disabled` | SamePort + `ServerOptions { legacy_relay: false }`（`/api/relay-token` 与 WS `/relay` 均 410）：`Auto` 本地生成随机 token → 双端 `Connection::Mxpyrd` 成功，无回退 |
| `mxpyrd_forced_fails_when_server_has_no_mxpyrd` | `RelayProto::Mxpyrd` + 旧 server（L1/L2/L4 禁用）：双端 `FlowError::ConnectFailed`，L3 记录 `Failed` 且 detail 含 `mxpyrd`，`last_relay_fallback()` 为 `None`（不回退） |
| `mxpyrd_forced_times_out_when_host_never_accepts` | 对端在线但从不接单：viewer 按 200ms 重试到 L3 预算（1.5s 级超时 → 约 1.3s），返回 `ConnectFailed`，L3 Failed detail 含 `offline` / `timed out` |
| `mxpyrd_wrong_room_key_cannot_pair` | 直接对 SamePort 服务器用 `sglink_relay::mxpyrd`：host 用 token-a 键注册、viewer 用 token-b 键 → viewer 报 `offline`、host 等不到 `incoming`（读超时） |

### 7.6 L1（`tests/lan_e2e.rs`，7 个）

全部用 `127.0.0.1:0` 随机端口（`lan_e2e` 不依赖真实 9587 / 外网）。信令候选测试把
`FlowConfig::with_lan_candidate_ips([127.0.0.1])` + `with_lan_listen_port(<随机端口>)`
作为被控端通告（真实枚举会过滤 loopback，测试用覆盖值），控制端只配连接码。

| 测试 | 覆盖 |
|---|---|
| `lan_connect_and_listener_exchange_text_and_bytes` | `LanListener` + `lan_connect`：错码被拒后 listener 继续 accept；正确码成功；双向文本/二进制/空帧；关闭后 `recv` 返回 `Ok(None)` |
| `lan_listener_accepts_sequentially` | 同一 listener 顺序接受两条连接，各自收发 |
| `connect_peer_with_lan_target_uses_l1` | 旧路径：`with_lan_target` + `with_lan_code` → 报告 `[L1 Succeeded]`、`attempts.len()==1` |
| `connect_peer_falls_back_to_l2_when_l1_fails` | 旧路径 `lan_target` 指向已关闭端口 → L1 失败 → L2 loopback 成功 |
| `lan_candidate_exchange_connects_via_l1_as_offerer` | UI 形态：被控端 `LanListener`（随机端口）+ `accept_incoming` 循环应答候选请求；控制端 `connect_peer_as_offerer` 只凭连接码 → `level == LanDirect`、`transport_label == "局域网直连"`、报告只有 `[L1 Succeeded]`（不落 L2）、数据连接由 `LanListener` 接受、双向文本/二进制 |
| `lan_candidate_exchange_connects_via_l1_with_connect_peer` | 对等 `connect_peer` 形态，且控制端 id 更大（`zoe` > `bob`）仍由 L1 探针拨号成功（候选拨号与 offerer 选举无关） |
| `lan_candidate_unreachable_falls_back_to_l2` | 候选端口无监听 → L1 `Failed`/`TimedOut` → L2 loopback 成功；报告含 L1 失败 + L2 Succeeded，被控端同一个 `accept_incoming` 承接 L2 |

单测（`src/lan.rs`）覆盖 `normalize_lan_ipv4`（过滤 loopback/link-local/未指定/广播/
组播、去重、私网优先、边界 172.15/172.32）、`dedup_ip_addrs`、`LanCandidate` 的
JSON round-trip / 缺省端口 / 坏 IP 跳过 / 空列表 / 端口 0 与越界拒绝 / 候选数上限、
`is_lan_candidate_request`，以及 `lan_local_ipv4_addresses()` 的过滤不变量。

### 7.7 测试说明

- **L2 本机测试用 `RtcConfig::loopback()` 覆盖**：本机没有 9585/UDP STUN 服务，
  默认 `RtcConfig::l2("127.0.0.1")` 的 STUN 无法响应。默认 L2 配置构造（`stun:<host>:9585`、
  策略 `All`、无 TURN 凭据）由 `config` 单测覆盖；`RtcConfig::loopback()` 与 `l2` 使用同一套
  `RtcPeer` offer/answer + DataChannel 路径。生产/真实 STUN 的 L2 见 §11「未验证」。
- **L4 用 mock TURN 验证**：覆盖凭据获取、`Relay` 策略、SDP `level` 隔离与 DataChannel；
  **真实 coturn 9586/UDP（multiplex-peer 补丁）未验证**。
- 回落测试的 L2 失败用「不可达 STUN / 非法 UDP 绑定」确定性触发，不依赖 sleep 竞态；
  测试实际耗时远小于默认超时（e2e 约 1.1s）。`accept_incoming` 的回落测试同样用不可达
  STUN 触发 accept 侧 L2 应答 500ms 超时，随后由发起方回落的 `relay_token` 在剩余 10s
  accept 窗口内被接收；强制 offerer 测试用 "zoe"（发起方，字典序更大）与 "alex"（被控端）
  验证与 `device_id` 顺序无关。e2e + L4 连续跑 3 次均通过（不 flake）。
- 测试的 L3 协议由 `FlowConfig::with_relay_proto(...)` 显式给出（`RelayProto::Auto` /
  `Mxpyrd` / `Legacy`），不依赖 `SGLINK_RELAY_PROTO`；只有生产路径在
  `FlowConfig::relay_proto == None` 时读取该环境变量。
  `ServerOptions { db_path: ":memory:" }` 不落盘。

## 8. 设计 / 实现要点

- **复用 `sglink_connect` 的回落引擎**：`connect_with(&probe, &config)`；探针闭包捕获
  `Arc<Shared>`（`SignalClient` / backlog / 连接槽）、`RelayClient` 与解析后的配置，
  满足 `Probe: Sync` + future `Send + 'static`。每级成功时把 `Connection` 放入槽，引擎
  停止后由 `connect_peer` 取走并核对 `level()` 与 `report.final_level` 一致。
- **角色选举**与 `pair_via_signal` 完全一致（`device_id` 字典序）；L2/L4 使用同一比较。
- **L2/L4 信号隔离**：L4 带 `level:"turn"`，L2 不带；避免回落过程中 L4 SDP 被 L2 等待者
  误收。L3 的 `relay_token` 是第三种 `type`，天然隔离。
- **不丢信令**：flow 级 backlog + `wait_for_signal`；L3 进入时先复用暂存 token。
- **被动接收复用同一条建连路径**：`accept_incoming` 把收到的 `rtc_offer` 直接交给
  `establish_rtc(..., Some(&offer))`（强制 answerer 的 `answer_rtc_offer`）；L4 仍走
  `obtain_turn_credentials`；L3 用 `relay_token` 作为 host（`open_relay_with_token(..., viewer=false)`）。
  `connect_peer` 的路径（`exchange_rtc` 按字典序选举）不受影响。
- **角色模式**：`RoleMode::{Auto, Offerer}` 经 `probe_level` 传入 `exchange_rtc` /
  `establish_relay`；`connect_peer` 用 `Auto`（字典序），`connect_peer_as_offerer`
  用 `Offerer`（L3 发 `relay_token` 并作为 viewer），`accept_incoming` 用
  `establish_rtc(..., Some(&offer))` 强制 answerer。
- **L3 mxpyrd 封装**：握手复用 `sglink_relay::mxpyrd` 的阻塞 `FrameIo` 助手
  （`connect_viewer` / `register_host` / `accept_session`）并放进
  `tokio::task::spawn_blocking`；切中继后的阻塞 `Pipe` 由专属 std 线程持有，读按 5ms
  短超时轮询、每轮先处理 `mpsc` 写请求；异步侧用 `tokio::sync::mpsc` 事件通道 + 持久
  接收缓冲拼帧（`tag || len || payload`）。因此 `recv()` / `recv_timeout()` 是取消安全的。
- **L3 重试 / 预算 / 回退**：viewer 收到 `server: offline`（host 未注册）每 200ms 重试；
  `relay_deadlines` 用 L3 级超时留余量，`auto` 的 mxpyrd 子预算占 3/5，失败原因写
  `Shared::relay_fallback` → `FlowClient::last_relay_fallback()`，再用同一 token
  `connect_with_token` 回退旧 WS；强制 mxpyrd 不回退，强制 legacy 不试 mxpyrd。
- **token 来源**：优先 `POST /api/relay-token`（legacy 与 mxpyrd 共用 token，保证 auto
  回退有效）；legacy 端点被服务端关闭（404/405/410）时 offerer 本地生成随机 token
  （mxpyrd 不校验 token，只要两端派生出同一房间键）。
- **入站候选 / backlog**：`classify_incoming` + `ConnectConfig::plan()` 过滤；无关信令
  进 flow backlog；`accept_incoming` 开始先复用 backlog 里已有的候选。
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
packages/core/sglink-flow/
├── Cargo.toml
├── README.md
├── src/
│   ├── lib.rs        # crate 文档 + re-export
│   ├── config.rs     # FlowConfig / ResolvedFlowConfig / Endpoint / host 与 TURN URL 解析
│   ├── connection.rs # Connection / RtcConnection / Message / 中继帧标记与编解码
│   ├── error.rs      # FlowError + ConnectReport 汇总
│   ├── flow/         # FlowClient / Shared / 探针 / 信令（按能力拆分，ADR-0006）
│   │   ├── mod.rs    # 模块文档 + mod 声明 + pub use
│   │   ├── types.rs  # FlowClient / Shared / IncomingConnection / 角色与候选类型
│   │   ├── client.rs # FlowClient 构造、访问器、信令收发与 close
│   │   ├── connect.rs # connect_peer* / 四级回落探针
│   │   ├── accept.rs # accept_incoming / 入站候选并发应答
│   │   ├── lan.rs    # L1：establish_lan / dial_lan_candidates
│   │   ├── rtc.rs    # L2/L4：RtcPeer、SDP 交换、DataChannel 等待
│   │   ├── relay.rs  # L3：relay token、mxpyrd / legacy WS 回退
│   │   ├── signals.rs # 信令 backlog、LAN 候选交换、信令谓词与分类
│   │   └── tests.rs  # flow 信令单测
│   ├── lan.rs        # L1：LanListener / lan_connect / LanCandidate 信令 / lan_local_ipv4_addresses（getifaddrs）
│   ├── http.rs       # 手写 HTTP POST + TurnCredentials + chunked 解析
│   └── mxpyrd.rs     # L3 mxpyrd 原生帧客户端：房间键、viewer/host 握手、阻塞 Pipe 线程、MxpyrdConnection
└── tests/
    ├── e2e.rs               # 真实 sglink-server 回环：L2 / L3 / L2→L3 回落 / 重连 / 预检 / 非法 peer_id / accept_incoming / 强制 offerer（16）
    ├── relay_mxpyrd_e2e.rs  # L3 mxpyrd（SamePort）+ legacy 回退 / 强制协议 / 重试 / 超时 / 错键（10）
    ├── l4_mock_turn.rs      # L4 mock TURN 端到端 + TURN 未配置 + accept_incoming L4 + 强制 offerer L4（4）
    ├── tls_e2e.rs           # wss/https + 自签 CA + TLS 终结代理：L3 中继与 L4 TURN 凭据（2）
    ├── lan_e2e.rs           # L1 连接码握手 + 信令候选交换 / 不可达回落 L2（7）
    └── support/
        ├── mod.rs
        ├── mock_turn.rs     # 最小 TURN UDP relay 夹具（按 username 派生密码）
        └── tls_proxy.rs     # rcgen 测试 CA / 服务器证书 + tokio-rustls TLS 终结代理
```

## 10. 依赖与许可

- 许可：**AGPL-3.0-or-later**（与仓库一致；所有源文件首行带 SPDX 头）。
- 运行时依赖（crate 内部）：`sglink-connect`、`sglink-link`（TLS 复用其 `tls` 模块）、`sglink-rtc`、
  `sglink-relay`（mxpyrd 帧协议 + 客户端助手/`Pipe`，WP19k 起）、`serde` / `serde_json`、
  `thiserror`、`tokio`（`net` / `rt` / `macros` / `time` / `sync` / `io-util`）、`sha2`
  （房间键）、`rand`（legacy 端点关闭时的本地 token）、`libc`（L1 的 `getifaddrs`
  IPv4 枚举；仅 `lan::lan_local_ipv4_addresses` 内部使用 `unsafe`，已在 `Cargo.lock`
  中，属既有传递依赖，未新增 `if-addrs` 等 crate）。
- dev-dependencies：`sglink-server`（端到端测试）、`tokio` 的 `rt-multi-thread`、
  `rcgen`（测试 CA / 证书）、`rustls` / `tokio-rustls`（TLS HTTP 测试服务器）、`tempfile`
  （CA PEM 临时文件）、
  `rtc = "=0.21.5"`（mock TURN 夹具的 STUN/TURN 协议类型；与 `sglink-rtc` 同版本，
  已在 `Cargo.lock` 中）。`Cargo.lock` 因新增 `sglink-flow` 包条目而更新（自动生成）。
- mock TURN 夹具与 `packages/core/sglink-rtc/tests/mock_turn.rs` 同源（同仓库 AGPL）；其交互
  思路参考 webrtc-rs 0.21.5 自带测试（MIT/Apache-2.0，Copyright webrtc-rs contributors）。
  若需在 `third_party/ATTRIBUTION.md` 登记，由仓库维护者补充（本任务写入范围不含该文件）。

## 11. 遗留 / 未验证

1. **L1 已实现（9587/TCP + 连接码握手 + 信令候选交换）**：`lan_connect` / `LanListener`；
   `with_lan_target` 手动直连，或默认 `lan_candidate_request` → `lan_candidate` → 并行拨号。
   **mDNS / UDP 广播发现未做**（不需要：候选经 `/ws` 信令交换，只能找到在线且注册在同一
   信令服务器的设备）。`lan_local_ipv4_addresses()` 用 `getifaddrs`，可能包含 VPN/TUN
   虚拟接口地址（并行拨号，不可达由 TCP 失败 / 2s 预算兜底）；未验证跨网段路由、
   多网卡手动选择 UI、端口转发 / NAT 穿透。UI 被控端修改监听端口时必须同步
   `FlowConfig::with_lan_listen_port`（与 `LanListener::bind` 同值）。
   `extra_connection_codes` 临时码不参与 L1 握手（只用于 L2/L3/L4 建连后认证）。
2. **真实 STUN / coturn 未验证**：默认 L2 使用 `RtcConfig::l2(host)`（`stun:<host>:9585`），
   L4 使用 `/api/turn-credentials` + `RtcConfig::l4_url`（`Relay` 策略）。本仓库测试用
   `RtcConfig::loopback()`（L2）与 mock TURN（L4）验证编排与数据收发；**未连真实 coturn
   9586/UDP（multiplex-peer 补丁）、未做跨机 NAT 打洞**。真实环境需部署 STUN（9585/UDP）
   与 coturn（9586/UDP）后实测。
3. **TLS（`wss://` / `https://`）的未做项**：已支持 `Endpoint::new("wss://...")` /
   `"https://..."`（wss 信令与中继、https TURN 凭据），用自签 CA + 本地 TLS 终结代理
   对真实 `sglink-server` 测试；**未做真实公网 / nginx 反代实测**，未做 mTLS / 证书
   pinning / 自定义 SNI。`SGLINK_TLS_EXTRA_CA` 是进程级环境变量（每次建连读取），
   测试/内网可用 `FlowConfig::with_tls_extra_ca` 显式覆盖。明文 `ws://` / `http://`
   行为不变。
4. **无自动重连 / 无会话 id**：一次 `connect_peer` 只做一轮回落；断线后由调用方再次
   `connect_peer`。一次**成功**连接后重连是干净的（已有测试）；但若上一次尝试**失败**并
   残留 `rtc_offer` / `rtc_answer`（协议未带 session id），下一次尝试可能先读到残留信令
   （answerer 可能接受残留 offer 并超时，随后回落 L3/L4；L4 有 `level` 隔离）。需要严格
   隔离时请为每次尝试新建 `FlowClient`。
5. **L4 凭据不缓存 / 不预取**：每次进入 L4 都 `POST /api/turn-credentials`（受服务端
   30 次/分钟/IP 限速约束）；没有 TURN 凭据刷新循环（单次连接期间凭据 TTL 默认 600s）。
6. **单 `FlowClient` 串行**：`connect_peer` 与 `accept_incoming` 都取 `&mut self`，一次
   只跑一轮回落 / 一条入站请求；同一 `FlowClient` 并发 connect / accept 不同对端不支持
   （需要多个客户端或多个 `Endpoint`）。同一 `FlowClient` 可顺序重连 / 顺序 accept
   多条连接（已有测试）。
7. **中继 framing 是 flow 私有约定**：`Connection::Relay` 的 `send_text` / `send_bytes`
   带 `0x01` / `0x02` 标记（WebSocket 消息即边界）；`Connection::Mxpyrd` 在裸管道上是
   `tag(1) || len(u32 BE) || payload`。与直接 `LinkMessage` / `send_raw` 对端互通需使用
   `as_relay_mut()` 并自行保持 framing 一致（见 §5）。其它语言客户端接 mxpyrd 时也必须
   实现相同的 `tag||len||payload`。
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
13. **角色选择 / 适用场景（重要）**：`connect_peer` 按 `device_id` 字典序选举 offerer
    （较小者 offer），用于**对等双端并发**（双方都调 `connect_peer`）；
    `connect_peer_as_offerer` 强制 offerer（L2/L3/L4），用于**控制端主动连被控端**
    （对方 `accept_incoming`），与被控端 `device_id` 大小无关。若控制端用
    `connect_peer` 而它字典序更大，双方会各自等对方发 offer（`accept_incoming` 等满
    `timeout` 返回 `Ok(None)`）；若双方都调 `connect_peer_as_offerer` 会同时 offer
    （不支持）。当前协议无 session id / 角色协商，角色由调用方式显式决定；测试
    `alice.connect_peer("bob")` + `bob.accept_incoming`（`alice < bob`）与
    `zoe.connect_peer_as_offerer("alex")` + `alex.accept_incoming`（`zoe > alex`）都覆盖。
14. **`accept_incoming` 不跑四级回落引擎**：只应答入站请求，自己不会主动发起 L2/L3/L4。
    单次应答失败（如 accept 侧 L2 超时）后依赖发起方回落并继续等下一个入站请求；若发起
    方只尝试单级（`force_level`）且失败，`accept_incoming` 会在 `timeout` 后返回最后一次
    错误。`last_report()` 为 `None`（无报告）。
15. **`accept_incoming` 的 `timeout` 语义**：只限定**空闲时**等待入站请求的时间；
    收到请求后的应答最长 `ConnectConfig::timeout_for(level)`（L2 默认 5s / L3 5s /
    L4 8s）。若 `timeout` 小于该级超时，单次调用可能超过 `timeout` 才返回。多个候选
    （含 backlog 里预存的）**并发**尝试、先成功者胜，直到成功或所有尝试失败且
    `timeout` 到期。**有尝试在途时继续监听后续候选（可超过 `timeout`）**，否则桌面
    被控端 500ms 轮询下，发起方 ~10s 后才发的 `relay_token` 仍会被慢 L2 尝试堵住。
    读信令按 20ms 时间片释放 `Shared::signal` 锁，在途 RTC 尝试仍能回发 `rtc_answer`。
    回归用例：`tests/relay_mxpyrd_e2e.rs` 的
    `accept_incoming_does_not_block_relay_token_behind_slow_l2_answer` 与
    `accept_incoming_races_buffered_l2_offer_and_relay_token`（均按 500ms 轮询调用）。
16. **`accept_incoming` 与 stale offer**：同第 4 条的「无 session id」限制——上一次
    失败尝试残留的 `rtc_offer` 仍在 backlog / 信令队列里时，`accept_incoming` 会把它
    当作入站请求（无法区分新旧）。需要严格隔离时新建 `FlowClient`。
17. **L3 mxpyrd 的已知限制（WP19k）**：
    - 握手复用 `sglink_relay::mxpyrd` 的阻塞 `FrameIo` 助手（`spawn_blocking`）。若服务器
      接受 TCP 后一直不回应，助手的阻塞读没有自带超时：async 探针会按 L3 预算返回，
      但阻塞线程要等服务器 `pair_timeout` / socket 关闭才回收（最坏约 20–30s）。
    - 切中继后的阻塞 `Pipe` 由单线程持有并轮询（读超时 5ms，每轮先处理写请求）：写请求
      最迟约 5ms 被处理、读方向不受影响；对延迟极敏感的媒体路径应优先 L2/L4。
    - mxpyrd 是明文裸 TCP（9585 同端口），不支持 TLS。TLS 信令 endpoint（例如 nginx
      TLS 终结反代）下，mxpyrd 会连到 TLS 端口并失败 → `auto` 回退 legacy
      `wss://<proxy>/relay`（仍可用）；若服务端同时 `--legacy-relay off`，则这种
      TLS-only 反代部署下 L3 不可用（需要直连 9585 明文端口或后续增加 TLS 方案）。
    - legacy 端点被服务端关闭（404/405/410）时 offerer 本地生成随机 token（仅 mxpyrd
      有效）；此时 `legacy` 强制模式不可用，`auto` 若回退 legacy 也会失败（服务端已经
      没有旧 WS 可回退）。
    - 服务端旧 WS `/relay` 与 `/api/relay-token` 的最终删除/关闭由 `sglink-server` 的
      `--legacy-relay off` 控制（不在本 crate 范围）；本 crate 只保证客户端优先 mxpyrd、
      可回退、并能识别 404/405/410 后用本地 token 继续 mxpyrd。
    - `auto` 回退原因记录在 `FlowClient::last_relay_fallback()`，不写进
      `last_report()` 的成功 `AttemptRecord.detail`（成功时约定为 `None`）。
