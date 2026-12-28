<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# sglink-media

> SgLink 媒体质量与软件编解码 + 屏幕采集（WP7e / WP7g / WP7l）：**画质档位 / 码率阶梯 /
> QoS 自适应 / OpenH264 封装 / 媒体 ↔ WebRTC 联动 / xcap 屏幕采集 → I420**。
> 对应 [实施计划 v8 · §9 S2 WP7e](../../../docs/ai/计划-v8-实施计划.md)、
> [实施计划 v8 · §11 S3 WP7g](../../../docs/ai/计划-v8-实施计划.md)、
> [实施计划 v8 · §15 S5 WP7l](../../../docs/ai/计划-v8-实施计划.md)、
> [技术框架选型 v5 · §5 清晰/流畅/跟手](../../../docs/ai/技术框架选型-v5-全平台与音视频.md)、
> [调研 · CrossDesk vs mxpyrd 画质与框架对比](../../../docs/ai/调研-CrossDesk-vs-mxpyrd-画质与框架对比.md)。
> 许可：AGPL-3.0-or-later。OpenH264 为 BSD-2（通过 `openh264 0.9.10` 的 `source` 特性源码编译）；
> xcap 0.11 为 Apache-2.0。

本 crate 负责**媒体策略、软件编解码与屏幕采集**：画质模型 / QoS / OpenH264 封装，
以及 WP7l 新增的 xcap 屏幕采集（RGBA → I420，可直接喂 `VideoEncoder`）。仍不打包 RTP、
不做传输（后续由 `sglink-rtc` / 平台硬编接入）。纯逻辑部分（画质模型、QoS）无 I/O、
无时钟、可完全单测；编解码封装 `openh264`，转换/缩放测试用合成 RGBA 离线跑。

WP7g 起，crate 额外带有与 `sglink-rtc` 的联动集成测试（`sglink-rtc` 仅为
**dev-dependency**，库本身仍不依赖 WebRTC）：`VideoEncoder` → H.264 `SampleTrack`
→ 两个 `RtcPeer` 本机回环 → `VideoDecoder`，以及 QoS 降档/升档 → 编码器重建 →
下一帧关键帧。详见 §5。WP7l 新增屏幕采集（xcap 0.11），真实抓帧需要系统权限，
默认测试对权限/无桌面环境容错（详见 §6）。

## 1. 文件与能力

| 文件 | 内容 |
|---|---|
| `src/quality.rs` | `QualityPreset`、`Preference`、`Resolution`、`VideoSettings`、`ResolvedSettings`、`LanHd`、`bitrate_budget` / `bitrate_cap`、完整 CrossDesk 码率表 |
| `src/qos.rs` | `QosSample`、`QosConfig`、`QosBounds`、`QosTarget`、`QosAction`、`QosDecision`、`QosController`（纯逻辑滞回状态机） |
| `src/codec.rs` | `YuvFrame`、`VideoEncoderConfig`、`H264Profile`、`VideoEncoder`、`VideoDecoder`、`EncodedFrame` / `EncodedFrameKind` |
| `src/capture.rs` | `MonitorInfo`、`CaptureError`、`list_monitors`、`ScreenCapture`、`CapturedFrame`（RGBA→I420 BT.601、可选双线性缩放、`test_pattern`） |
| `src/error.rs` | `MediaError`（`Encode` / `Decode` / `InvalidFrame` / `InvalidConfig`） |
| `src/lib.rs` | 模块导出与 crate 文档示例 |
| `examples/capture_once.rs` | 真实枚举显示器并抓 1 帧，打印尺寸/耗时/结果，可选保存 P6 PPM（WP7l） |
| `examples/encode_bench.rs` | H.264 编码性能基准（封装路径 + OpenH264 原始 API 复杂度/用途/线程，WP7y；见 §4.3） |
| `tests/rtc_loopback.rs` | 媒体 ↔ WebRTC 回环集成测试（编码 → H.264 SampleTrack → RTP → 解码，WP7g） |
| `tests/qos_apply.rs` | QoS observe → `apply_qos_target` → 编码器重建/关键帧/解码（WP7g） |
| `tests/capture_smoke.rs` | 真实采集容错 smoke（成功断言尺寸/BT.601 范围；失败/无权限打印并跳过，WP7l） |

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
4. **软件编码**：运行时只支持 OpenH264 软件编码；硬件编码（NVENC/AMF/QSV/VideoToolbox/VAAPI/
   MediaCodec）与「采集 → 编码 → 发送」管线接线不在本 crate 范围（屏幕采集本身见 §6）。
   macOS VideoToolbox 硬编已做探测（见 §8 与 [调研-视频硬编.md](../../../docs/ai/调研-视频硬编.md)），未接入。
   OpenH264 最大 3840×2160（或 2160×3840）；
   `VideoEncoderConfig::validate` 会拒绝超限尺寸、奇数宽高、fps 0/`>240`、码率 0/`>1 Gbps`。
5. **Profile**：默认 High（压缩效率），可切 Main/Baseline（WebRTC 兼容性兜底）；
   三种 profile 的 roundtrip 均有测试。无 B 帧（OpenH264 低延迟）。
6. 测试中 OpenH264 会往 stderr 打自身告警（如 `skip_frames=false` 的码率告警），
   不影响测试结果；`cargo test` 默认捕获，失败时可见。

### 4.3 性能（WP7y，2026-12-26）

基准：`cargo run -p sglink-media --release --example encode_bench -- --frames 90 --warmup 20 --rounds 2`
（macOS 12，Intel Xeon E5645 ×2 / 24 逻辑核；详见 [docs/ai/调研-编码性能.md](../../../docs/ai/调研-编码性能.md)）。

| 场景（封装 `VideoEncoder::encode`，含校验 + `to_vec`；除注明 1M 外均 4 Mbps） | median ms/帧 | p95 ms | fps (=1000/median) | 跳过帧 / 180 |
|---|---:|---:|---:|---:|
| 1280×720 `test_pattern` @30（默认 High/skip=true/GOP0） | **8.76** | 15.93 | **114.1** | 0 |
| 1280×720 `test_pattern` 1 Mbps @30 | 8.70 | 13.42 | 114.9 | 0 |
| 640×360 `test_pattern` @30 | **1.88** | 3.29 | **531.8** | 0 |
| 1280×720 `noise_pattern` @30，skip=true（快速返回假象，`Skipped` 帧不计吞吐） | 0.75 | 1.58 | 1327 | 172 |
| 1280×720 `noise_pattern` @30，**skip=false** | **48.76** | 61.58 | **20.5** | 0（码率失控 ~168 Mbps） |
| 1280×720 `noise_pattern` **1 Mbps** @30，**skip=false** | 49.13 | 65.25 | 20.4 | 0（~159 Mbps） |

- **结论**：低熵画面 720p 编码 median 8.5–9.3 ms（~110–117 fps 能力，30 fps 一个周期只占 ~26%），640×360
  1.8–1.9 ms（~530 fps）。`4.3` 里列的 `noise_pattern` skip=false 两行是不同码率（1M/4M），不是重复。`HostSession` 远端 10–14 fps 是 macOS xcap 采集上限（见 §6.5 与
  [调研-采集吞吐.md](../../../docs/ai/调研-采集吞吐.md)），编码不是限速项。
- **跳帧注意**：`skip_frames=true` 时 OpenH264 在低码率/高熵内容下大量返回 `Skipped`（720p 180 帧只真编 ~4–12 帧），
  `encode` 的 0.5–0.9 ms 中位数是快速返回，不是吞吐；关掉 skip 才是真实编码成本（~49 ms，20 fps，且
  `RC_BITRATE_MODE` 下不控码）。极端内容下软件编码不够 30 fps。
- **参数**：`encode_bench` 的原始 API 组穷举 `ComplexityMode::{Low,Medium,High}` ×
  `UsageType::{ScreenContentRealTime,CameraVideoRealTime}` × `num_threads ∈ {1,0,2,3}`；
  screen 用途三种复杂度在 7.3/7.5/6.3 ms 间（无单调收益），多线程无收益（720p 单 slice 不并行），
  `CameraVideoRealTime` 略快但改变输出/码控结构；`*NonRealTime` 被 OpenH264 校验直接拒绝。
  **默认保持 `ScreenContentRealTime + ComplexityMode::Medium + num_threads(1)`，未新增 `complexity`/`usage` 字段。**
- **真实感运动内容**（临时补测，见调研 §3）：720p 4M@30 在 screen 模式下 `skip=true` 只编 24/150 帧（126 跳过，
  且 24 个全 I 帧），`skip=false` 时 150 个全 IDR、median 27.6 ms、输出 ~24–26 Mbps；`CameraVideoRealTime`
  能出 P 帧（117–120 个）且只跳 22–25 帧，但每帧真实编码 15.7–17.8 ms。高动态桌面下「每帧编码 + 控码」
  在 screen 模式下不能同时满足——后续可选 camera 用途或硬编（需画质评估）。
- **硬编选型（未接入；WP7z 已探测）**：macOS VideoToolbox 在**本机 Xeon E5645 上确认有 H.264 硬编**
  （`Apple H.264 (HW)`，720p 4M@30 实测 median 5.6–6.1 ms test_pattern / 8.4–8.6 ms noise，
  软编同机 7.0 / 48.4 ms；高熵内容 ~6× 提速且不跳帧）。但本轮未接入 `VideoEncoder`：① `videotoolbox 0.23`
  依赖的 `apple-cf 0.12` 需 Swift 工具链 ≥5.9（本机 CLT 5.7.2 构建失败）；② `apple-cf` 的 IOSurface
  写入只有裸指针（`unsafe_code="deny"` 下无法做 I420→NV12）；③ `CompressionSession::encode(&IOSurface)`
  内部包出的 CVPixelBuffer 无像素格式，VT 拒绝；④ 硬编输出 AVCC、本机全部帧为 IDR、noise 4M 目标输出
  ~75 Mbps 码控失控。探测示例 `examples/vt_probe.rs`（macOS dev-dependency，本机因 Swift 版本失败）与
  实测见 [调研-视频硬编.md](../../../docs/ai/调研-视频硬编.md)。（探测依赖由 `vt-probe` feature 门控，默认
  `cargo test`/`clippy` 不编译；`cargo run -p sglink-media --release --features vt-probe --example vt_probe`
  需 macOS Swift ≥5.9 工具链。）本机无 x264/ffmpeg，`x264 0.5.0` 不引入。
  详见[调研-编码性能](../../../docs/ai/调研-编码性能.md) §6。

### 4.4 与 QoS 的接入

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
- 硬件编码、渲染与音频采集（麦克风/系统声音）仍不在本 crate 范围；屏幕采集见 §6。

## 6. 屏幕采集（`capture`，WP7l）

xcap 0.11（Apache-2.0）提供跨平台显示器枚举与单帧抓取；本 crate 把结果统一为
`CapturedFrame`（紧凑 RGBA），再转成 `YuvFrame`（I420，BT.601 limited range），
可直接交给 `VideoEncoder::encode`。

### 6.1 API

```rust
use sglink_media::capture::{CapturedFrame, ScreenCapture, list_monitors};

// 1. 枚举显示器（顺序即 ScreenCapture 的下标；macOS 枚举本身不需要录屏权限）
let monitors = list_monitors()?;
for (index, m) in monitors.iter().enumerate() {
    println!(
        "[{index}] id={} name={:?} {}x{} x={:?} y={:?} scale={:?} primary={:?}",
        m.id, m.name, m.width, m.height, m.x, m.y, m.scale_factor, m.is_primary
    );
}
assert!(monitors[0].width > 0);

// 2. 抓一帧 RGBA（下标 0 起；不是 MonitorInfo::id）
let frame = ScreenCapture::new(0).capture()?; // CapturedFrame { width, height, rgba }
let yuv = frame.to_yuv420();                  // YuvFrame（I420，奇数尺寸补成偶数）

// 3. 可选：抓帧后缩放到目标分辨率（宽高必须为正偶数；RGBA 双线性）
let capture = ScreenCapture::new(0).with_target_size(1280, 720)?;
let frame = capture.capture()?;               // 1280×720 RGBA
let yuv = frame.to_yuv420();
// 或一步到位（再抓一帧并转 I420）：let yuv = capture.capture_yuv()?;
```

- **`MonitorInfo`**：`id: usize`、`name: String`、`width: u32`、`height: u32` 为必需字段；
  可选字段 `x: Option<i32>`、`y: Option<i32>`、`scale_factor: Option<f32>`、
  `rotation: Option<f32>`、`is_primary: Option<bool>`、`is_builtin: Option<bool>`。
  可选元数据取不到时为 `None`，不会让整个 `list_monitors()` 失败；`id/name/width/height`
  取不到才返回 `CaptureError::Xcap`。
- **名称**：用 `Monitor::name()`（macOS 形如 `Display #<model>`，Linux 为输出名）。
  **没有**调用 xcap 的 `friendly_name()`：其 macOS 实现会在任意线程调用 AppKit
  `NSScreen`（xcap 内部 `MainThreadMarker::new_unchecked`），而 `list_monitors()` 可能
  在任意线程被调用（如 `cargo test` 的测试线程）。
- **尺寸语义**：`MonitorInfo::width/height` 是 xcap 报告的显示器尺寸（macOS / 部分
  Linux 为逻辑单位，`scale_factor` 可换算）；**实际抓帧像素尺寸以
  `CapturedFrame::width/height` 为准**（macOS 高分屏可能不同）。本机实测 2560×1440、
  scale=1.0，元数据与抓帧尺寸一致。
- **下标与热插拔**：`ScreenCapture::new(index)` 是枚举下标；每次 `capture()` 都重新
  `Monitor::all()`，显示器变动后下标可能变化。下标越界返回
  `CaptureError::MonitorNotFound { index, available }`。
- **缩放**：`ScreenCapture::with_target_size(w, h)` / `CapturedFrame::resized(w, h)` 对
  RGBA 四通道做双线性插值（中心对齐、边缘 clamp、非预乘 alpha）；目标宽高必须为正偶数
  （I420 约束），`0`/奇数返回 `CaptureError::InvalidTargetSize`；同尺寸不重采样。
- **构造与校验**：`CapturedFrame::from_rgba(w, h, rgba)` 校验 `rgba.len() == w×h×4`
  （防溢出）；`test_pattern(w, h)` 生成合成渐变（R←x、G←y、B=128、A=255），用于无录屏
  权限时联调编码/渲染——**不会**用它冒充真实采集。
- **错误**：`CaptureError::{Xcap(#[from] XCapError), MonitorNotFound { index, available },
  InvalidFrame(String), InvalidTargetSize { width, height }}`；xcap 错误原样透传
  （保留 `source()`），`hint()` 对 `Xcap` 给出 macOS 录屏权限 / Wayland portal 提示。
- `capture()` 返回 `Result<CapturedFrame, CaptureError>`；`to_yuv420()` 是**不会失败**的
  纯转换（不合法的 `CapturedFrame` 只能由绕过 `from_rgba` 的结构体字面量产生，此时
  `to_yuv420()` 会 panic 并说明原因；`capture()`/`from_rgba()`/`test_pattern()` 不会）。

### 6.2 RGBA → I420（BT.601 limited range）

采用 ITU-R BT.601 **limited / TV range** 的整数实现（与编码器默认 `VuiConfig::bt709()`
的 `video_full_range_flag=false` 在**范围**上一致；注意矩阵是 BT.601，不是 BT.709）：

```text
Y = 16  + ( 66·R + 129·G +  25·B + 128) >> 8     ∈ [16, 235]
U = 128 + (-38·R -  74·G + 112·B + 128) >> 8     ∈ [16, 240]
V = 128 + (112·R -  94·G -  18·B + 128) >> 8     ∈ [16, 240]
```

- Y 逐像素计算（alpha 忽略，不做预乘/合成）；U/V 每 **2×2 像素块**先对 R/G/B 做
  四舍五入平均 `(sum + 2) / 4`，再套公式（盒式色度下采样）。
- 宽高为奇数时向**右/向下复制最后一行/列**补 1 像素后按偶数尺寸输出
  `(w + w%2, h + h%2)`（`YuvFrame` 要求正偶数；不丢像素、不裁剪）；`CapturedFrame`
  保留原始尺寸。1×1 → 2×2 也成立。即使宽高为偶数，也不裁剪/填充。
- **快速路径（WP7t，2026-12-25）**：偶数宽高走 `yuv420_even`（`as_chunks` 定长 2 像素、
  `u16`/`i16` 定点、无逐像素 `min`/clamp，LLVM 自动向量化）；奇数宽高仍走补边通用路径
  `yuv420_odd`。数值与旧实现**逐字节一致**（单测 `reference_to_yuv420` 全 RGB 立方对照）。
  `resized` 改为 Q8 定点双线性（误差 ≤1，仍非 nearest）。
- **未做** dithering、sRGB/BT.709 矩阵转换、full-range、alpha 合成；后续接硬编/浏览器
  需要统一色彩矩阵与范围（见 §8 遗留）。

### 6.3 平台与权限（xcap 0.11）

| 平台 | xcap 后端 | 授权/限制 |
|---|---|---|
| macOS | CoreGraphics `CGWindowListCreateImage`（`all()` 走 `CGGetActiveDisplayList`） | **需要「屏幕录制」权限**。路径：系统设置 → 隐私与安全性 → 录屏 → 为运行本程序的终端/IDE/打包 app 打开开关，然后**重启**该程序（TCC 权限通常要求重启进程生效）。未授权时 xcap 常见报错 `Failed to copy data`；也可能返回黑屏/仅壁纸图。 |
| Windows | DXGI Desktop Duplication（可选 `wgc` 特性走 Windows.Graphics.Capture） | 一般无需额外授权；锁屏、独占全屏、UAC 安全桌面下可能失败/黑屏。 |
| Linux X11 | XRandR 枚举 + XGetImage/XShm | 需要 `DISPLAY`；无图形会话时 `list_monitors()` 返回 `CaptureError::Xcap`。 |
| Linux Wayland | PipeWire portal / 合成器原生截屏 | 首次采集可能弹屏幕共享授权（portal）；拒绝授权/合成器不支持时返回错误。 |

- **错误透传**：xcap 的错误文本不稳定，本 crate 不解析权限状态、也不重试；调用方把
  `CaptureError` 当作「采集不可用」处理（日志、权限提示 `err.hint()`、回退测试图案/暂停采集）。
- **黑屏不等于成功**：未授权时 xcap 也可能返回尺寸合法的黑屏/仅壁纸图；本模块无法可靠
  区分「空桌面」与「未授权黑屏」。`tests/capture_smoke.rs` 的尺寸断言只验证后端返回了
  合法帧，**不构成权限正常/画面正确的证明**；需人工看示例输出或 PPM。
- **本机实测**（2026-12-25，macOS，1 台 2560×1440 显示器，该终端已授权屏幕录制）：

```text
[1/3] list_monitors: 1 个显示器，耗时 31.86 ms
  [0] id=1127232354 name="Display #49675" size=2560x1440 x=Some(0) y=Some(0) scale=Some(1.0) rotation=Some(0.0) primary=Some(true) builtin=Some(false)
[2/3] capture 成功: 2560x1440，RGBA 14.06 MiB，耗时 525.91 ms
[3/3] I420: 2560x1440，Y 3686400 字节 / U 921600 字节 / V 921600 字节，耗时 790.83 ms
已保存 PPM: target/capture_once.ppm（11059217 字节，RGB24）
结果: 成功
```

  PPM 抽样 920 像素全部非黑，R/G/B 范围 16–138 / 4–77 / 31–185（非纯色、非全黑），
  确认是真实桌面内容而非空帧。**未验证**「权限被拒绝」时 macOS 的实际报错文本
  （本机已授权）；该路径由 `CaptureError::Xcap` 原样透传 + `hint()` + 文档覆盖。

### 6.4 示例 `capture_once` 与容错 smoke

```bash
# 真实枚举 + 抓 1 帧；可选缩放/存 P6 PPM（RGB24，不引图片编码库）
cargo run -p sglink-media --example capture_once
cargo run -p sglink-media --example capture_once -- --monitor 0 --target 1280x720 --ppm /tmp/frame.ppm
```

示例打印三段：① 显示器列表（id/name/size/x/y/scale/rotation/primary/builtin，枚举耗时）；
② `capture()` 成功/失败（尺寸、RGBA MiB、耗时；失败打印错误 + hint）；③ I420 平面字节数
与转换耗时。失败时以**非零退出码**结束，绝不伪造成功。`--help` 查看参数；`--ppm PATH`
手写 PPM 头 `P6\n<w> <h>\n255\n` + RGB24 数据。

`tests/capture_smoke.rs`（4 个真实调用测试）：

- 成功：断言 `width > 0`、RGBA 长度、I420 偶数尺寸/平面长度/BT.601 范围；`with_target_size
  (320, 180)` 后实际抓帧为 320×180 且 `capture_yuv` 尺寸正确；越界下标返回
  `MonitorNotFound { index, available }`。
- 失败（无权限/无显示器/无图形会话）：打印 `[capture_smoke 容错跳过] 原因` 后**通过**，
  不让默认 `cargo test` 因环境变红。
- 环境开关：`SGLINK_CAPTURE_REQUIRE=1` 把不可用改为失败（在有权限机器上严格验收）；
  `SGLINK_CAPTURE_SKIP=1` 完全不调用真实 xcap（无头/Wayland 可能弹 portal 的 CI）。
- 默认 `cargo test` 会真的尝试抓 1 帧（本机已授权时 ~2s）；若终端未授权，macOS TCC 可能
  弹一次授权提示，测试本身仍容错通过。不想触发时加 `SGLINK_CAPTURE_SKIP=1`。
- 本机在 `SGLINK_CAPTURE_REQUIRE=1` 下 4 个 smoke 全部真实通过（capture 2560×1440
  约 560 ms；320×180 缩放约 589 ms；越界下标 2 / available=1 返回 `MonitorNotFound`）。


### 6.5 性能（WP7t，2026-12-25）

基准：`cargo run -p sglink-media --release --example capture_bench -- --frames 12 --warmup 2`
（macOS，2560×1440 显示器；详见 [docs/ai/调研-采集性能.md](../../../docs/ai/调研-采集性能.md)）。

| 场景 | median ms/帧 | fps |
|---|---:|---:|
| `to_yuv420` 2560×1440（合成） | **12.78** | 78.2 |
| `to_yuv420` 1280×720（合成） | 3.15 | 317.8 |
| `resized` 2560×1440→1280×720 | 19.24 | 52.0 |
| xcap `capture` 2560×1440 | **73.70** | 13.6 |
| xcap `capture_yuv` target 1280×720 | **96.98** | **10.3** |

- 之前（S5/debug 记录）：`to_yuv420` 2560×1440 786 ms、capture 524 ms；S7 UI 1280×720 约 1–3 fps。
- 优化后 **采集（xcap 73.7 ms）成为瓶颈**；转换已不是。
- 口径：旧数字是 debug 构建、新数字是 release 构建（含 profile 与算法优化，不能逐项归因）。
- 未做：ScreenCaptureKit 连续流/异步、`spawn_blocking`、硬编、Windows/Linux 实测（见调研 §4）。

## 7. 验证

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
cargo test -p sglink-media
cargo clippy -p sglink-media --all-targets -- -D warnings
cargo fmt -p sglink-media --check
```

单独跑联动/采集测试：

```bash
cargo test -p sglink-media --test rtc_loopback -- --nocapture
cargo test -p sglink-media --test qos_apply -- --nocapture
cargo test -p sglink-media --test capture_smoke -- --nocapture
cargo run -p sglink-media --example capture_once -- --ppm target/capture_once.ppm

# 有录屏权限/真实显示器时，严格要求采集成功（失败即红）：
SGLINK_CAPTURE_REQUIRE=1 cargo test -p sglink-media --test capture_smoke -- --nocapture
# 无头/无权限环境完全跳过真实采集（默认是容错跳过，不会红）：
SGLINK_CAPTURE_SKIP=1 cargo test -p sglink-media
```

当前结果：**58 个单元测试 + 6 个集成测试（`capture_smoke` 4 / `rtc_loopback` 1 /
`qos_apply` 1）+ 3 个文档测试全部通过**；clippy `-D warnings` 干净。
（58 = 原有 45 + `capture` 13 个合成 RGBA 单测；4 个 smoke 在本机已授权桌面真实通过，
也已在 `SGLINK_CAPTURE_REQUIRE=1` 下验证。另有 `examples/capture_once.rs` 内 3 个示例
单测（参数解析 / PPM 写出），用 `cargo test -p sglink-media --examples` 运行，同样通过。）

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
- **屏幕采集转换**（`src/capture.rs` 13 个单测，纯合成 RGBA、不调用 xcap）：纯色 BT.601
  limited range 精确值（黑 16/128/128、白 235/128/128、红 82/90/240、绿 144/54/34、
  蓝 41/240/110）；64×48 渐变对照浮点参考（Y/U/V ≤1 误差）+ 逆变换 roundtrip MAE<5、
  最大误差≤24；2×2 色度平均/互不影响；奇数 3×3、5×4、4×5、1×1 补边复制与偶数不变；
  伪随机 + 全灰阶 limited-range 范围；双线性缩放（纯色/四角/中心权重/alpha/同尺寸/
  非法目标）；`test_pattern` 确定性；`CapturedFrame` 校验；`CaptureError` 透传/hint。
- **真实采集 smoke**（`tests/capture_smoke.rs` 4 个，默认容错）：`list_monitors` 元数据；
  `capture` 2560×1440 + `to_yuv420`；`with_target_size(320,180)` + `capture_yuv`；越界
  下标 `MonitorNotFound`。本机 `SGLINK_CAPTURE_REQUIRE=1` 下 4/4 真实通过。

## 8. 遗留 / 后续

- **采集 → 编码 → 发送管线**：WP7l 已提供 xcap 0.11 单帧采集（DXGI/ScreenCaptureKit/
  X11/Wayland）与 RGBA→I420；但尚未接进 `sglink-stream`/`sglink-rtc` 的发送环（帧率节拍、
  连续采集/VideoRecorder、光标、多显示器选择、编码器联动）。平台硬编（NVENC/AMF/QSV/
  VideoToolbox/VAAPI/MediaCodec）仍不在本 crate 范围（v5 §5.1）。
- **采集只做单帧、不做增量/视频录制**：`capture_image()` 每次完整抓帧（本机 2560×1440
  约 0.53s，转换约 0.79s，仅用于功能/转换验证，**不是实时帧率**）；实时路径后续应评估
  xcap `video_recorder`/平台原生流与增量编码。macOS 未授权/黑屏的自动检测也未实现。
- **运行时参数切换不重建**：等 openh264 提供安全 `SetOption` 接口（或改用硬编后天然支持）。
- **编码性能与硬编（WP7y）**：[调研-编码性能.md](../../../docs/ai/调研-编码性能.md) 给出 OpenH264 720p/360p 的
  median/p95/跳过帧数据与复杂度/用途穷举结论（默认参数不改）。遗留：高动态桌面 screen 模式大量跳帧/全 I 帧
  （可选评估 `CameraVideoRealTime` 或每 2–3 帧编码的节奏）；macOS VideoToolbox（`videotoolbox 0.23`）只做
  选型、未接 `VideoEncoder`；x264 本机未装不引入。
- **macOS VideoToolbox 硬编（WP7z）**：[调研-视频硬编.md](../../../docs/ai/调研-视频硬编.md) 已实测本机硬编可用且
  高熵场景快 ~6×；未接入运行时 backend（Swift 5.9 构建门槛、`unsafe_code` 门禁、`encode` 封装缺陷、
  每帧 IDR/码率失控），需另开 WP 并先解决工具链/上游问题。
- **RTP 打包/关键帧请求/NACK/FEC**：在 `sglink-rtc` / 传输层；本 crate 只输出 Annex-B。
- **自定义分辨率**：目前 `Resolution` 为 CrossDesk 表内 8 档；`nearest_at_most` 可先映射。
- **QoS 与真实反馈的联调**：`sglink-rtc` 尚未暴露 RTT/丢包/接收估计/帧耗时采样，
  当前 QoS→编码器联动用合成 `QosSample`；真实弱网端到端未验证。
- **媒体联动仅本机回环**：`tests/rtc_loopback.rs` 走 `loopback()` host 候选与真实
  UDP/DTLS/SRTP，但未验证 STUN/TURN 真实链路、跨机、浏览器互通、丢包/NACK/PLI 恢复、
  抖动缓冲与音画同步；接收端反打包在测试里完成，尚未封装成库 API。
- **色彩矩阵/范围统一**：`capture::to_yuv420` 用 **BT.601 limited range**（Y 16–235、
  U/V 16–240），编码器 VUI 是 `bt709` + `video_full_range_flag=false`：范围一致但矩阵
  是 601；Windows DXGI 抓帧通常是 RGB/sRGB，macOS 还有 Display P3 的可能。接硬编/
  浏览器前需统一为 BT.709（或按内容转换）并决定 limited/full range；当前没有做色域转换。
- **权限拒绝路径实测**：本机终端已授权，所以「拒绝屏幕录制 → xcap 报错/黑屏」只按 xcap
  源码与文档处理并透传，**未在本机实测**；`CaptureError::hint()` 已给出授权路径。
- 未改 `sglink-ui/src/video.rs`（保留其现有 openh264 封装），也未改根 `Cargo.toml`
  或其它 crate；本 crate 依赖：`openh264`（与 `sglink-ui` 同版本）、**`xcap = "0.11"`**
  （WP7l，新增；带入 `image 0.25.10` 等传递依赖，`Cargo.lock` 随依赖更新），
  dev-dependencies：`serde_json`、`sglink-rtc`（path）、`rtc = "=0.21.5"`（测试端
  H.264 RTP 反打包）、`tokio`（测试 runtime）。
