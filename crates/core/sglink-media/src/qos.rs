// SPDX-License-Identifier: AGPL-3.0-or-later
//! QoS 自适应：基于 RTT / ACK 时延 / 丢包 / 可选接收估计 / 帧时间，输出码率、帧率、
//! 分辨率档位的调整建议。
//!
//! # 算法（SgLink 约定）
//!
//! 这是一个**纯逻辑**的、按样本驱动的状态机，不读写时钟、不依赖网络栈：
//! 调用方把平滑后的指标连同单调时间戳 `now_ms` 交给 [`QosController::observe`]。
//!
//! 1. **样本分类**（阈值默认值见 [`QosConfig::default`]）：
//!    - **差（Bad）**：`rtt ≥ 150ms` 或 `ack_latency ≥ 150ms`（参考 mxpyrd：ACK 时延
//!      超过 150ms 判拥塞）或 `loss ≥ 5%` 或 `frame_time ≥ 50ms` 或
//!      `receiver_estimate < target_bitrate × 0.9`。
//!    - **好（Good）**：`rtt ≤ 100ms`、`ack_latency ≤ 80ms`、`loss ≤ 1%`、
//!      `frame_time ≤ 25ms`，且（若有接收估计）`estimate ≥ target_bitrate × 1.2`。
//!    - 其余为**中性（Neutral）**：好/差阈值之间是滞回带，不做调整。
//! 2. **降档（滞回）**：连续 `downgrade_consecutive = 3` 个差样本才降一档；
//!    任何好/中性样本都会清零连坏计数。两次调整之间至少间隔 `cooldown_ms = 1000ms`。
//! 3. **升档（滞回）**：连续好样本持续 `upgrade_hold_ms = 3000ms`（从第一个好样本起算）
//!    才升一档；任何差/中性样本都会清零好样本计时。每次升档后重新计时。
//! 4. **降档动作**：码率 `× 0.7`，并按下述偏好改变结构；目标码率同时被
//!    "当前档位的预算比例目标"（见下）和接收估计 `× 0.9` 压低，最低
//!    [`QosBounds::min_bitrate_bps`]（默认 300 kbps）。
//!    - 画质优先：先降帧率（144→120→60→30→15→10→5），到 5 FPS 后再逐级降分辨率。
//!    - 帧率优先：只逐级降分辨率，尽量不动帧率。
//!    - 平衡：帧率高于 30 时先压到 30，再逐级降分辨率，最后把帧率降到 5。
//! 5. **升档动作**：码率 `× 1.5`，先恢复分辨率、再恢复帧率（所有偏好一致；
//!    平衡偏好因此是"先恢复像素，再用富余带宽提高帧率"），并封顶于用户上限：
//!    `max_bitrate_bps` / `max_fps` / `max_resolution`。接收估计存在时再封顶于
//!    `estimate × 0.9`。升档不会降低当前目标码率。
//! 6. **预算比例目标**：以初始解析结果为参考，按码率表比例换算当前档位的目标：
//!    `reference_target × budget(当前 res, fps) / budget(参考 res, fps)`。
//!    这样默认 1080p30 画质优先在 15 FPS 时目标为 4.2 Mbps（表内 15 FPS 预算）；LAN 高清（50 Mbps）
//!    降档后按同一比例收缩，恢复时又能回到 50 Mbps。
//! 7. **边界**：永远不高于用户上限，永远不低于 `min_bitrate_bps` / `min_fps` /
//!    `min_resolution`；到达地板后再收到差样本只返回 [`QosAction::Hold`]。
//!
//! # 限制
//!
//! - 不实现 GCC/TWCC，也没有 FEC/NACK/关键帧请求——这些属于传输层；
//! - 时延阈值是绝对阈值（非 mxpyrd 式的基线差值）；若调用方做基线归一化，可直接传
//!   归一化后的 ACK 时延；
//! - 不直接改编码器：调用方拿 [`QosDecision::target`] 去 `reconfigure` 编码器即可。

use serde::{Deserialize, Serialize};

use crate::quality::{
    BALANCED_START_FPS, Preference, Resolution, ResolvedSettings, bitrate_budget,
};

/// 帧率阶梯（升序）。降档/恢复都在这些标准档位间移动，避免出现 7.3 FPS 之类的值。
const FPS_RUNGS: [u32; 7] = [5, 10, 15, 30, 60, 120, 144];

/// 一次 QoS 样本（均为调用方平滑后的值）。
///
/// 时间戳不在这里：由 [`QosController::observe`] 的 `now_ms` 参数传入，便于测试与复用。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QosSample {
    /// 平滑后的往返时延 RTT（ms）。
    pub rtt_ms: f32,
    /// 平滑后的 ACK 时延（发送 → 收到 ACK，ms）。没有 ACK 采样时可填与 RTT 相同。
    pub ack_latency_ms: f32,
    /// 丢包率 `0.0..=1.0`。
    pub loss_rate: f32,
    /// 可选的接收端可用带宽估计（bps），例如接收端反馈的 estimate。
    pub receiver_estimate_bps: Option<u64>,
    /// 可选的单帧编码+发送耗时（ms）。
    pub frame_time_ms: Option<f32>,
}

impl Default for QosSample {
    fn default() -> Self {
        Self::healthy()
    }
}

impl QosSample {
    /// 构造样本：`rtt_ms, ack_latency_ms, loss_rate`。
    #[must_use]
    pub const fn new(rtt_ms: f32, ack_latency_ms: f32, loss_rate: f32) -> Self {
        Self {
            rtt_ms,
            ack_latency_ms,
            loss_rate,
            receiver_estimate_bps: None,
            frame_time_ms: None,
        }
    }

    /// 健康样本：RTT 20ms、ACK 20ms、0 丢包（LAN 常见值）。
    #[must_use]
    pub const fn healthy() -> Self {
        Self::new(20.0, 20.0, 0.0)
    }

    /// 拥塞样本：RTT 250ms、ACK 250ms、10% 丢包。
    #[must_use]
    pub const fn congested() -> Self {
        Self::new(250.0, 250.0, 0.10)
    }

    /// 设置 RTT。
    #[must_use]
    pub const fn with_rtt_ms(mut self, rtt_ms: f32) -> Self {
        self.rtt_ms = rtt_ms;
        self
    }

    /// 设置 ACK 时延。
    #[must_use]
    pub const fn with_ack_latency_ms(mut self, ack_latency_ms: f32) -> Self {
        self.ack_latency_ms = ack_latency_ms;
        self
    }

    /// 设置丢包率。
    #[must_use]
    pub const fn with_loss_rate(mut self, loss_rate: f32) -> Self {
        self.loss_rate = loss_rate;
        self
    }

    /// 设置接收端可用带宽估计（bps）。
    #[must_use]
    pub const fn with_receiver_estimate_bps(mut self, bps: u64) -> Self {
        self.receiver_estimate_bps = Some(bps);
        self
    }

    /// 设置单帧编码+发送耗时（ms）。
    #[must_use]
    pub const fn with_frame_time_ms(mut self, ms: f32) -> Self {
        self.frame_time_ms = Some(ms);
        self
    }
}

/// QoS 阈值与滞回参数（可整体替换或按字段覆盖）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct QosConfig {
    /// 连续多少个差样本才降一档。
    pub downgrade_consecutive: u32,
    /// 连续好样本持续多少毫秒才升一档。
    pub upgrade_hold_ms: u64,
    /// 两次调整之间的最小间隔（毫秒）。
    pub cooldown_ms: u64,
    /// 判差的 RTT 阈值（ms）。
    pub high_rtt_ms: f32,
    /// 判好的 RTT 阈值（ms）。
    pub low_rtt_ms: f32,
    /// 判差的 ACK 时延阈值（ms）。
    pub high_ack_latency_ms: f32,
    /// 判好的 ACK 时延阈值（ms）。
    pub low_ack_latency_ms: f32,
    /// 判差的丢包率阈值。
    pub high_loss_rate: f32,
    /// 判好的丢包率阈值。
    pub low_loss_rate: f32,
    /// 判差的单帧耗时阈值（ms）。
    pub high_frame_time_ms: f32,
    /// 判好的单帧耗时阈值（ms）。
    pub low_frame_time_ms: f32,
    /// 接收估计低于 `target × 该比例` 判差。
    pub estimate_down_ratio: f32,
    /// 接收估计高于 `target × 该比例` 才允许升档。
    pub upgrade_headroom: f32,
    /// 接收估计作为硬上限时的安全系数（`target ≤ estimate × 该值`）。
    pub estimate_safety: f32,
    /// 降档时目标码率的乘数。
    pub bitrate_down_factor: f32,
    /// 升档时目标码率的乘数。
    pub bitrate_up_factor: f32,
}

impl Default for QosConfig {
    fn default() -> Self {
        Self {
            downgrade_consecutive: 3,
            upgrade_hold_ms: 3_000,
            cooldown_ms: 1_000,
            high_rtt_ms: 150.0,
            low_rtt_ms: 100.0,
            high_ack_latency_ms: 150.0,
            low_ack_latency_ms: 80.0,
            high_loss_rate: 0.05,
            low_loss_rate: 0.01,
            high_frame_time_ms: 50.0,
            low_frame_time_ms: 25.0,
            estimate_down_ratio: 0.9,
            upgrade_headroom: 1.2,
            estimate_safety: 0.9,
            bitrate_down_factor: 0.7,
            bitrate_up_factor: 1.5,
        }
    }
}

impl QosConfig {
    /// 默认配置（与 [`QosConfig::default`] 相同）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// QoS 的边界：用户上限 + 自适应下限 + 初始参考点。
///
/// 通常用 [`QosBounds::from_resolved`] 从 [`ResolvedSettings`] 构造；手工构造时
/// [`QosController::new`] 会把明显矛盾的边界规范化（如 `min > max`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QosBounds {
    /// 码率上限（用户选择 / LAN 高清）。
    pub max_bitrate_bps: u64,
    /// 码率下限（默认 300 kbps 与初始目标取小）。
    pub min_bitrate_bps: u64,
    /// 帧率上限（用户请求）。
    pub max_fps: u32,
    /// 帧率下限（默认 5 FPS 与初始帧率取小）。
    pub min_fps: u32,
    /// 分辨率上限（用户选择）。
    pub max_resolution: Resolution,
    /// 分辨率下限（默认 320×180）。
    pub min_resolution: Resolution,
    /// 画面偏好（决定降档顺序）。
    pub preference: Preference,
    /// 初始目标码率，作为预算比例换算的参考。
    pub reference_bitrate_bps: u64,
    /// 初始帧率。
    pub reference_fps: u32,
    /// 初始分辨率。
    pub reference_resolution: Resolution,
}

impl QosBounds {
    /// 从 [`ResolvedSettings`] 构造边界：用户选择即上限，初始解析结果即参考点。
    #[must_use]
    pub fn from_resolved(resolved: &ResolvedSettings) -> Self {
        Self {
            max_bitrate_bps: resolved.max_bitrate_bps,
            min_bitrate_bps: resolved.min_bitrate_bps,
            max_fps: resolved.max_fps,
            min_fps: resolved.min_fps,
            max_resolution: resolved.resolution,
            min_resolution: Resolution::MIN,
            preference: resolved.preference,
            reference_bitrate_bps: resolved.target_bitrate_bps,
            reference_fps: resolved.fps,
            reference_resolution: resolved.resolution,
        }
    }
}

/// QoS 当前建议目标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QosTarget {
    /// 建议分辨率。
    pub resolution: Resolution,
    /// 建议帧率。
    pub fps: u32,
    /// 建议目标码率（bps）。
    pub target_bitrate_bps: u64,
}

/// 一次 [`QosController::observe`] 的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QosAction {
    /// 保持当前目标。
    Hold,
    /// 降一档（码率/帧率/分辨率按偏好变化）。
    Downgrade,
    /// 升一档（码率/帧率/分辨率按偏好恢复）。
    Upgrade,
}

/// 一次样本后的建议：目标 + 动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QosDecision {
    /// 调整后的当前建议目标（未调整时等于旧目标）。
    pub target: QosTarget,
    /// 本次样本触发的动作。
    pub action: QosAction,
}

impl QosDecision {
    fn hold(target: QosTarget) -> Self {
        Self {
            target,
            action: QosAction::Hold,
        }
    }
}

/// 样本分类（内部）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleClass {
    Bad,
    Neutral,
    Good,
}

/// QoS 自适应控制器（纯逻辑、无时钟/无 I/O）。
///
/// 用法：`let mut ctl = QosController::from_resolved(&settings.resolve(), QosConfig::default());`
/// 然后每次收到反馈调用 `observe(&sample, now_ms)`，按返回的 `target` 调整编码器。
#[derive(Debug, Clone)]
pub struct QosController {
    bounds: QosBounds,
    config: QosConfig,
    current: QosTarget,
    bad_streak: u32,
    good_since_ms: Option<u64>,
    last_step_ms: Option<u64>,
}

impl QosController {
    /// 用显式边界与配置构造；矛盾的边界会被规范化到自洽范围。
    #[must_use]
    pub fn new(bounds: QosBounds, config: QosConfig) -> Self {
        let max_bitrate_bps = bounds.max_bitrate_bps.max(bounds.min_bitrate_bps).max(1);
        let min_bitrate_bps = bounds.min_bitrate_bps.min(max_bitrate_bps);
        let max_fps = bounds.max_fps.max(1);
        let min_fps = bounds.min_fps.min(max_fps).max(1);
        let max_resolution = bounds.max_resolution.max(bounds.min_resolution);
        let min_resolution = bounds.min_resolution.min(max_resolution);
        let reference_fps = bounds.reference_fps.clamp(min_fps, max_fps);
        let reference_bitrate_bps = bounds
            .reference_bitrate_bps
            .clamp(min_bitrate_bps, max_bitrate_bps);
        let reference_resolution = bounds
            .reference_resolution
            .clamp(min_resolution, max_resolution);

        let bounds = QosBounds {
            max_bitrate_bps,
            min_bitrate_bps,
            max_fps,
            min_fps,
            max_resolution,
            min_resolution,
            preference: bounds.preference,
            reference_bitrate_bps,
            reference_fps,
            reference_resolution,
        };
        let current = QosTarget {
            resolution: reference_resolution,
            fps: reference_fps,
            target_bitrate_bps: reference_bitrate_bps,
        };

        Self {
            bounds,
            config,
            current,
            bad_streak: 0,
            good_since_ms: None,
            last_step_ms: None,
        }
    }

    /// 从解析后的画面设置构造（最常用）。
    #[must_use]
    pub fn from_resolved(resolved: &ResolvedSettings, config: QosConfig) -> Self {
        Self::new(QosBounds::from_resolved(resolved), config)
    }

    /// 当前边界。
    #[must_use]
    pub const fn bounds(&self) -> &QosBounds {
        &self.bounds
    }

    /// 当前配置。
    #[must_use]
    pub const fn config(&self) -> &QosConfig {
        &self.config
    }

    /// 当前建议目标（最近一次 `observe` 的结果；初始为解析出的工作点）。
    #[must_use]
    pub const fn target(&self) -> QosTarget {
        self.current
    }

    /// 当前连续差样本计数（调试/测试用）。
    #[must_use]
    pub const fn bad_streak(&self) -> u32 {
        self.bad_streak
    }

    /// 是否已经到达自适应地板：码率已到下限，且当前偏好下结构无法再降。
    ///
    /// 对画质优先/平衡即最低码率 + 最低帧率 + 最低分辨率；对帧率优先则是
    /// 最低码率 + 最低分辨率（帧率保持，不会被降）。
    #[must_use]
    pub fn is_at_floor(&self) -> bool {
        let mut probe = self.current;
        self.degrade_structure(&mut probe);
        probe == self.current && self.current.target_bitrate_bps <= self.bounds.min_bitrate_bps
    }

    /// 是否已经到达用户上限对应的目标（结构到顶且码率到该档位预算目标）。
    #[must_use]
    pub fn is_at_ceiling(&self) -> bool {
        let top = self.rung_target(self.bounds.max_resolution, self.bounds.max_fps);
        self.current.resolution >= self.bounds.max_resolution
            && self.current.fps >= self.bounds.max_fps
            && self.current.target_bitrate_bps >= top
    }

    /// 喂入一个样本（`now_ms` 为单调递增的毫秒时间戳），返回本次建议。
    ///
    /// 时间戳倒退或不变时按"未经过时间"处理（不会因此升档）。
    pub fn observe(&mut self, sample: &QosSample, now_ms: u64) -> QosDecision {
        match self.classify(sample) {
            SampleClass::Bad => {
                self.good_since_ms = None;
                self.bad_streak = self.bad_streak.saturating_add(1);
                if self.bad_streak >= self.config.downgrade_consecutive.max(1)
                    && self.cooldown_elapsed(now_ms)
                {
                    self.bad_streak = 0;
                    let next = self.step_down(sample);
                    if next != self.current {
                        self.current = next;
                        self.last_step_ms = Some(now_ms);
                        return QosDecision {
                            target: self.current,
                            action: QosAction::Downgrade,
                        };
                    }
                    // 已在地板：保持，等待恢复窗口。
                }
                QosDecision::hold(self.current)
            }
            SampleClass::Neutral => {
                self.bad_streak = 0;
                self.good_since_ms = None;
                QosDecision::hold(self.current)
            }
            SampleClass::Good => {
                self.bad_streak = 0;
                if self.is_at_ceiling() {
                    self.good_since_ms = None;
                    return QosDecision::hold(self.current);
                }
                let since = *self.good_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= self.config.upgrade_hold_ms
                    && self.cooldown_elapsed(now_ms)
                {
                    let next = self.step_up(sample);
                    self.good_since_ms = Some(now_ms);
                    if next != self.current {
                        self.current = next;
                        self.last_step_ms = Some(now_ms);
                        return QosDecision {
                            target: self.current,
                            action: QosAction::Upgrade,
                        };
                    }
                }
                QosDecision::hold(self.current)
            }
        }
    }

    fn cooldown_elapsed(&self, now_ms: u64) -> bool {
        self.last_step_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= self.config.cooldown_ms)
    }

    fn classify(&self, sample: &QosSample) -> SampleClass {
        let rtt = sample.rtt_ms;
        let ack = sample.ack_latency_ms;
        let loss = sample.loss_rate;
        if !rtt.is_finite()
            || !ack.is_finite()
            || !loss.is_finite()
            || sample.frame_time_ms.is_some_and(|value| !value.is_finite())
        {
            // 垃圾输入（NaN/∞）不参与决策，避免误降/误升。
            return SampleClass::Neutral;
        }
        let loss = loss.clamp(0.0, 1.0);
        let target = self.current.target_bitrate_bps as f64;

        let bad = rtt >= self.config.high_rtt_ms
            || ack >= self.config.high_ack_latency_ms
            || loss >= self.config.high_loss_rate
            || sample
                .frame_time_ms
                .is_some_and(|value| value >= self.config.high_frame_time_ms)
            || sample.receiver_estimate_bps.is_some_and(|estimate| {
                (estimate as f64) < target * f64::from(self.config.estimate_down_ratio)
            });
        if bad {
            return SampleClass::Bad;
        }

        let good = rtt <= self.config.low_rtt_ms
            && ack <= self.config.low_ack_latency_ms
            && loss <= self.config.low_loss_rate
            && sample
                .frame_time_ms
                .is_none_or(|value| value <= self.config.low_frame_time_ms)
            && sample.receiver_estimate_bps.is_none_or(|estimate| {
                (estimate as f64) >= target * f64::from(self.config.upgrade_headroom)
            });
        if good {
            SampleClass::Good
        } else {
            SampleClass::Neutral
        }
    }

    /// 当前 (resolution, fps) 对应的预算比例目标码率。
    fn rung_target(&self, resolution: Resolution, fps: u32) -> u64 {
        let reference_budget =
            bitrate_budget(self.bounds.reference_resolution, self.bounds.reference_fps);
        let rung_budget = bitrate_budget(resolution, fps);
        let scaled = if reference_budget == 0 {
            self.bounds.reference_bitrate_bps
        } else {
            (self.bounds.reference_bitrate_bps as f64 * rung_budget as f64
                / reference_budget as f64)
                .round() as u64
        };
        scaled.clamp(self.bounds.min_bitrate_bps, self.bounds.max_bitrate_bps)
    }

    fn step_down(&self, sample: &QosSample) -> QosTarget {
        let mut next = self.current;
        let cut = (self.current.target_bitrate_bps as f64
            * f64::from(self.config.bitrate_down_factor))
        .round() as u64;
        self.degrade_structure(&mut next);
        let rung = self.rung_target(next.resolution, next.fps);
        let mut bitrate = cut.min(rung).min(self.current.target_bitrate_bps);
        if let Some(estimate) = sample.receiver_estimate_bps {
            let estimate_cap =
                (estimate as f64 * f64::from(self.config.estimate_safety)).round() as u64;
            bitrate = bitrate.min(estimate_cap);
        }
        next.target_bitrate_bps =
            bitrate.clamp(self.bounds.min_bitrate_bps, self.bounds.max_bitrate_bps);
        next
    }

    fn step_up(&self, sample: &QosSample) -> QosTarget {
        let mut next = self.current;
        self.upgrade_structure(&mut next);
        let rung = self.rung_target(next.resolution, next.fps);
        let grown = (self.current.target_bitrate_bps as f64
            * f64::from(self.config.bitrate_up_factor))
        .round() as u64;
        let mut bitrate = grown.min(rung).min(self.bounds.max_bitrate_bps);
        if let Some(estimate) = sample.receiver_estimate_bps {
            let estimate_cap =
                (estimate as f64 * f64::from(self.config.estimate_safety)).round() as u64;
            bitrate = bitrate.min(estimate_cap);
        }
        // 升档绝不降低当前目标。
        next.target_bitrate_bps = bitrate
            .max(self.current.target_bitrate_bps)
            .clamp(self.bounds.min_bitrate_bps, self.bounds.max_bitrate_bps);
        next
    }

    fn degrade_structure(&self, target: &mut QosTarget) {
        match self.bounds.preference {
            Preference::Quality => {
                if target.fps > self.bounds.min_fps {
                    target.fps = next_lower_fps(target.fps, self.bounds.min_fps);
                } else if target.resolution > self.bounds.min_resolution {
                    target.resolution =
                        previous_resolution(target.resolution, self.bounds.min_resolution);
                }
            }
            Preference::FrameRate => {
                if target.resolution > self.bounds.min_resolution {
                    target.resolution =
                        previous_resolution(target.resolution, self.bounds.min_resolution);
                }
                // 帧率优先：分辨率到底后只降码率，尽量不动帧率。
            }
            Preference::Balanced => {
                if target.fps > BALANCED_START_FPS {
                    target.fps = BALANCED_START_FPS;
                } else if target.resolution > self.bounds.min_resolution {
                    target.resolution =
                        previous_resolution(target.resolution, self.bounds.min_resolution);
                } else if target.fps > self.bounds.min_fps {
                    target.fps = next_lower_fps(target.fps, self.bounds.min_fps);
                }
            }
        }
    }

    fn upgrade_structure(&self, target: &mut QosTarget) {
        // 所有偏好都先恢复分辨率、再恢复帧率：
        // 画质优先/帧率优先尽快恢复清晰度；平衡偏好符合"先恢复像素，再升帧率"。
        if target.resolution < self.bounds.max_resolution {
            target.resolution = next_resolution(target.resolution, self.bounds.max_resolution);
        } else if target.fps < self.bounds.max_fps {
            target.fps = next_higher_fps(target.fps, self.bounds.max_fps);
        }
    }
}

fn previous_resolution(current: Resolution, min: Resolution) -> Resolution {
    current.downgrade().unwrap_or(min).max(min)
}

fn next_resolution(current: Resolution, max: Resolution) -> Resolution {
    current.upgrade().unwrap_or(max).min(max)
}

fn next_lower_fps(current: u32, min: u32) -> u32 {
    if current <= min {
        return min;
    }
    FPS_RUNGS
        .iter()
        .copied()
        .filter(|&rung| rung < current && rung >= min)
        .max()
        .unwrap_or(min)
}

fn next_higher_fps(current: u32, max: u32) -> u32 {
    if current >= max {
        return max;
    }
    FPS_RUNGS
        .iter()
        .copied()
        .filter(|&rung| rung > current && rung <= max)
        .min()
        .unwrap_or(max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::{LanHd, QualityPreset, VideoSettings};

    fn controller(settings: VideoSettings) -> QosController {
        QosController::from_resolved(&settings.resolve(), QosConfig::default())
    }

    fn bad() -> QosSample {
        QosSample::congested()
    }

    fn good() -> QosSample {
        QosSample::healthy()
    }

    /// 连喂 3 个差样本（间隔 500ms）并断言第 3 个触发降档。
    fn force_downgrade(ctrl: &mut QosController, t: &mut u64) -> QosDecision {
        let mut decision = ctrl.observe(&bad(), *t);
        *t += 500;
        for _ in 0..2 {
            assert_eq!(decision.action, QosAction::Hold);
            decision = ctrl.observe(&bad(), *t);
            *t += 500;
        }
        assert_eq!(decision.action, QosAction::Downgrade, "expected downgrade");
        decision
    }

    /// 持续喂好样本（间隔 500ms）直到触发一次升档；最多等 10 秒。
    fn force_upgrade(ctrl: &mut QosController, t: &mut u64) -> QosDecision {
        for _ in 0..20 {
            let decision = ctrl.observe(&good(), *t);
            *t += 500;
            if decision.action == QosAction::Upgrade {
                return decision;
            }
        }
        panic!("expected an upgrade within 10s of good samples");
    }

    #[test]
    fn steady_good_samples_hold_at_initial_target() {
        let mut ctrl = controller(VideoSettings::default());
        let initial = ctrl.target();
        assert_eq!(
            initial,
            QosTarget {
                resolution: Resolution::R1920x1080,
                fps: 30,
                target_bitrate_bps: 8_500_000,
            }
        );
        for i in 0..20u64 {
            let decision = ctrl.observe(&good(), i * 500);
            assert_eq!(decision.action, QosAction::Hold);
            assert_eq!(decision.target, initial);
        }
        assert_eq!(ctrl.bad_streak(), 0);
        assert!(ctrl.is_at_ceiling());
    }

    #[test]
    fn controller_initial_target_matches_resolved_settings() {
        let resolved = VideoSettings::default()
            .with_fps(60)
            .with_preference(Preference::Balanced)
            .resolve();
        let ctrl = QosController::from_resolved(&resolved, QosConfig::default());
        assert_eq!(ctrl.target().resolution, resolved.resolution);
        assert_eq!(ctrl.target().fps, resolved.fps);
        assert_eq!(
            ctrl.target().target_bitrate_bps,
            resolved.target_bitrate_bps
        );
        assert_eq!(ctrl.bounds().max_bitrate_bps, resolved.max_bitrate_bps);
        assert_eq!(ctrl.bounds().max_fps, resolved.max_fps);
        assert_eq!(ctrl.bounds().min_bitrate_bps, resolved.min_bitrate_bps);
        assert_eq!(ctrl.bounds().min_fps, resolved.min_fps);
        assert_eq!(ctrl.bounds().preference, Preference::Balanced);
    }

    #[test]
    fn three_consecutive_bad_samples_downgrade_quality_first() {
        let mut ctrl = controller(VideoSettings::default());
        let initial = ctrl.target();

        let first = ctrl.observe(&bad(), 0);
        assert_eq!(first.action, QosAction::Hold);
        assert_eq!(first.target, initial);
        assert_eq!(ctrl.bad_streak(), 1);

        let second = ctrl.observe(&bad(), 500);
        assert_eq!(second.action, QosAction::Hold);
        assert_eq!(second.target, initial);
        assert_eq!(ctrl.bad_streak(), 2);

        let third = ctrl.observe(&bad(), 1000);
        assert_eq!(third.action, QosAction::Downgrade);
        // 画质优先：保留 1080p，帧率 30 → 15，码率按 15 FPS 预算 = 4.2 Mbps。
        assert_eq!(third.target.resolution, Resolution::R1920x1080);
        assert_eq!(third.target.fps, 15);
        assert_eq!(third.target.target_bitrate_bps, 4_200_000);
        assert_eq!(ctrl.bad_streak(), 0);
    }

    #[test]
    fn bad_streak_resets_on_good_or_neutral_sample() {
        let mut ctrl = controller(VideoSettings::default());
        let initial = ctrl.target();

        assert_eq!(ctrl.observe(&bad(), 0).action, QosAction::Hold);
        assert_eq!(ctrl.observe(&bad(), 500).action, QosAction::Hold);
        assert_eq!(ctrl.observe(&good(), 1000).action, QosAction::Hold);
        assert_eq!(ctrl.bad_streak(), 0);

        assert_eq!(ctrl.observe(&bad(), 1500).action, QosAction::Hold);
        assert_eq!(ctrl.observe(&bad(), 2000).action, QosAction::Hold);
        // 中性样本（在好/坏阈值之间）同样清零连坏计数。
        let neutral = QosSample::new(120.0, 100.0, 0.02);
        assert_eq!(ctrl.observe(&neutral, 2500).action, QosAction::Hold);
        assert_eq!(ctrl.bad_streak(), 0);
        assert_eq!(ctrl.observe(&bad(), 3000).action, QosAction::Hold);
        assert_eq!(ctrl.observe(&bad(), 3500).action, QosAction::Hold);
        assert_eq!(ctrl.target(), initial);
    }

    #[test]
    fn quality_preference_lowers_fps_to_floor_then_resolution() {
        let mut ctrl = controller(VideoSettings::default());
        let mut t = 0u64;

        let d1 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(
            d1.target,
            QosTarget {
                resolution: Resolution::R1920x1080,
                fps: 15,
                target_bitrate_bps: 4_200_000,
            }
        );

        let d2 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d2.target.resolution, Resolution::R1920x1080);
        assert_eq!(d2.target.fps, 10);
        assert_eq!(d2.target.target_bitrate_bps, 2_833_333);

        let d3 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d3.target.resolution, Resolution::R1920x1080);
        assert_eq!(d3.target.fps, 5);
        assert_eq!(d3.target.target_bitrate_bps, 1_416_667);

        // 帧率到 5 FPS 后才开始降分辨率。
        let d4 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d4.target.resolution, Resolution::R1280x720);
        assert_eq!(d4.target.fps, 5);
        assert_eq!(d4.target.target_bitrate_bps, 666_667);

        let d5 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d5.target.resolution, Resolution::R960x540);
        assert_eq!(d5.target.fps, 5);
        assert_eq!(d5.target.target_bitrate_bps, 300_000);
    }

    #[test]
    fn frame_rate_preference_keeps_fps_and_lowers_resolution() {
        let mut ctrl = controller(VideoSettings::default().with_preference(Preference::FrameRate));
        let initial = ctrl.target();
        assert_eq!(initial.fps, 30);
        assert_eq!(initial.target_bitrate_bps, 5_100_000);
        let mut t = 0u64;

        let expected_res = [
            Resolution::R1280x720,
            Resolution::R960x540,
            Resolution::R640x360,
            Resolution::R480x270,
            Resolution::R320x180,
        ];
        for expected in expected_res {
            let decision = force_downgrade(&mut ctrl, &mut t);
            assert_eq!(decision.target.resolution, expected);
            assert_eq!(decision.target.fps, 30, "帧率优先不应降帧率");
            assert!(decision.target.target_bitrate_bps >= 300_000);
            assert!(decision.target.target_bitrate_bps <= 5_100_000);
        }
        // 1080p30 帧率优先目标 5.1M：720p→2.4M、540p→1.08M、360p→480k、270p/180p→300k。
        assert_eq!(ctrl.target().target_bitrate_bps, 300_000);
        assert_eq!(ctrl.target().fps, 30);

        // 分辨率已到底：继续差样本只保帧率、不降码率（已在地板）。
        for _ in 0..6 {
            assert_eq!(ctrl.observe(&bad(), t).action, QosAction::Hold);
            t += 500;
        }
        assert_eq!(ctrl.target().fps, 30);
        assert_eq!(ctrl.target().target_bitrate_bps, 300_000);
        assert!(ctrl.is_at_floor());
    }

    #[test]
    fn balanced_preference_drops_to_30fps_then_pixels_then_fps() {
        let mut ctrl = controller(
            VideoSettings::default()
                .with_fps(60)
                .with_preference(Preference::Balanced),
        );
        assert_eq!(ctrl.target().fps, 30);
        assert_eq!(ctrl.target().target_bitrate_bps, 4_080_000);
        let mut t = 0u64;

        let d1 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d1.target.resolution, Resolution::R1280x720);
        assert_eq!(d1.target.fps, 30);
        assert_eq!(d1.target.target_bitrate_bps, 1_920_000);

        let d2 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d2.target.resolution, Resolution::R960x540);
        assert_eq!(d2.target.fps, 30);
        assert_eq!(d2.target.target_bitrate_bps, 864_000);

        let d3 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d3.target.resolution, Resolution::R640x360);
        assert_eq!(d3.target.fps, 30);
        assert_eq!(d3.target.target_bitrate_bps, 384_000);

        let d4 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d4.target.resolution, Resolution::R480x270);
        assert_eq!(d4.target.fps, 30);
        assert_eq!(d4.target.target_bitrate_bps, 300_000);

        let d5 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d5.target.resolution, Resolution::R320x180);
        assert_eq!(d5.target.fps, 30);

        // 分辨率到底后才继续降帧率：30 → 15 → 10 → 5。
        let d6 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d6.target.resolution, Resolution::R320x180);
        assert_eq!(d6.target.fps, 15);
        let d7 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d7.target.fps, 10);
        let d8 = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(d8.target.fps, 5);
        assert!(ctrl.is_at_floor());
    }

    #[test]
    fn floors_and_user_caps_are_never_violated() {
        let mut ctrl = controller(VideoSettings::default());
        let mut t = 0u64;
        for _ in 0..30 {
            let decision = ctrl.observe(&bad(), t);
            t += 500;
            assert!(decision.target.target_bitrate_bps >= 300_000);
            assert!(decision.target.target_bitrate_bps <= 10_000_000);
            assert!((5..=30).contains(&decision.target.fps));
            assert!(decision.target.resolution >= Resolution::R320x180);
            assert!(decision.target.resolution <= Resolution::R1920x1080);
        }
        assert_eq!(
            ctrl.target(),
            QosTarget {
                resolution: Resolution::R320x180,
                fps: 5,
                target_bitrate_bps: 300_000,
            }
        );
        assert!(ctrl.is_at_floor());

        // 已在地板：继续差样本不报错、不越界、不动作。
        let hold = ctrl.observe(&bad(), t);
        assert_eq!(hold.action, QosAction::Hold);
        assert_eq!(hold.target, ctrl.target());
    }

    #[test]
    fn recovery_requires_full_good_window_and_caps_at_user_ceiling() {
        let mut ctrl = controller(VideoSettings::default());
        let initial = ctrl.target();
        let mut t = 0u64;
        let down = force_downgrade(&mut ctrl, &mut t); // 降档发生在 t = 1000
        assert_eq!(down.target.fps, 15);

        let first_good = t; // 1500
        assert_eq!(ctrl.observe(&good(), first_good).action, QosAction::Hold);
        assert_eq!(
            ctrl.observe(&good(), first_good + 2_999).action,
            QosAction::Hold
        );
        let up1 = ctrl.observe(&good(), first_good + 3_000);
        assert_eq!(up1.action, QosAction::Upgrade);
        // 15 → 30 FPS；码率 4.2M × 1.5 = 6.3M（未超 8.5M 预算）。
        assert_eq!(up1.target.fps, 30);
        assert_eq!(up1.target.resolution, Resolution::R1920x1080);
        assert_eq!(up1.target.target_bitrate_bps, 6_300_000);

        // 再等一个完整好窗口 → 回到 8.5M 预算，不超过用户上限 10M。
        let up2 = ctrl.observe(&good(), first_good + 6_000);
        assert_eq!(up2.action, QosAction::Upgrade);
        assert_eq!(up2.target, initial);
        assert!(up2.target.target_bitrate_bps <= 10_000_000);

        // 到顶后不再动作。
        let hold = ctrl.observe(&good(), first_good + 20_000);
        assert_eq!(hold.action, QosAction::Hold);
        assert_eq!(hold.target, initial);
        assert!(ctrl.is_at_ceiling());
    }

    #[test]
    fn neutral_sample_resets_recovery_window() {
        let mut ctrl = controller(VideoSettings::default());
        let mut t = 0u64;
        force_downgrade(&mut ctrl, &mut t);
        let neutral = QosSample::new(120.0, 100.0, 0.02);

        assert_eq!(ctrl.observe(&good(), 1500).action, QosAction::Hold);
        assert_eq!(ctrl.observe(&good(), 2500).action, QosAction::Hold);
        assert_eq!(ctrl.observe(&neutral, 3500).action, QosAction::Hold);

        // 中性样本清零好样本计时；从 4000 重新开始，3 秒内不升。
        assert_eq!(ctrl.observe(&good(), 4000).action, QosAction::Hold);
        assert_eq!(ctrl.observe(&good(), 6500).action, QosAction::Hold);
        let up = ctrl.observe(&good(), 7000);
        assert_eq!(up.action, QosAction::Upgrade);
        assert_eq!(up.target.fps, 30);
    }

    #[test]
    fn quality_recovery_restores_resolution_before_fps() {
        let mut ctrl = controller(VideoSettings::default());
        let mut t = 0u64;
        for _ in 0..4 {
            force_downgrade(&mut ctrl, &mut t);
        }
        assert_eq!(
            ctrl.target(),
            QosTarget {
                resolution: Resolution::R1280x720,
                fps: 5,
                target_bitrate_bps: 666_667,
            }
        );

        let up1 = force_upgrade(&mut ctrl, &mut t);
        // 画质优先：先把 720p 恢复到 1080p，帧率仍 5；码率 666,667 × 1.5 = 1,000,000。
        assert_eq!(up1.target.resolution, Resolution::R1920x1080);
        assert_eq!(up1.target.fps, 5);
        assert_eq!(up1.target.target_bitrate_bps, 1_000_001);

        let up2 = force_upgrade(&mut ctrl, &mut t);
        assert_eq!(up2.target.resolution, Resolution::R1920x1080);
        assert_eq!(up2.target.fps, 10);
        assert_eq!(up2.target.target_bitrate_bps, 1_500_002);
    }

    #[test]
    fn balanced_recovery_restores_pixels_before_raising_fps() {
        let mut ctrl = controller(
            VideoSettings::default()
                .with_fps(60)
                .with_preference(Preference::Balanced),
        );
        let mut t = 0u64;
        let down = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(down.target.resolution, Resolution::R1280x720);
        assert_eq!(down.target.fps, 30);

        let up1 = force_upgrade(&mut ctrl, &mut t);
        assert_eq!(up1.target.resolution, Resolution::R1920x1080);
        assert_eq!(up1.target.fps, 30, "先恢复像素，帧率仍为 30");
        assert_eq!(up1.target.target_bitrate_bps, 2_880_000);

        let up2 = force_upgrade(&mut ctrl, &mut t);
        assert_eq!(up2.target.resolution, Resolution::R1920x1080);
        assert_eq!(up2.target.fps, 60, "像素恢复后再把帧率升到用户请求的 60");
        assert_eq!(up2.target.target_bitrate_bps, 4_320_000);

        // 继续恢复码率，直到 60 FPS 预算比例目标 8.16M；不会超过 20M 上限。
        let mut last = up2;
        for _ in 0..16 {
            let d = ctrl.observe(&good(), t);
            t += 500;
            if d.action == QosAction::Upgrade {
                last = d;
            }
            assert!(d.target.target_bitrate_bps <= 20_000_000);
            assert!(d.target.fps <= 60);
        }
        assert_eq!(last.target.resolution, Resolution::R1920x1080);
        assert_eq!(last.target.fps, 60);
        assert_eq!(last.target.target_bitrate_bps, 8_160_000);
        assert!(ctrl.is_at_ceiling());
    }

    #[test]
    fn receiver_estimate_limits_target_and_drives_downgrade() {
        let mut ctrl = controller(VideoSettings::default());
        let estimate = QosSample::new(20.0, 20.0, 0.0).with_receiver_estimate_bps(3_000_000);
        let mut t = 0u64;

        assert_eq!(ctrl.observe(&estimate, t).action, QosAction::Hold);
        t += 500;
        assert_eq!(ctrl.observe(&estimate, t).action, QosAction::Hold);
        t += 500;
        let down = ctrl.observe(&estimate, t);
        t += 500;
        assert_eq!(down.action, QosAction::Downgrade);
        // 结构降一档（30→15 FPS），目标码率被 estimate × 0.9 = 2.7M 封顶。
        assert_eq!(down.target.fps, 15);
        assert_eq!(down.target.target_bitrate_bps, 2_700_000);

        // 2.7M × 0.9 = 2.43M ≤ 3M < 2.7M × 1.2 = 3.24M：落在滞回带，不再降也不再升。
        for _ in 0..12 {
            let d = ctrl.observe(&estimate, t);
            t += 500;
            assert_eq!(d.action, QosAction::Hold);
            assert_eq!(d.target.target_bitrate_bps, 2_700_000);
        }

        // 接收估计恢复到 20M 后，好样本窗口结束可升档，并继续被估计值限制。
        let ample = good().with_receiver_estimate_bps(20_000_000);
        let mut upgraded = None;
        for _ in 0..20 {
            let d = ctrl.observe(&ample, t);
            t += 500;
            if d.action == QosAction::Upgrade {
                upgraded = Some(d);
                break;
            }
        }
        let upgraded = upgraded.expect("estimate recovered → upgrade");
        assert_eq!(upgraded.target.fps, 30);
        assert_eq!(upgraded.target.target_bitrate_bps, 4_050_000); // 2.7M × 1.5
        assert!(upgraded.target.target_bitrate_bps <= 20_000_000 * 9 / 10);
    }

    #[test]
    fn latency_loss_and_frame_time_thresholds_each_drive_downgrade() {
        let cases = [
            ("high rtt", QosSample::new(160.0, 20.0, 0.0)),
            ("high ack", QosSample::new(20.0, 160.0, 0.0)),
            ("high loss", QosSample::new(20.0, 20.0, 0.06)),
            (
                "high frame time",
                QosSample::healthy().with_frame_time_ms(60.0),
            ),
        ];
        for (name, sample) in cases {
            let mut ctrl = controller(VideoSettings::default());
            assert_eq!(ctrl.observe(&sample, 0).action, QosAction::Hold, "{name}");
            assert_eq!(ctrl.observe(&sample, 500).action, QosAction::Hold, "{name}");
            let d = ctrl.observe(&sample, 1000);
            assert_eq!(d.action, QosAction::Downgrade, "{name} 应触发降档");
            assert_eq!(d.target.fps, 15, "{name}");
        }
    }

    #[test]
    fn sub_threshold_metrics_are_neutral_and_do_not_downgrade() {
        let mut ctrl = controller(VideoSettings::default());
        // 各指标都在"好"与"差"阈值之间：不降档、也不升档。
        let neutral = QosSample::new(120.0, 100.0, 0.04).with_frame_time_ms(35.0);
        let initial = ctrl.target();
        for i in 0..20u64 {
            let d = ctrl.observe(&neutral, i * 500);
            assert_eq!(d.action, QosAction::Hold);
            assert_eq!(d.target, initial);
        }
    }

    #[test]
    fn good_samples_never_exceed_user_caps_during_full_recovery() {
        let settings = VideoSettings::default().with_fps(60); // 1080p60 高：17M / 20M
        let mut ctrl = controller(settings);
        let initial = ctrl.target();
        assert_eq!(initial.target_bitrate_bps, 17_000_000);

        let mut t = 0u64;
        for _ in 0..12 {
            ctrl.observe(&bad(), t);
            t += 500;
        }
        assert!(ctrl.target().target_bitrate_bps < initial.target_bitrate_bps);

        let ample = good().with_receiver_estimate_bps(1_000_000_000);
        for _ in 0..60 {
            let d = ctrl.observe(&ample, t);
            t += 500;
            assert!(d.target.target_bitrate_bps <= 20_000_000);
            assert!(d.target.fps <= 60);
            assert!(d.target.resolution <= Resolution::R1920x1080);
        }
        assert_eq!(ctrl.target(), initial);
        assert!(ctrl.is_at_ceiling());
    }

    #[test]
    fn lan_hd_target_drops_by_budget_ratio_and_recovers_to_lan_bitrate() {
        let resolved = VideoSettings::default()
            .resolve()
            .with_lan_hd(LanHd::new(50));
        assert_eq!(resolved.target_bitrate_bps, 50_000_000);
        let mut ctrl = QosController::from_resolved(&resolved, QosConfig::default());
        let mut t = 0u64;

        let down = force_downgrade(&mut ctrl, &mut t);
        assert_eq!(down.target.fps, 15);
        // 50M × (4.2M / 8.5M) = 24,705,882（预算比例收缩，而不是只乘 0.7）。
        assert_eq!(down.target.target_bitrate_bps, 24_705_882);
        assert!(down.target.target_bitrate_bps <= 50_000_000);

        for _ in 0..20 {
            let d = ctrl.observe(&good(), t);
            t += 500;
            assert!(d.target.target_bitrate_bps <= 50_000_000);
        }
        assert_eq!(ctrl.target().target_bitrate_bps, 50_000_000);
        assert_eq!(ctrl.target().fps, 30);
        assert!(ctrl.is_at_ceiling());
    }

    #[test]
    fn quality_preset_flows_into_qos_ceiling_and_floor() {
        // 低画质 1080p30：目标 4.25M / 上限 5M / 最低 300k。
        let resolved = VideoSettings::default()
            .with_quality(QualityPreset::Low)
            .resolve();
        let mut ctrl = QosController::from_resolved(&resolved, QosConfig::default());
        assert_eq!(ctrl.target().target_bitrate_bps, 4_250_000);
        let mut t = 0u64;
        for _ in 0..30 {
            let d = ctrl.observe(&bad(), t);
            t += 500;
            assert!(d.target.target_bitrate_bps <= 5_000_000);
            assert!(d.target.target_bitrate_bps >= 300_000);
        }
        assert_eq!(ctrl.target().target_bitrate_bps, 300_000);
    }

    #[test]
    fn config_json_partial_override_uses_defaults() {
        let config: QosConfig =
            serde_json::from_str(r#"{"downgrade_consecutive":5,"upgrade_hold_ms":5000}"#)
                .expect("partial config");
        assert_eq!(config.downgrade_consecutive, 5);
        assert_eq!(config.upgrade_hold_ms, 5_000);
        assert_eq!(config.cooldown_ms, QosConfig::default().cooldown_ms);
        assert_eq!(config.high_loss_rate, 0.05);
        let roundtrip: QosConfig =
            serde_json::from_str(&serde_json::to_string(&config).expect("serialize"))
                .expect("roundtrip");
        assert_eq!(roundtrip, config);
    }

    #[test]
    fn custom_config_can_relax_or_tighten_hysteresis() {
        // 5 连差才降、2 秒好才升。
        let config = QosConfig {
            downgrade_consecutive: 5,
            upgrade_hold_ms: 2_000,
            ..QosConfig::default()
        };
        let mut ctrl = QosController::from_resolved(&VideoSettings::default().resolve(), config);
        for i in 0..4u64 {
            assert_eq!(ctrl.observe(&bad(), i * 500).action, QosAction::Hold);
        }
        let d = ctrl.observe(&bad(), 2_000);
        assert_eq!(d.action, QosAction::Downgrade);

        assert_eq!(ctrl.observe(&good(), 3_000).action, QosAction::Hold);
        assert_eq!(ctrl.observe(&good(), 4_999).action, QosAction::Hold);
        let up = ctrl.observe(&good(), 5_000);
        assert_eq!(up.action, QosAction::Upgrade);
    }

    #[test]
    fn non_finite_samples_are_ignored() {
        let mut ctrl = controller(VideoSettings::default());
        let initial = ctrl.target();
        let junk = QosSample::new(f32::NAN, 20.0, 0.0);
        for i in 0..10u64 {
            assert_eq!(ctrl.observe(&junk, i * 500).action, QosAction::Hold);
        }
        assert_eq!(ctrl.target(), initial);
        assert_eq!(ctrl.bad_streak(), 0);
    }
}
