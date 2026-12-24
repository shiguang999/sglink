<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-media

> SgLink 媒体质量与软件编解码（WP7e / WP7g）：**画质档位 / 码率阶梯 / QoS 自适应 /
> OpenH264 封装 / 媒体 ↔ WebRTC 联动**。
> 对应 [实施计划 v8 · §9 S2 WP7e](../../docs/计划-v8-实施计划.md)、
> [实施计划 v8 · §11 S3 WP7g](../../docs/计划-v8-实施计划.md)、
> [技术框架选型 v5 · §5 清晰/流畅/跟手](../../docs/技术框架选型-v5-全平台与音视频.md)、
> [调研 · CrossDesk vs mxpyrd 画质与框架对比](../../docs/调研-CrossDesk-vs-mxpyrd-画质与框架对比.md)。
> 许可：AGPL-3.0-or-later。OpenH264 为 BSD-2（通过 `openh264 0.9.10` 的 `source` 特性源码编译）。

本 crate 只做**媒体策略与编解码**：不采集屏幕、不打包 RTP、不做传输（后续由
`sglink-rtc` / 采集层 / 平台硬编接入）。纯逻辑部分（画质模型、QoS）无 I/O、无时钟、
可完全单测；编解码部分封装 `openh264`，测试在本机离线跑。

WP7g 起，crate 额外带有与 `sglink-rtc` 的联动集成测试（`sglink-rtc` 仅为
**dev-dependency**，库本身仍不依赖 WebRTC）：`VideoEncoder` → H.264 `SampleTrack`
→ 两个 `RtcPeer` 本机回环 → `VideoDecoder`，以及 QoS 降档/升档 → 编码器重建 →
下一帧关键帧。详见 §5。

## 1. 文件与能力

| 文件 | 内容 |
|---|---|
| `src/quality.rs` | `QualityPreset`、`Preference`、`Resolution`、`VideoSettings`、`ResolvedSettings`、`LanHd`、`bitrate_budget` / `bitrate_cap`、完整 CrossDesk 码率表 |
| `src/qos.rs` | `QosSample`、`QosConfig`、`QosBounds`、`QosTarget`、`QosAction`、`QosDecision`、`QosController`（纯逻辑滞回状态机） |
| `src/codec.rs` | `YuvFrame`、`VideoEncoderConfig`、`H264Profile`、`VideoEncoder`、`VideoDecoder`、`EncodedFrame` / `EncodedFrameKind` |
| `src/error.rs` | `MediaError`（`Encode` / `Decode` / `InvalidFrame` / `InvalidConfig`） |
| `src/lib.rs` | 模块导出与 crate 文档示例 |
| `tests/rtc_loopback.rs` | 媒体 ↔ WebRTC 回环集成测试（编码 → H.264 SampleTrack → RTP → 解码，WP7g） |
| `tests/qos_apply.rs` | QoS observe → `apply_qos_target` → 编码器重建/关键帧/解码（WP7g） |

常用导出都在 crate 根（`use sglink_media::...`），也可以按模块取。

## 2. 画质模型（`quality`）

### 2.1 用户选择 = 上限

```rust
use sglink_media::{Preference, QualityPreset, Resolution, VideoSettings};

let settings = VideoSettings::default(); // 1080p30 · 高清(High) · 画质优先
let resolved = settings.resolve();
// resolved.target_bitrate_bps = 8_500_000  （初始目标）
// resolved.max_bitrate_bps    = 10_000_000 （硬上限，QoS 不得突破）
// resolved.resolution         = R1920x1080 （分辨率上限）
// resolved.max_fps            = 30         （帧率上限）
// resolved.min_bitrate_bps    = 300_000    （QoS 地板）
// resolved.min_fps            = 5          （QoS 地板）
```

`VideoSettings { quality, fps, preference, resolution }`，默认
**1080p30 / High（清晰）/ 画质优先（Quality）**。字段均可 serde JSON
（`"resolution":"1920x1080"`、`"preference":"frame_rate"`），缺省字段回落到默认。

### 2.2 画质档位（`QualityPreset`）

| 档位 | 中文文案 | 预算/上限缩放 `bitrate_scale()` |
|---|---|---:|
| `Low` | 流畅 | × 0.50 |
| `Medium` | 均衡 | × 0.75 |
| `High`（默认） | 清晰 | × 1.00 |

> 说明：CrossDesk 的预算表只给"标准"档；低/中档按 50% / 75% 缩放是 **SgLink 约定**，
> 已写进文档与测试。默认 High 完全对齐 CrossDesk 表。

### 2.3 画面偏好（`Preference`）

| 偏好 | 初始目标占推荐预算 | 初始帧率 | 拥塞时降档顺序（`QosController`） | 恢复顺序 |
|---|---:|---|---|---|
| `Quality` 画质优先（默认） | **100%** | 所选帧率 | 帧率 144→120→60→30→15→10→5，到 5 FPS 后再逐级降分辨率 | 先恢复分辨率，再恢复帧率 |
| `Balanced` 平衡 | **48%** | `min(所选, 30)` | 帧率 >30 先压到 30；再逐级降分辨率；最后帧率降到 5 | 先恢复分辨率（"先恢复像素"），再升帧率到所选 |
| `FrameRate` 帧率优先 | **60%** | 所选帧率 | 只逐级降分辨率（尽量保住帧率），分辨率到底后只降码率 | 先恢复分辨率，再恢复帧率 |

规则来源与差异：

- CrossDesk 文档：平衡按推荐预算 **48%**、帧率优先按 **60%** 试分辨率；画质优先保留
  分辨率、用帧率适配最低 5 FPS；平衡"先在 30 FPS 下恢复像素，再用富余带宽提高帧率"。
- 我们把它固化成上表的**确定性规则**，便于测试与端到端复现；偏好不会突破用户选择的
  码率/帧率/分辨率上限。
- `Balanced` 请求 60 FPS 时：初始 30 FPS、初始目标 `8.5M × 48% = 4.08 Mbps`，
  但 `max_fps = 60`、`max_bitrate_bps = 20 Mbps`（60 FPS 上限），恢复时可回到 60 FPS。

### 2.4 码率预算表（对齐 CrossDesk）

来源：`desk-gitea-demo/crossdesk/crossdesk/docs/USER_GUIDE.md`「桌面串流码率参考」。
每格为 **推荐预算 / 视频目标码率上限**，单位 Mbps；`bitrate_budget(res, fps)` 与
`bitrate_cap(res, fps)` 返回 **bps**。

| 分辨率 | 15 FPS | 30 FPS | 60 FPS | 120 FPS | 144 FPS |
|---|---:|---:|---:|---:|---:|
| 320 × 180 | 0.09 / 0.12 | 0.17 / 0.25 | 0.35 / 0.5 | 0.49 / 0.71 | 0.54 / 0.77 |
| 480 × 270 | 0.2 / 0.28 | 0.4 / 0.56 | 0.8 / 1.1 | 1.1 / 1.6 | 1.2 / 1.7 |
| 640 × 360 | 0.4 / 0.5 | 0.8 / 1 | 1.6 / 2 | 2.3 / 2.8 | 2.5 / 3.1 |
| 960 × 540 | 0.9 / 1.2 | 1.8 / 2.5 | 3.6 / 5 | 5.1 / 7.1 | 5.6 / 7.7 |
| 1280 × 720 | 2 / 2.5 | 4 / 5 | 8 / 10 | 11.3 / 14.1 | 12.4 / 15.5 |
| 1920 × 1080 | 4.2 / 5 | 8.5 / 10 | 17 / 20 | 24 / 28.3 | 26.3 / 31 |
| 2560 × 1440 | 8.5 / 10 | 17 / 20 | 34 / 40 | 48.1 / 56.6 | 52.7 / 62 |
| 3840 × 2160 | 12.5 / 16 | 25 / 32 | 50 / 64 | 70.7 / 90.5 | 77.5 / 99.1 |

- 表内 `15/30/60/120/144` 直接取表值；其他帧率以 **60 FPS 列为锚点** 折算：
  `fps ≤ 60` 按 `fps/60` 线性；`fps > 60` 按 `sqrt(fps/60)`（CrossDesk 同款规则）。
  `fps == 0` 返回 0；`VideoSettings::resolve` 会把 `fps` 钳制到 `1..=240`。
- `Resolution` 是 8 档升序枚举，带 `width/height/pixels/label/downgrade/upgrade`；
  `Resolution::nearest_at_most(w, h)` 可把远端显示器原始分辨率映射到不高于它的档位，
  `from_dimensions` 做精确匹配。自定义分辨率（1366×768 等）目前需先落到表内档位。

### 2.5 解析公式（`VideoSettings::resolve`）

```text
initial_fps   = Quality/FrameRate → fps；Balanced → min(fps, 30)
budget_bps    = bitrate_budget(resolution, initial_fps) × quality.bitrate_scale()
max_bitrate   = bitrate_cap(resolution, fps)            × quality.bitrate_scale()
target_bps    = round(budget_bps × preference.budget_fraction()).min(max_bitrate)
min_bitrate   = min(300_000, target_bps)      // 用户上限本身更小时不为难用户
min_fps       = min(5, initial_fps)
```

### 2.6 LAN 高清（`LanHd`）

参考 mxpyrd「局域网高清」：显式开启的 10–100 Mbps 档。

```rust
use sglink_media::{LanHd, VideoSettings};

let resolved = VideoSettings::default()
    .resolve()
    .with_lan_hd(LanHd::new(50)); // 1080p30 高清：目标/上限 = 50 Mbps
assert_eq!(resolved.target_bitrate_bps, 50_000_000);
assert_eq!(resolved.max_bitrate_bps, 50_000_000);
```

- `LanHd::new(mbps)` 把值钳制到 `10..=100`；推荐步进
  `LanHd::STEPS_MBPS = [10, 15, 20, 30, 50, 80, 100]`，`from_step(i)` 按下标取。
- 它把初始目标与上限**抬高**到所选 LAN 码率（不会降低原本更高的上限），并成为新的
  用户上限；预算表本身不变。QoS 触发降档后按预算比例收缩，恢复时可回到 LAN 档
  （见 `lan_hd_target_drops_by_budget_ratio_and_recovers_to_lan_bitrate` 测试）。
- `ResolvedSettings::budget_bitrate_bps` 仍保留表内预算（偏好换算前、LAN 覆盖前），
  便于 UI 展示。

## 3. QoS 自适应（`qos`）

纯逻辑状态机：不读时钟、不做 I/O。调用方把平滑后的指标与单调时间戳 `now_ms` 交给
`QosController::observe(&sample, now_ms)`，按返回的 `QosDecision.target` 调整编码器。

### 3.1 输入 `QosSample`

| 字段 | 含义 |
|---|---|
| `rtt_ms` | 平滑 RTT（ms） |
| `ack_latency_ms` | 平滑 ACK 时延（发送 → 收到 ACK，ms）；无 ACK 采样时可填 RTT |
| `loss_rate` | 丢包率 `0.0..=1.0` |
| `receiver_estimate_bps` | 可选：接收端反馈的可用带宽估计（bps） |
| `frame_time_ms` | 可选：单帧编码+发送耗时（ms） |

便捷构造：`QosSample::new(rtt, ack, loss)`、`healthy()`（20/20/0）、`congested()`
（250/250/10%），以及 `with_receiver_estimate_bps` / `with_frame_time_ms` 等。

### 3.2 分类阈值与滞回（默认 `QosConfig::default()`）

| 信号 | 差（Bad） | 好（Good） |
|---|---:|---:|
| RTT | ≥ 150 ms | ≤ 100 ms |
| ACK 时延 | ≥ 150 ms | ≤ 80 ms |
| 丢包率 | ≥ 5% | ≤ 1% |
| 帧耗时（可选） | ≥ 50 ms | ≤ 25 ms |
| 接收估计（可选） | `< target × 0.9` | `≥ target × 1.2` |

- 任一"差"条件命中即 Bad；全部"好"条件满足才 Good；中间是**滞回带**（Neutral，
  不降也不升，并清零连坏/好样本计时）。
- **降档**：连续 `downgrade_consecutive = 3` 个 Bad 才降一档（好/中性样本清零计数）；
  两次调整之间至少间隔 `cooldown_ms = 1000 ms`。
- **升档**：连续 Good 持续 `upgrade_hold_ms = 3000 ms`（从第一个 Good 起算）才升一档；
  任何 Bad/Neutral 都清零好样本计时；每次升档后重新计时。
- 阈值、连坏次数、好窗口、冷却、码率乘数均可在 `QosConfig` 里覆盖；`QosConfig` 支持
  serde 部分字段 JSON（未写字段取默认）。
- 非有限值（NaN/∞）样本按 Neutral 忽略；`loss_rate` 会被钳制到 `0..=1`。

> 时延阈值是绝对阈值（参考 mxpyrd：ACK 时延 >150ms 判拥塞），不是基线差值；
> 若调用方做基线归一化，可传归一化后的 ACK 时延并相应调阈值。

### 3.3 降档动作（一步）

1. 目标码率 `× 0.7`；
2. 按偏好改变结构（`Quality` 先降帧率；`FrameRate` 只降分辨率；`Balanced` 先压到
   30 FPS、再降分辨率、最后降帧率）；
3. 目标码率再取 `min(上一步结果, 当前档位的预算比例目标, 接收估计 × 0.9)`，
   并夹在 `[min_bitrate_bps, max_bitrate_bps]`；
4. 最低 300 kbps / 5 FPS / 320×180；已在地板时继续给 Bad 只返回 `Hold`。

**预算比例目标**（`rung_target`）：以初始解析结果为参考，按码率表比例换算：

```text
rung_target(res, fps) = reference_target × budget(res, fps) / budget(reference_res, reference_fps)
```

默认 1080p30 画质优先：30 FPS → 8.5M；15 FPS → **4.2M**（表内 15 FPS 预算）；
10 FPS → 2.833M；5 FPS → 1.417M；720p5 → 0.667M；540p5 → 300k（地板）。
LAN 高清 50M 降一档到 15 FPS 时为 `50M × 4.2/8.5 = 24,705,882 bps`。

### 3.4 升档动作（一步）

1. 先恢复分辨率，再恢复帧率（所有偏好一致；`Quality`/`Balanced` 因此先恢复清晰度）；
2. 目标码率 `× 1.5`，取 `min(结果, 当前档位预算比例目标, max_bitrate_bps,
   estimate × 0.9)`，且**不低于当前目标**；
3. 结构/码率达到用户上限（`max_resolution` / `max_fps` / 该档位预算目标）后
   `is_at_ceiling()` 为真，后续 Good 只返回 `Hold`；
4. 接收估计存在时，`estimate × 0.9` 是额外硬上限。

### 3.5 例子（默认 1080p30 画质优先）

```text
t=0,500      Bad   → Hold（连坏 1/2）
t=1000       Bad   → Downgrade：1080p · 15 FPS · 4.2 Mbps
t=1500..4000 Good  → Hold（好窗口累计）
t=4500       Good  → Upgrade：1080p · 30 FPS · 6.3 Mbps（4.2 × 1.5）
t=7500       Good  → Upgrade：1080p · 30 FPS · 8.5 Mbps（到预算目标/上限内）
之后         Good  → Hold（已到顶）
```

### 3.6 限制

- 不实现 GCC/TWCC、FEC、NACK、关键帧请求、抖动缓冲——这些属于传输层（见 v5 §5.2/§5.3）；
- 不做编码器调用：调用方拿 `QosDecision.target` 调 `VideoEncoder::apply_qos_target`
  或自行重建编码器；
- 恢复是乘性爬升（×1.5 / 3 秒），从地板回满需要多个好窗口；这是有意的保守策略；
- `QosBounds::from_resolved` 固定分辨率下限为 `Resolution::MIN`（320×180）；
  需要别的下限可手工构造 `QosBounds` 并 `QosController::new`。

## 4. OpenH264 编解码（`codec`）

### 4.1 配置与 API

```rust
use sglink_media::{
    H264Profile, Resolution, VideoDecoder, VideoEncoder, VideoEncoderConfig, YuvFrame,
};

// 320x240 @ 30fps / 1 Mbps；默认 High profile、允许跳帧、周期关键帧交给 OpenH264。
let config = VideoEncoderConfig::new(320, 240, 30, 1_000_000)
    .with_profile(H264Profile::High)
    .with_keyframe_interval_frames(0)
    .with_skip_frames(true);
let mut encoder = VideoEncoder::new(config)?;

let frame = YuvFrame::test_pattern(320, 240, 0); // I420；也可 noise_pattern(...)
let packet = encoder.encode(&frame)?;           // EncodedFrame { data: Annex-B, kind, frame_index, w, h }
assert!(packet.is_keyframe());                  // 首帧必为 IDR（含 SPS/PPS）
assert!(packet.data.starts_with(&[0, 0, 0, 1])); // 首帧以 4 字节起始码开始

let mut decoder = VideoDecoder::new()?;
let decoded = decoder.decode(&packet.data)?.expect("frame");
assert_eq!(decoded.dimensions(), (320, 240));
```

- `YuvFrame { width, height, y, u, v }`：紧凑 I420（Y = w×h，U/V = w/2 × h/2），
  要求宽高为正偶数；`YuvFrame::new(...)` / `validate()` 校验长度；实现 `YUVSource`。
  `test_pattern(w, h, phase)`（行渐变 + 移动波纹，沿用旧 `sglink-ui/src/video.rs` 同思路
  重写，不依赖 `sglink-ui` 以免 UI 耦合）、`noise_pattern(w, h, seed)`（确定性伪随机
  噪声，用于码率测试）为测试/联调辅助。
- `EncodedFrame.data` 为 Annex-B（`00 00 00 01` 起始码分隔的 NAL 单元）；
  `kind`：`Keyframe`（IDR/I）/ `Delta`（P）/ `Skipped`（编码器为达码率跳帧，
  `data` 通常为空，不应发送）；`frame_index` 从 0 单调递增（重建编码器后继续递增）。
- `VideoEncoder::encode_bytes()` 只返回 `Vec<u8>` 的便捷版。
- `VideoDecoder::decode(annex_b)` 返回 `Ok(Some(YuvFrame))` / `Ok(None)`（空输入或
  仅 SPS/PPS）/ `Err`；`flush()` 刷出内部剩余帧。解码输出按 stride 拷贝成紧凑 I420。
- 编码器选项：`ScreenContentRealTime` + `RC_BITRATE_MODE` + 单线程 + 无 B 帧 +
  `VuiConfig::bt709()`；AQ/背景检测在屏幕内容下 OpenH264 不支持，显式关闭。
- 运行时改参数：
  - `set_bitrate(bps)` / `set_fps(fps)` / `set_resolution(resolution)` /
    `reconfigure(config)` / `apply_qos_target(QosTarget)`；
  - `apply_qos_target` 返回 `Ok(true)` 表示已重建（下一帧为关键帧），`Ok(false)` 表示无变化；
  - 失败时保留旧编码器与旧配置（先构建新的，成功后才替换）。
- `force_keyframe()`：请求下一帧 IDR（首帧无需调用；未编码过任何帧时不转发给
  OpenH264，因为其内部尚未初始化）。

### 4.2 限制（务必阅读）

1. **没有逐帧安全设置码率/帧率的 API**：`openh264 0.9.10` 的 `EncoderConfig` 只在
   创建/重建时生效；`Encoder::raw_api()` 可运行时 `SetOption` 但它是 `unsafe`，
   本 crate 沿用 workspace `unsafe_code = "deny"`。因此所有运行时改动都是**重建编码器**
   （下一帧 IDR、带 SPS/PPS；重建丢弃旧参考帧；QoS 只在档位变化时触发，不是每帧）。
   这是当前版本的主要限制；后续若升级 openh264 提供安全运行时接口，可在 `set_*` 内部
   换成不重建的实现而保持外部 API 不变。
2. **跳帧与码率控制**：OpenH264 在 `RC_BITRATE_MODE` 下要求 `skip_frames = true`
   才能真正控制码率（`skip_frames = false` 时它会在 stderr 告警
   `bitrate can't be controlled ... without enabling skip frame`，本 crate 的 roundtrip
   测试就用了 `skip_frames(false)` 来保证每帧都有输出）。默认 `skip_frames = true`；
   调用方遇到 `EncodedFrameKind::Skipped` 不应发送该帧，也不应计入已发帧。
3. **OpenH264 内部错误（Native:3）**：极端不可压缩内容（纯噪声）在低分辨率 + 高码率
   （例如 640×360 配 1 Mbps+）下可能返回 `Native:3`（`cmMallocMemeError`，编码器内部
   VLC/内存溢出）。真实桌面/渐变内容与 720p 以上未复现；本 crate 把错误原样上抛为
   `MediaError::Encode`，调用方可降码率/切档或使用硬编重试。码率效果测试因此使用
   1280×720 噪声内容（低 300 kbps vs 高 4 Mbps，30 帧总字节数差 >2×）。
4. **软件编码**：只支持 OpenH264 软件编码；硬件（NVENC/AMF/QSV/VideoToolbox/VAAPI/
   MediaCodec）与采集不在本 crate 范围。OpenH264 最大 3840×2160（或 2160×3840）；
   `VideoEncoderConfig::validate` 会拒绝超限尺寸、奇数宽高、fps 0/`>240`、码率 0/`>1 Gbps`。
5. **Profile**：默认 High（压缩效率），可切 Main/Baseline（WebRTC 兼容性兜底）；
   三种 profile 的 roundtrip 均有测试。无 B 帧（OpenH264 低延迟）。
6. 测试中 OpenH264 会往 stderr 打自身告警（如 `skip_frames=false` 的码率告警），
   不影响测试结果；`cargo test` 默认捕获，失败时可见。

### 4.3 与 QoS 的接入

```rust
let resolved = sglink_media::VideoSettings::default().resolve();
let mut qos = sglink_media::QosController::from_resolved(&resolved, sglink_media::QosConfig::default());
let mut encoder = sglink_media::VideoEncoder::new(
    sglink_media::VideoEncoderConfig::from_resolved(&resolved),
)?;

// 每次收到反馈：
let decision = qos.observe(&sample, now_ms);
if encoder.apply_qos_target(decision.target)? {
    // 已重建：下一帧是 IDR，需要把关键帧/新参数集同步给对端（或让对端请求关键帧）。
}
```

> 重建后下一帧为 IDR；发送层需保证该帧完整送达（或按既有 NACK/关键帧请求逻辑处理）。

## 5. 媒体 ↔ WebRTC 联动（WP7g）

`tests/rtc_loopback.rs` 把编码器、QoS 与 `sglink-rtc` 串成一条真实（本机回环）链路；
`sglink-rtc` / `rtc` 只是 **dev-dependency**，库本身仍不依赖 WebRTC。

```text
VideoEncoder ──EncodedFrame(Annex-B)──▶ SampleTrack::write_sample
    (I420 test_pattern)                       │ H.264 RTP（STAP-A / FU-A）
                                              ▼
VideoDecoder ◀──Annex-B 访问单元── H264Packet.depacketize ◀── recv_track() / RTP 包
    (校验帧数/尺寸/亮度范围/MAE)              RtcPeer B（loopback + with_media）
```

### 5.1 回环集成测试（`tests/rtc_loopback.rs`）

- 两个 `RtcPeer` 用 `RtcConfig::loopback().with_media(true)`（本机 host 候选、不依赖
  STUN/TURN；`l2("host")` 需要真实 STUN 9585，故测试用 loopback 配置，与
  `sglink-rtc/tests/media.rs` 一致）；A `add_h264_track("video")`，offer/answer 后等
  双方 `PeerEvent::Connected`。
- 发端 `VideoEncoder::new(VideoEncoderConfig::new(320, 240, 30, 1_000_000)
  .with_skip_frames(false))` 编 8 帧 `YuvFrame::test_pattern`：首帧必须
  `EncodedFrameKind::Keyframe`（含 SPS/PPS/IDR），后续应出现 `Delta`；逐帧
  `SampleTrack::write_sample(&encoded.data, 33ms)`。
- **绑定时机**：协商后 track 才 bind，之前 `write_sample` 返回 `PeerError::Webrtc`
  （见 `sglink-rtc` README §2.4）；测试在截止时间内每 10ms 重试，不无限等待。
- 收端 `recv_track()` 拿到视频 `TrackRemote` 后，用
  `rtc::rtp::codec::h264::H264Packet`（dev-dep `rtc = "=0.21.5"`，与 sglink-rtc 的
  webrtc 版本锁步）反打包 RTP 负载，按 `RTP marker` 位聚成访问单元；覆盖
  STAP-A（SPS+PPS）、FU-A（大 IDR 分片）与单 NAL（P 帧）。
- `VideoDecoder` 逐帧解码，断言：帧数 = 发端帧数（8）、尺寸 320×240、I420 平面长度、
  亮度范围 > 32、相对原图亮度 MAE < 20、帧序号 0..=7 连续、解码出的增量帧数与发送一致。
- 整个用例有 20s 截止时间（本机通常 < 1s），失败时打印已收事件/帧数，便于 CI 复跑。

### 5.2 QoS → 编码器联动（`tests/qos_apply.rs`）

不经 RTP 的同步集成测试（`#[test]`）：

1. `VideoSettings::default().resolve()` → 1080p30 / 8.5 Mbps；`VideoEncoderConfig::from_resolved`
   建编码器，编首帧（关键帧）并解码校验；
2. `QosController::from_resolved(&resolved, QosConfig::default())` 喂 3 个
   `QosSample::congested()`（t=0/500/1000ms）→ 第 3 个 `QosAction::Downgrade`：
   1080p · 15 FPS · 4.2 Mbps；
3. `encoder.apply_qos_target(decision.target)` 返回 `Ok(true)`（重建）；`config()` 变为
   15 FPS / 4.2 Mbps；**下一帧必为关键帧**（带 SPS/PPS）、`frame_index` 继续递增、解码器
   可解（尺寸 1920×1080、亮度范围/MAE 校验）；同目标再次 apply 返回 `Ok(false)`；
4. 恢复：t=1500..3500ms 好样本保持，t=4500ms `QosAction::Upgrade` → 30 FPS / 6.3 Mbps →
   `apply_qos_target` 再次重建 → 下一帧关键帧、可解码。

> 为什么重建：`openh264 0.9.10` 没有公开的安全运行时 `SetOption`，`set_*` /
> `apply_qos_target` 通过重建编码器实现；重建丢弃旧参考帧，所以下一帧必须是 IDR
> （见 §4.2 限制 1）。发送层需保证该关键帧完整送达或触发关键帧请求。

### 5.3 限制

- 仅本机进程内回环（host 候选、真实 UDP/DTLS/SRTP），未验证真实 STUN/TURN、跨机、
  浏览器互通；
- 未做丢包/NACK/PLI/FEC、抖动缓冲、音画同步；RTP 分片由 webrtc-rs 完成，本 crate
  仍只输出 Annex-B（`rtc` / `sglink-rtc` 只是测试依赖）；
- QoS 联动用的是合成 `QosSample`，`sglink-rtc` 尚未暴露 RTT/丢包/接收估计/帧耗时
  统计，真实反馈回灌未接线；
- 测试中 `VideoDecoder` 直接消费重组后的完整访问单元（本机回环下无乱序/丢包）；
- 硬件编码、采集、渲染仍不在本 crate 范围。

## 6. 验证

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
cargo test -p sglink-media
cargo clippy -p sglink-media --all-targets -- -D warnings
cargo fmt -p sglink-media --check
```

单独跑联动测试：

```bash
cargo test -p sglink-media --test rtc_loopback -- --nocapture
cargo test -p sglink-media --test qos_apply -- --nocapture
```

当前结果：**45 个单元测试 + 2 个集成测试（`rtc_loopback` / `qos_apply`）+ 1 个文档测试
全部通过**；clippy `-D warnings` 干净。

测试覆盖摘要：

- **码率表**：8 档 × 5 标准帧率逐格与 `USER_GUIDE.md` 对照（预算+上限）；重点档位
  720p30 4/5、1080p30 8.5/10、1080p60 17/20、1440p60 34/40、4K60 50/64、4K144 77.5/99.1；
  非标准帧率（45/90/5 FPS）折算、0 FPS。
- **画质/偏好**：默认 1080p30 高清/画质优先；低/中/高缩放；100%/48%/60% 初始目标；
  平衡 60→初始 30 FPS 且保留 60 上限；极小配置不抬高地板；fps 钳制；LAN 高清
  10–100 钳制/步进/抬高目标与上限；分辨率枚举/相邻档/最近档；JSON roundtrip。
- **QoS**：平稳保持；3 连坏才降；好/中性样本清零连坏；画质优先 30→15→10→5→720p→540p；
  帧率优先只降分辨率；平衡 30→分辨率→帧率；地板（300k/5fps/320×180）与用户上限；
  3 秒好窗口恢复、2.999s 不升；中性样本清零好窗口；恢复顺序（画质先分辨率、平衡先像素）；
  接收估计驱动降档并封顶目标；RTT/ACK/丢包/帧耗时四种差信号；滞回带；LAN 高清降档
  比例与恢复；低画质上限；自定义滞回参数；NaN 忽略；JSON 部分覆盖。
- **编解码**：单帧 roundtrip（尺寸/平面长度/亮度 MAE < 20/Annex-B 的 SPS+PPS+IDR）；
  12 帧含 Delta 且逐帧可解；码率设置（720p 噪声 300k vs 4M，总字节数 >2×）；
  `force_keyframe` 下一帧 IDR；`set_bitrate` 重建且下一帧关键帧、帧序号单调；
  `set_resolution` 重建 + 解码器跟随新尺寸；`apply_qos_target` 只在变化时重建；
  `from_resolved` 取初始工作点；非法配置/帧被拒绝；Baseline/Main/High 三种 profile roundtrip。
- **媒体 ↔ RTC 联动**（`tests/rtc_loopback.rs`）：两个 `RtcPeer`（`loopback + with_media`）
  建连；`VideoEncoder` 编 8 帧 320×240 → `SampleTrack::write_sample` → H.264 RTP
  （STAP-A / FU-A）→ `recv_track` + `H264Packet` 反打包 → `VideoDecoder` 解 8 帧；
  首帧 IDR（SPS/PPS/IDR）、出现 Delta、尺寸/亮度范围/MAE/帧序号/增量帧数一致。
- **QoS → 编码器联动**（`tests/qos_apply.rs`）：默认 1080p30 配置；3 连坏样本 →
  Downgrade（1080p15/4.2M）→ `apply_qos_target` 重建 → 下一帧关键帧可解、序号单调、
  同目标不重复重建；3 秒好窗口 → Upgrade（1080p30/6.3M）→ 重建 → 下一帧关键帧可解。

## 7. 遗留 / 后续

- **接入真实采集/硬编**：`sglink-media` 目前只给策略 + OpenH264 软编；后续由
  `sglink-rtc` / 平台层接 DXGI/ScreenCaptureKit/MediaProjection 与硬编（v5 §5.1）。
- **运行时参数切换不重建**：等 openh264 提供安全 `SetOption` 接口（或改用硬编后天然支持）。
- **RTP 打包/关键帧请求/NACK/FEC**：在 `sglink-rtc` / 传输层；本 crate 只输出 Annex-B。
- **自定义分辨率**：目前 `Resolution` 为 CrossDesk 表内 8 档；`nearest_at_most` 可先映射。
- **QoS 与真实反馈的联调**：`sglink-rtc` 尚未暴露 RTT/丢包/接收估计/帧耗时采样，
  当前 QoS→编码器联动用合成 `QosSample`；真实弱网端到端未验证。
- **媒体联动仅本机回环**：`tests/rtc_loopback.rs` 走 `loopback()` host 候选与真实
  UDP/DTLS/SRTP，但未验证 STUN/TURN 真实链路、跨机、浏览器互通、丢包/NACK/PLI 恢复、
  抖动缓冲与音画同步；接收端反打包在测试里完成，尚未封装成库 API。
- **原生 4:2:0 色彩范围**：默认 VUI bt709；屏幕内容若走 RGB→YUV 全范围转换，需要
  在采集/转换层统一并考虑 `VuiConfig` 的 full_range 设置。
- 未改 `sglink-ui/src/video.rs`（保留其现有 openh264 封装），也未改根 `Cargo.toml`
  或其它 crate；本 crate 只新增 `openh264` 依赖（与 `sglink-ui` 同版本，已在
  `Cargo.lock`）和 dev-dependencies：`serde_json`、`sglink-rtc`（path）、
  `rtc = "=0.21.5"`（测试端 H.264 RTP 反打包）、`tokio`（测试 runtime）。
