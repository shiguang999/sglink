# 调研 · WebRTC spike（WP7a）：Rust 选库 + 两 peer 回环 DataChannel

> 2026-12-24 · WP7a（task-7）· owner：webrtc-spike
> 相关：[计划-v8-实施计划.md](计划-v8-实施计划.md) §7 · [连接与端口方案-v7-四级回落.md](../deploy/连接与端口方案-v7-四级回落.md) L2/L4 · [技术框架选型-v5-全平台与音视频.md](技术框架选型-v5-全平台与音视频.md) §3.4
> 代码：`packages/core/sglink-rtc/`（`PeerConfig` / `RtcPeer` / `PeerEvent` + 两 peer 回环测试）

---

## 0. 结论（TL;DR）

1. **本 crate 已落地：`str0m 0.26.0`**（纯 Rust、sans-IO）+ `aws-lc-rs` 加密后端。
   真实 UDP socket 两 peer 本机回环已跑通：交换 SDP（`str0m` 0.26 把 host 候选直接写进 SDP）
   → ICE → DTLS → SCTP → DataChannel 打开 → 文本/二进制双向收发。
   `cargo test -p sglink-rtc`：**5 个测试 + 1 个 doctest 全绿**，回环测试整体 **~0.4s**（含 ICE/DTLS/SCTP 建连与消息往返）；
   `cargo clippy -p sglink-rtc --all-targets -- -D warnings` 干净；`cargo fmt --check` 干净。
2. **另外两家也做了临时探针（不在仓库）**：
   - **`webrtc 0.21.5`（webrtc-rs）**：官方 in-process 回环 + mock TURN 测试 **4/4 通过**
     （其中 2 个用例强制 `RTCIceTransportPolicy::Relay` 经 mock TURN 中继）。干净编译 **1m29s**（debug=0，
     `cargo test --no-run`），194 个依赖（含探针 dev-deps），target 502MB。
   - **`datachannel 0.16.1`（libdatachannel 的 Rust 绑定，`vendored` 构建 C++）**：官方 `local` 回环
     （host 候选、无 STUN）**通过**（1.10s）；编译 3m38s（debug=0），92 个依赖。
   - **三家都成功跑通本机 DataChannel 回环，没有“编译失败/不可用”的库**；差别在能力覆盖与成本。
3. **选型建议：S2 主选 `webrtc 0.21.5`（webrtc-rs）**，`str0m 0.26.0` 作为纯 Rust 轻量备选保留。
   - 决定性因素：v7 的 **L4 TURN 是 Web 端唯一兜底**；**纯 Rust 里只有 webrtc-rs 内置 TURN 客户端**且本轮用
     mock TURN 实测通过（`turn:host:port?transport=udp`）。同时它内置 STUN/ICE 收集、DataChannel、
     RTP 媒体轨、NACK/RTX/TWCC/GCC/jitter buffer，async 接口契合现有 tokio 栈。
     （`datachannel`/libdatachannel 也支持 TURN，但本轮未测，且无 GCC/TWCC，见 §3.2。）
   - `str0m` 轻、sans-IO、GCC 对齐 libwebrtc（2026-10）；但**没有 TURN 客户端、没有 STUN srflx 收集、
     没有 NIC 枚举**，S2/S3 要自己补（本轮未验证）——正好压在 L4 关键路径上。
   - `datachannel`：能构建、能回环，但绑定版本 0.16.1 落后（2026-07）、C++ 交叉编译（Android/iOS/Windows）
     与 MPL-2.0 许可要评估；**没有 GCC/TWCC 拥塞控制**，不适合做需要自适应码率的主选。
4. **v7 四级回落**：L2 阶段只给 STUN、**不发 TURN 凭据**（webrtc-rs 用 `RTCIceTransportPolicy::All` + 无 TURN
   server，就不会收集 relay 候选）；L2 失败 + L3 失败后**重建 PeerConnection/ICE**，带 `turn:…:9586?transport=udp`
   凭据（可 `RTCIceTransportPolicy::Relay` 强制走中继）；Web 端兜底同理。**真实 coturn（multiplex-peer 9586/UDP）
   未验证**，是 S2/S3 的必做联调项。

---

## 1. 三家对比（能力 / 成本 / 本轮证据）

| 维度 | **str0m 0.26.0**（本 crate） | **webrtc 0.21.5**（webrtc-rs） | **datachannel 0.16.1**（libdatachannel 绑定） |
|---|---|---|---|
| 实现 | 纯 Rust，sans-IO | 纯 Rust（`rtc` / `rtc-ice` / `rtc-dtls` / `rtc-turn` / `rtc-interceptor` 等模块） | Rust 绑定 + C++ libdatachannel |
| License | MIT OR Apache-2.0 | MIT/Apache-2.0 | MPL-2.0（绑定与 libdatachannel） |
| 本轮回环 | ✅ 本 crate，~0.4s | ✅ 官方 in-process 测试 4/4（含 2 个 TURN） | ✅ 官方 `local` 测试 1/1（1.10s） |
| 依赖数（`cargo tree` 去重，含探针 dev-deps） | **90** | 194 | 92 |
| 冷编译（debug=0，`cargo test --no-run`） | **1m42s** / target 388MB | **1m29s** / target 502MB | 3m38s（`cargo build` vendored）/ 387MB |
| 冷编译（默认 debug info，`cargo test --no-run`） | 3m02s / target 976MB | 未单独测 | 未单独测 |
| ICE | ✅ 内置 ICE agent；host/srflx/prflx/relay 候选类型都支持 | ✅ 内置，且**自动收集** host/srflx/relay | ✅ 内置（libjuice） |
| STUN | ICE 内建 STUN 连通性检查；**无 srflx 收集器**（要自己发 Binding） | ✅ `RTCIceServer { urls: ["stun:…"] }` | ✅ `ice_servers` 支持 `stun:` |
| TURN | ❌ **无内置 TURN 客户端**；`Candidate::relayed` 可用，但 Allocate/ChannelBind/Refresh 要自己接（`turn 0.17.4` 等） | ✅ **内置**（`rtc-turn`）；本轮 mock TURN relay 实测通过；`turn:` UDP/TCP，`turns:` TLS 需 `turn-tls` feature | ✅ libdatachannel 支持 RFC 8656 TURN（本轮未测） |
| DataChannel | ✅（本轮实测，文本+二进制） | ✅（本轮实测） | ✅（本轮实测） |
| RTP 媒体轨（H.264/Opus） | ✅ RTP 级 API：`Writer`/`StreamTx::write_rtp`、`StreamRx`、`Event::RtpPacket`；`enable_h264` / `enable_opus`、packetize/depacketize | ✅ `TrackLocalStaticRTP` / `TrackRemote`、`MediaEngine::register_default_codecs()` 含 Opus/H264/VP8/VP9/AV1 等 | ✅ 可选 `media` feature（`RtcTrack`/`TrackHandler`，本轮未开） |
| 拥塞控制 | ✅ **GCC + TWCC**（`docs/BWE.md`，对齐 libwebrtc 2026-10）、pacer、NACK、RTX、simulcast | ✅ `rtc-interceptor` 有 GCC（`Gcc`）、TWCC / RFC8888、pacing、NACK、RTX、flexfec、jitter buffer；**`register_default_interceptors` 默认不含 GCC**，需显式 `configure_congestion_control` | ❌ 未见 GCC/TWCC/NACK/FEC（README 与绑定源码；libdatachannel 定位传输层） |
| 抖动缓冲 | ❌（自研） | ✅ `rtc-interceptor` 的 jitterbuffer | ❌（自研） |
| 采集/编解码 | ❌（本来就要自接） | ❌（本来就要自接） | ❌（本来就要自接） |
| 浏览器互通 | ✅ 标准 SDP（chat 示例）；本轮未对真浏览器 | ✅ 大量 examples/tests；本轮未对真浏览器 | ✅ 官方称兼容 Firefox/Chromium/Safari；本轮未测 |
| 异步/运行时 | 同步 sans-IO，**自己驱动 socket/事件循环**（本 crate 已封装） | async，`webrtc::runtime` 抽象（tokio/smol/mock）；`PeerConnectionBuilder` + `PeerConnectionEventHandler` | C++ 回调（Rust trait handler），后台线程 |
| 主要风险 | TURN/STUN 收集要自己写；无 jitter buffer | 依赖多、API 较冗长、0.21 刚做 runtime 重构；真实 coturn 未测 | C++ 构建/交叉编译；版本落后；无拥塞控制 |

> 版本说明：`webrtc` 的 `0.22.0-alpha.1` 是 pre-release，按规范未使用；选 `0.21.5`（当前 stable）。
> `str0m` 的默认 features 带 `examples`（会拉 `rouille` 等 HTTP 示例依赖），本 crate 用
> `default-features = false, features = ["aws-lc-rs"]`。

---

## 2. 本 crate 实现（`packages/core/sglink-rtc`，str0m 0.26.0）

### 2.1 为什么先用 str0m 做落地

- 纯 Rust、sans-IO、依赖少（90）；`Rtc` 是 `&mut self` 状态机，没有内部线程/锁，容易做确定性回环测试；
- `str0m` 0.26 会把本地 host 候选直接写进 SDP 的 `a=candidate` 行，回环只需交换一个 SDP 字符串，
  不需要额外的 trickle 信令（先验证 ICE/DTLS/SCTP 主链路）；
- 它的 GCC/TWCC BWE 与 libwebrtc 对齐，是后续弱网/自适应码率的有力候选；
- 但 TURN 是缺口：所以**本 crate 是“可运行的 spike”，不是最终生产选型**。综合建议见 §0/§4。

### 2.2 API 形状

```rust
// packages/core/sglink-rtc/src/lib.rs 重导出
pub use peer::{PeerConfig, PeerError, PeerEvent, Reliability, RtcPeer};

pub struct PeerConfig {
    pub bind_addr: SocketAddr,            // 默认 127.0.0.1:0
    pub advertised_addrs: Vec<SocketAddr>,// 写进 SDP 的 host 候选；空=用实际绑定地址
    pub channel_label: String,            // 默认 "sglink"
    pub ordered: bool,                    // 默认 true
    pub reliability: Reliability,         // Reliable / MaxRetransmits / MaxPacketLifetime
}
// PeerConfig::loopback() / new(addr) / with_channel_label() / with_reliability() / with_advertised_addrs()

impl RtcPeer {
    pub fn new(config: PeerConfig) -> Result<Self, PeerError>;
    pub fn local_addr(&self) -> SocketAddr;
    pub fn is_connected(&self) -> bool;
    pub fn channel_id(&self) -> Option<ChannelId>;

    pub fn create_offer(&mut self) -> Result<String, PeerError>;      // SDP（含 a=candidate）
    pub fn accept_offer(&mut self, sdp: &str) -> Result<String, PeerError>;
    pub fn accept_answer(&mut self, sdp: &str) -> Result<(), PeerError>;

    pub fn poll(&mut self, timeout: Duration) -> Result<Vec<PeerEvent>, PeerError>;

    pub fn send_text(&mut self, text: &str) -> Result<(), PeerError>;
    pub fn send_binary(&mut self, data: &[u8]) -> Result<(), PeerError>;
    pub fn send(&mut self, binary: bool, data: &[u8]) -> Result<(), PeerError>;
    pub fn send_on(&mut self, id: ChannelId, binary: bool, data: &[u8]) -> Result<(), PeerError>;
    pub fn close(&mut self);
}

pub enum PeerEvent {
    Connected,
    IceState(IceConnectionState),
    ChannelOpen { id: ChannelId, label: String },
    Data { id: ChannelId, binary: bool, data: Vec<u8> },
    ChannelClose(ChannelId),
    Closed,
}

pub enum PeerError {
    Io(std::io::Error), Rtc(str0m::RtcError), Sdp(String),
    NoPendingOffer, NoOffer, ChannelNotOpen, SendBufferFull,
}
```

实现要点：

- **事件循环**：`poll(timeout)` 先 `drain_outputs()`；然后按
  `min(str0m 下一 timeout, 调用方 deadline)` 设 `UdpSocket` read timeout，`recv_from` →
  `Receive::new` → `Input::Receive` / `Input::Timeout` → `handle_input` → 再排空 `poll_output`。
  `Output::Transmit` 直接 `send_to`；`Output::Event` 映射为 `PeerEvent`；`Output::Timeout` 记录下个定时器。
  严格遵循 str0m 的 **single-mutation invariant**（每次 mutation 后 drain 到 `Timeout` 再做下一次）。
- **SDP 交换**：`create_offer` 只建一个 DataChannel（label/ordered/reliability 可配），
  返回的 SDP 含 host 候选；`accept_offer` 返回 answer（同样含候选）；`accept_answer` 应用。
- **发送**：必须已收到 `ChannelOpen`；`Channel::write` 返回 `false` 时返回 `SendBufferFull`（先 poll 再重试）。
- **阻塞模型**：`poll` 阻塞当前线程（内部 UDP read timeout），单个 `RtcPeer` 不要跨线程并发用；
  两 peer 回环用两线程。后续接 tokio 时可把 `poll` 放到 `spawn_blocking` 或改 async。
- **未封装**：trickle 候选（后续可 `Rtc::add_local_candidate` + 自定义信令）、多通道路由（`send_on` 留口）、
  媒体轨、STUN/TURN、NIC 枚举、ICE restart/重连、统计事件。

### 2.3 回环测试与结果

`packages/core/sglink-rtc/tests/loopback.rs`：两线程 + 真实 `127.0.0.1:0` UDP socket。

1. A `create_offer()`（`"sglink"` DataChannel；断言 SDP 含 `m=application` 和 `a=candidate:`）→ 发给 B；
2. B `accept_offer()` → 回 answer（断言含 `a=candidate:`）→ A `accept_answer()`；
3. 双方 `poll` 直到 `ChannelOpen`（隐含 ICE+DTLS+SCTP 就绪）；
4. A `"hello"` → B `"world"`；A 二进制 `[0,1,2,255]` → B `[9,8,7]`；
5. 断言两边都收到 `Connected`、`ChannelOpen`，各收到 2 条 `Data`。

实测（本机，macOS / Apple Silicon，rustc 1.100.1，`CARGO_HOME=/tmp/cargo-home`）：

```
$ cargo test -p sglink-rtc
running 4 tests                       # tests/api.rs
test accept_answer_without_offer_is_rejected ... ok
test config_builders_are_applied ... ok
test malformed_offer_is_reported_as_sdp_error ... ok
test send_before_channel_open_is_rejected ... ok
test result: ok. 4 passed; 0 failed; finished in 0.10s

running 1 test                        # tests/loopback.rs
test two_peers_loopback_data_channel ... ok
test result: ok. 1 passed; 0 failed; finished in 0.41s

Doc-tests sglink_rtc
test packages/core/sglink-rtc/src/lib.rs - (line 12) - compile ... ok
test result: ok. 1 passed; 0 failed
```

- `cargo clippy -p sglink-rtc --all-targets -- -D warnings`：**通过**（exit 0，无 warning）。
- `cargo fmt -p sglink-rtc -- --check`：**通过**。
- **已知库警告**：macOS 链接 `aws-lc-rs` 汇编时 `ld: could not create compact unwind for _sha3_keccak4_f1600…`
  （rustc `linker_messages` 警告，来自 `aws-lc-rs` 的汇编符号，非本 crate 代码；仅 `cargo test` 链接阶段出现，
  clippy 不出现）。不影响测试结果；如要消除可换 `str0m` 的 `rust-crypto` 后端或加链接参数，本轮未处理。

### 2.4 构建耗时 / 体积（粗略）

| 场景 | 耗时 | 产物 |
|---|---|---|
| 首次 `cargo check -p sglink-rtc`（含拉依赖、aws-lc-sys C 编译） | 1m33s | — |
| 干净 target，`CARGO_PROFILE_DEV_DEBUG=0 cargo test -p sglink-rtc --no-run` | **1m42s** | target 388MB |
| 干净 target，默认 debug info，`cargo test -p sglink-rtc --no-run` | 3m02s | target 976MB |
| 增量 `cargo test -p sglink-rtc`（改完代码后） | 2.5s 编译 + 4.4s 运行 | — |
| 依赖数 | 90（`cargo tree -p sglink-rtc` 去重） | — |

> 数字受同机并行构建影响（本轮其他 agent 也在编译）；量级供参考。
> `str0m` 自身 rlib ~241MB（debug 默认），aws-lc-rs 的 C 编译占了大头。

---

## 3. 其它库的试用记录

> 探针都在 `/tmp` 的临时工程里做，未写入仓库（避免引入第三方测试代码的归属登记与额外依赖）。

### 3.1 `webrtc 0.21.5`（webrtc-rs）—— 验证通过（含 TURN）

做法：临时工程 `/tmp/webrtc-probe`，直接运行 webrtc-rs 仓库自带的
`tests/data_channel_opens_without_keepalive_tick.rs`（in-process 两个 `PeerConnection`，
`with_udp_addrs(["127.0.0.1:0"])`，host 回环 + 内置 mock TURN relay 两种场景）。

```
running 4 tests
test test_data_channel_opens_promptly_through_turn_with_a_slow_on_data_channel ... ok
test test_data_channel_opens_promptly_through_turn_with_long_ice_keepalive ... ok
test test_data_channel_opens_promptly_with_a_slow_on_data_channel ... ok
test test_data_channel_opens_promptly_with_long_ice_keepalive ... ok
test result: ok. 4 passed; 0 failed; finished in 10.17s
```

- 其中 2 个用例 `RTCIceServer { urls: ["turn:127.0.0.1:<port>?transport=udp"], username, credential }` +
  `RTCIceTransportPolicy::Relay`，经 mock TURN relay（Allocate/CreatePermission/ChannelBind/Send/Data）建连成功。
- 编译：干净 target、debug=0 下 `cargo test --test … --no-run` **1m29s**；target 502MB；`cargo tree` 去重 194
  （含探针 dev-deps：anyhow/async-trait/env_logger/rtc；纯 `cargo build` 首轮 1m27s / target 413MB）。
- 代码量：官方测试文件 416 行（含 mock TURN server 约 200 行）；说明 API 可用，但样板不少。

**API 形状（0.21 的 async + runtime 抽象）**：

```rust
let runtime = webrtc::runtime::default_runtime().unwrap();       // runtime-tokio
let mut media = MediaEngine::default();
media.register_default_codecs()?;                                // Opus/H264/VP8/VP9/AV1/...
let registry = register_default_interceptors(Registry::new(), &mut media)?;

let pc = PeerConnectionBuilder::new()
    .with_configuration(
        RTCConfigurationBuilder::new()
            .with_ice_servers(vec![RTCIceServer { urls: vec!["turn:host:9586?transport=udp".into()], username, credential }])
            .with_ice_transport_policy(RTCIceTransportPolicy::Relay)   // L4 强制中继；L2 用 All 且不给 TURN
            .build())
    .with_media_engine(media)
    .with_interceptor_registry(registry)
    .with_handler(Arc::new(MyHandler { /* on_data_channel / on_ice_gathering_state_change / on_connection_state_change */ }))
    .with_runtime(runtime)
    .with_udp_addrs(vec!["127.0.0.1:0".into()])
    .build().await?;

// offerer
let dc = pc.create_data_channel("sglink", None).await?;
let offer = pc.create_offer(None).await?;
pc.set_local_description(offer).await?;
// 等 handler 的 ICE gathering Complete → pc.local_description().await → sdp → 信令
pc.set_remote_description(RTCSessionDescription::answer(answer_sdp)?).await?;
while let Some(ev) = dc.poll().await {
    match ev {
        DataChannelEvent::OnOpen => { dc.send_text("hello").await?; }
        DataChannelEvent::OnMessage(msg) => { /* msg.data */ }
        _ => {}
    }
}

// answerer: set_remote_description(offer) → create_answer → set_local_description → 等 gathering →
// handler::on_data_channel(dc) 拿 Arc<dyn DataChannel> → poll() 事件
```

**能力（源码/文档确认）**：

- ICE/STUN/TURN：`RTCIceServer` 支持 `stun:` / `turn:` / `turns:`；`RTCIceTransportPolicy::{All, Relay}`；
  TURN 客户端在 `rtc-turn`（UDP/TCP；`turns:` TLS 需 `turn-tls` feature，默认关）。**mock TURN 实测通过**。
- DataChannel：`RTCDataChannelInit { ordered, max_packet_life_time, max_retransmits, … }`，可做 unreliable/unordered。
- 媒体：`MediaEngine::register_default_codecs()` 注册 Opus、G722、PCMU/PCMA、VP8/VP9/H264/AV1 等；
  `TrackLocalStaticRTP` / `TrackRemote`、`RtpTransceiver`。本轮**未**做媒体收发实测。
- 拥塞控制：`rtc-interceptor` 有 GCC（`Gcc`）、TWCC、RFC8888、pacing、NACK、RTX、flexfec、jitter buffer；
  **`register_default_interceptors` 不含 GCC**（默认只有 NACK/RTCP reports/TWCC receiver），
  需要显式 `configure_congestion_control(registry, Gcc::default(), CongestionFeedback::Twcc, &mut media)?`。
- 风险：0.21 是较新的 runtime 重构版本，API 与老示例差异大；真实 coturn / 浏览器互通未测。

### 3.2 `datachannel 0.16.1`（libdatachannel Rust 绑定）—— 回环通过，不推荐主选

做法：临时工程 `/tmp/datachannel-probe`，`features = ["vendored"]`（cmake 构建 libdatachannel + 依赖），
运行其 `tests/local.rs`（in-process 两个 `RtcPeerConnection`，SDP + trickle 候选回调，DataChannel PING/PONG）。
为纯本机回环，把原测试里的 `stun:stun.l.google.com:19302` 改成空列表（只用 host 候选）。

```
test test_connectivity ... ok
test result: ok. 1 passed; 0 failed; finished in 1.10s
```

- 构建：`cargo build`（vendored，debug=0）**3m38s**；target 387MB；`cargo tree` 去重 92（含 dev-deps）。
  需要 cmake + C/C++ 工具链；`vendored` 会一起编依赖。交叉编译 Android/iOS/Windows 的构建矩阵是后续成本。
- API：`RtcPeerConnection::new(&RtcConfig, handler)`，handler trait 回调 `on_description` / `on_candidate` /
  `on_data_channel` / `on_message`；`RtcDataChannel::send`。候选通过回调 trickle 交换（需要自己攒信令）。
- 能力：ICE/STUN/TURN（`RtcConfig::ice_servers` 接受 `stun:`/`turn:` 字符串；`enable_ice_tcp`、
  `ice_transport_policy`）；DataChannel 实测；媒体需开 `media` feature（`RtcTrack`/`TrackHandler`，本轮未开/未测）。
  **未见 GCC/TWCC/NACK/FEC/抖动缓冲**（Rust 绑定源码与 README 未提供，libdatachannel 定位为传输层）——
  自适应码率要自己在上层做，或接受固定码率。
- 许可：绑定与 libdatachannel 都是 MPL-2.0（文件级 copyleft），与 AGPL 项目兼容但需注意分发合规。
- 结论：能作为“libdatachannel 生态”备选（尤其如果已有 C++ 代码/需要它的 TURN 实现），但不适合作为 SgLink 主选。

### 3.3 失败原因

- **没有库因编译/回环失败**。`webrtc-rs` 一开始按旧印象以为会 5–10 分钟，实测 debug=0 下 ~1.5–2 分钟；
  `datachannel` 的 vendored C++ 构建 3m38s 可过。`webrtc` 0.22.0-alpha.1 未用（pre-release 规范）。
- `str0m` 的“失败点”是能力缺口（无 TURN/STUN 收集），不是可用性失败。

---

## 4. 对 v7 四级回落（L2 P2P / L4 TURN 9586）的建议

### 4.1 映射到 WebRTC API

| v7 层级 | 做法 | webrtc-rs 0.21.5 | str0m 0.26.0（若要继续用） |
|---|---|---|---|
| L1 局域网 | native 走现有 9587；Web 端走 host candidate | 同一次 ICE 里 host + srflx 一起收（`All`） | 需自己枚举 NIC，加 `Candidate::host` |
| **L2 P2P** | 只给 STUN（9585/UDP）**不给 TURN 凭据**；3–5s 超时 | `RTCIceServer { urls: ["stun:host:9585"] }`，`RTCIceTransportPolicy::All`；无 TURN server 就不会有 relay 候选 | 自己发 STUN Binding 拿 srflx → `Candidate::server_reflexive`；host 候选自己枚举 |
| L3 自研 TCP 中继 | 9585/TCP，native 专用，不进 WebRTC 栈 | 不涉及（`sglink-link`） | 不涉及 |
| **L4 TURN** | 重建 PeerConnection/ICE，带 `turn:host:9586?transport=udp` 凭据 | `RTCIceServer { urls: ["turn:…:9586?transport=udp"], username, credential }` + `RTCIceTransportPolicy::Relay`（或 `All`，但 L2 已失败，Relay 更可控） | ❌ 无内置；需 `turn 0.17.4` client 或自写 Allocate/CreatePermission/ChannelBind/Refresh，再把发往 relay 的 UDP 包封装/解封装——**未验证** |

### 4.2 具体建议

1. **S2 主选 webrtc-rs 0.21.5**：把 `sglink-rtc` 的内部实现换成 `webrtc`（保留 `PeerConfig`/`RtcPeer` 语义，
   或提供 async API；`PeerEvent` 映射保持不变），先跑通：
   - L2：`stun:9585` + host 回环（本机）→ 真实两台机器跨 NAT；
   - 媒体：H.264/Opus track 收发（先同机，再浏览器）；
   - 真实 **coturn 9586/UDP** 的 L4（含 multiplex-peer 补丁；`--no-tcp` 避免占 9585/TCP）。
2. **如果决定继续用 str0m**（纯 Rust、轻、GCC 强）：把 **TURN 客户端集成**作为 S2 第一个任务并设时间盒；
   可评估 `turn 0.17.4` 的 `client`（`allocate` / `send_binding_request` / `relay_conn`），或按 v7 需求写最小
   TURN 客户端（Allocate + Refresh + CreatePermission + ChannelBind/Send/Data）。若 1–2 天内验证不通，
   立即切 webrtc-rs（回环 + TURN 已验证，风险最低）。
3. **L2 不要带 TURN 凭据**：v7 明确“L2 阶段禁用 TURN”，否则 ICE 会直接走 TURN 绕过 L3。用
   `RTCIceTransportPolicy::All` + 仅 STUN server 即可；只有 L4 重建时才把 `turn:` 加进 `ice_servers`
   （或直接 `Relay`）。
4. **端口**：9586/UDP 仅 L4 使用；L2 只用 9585/UDP（STUN）；L3 9585/TCP；9587 L1 native。
   `turns:`（TURN/TLS）按 v7 后置；本轮未验证。
5. **Web 客户端**（S3）：浏览器原生 `RTCPeerConnection`，信令与 native 共用 SDP/ICE；L4 是 Web 端唯一兜底，
   所以 **coturn 9586/UDP 的真实联调必须排在 Web 端之前**。

### 4.3 若 S2 用 webrtc-rs，需注意

- 默认 `register_default_interceptors` **不开 GCC**；做自适应码率要显式
  `configure_congestion_control(…, Gcc::default(), CongestionFeedback::Twcc, &mut media)`，否则只有 TWCC 反馈、
  没有发送端码率控制。
- `with_udp_addrs` 控制绑定地址（回环用 `127.0.0.1:0`；生产用 `0.0.0.0:0` / 指定网卡）。
- DataChannel 的输入事件可用 `RTCDataChannelInit { ordered: false, max_retransmits: Some(0) }`（不可靠无序）；
  文本/剪贴板用可靠有序通道。
- API 较新、样板多：建议在 `sglink-rtc` 里做一层 `RtcPeer`/`PeerConfig` 封装，隔离 `webrtc` 的 handler/async 细节。

---

## 5. 未验证 / 风险 / 遗留

- **未验证**：真实 NAT 打洞、真实 coturn（9586/UDP + multiplex-peer）、IPv6、浏览器互通、真实跨机链路。
- **未验证**：媒体轨实际收发（H.264/Opus）；本 crate 只做了 DataChannel；webrtc-rs 只跑了官方 DataChannel 测试
  （能力从源码/文档确认）。
- **未验证**：webrtc-rs 的 TURN 只对 mock TURN relay 验证（非 coturn）；`turns:`（TURN/TLS）未验证。
- **未验证**：str0m 的 STUN srflx / TURN relay 集成；`turn 0.17.4` 与 str0m 的胶水未写。
- **未做**：多通道、trickle 候选、ICE restart/重连、统计、拥塞控制调参、AEC/NS/AGC、采集/编解码。
- **已知限制**：str0m 无自适应 jitter buffer、无 ULPFEC（Opus in-band FEC / RED 有）；webrtc-rs 有 jitterbuffer/flexfec。
- **构建警告**：macOS 链接 aws-lc-rs 的 `linker_messages` 警告（非本 crate；见 §2.3）。
- **许可**：str0m / webrtc-rs 为 MIT/Apache-2.0；datachannel + libdatachannel 为 MPL-2.0（如选它需登记/合规）。
- **Cargo.lock**：为 `sglink-rtc` 新增 `str0m` 等依赖，cargo 自动更新了根 `Cargo.lock`（未改根 `Cargo.toml`）。

---

## 6. 复现

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home

# 本 crate（str0m 回环 + API 测试 + doctest）
cargo test -p sglink-rtc
cargo clippy -p sglink-rtc --all-targets -- -D warnings
cargo fmt -p sglink-rtc -- --check

# 干净构建计时
CARGO_TARGET_DIR=/tmp/sglink-rtc-d0 CARGO_PROFILE_DEV_DEBUG=0 cargo test -p sglink-rtc --no-run

# webrtc-rs 探针（临时工程，未入库）：/tmp/webrtc-probe
#   依赖 webrtc = "=0.21.5" + tokio + futures + rtc/anyhow/async-trait/env_logger(dev)
#   测试文件 = webrtc-0.21.5 crate 的 tests/data_channel_opens_without_keepalive_tick.rs（原样）
cargo test --test data_channel_opens_without_keepalive_tick -- --test-threads=1

# datachannel 探针（临时工程，未入库）：/tmp/datachannel-probe
#   依赖 datachannel = { version = "=0.16.1", features = ["vendored"] } + crossbeam-channel/env_logger(dev)
#   测试文件 = datachannel-0.16.1 crate 的 tests/local.rs（STUN 列表改为空，纯 host 回环）
cargo test --test local -- --nocapture
```

---

## 7. S2 实施结果（WP7c，2026-12-25）

> 本节为 S2 追加；上文 §0–§6 为 WP7a spike 时的记录，保留不改。
> 代码：`packages/core/sglink-rtc/`（`RtcConfig` / `RtcPeer` / `PeerEvent` / `PeerError` /
> `SampleTrack` + 回环 / mock TURN / 媒体 smoke 测试）；详见
> [`packages/core/sglink-rtc/README.md`](../../packages/core/sglink-rtc/README.md)。

### 7.1 结论

- **`packages/core/sglink-rtc` 主实现已切到 `webrtc 0.21.5`（webrtc-rs）**（async + tokio），
  `str0m 0.26` 依赖与实现已移除，旧测试已改写为新 API 的测试；不再保留两套主实现。
- 新增依赖：`webrtc = "=0.21.5"`、`rtc = "=0.21.5"`（webrtc-rs 低层 crate：媒体/编解码
  参数类型 + mock TURN 测试用的 STUN/TURN 协议类型）、`tokio`（net/rt-multi-thread/
  macros/sync/time）、`bytes`、`async-trait`；`thiserror` 保留。
- 能力落地：
  - ✅ **ICE/STUN/TURN 配置**：`RtcConfig::l2(stun_host)` → `stun:<host>:9585` + `All`，
    **不带 TURN 凭据**；`RtcConfig::l4(turn_host, user, pass)` → `turn:<host>:9586?transport=udp`
    + 凭据 + **`RTCIceTransportPolicy::Relay`**；`l2_url` / `l4_url` 支持自定义端口/URL。
  - ✅ **SDP 交换（非 trickle）**：`create_offer()` / `accept_offer()` 等 ICE gathering
    `Complete` 后返回带全部候选的 SDP；`accept_answer()` 应用 answer；offerer / answerer 都支持。
  - ✅ **DataChannel**：`send_text()` / `send_bytes()`（别名 `send_binary()`）、`recv()`
    事件流（`ChannelOpen` / `Data { binary, data }` / `ChannelClose`）、`close()`；
    `RtcConfig` 可配 `channel_label` / `ordered` / `Reliability`。
  - ✅ **事件**：`Connected` / `Disconnected` / `Failed` / `Closed`、原始
    `ConnectionState(..)`、`IceState(..)`、`IceGatheringState(..)`、`ChannelOpen` / `Data` /
    `ChannelClose`、`TrackOpen { kind }`。
  - ✅ **媒体轨 smoke（可选）**：`with_media(true)`（`data_channel_only = false`）注册
    webrtc-rs 默认编解码器 + 默认 interceptor；`add_opus_track()` / `add_h264_track()`
    用 `TrackLocalStaticSample` 发 Opus / H.264 样本；`recv_track()` 收 `TrackRemote`。
  - ❌ 未封装：trickle ICE、ICE restart/重协商、多通道、真实 coturn 联调、浏览器互通、
    IPv6、GCC/TWCC 调参、统计事件（见 §7.5）。

### 7.2 文件 / API 一览

| 文件 | 内容 |
|---|---|
| `packages/core/sglink-rtc/Cargo.toml` | 移除 str0m；加 webrtc/rtc 0.21.5 + tokio/bytes/async-trait |
| `packages/core/sglink-rtc/src/lib.rs` | crate 文档 + 重导出（`RtcConfig`/`RtcPeer`/`PeerEvent`/`PeerError`/`SampleTrack`/`RtcTransport` 别名等） |
| `packages/core/sglink-rtc/src/config.rs` | `RtcConfig`、`IceServer`、`Reliability`、`RTCIceTransportPolicy` 重导出；`loopback/lan/l2/l4/l2_url/l4_url` 与 builder 方法 |
| `packages/core/sglink-rtc/src/peer.rs` | `RtcPeer`（async）、`PeerEvent`、`PeerError`、webrtc-rs handler 适配、DataChannel 事件泵、媒体轨接入 |
| `packages/core/sglink-rtc/src/media.rs` | `SampleTrack`、Opus/H.264 默认 codec 参数（PT 111 / 102）、`write_sample` |
| `packages/core/sglink-rtc/tests/api.rs` | 6 个 API/配置/错误路径测试（含 `Send + Sync` 断言） |
| `packages/core/sglink-rtc/tests/loopback.rs` | 两 peer 本机回环（文本 + 二进制 + 事件 + close） |
| `packages/core/sglink-rtc/tests/mock_turn.rs` | mock TURN + `Relay` 强制中继测试（仓库内可跑） |
| `packages/core/sglink-rtc/tests/media.rs` | Opus + H.264 `TrackLocalStaticSample` 本机回环 smoke |
| `packages/core/sglink-rtc/tests/common/mod.rs` | 测试共用 `recv_until` / `DEADLINE` |
| `packages/core/sglink-rtc/README.md` | API、用法、L2/L4 配置、测试、限制、与 str0m 差异 |

核心 API（签名见 README §2）：

```rust
let a = RtcPeer::new(RtcConfig::loopback()).await?;
let offer = a.create_offer().await?;          // SDP（gathering 完成）
let b = RtcPeer::new(RtcConfig::loopback()).await?;
let answer = b.accept_offer(&offer).await?;
a.accept_answer(&answer).await?;
while let Some(ev) = a.recv().await { /* ChannelOpen / Data / Connected / ... */ }
a.send_text("hello").await?;
a.send_bytes(&[0, 1, 2, 255]).await?;
a.close().await?;
```

L2 / L4 映射（v7）：

```rust
// L2 P2P：只给 STUN 9585，不带 TURN 凭据；All（host + srflx）
let l2 = RtcConfig::l2("stun.example.com");       // stun:stun.example.com:9585
// L4 TURN：9586/UDP + 临时凭据 + 强制 Relay（重建 peer）
let l4 = RtcConfig::l4("turn.example.com", "user", "credential");
// 自定义端口（mock TURN 测试用）：
let l4_custom = RtcConfig::l4_url(format!("turn:{}?transport=udp", addr), "u", "p");
```

### 7.3 测试与实测结果

环境：macOS / Apple Silicon，`CARGO_HOME=/tmp/cargo-home`，workspace target。

```
$ cargo test -p sglink-rtc
running 6 tests   # tests/api.rs
test rtc_peer_is_send_and_sync ... ok
test config_builders_are_applied ... ok
test accept_answer_without_offer_is_rejected ... ok
test media_tracks_require_media_enabled ... ok
test malformed_offer_is_reported_as_sdp_error ... ok
test send_before_channel_open_is_rejected ... ok
test result: ok. 6 passed; 0 failed; finished in 0.01s

running 1 test    # tests/loopback.rs
test two_peers_loopback_data_channel ... ok
test result: ok. 1 passed; 0 failed; finished in 0.03s

running 1 test    # tests/media.rs
test static_sample_audio_and_video_tracks_loopback ... ok
test result: ok. 1 passed; 0 failed; finished in 0.07s

running 1 test    # tests/mock_turn.rs
test data_channel_forced_relay_through_mock_turn ... ok
test result: ok. 1 passed; 0 failed; finished in 2.05s

Doc-tests sglink_rtc
test packages/core/sglink-rtc/src/lib.rs - (line 13) - compile ... ok
test packages/core/sglink-rtc/src/peer.rs - peer::RtcPeer (line 243) - compile ... ok
test result: ok. 2 passed; 0 failed; finished in 0.00s
```

- **本机回环**（无 STUN/TURN）：A offer → B answer → ICE/DTLS/SCTP → `ChannelOpen`（双方）→
  A→B `"hello"`、B→A `"world"` → 双向二进制 `[0,1,2,255]` / `[9,8,7]` → `Connected` 事件、
  `close()` 幂等与 `Closed` 收尾，全部断言。
- **mock TURN 强制 relay**：`tests/mock_turn.rs` 内置最小 TURN UDP relay（Allocate/401
  challenge + CreatePermission/ChannelBind/Refresh + Send/Data/ChannelData 转发）；
  A 用 `l4_url(..., Relay)`，断言 **offer 只含 `typ relay`（不含 `typ host`/`typ srflx`）**，
  B 用 host 候选；建连后 `"via-turn"` 文本 + `[1,2,3]` 二进制往返成功。
  ⚠️ 该测试约 2s（TURN Allocate/ChannelBind 建连）；其他测试均 < 0.1s。A 显式绑定
  `127.0.0.1:0`（若用 `0.0.0.0:0` 会按全部网卡展开、约 10s——这是 WP7a 探针 5s/例的来源）。
  ⚠️ 夹具不校验权限/签名，只验证 webrtc-rs TURN 客户端路径；**真实 coturn 仍未验证**。
- **媒体 smoke**：`with_media(true)`；A 添加 Opus + H.264 轨；offer 含 `m=audio` /
  `m=video` / `m=application` 与 `opus`/`H264`；B `recv_track()` 收到两条 `TrackRemote`；
  A 写 Opus 包 / H.264 Annex-B IDR 帧 → B `OnRtpPacket` 负载分别为原 Opus 包 / 去掉
  Annex-B 起始码的 NAL。**仅本机回环 smoke；真实编码器/浏览器互通未验证。**
- `cargo clippy -p sglink-rtc --all-targets -- -D warnings`：**干净**（exit 0）。
- `cargo fmt -p sglink-rtc -- --check`：**干净**。
- 无 aws-lc 链接警告（webrtc-rs 默认 `crypto-ring` 后端；旧 str0m 的 aws-lc 警告消失）。

构建耗时 / 依赖：

| 场景 | 耗时 |
|---|---|
| 首次 `cargo check -p sglink-rtc --lib`（拉依赖 + check） | **50.84s** |
| 首次 `cargo test -p sglink-rtc --test api --test loopback`（含链接） | **1m12s** |
| 首次全量 `cargo test -p sglink-rtc`（含编译） | **20.4s**（含 8.7s 编译；当时 mock TURN 尚未改回环绑定=9.87s；优化后同场景约 12–13s） |
| 增量 `cargo test -p sglink-rtc`（已构建） | **5.2s**（mock TURN 2.05s + doctest 1.14s） |
| 增量 `cargo clippy -p sglink-rtc --all-targets -- -D warnings` | **2.5–5.4s**（受并行构建锁影响） |
| 依赖数（`cargo tree -p sglink-rtc` 去重，含 dev） | **171**（normal 164；WP7a 探针为 194） |

> 首次构建耗时与 WP7a 探针（debug=0 下 1m29s）同量级；本 crate 自身代码很薄，
> 主要成本是 webrtc-rs 的 `rtc-*` + `ring`。`Cargo.lock` 由 cargo 自动更新。

### 7.4 与 str0m 版本的迁移（对照）

- 同步 `RtcPeer::new(cfg)` → **async** `RtcPeer::new(cfg).await`（tokio runtime 内）；
  `PeerConfig` → `RtcConfig`（`udp_addrs` 取代 `bind_addr`/`advertised_addrs`，新增
  ICE servers/policy/`data_channel_only`/gather_timeout/send_buffer_limit）。
- 阻塞 `poll(timeout)` → **`recv().await -> Option<PeerEvent>`**；`PeerEvent::Data` 去掉
  `id`、`ChannelOpen/ChannelClose` 改为 `{ label }`；新增 `Disconnected`/`Failed`/
  `ConnectionState`/`IceGatheringState`/`TrackOpen`。
- `send_text`/`send_binary` 仍保留，另加 `send_bytes`；`send_on`/`ChannelId` 移除
  （当前单主通道）。`PeerError` 改为 `Webrtc` 等（见 README §5）。
- `Reliability` 仍由本 crate 提供（`Reliable` / `MaxRetransmits(u16)` /
  `MaxPacketLifetime(u16)`），映射到 `RTCDataChannelInit`。
- 旧 str0m 的 host-only 回环测试改写为 `tests/loopback.rs`；`api.rs` 改写为 webrtc-rs
  配置/错误路径测试。**不保留 str0m 实现**（如需回退，参考本文 §2–§6 与 git 历史）。

### 7.5 未验证 / 遗留（S2 后）

- **未验证**：真实 coturn 9586/UDP（multiplex-peer 补丁）、真实 NAT 打洞/跨机链路、
  浏览器互通、IPv6、TURN/TCP、`turns:`（TURN/TLS）。
- **未验证**：真实编码器（openh264/Opus 编码）接入、NACK/PLI 恢复、GCC/TWCC 调参、
  抖动缓冲/音画同步；媒体仅 `TrackLocalStaticSample` 本机 smoke。
- **未做**：trickle ICE（当前等 gathering 完成；超时 10s 可配）、ICE restart/重协商、
  多 DataChannel 路由、统计 API、`set_configuration`、网卡过滤/枚举策略封装。
- **注意**：webrtc-rs 的 `on_track` 在**首个 RTP 包到达**时触发，因此收端 `recv_track()`
  要等发端写入第一帧；发端 `write_sample` 在 track bind 前会报错，需要重试（见 media 测试）。
- **mock TURN 夹具归属**：协议交互思路参考 webrtc-rs 0.21.5 官方测试
  （MIT/Apache-2.0）；已在 `tests/mock_turn.rs` 文件头注明，若需登记
  `third_party/ATTRIBUTION.md` 由维护者补充（本次写入范围不含该文件）。
- **后续接入**：`sglink-link` 的 `/ws` 信令（WP7d）可把 `create_offer`/`accept_offer` 的
  SDP 作为 `signal` 负载交换；L2 失败 + L3 失败后新建 `RtcPeer(RtcConfig::l4(...))` 重试。
