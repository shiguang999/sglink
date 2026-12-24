<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-stream

> SgLink 屏幕流（S5 / WP7j）：把**媒体帧**（H.264 Annex-B）与**输入事件**经
> [`sglink-flow::Connection`](../sglink-flow/README.md)（WebRTC DataChannel；也兼容
> L3 中继的 `send_bytes` 语义）端到端传输。
> 对应 [实施计划 v8 · §15 S5 WP7j](../../docs/计划-v8-实施计划.md) 与
> [连接与端口方案 v7 · 四级回落](../../docs/连接与端口方案-v7-四级回落.md)。
> 许可：AGPL-3.0-or-later。

本 crate 只负责**媒体/输入消息的打包、发送、解包与解码**：

```text
发端：YuvFrame ──VideoEncoder::encode──▶ EncodedFrame(Annex-B)
       ──MediaPacket{codec:1, flags, width, height, pts_ms, payload}──
       ──LinkMessage::Media──▶ to_frame()（uleb128(len)||CBOR）──▶ conn.send_bytes

收端：conn.recv* ──Message::Bytes──▶ LinkMessage::from_frame
       ├─ Media  ──VideoDecoder::decode──▶ DecodedFrame（I420 + 元数据）
       ├─ Input  ────────────────────────▶ InputEvent
       └─ 其它   ────────────────────────▶ Incoming::Other(LinkMessage)
```

不采集屏幕、不做渲染、不打包 RTP、不实现信令/建连——这些分别属于采集层、
`sglink-ui`、`sglink-rtc` 与 `sglink-flow`。

## 1. 这一版做了什么

| 能力 | API |
|---|---|
| 发端编码 + 发送 | `StreamSender::new(encoder)` / `from_config(config)`；`send_video(&mut conn, &frame)` / `send_video_at(..., pts_ms)` → `Result<MediaStats, StreamError>` |
| 自动 PTS | `send_video` 按编码器当前 fps 自动推进：`0, 33, 66, …`（`max(1, 1000/fps)` ms）；`send_video_at` 可显式指定 |
| 跳帧处理 | `EncodedFrameKind::Skipped` 不发送、不计入 `frames_sent`，只增加 `frames_skipped` |
| 输入事件发送 | `send_input(&mut conn, &InputEvent)`（自由函数）或 `StreamSender::send_input`；覆盖 `Tap` / `Swipe` / `Key` / `Text` |
| 任意 `LinkMessage` 发送 | `send_link_message(&mut conn, &LinkMessage)`（例如 `Chat`） |
| 收端解包 + 解码 | `StreamReceiver::new()`；`next_message` / `next_message_timeout` → `Incoming::{Video, Input, Other}` |
| 按类型等待 | `recv_video[_timeout]` → `DecodedFrame`；`recv_input[_timeout]` → `InputEvent`；期间不匹配消息**缓存不丢** |
| 收发统计 | `MediaStats`（发端累计，含 payload/wire 字节、关键帧、跳帧）；`ReceiverStats`（收端累计）；均可 serde JSON |
| 错误模型 | `StreamError::{Flow, Frame, Media, Protocol, Timeout}`（`FlowError::Timeout` 映射为 `Timeout`） |
| 协议常量 / 映射 | `CODEC_H264`（=1）、`FLAG_KEYFRAME`（bit0）、`media_packet_from_encoded(encoded, pts_ms)` |
| 端到端测试 | 真实 `sglink-server` + 两个 `FlowClient` L2 loopback DataChannel：8 帧 320×240 → 解码校验 + 输入往返 + `Chat` 透传；另含交错消息缓存与 L3 中继兼容用例 |

**没有引入新的第三方运行时依赖**：只新增/复用了 `sglink-flow`、`sglink-interconnect`、
`sglink-media`、`serde`、`thiserror`；dev-dependencies 为 `sglink-server`、`sglink-rtc`、
`sglink-connect`、`serde_json` 与 `tokio`（`rt-multi-thread` / `macros` / `time`，测试 runtime）。

## 2. 线上协议

### 2.1 帧封装

一条消息 = 一帧 `LinkMessage::to_frame()`：

```text
uleb128(len) || CBOR(LinkMessage)
```

整帧作为**一条二进制消息**交给 `Connection::send_bytes(&bytes)`；接收端用
`Connection::recv*` 拿到 `Message::Bytes` 后 `LinkMessage::from_frame(&bytes)`。
**不使用文本帧**；收到 `Message::Text` 时接收端返回 `StreamError::Protocol`。
帧编解码细节与上限完全沿用 `sglink-interconnect::channel`。

> **L2/L4 RTC 与 L3 中继的二进制语义**
>
> - RTC（L2 P2P / L4 TURN）：DataChannel 的 binary 消息直接承载上述字节，无额外标记。
> - L3 TCP 中继：`Connection::send_bytes` 会在原始帧前加 `0x02`（`RELAY_BYTES_TAG`），
>   `Connection::recv` 会自动去掉；本 crate **只走 `send_bytes` / `recv*`**，因此同一套
>   代码在 L2/L4 与 L3 上都可用（已用 L3 端到端用例验证）。
> - **不要**同时用 `Connection::as_relay_mut()` 发裸 `LinkMessage`（无 `0x02` 标记）——
>   两种 framing 混用会破坏中继帧边界（见 `sglink-flow` README §5）。

### 2.2 媒体：`LinkMessage::Media(MediaPacket)`

| `MediaPacket` 字段 | 取值 / 含义 |
|---|---|
| `codec: u8` | 固定 `1` = H.264 Annex-B（`CODEC_H264`） |
| `flags: u8` | bit0 = 关键帧（`FLAG_KEYFRAME`）；其余位保留为 0 |
| `width: u16` / `height: u16` | 编码器输出宽高（`EncodedFrame.width/height`；超出 `u16` 报 `Protocol`） |
| `pts_ms: u64` | 发送端时间戳（毫秒）：`send_video` 自动 `0, 33, 66, …`；`send_video_at` 原样透传 |
| `payload: Vec<u8>` | H.264 Annex-B（`EncodedFrame.data`，IDR 含 SPS/PPS） |

- 关键帧由 `EncodedFrame::is_keyframe()` 映射到 `flags` bit0；`EncodedFrameKind::Delta`
  映射为 `flags = 0`；`Skipped` 帧不发送。
- 帧序号 `EncodedFrame.frame_index` 不写入 `MediaPacket`（协议字段已固定，见
  `sglink-interconnect`）；接收端用本地 `DecodedFrame.sequence`（解码成功顺序，从 0 起）
  与 `pts_ms` 关联。
- **整帧上限 256 KiB**（`MAX_INTERCONNECT_FRAME`，CBOR 封装后的 body）：超过时
  `to_frame()` 返回 `ChannelError::Protocol("frame too large")`，本 crate 上抛为
  `StreamError::Frame`。没有分片/重组，见 §6。

### 2.3 输入：`LinkMessage::Input(InputEvent)`

`InputEvent` 原样序列化在 `LinkMessage::Input` 中（`sglink-interconnect::channel`）：
`Tap { x, y }`、`Swipe { from_x, from_y, to_x, to_y, duration_ms }`、`Key { code, down }`、
`Text { text }`。坐标为归一化 `0.0–1.0`。接收端原样返回 `Incoming::Input(InputEvent)`，
不做坐标映射（映射/注入属于 `sglink-input` / 上层）。

### 2.4 其它消息

除 `Media` / `Input` 外的任何 `LinkMessage`（`Chat` / `Pong` / `Event` / `Hello` …）
不解析、不改写，作为 `Incoming::Other(LinkMessage)` 交付；`Chat` 已在端到端测试中验证。
`StreamError::Protocol` 用于：文本帧、未知 `MediaPacket.codec`、超范围宽高。

### 2.5 到达顺序与缓存

`next_message` 严格按到达顺序返回。`recv_video` / `recv_input` 只返回指定类型：期间读到
的不匹配消息进入内部 FIFO 缓存（`pending()` 可观察），之后由 `next_message` 或对应类型的
`recv_*` 按到达顺序交付——**不会丢消息**。因此：

- 视频流里穿插输入事件时，可以循环 `recv_video` 收视频，事后再用 `next_message` 取输入；
- `recv_video` 之后若缓存里已有视频帧会立即返回；`recv_input` 同理；
- 缓存只保存已从连接读出、尚未交付的消息，不改变连接本身的行为。

### 2.6 连接关闭与超时

- `Connection::recv` 返回 `Ok(None)`（对端关闭/通道结束）→ `next_message*` / `recv_*`
  返回 `Ok(None)`；已缓存的消息仍会先交付。
- `next_message_timeout` / `recv_video_timeout` / `recv_input_timeout` 的 `timeout` 是
  **整个调用**的截止时间（含内部跳过未解出媒体帧、缓存不匹配消息的循环），超时返回
  `StreamError::Timeout`；`Connection::recv_timeout` 是取消安全的，不会丢已到达消息。
- 无超时变体（`next_message` / `recv_video` / `recv_input`）会一直等到有消息或对端关闭，
  适合放在 `tokio::select!` / `tokio::time::timeout` 中使用。

## 3. API

### 3.1 `StreamSender`

```rust
pub struct StreamSender { /* encoder, next_pts_ms, stats */ }

impl StreamSender {
    pub fn new(encoder: VideoEncoder) -> Self;
    pub fn from_config(config: VideoEncoderConfig) -> Result<Self, StreamError>;

    pub fn encoder(&self) -> &VideoEncoder;
    pub fn encoder_mut(&mut self) -> &mut VideoEncoder; // force_keyframe / apply_qos_target / set_fps ...
    pub fn stats(&self) -> MediaStats;
    pub fn next_pts_ms(&self) -> u64;
    pub fn pts_step_ms(&self) -> u64; // max(1, 1000 / encoder.config().fps)

    pub async fn send_video(&mut self, conn: &mut Connection, frame: &YuvFrame)
        -> Result<MediaStats, StreamError>;
    pub async fn send_video_at(&mut self, conn: &mut Connection, frame: &YuvFrame, pts_ms: u64)
        -> Result<MediaStats, StreamError>;
    pub async fn send_input(&mut self, conn: &mut Connection, event: &InputEvent)
        -> Result<usize, StreamError>;
}
```

- `send_video`：先取当前 `next_pts_ms` → `encode` → 判断 Skipped → `MediaPacket` →
  `LinkMessage::Media` → `to_frame` → `send_bytes`。**即使本帧被跳过，`next_pts_ms` 也会
  从本次 PTS 继续推进**。
- 发送失败（`send_bytes` 出错）时统计不增加；已编码的帧不重试（DataChannel 可靠有序，
  失败通常意味着连接已坏）。
- `MediaStats` 字段：`frames_sent`、`frames_skipped`、`keyframes_sent`、
  `payload_bytes_sent`、`wire_bytes_sent`、`last_payload_bytes`、`last_pts_ms`、
  `last_frame_index`、`last_was_keyframe`。`last_*` 只描述最近一次**成功发送**的帧。
- 通过 `encoder_mut()` 调 `set_fps` / `apply_qos_target` 重建编码器后，下一帧是 IDR
  （`EncodedFrame::is_keyframe()` → flags bit0=1），`pts_step_ms()` 自动跟随新 fps。

### 3.2 自由函数

```rust
pub async fn send_link_message(conn: &mut Connection, message: &LinkMessage)
    -> Result<usize, StreamError>; // 整帧字节数
pub async fn send_input(conn: &mut Connection, event: &InputEvent)
    -> Result<usize, StreamError>;
pub fn media_packet_from_encoded(encoded: EncodedFrame, pts_ms: u64)
    -> Result<MediaPacket, StreamError>;
```

`send_input(conn, &event)` 等价于
`send_link_message(conn, &LinkMessage::Input(event.clone()))`，返回整帧字节数（`Tap` 约
29 字节）。不需要编码器的一端（例如只发输入的控制端）可直接用它。

### 3.3 `StreamReceiver`

```rust
pub struct StreamReceiver { /* VideoDecoder, pending FIFO, stats */ }

impl StreamReceiver {
    pub fn new() -> Result<Self, StreamError>;
    pub fn stats(&self) -> ReceiverStats;
    pub fn pending(&self) -> usize;

    pub async fn next_message(&mut self, conn: &mut Connection)
        -> Result<Option<Incoming>, StreamError>;
    pub async fn next_message_timeout(&mut self, conn: &mut Connection, timeout: Duration)
        -> Result<Option<Incoming>, StreamError>;

    pub async fn recv_video(&mut self, conn: &mut Connection)
        -> Result<Option<DecodedFrame>, StreamError>;
    pub async fn recv_video_timeout(&mut self, conn: &mut Connection, timeout: Duration)
        -> Result<Option<DecodedFrame>, StreamError>;

    pub async fn recv_input(&mut self, conn: &mut Connection)
        -> Result<Option<InputEvent>, StreamError>;
    pub async fn recv_input_timeout(&mut self, conn: &mut Connection, timeout: Duration)
        -> Result<Option<InputEvent>, StreamError>;
}
```

- 入站 `LinkMessage` 的分类语义：`Media` → 校验 codec → `VideoDecoder::decode`；若
  `decode` 返回 `Ok(None)`（空负载 / 仅 SPS/PPS）则计数 `undecoded_media` 并继续读下一条，
  不产出 `Incoming`。`Input` → `Incoming::Input`；其余 → `Incoming::Other`。
- `ReceiverStats`：`frames_received`、`frames_decoded`、`keyframes_received`、
  `undecoded_media`、`input_events`、`other_messages`、`wire_bytes_received`。
- `DecodedFrame`：`yuv: YuvFrame`（紧凑 I420，`validate()` 可用）、`width`、`height`、
  `keyframe`（来自 `MediaPacket.flags` bit0）、`pts_ms`、`codec`、`payload_len`（收到的
  Annex-B 字节数）、`sequence`（本接收端解码成功序号，从 0 起）。
- `Incoming`：`Video(DecodedFrame)` / `Input(InputEvent)` / `Other(LinkMessage)`。

### 3.4 `StreamError`

| 变体 | 何时 |
|---|---|
| `Flow(FlowError)` | 连接关闭以外的 flow 错误（发送失败、RTC Failed、中继错误等） |
| `Frame(ChannelError)` | `to_frame` / `from_frame` 失败（非法 ULEB128/CBOR、**帧 > 256 KiB**） |
| `Media(MediaError)` | OpenH264 编码/解码失败、配置非法、YUV 帧非法 |
| `Protocol(String)` | 文本帧、未知 `MediaPacket.codec`、宽高超出 `u16` 等协议违例 |
| `Timeout { operation, elapsed }` | `recv_*_timeout` / `next_message_timeout` 超时（`FlowError::Timeout` 也会映射到这里） |

## 4. 用法示例

```rust
use sglink_interconnect::channel::{InputEvent, LinkMessage};
use sglink_media::{VideoEncoder, VideoEncoderConfig, YuvFrame};
use sglink_stream::{Incoming, StreamReceiver, StreamSender, send_input};

// `a` / `b` 是两端通过 sglink-flow 建好的 Connection（L2 RTC 或 L3 中继均可；
// 建连见 sglink-flow README：Endpoint::connect + 两端并发 connect_peer）。
async fn run(a: &mut sglink_flow::Connection, b: &mut sglink_flow::Connection)
    -> Result<(), sglink_stream::StreamError>
{
    // ── 发端（alice）──
    let encoder = VideoEncoder::new(
        VideoEncoderConfig::new(320, 240, 30, 1_000_000).with_skip_frames(false),
    )?;
    let mut sender = StreamSender::new(encoder);
    let mut receiver = StreamReceiver::new()?;

    // 编码 + 发送；PTS 自动 0, 33, 66, ...
    let stats = sender.send_video(a, &YuvFrame::test_pattern(320, 240, 0)).await?;
    assert_eq!(stats.frames_sent, 1);
    assert!(stats.last_was_keyframe);
    sender.send_video(a, &YuvFrame::test_pattern(320, 240, 1)).await?;

    // 任意 LinkMessage（Chat 等）原样透传
    // send_link_message(a, &LinkMessage::Chat(ChatMessage::new("alice", "hi", 0))).await?;

    // ── 收端（bob）──
    let frame = receiver.recv_video_timeout(b, std::time::Duration::from_secs(10))
        .await?
        .expect("video frame");
    assert_eq!((frame.width, frame.height), (320, 240));
    assert_eq!(frame.pts_ms, 0);

    // 输入：bob → alice
    send_input(b, &InputEvent::Tap { x: 0.25, y: 0.75 }).await?;
    let mut alice_receiver = StreamReceiver::new()?;
    match alice_receiver
        .next_message_timeout(a, std::time::Duration::from_secs(10))
        .await?
    {
        Some(Incoming::Input(InputEvent::Tap { x, y })) => {
            assert_eq!((x, y), (0.25, 0.75));
        }
        other => panic!("expected Tap, got {other:?}"),
    }
    Ok(())
}
```

更完整的端到端写法（建服务端、两个 `FlowClient`、`tokio::join!(alice.connect_peer,
bob.connect_peer)`）见 `tests/e2e.rs` 的 `connect_pair()`；本 crate 的库文档也有一份
可编译示例（`cargo test -p sglink-stream --doc`）。

## 5. 测试

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home

cargo test -p sglink-stream
cargo clippy -p sglink-stream --all-targets -- -D warnings
cargo fmt -p sglink-stream -- --check
```

最近一次结果：**14 unit + 3 e2e + 1 doctest = 18 passed, 0 failed**；e2e 约 0.5s；
clippy `-D warnings` 干净、fmt 干净；`cargo test -p sglink-stream` 连续 3 次全绿。

### 5.1 端到端（`tests/e2e.rs`，3 个；真实 `sglink-server`）

夹具（与 `sglink-flow/tests/e2e.rs` 同款、精简）：`RunningServer::start_with(ServerConfig {
role: Role::Signal, bind_signal: 127.0.0.1:0, ..Default::default() }, ServerOptions { db_path:
":memory:", ..Default::default() })` → `signal_addr()`；两端注册 `alice` / `bob` 的
`FlowClient`，`FlowConfig::default().with_l2_rtc(RtcConfig::loopback())` +
`ConnectConfig::new().with_timeout(Level::P2p, 10s)`，`tokio::join!(alice.connect_peer("bob"),
bob.connect_peer("alice"))`，断言 `Connection::Rtc`、`Level::P2p`、`transport_label == "P2P 直连"`。
不读 `SGLINK_*` 环境变量、不落盘。

| 测试 | 覆盖 |
|---|---|
| `streams_video_frames_and_input_over_l2_rtc` | 8 帧 320×240 `test_pattern`（30fps 节奏，`skip_frames=false`）：编码 → `MediaPacket` → `LinkMessage::Media` → DataChannel → `VideoDecoder`；断言收 8 帧、尺寸/平面长度、首帧关键帧、至少一个增量帧、PTS 0/33/…、`sequence` 0..7、亮度范围 > 32、对原图亮度 MAE < 20、`payload_len` 与发端一致；发/收 `MediaStats` 自洽；`Chat` → `Incoming::Other(Chat)`；bob → alice 的 `Tap` / `Swipe` / `Key` / `Text` 全部相等往返 |
| `recv_video_buffers_interleaved_input_and_other_messages` | 到达顺序 `Video(0), Tap, Video(1), Chat, Video(2), Key`：`recv_video` 跳过并暂存 `Tap`/`Chat`、不丢；`next_message` 先交付缓存的 `Tap`、再读到 `Chat`；随后 `recv_video` 拿到 `Video(2)`、`next_message` 拿到 `Key`；`pending()` 最终为 0，统计为 3 帧 / 2 输入 / 1 其它 |
| `media_and_input_also_work_over_l3_tcp_relay` | 禁用 L2 → L3 `Connection::Relay`：3 帧 + `Tap` 同样可收发/解码/相等，验证 `Connection::send_bytes` 的 `0x02` 标记语义（与 RTC 直 binary 的统一句柄用法一致） |

超时：每个用例整体 20s 截止（`tokio::time::timeout`），单次接收 15s（`recv_*_timeout`）；
本机通常 < 1s。失败信息带 phase/已收帧数，便于 CI 复跑定位。

### 5.2 单元测试（`src/**`，14 个）

- `protocol`：`EncodedFrame` → `MediaPacket` 的 codec/flags/宽高/PTS/payload 映射
  （首帧关键帧、后续出现 flags=0 的增量帧）；`MediaPacket` / 4 种 `InputEvent` / `Chat`
  经 `to_frame` → `from_frame` 往返；> 256 KiB 的媒体帧被 `to_frame` 拒绝并映射为
  `StreamError::Frame`。
- `sender`：`pts_step_ms` 随 fps 变化（30→33、60→16、15→66），`encoder_mut().set_fps`
  后自动跟随且 `next_pts_ms` 保留；`from_config`；`MediaStats` JSON 往返与缺省字段回落；
  `encoder_mut().encode` / `force_keyframe` 可用。
- `receiver`：真实 OpenH264 编码帧经 `handle_link_message` 解出 `DecodedFrame`
  （尺寸/I420 校验/关键帧/PTS/序号/亮度范围/MAE）；`Input` → `Incoming::Input`；
  `Chat`/`Pong` → `Incoming::Other`；空负载媒体 → `Ok(None)` + `undecoded_media`；
  未知 codec → `Protocol` 且不计帧；`ReceiverStats` JSON 往返。
- `error`：`FlowError::Timeout` → `StreamError::Timeout` 映射；`Protocol` 的 Display。

## 6. 限制 / 遗留 / 未验证

1. **大帧 / 分片未实现**：整帧受 `MAX_INTERCONNECT_FRAME = 256 KiB` 限制（CBOR body，
   含帧头）。320×240 `test_pattern` 实测：首帧关键帧 payload 1404 B / 整帧 1469 B，
   增量帧 payload 93–361 B / 整帧 158–427 B，`Tap` 整帧 29 B——本用例远低于上限；但
   1080p/4K 高码率关键帧可能超限并得到 `StreamError::Frame`。没有把 `MediaPacket`
   拆成多片/重组的协议；后续可在 `LinkMessage` 外另加分片层，或改用 RTP/媒体轨。
2. **仅 codec 1（H.264 Annex-B）**：OpenH264 软件编解码；无 H.265/AV1、无硬编、无音频。
   未知 codec 的入站帧报 `StreamError::Protocol`。
3. **无重传/丢包恢复/QoS 反馈**：依赖 DataChannel（SCTP）的可靠有序传输；没有
   NACK/FEC/PLI/关键帧请求/抖动缓冲/码率自适应，也没有利用 `QosController`——它属于
   `sglink-media`，需要上层把反馈采样接进来（本 crate 只提供 `encoder_mut()` 供
   `apply_qos_target` 重建编码器，重建后下一帧为关键帧）。
4. **未验证真实采集 / 硬编 / 渲染**：输入是 `YuvFrame`（测试图案/上层采集转换），输出是
   `DecodedFrame`（I420）；没有接 xcap/ScreenCaptureKit/DXGI 采集，也没有接到 UI 渲染。
   采集与 RGBA→I420 转换是 `sglink-media` / 采集层的工作。
5. **未验证真实网络与 STUN/TURN**：e2e 用 `RtcConfig::loopback()`（本机 host 候选、真实
   UDP/DTLS/SCTP）与 L3 本机中继；**未验证**真实 STUN 9585 / coturn 9586、跨机 NAT 打洞、
   公网弱网下的行为。
6. **未验证浏览器 / WebCodecs 互通**：协议是 `LinkMessage` CBOR 封装而非 WebRTC 媒体轨
   或标准 WebCodecs 容器；浏览器端若要走同一通道，需要按 §2 实现同样的 CBOR 解包与
   H.264 Annex-B 解码（WebCodecs `VideoDecoder`），**当前没有实现也没有测试**。
7. **单流、无会话/版本协商**：一条 `Connection` 上按到达顺序承载一路视频 + 输入 + 其它
   `LinkMessage`；没有流 id、时间同步、音画同步、加密层（依赖 DataChannel 的 DTLS/SCTP
   传输加密）、重连/会话恢复。PTS 是发送端按 fps 推导的单调毫秒（不是墙钟）；
   接收端 `sequence` 仅本地解码计数，丢帧/乱序时与发送端帧序号不保证一致。
8. **`recv_video` / `recv_input` 的缓存语义**：不匹配消息会缓存在内存里直到被取走；
   如果调用方只 `recv_video` 从不 `next_message`/`recv_input`，缓存会随交错消息增长。
   需要严格到达顺序时用 `next_message`；长时间只消费一类消息时应定期清空/处理另一类。
9. **未接 UI / `link_service`**：本 crate 只提供库 API 与端到端测试；UI 数据面
   （镜像/控制）接入新 flow 连接仍待后续工作。
10. **`StreamError::Flow` 之外无自动重连**：连接断了由调用方重新 `connect_peer` 并重建
    `StreamReceiver`（解码器状态会丢失，需要等下一个关键帧）。
11. **测试中的 `skip_frames=false`**：为保证每帧都有码流（与 `sglink-media` 的
    `rtc_loopback` 一致）并验证 8 帧一一对应；生产默认 `skip_frames=true` 时被跳过的帧
    只计入 `frames_skipped`，接收端帧数会少于调用 `send_video` 的次数。
12. **OpenH264 的 stderr 告警**：`skip_frames=false` 时 OpenH264 会打印
    `bitrate can't be controlled ... without enabling skip frame`（`sglink-media` 已知
    限制），不影响测试结果。

## 7. 文件结构

```text
crates/sglink-stream/
├── Cargo.toml
├── README.md
├── src/
│   ├── lib.rs       # crate 文档、模块与 re-export、协议摘要
│   ├── error.rs     # StreamError + FlowError::Timeout 映射
│   ├── protocol.rs  # CODEC_H264 / FLAG_KEYFRAME、media_packet_from_encoded、DecodedFrame、Incoming
│   ├── sender.rs    # StreamSender、MediaStats、send_input、send_link_message
│   └── receiver.rs  # StreamReceiver、ReceiverStats、缓存队列、超时接收
└── tests/
    └── e2e.rs       # RunningServer + 两个 FlowClient：L2 视频/输入/其它、交错缓存、L3 中继
```

## 8. 依赖与许可

- 许可：**AGPL-3.0-or-later**（所有源文件首行带 SPDX 头）。
- 运行时依赖：`sglink-flow`（`Connection` / `Message` / `FlowError`）、
  `sglink-interconnect`（`LinkMessage` / `MediaPacket` / `InputEvent` / `ChannelError`）、
  `sglink-media`（`VideoEncoder` / `VideoDecoder` / `YuvFrame` / `EncodedFrame`）、
  `serde`（统计 JSON）、`thiserror`。没有新增第三方 crate。
- dev-dependencies：`sglink-server`（真实服务端回环）、`sglink-rtc`
  （`RtcConfig::loopback()`）、`sglink-connect`（`ConnectConfig` / `Level`）、`serde_json`、
  `tokio`（`rt-multi-thread` / `macros` / `time`）。`Cargo.lock` 中 `sglink-stream` 的依赖
  条目随之更新（自动生成）。
- 未复制第三方代码；OpenH264 / webrtc-rs 的使用沿用 `sglink-media` / `sglink-rtc` /
  `sglink-flow` 的既有依赖与归属说明。
