<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-rtc

> SgLink WebRTC 传输（S2 / WP7c）：**webrtc 0.21.5（webrtc-rs）** 主实现，async + tokio。
> 对应 [连接与端口方案 v7 · L2 / L4](../../../docs/deploy/连接与端口方案-v7-四级回落.md)、
> [实施计划 v8 · S2 WP7c](../../../docs/ai/计划-v8-实施计划.md)、
> [调研-WebRTC选型与实施.md](../../../docs/ai/调研-WebRTC选型与实施.md)（选型结论 + 「S2 实施结果」）。
> 许可：AGPL-3.0-or-later。

## 1. 这一版做了什么

| 能力 | API |
|---|---|
| 配置：STUN `stun:<host>:9585`、TURN `turn:<host>:9586?transport=udp` + username/credential、`RTCIceTransportPolicy::{All, Relay}`、是否仅 DataChannel、UDP 绑定地址、通道 label/可靠性 | `RtcConfig`、`IceServer`、`Reliability` |
| v7 快捷配置 | `RtcConfig::loopback()` / `lan()` / `l2(host)` / `l4(host, user, pass)` / `l2_url(url)` / `l4_url(url, user, pass)` |
| 建立：offer/answer 交换（**非 trickle**：等 ICE gathering `Complete` 后返回含全部候选的 SDP），支持 offerer / answerer | `RtcPeer::create_offer()`、`accept_offer()`、`accept_answer()` |
| DataChannel：打开/关闭事件、文本/二进制收发、关闭 | `send_text()`、`send_bytes()`（别名 `send_binary()`）、`recv()`、`close()` |
| 事件：Connected / Disconnected / Failed / Closed、原始连接状态、ICE 状态、gathering 状态、ChannelOpen/Data/ChannelClose、TrackOpen | `PeerEvent` + `RtcPeer::recv() -> Option<PeerEvent>` |
| 媒体轨（可选 smoke）：`TrackLocalStaticSample` 发 Opus / H.264 样本；收端 `TrackRemote` | `RtcConfig::with_media(true)`、`add_opus_track()`、`add_h264_track()`、`SampleTrack::write_sample()`、`recv_track()` |
| 错误类型 | `PeerError`（`Webrtc` / `Sdp` / `NoPendingOffer` / `ChannelNotOpen` / `GatherTimeout` / `NoLocalDescription` / `MediaDisabled` / `NoRuntime`） |
| 命名兼容 | `RtcTransport` 是 `RtcPeer` 的别名 |

依赖变化：**移除 `str0m 0.26`**，改为 `webrtc = "=0.21.5"` + `rtc = "=0.21.5"`（webrtc-rs 低层
crate，媒体/编解码类型 + mock TURN 测试用的 STUN/TURN 协议类型）、`tokio`、`bytes`、
`async-trait`、`thiserror`。`Cargo.toml` 使用 webrtc 默认 features（`runtime-tokio` +
`crypto-ring`）。

## 2. 快速开始

```rust
use sglink_rtc::{PeerEvent, RtcConfig, RtcPeer};

async fn run() -> Result<(), sglink_rtc::PeerError> {
    // offerer
    let a = RtcPeer::new(RtcConfig::loopback()).await?;
    let offer = a.create_offer().await?; // 等 ICE gathering 完成，返回完整 SDP

    // answerer（另一任务 / 另一台设备）
    let b = RtcPeer::new(RtcConfig::loopback()).await?;
    let answer = b.accept_offer(&offer).await?;
    a.accept_answer(&answer).await?;

    // 两边各自循环 recv() 处理事件
    loop {
        match a.recv().await {
            Some(PeerEvent::ChannelOpen { label }) => {
                println!("channel {label} open");
                a.send_text("hello").await?;
                break;
            }
            Some(_) => continue,
            None => return Ok(()),
        }
    }
    Ok(())
}
```

**运行时要求**：`RtcPeer::new` 与所有 async 方法必须在 **tokio runtime** 内调用（webrtc-rs
的 `default_runtime()` 返回 `TokioRuntime`）。`RtcPeer` 是 `Send + Sync`，可 `Arc` 共享；
但 `recv()` 是单消费者（内部 `Mutex` 串行化，事件只交付一次）。webrtc-rs 的后台 driver
负责 ICE/DTLS/SCTP 推进，调用方只需 `recv()` / `send_*`。

### 2.1 `RtcConfig`

| 字段 | 默认（`RtcConfig::lan()`） | 说明 |
|---|---|---|
| `ice_servers: Vec<IceServer>` | 空 | STUN/TURN 列表；空 = 只用 host 候选 |
| `ice_transport_policy: RTCIceTransportPolicy` | `All` | `All`（host/srflx/relay）或 `Relay`（只用 TURN relay） |
| `data_channel_only: bool` | `true` | `false` 时注册 webrtc-rs 默认编解码器 + 默认 interceptor（媒体模式） |
| `channel_label: String` | `"sglink"` | offerer 创建 DataChannel 的 label |
| `ordered: bool` / `reliability: Reliability` | `true` / `Reliable` | `Reliable` / `MaxRetransmits(n)` / `MaxPacketLifetime(ms)` |
| `udp_addrs: Vec<String>` | `["0.0.0.0:0"]`（`loopback()` 为 `["127.0.0.1:0"]`） | 本地 UDP 绑定地址；`0.0.0.0:0` 由 webrtc-rs 按网卡展开 |
| `gather_timeout: Duration` | 10s | 等 ICE gathering 完成的上限 |
| `send_buffer_limit: Option<usize>` | `None`（不设上限） | DataChannel 发送缓冲上限；设置后 `send_*` 满时等待 |

`Default` 等同 `lan()`（绑定全部网卡、无 STUN/TURN、仅 DataChannel）。**本机测试请显式用
`RtcConfig::loopback()`**。

`IceServer`：`IceServer::stun(host)` → `stun:<host>:9585`；`IceServer::turn(host, user, pass)`
→ `turn:<host>:9586?transport=udp`；`stun_url(url)` / `turn_url(url, user, pass)` 用于自定义
URL/端口（`l2_url` / `l4_url` 快捷构造）。

### 2.2 `RtcPeer`

```rust
impl RtcPeer {
    pub async fn new(config: RtcConfig) -> Result<Self, PeerError>;

    pub fn config(&self) -> &RtcConfig;
    pub fn channel_label(&self) -> &str;
    pub fn is_connected(&self) -> bool;
    pub fn is_channel_open(&self) -> bool;
    pub fn is_closed(&self) -> bool;

    // 非 trickle 协商：gathering Complete 后才返回 SDP
    pub async fn create_offer(&self) -> Result<String, PeerError>;
    pub async fn accept_offer(&self, sdp: &str) -> Result<String, PeerError>;
    pub async fn accept_answer(&self, sdp: &str) -> Result<(), PeerError>;
    pub async fn local_description(&self) -> Option<String>;
    pub async fn remote_description(&self) -> Option<String>;

    pub async fn send_text(&self, text: &str) -> Result<(), PeerError>;
    pub async fn send_bytes(&self, data: &[u8]) -> Result<(), PeerError>;
    pub async fn send_binary(&self, data: &[u8]) -> Result<(), PeerError>; // 别名
    pub async fn recv(&self) -> Option<PeerEvent>;
    pub async fn close(&self) -> Result<(), PeerError>;

    // 媒体（需 data_channel_only == false）
    pub async fn add_opus_track(&self, label: &str) -> Result<SampleTrack, PeerError>;
    pub async fn add_h264_track(&self, label: &str) -> Result<SampleTrack, PeerError>;
    pub async fn recv_track(&self) -> Option<Arc<dyn TrackRemote>>;
}
```

要点：

- **一次协商**：当前每个 `RtcPeer` 只封装一轮 offer/answer（非 trickle、无重协商/ICE
  restart）。`create_offer` 内部创建主 DataChannel；answerer 的 DataChannel 由 webrtc-rs
  的 `on_data_channel` 回调给出，无需预先创建。
- **发送时机**：必须等到 `PeerEvent::ChannelOpen`（或 `is_channel_open()`）后才能
  `send_*`；否则返回 `PeerError::ChannelNotOpen`。`close()` 后同理。
- **`close()`**：关闭 DataChannel + `PeerConnection`，投递 `PeerEvent::Closed`，之后
  `recv()` 先排空已排队事件再返回 `None`；幂等。
- **非 trickle**：`create_offer` / `accept_offer` 等 `on_ice_gathering_state_change(Complete)`
  后取 `local_description().sdp`；超时返回 `PeerError::GatherTimeout`。
- **事件顺序**：连接状态先发原始 `ConnectionState(..)`，再对 `Connected` / `Disconnected`
  / `Failed` / `Closed` 发便捷事件；另有 `IceState(..)`、`IceGatheringState(..)`。

### 2.3 `PeerEvent`

```rust
pub enum PeerEvent {
    Connected, Disconnected, Failed, Closed,
    ConnectionState(RTCPeerConnectionState),
    IceState(RTCIceConnectionState),
    IceGatheringState(RTCIceGatheringState),
    ChannelOpen { label: String },
    Data { binary: bool, data: Vec<u8> },
    ChannelClose { label: String },
    TrackOpen { kind: RtpCodecKind },
}
```

`PeerEvent` 派生 `Debug + Clone + PartialEq + Eq`；`Data.data` 是完整消息字节（文本消息
`binary == false`，内容为 UTF-8 字节）。

### 2.4 媒体轨（可选 smoke）

```rust
use std::time::Duration;
use sglink_rtc::{RtcConfig, RtcPeer, RtpCodecKind, TrackRemoteEvent};

async fn media() -> Result<(), sglink_rtc::PeerError> {
    let cfg = RtcConfig::loopback().with_media(true); // data_channel_only = false
    let a = RtcPeer::new(cfg.clone()).await?;
    let b = RtcPeer::new(cfg).await?;

    let audio = a.add_opus_track("audio").await?;
    let video = a.add_h264_track("video").await?;
    let offer = a.create_offer().await?;
    let answer = b.accept_offer(&offer).await?;
    a.accept_answer(&answer).await?;

    // 协商完成后才能 write_sample（绑定前返回 Webrtc 错误）
    audio.write_sample(&[0xF8, 0xFF, 0xFE], Duration::from_millis(20)).await?;
    video.write_sample(&[0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21], Duration::from_millis(33)).await?;

    // webrtc-rs 的 on_track 在首个 RTP 包到达时触发，所以 recv_track() 要在写样本之后等
    if let Some(track) = b.recv_track().await {
        if let Some(TrackRemoteEvent::OnRtpPacket(packet)) = track.poll().await {
            println!("got {} bytes on {:?}", packet.payload.len(), track.kind().await);
        }
    }
    Ok(())
}
```

- `with_media(true)` 注册 webrtc-rs `register_default_codecs()`（Opus、H.264、VP8/VP9/AV1、
  PCMU/PCMA 等）+ `register_default_interceptors()`；`add_opus_track` 用 Opus PT 111，
  `add_h264_track` 用 H.264 PT 102（`packetization-mode=1, profile-level-id=42001f`），与默认
  注册项一致。
- `SampleTrack::write_sample(data, duration)`：`data` 为已编码 Opus 包 / H.264 Annex-B
  帧；webrtc-rs 负责 RTP 打包、序列号、时间戳。**本 crate 不做采集/编解码**。
- **`on_track` 在首个 RTP 包到达时才触发**（webrtc-rs 行为）：收端 `recv_track()` 会一直等到
  发端写入第一帧；发端写入前若 track 尚未 bind，`write_sample` 返回 `Webrtc` 错误，需重试。
- `TrackOpen { kind }` 事件与 `recv_track()` 同时产生；`TrackRemote` 的
  `poll()` 产生 `TrackRemoteEvent::{OnOpen, OnRtpPacket, OnEnded, ...}`。
- 媒体模式仍会创建主 DataChannel（`create_offer` 的 `m=application`）。

## 3. L2 / L4 如何配（v7 四级回落）

| v7 层级 | 配置 | ICE 行为 |
|---|---|---|
| L1 同网段 / Web host | `RtcConfig::lan()`（或 `loopback()` 做本机测试） | 只用 host 候选 |
| **L2 P2P** | `RtcConfig::l2("stun.example.com")` | `ice_servers = [stun:stun.example.com:9585]`，`RTCIceTransportPolicy::All`，**不带 TURN 凭据** → 只收集 host + srflx，不会收集 relay |
| L3 自研 TCP 中继 | 不经过本 crate（`sglink-link` 的 WS `/relay`） | — |
| **L4 TURN** | `RtcConfig::l4("turn.example.com", user, pass)` | `ice_servers = [turn:turn.example.com:9586?transport=udp]`，`RTCIceTransportPolicy::Relay` → **只用 relay 候选** |

- L2 失败 + L3 失败后，**重建一个 `RtcPeer`（新 ICE 会话）** 用 L4 配置；不要在 L2 的
  peer 上直接加 TURN 凭据（ICE 会直接走 TURN、绕过 L3）。
- 临时 TURN 凭据由服务端 `/api/turn-token` 提供（`sglink-server`）；本 crate 只消费
  `username` / `credential`。
- `RtcConfig::l4_url(format!("turn:{}?transport=udp", addr), user, pass)` 可用于自定义端口
  （mock TURN 测试即用此入口）；`turns:`（TURN/TLS）未验证。
- 端口：9585/UDP（STUN，L2）、9586/UDP（TURN relay，L4）、9585/TCP（信令 + L3）、
  9587（L1 native）——详见 v7 文档；本 crate 只涉及 9585/UDP 与 9586/UDP。

## 4. 测试

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home

cargo test -p sglink-rtc
cargo clippy -p sglink-rtc --all-targets -- -D warnings
cargo fmt -p sglink-rtc -- --check
```

| 文件 | 用例 | 断言 / 覆盖 | 实测耗时 |
|---|---|---|---|
| `tests/api.rs` | 6 个 | `RtcPeer`/`RtcConfig`/`PeerError` 为 `Send + Sync`；配置构造（loopback/lan/l2/l4/自定义 URL/媒体开关/可靠性）；未打开通道发送 → `ChannelNotOpen`；无 offer 调 `accept_answer` → `NoPendingOffer`；坏 SDP → `Sdp`；媒体关闭时 `add_*_track` → `MediaDisabled`；`close()` 后事件流以 `Closed` 结束 | 0.01s |
| `tests/loopback.rs` | `two_peers_loopback_data_channel` | A offer（`m=application` + `a=candidate:`）→ B answer（含候选）→ 双方 `ChannelOpen`/`Connected` → A→B `"hello"`、B→A `"world"` → 双向二进制 `[0,1,2,255]` / `[9,8,7]` → `close()` 幂等、`Closed` 收尾 | 0.03s |
| `tests/mock_turn.rs` | `data_channel_forced_relay_through_mock_turn` | 仓库内 mock TURN UDP relay；A 用 `l4_url(..., Relay)`（回环测试显式绑定 `127.0.0.1:0`），**offer 只含 `typ relay`（无 `typ host`/`typ srflx`）**；B 只用 host；`ChannelOpen` + 文本 `"via-turn"` 往返 + 二进制 `[1,2,3]` 往返（流量经 TURN relay 转发） | 2.05s |
| `tests/media.rs` | `static_sample_audio_and_video_tracks_loopback` | `with_media(true)`；A 加 Opus + H.264 轨 → offer 含 `m=audio`/`m=video`/`m=application` + `opus`/`H264`；B `recv_track()` 收到两条轨；A 写 Opus 包 / H.264 Annex-B 帧 → B `OnRtpPacket` 负载分别为原 Opus 包 / 去掉起始码的 NAL | 0.07s |
| doctest | 2 个 | `lib.rs` 快速示例、`peer.rs` `RtcPeer` 示例（`no_run`，只编译） | 1.07s |

最近一次 `cargo test -p sglink-rtc`（增量 5.2s）：**6 api + 1 loopback + 1 media + 1 mock_turn +
2 doctest 全部通过**（`9 passed` integration + `2 passed` doctest）。`cargo clippy -p sglink-rtc
--all-targets -- -D warnings` 干净；`cargo fmt -p sglink-rtc -- --check` 干净。

### 4.1 mock TURN 夹具说明

`tests/mock_turn.rs` 内置一个最小 TURN UDP relay（单客户端）：`Allocate`（首次无 nonce →
401 带 realm/nonce；认证后返回 `XOR-RELAYED-ADDRESS`）、`CreatePermission`、`ChannelBind`、
`Refresh`、`Send`/`Data` indication、`ChannelData` 转发，响应按固定 realm/密码加
`MESSAGE-INTEGRITY`。它**不校验权限与请求签名**，只用于验证 webrtc-rs TURN 客户端 +
`Relay` 策略的完整路径。

> 归属：协议交互思路参考 webrtc-rs 0.21.5 自带 `tests/data_channel_opens_without_keepalive_tick.rs`
> （MIT/Apache-2.0，Copyright webrtc-rs contributors），按本仓库需要重写为最小独立夹具；
> 若需在 `third_party/ATTRIBUTION.md` 登记，请由仓库维护者补充（本次写入范围不含该文件）。

## 5. 与 str0m 版本（WP7a）的差异

旧实现（str0m 0.26，同步 `poll(timeout)`）已整体替换并删除，旧测试已改写；不再同时保留
两套主实现。迁移对照：

| str0m 版本 | 本版（webrtc-rs） |
|---|---|
| `PeerConfig`（`bind_addr` / `advertised_addrs` / `channel_label` / `ordered` / `reliability`） | `RtcConfig`（`udp_addrs` / `channel_label` / `ordered` / `reliability` / ICE servers / policy / `data_channel_only`） |
| `RtcPeer::new(cfg) -> Result<Self>`（同步） | `RtcPeer::new(cfg).await`（async，tokio） |
| `create_offer(&mut self)` / `accept_offer(&mut self, sdp)` / `accept_answer(&mut self, sdp)` | 同名 async，`&self`；gathering 完成后返回/应用 SDP |
| `poll(timeout) -> Vec<PeerEvent>`（阻塞） | `recv().await -> Option<PeerEvent>`（事件流） |
| `send_text` / `send_binary` / `send` / `send_on`（同步，`ChannelId`） | `send_text` / `send_bytes` / `send_binary`（async）；单主通道，无 `ChannelId`/`send_on` |
| `close(&mut self)` | `close().await` |
| `PeerEvent::ChannelOpen { id, label }` / `Data { id, binary, data }` / `ChannelClose(id)` | `ChannelOpen { label }` / `Data { binary, data }` / `ChannelClose { label }` |
| `PeerEvent::IceState(..)` / `Connected` / `Closed` | 保留，并新增 `Disconnected` / `Failed` / `ConnectionState(..)` / `IceGatheringState(..)` / `TrackOpen { kind }` |
| `PeerError::Io` / `Rtc` / `Sdp` / `NoPendingOffer` / `NoOffer` / `ChannelNotOpen` / `SendBufferFull` | `PeerError::Webrtc` / `Sdp` / `NoPendingOffer` / `ChannelNotOpen` / `GatherTimeout` / `NoLocalDescription` / `MediaDisabled` / `NoRuntime` |
| 仅 host 候选、无 STUN/TURN/媒体 | STUN/TURN（内置客户端）、Relay 策略、媒体轨 smoke |

## 6. 限制与未验证

**已实现 / 已验证（本机）**

- 本机回环：offer/answer SDP 交换 → ICE → DTLS → SCTP → DataChannel 双向文本/二进制。
- mock TURN + `RTCIceTransportPolicy::Relay` 强制 relay 建连与 DataChannel 往返。
- 媒体轨 smoke：Opus + H.264 `TrackLocalStaticSample` → RTP → `TrackRemote`。
- 配置构造、错误路径、`close()` 事件流收尾。

**未验证 / 未封装**

- ❌ **真实 coturn**（9586/UDP + multiplex-peer 补丁）、真实 NAT 打洞、跨机链路、IPv6。
- ❌ **浏览器互通**（SDP/编解码/ICE 与 Chromium/Firefox/Safari 的互操作未测）。
- ❌ 媒体：真实编码器（openh264/Opus 编码）接入、NACK/PLI 恢复、GCC/TWCC 调参、
  抖动缓冲/音画同步；`TrackLocalStaticSample` 只做了本机最小 smoke。
- ❌ **trickle ICE**、ICE restart、重协商（renegotiation）、`set_configuration`、统计 API。
- ❌ 多 DataChannel 路由（当前只保留一个主通道）；`send_on` 未提供。
- ❌ `turns:`（TURN/TLS）与 TURN/TCP；`udp_addrs` 的网卡过滤/枚举策略未单独封装
  （可直接给具体地址，或依赖 webrtc-rs 对 `0.0.0.0:0` 的展开）。
- ⚠️ `tests/mock_turn.rs` 约 2s（TURN Allocate/ChannelBind 建连；A 显式绑定 `127.0.0.1:0`，若绑 `0.0.0.0:0` 会按全部网卡展开、约 10s）；其他测试均 < 0.1s。
- ⚠️ 媒体轨 `on_track` 依赖首个 RTP 包触发；`recv_track()` 需与写样本并发/先后配合
  （见 §2.4）。

## 7. 构建 / 依赖（本机实测）

| 场景 | 耗时 | 备注 |
|---|---|---|
| `cargo check -p sglink-rtc --lib`（首次拉 webrtc-rs 依赖 + check） | **50.84s** | 之后增量 check 约 1s |
| `cargo test -p sglink-rtc --test api --test loopback`（首次编译/链接测试） | **1m12s** | 含 webrtc-rs 全量 debug 构建；随后增量测试编译 4–9s |
| `cargo test -p sglink-rtc`（首次全量，含编译） | **20.4s** | 含 8.7s 编译；当时 mock TURN 尚未改回环绑定（9.87s），优化后同场景约 12–13s |
| `cargo test -p sglink-rtc`（增量、已构建） | **5.2s** | mock TURN 2.05s + 其余 ~0.1s + doctest 1.14s |
| `cargo clippy -p sglink-rtc --all-targets -- -D warnings`（增量） | **2.5–5.4s** | 干净（exit 0）；受并行构建锁影响 |
| 依赖数（`cargo tree -p sglink-rtc` 去重，含 dev） | **171** | 纯 normal 依赖 164；探针（含 anyhow/env_logger 等）为 194 |

> 编译耗时受同机并行构建影响（其他 crate 也在编译）；量级供参考。
> webrtc-rs 的 `rtc-*` 系列 + `ring` 占了大头；本 crate 自身代码很薄。
> `Cargo.lock` 由 cargo 自动更新（新增 `webrtc` / `rtc` 及 `rtc-*` 等；移除 `str0m`）。

## 8. 复现命令

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home

cargo test -p sglink-rtc
cargo test -p sglink-rtc --test mock_turn -- --nocapture   # 约 2s
cargo test -p sglink-rtc --test media -- --nocapture
cargo clippy -p sglink-rtc --all-targets -- -D warnings
cargo fmt -p sglink-rtc -- --check
```
