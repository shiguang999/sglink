<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-audio

> SgLink 音频编解码层（S4 / WP8a）：**Opus 编码 / 解码**（48 kHz、1 / 2 声道、20 ms 帧、
> 码率 / FEC / DTX / complexity 可配、PLC 丢包隐藏、带内 FEC 恢复），以及与
> [`sglink-rtc`](../sglink-rtc/README.md) 的 Opus `SampleTrack` 本机回环。
> 许可：AGPL-3.0-or-later。
>
> 相关：[实施计划 v8 · §13 WP8a](../../docs/计划-v8-实施计划.md)、
> [技术框架选型 v5 · §3.6 音频 / 麦克风 / 通话](../../docs/技术框架选型-v5-全平台与音视频.md)、
> [连接与端口方案 v7](../../docs/连接与端口方案-v7-四级回落.md)。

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

**没有做**：`cpal` 采集 / 播放 / 设备枚举、AEC / NS / AGC、抖动缓冲、重采样、RTP 层
NACK / FEC、真实浏览器互通（见 §7）。

## 2. 选库与依赖

| crate | 版本 | 说明 |
|---|---|---|
| **`opus`** | **0.4.0**（`"0.4"`） | 最新稳定版（crates.io 2026-08-23）。安全 Rust 绑定；`Encoder::encode_vec`、`Decoder::decode(…, fec)`、PLC（空输入）、`set_inband_fec` / `set_dtx` / `set_complexity` / `set_bitrate` / `get_in_dtx` 等 CTL 齐全。 |
| `opusic-sys` | 0.7.9（传递依赖） | `opus` 的底层 FFI。默认 `bundled` 特性：**自带 libopus 1.6.1 源码**，构建脚本用 `cmake` crate 调 cmake + C 编译器编译静态库。**不需要系统 libopus**，无需 `pkg-config`。 |
| `cmake` | 0.1.58（传递依赖） | 仅构建期使用；要求本机有 `cmake` 与 C 编译器（本机 cmake 4.1.2）。 |
| `thiserror` | workspace（2.x） | 错误类型。 |
| `sglink-rtc` + `tokio` | dev-dependency | 仅 `tests/rtc_loopback.rs` 使用；**库本身不依赖 webrtc-rs**。`tokio` 开启 `rt-multi-thread`。 |

**为什么不是 `audiopus`**：crates.io 上 `audiopus` 最新稳定版是 **0.2.0（2021）**，最新版本
`0.3.0-rc.0` 是 pre-release（违反仓库「只用最新稳定版、禁止 pre-release」规则）；
`audiopus_sys` 也停在 0.2.2。因此选仍在维护、且同样自带 libopus 源码的 `opus` 0.4.0。
**未实际尝试构建 `audiopus`**（无需回退）。

本机 `cargo build -p sglink-audio` 一次成功，无系统 libopus 依赖。`Cargo.lock` 新增
`cmake 0.1.58`、`opus 0.4.0`、`opusic-sys 0.7.9` 三个包（由 cargo 自动写入）。

`unsafe_code = "deny"`（workspace lint）对本 crate 的 Rust 源码生效——**本 crate 没有
任何 `unsafe`**；`opusic-sys` 依赖里的 FFI / C 代码不受该 lint 约束。`missing_debug_implementations`
也满足（公开类型均实现 `Debug`）。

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

`UnsupportedSampleRate` / `UnsupportedChannels` / `UnsupportedFrameDuration` /
`InvalidBitrate` / `InvalidComplexity` / `InvalidPacketLoss` / `InvalidFrameSize` /
`ConfigMismatch` / `InvalidOutputLength` / `InvalidOutputBuffer` / `EmptyFecPacket` /
`Opus { operation, source }`（包装 `opus::Error`，可读 `source.code()`，类型再导出为
`OpusErrorCode`）。全部实现 `std::error::Error`，可用 `thiserror` / `anyhow` 传播。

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

cargo test -p sglink-audio
cargo clippy -p sglink-audio --all-targets -- -D warnings
cargo fmt -p sglink-audio -- --check
```

最近一次 `cargo test -p sglink-audio`（增量）：**6 unit + 8 codec + 1 rtc_loopback +
3 doctest = 18 passed / 0 failed**（测试本体：codec 1.47 s、rtc 0.25 s、doctest 0.92 s）。

| 文件 | 用例 | 断言 / 覆盖 |
|---|---|---|
| `src/config.rs` | 4 unit | 默认 48k/2ch/20ms、960 样本；5/10/20/40/60 ms 支持；非法采样率 / 声道 / 帧长拒绝；码率 / complexity / 丢包率边界（0、512001、11、101 拒绝；500 / 16k / 64k / 128k / 512k 通过） |
| `src/frame.rs` | 2 unit | `PcmFrame` 长度与 `AudioConfig` 精确匹配；静音帧全 0 |
| `tests/codec.rs` `sine_and_double_tone_roundtrip` | 1 | 25 帧（500 ms）440+880 Hz 立体声 64k → 编码 → 解码：`lag=309`、`corr=0.9991`、`SNR=27.50 dB`、RMS 比 0.99；单帧 20 ms：`lag=310`、`corr=0.9947`、`SNR=17.71 dB`、RMS 比 0.76（含 lookahead，断言 corr>0.9 / SNR>8 / 能量比 0.5–1.2） |
| `tests/codec.rs` `stereo_channels_stay_independent` | 1 | 左 440 Hz / 右 1320 Hz 20 帧：`corr_l=0.9875`、`corr_r=0.9884`、交叉相关 `0.0305`（断言 >0.95 / <0.3，左右不塌缩） |
| `tests/codec.rs` `frame_boundaries_align_with_20ms_grid` | 1 | 12 帧每帧不同频率：整段 `lag=310`、`corr=0.9946`；逐帧对齐相关 >0.9；每包恰解码 960 样本；非整帧输入 → `InvalidFrameSize`；帧格式不匹配 → `ConfigMismatch` |
| `tests/codec.rs` `plc_handles_loss_without_panic_and_resyncs` | 1 | 全新解码器 PLC → 960 样本静音；连续 3 帧 PLC RMS 递减（约 8138 → 3549 → 553）且不 panic；丢包后 2 帧内重同步（第 10 帧 corr>0.9）；`Some(&[])` 与 `None` 等价 |
| `tests/codec.rs` `bitrate_controls_size_and_quality` | 1 | 1 s 宽带噪声 16k / 64k / 128k：平均包长 **37.4 / 161.0 / 321.0 B**（目标 40 / 160 / 320 B）；corr **0.167 / 0.639 / 0.878**；SNR **−0.80 / 1.93 / 6.40 dB**，三者均单调；`set_bitrate(128k)` 后输出明显增大、非法码率不改配置 |
| `tests/codec.rs` `fec_recovers_lost_frame` | 1 | mono / 32k / Voip / 25% 丢包 / 每帧换频率：第 7 帧丢失时 **PLC corr=0.455（SNR 0.79 dB）vs FEC corr=0.978（SNR 12.62 dB）**，FEC 帧 ≠ PLC 帧；下一帧 corr=0.993；关闭 FEC 时 `decode_fec` 退化为 PLC（corr<0.7）；`decode_fec(&[])` → `EmptyFecPacket` |
| `tests/codec.rs` `dtx_shrinks_silence_packets` | 1 | 30 帧静音：非 DTX 约 19–21 B/包（后 10 帧 >150 B）；DTX 后 10 帧均 ≤2 B（1 B）、总字节数 < 1/5；`in_dtx()` 为 true / false 对应；1 字节 DTX 包可解码为 960 样本 |
| `tests/codec.rs` `invalid_arguments_are_rejected` | 1 | 构造参数错误；编码输入长度错误；`decode` `out_len` 0 / 5761 拒绝；`decode_into` 非声道整数倍拒绝；损坏包 → `AudioError::Opus`（不 panic）；`reset` 后可继续使用；大缓冲区 `decode_into` 返回实际 960 而非填满 |
| `tests/rtc_loopback.rs` `opus_frames_roundtrip_over_rtc_audio_track` | 1 | 见 §4；`corr=0.9990`、`SNR=27.09 dB`、20 包、逐字节 RTP 负载校验 |
| doctest | 3 | `lib.rs` 快速示例；`OpusEncoder` / `OpusDecoder` 文档示例（真实编解码） |

> 阈值按实测留了余量（例如 double-tone corr 断言 >0.95 而实测 0.999；FEC 断言 corr>0.9
> 而实测 0.978）。这些是「lossy 编解码大致合理」的断言，不要求高保真。纯正弦在
> 16k–128k 下质量差异不大（都能很好重建 440/880 Hz），所以码率-质量关系用宽带噪声测。

## 6. 构建 / 耗时（本机实测）

| 场景 | 耗时 | 备注 |
|---|---|---|
| 首次 `cargo build -p sglink-audio`（拉取 + cmake 编译 libopus + 编译） | **35.2 s**（`real 35.56 s`） | 含 crates.io index 更新、cmake 0.1.58 / opus 0.4.0 / opusic-sys 0.7.9 下载与 libopus 1.6.1 构建；一次成功 |
| `cargo test -p sglink-audio`（增量全量） | **6.75 s**（其中编译 3.75 s） | 18 个测试通过；测试本体合计约 2.4 s（另一轮 8.96 s / 编译 6.05 s） |
| `cargo test -p sglink-audio --test codec`（增量） | 约 1.5–2 s | 8 tests，1.47 s |
| `cargo test -p sglink-audio --test rtc_loopback`（增量） | 约 1–2 s | 1 test，0.25 s |
| 首次编译 `tests/rtc_loopback.rs`（引入 dev-dep webrtc-rs） | **2m39s** | 其中大部分是等待同机其他 crate 的 cargo 构建锁；测试本体 0.24 s |
| `cargo clippy -p sglink-audio --all-targets -- -D warnings` | 增量 **1.86 s**；某次 46.9 s | 后者含等待构建锁；exit 0、无 warning |
| `cargo fmt -p sglink-audio -- --check` | <1 s | 干净 |

> 本机并行运行多个 crate 的构建，耗时受 cargo 构建锁影响较大；上表为实测量级。
> 首次构建需要网络下载 crate（CARGO_HOME=/tmp/cargo-home）以及本机 `cmake` + C 编译器。

## 7. 限制与遗留

**已实现 / 已验证（本机 macOS）**

- `opus` 0.4.0 + bundled libopus 1.6.1 构建成功，无系统 libopus。
- 48 kHz / 1、2 声道 / 5–60 ms（默认 20 ms）Opus 编解码；参数校验；码率运行时修改。
- 单 / 双音、多帧、立体声独立、帧边界对齐、PLC、带内 FEC、DTX 的离线合成测试。
- `sglink-rtc` Opus PT 111 `SampleTrack` 本机回环（真实编码包 → RTP → 解码）。
- `cargo clippy -p sglink-audio --all-targets -- -D warnings`、`cargo fmt --check` 干净。

**未做 / 遗留（后续 Sprint）**

- ❌ **`cpal` 采集 / 播放 / 设备枚举**：未实现（本任务可选、未强求）。下一步：麦克风
  `cpal` 采集 → 分帧 → `OpusEncoder`；`OpusDecoder` → `cpal` 播放；系统声音走平台
  loopback（WASAPI / CoreAudio / PipeWire monitor / Android AudioPlaybackCapture）。
- ❌ **AEC / NS / AGC**：未实现；按选型文档沿用 **WebRTC APM**（`webrtc-audio-processing`
  绑定，或 SpeexDSP 备选）；浏览器端由原生 WebRTC 自带。**双向通话前必须补上**，否则会啸叫。
- ❌ **抖动缓冲 / 丢包检测 / 音画同步 / RTP 时间戳与 NACK/PLI**：本 crate 只做编解码；
  RTP 层由 webrtc-rs 负责，但收端 jitter buffer、按序播放、丢包判定、FEC 与 PLC 的选择
  策略未封装。FEC 目前只在测试中按「下一帧包」手工调用。
- ❌ **RTP 层 FEC / NACK / RED / DTX 静音包抑制策略**：仅 Opus 带内 FEC 与 DTX 编码；
  `in_dtx()` 只供调用方决定是否跳过发包，未接 RTP。
- ❌ **重采样 / 声道转换**：只接受 48 kHz 交错 PCM；16k/44.1k/8k 输入需调用方先重采样；
  立体声 ↔ 单声道不自动转换；不支持 Opus 2.5 ms 帧。
- ❌ **真实浏览器互通 / 跨机 / NAT / TURN 媒体**：回环测试只在本机 webrtc-rs ↔ webrtc-rs；
  未验证 Chromium / Firefox / Safari，也未验证跨机 ICE/TURN 下的 Opus。
- ❌ **Linux / Windows 构建**：本机仅 macOS 实测；`opusic-sys` 的 bundled cmake 构建理论上
  跨平台（需 cmake + C 编译器），但未在本仓库验证。
- ⚠️ **FEC 生效条件**：仅 20 ms 帧 + SILK/hybrid（`Voip`、中低码率）时嵌入 LBRR；`Audio`
  高码率 / CELT-only 下 `decode_fec` 退化为 PLC。测试用 mono 32k `Voip` 验证。
- ⚠️ **`decode` 的 `out_len`**：正常解码时是输出缓冲上限（实际按包内帧长返回）；PLC 时
  决定生成时长。多帧合并包（一个 Opus 包内含多帧）会返回更长输出，调用方需按实际长度处理。
- ⚠️ **`Cargo.lock`** 由 cargo 自动更新（新增 `cmake` / `opus` / `opusic-sys`）；不在
  `crates/sglink-audio/**` 写入范围内，由 lead 审核提交。
- 未做 **`cargo test --workspace`** 全量验证（其他 crate 由各自 owner 负责）。

## 8. 文件清单

| 文件 | 内容 |
|---|---|
| `Cargo.toml` | `opus = "0.4"`、`thiserror`；dev-dep `sglink-rtc` + `tokio` |
| `src/lib.rs` | crate 文档、快速示例、重导出（含 `opus_version()`、`OpusErrorCode`） |
| `src/config.rs` | `AudioConfig`、`OpusConfig`、`OpusApplication`、常量、校验 + 4 unit |
| `src/frame.rs` | `PcmFrame` + 2 unit |
| `src/codec.rs` | `OpusEncoder` / `OpusDecoder` 安全封装 + 文档示例 |
| `src/error.rs` | `AudioError` |
| `tests/common/mod.rs` | 合成 PCM（正弦 / 多音 / xorshift 噪声）、交错 / 分声道、RMS / Pearson / best-lag / SNR、逐帧编解码辅助 |
| `tests/codec.rs` | 8 个编解码集成测试（见 §5） |
| `tests/rtc_loopback.rs` | 与 `sglink-rtc` Opus `SampleTrack` 的回环测试 |

## 9. 复现命令

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home

# 编译（首次会下载 crate 并 cmake 构建 libopus 1.6.1，约 35 s）
cargo build -p sglink-audio

# 测试（18 个：6 unit + 8 codec + 1 rtc + 3 doctest）
cargo test -p sglink-audio
cargo test -p sglink-audio --test codec -- --nocapture       # 查看相关性 / SNR / FEC / 码率实测值
cargo test -p sglink-audio --test rtc_loopback -- --nocapture

# 静态检查 / 格式
cargo clippy -p sglink-audio --all-targets -- -D warnings
cargo fmt -p sglink-audio -- --check
```
