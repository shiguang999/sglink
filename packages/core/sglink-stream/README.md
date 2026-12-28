<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-stream

> SgLink 屏幕流（S5 / WP7j + S6 / WP7n + S8 / **WP8b 音频帧** + S9 / **WP8c 音频会话**）：把**视频帧**（H.264 Annex-B）、
> **Opus 音频帧**（`MediaPacket.codec = 2`）与**输入事件**经
> [`sglink-flow::Connection`](../sglink-flow/README.md)（WebRTC DataChannel；也兼容
> L3 中继的 `send_bytes` 语义）端到端传输，并提供把
> `帧源 → 编码 → 发送` / `接收 → 解码` / `输入 → 映射 → 注入` 串起来的**会话循环**
> （`HostSession` / `ControllerSession`，见 §3.5）。
> 对应 [实施计划 v8 · §15 S5 WP7j / §17 S6 WP7n / §21 S8 WP8b / §23 S9 WP8c](../../../docs/ai/计划-v8-实施计划.md)、
> [连接与端口方案 v7 · 四级回落](../../../docs/deploy/连接与端口方案-v7-四级回落.md)。
> 许可：AGPL-3.0-or-later。

本 crate 负责**媒体/输入消息的打包、发送、解包与解码**，以及在其上的**会话循环**：

```text
发端（视频）：YuvFrame ──VideoEncoder::encode──▶ EncodedFrame(Annex-B)
       ──MediaPacket{codec:1, flags, width, height, pts_ms, payload}──
       ──LinkMessage::Media──▶ to_frame()（uleb128(len)||CBOR）──▶ conn.send_bytes
发端（音频）：Opus 包（sglink-audio 编码）──MediaPacket{codec:2, flags:0,
       width=channels, height=frame_duration_ms, payload=Opus}──▶ LinkMessage::Media
       ──▶ send_bytes

收端：conn.recv* ──Message::Bytes──▶ LinkMessage::from_frame
       ├─ Media(codec=1) ──VideoDecoder::decode──▶ DecodedFrame（I420 + 元数据）
       ├─ Media(codec=2) ───────────────────────▶ OpusFrame（原始包，未解码）
       ├─ Input  ────────────────────────────────▶ InputEvent
        └─ 其它   ────────────────────────────────▶ Incoming::Other(LinkMessage)

会话（WP7n + WP8c）：
HostSession：FrameSource ──▶ YuvFrame ──StreamSender──▶ Connection
              AudioSource ──▶ PcmFrame ──AudioPipe::encode_frame──▶ Opus 包
                          ──StreamSender::send_audio──▶ Connection
              Connection ──Incoming::Input──▶ InputEvent
                        ──map_interconnect_event──▶ DesktopInput ──InputInjector──▶ 桌面
ControllerSession：Connection ──StreamReceiver──▶ DecodedFrame / OpusFrame
                   OpusFrame ──AudioPipe::decode──▶ PcmFrame（可选解码）
                   InputEvent ──send_input──▶ Connection

音频（WP8b）：sglink_audio::OpusEncoder → StreamSender::send_audio ──▶ MediaPacket codec=2
              ──▶ StreamReceiver::recv_audio → sglink_audio::OpusDecoder → 播放
```

除 `XcapFrameSource` 对 `sglink-media::capture::ScreenCapture` 的薄适配外，不实现采集后端、
不做渲染、不打包 RTP、不实现信令/建连——这些分别属于采集层、`sglink-ui`、`sglink-rtc`
与 `sglink-flow`。

## 1. 这一版做了什么

| 能力 | API |
|---|---|
| 发端编码 + 发送 | `StreamSender::new(encoder)` / `from_config(config)`；`send_video(&mut conn, &frame)` / `send_video_at(..., pts_ms)` → `Result<MediaStats, StreamError>` |
| 自动 PTS | `send_video` 按编码器当前 fps 自动推进：`0, 33, 66, …`（`max(1, 1000/fps)` ms）；`send_video_at` 可显式指定 |
| 跳帧处理 | `EncodedFrameKind::Skipped` 不发送、不计入 `frames_sent`，只增加 `frames_skipped` |
| 输入事件发送 | `send_input(&mut conn, &InputEvent)`（自由函数）或 `StreamSender::send_input`；覆盖 `Tap` / `Swipe` / `Key` / `Text` |
| 任意 `LinkMessage` 发送 | `send_link_message(&mut conn, &LinkMessage)`（例如 `Chat`） |
| 收端解包 + 解码 | `StreamReceiver::new()`；`next_message` / `next_message_timeout` → `Incoming::{Video, Audio, Input, Other}` |
| 按类型等待 | `recv_video[_timeout]` → `DecodedFrame`；`recv_audio[_timeout]` → `OpusFrame`；`recv_input[_timeout]` → `InputEvent`；期间不匹配消息**缓存不丢** |
| 收发统计 | `MediaStats`（发端视频累计，含 payload/wire 字节、关键帧、跳帧）；`AudioStats`（发端音频累计）；`ReceiverStats`（收端累计，含 `audio_frames_received`）；均可 serde JSON |
| 错误模型 | `StreamError::{Flow, Frame, Media, Capture, Input, Source, Protocol, Timeout}`（`FlowError::Timeout` 映射为 `Timeout`） |
| 协议常量 / 映射 | `CODEC_H264`（=1）、`CODEC_OPUS`（=2）、`FLAG_KEYFRAME`（bit0）、`media_packet_from_encoded(encoded, pts_ms)`、`media_packet_from_opus(config, packet, pts_ms)` |
| **Opus 音频帧发送（WP8b）** | `StreamSender::send_audio(&mut conn, &packet, config)` / `send_audio_at(..., pts_ms)` → `Result<AudioStats, StreamError>`；自动音频 PTS `0, 20, 40, …`（按 `config.frame_duration_ms`）；`send_opus_frame(&mut conn, &packet, config, pts_ms)` 无状态、显式 PTS |
| **Opus 音频帧接收（WP8b）** | `StreamReceiver::recv_audio[_timeout]` → `OpusFrame { packet, pts_ms, config, sequence }`（`MediaPacket.codec = 2`，原始包，**不解码**）；`Incoming::Audio(OpusFrame)`；非法音频元数据 / 空包 → `StreamError::Protocol`，不计数 |
| **音频 e2e 测试（WP8b）** | `tests/audio_e2e.rs`：真实 server + 两个 FlowClient L2 loopback → 13 帧 Opus（12 自动 PTS + 1 显式）→ `recv_audio` → `OpusDecoder`；包逐字节一致，`corr=0.9980`、`SNR=23.99 dB` |
| 端到端测试 | 真实 `sglink-server` + 两个 `FlowClient` L2 loopback DataChannel：8 帧 320×240 → 解码校验 + 输入往返 + `Chat` 透传；另含交错消息缓存与 L3 中继兼容用例 |
| **会话循环（WP7n）** | `FrameSource`（`TestPatternSource` N 帧测试图案 / `XcapFrameSource` xcap 屏幕采集 / `Box<dyn FrameSource>`）；`HostSession::{new, with_config, run}`；`ControllerSession::{new, recv_frame*, send_input}` |
| Host 循环 | 按编码器 fps 节奏取帧 → 编码 → 发送；每个帧间隔用 `recv_input_timeout` 读 `InputEvent` → `map_interconnect_event(event, w, h)` → `InputInjector::inject_all`；帧源耗尽 / `max_frames` / 连接关闭 / 调用方取消 时结束 |
| Controller 循环 | `recv_frame_timeout(timeout)` → `DecodedFrame`（`Ok(None)`=对端关闭，超时 `StreamError::Timeout`）；`send_input(&InputEvent)` / `send_link_message` 与收帧 `&mut self` 串行交替；`next_message*` / `recv_input*` 可取回缓存 |
| **音频源（WP8c）** | `AudioSource`（`next_audio() -> Result<Option<PcmFrame>, StreamError>`）/ `SineToneSource` / 别名 `TestToneSource`：48 kHz 2ch 16-bit PCM 连续相位正弦，可配置帧数 / 频率 / 振幅 / 帧格式；`Box<dyn AudioSource>` 也可用 |
| **Host 音频循环（WP8c）** | `HostSession::with_audio_source(...)` + `HostSessionConfig::audio: Option<HostAudioConfig>`；与视频/输入共用同一循环：视频按 fps、音频按帧长（默认 20 ms）取 `PcmFrame` → `AudioPipe::encode_frame` → `StreamSender::send_audio`（自动音频 PTS 0/20/40…）；8 帧视频 + 10–20 帧音频都能发完（谁先到点谁先发）；`HostStats.audio_frames_taken/audio_frames_sent`、`HostSummary.audio`（`AudioStats`）、`HostSession::audio_stats()` |
| **Controller 音频（WP8c）** | `recv_audio()` / `recv_audio_timeout(timeout)` / `next_audio()` → `OpusFrame`（原始包 + `pts_ms`/`config`/`sequence`）；`recv_audio_pcm(pipe)` / `recv_audio_pcm_timeout(timeout, pipe)` → `AudioPipe::decode` 后 `PcmFrame`（调用方可选解码）；`audio_frames_received()`；期间视频/输入被缓存不丢 |
| **采集吞吐（WP7w）** | `FrameSource::frame_ready()`（默认 `true`）；`XcapFrameSource` 后台线程连续抓帧 + 只保留最新帧（`start()` / `is_running()` / `captured_frames()` / `with_min_interval()`）；`HostSession` 无新帧时 2 ms 退避、不阻塞音频/输入；实测 1280×720 6.2–7.1 → 10.1–11.4 fps、会话循环 6–9 → 374–433 次/秒（`examples/capture_throughput.rs`、[docs/ai/调研-采集吞吐.md](../../../docs/ai/调研-采集吞吐.md)） |
| 会话统计 | `HostStats` / `HostSummary`（`stop_reason`、视频/音频/输入计数、`MediaStats`、`AudioStats`、`ReceiverStats`、`connection_closed`），可 serde JSON；`HostSession::stats()` 取消后仍可读 |
| 会话 e2e 测试 | `tests/session_e2e.rs`：`HostSession`（8 帧 320×240 + `MockInjector`）↔ `ControllerSession`：解码 8 帧 + 收帧中交错发 `Tap`/`Swipe`/`Key`/`Tap` → Host 按序注入 18 条 `DesktopInput`；另含 `tokio::time::timeout` 取消 + `ConnectionClosed` 与 `max_frames=3` 结束条件用例 |
| **音频会话 e2e 测试（WP8c）** | `tests/audio_session_e2e.rs`：`HostSession`（8 帧视频 + 20 帧 48 kHz 立体声 440 Hz 正弦 + `MockInjector`）↔ `ControllerSession`：先收 20 帧音频（视频缓存不丢）再取 8 帧视频，解码 corr / SNR 校验，收完媒体后发 `Tap` → Host 注入；另含 0 视频 + 10 帧单声道音频的 `next_audio`/`recv_audio_pcm_timeout` 用例与 `audio` 无音频源报错用例 |

**运行时依赖**：同仓库 `sglink-input`（`InputInjector` / `map_interconnect_event`；传递引入的
`enigo 0.6` 已在 workspace 锁定）、**`sglink-audio`（WP8b：`AudioConfig` / `OpusEncoder` 类型复用；
传递引入 `opus` / `cpal` 等，见其 README）**、`sglink-flow`、`sglink-interconnect`、`sglink-media`、
`serde`、`thiserror`；dev-dependencies 为 `sglink-server`、`sglink-rtc`、`sglink-connect`、
`serde_json` 与 `tokio`（`rt-multi-thread` / `macros` / `time`，测试 runtime）。
没有新增外部 crate 版本（`Cargo.lock` 只给 `sglink-stream` 的依赖列表加了 `sglink-audio` 一行，
其传递依赖 `cpal` 等由 `sglink-audio` 引入）。

> **WP8b 音频增量**：`sglink-stream` 只做 **Opus 原始包**的分发（`MediaPacket{codec:2}` → `OpusFrame`），
> 不内置编解码器；编码 / 解码由 `sglink-audio` 负责。`CODEC_H264` / `Incoming::Video` / 会话循环
> 行为**未改动**（原有 35 个测试全绿）。
>
> **WP8c 音频会话增量**：`HostSession` 新增可选音频源路径（`SineToneSource`/自定义
> `AudioSource` → `sglink-audio::AudioPipe` 编码 → `send_audio`），`ControllerSession` 新增
> `recv_audio*` / `next_audio` / 可选 `recv_audio_pcm*`；纯视频会话（未设置音频源）行为与
> 统计字段兼容（新增的 `HostStats.audio_*` / `HostSummary.audio*` 默认 0）。仍**不做**
> AEC / NS / AGC、抖动缓冲、A/V 同步（见 §6）。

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

**音频：`codec = 2`（`CODEC_OPUS`，WP8b）**

`MediaPacket` 没有音频专用字段，约定复用 `width` / `height`：

| `MediaPacket` 字段 | 音频含义 |
|---|---|
| `codec: u8` | **`2`** = Opus（`CODEC_OPUS`） |
| `flags: u8` | 恒 `0`（音频没有关键帧概念） |
| `width: u16` | `config.channels`（1 或 2） |
| `height: u16` | `config.frame_duration_ms`（5 / 10 / 20 / 40 / 60） |
| `pts_ms: u64` | 发送端时间戳（毫秒）：`send_audio` 自动 `0, 20, 40, …`（按帧长）；`send_audio_at` / `send_opus_frame` 原样透传 |
| `payload: Vec<u8>` | **原始 Opus 包**（一个帧，默认 20 ms；由 `sglink_audio::OpusEncoder` 产出） |

- 采样率固定 48 kHz（`AudioConfig` 当前只支持 48 kHz）；`media_packet_from_opus` 会校验
  `config` 与非空包，非法 → `StreamError::Protocol`。
- 收端 `StreamReceiver` 对 codec=2 **不解码**：校验 `width`/`height` 能否组成合法 `AudioConfig`
  （`AudioConfig::new(48_000, width, height).validate()`）且负载非空，然后交付
  `Incoming::Audio(OpusFrame { packet, pts_ms, config, sequence })`；`sequence` 是本接收端
  音频到达序号（从 0 起）。校验失败 → `StreamError::Protocol`，**不计入任何统计**。
- codec=1 仍走 `VideoDecoder` → `Incoming::Video`；未知 codec → `Protocol`。
- 这是**本项目内部约定**（不是标准 RTP / WebRTC 音频布局）；两端必须同为 WP8b 及以上版本。
  音频 PTS 与视频 PTS 是**两条独立时间线**（`next_pts_ms` / `next_audio_pts_ms`），不做音画同步。

### 2.3 输入：`LinkMessage::Input(InputEvent)`

`InputEvent` 原样序列化在 `LinkMessage::Input` 中（`sglink-interconnect::channel`）：
`Tap { x, y }`、`Swipe { from_x, from_y, to_x, to_y, duration_ms }`、`Key { code, down }`、
`Text { text }`。坐标为归一化 `0.0–1.0`。接收端原样返回 `Incoming::Input(InputEvent)`，
不做坐标映射（映射/注入属于 `sglink-input` / 上层）。

### 2.4 其它消息

除 `Media` / `Input` 外的任何 `LinkMessage`（`Chat` / `Pong` / `Event` / `Hello` …）
不解析、不改写，作为 `Incoming::Other(LinkMessage)` 交付；`Chat` 已在端到端测试中验证。
`StreamError::Protocol` 用于：文本帧、未知 `MediaPacket.codec`、超范围宽高、非法音频
`width`/`height` 元数据、空 Opus 包。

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
    pub fn audio_stats(&self) -> AudioStats;
    pub fn next_audio_pts_ms(&self) -> u64;

    pub async fn send_video(&mut self, conn: &mut Connection, frame: &YuvFrame)
        -> Result<MediaStats, StreamError>;
    pub async fn send_video_at(&mut self, conn: &mut Connection, frame: &YuvFrame, pts_ms: u64)
        -> Result<MediaStats, StreamError>;
    pub async fn send_audio(&mut self, conn: &mut Connection, packet: &[u8], config: AudioConfig)
        -> Result<AudioStats, StreamError>;
    pub async fn send_audio_at(&mut self, conn: &mut Connection, packet: &[u8],
        config: AudioConfig, pts_ms: u64) -> Result<AudioStats, StreamError>;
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
- **`send_audio`（WP8b）**：发送**已编码**的 Opus 包（`sglink-audio::OpusEncoder::encode` 的产物）。
  自动音频 PTS 首帧 0，之后每帧 `+ config.frame_duration_ms`（默认 20 ms）；
  `next_audio_pts_ms` 独立于视频 `next_pts_ms`；`audio_stats()` 与 `stats()` 独立。
  `send_audio_at` 可显式 PTS（发送后 `next_audio_pts_ms = pts_ms + frame_duration_ms`）。
- `AudioStats` 字段：`frames_sent`、`payload_bytes_sent`、`wire_bytes_sent`、
  `last_payload_bytes`、`last_pts_ms`。发送失败时不增加统计。

### 3.2 自由函数

```rust
pub async fn send_link_message(conn: &mut Connection, message: &LinkMessage)
    -> Result<usize, StreamError>; // 整帧字节数
pub async fn send_input(conn: &mut Connection, event: &InputEvent)
    -> Result<usize, StreamError>;
pub async fn send_opus_frame(conn: &mut Connection, packet: &[u8], config: AudioConfig,
    pts_ms: u64) -> Result<usize, StreamError>; // 无状态：显式 PTS，返回整帧字节数
pub fn media_packet_from_encoded(encoded: EncodedFrame, pts_ms: u64)
    -> Result<MediaPacket, StreamError>;
pub fn media_packet_from_opus(config: AudioConfig, packet: Vec<u8>, pts_ms: u64)
    -> Result<MediaPacket, StreamError>;
```

`send_input(conn, &event)` 等价于
`send_link_message(conn, &LinkMessage::Input(event.clone()))`，返回整帧字节数（`Tap` 约
29 字节）。不需要编码器的一端（例如只发输入的控制端）可直接用它。
`send_opus_frame` 同理是纯音频发送端的无状态入口（不维护自动 PTS / 统计）。
**音频编码器 `sglink_audio::OpusEncoder` 需要调用方持有**（本 crate 不代管编码器）：
`packet = encoder.encode(pcm_frame)` → `sender.send_audio(&mut conn, &packet, config)`。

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

    pub async fn recv_audio(&mut self, conn: &mut Connection)
        -> Result<Option<OpusFrame>, StreamError>;
    pub async fn recv_audio_timeout(&mut self, conn: &mut Connection, timeout: Duration)
        -> Result<Option<OpusFrame>, StreamError>;

    pub async fn recv_input(&mut self, conn: &mut Connection)
        -> Result<Option<InputEvent>, StreamError>;
    pub async fn recv_input_timeout(&mut self, conn: &mut Connection, timeout: Duration)
        -> Result<Option<InputEvent>, StreamError>;
}
```

- 入站 `LinkMessage` 的分类语义：`Media` → 按 codec 分派：codec=1 → `VideoDecoder::decode`，
  若 `decode` 返回 `Ok(None)`（空负载 / 仅 SPS/PPS）则计数 `undecoded_media` 并继续读下一条，
  不产出 `Incoming`；**codec=2 → 校验音频元数据 / 非空负载 → `Incoming::Audio(OpusFrame)`**
  （原始包，不解码）。`Input` → `Incoming::Input`；其余 → `Incoming::Other`。
- `ReceiverStats`：`frames_received`（视频）、`frames_decoded`、`audio_frames_received`（音频，
  不计入 `frames_received`）、`keyframes_received`、`undecoded_media`、`input_events`、
  `other_messages`、`wire_bytes_received`。音频校验失败不计入 `audio_frames_received`。
- `DecodedFrame`：`yuv: YuvFrame`（紧凑 I420，`validate()` 可用）、`width`、`height`、
  `keyframe`（来自 `MediaPacket.flags` bit0）、`pts_ms`、`codec`、`payload_len`（收到的
  Annex-B 字节数）、`sequence`（本接收端解码成功序号，从 0 起）。
- `Incoming`：`Video(DecodedFrame)` / **`Audio(OpusFrame)`** / `Input(InputEvent)` /
  `Other(LinkMessage)`。
  `OpusFrame`：`packet`（原始 Opus 包）、`pts_ms`、`config: AudioConfig`、`sequence`（音频到达
  序号，从 0 起）。解码示例：`decoder.decode(Some(&frame.packet), frame.config.samples_per_frame())`。

### 3.4 `StreamError`

| 变体 | 何时 |
|---|---|
| `Flow(FlowError)` | 连接关闭以外的 flow 错误（发送失败、RTC Failed、中继错误等） |
| `Frame(ChannelError)` | `to_frame` / `from_frame` 失败（非法 ULEB128/CBOR、**帧 > 256 KiB**） |
| `Media(MediaError)` | OpenH264 编码/解码失败、配置非法、YUV 帧非法 |
| `Capture(CaptureError)` | `XcapFrameSource::next_frame` 的屏幕采集失败（权限/显示器/目标尺寸） |
| `Input(InputError)` | `HostSession::run` 中 `InputInjector::inject_all` 失败（权限/后端/参数，遇错即停） |
| `Source(String)` | 本地帧源配置错误（如 `TestPatternSource` 宽高不是正偶数） |
| `Protocol(String)` | 文本帧、未知 `MediaPacket.codec`、宽高超出 `u16`、非法音频元数据 / 空 Opus 包等协议违例 |
| `Timeout { operation, elapsed }` | `recv_*_timeout` / `next_message_timeout` 超时（`FlowError::Timeout` 也会映射到这里） |

### 3.5 会话循环（HostSession / ControllerSession）

> S6 / WP7n。会话**拥有**一个 `Connection`，所有收发都在 `&mut self` 方法里串行执行，
> 从而避免 `Connection` 与 `StreamSender` / `StreamReceiver` 的借用冲突。同一时刻只有
> 一个 `recv*` 在途；调用方不再直接借连接——需要其它消息时用 `send_link_message` /
> `next_message*`，或 `into_connection()` 取回连接。
>
> 输入模型 / 映射 / 注入见 [`packages/core/sglink-input/README.md`](../sglink-input/README.md)：
> `InputEvent` 的 `Tap`/`Swipe` 是归一化 `0.0–1.0` 坐标，`map_interconnect_event(event, w, h)`
> 映射为绝对屏幕像素的 `DesktopInput`，`InputInjector::inject_all` 按序注入。

#### 3.5.1 帧源

```rust
pub trait FrameSource: Send {
    /// 下一帧 I420；`Ok(None)` = 帧源耗尽（一次性的测试图案 / 预录帧）。
    fn next_frame(&mut self) -> Result<Option<YuvFrame>, StreamError>;
    /// 现在调用 `next_frame` 能否**立刻**拿到一帧（不阻塞）；默认 `true`。
    fn frame_ready(&mut self) -> bool { true }
}
impl<T: FrameSource + ?Sized> FrameSource for Box<T> { /* 委托 */ }

pub struct TestPatternSource { /* width, height, frames, next_phase */ }
impl TestPatternSource {
    pub fn new(width: u32, height: u32, frames: u32) -> Result<Self, StreamError>;
    pub const fn dimensions(&self) -> (u32, u32);
    pub const fn frame_count(&self) -> u32;
    pub const fn produced(&self) -> u32;
    pub const fn remaining(&self) -> u32;
    pub const fn is_exhausted(&self) -> bool;
}

// WP7w：后台线程连续抓帧 + 只保留最新帧
pub struct XcapFrameSource { /* ScreenCapture + 抓帧线程 */ }
impl XcapFrameSource {
    pub fn new(monitor_index: usize) -> Self; // 显示器原始分辨率
    pub fn with_target_size(monitor_index: usize, width: u32, height: u32)
        -> Result<Self, StreamError>;
    pub const fn monitor_index(&self) -> usize;
    pub const fn target_size(&self) -> Option<(u32, u32)>;
    pub const fn capture(&self) -> &ScreenCapture;
    pub fn start(&mut self);                                  // 预热抓帧线程（幂等）
    pub fn is_running(&self) -> bool;
    pub fn captured_frames(&self) -> u64;                     // 线程累计发布帧数
    pub const fn with_min_interval(self, Option<Duration>) -> Self; // 默认 None=自由连续抓帧
}
```

- `TestPatternSource::new(w, h, n)` 校验宽高为正偶数（非法 → `StreamError::Source`，不 panic）；
  第 `i` 帧是 `YuvFrame::test_pattern(w, h, i)`（phase 从 0 递增），产出 `n` 帧后
  `next_frame` 返回 `Ok(None)`；`frames = 0` 立即耗尽。
- **`XcapFrameSource` 用后台线程连续抓帧**（WP7w / task-49）：独立标准库线程循环调
  `ScreenCapture::capture_yuv()`（xcap RGBA → BT.601 limited-range I420），只把**最新一帧**
  放进 `Arc<(Mutex<Option<YuvFrame>>, Condvar)>` 槽（旧帧直接被覆盖丢弃，不排队、不积压）。
  `next_frame` 取走最新帧、**永不 `Ok(None)`**；`frame_ready` 非阻塞判断有没有未取走的新帧。
  `HostSession::run` 先问 `frame_ready()`，没有新帧就毫秒级退避——xcap 单帧 74–97 ms 的
  同步抓帧**不再占用** tokio 任务（音频 20 ms、输入处理照常）。
  - 懒启动：构造不碰系统权限，第一次 `frame_ready()` / `next_frame()` 才起线程（也可显式
    `start()` 预热，省掉第一帧 ~100 ms 等待）；
  - 抓帧失败（权限撤销 / 显示器热插拔）→ 错误存槽，下一次 `next_frame()` 以
    `StreamError::Capture` 上抛（线程随后退出），不是静默黑屏；
  - `Drop` 通知线程退出并 `join`（最长等当前一帧，~100 ms）；
  - 真实采集吞吐见 [docs/ai/调研-采集吞吐.md](../../../docs/ai/调研-采集吞吐.md)（本机 1280×720:
    抓帧仍是 ~97 ms 下限；解耦换来的是音频/输入不再被阻塞 + 画面永远是最新的）。
- 帧尺寸必须与 `VideoEncoder` 配置一致，否则 `run` 在编码时以 `StreamError::Media` 结束
  （不自动缩放/改配置）。`FrameSource` 是**同步** trait；异步节奏与输入处理由 `HostSession`
  负责。`frame_ready` 有默认实现（`true`），自定义同步帧源不用改代码、语义与之前一致。

**音频源（WP8c）**：

```rust
pub trait AudioSource: Send {
    /// 下一帧 16-bit 交错 PCM；`Ok(None)` = 音频源耗尽。
    fn next_audio(&mut self) -> Result<Option<PcmFrame>, StreamError>;
}
impl<T: AudioSource + ?Sized> AudioSource for Box<T> { /* 委托 */ }

pub struct SineToneSource { /* config, frames, produced, next_sample, tone_hz, amplitude */ }
pub type TestToneSource = SineToneSource; // 别名
impl SineToneSource {
    pub fn new(frames: u32) -> Result<Self, StreamError>; // 48 kHz / 2ch / 20 ms、440 Hz、振幅 0.4
    pub fn with_config(config: AudioConfig, frames: u32) -> Result<Self, StreamError>;
    pub fn tone(config: AudioConfig, frames: u32, frequency_hz: f32, amplitude: f32)
        -> Result<Self, StreamError>;
    pub const fn config(&self) -> AudioConfig;
    pub const fn frame_count(&self) -> u32;
    pub const fn produced(&self) -> u32;
    pub const fn remaining(&self) -> u32;
    pub const fn is_exhausted(&self) -> bool;
    pub const fn frequency_hz(&self) -> f32;
    pub const fn amplitude(&self) -> f32;
}
```

- `SineToneSource`（别名 `TestToneSource`）产出**连续相位**的正弦 PCM：第 `i` 帧覆盖全局
  样本 `i × samples_per_frame ..`，不会在每帧开头重置相位，因此对端解码后可与源 PCM
  直接做相关性 / SNR 校验（`tests/audio_session_e2e.rs`：`corr=0.9998`、`SNR=33.49 dB`）。
  默认 `AudioConfig::stereo()`（48 kHz / 2ch / 20 ms = 1920 个 `i16`/帧）、440 Hz、振幅 0.4；
  `with_config` 可改单声道 / 帧长，`tone` 可改频率（`(0, Nyquist)`）与振幅（`(0, 1]`）。
  两个声道样本相同。产出 `frames` 帧后 `next_audio` 返回 `Ok(None)`；`frames = 0` 立即耗尽。
- 非法帧格式 / 频率 / 振幅 → `StreamError::Source`（不 panic）。`AudioSource` 是**同步**
  trait；音频编码（`sglink-audio::AudioPipe`）、20 ms 节奏与发送由 `HostSession::run` 负责。
- 真实麦克风（`sglink_audio::MicCapture`）**尚未**接入会话（它是阻塞式 cpal 采集，需
  权限/阻塞桥接；见 §6）；需要时可用自定义 `AudioSource` 包装 `MicCapture::recv_frame`。
  `Box<dyn AudioSource>` 可直接传给 `HostSession::with_audio_source`。

#### 3.5.2 `HostSession`（被控端）

```rust
pub struct HostSession<S, I> { /* conn, sender, receiver, source, injector, screen_size, config, stats, audio_source/audio */ }

impl<S: FrameSource, I: InputInjector> HostSession<S, I> {
    pub fn new(
        conn: Connection,
        sender: StreamSender,
        source: S,
        injector: I,
        screen_size: (u32, u32),
    ) -> Result<Self, StreamError>; // Err 仅来自 StreamReceiver（OpenH264 解码器）初始化
    pub fn with_config(self, config: HostSessionConfig) -> Self;
    /// 设置音频源（链式；A: AudioSource + 'static）。设置后 run 按帧长（20ms）发 Opus。
    pub fn with_audio_source<A: AudioSource + 'static>(self, source: A) -> Self;
    pub async fn run(&mut self) -> Result<HostSummary, StreamError>;
}

impl<S, I> HostSession<S, I> {
    pub const fn stats(&self) -> HostStats;
    pub fn audio_config(&self) -> Option<AudioConfig>;
    pub const fn audio_stats(&self) -> AudioStats;       // sender.audio_stats()
    pub const fn media_stats(&self) -> MediaStats;       // sender.stats()
    pub const fn receiver_stats(&self) -> ReceiverStats; // 入站（主机侧通常只有 input_events）
    pub fn pending(&self) -> usize;
    pub const fn sender(&self) -> &StreamSender;   // + sender_mut()
    pub const fn source(&self) -> &S;              // + source_mut()
    pub const fn injector(&self) -> &I;            // + injector_mut()
    pub const fn connection(&self) -> &Connection; // + connection_mut(), into_connection()
    pub const fn screen_size(&self) -> (u32, u32);
    pub async fn close(&mut self) -> Result<(), StreamError>;
    pub async fn next_message(&mut self) -> Result<Option<Incoming>, StreamError>;
    pub async fn next_message_timeout(&mut self, timeout: Duration)
        -> Result<Option<Incoming>, StreamError>;
    pub async fn send_link_message(&mut self, message: &LinkMessage) -> Result<usize, StreamError>;
}
```

音频配置（`HostSessionConfig.audio`，WP8c）：

```rust
pub struct HostSessionConfig {
    pub max_frames: Option<u64>,
    pub input_grace: Duration,
    pub audio: Option<HostAudioConfig>, // None = 未通过配置启用；有音频源时用默认 HostAudioConfig
}
impl HostSessionConfig {
    pub const fn with_audio(self, audio: HostAudioConfig) -> Self;
    pub fn with_audio_config(self, config: AudioConfig) -> Self; // 默认 Opus 参数
}

pub struct HostAudioConfig {
    pub config: AudioConfig, // 48 kHz、1/2 声道、5–60 ms；默认立体声 20 ms
    pub opus: OpusConfig,    // 默认 64 kbps / Voip / FEC
}
impl HostAudioConfig {
    pub fn new(config: AudioConfig) -> Self;
    pub const fn with_opus(self, opus: OpusConfig) -> Self;
}
```

音频启用规则：**设置音频源即启用音频**（`HostSession::with_audio_source`）；此时
`config.audio = None` 表示用默认 `HostAudioConfig`，`Some(...)` 覆盖帧格式 / Opus 参数
（音频源第一帧的 `PcmFrame::config()` 必须与 `config.audio.config` 一致，否则 `run` 报
`StreamError::Source`）。只设 `config.audio = Some(...)` 而未设置音频源 → `run()` 返回
`StreamError::Source`（不取任何帧、不关闭连接）。纯视频会话不设两者，行为与 WP7n 相同。

`S` 是帧源（`TestPatternSource` / `XcapFrameSource` / `Box<dyn FrameSource>` / 自定义），
`I` 是 `sglink_input::InputInjector`（真实 `EnigoInjector` 或测试 `MockInjector`）。
`HostSession::new` 内部创建自己的 `StreamReceiver` 来读入站消息（不要求主机端收视频；
主机只处理 `Input`，其它入站消息被缓存）。

**`run()` 循环**（按顺序、无并发 `recv`）：

1. 从 `FrameSource::next_frame` 取一帧；第一帧立即发送，之后每帧间隔
   `interval = max(1, 1000 / fps)` ms。`fps` 取 `sender.encoder().config().fps`，
   与 `StreamSender::send_video` 的自动 PTS（30fps → 0, 33, 66, …）同源，避免节奏/PTS 漂移。
2. 在“等下一帧”的间隔里循环调用 `StreamReceiver::recv_input_timeout(&mut conn, 剩余时间)`：
   每收到一条 `InputEvent` → `map_interconnect_event(event, screen_w, screen_h)` →
   `injector.inject_all(&mapped)`（同步）；随后继续等到本帧间隔截止。
   输入不匹配消息（如 `Chat`）由接收端 FIFO 缓存，不丢（`pending()` 可观察）。
3. 结束条件见下表；帧源结束 / 达到 `max_frames` 后进入 `input_grace`（默认 500ms），
   继续读并注入迟到输入，到点或连接关闭即结束，返回 `HostSummary`。
4. 不追帧：下一帧从本次 `send_video` 完成后开始计时；慢编码/慢网络只会降低实际 fps
   （没有发送队列/丢帧策略/背压）。
5. **音频（WP8c）**：设置音频源后，同一循环里还维护一条音频时间线——首帧立即发，之后
   每帧间隔 `PcmFrame::config().frame_duration()`（默认 20 ms）。到点则取
   `AudioSource::next_audio` → `AudioPipe::encode_frame`（Opus）→
   `StreamSender::send_audio`（自动音频 PTS `0, 20, 40, …`，与视频 PTS 独立）。
   等待时取「下一个视频截止时间 / 下一个音频截止时间」中较早者，并在空隙里继续
   `recv_input_timeout` 读输入。视频先到点就先发视频、音频先到点就先发音频——**谁都不
   会饿死**：8 帧 30fps 视频（~231 ms）与 20 帧 20 ms 音频（~400 ms）会在同一次 `run`
   里全部发完。音频源耗尽只停音频；视频源耗尽 / `max_frames` 只停视频；两者都结束才
   进入 `input_grace`。音频编码/源错误 → `StreamError::{Audio, Source}`（连接已关闭导致
   的 `send_audio` 失败按 `ConnectionClosed` 正常结束）。

**结束条件 / `HostStopReason`**：

| 条件 | 行为 |
|---|---|
| `SourceExhausted` | 视频 `FrameSource::next_frame` 返回 `Ok(None)`（配置了音频源时音频源也已耗尽）；随后处理 `input_grace` |
| `MaxFrames` | 已从视频帧源取 `max_frames` 帧（**计入被编码器跳过的帧**：`frames_taken`，不是 `frames_sent`）；配置了音频源时**音频仍继续发到音频源耗尽**，随后处理 `input_grace`。`max_frames = 0` 不取视频帧，但仍会发完音频源并等 `input_grace` 的输入 |
| `ConnectionClosed` | 读输入返回 `Ok(None)`、循环检查 `conn.is_closed()` 为真，或 `send_video` / `send_audio` 失败时连接已关闭（**按正常结束**，不再上抛 `FlowError`）。`HostSummary.connection_closed = true` |
| 调用方取消 | 把 `run()` 的 future 放进 `tokio::select!` / `tokio::time::timeout` 并 drop。**不返回 summary**；`stats()` / `media_stats()` / `receiver_stats()` 仍可读。`Connection::recv*` 取消安全；被取消的那次 `send_video` 至多丢当前帧或不确定是否已发出。取消后可显式 `close().await` 或继续 `next_message*` |
| 错误 | 帧源/音频源/采集/编码/帧过大/输入注入/flow（连接未关闭）错误以 `StreamError` 上抛并结束 `run`（音频编解码 → `StreamError::Audio`；注入失败经 `StreamError::Input` 快速失败，`inject_all` 不回滚已注入事件） |

- `input_grace`：宽限期间连接关闭会提前结束并令 `connection_closed = true`，但
  `stop_reason` 保留 `SourceExhausted`/`MaxFrames`（主因是帧源结束）。
- `screen_size`：`map_interconnect_event` 的屏幕像素宽高。`Tap`/`Swipe` 映射到
  `0..=w-1`/`0..=h-1`；0 宽或高时 Tap/Swipe 映射为空，Key/Text 仍可用。
  采集有 DPI 缩放/目标尺寸时，调用方应传**输入坐标系**的桌面像素尺寸，不要盲目用编码器尺寸。
- 主机端 `next_message*` **不经过 map→inject**：只用于取回缓存的 `Other`/`Video` 或手动处理
  `Input`；`run` 借用 `&mut self`，不能与其同时调用。主机端不消费的非 Input 入站消息会缓存
  在 `pending()`，长期运行需要自行取走。
- `HostSession` 在 `S`/`I`/`Connection` 满足 `Send` 时可 `tokio::spawn`（标准实现均满足；
  测试锁定 `HostSession<TestPatternSource, MockInjector>: Send`）。
- **音频统计（WP8c）**：`HostStats.{audio_frames_taken, audio_frames_sent}`（实时；取消后
  仍可读）、`HostSummary.{audio_frames_taken, audio_frames_sent, audio: AudioStats}`、
  `HostSession::audio_stats()`；`AudioStats` 含 `frames_sent`、`payload_bytes_sent`、
  `wire_bytes_sent`、`last_payload_bytes`、`last_pts_ms`。`HostSummary.audio_frames_sent`
  取 `sender.audio_stats().frames_sent`，与 `summary.audio.frames_sent` 一致。

#### 3.5.3 `ControllerSession`（控制端）

```rust
pub struct ControllerSession { /* conn, StreamReceiver（含解码器 + 缓存） */ }

impl ControllerSession {
    pub fn new(conn: Connection) -> Result<Self, StreamError>;
    pub fn with_receiver(conn: Connection, receiver: StreamReceiver) -> Self;
    pub async fn recv_frame(&mut self) -> Result<Option<DecodedFrame>, StreamError>;
    pub async fn recv_frame_timeout(&mut self, timeout: Duration)
        -> Result<Option<DecodedFrame>, StreamError>;
    pub async fn recv_audio(&mut self) -> Result<Option<OpusFrame>, StreamError>;
    pub async fn next_audio(&mut self) -> Result<Option<OpusFrame>, StreamError>; // recv_audio 别名
    pub async fn recv_audio_timeout(&mut self, timeout: Duration)
        -> Result<Option<OpusFrame>, StreamError>;
    pub async fn recv_audio_pcm(&mut self, pipe: &mut AudioPipe)
        -> Result<Option<PcmFrame>, StreamError>;
    pub async fn recv_audio_pcm_timeout(&mut self, timeout: Duration, pipe: &mut AudioPipe)
        -> Result<Option<PcmFrame>, StreamError>;
    pub const fn audio_frames_received(&self) -> u64;
    pub async fn next_message(&mut self) -> Result<Option<Incoming>, StreamError>;
    pub async fn next_message_timeout(&mut self, timeout: Duration)
        -> Result<Option<Incoming>, StreamError>;
    pub async fn recv_input(&mut self) -> Result<Option<InputEvent>, StreamError>;
    pub async fn recv_input_timeout(&mut self, timeout: Duration)
        -> Result<Option<InputEvent>, StreamError>;
    pub async fn send_input(&mut self, event: &InputEvent) -> Result<usize, StreamError>;
    pub async fn send_link_message(&mut self, message: &LinkMessage) -> Result<usize, StreamError>;
    pub const fn stats(&self) -> ReceiverStats;
    pub fn pending(&self) -> usize;
    pub const fn connection(&self) -> &Connection; // + connection_mut(), into_connection()
    pub async fn close(&mut self) -> Result<(), StreamError>;
}
```

- `recv_frame`（无限等） / `recv_frame_timeout(timeout)`（UI 主循环推荐：每帧 10–15s 上限）：
  `Ok(Some(DecodedFrame))` = 解出一帧；`Ok(None)` = 对端关闭；`Err(Timeout)` = 超时；
  其它解码/协议/flow 错误同 `StreamReceiver`。**期间读到的 `Input`/`Other` 进入接收端内存
  缓存，不丢**；`pending()` 可观察，`next_message*` / `recv_input*` 按到达顺序取回（与
  `recv_frame*` 二选一或交替）。
- **音频（WP8c）**：`recv_audio` / `recv_audio_timeout` / `next_audio`（别名）只等 Opus
  音频，返回未解码的 `OpusFrame { packet, pts_ms, config, sequence }`（`sequence` 按音频
  到达顺序 0 起）；期间到达的视频帧 / 输入 / 其它消息进入接收端缓存不丢，之后
  `recv_frame*` / `next_message*` 按到达顺序取回（e2e 正是先收 20 帧音频、再取回 8 帧
  视频）。**可选解码**：`recv_audio_pcm[_timeout]` 用调用方持有的
  `sglink_audio::AudioPipe` 解码为 `PcmFrame`（帧格式不一致 → `StreamError::Protocol`，
  libopus 失败 → `StreamError::Audio`）；需要 PLC / FEC 时用 `recv_audio` 后自行驱动
  `sglink_audio::OpusDecoder`。音频帧统计为 `stats().audio_frames_received`（不计入
  `frames_received`），`audio_frames_received()` 是便捷入口。
- `send_input(&InputEvent)` = 自由函数 `send_input` 的会话版：`LinkMessage::Input` →
  `to_frame` → `send_bytes`，返回整帧字节数（Tap ≈ 29 B）。`send_link_message` 可发 `Chat` 等。
- 所有方法 `&mut self` 串行，所以“收到一帧 → 发 Tap/Swipe”的交替调用不会与接收争用连接；
  也没有内部并发任务/锁，不存在死锁。超时只包单次 `recv_frame_timeout`：整个会话循环由
  调用方用 `tokio::time::timeout` 兜底。
- `into_connection()` 取回连接；`close().await` 幂等关闭。`ControllerSession::new` 的 `Err`
  只来自 OpenH264 解码器初始化。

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

### 4.2 会话循环示例（`HostSession` + `ControllerSession`）

```rust
use std::time::Duration;

use sglink_flow::Connection;
use sglink_input::MockInjector;
use sglink_interconnect::channel::InputEvent;
use sglink_media::VideoEncoderConfig;
use sglink_stream::{
    ControllerSession, HostAudioConfig, HostSession, HostSessionConfig, SineToneSource,
    StreamError, StreamSender, TestPatternSource,
};

// `a` = 控制端（alice）的连接，`b` = 被控端（bob）的连接（建连见 §4.1 / tests/session_e2e.rs）。
async fn run_sessions(a: Connection, b: Connection) -> Result<(), StreamError> {
    // ── bob：被控端。真实屏幕把 TestPatternSource 换成 XcapFrameSource::new(0) ──
    let mut host = HostSession::new(
        b,
        StreamSender::from_config(
            VideoEncoderConfig::new(320, 240, 30, 1_000_000).with_skip_frames(false),
        )?,
        TestPatternSource::new(320, 240, 8)?,
        MockInjector::new(), // 真实注入用 EnigoInjector::without_prompt()?（macOS 需辅助功能权限）
        (320, 240),          // 输入映射用的桌面像素尺寸
    )?
    // 可选音频：20 帧 48 kHz 立体声 20 ms 正弦（400 ms；比 8 帧视频长，会继续发完）。
    .with_audio_source(SineToneSource::new(20)?)
    .with_config(
        HostSessionConfig::default()
            .with_input_grace(Duration::from_secs(2))
            .with_audio(HostAudioConfig::default()),
    );

    // ── alice：控制端 ──
    let mut controller = ControllerSession::new(a)?;
    let host_task = tokio::spawn(async move { host.run().await });

    // 收帧的同时交错发输入：Host 在帧间隔 / 收尾宽限里映射并注入。
    for phase in 0..8u32 {
        let frame = controller
            .recv_frame_timeout(Duration::from_secs(15))
            .await?
            .expect("connection closed");
        assert_eq!(frame.dimensions(), (320, 240));
        if phase == 1 {
            controller
                .send_input(&InputEvent::Tap { x: 0.5, y: 0.5 })
                .await?;
        }
    }

    // 收音频：视频收帧期间到达的音频被 StreamReceiver 缓存，这里逐帧取回；
    // 需要 PCM 时用 recv_audio_pcm_timeout(timeout, &mut AudioPipe)。
    for index in 0..20usize {
        let audio = controller
            .recv_audio_timeout(Duration::from_secs(15))
            .await?
            .expect("connection closed before audio");
        assert_eq!(audio.sequence, index as u64);
        assert_eq!(audio.pts_ms, index as u64 * 20); // 自动音频 PTS
    }

    let summary = tokio::time::timeout(Duration::from_secs(20), host_task)
        .await
        .expect("host run timed out")
        .expect("host task join")
        .expect("host run");
    assert_eq!(summary.frames_sent, 8);
    assert_eq!(summary.audio_frames_sent, 20);
    assert_eq!(summary.audio.frames_sent, 20);

    controller.close().await?;
    Ok(())
}
```

- e2e 用 `tokio::join!(host_run, controller_run)` 而不是 `spawn`（同一 task 里两个 future
  即可并发；也避免测试对 `'static` 的要求）；`HostSession` 本身在 `Send` 时也能 `spawn`，
  有编译期 `session_types_are_send_for_tokio_spawn` 单测锁定。
- 真实采集：`XcapFrameSource::new(0)`（原始分辨率）或
  `XcapFrameSource::with_target_size(0, 1280, 720)?`。`screen_size` 传**输入坐标系**的
  桌面像素尺寸（DPI 缩放/多显示器见 §6）。
- 取消：`let result = tokio::time::timeout(Duration::from_secs(30), host.run()).await;`
  ——超时会 drop `run()` future（无 summary；`host.stats()` 仍可读；随后 `host.close().await`）。
- 完整可运行版本见 `tests/session_e2e.rs`（含交错输入与取消/关闭断言）。
- 音频会话完整版本见 `tests/audio_session_e2e.rs`：Host 8 帧视频 + 20 帧立体声正弦；
  Controller 先 `recv_audio_timeout` 收 20 帧（视频被缓存），再 `recv_frame_timeout` 取回
  8 帧，`AudioPipe::decode` 解码后与参考正弦做 corr/SNR 校验，媒体收完后发 Tap → Host
  在 `input_grace` 注入；另含音频专用会话与 `audio` 无源报错用例。

## 5. 测试

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home

cargo test -p sglink-stream
cargo clippy -p sglink-stream --all-targets -- -D warnings
cargo fmt -p sglink-stream -- --check
```

最近一次结果（WP8b 后）：**28 unit + 1 audio e2e + 3 e2e + 3 session e2e + 5 doctest = 40 passed,
0 failed**；`tests/audio_e2e.rs` 约 0.18s、`tests/e2e.rs` 约 0.48s、`tests/session_e2e.rs` 约 2.49s
（主用例含 2s 收尾输入宽限）；clippy `-D warnings` 干净、fmt 干净（2026-12-25，本机 macOS）。
（WP8b 前为 24 unit + 3 e2e + 3 session + 5 doctest = 35 passed；音频增量新增 4 个 unit + 1 个 audio e2e，
旧用例未改动、全绿。）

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

### 5.2 单元测试（`src/**`，42 个）

- `protocol`：`EncodedFrame` → `MediaPacket` 的 codec/flags/宽高/PTS/payload 映射
  （首帧关键帧、后续出现 flags=0 的增量帧）；`MediaPacket` / 4 种 `InputEvent` / `Chat`
  经 `to_frame` → `from_frame` 往返；> 256 KiB 的媒体帧被 `to_frame` 拒绝并映射为
  `StreamError::Frame`。**WP8b**：`media_packet_from_opus` → `MediaPacket{codec:2, width=channels,
  height=frame_duration_ms, flags:0}`、`LinkMessage` 往返、`opus_frame_from_media` 还原
  （`sequence` / `pts_ms` / `config`）；非法 config（44.1k / 3ch）/ 空包 / 坏元数据
  （3ch、25 ms）/ 空负载 → `Protocol`。
- `sender`：`pts_step_ms` 随 fps 变化（30→33、60→16、15→66），`encoder_mut().set_fps`
  后自动跟随且 `next_pts_ms` 保留；`from_config`；`MediaStats` JSON 往返与缺省字段回落；
  `encoder_mut().encode` / `force_keyframe` 可用。
- `receiver`：真实 OpenH264 编码帧经 `handle_link_message` 解出 `DecodedFrame`
  （尺寸/I420 校验/关键帧/PTS/序号/亮度范围/MAE）；`Input` → `Incoming::Input`；
  `Chat`/`Pong` → `Incoming::Other`；空负载媒体 → `Ok(None)` + `undecoded_media`；
  未知 codec → `Protocol` 且不计帧；`ReceiverStats` JSON 往返（含 `audio_frames_received`）。
  **WP8b**：codec=2 帧 → `Incoming::Audio(OpusFrame)`，包逐字节原样、config / pts / sequence 正确，
  `audio_frames_received=2` 且 `frames_received=0`；3ch / 25 ms / 空负载 → `Protocol` 且
  `audio_frames_received` 仍为 0。
- `error`：`FlowError::Timeout` → `StreamError::Timeout` 映射；`Protocol` 的 Display。
  **WP8c**：`AudioError` → `StreamError::Audio`（`#[from]`）。
- `source`（10 个）：`TestPatternSource` 恰好 N 帧、phase 递增、逐帧等于
  `test_pattern(phase)`、耗尽后恒 `Ok(None)` 且不前进；`frames=0` 立即耗尽；
  0/奇数宽高 → `StreamError::Source`（不 panic，消息含尺寸）；`Box<dyn FrameSource>`
  委托；`XcapFrameSource` 的显示器下标/目标尺寸/奇数目标拒绝（**不触发真实采集**）。
  **WP7w**：`XcapFrameSource` 懒启动（构造不启动线程、`start()` 幂等）；用注入的假采集
  验证「只保留最新帧」（连续产 4+ 帧后取到的不是第 0 帧、取完槽为空）、抓帧错误经
  `frame_ready()` → `next_frame()` 上抛且线程退出后不再静默 `Ok(None)`、
  `with_min_interval` 把抓帧限速到 ~50 fps、`FakeCaptureSource: Send`。
- `audio_source`（7 个，WP8c）：`SineToneSource` 恰好 N 帧、每帧 48 kHz/2ch/20 ms = 1920
  `i16`、峰值约 0.4×32767、`produced/remaining/is_exhausted`、耗尽后恒 `Ok(None)` 且不前进；
  跨帧相位连续（拼接处跳变 < 900）、L/R 相同；`frames=0` 立即耗尽；自定义 mono 10 ms /
  stereo 40 ms + 频率/振幅（峰值 0.25×32767）；非法频率（0/负/Nyquist/NAN/Inf）、振幅
  （0/负/>1/NAN/Inf）与非法帧格式 → `StreamError::Source`；`Box<dyn AudioSource>` 委托；
  `TestToneSource` 别名。
- `session`（7 个）：`HostSessionConfig` 默认值（`None` / `500ms` / `audio=None`）与 builder；
  `HostAudioConfig` 默认值 / `new` / `with_opus` / `with_audio` / `with_audio_config`；
  `decode_audio_frame` 的 `AudioPipe` 帧格式不一致 → `Protocol`；
  `HostSummary` / `HostStats` serde 往返与缺省字段；`HostStopReason` 的 snake_case
  序列化；`HostSession<TestPatternSource, MockInjector>: Send`、`ControllerSession: Send`
  （可 `tokio::spawn` 的编译期断言）。

### 5.3 会话循环 e2e（`tests/session_e2e.rs`，3 个；真实 `sglink-server` + L2 loopback）

夹具与 §5.1 相同（helper 在测试文件内复制一份，不共享模块）：`RunningServer`（`:memory:`、
随机端口）+ `alice`（控制端）/ `bob`（被控端）两个 `FlowClient`，
`RtcConfig::loopback()` + `connect_peer` 并发建连（断言 `Connection::Rtc` / `Level::P2p`），
然后 `HostSession` / `ControllerSession` 各自拥有 `b` / `a`。不读 `SGLINK_*`、不落盘。

| 测试 | 覆盖 |
|---|---|
| `sessions_stream_eight_frames_and_inject_interleaved_input` | bob `HostSession`：`StreamSender`（320×240 @30fps、1Mbps、`skip_frames=false`）+ `TestPatternSource` 8 帧 + `MockInjector` + `screen_size=(320,240)` + `input_grace=2s`。alice `ControllerSession`：`recv_frame_timeout(15s)` 逐帧收 8 帧（**不丢**），并在收到第 2/4/6/8 帧后交错 `send_input`：`Tap{0.5,0.5}`、`Swipe{0.25,0.5→0.75,0.5,120ms}`、`Key{66,down:true}`、`Tap{0.1,0.9}`。断言：8 帧全部解码——尺寸 `(320,240)`、I420 `validate` 与平面长度、`codec=1`、`sequence=0..7`、自动 PTS `0/33/…/231`、首帧关键帧且存在增量帧、`payload_len>0`、亮度范围 `>32`、对 `test_pattern(phase)` 亮度 MAE `<20`；`summary.stop_reason=SourceExhausted`、`frames_taken=frames_sent=8`、`frames_skipped=0`、`input_events=4`、`desktop_events=18`、`media.keyframes_sent == controller.keyframes_received == 解码关键帧数`、`wire_bytes_sent > payload_bytes_sent`；`MockInjector` 按序收到 `map_interconnect_event` 的**全部 18 条**（Tap=3、Swipe=11、Key=1、Tap=3），前 3 条精确为 `MouseMove{x:160,y:120}` → `MouseButton{Left,down:true}` → `MouseButton{Left,down:false}`；controller 统计 8 帧 / 0 输入 / 0 其它 / `pending()==0` |
| `host_run_can_be_cancelled_and_stops_on_closed_connection` | bob 用 `TestPatternSource::new(320,240,u32::MAX)`（持续源，不会自然耗尽）；`tokio::time::timeout(180ms, host.run())` **取消** `run()`：`timeout` 返回 `Err(Elapsed)`（无 summary），`host.stats().frames_sent >= 1` 且与 `media_stats()` 一致、连接仍可用（取消只 drop future）；controller 同时收到前 3 帧且全部校验通过（首帧关键帧）。随后 `host.close().await` → `connection().is_closed()`；再次 `host.run()` 立即返回 `HostStopReason::ConnectionClosed`（`connection_closed=true`，不再取帧/不等待宽限，`frames_taken/frames_sent` 保留，`input_events=desktop_events=0`，`MockInjector` 为空）。 |
| `host_session_stops_at_max_frames_before_source_exhaustion` | 8 帧 `TestPatternSource` + `max_frames=3` + `input_grace=0`：只发 3 帧即结束，`stop_reason=MaxFrames`（不是 `SourceExhausted`）、`frames_taken=frames_sent=3`、`frames_skipped=0`、`connection_closed=false` 且 `host.connection().is_closed()==false`；帧源 `produced()==3`、`remaining()==5`（未耗尽）；controller 恰好解出 3 帧且逐帧校验（尺寸/PTS/MAE/首帧关键帧）、无输入、`pending()==0`。 |

超时：每个用例整体 20s 截止（`tokio::time::timeout` 包住 `tokio::join!`），单次接收 15s；
取消用例 `CANCEL_AFTER=180ms`、`max_frames` 用例约 0.2s；主用例约 2.3s（8×33ms 发帧 +
33ms 下一帧等待 + 2s `input_grace`），三用例并行共约 2.5s。失败信息带 phase/帧序号与错误，
便于复跑定位。

### 5.4 Opus 音频 e2e（`tests/audio_e2e.rs`，1 个；真实 `sglink-server` + L2 loopback）

夹具与 §5.1 相同（helper 在测试文件内复制一份）：`RunningServer`（`:memory:`、随机端口）+
`alice` / `bob` 两个 `FlowClient`，`RtcConfig::loopback()` + 并发 `connect_peer`。发送端用
`StreamSender::from_config(...)`（只发音频、不编码视频）+ `sglink_audio::OpusEncoder`
（mono / 48 kHz / 20 ms / 默认 64 kbps OpusConfig）逐帧编码 13 帧连续相位的 440 + 660 Hz 正弦：
前 12 帧走 `sender.send_audio(&mut a, &packet, config)`（自动 PTS `0, 20, …, 220`），最后 1 帧走
`send_opus_frame(&mut a, &packet, config, 1_000)`（显式 PTS，不计入 `AudioStats`）。

| 断言 | 实测 / 期望 |
|---|---|
| 收端 `recv_audio_timeout(15s)` 逐帧收 13 帧 | 13 帧；`sequence = 0..12`；`config = mono/48k/20ms` |
| Opus 负载逐字节一致 | 13/13 相等 |
| PTS | 前 12 帧 `0, 20, …, 220`；第 13 帧 `1000` |
| 发端 `audio_stats()` | `frames_sent=12`、`payload_bytes_sent=1877`（落在 12 帧上；第 13 帧由自由函数发送）、`wire_bytes_sent > payload`、`last_pts_ms=220`、`next_audio_pts_ms=240` |
| 收端 `ReceiverStats` | `audio_frames_received=13`、`frames_received=0`、`frames_decoded=0`、`undecoded_media=0`、`input_events=0`、`other_messages=0`、`wire_bytes_received > 0` |
| `OpusDecoder` 顺序解码 13 帧 → 对比原始 PCM | `lag=307`、`corr=0.9980`、`SNR=23.99 dB`（断言 corr>0.9、SNR>8 dB） |
| 整帧字节数（CBOR + ULEB128） | `wire=2682 B`（13 帧合计），`payload=1877 B`（12 帧自动 + 1 帧显式） |

超时：整体 20s、单次接收 15s（同 §5.1）；本机实测 0.18 s。失败信息带帧序号。

### 5.5 音频会话 e2e（`tests/audio_session_e2e.rs`，3 个；真实 `sglink-server` + L2 loopback，WP8c）

夹具与 §5.3 相同（helper 在测试文件内复制一份）：`RunningServer`（`:memory:`、随机端口）+
`alice` / `bob` 两个 `FlowClient`，`RtcConfig::loopback()` + 并发 `connect_peer`；`HostSession`
自带 `StreamSender` + `TestPatternSource` + `SineToneSource` + `MockInjector`。

| 测试 | 覆盖 / 实测 |
|---|---|
| `host_session_streams_video_and_opus_audio_with_interleaved_input` | Host：8 帧 320×240 @30fps 视频（`TestPatternSource`）+ **20 帧** 48 kHz 立体声 20 ms、440 Hz、振幅 0.4 正弦（`SineToneSource::tone`）+ `HostAudioConfig::default()` + `input_grace=2s`。Controller：先 `recv_audio_timeout(15s)` 收满 20 帧（`config=stereo/48k/20ms`、`sequence=0..19`、PTS `0,20,…,380`、Opus 包 1..<400 B；期间 8 帧视频被 `StreamReceiver` 缓存），再 `recv_frame_timeout` 取回 8 帧并逐帧校验（尺寸/I420/`codec=1`/`sequence`/PTS `0,33,…,231`/首帧关键帧+有增量帧/亮度范围/MAE<20）。`AudioPipe` 顺序解码 20 帧 → 左声道 vs 参考 440 Hz 正弦：**lag=306、corr=0.9998、SNR=33.49 dB**（断言 lag≤384、corr>0.9、SNR>8）。媒体收完后 `send_input(Tap{0.5,0.5})` → Host 在 `input_grace` 读取并注入 3 条 `DesktopInput`（`MouseMove(160,120)` + 左键 down/up）。计数自洽：`stop_reason=SourceExhausted`、`frames_taken=frames_sent=8`、`frames_skipped=0`、`audio_frames_taken=audio_frames_sent=20`、`summary.audio.frames_sent=20`、`audio.payload_bytes_sent == Σ 收到的 Opus 包字节`、`wire_bytes_sent > payload_bytes_sent`、`last_pts_ms=380`、`host.audio_stats()==summary.audio`、`summary.media.keyframes_sent==decoded_keyframes`；`summary.receiver`: `input_events=1`、`wire_bytes_received == Tap 整帧字节`、其余 0；controller：8 视频 / 20 音频 / `keyframes_received==decoded_keyframes`、`pending()==0`、`wire_bytes_received == media.wire_bytes_sent + audio.wire_bytes_sent` |
| `audio_only_host_uses_next_audio_and_pcm_decode_path` | Host：`TestPatternSource(…,0)`（0 视频帧）+ 10 帧单声道 48 kHz/20 ms 正弦 + `with_audio_config(AudioConfig::mono())` + `input_grace=0`；Controller 前 5 帧 `next_audio()` 取原始 `OpusFrame`（config/sequence/PTS 校验）后 `AudioPipe::decode`，后 5 帧 `recv_audio_pcm_timeout(15s, &mut pipe)` 直接拿 `PcmFrame`（config/长度/20 ms）。解码 vs 参考单声道：**lag=306、corr=0.9996、SNR=31.47 dB**。`stop_reason=SourceExhausted`、`frames_taken=frames_sent=0`、`audio_frames_taken=audio_frames_sent=10`、`audio.last_pts_ms=180`、`media` 为空；`recv_stats.frames_received=frames_decoded=0`、`audio_frames_received=10`、`wire_bytes_received == audio.wire_bytes_sent`、`pending()==0` |
| `host_audio_config_without_source_is_rejected` | `HostSessionConfig::default().with_audio_config(AudioConfig::stereo())` 但未 `with_audio_source`：`host.run().await` 立即返回 `StreamError::Source`（消息指向 `with_audio_source`）；`host.stats()==HostStats::default()`、帧源 `produced()==0`、`media_stats`/`audio_stats` 为空、连接未关闭；随后正常 `shutdown` |

超时：每个用例整体 20s 截止、单次接收 15s；本机三用例并行 ~2.8 s（主用例 = 8×33ms 视频 +
20×20ms 音频 + 2s `input_grace`）。失败信息带帧序号 / 错误。

## 6. 限制 / 遗留 / 未验证

1. **大帧 / 分片未实现**：整帧受 `MAX_INTERCONNECT_FRAME = 256 KiB` 限制（CBOR body，
   含帧头）。320×240 `test_pattern` 实测：首帧关键帧 payload 1404 B / 整帧 1469 B，
   增量帧 payload 93–361 B / 整帧 158–427 B，`Tap` 整帧 29 B——本用例远低于上限；但
   1080p/4K 高码率关键帧可能超限并得到 `StreamError::Frame`。没有把 `MediaPacket`
   拆成多片/重组的协议；后续可在 `LinkMessage` 外另加分片层，或改用 RTP/媒体轨。
2. **视频 codec 1 + 音频 codec 2（WP8b 增量）**：视频为 H.264 Annex-B（OpenH264 软件编解码，无
   H.265/AV1、无硬编）；音频为 **Opus 原始包**（`MediaPacket.codec = 2`）——底层收发只透传，
   不内置 Opus 编解码器；WP8c 会话层用 `sglink-audio::AudioPipe` 做编码与可选解码。不做
   jitter buffer / 乱序重排 / 丢包隐藏 / 音画同步（PLC / FEC 由调用方用 `sglink_audio`
   手工驱动）；`width=channels`、
   `height=frame_duration_ms` 是本项目内部约定（不是标准 RTP 布局）；`Incoming::Audio` 是新增变体，
   下游穷举 `match` 需补分支。未知 codec 的入站帧报 `StreamError::Protocol`。
3. **无重传/丢包恢复/QoS 反馈**：依赖 DataChannel（SCTP）的可靠有序传输；没有
   NACK/FEC/PLI/关键帧请求/抖动缓冲/码率自适应，也没有利用 `QosController`——它属于
   `sglink-media`，需要上层把反馈采样接进来（本 crate 只提供 `encoder_mut()` 供
   `apply_qos_target` 重建编码器，重建后下一帧为关键帧）。
4. **真实采集：已解耦抓帧，但 xcap 单帧成本是下限**（WP7w）：`XcapFrameSource` 用后台
   线程连续 `ScreenCapture::capture_yuv()`（xcap RGBA → BT.601 I420）+ 只保留最新帧，
   `HostSession` 用 `frame_ready()` 非阻塞检查，抓帧**不再**占用 tokio 任务
   （OpenH264 编码仍在 async 任务里同步执行，14 ms 量级，未放 `spawn_blocking`）。
   e2e 仍用 `TestPatternSource`（真实抓帧只用 `examples/capture_throughput.rs` 量化：
   1280×720 从 6.2–7.1 → 10.1–11.4 fps，见 [docs/ai/调研-采集吞吐.md](../../../docs/ai/调研-采集吞吐.md)）。
   macOS 需「屏幕录制」权限（缺失 → `StreamError::Capture`，`CaptureError::hint()` 有指引），
   Windows/Linux 未真机验证。**剩余限制**：macOS `CGWindowListCreateImage` 单帧 74–100 ms
   （要 ~30 fps 需 ScreenCaptureKit/DXGI 连续流，xcap 的 `Monitor::video_recorder` 是路线）；
   「永远只保留最新帧」意味着消费端慢时旧帧被丢弃（无回放/无队列）；自由连续抓帧时一个
   CPU 核基本跑满（`with_min_interval` 可限速）；无采集帧率上限之外的节流/变化检测/光标
   采集/DPI 缩放换算/多显示器坐标映射（只有 `monitor_index`）；`screen_size` 由调用方传
   **输入坐标系**的桌面像素尺寸；采集尺寸必须与编码器配置一致（`capture_yuv` 会把奇数
   尺寸补成偶数）。没有渲染层，输出 `DecodedFrame`（I420）交给 `sglink-ui` 自行渲染。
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
9. **未接 UI / `link_service`**：会话层（`HostSession` / `ControllerSession`）已可供 UI
   调用，但 UI 数据面（镜像/控制）尚未接入 `sglink-ui` / `link_service`；没有渲染、
   采集/注入权限引导、断线重连状态机、传输层级展示等 UI 逻辑。
10. **`StreamError::Flow` 之外无自动重连**：连接断了由调用方重新 `connect_peer` 并重建
    `StreamReceiver` / 会话（解码器状态会丢失，需要等下一个关键帧）。
11. **测试中的 `skip_frames=false`**：为保证每帧都有码流（与 `sglink-media` 的
    `rtc_loopback` 一致）并验证 8 帧一一对应；生产默认 `skip_frames=true` 时被跳过的帧
    只计入 `frames_skipped`，接收端帧数会少于调用 `send_video` 的次数。
12. **OpenH264 的 stderr 告警**：`skip_frames=false` 时 OpenH264 会打印
    `bitrate can't be controlled ... without enabling skip frame`（`sglink-media` 已知
    限制），不影响测试结果。
13. **会话无背压 / 无发送队列**：`HostSession::run` 逐帧 `send_video().await`，下一帧从
    发送完成后开始计时，不追帧、不攒帧、不丢帧；慢编码/慢网络/DataChannel 拥塞会直接
    降低实际 fps（并占用帧间隔里的输入等待时间）。`max_frames` 按**取自帧源的帧数**
    `frames_taken` 计数（含被编码器跳过的帧）；fps 固定取 `sender.encoder().config().fps`
    （`run` 期间不能改；可在两次 `run` 之间用 `sender_mut()` 调整，重建后下一帧为关键帧、
    PTS 保留）。**音频同样无发送队列/背压**：`run` 每次先发到点的视频或音频再计时，
    慢视频发送会推迟同轮的音频发送（e2e 在回环下不受影响）；`max_frames` 只管视频，
    音频源耗尽才停音频。没有接入 `QosController` 的自动码率/帧率调节（见 #3）。
14. **真实注入未联调**：e2e 用 `MockInjector`；真实 `EnigoInjector` 需 macOS 辅助功能
    权限（本机未授予）。缺权限时 `inject_all` 返回 `InputError::PermissionDenied`，会话在
    首条输入处以 `StreamError::Input` **结束**（不回滚、不跳过）；`inject_all` 同步执行、
    遇错即停。`Swipe::duration_ms` 被忽略、无输入节流/合并/按键重复；未知 Android keycode
    或 `screen_size` 为 0 时 Tap/Swipe/Key 映射为空：仍计 `input_events`，不计
    `desktop_events`（不会报错）；已按下的修饰键依赖 `EnigoInjector` Drop 释放。
15. **`input_grace` 与结束/取消语义的边界**：`input_grace` 默认 500ms，是**帧源耗尽 /
    `max_frames` 之后**的额外输入等待，不是持续采集时每条输入的延迟预算——慢机或控制端
    在最后一帧之后很晚才发输入可能超出（e2e 调大到 2s），超时后输入不再被处理；
    宽限期间连接关闭会提前结束且 `connection_closed=true`，但 `stop_reason` 保留
    `SourceExhausted`/`MaxFrames`。调用方取消 = drop `run()` future：**没有** summary，
    `HostStopReason` 也没有 `Cancelled` 变体；被取消的那次 `send_video` 至多丢当前帧
    或不确定是否已发出（`Connection::recv*` 取消安全）。取消后不会自动继续/重连，
    由调用方重新 `run()` 或 `close().await`。
16. **输入读取只覆盖 `Input`；其它入站缓存会增长**：`HostSession` 复用 `StreamReceiver`
    读输入；`Incoming::Video` / `Other`（如 `Chat`）不自动处理，进入内部 FIFO 缓存
    （`pending()`），需在 `run` 结束后用 `next_message*` 取走；长期不取会随消息增长。
    `HostSession::new` 因此也会初始化 OpenH264 解码器（只读输入时是少量额外开销）。
    同 #8：`ControllerSession` 若只 `recv_frame*` 而从不处理缓存中的输入/其它消息，
    缓存同样会增长。
17. **单流、单消费者、非并发**：一个会话 = 一条 `Connection` 上的一路视频 + 输入 + 其它
    `LinkMessage`；会话方法都是 `&mut self`，同一时刻只能有一个在途 `recv*`，没有内部
    锁/任务（因此不会死锁，也不支持多任务并发消费同一个接收端）。需要并发/多路时用
    `into_connection()` 或 `next_message*` 自行拆分。上层循环超时（如整段会话 20s 截止）
    仍需调用方用 `tokio::time::timeout` 兜底；`recv_frame_timeout` 只包单次接收。
18. **`HostSession` 泛型与 trait object**：`S: FrameSource` 可直接用
    `Box<dyn FrameSource>`（本地 trait 已为 `Box<T>` 实现）；`I: InputInjector` 是
    `sglink-input` 的外部 trait，Rust orphan 规则不允许为 `Box<dyn InputInjector>` 直接
    实现，需要 trait object 时请在调用方自定义 newtype（委托 `inject`）或直接用
    `EnigoInjector` / `MockInjector` 具体类型。
19. **音频会话（WP8c）的限制 / 未做**：
    - **无 AEC / NS / AGC / 回声消除**，无降噪/自动增益；无系统声音 loopback；**无抖动缓冲 /
      乱序重排 / 丢包隐藏 / A/V 同步**。音频 PTS 是发送端按帧长推导的独立时间线（0, 20,
      40, …；与视频 0, 33, 66, … 互不关联），`pts_ms` 只透传；**没有**用墙钟对齐音画，
      也没有播放端定时/缓冲，UI 若直接播放需自建抖动缓冲。
    - **音源只有合成正弦**（`SineToneSource`）；`sglink_audio::MicCapture`（cpal 真实麦克风）
      **未接入** `HostSession`：它是阻塞式 `recv_frame`/`recv_frame_timeout`，且需设备权限
      与阻塞→异步桥接；可用自定义 `AudioSource` 包装 `MicCapture` 的帧（同样未在真机联调）。
      播放侧 `SpeakerPlayback` 也未接入 `ControllerSession`（`recv_audio_pcm*` 只返回
      `PcmFrame`，入队/播放由调用方完成）。
    - **无重采样/混声道**：音频源必须直接产出与 `AudioConfig` 一致的 48 kHz / 1–2 声道 /
      5–60 ms 帧（`PcmFrame::new` 校验）；`HostSessionConfig.audio` 指定的帧格式与音频源
      不一致 → `StreamError::Source`。`HostSession` 的音频帧格式在首次 `run` 取到第一帧后
      固定，两次 `run` 之间不能改（改 → `StreamError::Source`）；Opus 参数只能整段会话
      固定（`HostAudioConfig.opus`，没有运行中 `set_bitrate` 会话入口；`HostSession` 没有
      暴露 Opus encoder，需要动态码率时用底层 `StreamSender::send_audio*`）。
    - **无音频优先级/拥塞处理**：一条可靠有序 DataChannel 上视频/音频/输入/其它共用 FIFO，
      大视频关键帧会阻塞后续音频（SCTP 队头阻塞）；音频与视频均逐帧 `await`，慢网络下会
      拉长实际帧间隔；没有 Opus 包聚合 / 每包多帧 / RTP 时间戳。
    - **`max_frames` 只约束视频**：`Some(n)` 时音频仍会发到音频源耗尽；若音频源无限
      （例如自定义麦克风源）而视频被 `max_frames` 限制，`run` 不会自行结束，需要连接关闭 /
      取消 / 调用方停止。`HostSessionConfig.audio = Some` 但无音频源时 `run` 返回
      `StreamError::Source`。
    - **统计口径**：`audio_frames_taken` 含已取但编码/发送失败的那一帧；`audio_frames_sent`
      只计成功 `send_audio` 的帧（`summary.audio.frames_sent` 同值）；`ReceiverStats.audio_frames_received`
      计收到的合法 codec=2 帧（与视频 `frames_received` 分开）。`ControllerSession` 只
      `recv_frame*` 而音频持续到达时，音频会堆在接收端缓存（`pending()` 增长）。
    - **未验证真实网络/设备**：e2e 只验证本机 L2 loopback + 合成正弦；真实麦克风/扬声器、
      AEC、系统声音采集、跨机/弱网音频质量均**未验证**。

## 7. 文件结构

```text
packages/core/sglink-stream/
├── Cargo.toml
├── README.md
├── src/
│   ├── lib.rs       # crate 文档、模块与 re-export、协议摘要
│   ├── error.rs     # StreamError + FlowError::Timeout 映射
│   ├── protocol.rs  # CODEC_H264 / CODEC_OPUS / FLAG_KEYFRAME、media_packet_from_encoded / from_opus、DecodedFrame、OpusFrame、Incoming
│   ├── sender.rs    # StreamSender、MediaStats / AudioStats、send_video* / send_audio*、send_input、send_link_message、send_opus_frame
│   ├── receiver.rs  # StreamReceiver、ReceiverStats（含 audio_frames_received）、缓存队列、recv_video / recv_audio / recv_input、超时接收
│   ├── source.rs    # FrameSource、TestPatternSource、XcapFrameSource
│   ├── audio_source.rs # AudioSource、SineToneSource / TestToneSource（连续相位 48k 2ch 正弦测试音）
│   └── session.rs   # HostSession（视频帧→编码→发 + 音频 PCM→Opus→发 + 输入→映射→注入）、ControllerSession（视频/音频/输入）、HostAudioConfig、HostSummary
└── tests/
    ├── e2e.rs       # RunningServer + 两个 FlowClient：L2 视频/输入/其它、交错缓存、L3 中继
    ├── session_e2e.rs # 会话循环：HostSession↔ControllerSession 8 帧 + 交错 Tap/Swipe/Key/Tap；取消/关闭
    ├── audio_e2e.rs # WP8b：L2 音频 13 帧（MediaPacket codec=2）→ recv_audio → OpusDecoder 校验
    └── audio_session_e2e.rs # WP8c：HostSession 8 视频帧 + 20 音频帧 ↔ ControllerSession（先音频后视频/缓存）+ Tap 注入 + corr/SNR；音频专用会话；audio 无源报错
```

## 8. 依赖与许可

- 许可：**AGPL-3.0-or-later**（所有源文件首行带 SPDX 头）。
- 运行时依赖：`sglink-audio`（WP8b：`AudioConfig`、`OpusEncoder` 等；**WP8c**：会话层新增使用
  `AudioPipe` / `OpusConfig` / `PcmFrame` / `AudioError`；传递引入 `cpal` 0.18.2 等，
  见 `packages/core/sglink-audio/README.md`）、`sglink-flow`（`Connection` / `Message` / `FlowError`）、
  `sglink-input`（`InputInjector` / `MockInjector` / `EnigoInjector` / `map_interconnect_event` /
  `InputError`；传递引入已锁定的 `enigo 0.6`——这是本 crate 唯一新增的直接依赖）、
  `sglink-interconnect`（`LinkMessage` / `MediaPacket` / `InputEvent` / `ChannelError`）、
  `sglink-media`（`VideoEncoder` / `VideoDecoder` / `YuvFrame` / `EncodedFrame`）、
  `serde`（统计 JSON）、`thiserror`。没有新增外部 crate 版本。
- dev-dependencies：`sglink-server`（真实服务端回环）、`sglink-rtc`
  （`RtcConfig::loopback()`）、`sglink-connect`（`ConnectConfig` / `Level`）、`serde_json`、
  `tokio`（`rt-multi-thread` / `macros` / `time`）。`Cargo.lock` 中 `sglink-stream` 的依赖
  条目随之更新（自动生成）。
- 未复制第三方代码；OpenH264 / webrtc-rs 的使用沿用 `sglink-media` / `sglink-rtc` /
  `sglink-flow` 的既有依赖与归属说明。
