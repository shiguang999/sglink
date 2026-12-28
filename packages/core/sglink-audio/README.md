<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-audio

> SgLink 音频层（S4 / **WP8a** + S8 / **WP8b**）：**Opus 编码 / 解码**（48 kHz、1 / 2 声道、
> 20 ms 帧、码率 / FEC / DTX / complexity 可配、PLC 丢包隐藏、带内 FEC 恢复）+ **`cpal`
> 采集 / 播放 / 设备枚举**（48 kHz 目标、f32/i16/… 采样格式转换、线性重采样、声道重混、
> 20 ms 分帧、有界队列与溢出丢帧、与 Opus / stream 的衔接），以及与
> [`sglink-rtc`](../sglink-rtc/README.md) 的 Opus `SampleTrack` 本机回环。
> 许可：AGPL-3.0-or-later。
>
> 相关：[实施计划 v8 · §13 WP8a / §21 S8 WP8b](../../../docs/ai/计划-v8-实施计划.md)、
> [技术框架选型 v5 · §3.6 音频 / 麦克风 / 通话](../../../docs/ai/技术框架选型-v5-全平台与音视频.md)、
> [连接与端口方案 v7](../../../docs/deploy/连接与端口方案-v7-四级回落.md)。

## 1. 这一版做了什么

| 能力 | API |
|---|---|
| 帧格式：48 kHz、1 / 2 声道、5 / 10 / 20 / 40 / 60 ms（默认 **20 ms**）；采样率 / 声道 / 帧长校验 | `AudioConfig`（`mono()` / `stereo()` / `default()` / `validate()` / `samples_per_frame()`） |
| Opus 参数：码率 500–512000 bps、FEC、DTX、complexity 0–10、丢包率估计 0–100%、应用模式（Voip / Audio / LowDelay）、VBR；校验 | `OpusConfig`、`OpusApplication` |
| 与 `AudioConfig` 对齐的一帧交错 `i16` PCM；长度校验 | `PcmFrame`（`new` / `silent` / `samples` / `samples_mut` / `duration`） |
| 编码：逐帧 PCM → Opus 包；支持 `PcmFrame` 入口、运行时改码率、DTX 状态查询、状态重置 | `OpusEncoder::{new, encode, encode_frame, set_bitrate, in_dtx, reset}` |
| 解码：包 → 交错 PCM；`None`（或空切片）→ **PLC 丢包隐藏**；`decode_fec(下一帧包)` → 带内 FEC 恢复；可解码到调用方缓冲区 | `OpusDecoder::{new, decode, decode_into, decode_fec, reset}` |
| 错误：配置 / 帧长 / 输出长度 / 损坏包 / libopus 错误，全部 `Result`、不 panic | `AudioError` |
| 与 `sglink-rtc` Opus `SampleTrack`（PT 111）真实回环（dev-dependency） | `tests/rtc_loopback.rs` |
| 离线合成 PCM 测试：单 / 双音、多帧、帧边界、立体声独立性、PLC、码率、FEC、DTX | `tests/codec.rs` |
| **设备枚举**（WP8b）：输入 / 输出设备名、ID、是否系统默认、默认配置摘要；无设备 / 主机不可用返回 `Result` | `enumerate_inputs()` / `enumerate_outputs()` → `Vec<AudioDeviceInfo>` |
| **设备格式选择**：优先 48 kHz / 目标声道；不支持时取最近采样率与声道，自动重采样 / 混声道补齐 | `choose_stream_format(&ranges, target)` → `SelectedStreamFormat` |
| **麦克风采集**（`MicCapture`，别名 `AudioInput`）：默认或指定输入设备；`f32/f64/i16/i32/i64/u8/u16/u32/u64` → `i16`；混声道 → 线性重采样到 48k → 20 ms `PcmFrame` → 有界 std mpsc 通道；通道满丢新帧并计数 | `MicCapture::{new, with_config, start, stop, try_recv_frame, recv_frame, recv_frame_timeout, take_receiver, spawn_reader, stats, …}`、`CaptureConfig`、`CaptureStats` |
| **扬声器播放**（`SpeakerPlayback`，别名 `AudioOutput`）：有界队列（丢最旧 / 丢最新）→ 48k → 设备率重采样 → 混声道 → 设备采样格式；欠载补静音并计数 | `SpeakerPlayback::{new, with_config, start, stop, enqueue_frame, enqueue_pcm, clear, queued_frames, stats, …}`、`PlaybackConfig`、`PlaybackStats` |
| **采样格式转换 / 声道重混**（纯函数）：f32 / f64 / i8 / i16 / i32 / i64 / u8 / u16 / u32 / u64 ↔ i16；单↔双、多→单 / 双 | `f32_to_i16` … `i16_to_u64`、`mix_channels`、`samples_to_i16` / `samples_from_i16`、`PcmSample` |
| **线性重采样**（纯函数 + 流式）：44.1k↔48k、96k→48k；整数有理数位置，分块无关、无累积浮点漂移 | `LinearResampler::{new, process, finish, reset}`、`resample_linear` |
| **20 ms 分帧 / 有界队列 / 溢出策略** | `FrameChunker`、`PcmQueue`、`OverflowPolicy::{DropOldest, DropNewest}`、`PushReport`、`QueueStats` |
| **与 Opus 衔接**：`PcmFrame ↔ Opus 包`（含 PLC / FEC / 短包补齐） | `AudioPipe::{new, encode_frame, decode, decode_packet, conceal, decode_fec, set_bitrate, in_dtx, reset, encoder_mut, decoder_mut}` |
| **I/O 集成测试**：真实枚举 / 默认设备打开（容错）、不存在设备、非法配置、真实采集 300 ms / 播放 200 ms smoke（env + `#[ignore]`） | `tests/io_devices.rs`、`tests/opus_pipe.rs` |

**AEC / NS / AGC（WP8d，可选特性 `aec`）**：基于 `webrtc-audio-processing` 2.1（WebRTC APM，
PulseAudio 打包的 C++ 源码，`bundled`），提供 `AecProcessor`（AEC3 回声消除 / NS 降噪 / AGC 增益 /
高通滤波），交错 i16、10/20 ms 帧、48 kHz、1/2 声道；`process_frame(near, Some(far))` /
`process_into` / `feed_far_end` + `process_capture` / `reset`。

> **默认不编译**：该 C++ 依赖构建需要 **meson + ninja + libclang**（`bundled` 会在 build.rs 里编
> libwebrtc_audio_processing）。为不让全会话依赖它，`sglink-audio` 把它做成 **可选特性**：
> `cargo test -p sglink-audio --features aec`（本机用 `/tmp` 下 venv 的 meson/ninja 实测通过：
> 43 unit + 8 codec + 4 io + 4 opus + 1 rtc + 9 doctests）。默认构建（`cargo test --workspace`）
> 不编译 APM，`AecProcessor` 类型不存在。
> 许可：`webrtc-audio-processing` 为 BSD-3-Clause（WebRTC 衍生）；C++ 源码随 crate 打包。

**没有做**：系统声音 loopback 采集、自适应抖动缓冲 / 时间戳重排、设备热插拔重建、
RTP 层 NACK / FEC、真实浏览器互通（见 §7）。

## 2. 选库与依赖

| crate | 版本 | 说明 |
|---|---|---|
| **`opus`** | **0.4.0**（`"0.4"`） | 最新稳定版（crates.io 2026-08-23）。安全 Rust 绑定；`Encoder::encode_vec`、`Decoder::decode(…, fec)`、PLC（空输入）、`set_inband_fec` / `set_dtx` / `set_complexity` / `set_bitrate` / `get_in_dtx` 等 CTL 齐全。 |
| `opusic-sys` | 0.7.9（传递依赖） | `opus` 的底层 FFI。默认 `bundled` 特性：**自带 libopus 1.6.1 源码**，构建脚本用 `cmake` crate 调 cmake + C 编译器编译静态库。**不需要系统 libopus**，无需 `pkg-config`。 |
| `cmake` | 0.1.58（传递依赖） | 仅构建期使用；要求本机有 `cmake` 与 C 编译器（本机 cmake 4.1.2）。 |
| **`cpal`** | **0.18.2**（`"0.18"`） | 最新稳定版（crates.io 2026-08-16）。设备枚举 / 采集 / 播放；macOS 走 CoreAudio，Linux 走 ALSA，Windows 走 WASAPI。0.18 统一 `cpal::Error`、`StreamConfig` 按值传递、`Device::description()` / `Device::id()`、建流后必须显式 `play()`（代码已按 0.18 API 编写）。 |
| `coreaudio-rs` / `objc2-core-audio` / `objc2-audio-toolbox` / `mach2` / `dasp_sample` | 传递依赖 | cpal 在 macOS 上的 CoreAudio 绑定与采样类型；本机编译/链接正常，**不需要系统级授权修改**（麦克风权限由系统 TCC 在首次采集时提示）。 |
| `alsa` / `alsa-sys` | 传递依赖（Linux） | macOS 上不编译；Linux 需 ALSA 开发库（未在本机验证）。 |
| `thiserror` | workspace（2.x） | 错误类型。 |
| `sglink-rtc` + `tokio` | dev-dependency | 仅 `tests/rtc_loopback.rs` 使用；**库本身不依赖 webrtc-rs**。`tokio` 开启 `rt-multi-thread`。 |

**为什么不是 `audiopus`**：crates.io 上 `audiopus` 最新稳定版是 **0.2.0（2021）**，最新版本
`0.3.0-rc.0` 是 pre-release（违反仓库「只用最新稳定版、禁止 pre-release」规则）；
`audiopus_sys` 也停在 0.2.2。因此选仍在维护、且同样自带 libopus 源码的 `opus` 0.4.0。
**未实际尝试构建 `audiopus`**（无需回退）。

本机 `cargo build -p sglink-audio` 一次成功，无系统 libopus 依赖。`Cargo.lock` 新增
`cmake 0.1.58`、`opus 0.4.0`、`opusic-sys 0.7.9` 三个包（由 cargo 自动写入）。

`unsafe_code = "deny"`（workspace lint）对本 crate 的 Rust 源码生效——**本 crate 没有
任何 `unsafe`**；`opusic-sys` / `cpal` 依赖里的 FFI / C / Objective-C 代码不受该 lint 约束。
`missing_debug_implementations` 也满足（公开类型均实现 `Debug`；`MicCapture` /
`SpeakerPlayback` 因持有 `cpal::Stream` 手写 `Debug`）。

**关于 cpal 0.18.2**（不是 0.17）：`cargo info cpal` 确认最新稳定版为 0.18.2（2026-08-16；
0.18.1 / 0.18.0 / 0.17.3 为旧版）。本机 `cargo check -p sglink-audio` 首次（含下载 +
编译 CoreAudio 绑定）**19.5 s** 一次成功。`Cargo.lock` 新增 `cpal 0.18.2`、`coreaudio-rs 0.14.2`、
`dasp_sample 0.11.0`、`mach2 0.6.0`、`objc2-audio-toolbox` / `objc2-core-audio` 等条目
（由 cargo 自动写入；lead 审核提交）。

## 3. API 速览

### 3.1 `AudioConfig`

```rust
use sglink_audio::AudioConfig;

let cfg = AudioConfig::default();      // 48 kHz / 2 声道 / 20 ms = 960 样本/声道
let mono = AudioConfig::mono();        // 48 kHz / 1 声道 / 20 ms
let stereo = AudioConfig::stereo();    // 48 kHz / 2 声道 / 20 ms
let custom = AudioConfig::new(48_000, 1, 40); // 40 ms 帧
cfg.validate().unwrap();
assert_eq!(cfg.samples_per_frame(), 960);              // 每声道
assert_eq!(cfg.samples_per_frame_interleaved(), 1_920); // 交错总数
```

字段：`sample_rate`（仅 48 000）、`channels`（1 / 2）、`frame_duration_ms`
（5 / 10 / 20 / 40 / 60）。`OpusEncoder::new` / `OpusDecoder::new` / `PcmFrame::new` 都会先
`validate()`。Opus 的 2.5 ms 帧本版不开放（帧长用整毫秒表示）。

### 3.2 `OpusConfig`

```rust
use sglink_audio::{OpusApplication, OpusConfig};

let cfg = OpusConfig {
    bitrate: 64_000,              // bps，500..=512000
    fec: true,                    // 带内 FEC（useinbandfec）
    dtx: false,                   // 不连续传输
    complexity: 8,                // 0..=10
    packet_loss_perc: 10,         // 0..=100，指导 FEC / 码率分配
    application: OpusApplication::Voip, // 默认；音乐 / 系统声可用 Audio
    vbr: true,
};
cfg.validate().unwrap();
```

`Default`：`bitrate = 64_000`、`fec = true`、`dtx = false`、`complexity = 8`、
`packet_loss_perc = 10`、`application = Voip`、`vbr = true`。
`OpusConfig { bitrate: 16_000, ..OpusConfig::default() }` 可只覆盖单字段。

### 3.3 `OpusEncoder` / `OpusDecoder`

```rust
use sglink_audio::{AudioConfig, OpusConfig, OpusDecoder, OpusEncoder};

let cfg = AudioConfig::stereo();
let mut encoder = OpusEncoder::new(cfg, OpusConfig::default()).unwrap();
let mut decoder = OpusDecoder::new(cfg).unwrap();

let pcm: Vec<i16> = vec![0; cfg.samples_per_frame_interleaved()]; // 一帧 20 ms 交错 PCM
let packet: Vec<u8> = encoder.encode(&pcm).unwrap();              // 一个 Opus 包
let decoded: Vec<i16> = decoder.decode(Some(&packet), cfg.samples_per_frame()).unwrap();
assert_eq!(decoded.len(), pcm.len());

let concealed = decoder.decode(None, cfg.samples_per_frame()).unwrap(); // 丢包 → PLC
```

- `encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, AudioError>`：`pcm` 必须**恰好**是一帧
  （`samples_per_frame_interleaved()` 个 `i16`），不做内部缓存 / 重采样 / 重分帧；长度不符返回
  `AudioError::InvalidFrameSize`。DTX 静音帧可能只有 1–2 字节。
- `encode_frame(&mut self, &PcmFrame)`：同上，并校验 `PcmFrame` 的 `AudioConfig` 与编码器一致。
- `set_bitrate(&mut self, bps)`：运行时改码率（校验失败不改动当前配置）。
- `in_dtx(&mut self) -> Result<bool, AudioError>`：查询编码器是否处于 DTX 静音态。
- `reset()`：重置编解码器状态（保留参数）。
- `decode(&mut self, packet: Option<&[u8]>, out_len: usize) -> Result<Vec<i16>, AudioError>`：
  - `Some(bytes)`：正常解码，返回交错 PCM；实际长度可能小于 `out_len`（取决于包内帧长）。
  - `None` 或 `Some(&[])`：**PLC**，生成 `out_len` 个每声道样本（20 ms 帧传 `cfg.samples_per_frame()`）。
  - `out_len` 是**每声道**样本数，范围 `1..=5760`（最长 120 ms），否则 `InvalidOutputLength`。
- `decode_into(&mut self, packet: Option<&[u8]>, out: &mut [i16]) -> Result<usize, AudioError>`：
  解码到调用方缓冲区；`out.len()` 必须是非空的 `channels` 整数倍；返回实际**每声道**样本数。
- `decode_fec(&mut self, next_packet: &[u8], out_len: usize)`：用**下一帧**包里的带内 FEC
  恢复刚刚丢失的一帧（见 §3.4）。

`OpusEncoder` / `OpusDecoder` 都是有状态类型，**不可并发使用**（`&mut self`）；需要并发时
由调用方加锁或每路一个实例。

### 3.4 FEC 与 PLC 的正确用法

丢包时二选一（**不能对同一个解码器先 PLC 再对同一包做 FEC**）：

```rust
// 第 N 帧丢失、第 N+1 帧到达：
let lost = decoder.decode(None, 960)?;               // 方案 A：PLC（无额外数据）
let lost = decoder.decode_fec(&packet_n1, 960)?;     // 方案 B：FEC 恢复第 N 帧
let next = decoder.decode(Some(&packet_n1), 960)?;   // 无论 A/B，随后正常解码第 N+1 帧
```

- 带内 FEC 只在 **20 ms 帧**且编码器进入 **SILK / hybrid 模式**（典型：`Voip`、中低码率）时
  真正嵌入 LBRR 冗余；`Audio` 高码率可能走 CELT-only，此时没有 FEC 数据。
- 若包内没有 FEC 数据，libopus 会退化为 PLC（仍返回 `out_len` 个样本、不报错）。测试用
  mono / 32 kbps / `Voip` / `packet_loss_perc = 25` 验证 FEC 确实生效（见 §5）。
- `decode_fec(&[], _)` 返回 `AudioError::EmptyFecPacket`。

### 3.5 `PcmFrame`

```rust
use sglink_audio::{AudioConfig, PcmFrame};

let frame = PcmFrame::new(AudioConfig::stereo(), vec![0i16; 1_920]).unwrap(); // 20 ms 立体声
let silent = PcmFrame::silent(AudioConfig::mono()).unwrap();
assert_eq!(frame.duration().as_millis(), 20);
```

`PcmFrame::new(config, samples)` 校验 `config` 与 `samples.len()`；`samples_mut()` 可原地写
PCM；`into_samples()` 取回 `Vec<i16>`。

### 3.6 `AudioError`

编解码侧：`UnsupportedSampleRate` / `UnsupportedChannels` / `UnsupportedFrameDuration` /
`InvalidBitrate` / `InvalidComplexity` / `InvalidPacketLoss` / `InvalidFrameSize` /
`ConfigMismatch` / `InvalidOutputLength` / `InvalidOutputBuffer` / `EmptyFecPacket` /
`Opus { operation, source }`（包装 `opus::Error`，可读 `source.code()`，类型再导出为
`OpusErrorCode`）。

I/O / 队列侧（WP8b）：`InvalidSampleRate`（重采样率为 0）/ `InvalidChannelAlignment` /
`InvalidFrameAlignment`（入队不是整 20 ms 帧）/ `UnsupportedSampleFormat`（I24/U24/DSD）/
`NoDefaultDevice { direction }` / `DeviceNotFound(String)` / `NoSupportedConfig { direction }` /
`AudioIo { operation, source: cpal::Error }`（可读 `source.kind()`：`PermissionDenied` /
`DeviceBusy` / `DeviceNotAvailable` / `UnsupportedConfig` / `Xrun` …）/ `CaptureClosed` /
`CaptureTimeout { timeout_ms }` / `ReceiverTaken` / `InvalidQueueCapacity(usize)`。

全部实现 `std::error::Error`，可用 `thiserror` / `anyhow` 传播。

### 3.7 设备枚举与格式选择

```rust
use sglink_audio::{AudioDeviceInfo, enumerate_inputs, enumerate_outputs};

match enumerate_inputs() {
    Ok(inputs) => {
        for info in &inputs {
            // AudioDeviceInfo { name, id, is_default, default_channels,
            //                   default_sample_rate, default_sample_format }
            println!("{} default={} id={}", info.name, info.is_default, info.id);
        }
    }
    Err(error) => eprintln!("无输入设备 / 主机不可用: {error}"), // 容错：不要 panic
}
let outputs = enumerate_outputs()?;
```

- `enumerate_inputs()` / `enumerate_outputs()` 只枚举、**不打开流**（通常不触发麦克风权限）；
  无设备返回空 `Vec`；主机不可用 / 枚举失败 → `AudioError::AudioIo`。
- 设备选择：`CaptureConfig.device` / `PlaybackConfig.device` 为 `None` = 系统默认设备，
  `Some(name 或 id)` = 精确匹配（`device_name()` / `device_id()` 可打印实际值）。
- `choose_stream_format(&[SupportedStreamConfigRange], target) -> Option<SelectedStreamFormat>`：
  评分顺序 = 采样格式是否被支持 → 采样率离 48k 最近 → 声道离目标最近 → 格式偏好
  （f32 > i16 > f64 > i32 > i8 > u8 > u16 > u32 > i64 > u64）。因此「48k 单声道」优先于
  「44.1k 立体声」（先保采样率），「48k 立体声」优先于「48k 单声道」。
  结果是 `SelectedStreamFormat { channels, sample_rate, sample_format }`，带
  `needs_resample(target)` / `needs_channel_mix(target)` / `matches(target)`。
- `cpal::SampleFormat` 以 `AudioSampleFormat` 再导出（`SelectedStreamFormat.sample_format` 的类型）。

### 3.8 麦克风采集：`MicCapture`（别名 `AudioInput`）

```rust
use std::time::Duration;
use sglink_audio::{AudioConfig, CaptureConfig, MicCapture};

let mut capture = MicCapture::new()?; // 默认输入；目标 48 kHz / 2ch / 20ms
// 或指定设备 / 目标（如单声道）：
// let mut capture = MicCapture::with_config(CaptureConfig {
//     target: AudioConfig::mono(),
//     device: Some("Built-in Microphone".to_owned()),
//     max_queued_frames: 20, // 20 帧 × 20 ms = 400 ms
// })?;

capture.start()?;
let frame = capture.recv_frame_timeout(Duration::from_millis(500))?; // PcmFrame
capture.stop()?;
```

- `new()` / `with_config()`：打开设备 → 选配置 → **建流**（未 `start`，不采集）→ 返回；
  `Drop` 停止并释放。`start()` = `Stream::play()`；`stop()` = `Stream::pause()`。
- 目标格式 `target`（默认 48k / 2ch / 20ms；可设 mono）。设备选中的实际格式见 `format()`；
  `is_resampled()`（设备率≠48k，回调里线性重采样）、`is_channel_mixed()`（设备声道≠目标）。
- 声道规则（`mix_channels`）：相同直通；1→2 复制（不衰减）；→1 平均（i32 累加、整数除法
  向零截断）；>2→1 平均；>2→2 取前两路。
- 回调流水线：设备样本 → `PcmSample::to_i16` → 混声道 →（需要时）`LinearResampler` 到 48k →
  `FrameChunker` 切 20 ms → `mpsc::sync_channel::<PcmFrame>(max_queued_frames)`。
  **通道满丢新帧**（`CaptureStats::frames_dropped`）；消费者已丢弃时安静丢数据。
- 读取：`try_recv_frame() -> Option<PcmFrame>`（空 / 关闭 / 接收端被取走都为 `None`）；
  `recv_frame() -> Result<PcmFrame, AudioError>`（阻塞，通道关闭 → `CaptureClosed`）；
  `recv_frame_timeout(Duration)`（超时 → `CaptureTimeout`）；`take_receiver()` 把
  `Receiver<PcmFrame>` 移到别的线程 / async 任务；`spawn_reader(|frame| …)` 起 std 线程
  逐帧回放，直到 `MicCapture` 被丢弃（回调里的 Sender 断开）。
  接收端已被取走时 `recv_*` 返回 `ReceiverTaken`。
- 统计：`CaptureStats { callbacks, input_samples, frames_produced, frames_dropped, stream_errors }`。
- 错误：无默认输入 → `NoDefaultDevice { direction: "input" }`；`device` 匹配不到 →
  `DeviceNotFound`；macOS 权限拒绝 → `AudioIo { source }`，`source.kind() == cpal::ErrorKind::PermissionDenied`；
  无可用配置 → `NoSupportedConfig`；I24/U24/DSD → `UnsupportedSampleFormat`。
- **线程**：`MicCapture` 持有 `cpal::Stream`（macOS CoreAudio 的 `Stream` 非 `Send`）——
  在创建它的线程里 `start` / `stop` / 持有；`take_receiver()` 得到的 `Receiver` /
  `PcmFrame` 是 `Send`，可交给工作线程。
- **权限（macOS）**：首次采集会触发系统 TCC 提示（终端 / 测试进程访问麦克风）。用户拒绝时
  `build_input_stream` / `start` 返回 `PermissionDenied`；也见过系统**成功建流但只给静音**
  的情况（本机 smoke：14 帧、均方幅度 0.00，见 §5），所以「有帧」不等于「有声音」。

### 3.9 扬声器播放：`SpeakerPlayback`（别名 `AudioOutput`）

```rust
use sglink_audio::{PcmFrame, SpeakerPlayback};

let playback = SpeakerPlayback::new()?; // 默认输出；目标 48 kHz / 2ch / 20ms
let frame = PcmFrame::silent(playback.target())?;
let report = playback.enqueue_frame(&frame)?; // PushReport { pushed_frames, dropped_frames }
playback.start()?;
// … 继续 enqueue_frame / enqueue_pcm(&[i16]) …
let stats = playback.stats(); // PlaybackStats { callbacks, frames_played, underrun_frames, dropped_frames, stream_errors }
playback.stop()?;
```

- `new()` / `with_config()`：打开输出设备、选配置、建流（未播放）；`start` / `stop`。
- 入队（`Arc<Mutex<PcmQueue>>`，**任意线程可调用**）：
  - `enqueue_frame(&PcmFrame)`：`frame.config()` 必须等于 `target`，否则 `ConfigMismatch`；
  - `enqueue_pcm(&[i16])`：48 kHz、目标声道、必须是整 20 ms 帧的整数倍（否则
    `InvalidFrameAlignment`）。不要求调用方按帧长切分（`PcmFrame` 本身就是整帧）。
- 队列容量 `max_queued_frames` 帧（默认 20 = 400 ms）；`PlaybackConfig.overflow`：
  `DropOldest`（默认，丢最旧保低延迟）或 `DropNewest`（丢新帧）。
- 回调：按样本从队列取 →（需要时）48k → 设备率线性重采样 → 目标→设备声道混音 →
  `PcmSample::from_i16` → 写设备 buffer；**队列 / 重采样器补给不足时补静音**并记
  `underrun_frames`；不 panic。
- `queued_frames()` / `clear()` / `stats()`；`is_resampled()` / `is_channel_mixed()` /
  `format()` / `device_name()` / `device_id()` / `max_queued_frames()` / `overflow_policy()`。
- 线程要求同 `MicCapture`（持 `cpal::Stream`）。

### 3.10 格式转换、线性重采样、20 ms 分帧与有界队列

```rust
use sglink_audio::{
    f32_to_i16, i16_to_f32, mix_channels, resample_linear, OverflowPolicy, FrameChunker,
    LinearResampler, PcmQueue,
};

assert_eq!(f32_to_i16(1.0), i16::MAX);
assert_eq!(f32_to_i16(-1.0), i16::MIN);
assert_eq!(i16_to_f32(16384), 0.5);
assert_eq!(u16_to_i16(32768), 0);
assert_eq!(mix_channels(&[100, 300], 2, 1)?, vec![200]);
assert_eq!(resample_linear(&vec![0i16; 441], 1, 44_100, 48_000)?.len(), 480); // 10 ms

// 流式：任意分块喂入，输出逐样本与一次性结果一致。
let mut rs = LinearResampler::new(44_100, 48_000, 1)?;
let mut out = Vec::new();
rs.process(&vec![0i16; 441], &mut out);
rs.finish(&mut out);
assert_eq!(out.len(), 480);

// 20 ms 分帧：任意块 → 整帧（残留留到下次）；2500 mono 样本 = 2 帧 + 580 残留。
let mut chunker = FrameChunker::new(AudioConfig::mono())?;
let mut frames = Vec::new();
chunker.push(&vec![0i16; 2_500], &mut frames);
assert_eq!((frames.len(), chunker.pending_samples()), (2, 580));

// 有界队列：容量 3 帧；第 4 帧进来挤掉最旧。
let mut queue = PcmQueue::new(AudioConfig::mono(), 3, OverflowPolicy::DropOldest)?;
queue.push(&vec![1i16; 960])?;
let report = queue.push(&vec![2i16; 960])?; // 视前序状态，dropped_frames 计入被挤掉的旧帧
let mut out = vec![0i16; 960];
queue.pop(&mut out); // 样本级出队，可跨帧边界
```

- **浮点**：`[-1.0, 1.0]` → `[-32768, 32767]`，NaN→0、越界饱和；`i16→f32/f64` 除以 32768
  （`i16 → f32 → i16` 精确往返）。**无符号**：u16 零点 32768、u8 零点 128、u32 零点 2³¹、
  u64 零点 2⁶³（偏移二进制）。**整数**：取高位（`i32 >> 16` 等）。
- `PcmSample` trait（`i8/i16/i32/i64/u8/u16/u32/u64/f32/f64`）供 cpal 回调泛型；
  `samples_to_i16` / `samples_from_i16` 批量转换。`I24/U24/DSD` 未覆盖（选配置时避让；
  只有它们可用时 `UnsupportedSampleFormat`）。
- `mix_channels(samples, from, to)`：只支持目标 1 或 2 声道（其它 → `UnsupportedChannels`）。
- `LinearResampler`：第 k 个输出位于输入帧 `k × from_rate / to_rate`（整数有理数求 index /
  frac），**与分块方式无关**；`resample_linear` 输出帧数 = `ceil(in_frames × to/from)`。
- `PcmQueue`：按 `AudioConfig` 整帧计容量；`push` 要求整帧；`pop` 样本级（可跨帧）；
  `PushReport { pushed_frames, dropped_frames }`（`DropOldest` 挤掉的旧帧也计入 dropped）；
  `QueueStats` 的 `enqueued = queued + dequeued + dropped` 恒成立。
- `FrameChunker`：`new(config)` / `push(&samples, &mut frames)` / `pending_samples()` /
  `take_remainder()` / `clear()`。

### 3.11 `AudioPipe`：采集 → Opus → 播放的衔接

```rust
use sglink_audio::{AudioConfig, AudioPipe, OpusConfig, PcmFrame};

let cfg = AudioConfig::mono();
let mut tx_pipe = AudioPipe::new(cfg, OpusConfig::default())?;
let mut rx_pipe = AudioPipe::new(cfg, OpusConfig::default())?;

let frame = PcmFrame::silent(cfg)?;
let packet = tx_pipe.encode_frame(&frame)?;       // PcmFrame → Opus 包
let pcm_back = rx_pipe.decode(Some(&packet))?;    // Opus 包 → PcmFrame（短包自动补静音）
let lost = rx_pipe.decode(None)?;                  // 丢包 → PLC 完整一帧
```

典型链路：

```text
MicCapture::recv_frame_timeout → PcmFrame ──AudioPipe::encode_frame──▶ Opus 包
  ──sglink_stream::StreamSender::send_audio（MediaPacket codec=2） / WebRTC / 任意通道──▶
StreamReceiver::recv_audio → OpusFrame ──AudioPipe::decode──▶ PcmFrame
  ──SpeakerPlayback::enqueue_frame──▶ 设备
```

- `AudioPipe` 只是把 `OpusEncoder` + `OpusDecoder` 组成一对 `PcmFrame ↔ Opus 包` 的便捷
  组合；实际两端通常一端只用 `OpusEncoder`、另一端只用 `OpusDecoder`。
  `encoder_mut()` / `decoder_mut()` 暴露底层；`set_bitrate` / `in_dtx` / `reset` 透传。
- `decode` 对**短包**自动补静音到 `config` 的一整帧（过长则截断到一帧），保证输出可直接
  入队播放；`decode_packet(&[])` / `decode_fec(&[])` → `EmptyFecPacket`；
  `conceal()` = `decode(None)`；`decode_fec(next)` 语义同 `OpusDecoder::decode_fec`。
- `AudioPipe` 的编码器 / 解码器各有一份状态，`&mut self` 串行使用，不能跨线程共享；
  多路请每路一个实例。

## 4. 与 `sglink-rtc` 的 Opus `SampleTrack` 回环

`tests/rtc_loopback.rs` 验证「**真实 Opus 编码 → RTP → 真实 Opus 解码**」：

1. `sglink-audio` 把 20 帧（400 ms）440 Hz + 880 Hz 立体声双音编码为 Opus 包（64 kbps、Audio）；
2. `RtcConfig::loopback().with_media(true)` 建两个 `RtcPeer`；A `add_opus_track("audio")`
   （`TrackLocalStaticSample`，**Opus PT 111**，`minptime=10;useinbandfec=1`）→ offer/answer →
   双方 `Connected`；
3. A 每 20 ms 调 `SampleTrack::write_sample(&packet, Duration::from_millis(20))`；
   `webrtc-rs` 负责 RTP 打包 / 序列号 / 时间戳；
4. B 的 `recv_track()` 在**首个 RTP 包到达**时返回 `TrackRemote`（`RtpCodecKind::Audio`），
   `TrackRemote::poll()` 的 `TrackRemoteEvent::OnRtpPacket` 负载**就是原始 Opus 包**
   （一个 20 ms 帧 = 一个 RTP 负载，无需额外 depacketizer）；
5. 收端按序收集负载，断言第 0 帧之后的负载与发送包**逐字节一致**，再用 `OpusDecoder`
   连续解码并校验与期望 PCM 的相关性 / SNR / 能量。

实测（本机）：收到 20 个包（等待 track 绑定时重复的第 0 帧前缀 = 1），`lag = 309`、
**correlation = 0.9990**、**SNR = 27.09 dB**，测试本体 0.24 s。

> `recv_track()` 在首个 RTP 包到达时才触发，绑定前 `write_sample` 返回错误：测试在
> `Connected` 后循环「写第 0 帧 + 50 ms 超时等 `recv_track`」，拿到 track 后再写其余帧。
> 这是 webrtc-rs 的行为，不是本 crate 的限制。


## 5. 测试

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home

# 默认测试：不需要麦克风 / 扬声器权限；不 start 采集 / 播放（不会录音、不会出声）
cargo test -p sglink-audio

# 看设备枚举 / 真实默认设备打开（容错）的输出
cargo test -p sglink-audio --test io_devices -- --nocapture

# 真实采集 300 ms / 播放 200 ms smoke（需要设备 + 麦克风权限；必须显式 env + --ignored）
SGLINK_AUDIO_IO_SMOKE=1 cargo test -p sglink-audio --test io_devices -- --ignored --nocapture

# 静态检查 / 格式
cargo clippy -p sglink-audio --all-targets -- -D warnings
cargo fmt -p sglink-audio -- --check
```

最近一次 `cargo test -p sglink-audio`（增量，2026-12-25 本机）：

| 测试目标 | 结果 | 说明 |
|---|---|---|
| `src/lib.rs` 单元测试 | **32 passed** / 0 failed / 0.03 s | 原 6 个（config 4 + frame 2）+ 新 26 个（convert 7 + resample 7 + queue 8 + io 4） |
| `tests/codec.rs` | 8 passed / 1.51 s | WP8a 编解码集成测试（未改动） |
| `tests/rtc_loopback.rs` | 1 passed / 0.31 s | WP8a 与 sglink-rtc `SampleTrack` 回环（未改动） |
| `tests/opus_pipe.rs` | 4 passed / 0.50 s | `AudioPipe` + 分帧 / 队列 / Opus 衔接 |
| `tests/io_devices.rs` | **4 passed + 2 ignored** / 0.22 s | 枚举容错、设备错误路径、默认设备打开（不 start）、真实采集 / 播放 smoke（ignored，需 env） |
| doctest | 8 passed | 原 3 + 新 5（`resample_linear`、`FrameChunker`、`MicCapture`、`SpeakerPlayback`、`AudioPipe`） |
| **合计（默认）** | **49 passed + 2 ignored + 8 doctest** | 无失败 |

**WP8b 新单测覆盖**（`src/` 内 `#[cfg(test)]`）：

| 模块 | 用例 | 断言 / 覆盖 |
|---|---|---|
| `convert.rs` | 7 | f32→i16 满幅 / 饱和 / NaN / ±inf；f64 与 i16 浮点精确往返（`i16→f32→i16`）；u16/u8/u32/u64 偏移二进制零点；i8/i32/i64 取高位；泛型 `samples_to_i16` / `samples_from_i16`；`mix_channels` 直通 / 1→2 复制 / 2→1 平均（负数向零截断）/ 4→1 平均 / 4→2 取前两路；非法对齐与声道报错 |
| `resample.rs` | 7 | 44.1k→48k 长度 441→480、相关 >0.995、RMS 比 ±5%；96k→48k 整数 2:1 抽取；48k→44.1k 480→441；恒等变换逐样本相等；**任意分块与一次性逐样本完全一致**；立体声左右独立不串扰；空 / 非法输入；100 块 × 441 帧 1 s 长流相位连续（相关 >0.99） |
| `queue.rs` | 8 | `DropOldest` 保最新 / `DropNewest` 保最早；单次 push 超过容量按策略截断；半帧 / 跨帧部分读取；整帧对齐校验；`FrameChunker` 2500 样本 → 2 帧 + 580 残留、跨调用拼帧、半帧不产出整帧、残留取回；200 轮确定性伪随机 push 下容量不超、`enqueued = queued + dequeued + dropped` |
| `io.rs` | 4 | `choose_stream_format`：48k 立体声优先、48k 单声道优于 44.1k 立体声、只有 44.1k / 96k 时取最近端点并标 `needs_resample`、采样格式偏好（F32 > I16，避开 I24）、空列表；`SelectedStreamFormat` 的 `needs_resample` / `needs_channel_mix` / `matches` |

**WP8b 集成测试**：

| 文件 / 用例 | 覆盖 |
|---|---|
| `tests/io_devices.rs::enumerate_inputs_and_outputs_are_best_effort` | 真实调用 `enumerate_inputs` / `enumerate_outputs`；Err → 打印跳过；Ok → 打印设备列表、断言最多一个默认、名称 / ID 非空 |
| `tests/io_devices.rs::unknown_device_selector_reports_device_not_found` | 不存在的输入 / 输出设备名 → `AudioError::DeviceNotFound(name)`（确定性、不打开流） |
| `tests/io_devices.rs::invalid_configs_are_rejected_before_opening_devices` | 44.1k 目标 / 3 声道 / 0 容量在打开设备前报 `UnsupportedSampleRate` / `UnsupportedChannels` / `InvalidQueueCapacity` |
| `tests/io_devices.rs::default_devices_open_best_effort` | 真实 `MicCapture::new()` / `SpeakerPlayback::new()`；Err（无设备 / 权限）打印跳过；Ok 则检查目标 48k/2ch/20ms、`format().sample_rate > 0`、`!is_running()`、未 start 时 `try_recv_frame()` 为空 |
| `tests/io_devices.rs::real_capture_smoke_300ms`（ignored + `SGLINK_AUDIO_IO_SMOKE=1`） | 真实采集 300 ms：开始 / 收帧 / stop；断言 ≥1 帧、帧 config == 目标、帧长正确；打印实际设备格式、resampled / mixed、统计、均方幅度 |
| `tests/io_devices.rs::real_playback_smoke_silence`（ignored + env） | 真实播放 10 帧（200 ms）静音 250 ms；断言 `callbacks > 0`、`frames_played > 0`；打印 stats |
| `tests/opus_pipe.rs::audio_pipe_roundtrips_stereo_frames` | 25 帧 440+880 Hz 立体声：`encode_frame` → `decode` → `PcmFrame`；lag / 相关 >0.9 / SNR >8 dB；包 < 400 B |
| `tests/opus_pipe.rs::audio_pipe_plc_and_short_packet_padding` | `decode(None)` / `decode(Some(&[]))` / `conceal()` PLC 完整一帧；`decode_packet(&[])` / `decode_fec(&[])` → `EmptyFecPacket`；10 ms 短包 → 20 ms 帧静音补齐（前 480 非静音、后 480 全 0） |
| `tests/opus_pipe.rs::audio_pipe_reset_and_bitrate_control` | 16k → 128k 包变大、非法码率不改配置、`reset` 后继续解码 |
| `tests/opus_pipe.rs::capture_chunking_to_opus_to_playback_queue` | 任意块（997 / … 样本）→ `FrameChunker` → 12 整帧 → `AudioPipe` 编 → 解 → `PcmQueue` 入队 → 512 样本块出队 → 与原始信号相关 >0.9 / SNR >8 dB |

**本机实测（忽略 / 权限相关，2026-12-25）**

```
$ cargo test -p sglink-audio --test io_devices -- --nocapture
[io] input devices: 4
  [0] name="Built-in Line Input"        default=false channels=2 rate=44100 format=f32
  [1] name="Built-in Digital Input"     default=false channels=2 rate=44100 format=f32
  [2] name="Unknown USB Audio Device"   default=true  channels=1 rate=48000 format=f32
  [3] name="OrayVirtualAudioDevice"     default=false channels=2 rate=48000 format=f32
[io] output devices: 5
  [0] name="PHL 245E1"                  default=true  channels=2 rate=48000 format=f32
  [1] "Built-in Output"                 default=false channels=2 rate=44100 format=f32
  [2] "Built-in Line Output"            default=false channels=2 rate=44100 format=f32
  [3] "Built-in Digital Output"         default=false channels=2 rate=44100 format=f32
  [4] "OrayVirtualAudioDevice"          default=false channels=2 rate=48000 format=f32
[io] MicCapture::new ok: device="Unknown USB Audio Device"
     format={channels:1, sample_rate:48000, sample_format:F32}
     target={48000, 2, 20} resampled=false channel_mixed=true
[io] SpeakerPlayback::new ok: device="PHL 245E1"
     format={channels:2, sample_rate:48000, sample_format:F32}
     target={48000, 2, 20} resampled=false channel_mixed=false
```

- **真实采集**（`SGLINK_AUDIO_IO_SMOKE=1 ... --ignored real_capture_smoke_300ms`）：
  `MicCapture::new()` 成功（默认 USB 设备 1ch / 48k / f32 → 目标 2ch / 48k / 20ms，自动混声道、无需重采样）；
  300 ms 收到 **14 帧**（`callbacks=28`、`input_samples=14336`、`frames_produced=14`、`frames_dropped=0`、
  `stream_errors=0`，`stop=Ok(())`）。**均方幅度 = 0.00**：设备给的是静音（可能麦克风静音 / 未真正授权），
  所以这里只验证了「有 48 kHz/20 ms 帧产出与通道混音」，**未验证真实语音内容**。
- **真实播放**（`... --ignored real_playback_smoke_silence`）：10 帧静音（200 ms）→ `callbacks=24`、
  `frames_played=9600`、`underrun_frames=2688`（队列放完后补静音）、`dropped_frames=0`、`stream_errors=0`、
  播放结束 `queued=0`、`stop=Ok(())`。
- 权限不足时（未在本机触发）：`MicCapture::new()` / `start()` 返回
  `AudioError::AudioIo { source }` 且 `source.kind() == cpal::ErrorKind::PermissionDenied`；测试会打印跳过。
  （本机只验证了不存在的设备 → `DeviceNotFound`、非法配置等确定性失败路径。）
- **未验证**：真实有声麦克风输入、扬声器实际出声波形（播放的是静音）、44.1k / 96k 真实设备采集路径
  （重采样逻辑由纯函数 / 合成 PCM 测试覆盖）、Linux / Windows。

**sglink-stream（WP8b stretch，可选）**：`sglink-stream` 增加 Opus 音频帧（`MediaPacket.codec = 2`）后
`cargo test -p sglink-stream` **28 lib + 1 `audio_e2e` + 3 `e2e` + 3 `session_e2e` + 5 doctest = 40 passed**；
其中 `tests/audio_e2e.rs::opus_audio_frames_roundtrip_over_l2_rtc`（两个 FlowClient L2 loopback）实测：
**13 帧**（12 帧 `send_audio` 自动 PTS 0/20/…/220 ms + 1 帧 `send_opus_frame` 显式 PTS 1000 ms）、
包逐字节一致、`lag=307`、`corr=0.9980`、`SNR=23.99 dB`、`wire=2682 B`、`payload=1877 B`。详见
[`sglink-stream/README.md`](../sglink-stream/README.md)。

## 6. 构建 / 耗时（本机实测）

| 场景 | 耗时 | 备注 |
|---|---|---|
| 首次 `cargo check -p sglink-audio`（新增 `cpal 0.18.2`，下载 + 编译 CoreAudio 绑定） | **19.47 s** | 一次成功；新增 9 个包（含 Linux 的 `alsa` / `alsa-sys` 条目，macOS 不编译） |
| 首次 `cargo build -p sglink-audio`（WP8a，opus + cmake 编译 libopus） | 35.2 s | 旧数据；增量后无需重编 |
| `cargo test -p sglink-audio --lib` | 测试本体 **0.03 s** | 32 unit；编译增量约 2 s（受同机 cargo 锁影响） |
| `cargo test -p sglink-audio`（增量全量） | 约几十秒（多次等待 cargo 构建锁） | 49 passed + 2 ignored；测试本体合计约 2.6 s（codec 1.51 + pipe 0.50 + io 0.22 + rtc 0.31） |
| `tests/io_devices`（默认 4 个） | 0.22 s | 含 enumerate + `new()` 默认设备（不 start） |
| `tests/io_devices --ignored`（真实采集 + 播放） | 0.65 s + 0.51 s | 300 ms 采集 / 250 ms 播放 |
| `tests/opus_pipe` | 0.50 s | 4 tests |
| `cargo test -p sglink-stream`（全量，含新增 audio_e2e） | 测试本体约 3.2 s | 40 passed；多数时间在等待同机 cargo 构建锁 |
| `tests/audio_e2e` | **0.18 s** | 1 test；L2 loopback |
| `cargo clippy -p sglink-audio --all-targets -- -D warnings` | 见 §9 复现 | 干净（exit 0，无 warning） |
| `cargo fmt -p sglink-audio -- --check` | <1 s | 干净 |

> 本机并行运行多个 crate 的构建（其他 agent 同时在改 UI / link / flow），耗时受 cargo 构建锁影响很大；
> 上表测试本体时间为实测。首次拉取 cpal 需要网络；之后离线可编译。

## 7. 限制与遗留

**已实现 / 已验证（本机 macOS / CoreAudio）**

- WP8a：`opus` 0.4.0 + bundled libopus 1.6.1；48 kHz / 1、2 声道 / 5–60 ms（默认 20 ms）编解码；
  单 / 双音、多帧、立体声独立、帧边界、PLC、带内 FEC、DTX 的离线合成测试；`sglink-rtc` Opus PT 111
  `SampleTrack` 回环。
- WP8b：`cpal 0.18.2` 编译成功（macOS CoreAudio）；真实枚举 4 输入 / 5 输出；`MicCapture::new()` /
  `SpeakerPlayback::new()` 打开默认设备成功；真实采集 300 ms 得到 14 帧、真实播放 200 ms 静音得到
  24 回调 / 9600 目标帧；采样格式转换、声道重混、线性重采样（44.1k→48k 等）、20 ms 分帧、有界队列
  两种溢出策略、短包补齐、PLC 的合成 PCM 测试；`AudioPipe` 编解码往返与「采集→分帧→Opus→队列→播放」
  链路（相关 >0.99 / SNR >8 dB）；`sglink-stream` codec=2 端到端（13 帧、corr 0.9980、SNR 23.99 dB）。
- `cargo clippy -p sglink-audio --all-targets -- -D warnings`、`cargo fmt --check` 干净；
  `cargo test -p sglink-audio` 49 passed + 2 ignored + 8 doctest；`cargo test -p sglink-stream` 40 passed。

**未做 / 遗留（后续 Sprint）**

- ✅ **AEC / NS / AGC**：已实现（可选特性 `aec`，见 §1）；按选型文档沿用 **WebRTC APM**（`webrtc-audio-processing` 绑定，或
  SpeexDSP 备选）；浏览器端由原生 WebRTC 自带。**双向通话前必须补上**，否则会啸叫。
- ❌ **系统声音 loopback 采集**：Windows WASAPI loopback / macOS CoreAudio system audio /
  Linux PipeWire monitor / Android AudioPlaybackCapture 未实现；本 crate 目前只做「麦克风 / 普通输入 +
  扬声器输出」。
- ❌ **自适应抖动缓冲 / 乱序重排 / 丢包检测 / 音画同步 / NACK**：`PcmQueue` 只是固定容量有界队列 +
  `DropOldest` / `DropNewest`；没有按到达时间自适应目标延迟、没有乱序重排、没有 timestamp 调度；
  PLC / FEC 仍需调用方按「丢包序号」手工驱动。RTP 层由 webrtc-rs 负责。
- ❌ **设备热插拔 / 默认设备切换 / 流重建**：不监听 `DeviceChanged` / `DeviceNotAvailable`；
  流错误只计入 `stream_errors`，设备掉线后需丢弃并重建 `MicCapture` / `SpeakerPlayback`（未做自动重连）。
- ❌ **回调内实时安全**：采集 / 播放回调为简化含少量 `Vec` 分配（`samples_to_i16`、`mix_channels`、
  重采样输出、`PcmFrame`、`VecDeque` 等），不是严格 RT 安全；真正低延迟通话前应改预分配缓冲区 /
  无锁环形队列 / 固定容量数组。
- ❌ **24-bit / DSD 设备格式**：`I24` / `U24` / `DSD` 未实现（选配置时优先避开；只有它们时
  `UnsupportedSampleFormat`）。仅支持 `i8/i16/i32/i64/u8/u16/u32/u64/f32/f64`。
- ❌ **高质量重采样**：线性插值（无带限 / 抗混叠滤波）；44.1k→48k 语音/提示音够用，高保真音乐应换
  多相 / 带限重采样器；96k / 192k 设备下采样可能有混叠。
- ❌ **真实麦克风有声内容**：本机 smoke 的采集帧幅度全 0（设备静音 / 权限可能只给静音）；未验证真实
  语音、增益、不同设备（44.1k / 96k）、并发采集+播放（全双工）与延迟。
- ❌ **真实浏览器互通 / 跨机 / NAT / TURN 媒体**：回环测试只在本机；未验证 Chromium / Firefox / Safari。
- ❌ **Linux / Windows 构建与实测**：`cpal` 在 Linux 需 ALSA 开发库、Windows 走 WASAPI；均未在本机验证；
  本机仅 macOS 实测。Android 未接（cpal 支持 AAudio，但未在本仓库启用）。
- ⚠️ **FEC 生效条件**：仅 20 ms 帧 + SILK/hybrid（`Voip`、中低码率）时嵌入 LBRR；`Audio` 高码率 /
  CELT-only 下 `decode_fec` 退化为 PLC。测试用 mono 32k `Voip` 验证。
- ⚠️ **`decode` 的 `out_len`**：正常解码时是输出缓冲上限；PLC 时决定生成时长。多帧合并包会返回更长
  输出；`AudioPipe::decode` 会截断到一帧 / 对短包补静音。
- ⚠️ **`sglink-stream` 音频**：只透传 Opus 原始包，不解码、不做 jitter buffer / 音画同步；`MediaPacket`
  没有音频专用字段，复用 `width=channels`、`height=frame_duration_ms`，这是本项目内部约定，**不是**
  标准 WebRTC / RTP 布局；未修改 `sglink-interconnect`（其文档仍只描述 codec 1 H.264）；`Incoming::Audio`
  是新增枚举变体（下游若是穷举 `match` 需补分支）。
- ⚠️ **`Cargo.lock`** 由 cargo 自动更新（新增 `cpal` / `coreaudio-rs` / `dasp_sample` / `mach2` / `objc2-*`
  及 `alsa*` 等条目）；不在 `packages/core/sglink-audio/**` 写入范围内，由 lead 审核提交。
- 未做 **`cargo test --workspace`** 全量验证（其他 crate 由各自 owner 负责）。

## 8. 文件清单

| 文件 | 内容 |
|---|---|
| `Cargo.toml` | `opus = "0.4"`、`cpal = "0.18"`、`thiserror`；dev-dep `sglink-rtc` + `tokio` |
| `src/lib.rs` | crate 文档、快速示例、重导出（编解码 + I/O + 转换 / 重采样 / 队列 / `AudioPipe`） |
| `src/config.rs` | `AudioConfig`、`OpusConfig`、`OpusApplication`、常量、校验 + 4 unit |
| `src/frame.rs` | `PcmFrame` + 2 unit |
| `src/codec.rs` | `OpusEncoder` / `OpusDecoder` 安全封装 + 文档示例 |
| `src/error.rs` | `AudioError`（编解码 + I/O / 队列 / 通道错误） |
| `src/convert.rs` | 采样格式转换纯函数、`PcmSample` trait、`mix_channels` + 7 unit |
| `src/resample.rs` | `LinearResampler`、`resample_linear` + 7 unit |
| `src/queue.rs` | `FrameChunker`、`PcmQueue`、`OverflowPolicy`、`PushReport`、`QueueStats` + 8 unit |
| `src/io.rs` | `enumerate_inputs/outputs`、`choose_stream_format`、`MicCapture`、`SpeakerPlayback`、配置 / 统计类型 + 4 unit |
| `src/pipe.rs` | `AudioPipe`（`PcmFrame ↔ Opus 包`、PLC / FEC / 短包补齐） |
| `tests/common/mod.rs` | 合成 PCM、相关性 / SNR / best-lag、逐帧编解码辅助（原有） |
| `tests/codec.rs` | 8 个编解码集成测试（原有） |
| `tests/rtc_loopback.rs` | 与 `sglink-rtc` Opus `SampleTrack` 的回环测试（原有） |
| `tests/opus_pipe.rs` | `AudioPipe` + 分帧 / 队列 / Opus 衔接的 4 个离线集成测试（新增） |
| `tests/io_devices.rs` | 设备枚举 / 错误路径 / 默认设备打开 / 真实采集+播放 smoke（新增） |

## 9. 复现命令

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home

# 编译（首次会下载 cpal 0.18.2 / CoreAudio 绑定并 cmake 构建 libopus，约 20–35 s）
cargo build -p sglink-audio

# 默认测试（49 个 + 8 doctest；不打开麦克风 / 扬声器）
cargo test -p sglink-audio
cargo test -p sglink-audio --test codec -- --nocapture           # 查看相关性 / SNR / FEC / 码率实测值
cargo test -p sglink-audio --test opus_pipe -- --nocapture
cargo test -p sglink-audio --test io_devices -- --nocapture      # 设备枚举 + 默认设备打开（容错）

# 真实采集 300 ms / 播放 200 ms smoke（需要设备 + 麦克风权限；显式 env + --ignored）
SGLINK_AUDIO_IO_SMOKE=1 cargo test -p sglink-audio --test io_devices -- --ignored --nocapture

# 静态检查 / 格式
cargo clippy -p sglink-audio --all-targets -- -D warnings
cargo fmt -p sglink-audio -- --check

# 可选 stretch：sglink-stream Opus 音频帧端到端
cargo test -p sglink-stream
```

**未验证 / 注意**：真实有声麦克风输入、扬声器实际出声波形、Linux / Windows、AEC / NS / AGC、系统声音
loopback、设备热插拔、自适应抖动缓冲（见 §7）。
