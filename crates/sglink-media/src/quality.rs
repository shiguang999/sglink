// SPDX-License-Identifier: AGPL-3.0-or-later
//! 画质模型：画质档位、画面偏好、按分辨率 × 帧率的码率预算表、LAN 高清。
//!
//! 预算表与 CrossDesk `docs/USER_GUIDE.md`「桌面串流码率参考」一致
//! （每格为 `推荐预算 / 视频目标码率上限`，单位 Mbps，数值取近似）。
//!
//! # 规则（SgLink 约定）
//!
//! 1. **用户选择 = 上限**：用户选的画质、分辨率、帧率决定了 `max_bitrate_bps`、
//!    `resolution`、`max_fps`；QoS 只降不升，任何时刻都不会超过它们。
//! 2. **画质档位**缩放预算与上限：低（流畅）50%、中（均衡）75%、高（清晰）100%。
//! 3. **偏好**决定初始目标码率（推荐预算的比例）与拥塞时的降档顺序：
//!    - 画质优先：初始 100% 预算、所选分辨率与帧率；拥塞先降帧率，最低 5 FPS，
//!      再降分辨率。
//!    - 平衡：初始帧率不超过 30 FPS，按该帧率推荐预算的 48% 起步；恢复时先恢复
//!      分辨率，再提高帧率。
//!    - 帧率优先：初始 60% 预算、所选帧率；拥塞时优先降分辨率，尽量保住帧率。
//! 4. **LAN 高清**是用户显式开启的覆盖档（10–100 Mbps，推荐步进 10/15/20/30/50/80/100）：
//!    `ResolvedSettings::with_lan_hd` 把初始目标与上限抬高到所选 LAN 码率；弱网降档后
//!    仍按预算表比例恢复，最高回到 LAN 档。
//! 5. **最低码率** 300 kbps、**最低帧率** 5 FPS；若用户上限本身低于该值，则取下限为上限，
//!    保证不会因为"下限"反而超过用户选择。

use serde::{Deserialize, Serialize};

/// 推荐预算表的标准帧率列（与 CrossDesk 表一致）。
pub const TABLE_FPS: [u32; 5] = [15, 30, 60, 120, 144];

/// 最低视频码率（bps）。
pub const MIN_BITRATE_BPS: u64 = 300_000;

/// 最低帧率（fps）。
pub const MIN_FPS: u32 = 5;

/// `VideoSettings::fps` 的合法上限；超出会被钳制（避免码率表溢出/无意义值）。
pub const MAX_FPS: u32 = 240;

/// 平衡偏好的初始帧率上限。
pub const BALANCED_START_FPS: u32 = 30;

/// LAN 高清允许的码率范围（Mbps）。
pub const LAN_HD_MIN_MBPS: u32 = 10;
/// LAN 高清允许的码率范围（Mbps）。
pub const LAN_HD_MAX_MBPS: u32 = 100;
/// LAN 高清推荐档位（Mbps），对应 mxpyrd 的 10/15/20/30/50/80/100。
pub const LAN_HD_STEPS_MBPS: [u32; 7] = [10, 15, 20, 30, 50, 80, 100];

/// 画质档位：低 / 中 / 高（界面文案：流畅 / 均衡 / 清晰）。
///
/// 档位按 [`QualityPreset::bitrate_scale`] 缩放预算表与码率上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QualityPreset {
    /// 低（流畅）：预算/上限 × 0.50。
    Low,
    /// 中（均衡）：预算/上限 × 0.75。
    Medium,
    /// 高（清晰）：预算/上限 × 1.00，默认档位。
    #[default]
    High,
}

impl QualityPreset {
    /// 该档位对预算表与码率上限的缩放系数。
    #[must_use]
    pub const fn bitrate_scale(self) -> f64 {
        match self {
            Self::Low => 0.5,
            Self::Medium => 0.75,
            Self::High => 1.0,
        }
    }

    /// 面向用户的中文文案。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "流畅",
            Self::Medium => "均衡",
            Self::High => "清晰",
        }
    }
}

/// 画面偏好：画质优先 / 平衡 / 帧率优先。
///
/// 偏好只影响**初始目标**与**QoS 降档/恢复顺序**，不会突破用户选择的码率/帧率上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Preference {
    /// 画质优先：初始 100% 预算；拥塞先降帧率（最低 5 FPS），再降分辨率。
    #[default]
    Quality,
    /// 平衡：初始帧率 ≤ 30 FPS，按推荐预算的 48% 起步；先恢复像素再升帧率。
    Balanced,
    /// 帧率优先：初始 60% 预算；拥塞优先降分辨率，尽量保住目标帧率。
    FrameRate,
}

impl Preference {
    /// 初始目标码率占推荐预算的比例（CrossDesk：画质 100%、平衡 48%、帧率 60%）。
    #[must_use]
    pub const fn budget_fraction(self) -> f64 {
        match self {
            Self::Quality => 1.0,
            Self::Balanced => 0.48,
            Self::FrameRate => 0.6,
        }
    }

    /// 面向用户的中文文案。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Quality => "画质优先",
            Self::Balanced => "平衡",
            Self::FrameRate => "帧率优先",
        }
    }
}

/// 支持的分辨率阶梯（升序；`Ord` 即画质/像素多少的顺序）。
///
/// 与 CrossDesk 码率表的 8 个分辨率一一对应；QoS 降分辨率时沿此阶梯逐级下降，
/// 最低到 [`Resolution::R320x180`]。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default,
)]
pub enum Resolution {
    /// 320 × 180
    #[serde(rename = "320x180")]
    R320x180,
    /// 480 × 270
    #[serde(rename = "480x270")]
    R480x270,
    /// 640 × 360
    #[serde(rename = "640x360")]
    R640x360,
    /// 960 × 540
    #[serde(rename = "960x540")]
    R960x540,
    /// 1280 × 720（720p）
    #[serde(rename = "1280x720")]
    R1280x720,
    /// 1920 × 1080（1080p，默认）
    #[serde(rename = "1920x1080")]
    #[default]
    R1920x1080,
    /// 2560 × 1440（1440p）
    #[serde(rename = "2560x1440")]
    R2560x1440,
    /// 3840 × 2160（4K）
    #[serde(rename = "3840x2160")]
    R3840x2160,
}

impl Resolution {
    /// 全部档位，从低到高。
    pub const ALL: [Self; 8] = [
        Self::R320x180,
        Self::R480x270,
        Self::R640x360,
        Self::R960x540,
        Self::R1280x720,
        Self::R1920x1080,
        Self::R2560x1440,
        Self::R3840x2160,
    ];

    /// 最低档（QoS 分辨率下限）。
    pub const MIN: Self = Self::R320x180;
    /// 最高档。
    pub const MAX: Self = Self::R3840x2160;

    const fn index(self) -> usize {
        self as usize
    }

    /// 宽度（像素）。
    #[must_use]
    pub const fn width(self) -> u32 {
        match self {
            Self::R320x180 => 320,
            Self::R480x270 => 480,
            Self::R640x360 => 640,
            Self::R960x540 => 960,
            Self::R1280x720 => 1280,
            Self::R1920x1080 => 1920,
            Self::R2560x1440 => 2560,
            Self::R3840x2160 => 3840,
        }
    }

    /// 高度（像素）。
    #[must_use]
    pub const fn height(self) -> u32 {
        match self {
            Self::R320x180 => 180,
            Self::R480x270 => 270,
            Self::R640x360 => 360,
            Self::R960x540 => 540,
            Self::R1280x720 => 720,
            Self::R1920x1080 => 1080,
            Self::R2560x1440 => 1440,
            Self::R3840x2160 => 2160,
        }
    }

    /// 像素数。
    #[must_use]
    pub const fn pixels(self) -> u32 {
        self.width() * self.height()
    }

    /// 精确匹配宽高；不在 8 档表内返回 `None`。
    #[must_use]
    pub fn from_dimensions(width: u32, height: u32) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|r| r.width() == width && r.height() == height)
    }

    /// 向下取最近的一档（用于把远端显示器原始分辨率映射到预算表）。
    ///
    /// 若宽高不小于最高档，返回 [`Resolution::MAX`]；否则按像素数找不超过当前像素数的最高档。
    #[must_use]
    pub fn nearest_at_most(width: u32, height: u32) -> Self {
        let pixels = u64::from(width) * u64::from(height);
        Self::ALL
            .into_iter()
            .rev()
            .find(|r| u64::from(r.pixels()) <= pixels)
            .unwrap_or(Self::MIN)
    }

    /// 下一档更低的分辨率；已在最低档返回 `None`。
    #[must_use]
    pub fn downgrade(self) -> Option<Self> {
        let index = self.index();
        index.checked_sub(1).map(|i| Self::ALL[i])
    }

    /// 下一档更高的分辨率；已在最高档返回 `None`。
    #[must_use]
    pub fn upgrade(self) -> Option<Self> {
        Self::ALL.get(self.index() + 1).copied()
    }

    /// 形如 `1920x1080` 的标签。
    #[must_use]
    pub fn label(self) -> String {
        format!("{}x{}", self.width(), self.height())
    }
}

impl std::fmt::Display for Resolution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{}", self.width(), self.height())
    }
}

/// 码率表：`[分辨率][帧率列]`，单位 bps。
///
/// 与 `USER_GUIDE.md` 的表格逐格一致（推荐预算 / 视频目标码率上限）。
const BUDGET_BPS: [[u64; 5]; 8] = [
    [90_000, 170_000, 350_000, 490_000, 540_000],
    [200_000, 400_000, 800_000, 1_100_000, 1_200_000],
    [400_000, 800_000, 1_600_000, 2_300_000, 2_500_000],
    [900_000, 1_800_000, 3_600_000, 5_100_000, 5_600_000],
    [2_000_000, 4_000_000, 8_000_000, 11_300_000, 12_400_000],
    [4_200_000, 8_500_000, 17_000_000, 24_000_000, 26_300_000],
    [8_500_000, 17_000_000, 34_000_000, 48_100_000, 52_700_000],
    [12_500_000, 25_000_000, 50_000_000, 70_700_000, 77_500_000],
];

const CAP_BPS: [[u64; 5]; 8] = [
    [120_000, 250_000, 500_000, 710_000, 770_000],
    [280_000, 560_000, 1_100_000, 1_600_000, 1_700_000],
    [500_000, 1_000_000, 2_000_000, 2_800_000, 3_100_000],
    [1_200_000, 2_500_000, 5_000_000, 7_100_000, 7_700_000],
    [2_500_000, 5_000_000, 10_000_000, 14_100_000, 15_500_000],
    [5_000_000, 10_000_000, 20_000_000, 28_300_000, 31_000_000],
    [10_000_000, 20_000_000, 40_000_000, 56_600_000, 62_000_000],
    [16_000_000, 32_000_000, 64_000_000, 90_500_000, 99_100_000],
];

fn table_bitrate(table: &[[u64; 5]; 8], resolution: Resolution, fps: u32) -> u64 {
    if fps == 0 {
        return 0;
    }
    if let Some(column) = TABLE_FPS.iter().position(|&f| f == fps) {
        return table[resolution.index()][column];
    }
    // CrossDesk 的折算规则：60 FPS 及以下按帧率比例；超过 60 FPS 按帧率比例的平方根。
    // 表内 15/30/60/120/144 直接取表值；其他帧率以 60 FPS 列为锚点折算。
    let anchor = table[resolution.index()][2];
    let ratio = f64::from(fps) / 60.0;
    let factor = if fps < 60 { ratio } else { ratio.sqrt() };
    (anchor as f64 * factor).round() as u64
}

/// 推荐预算（bps）：持续运动 SDR 桌面在该分辨率 × 帧率下的推荐码率。
///
/// 标准帧率 `15/30/60/120/144` 直接查 CrossDesk 表；其他帧率以 60 FPS 为锚点：
/// `fps ≤ 60` 线性、`fps > 60` 按平方根增长。`fps == 0` 返回 0。
#[must_use]
pub fn bitrate_budget(resolution: Resolution, fps: u32) -> u64 {
    table_bitrate(&BUDGET_BPS, resolution, fps)
}

/// 视频目标码率上限（bps）：用户选该分辨率 × 帧率时的硬上限（未计画质缩放）。
///
/// 查表/折算规则同 [`bitrate_budget`]。
#[must_use]
pub fn bitrate_cap(resolution: Resolution, fps: u32) -> u64 {
    table_bitrate(&CAP_BPS, resolution, fps)
}

fn scale_bps(bps: u64, factor: f64) -> u64 {
    (bps as f64 * factor).round() as u64
}

/// 用户画面设置（`quality` / `fps` / `preference` / `resolution`）。
///
/// 默认：**1080p30、高清（High）、画质优先**。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoSettings {
    /// 画质档位。
    pub quality: QualityPreset,
    /// 目标帧率（1–240；常见 15/30/60/120/144）。
    pub fps: u32,
    /// 画面偏好。
    pub preference: Preference,
    /// 分辨率（同时是分辨率上限）。
    pub resolution: Resolution,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            quality: QualityPreset::High,
            fps: 30,
            preference: Preference::Quality,
            resolution: Resolution::R1920x1080,
        }
    }
}

impl VideoSettings {
    /// 按字段顺序构造：`quality, fps, preference, resolution`。
    #[must_use]
    pub const fn new(
        quality: QualityPreset,
        fps: u32,
        preference: Preference,
        resolution: Resolution,
    ) -> Self {
        Self {
            quality,
            fps,
            preference,
            resolution,
        }
    }

    /// 设置画质档位。
    #[must_use]
    pub const fn with_quality(mut self, quality: QualityPreset) -> Self {
        self.quality = quality;
        self
    }

    /// 设置目标帧率（`resolve` 时钳制到 `1..=240`）。
    #[must_use]
    pub const fn with_fps(mut self, fps: u32) -> Self {
        self.fps = fps;
        self
    }

    /// 设置画面偏好。
    #[must_use]
    pub const fn with_preference(mut self, preference: Preference) -> Self {
        self.preference = preference;
        self
    }

    /// 设置分辨率。
    #[must_use]
    pub const fn with_resolution(mut self, resolution: Resolution) -> Self {
        self.resolution = resolution;
        self
    }

    /// 把用户选择换算成初始编码目标与**上限**（供 [`crate::qos::QosController`] 使用）。
    ///
    /// 用户选择是上限：`max_bitrate_bps`、`max_fps`、`resolution` 都不会被自适应突破。
    /// 详见模块文档的规则 1–5。
    #[must_use]
    pub fn resolve(&self) -> ResolvedSettings {
        let requested_fps = self.fps.clamp(1, MAX_FPS);
        let initial_fps = match self.preference {
            Preference::Balanced => requested_fps.min(BALANCED_START_FPS),
            Preference::Quality | Preference::FrameRate => requested_fps,
        };

        let quality_scale = self.quality.bitrate_scale();
        // 预算按"初始工作点"的帧率算（平衡偏好请求 60 FPS 时初始为 30 FPS）。
        let budget_bitrate_bps =
            scale_bps(bitrate_budget(self.resolution, initial_fps), quality_scale);
        // 上限按用户请求的帧率算（平衡偏好升到 60 FPS 后仍可到 60 FPS 的上限）。
        let max_bitrate_bps = scale_bps(bitrate_cap(self.resolution, requested_fps), quality_scale);
        let target_bitrate_bps =
            scale_bps(budget_bitrate_bps, self.preference.budget_fraction()).min(max_bitrate_bps);
        let min_bitrate_bps = MIN_BITRATE_BPS.min(target_bitrate_bps);
        let min_fps = MIN_FPS.min(initial_fps);

        ResolvedSettings {
            quality: self.quality,
            preference: self.preference,
            resolution: self.resolution,
            fps: initial_fps,
            max_fps: requested_fps,
            target_bitrate_bps,
            budget_bitrate_bps,
            max_bitrate_bps,
            min_bitrate_bps,
            min_fps,
        }
    }
}

/// 解析后的画面设置：初始工作点 + 用户上限 + 自适应下限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedSettings {
    /// 画质档位（已计入预算/上限缩放）。
    pub quality: QualityPreset,
    /// 画面偏好（决定 QoS 降档/恢复顺序）。
    pub preference: Preference,
    /// 分辨率（= 用户选择 = 分辨率上限）。
    pub resolution: Resolution,
    /// 初始生效帧率。平衡偏好下为 `min(请求帧率, 30)`。
    pub fps: u32,
    /// 用户请求的帧率上限（平衡偏好下可恢复到该值）。
    pub max_fps: u32,
    /// 初始目标码率（推荐预算 × 画质缩放 × 偏好比例）。
    pub target_bitrate_bps: u64,
    /// 推荐预算 × 画质缩放（偏好换算前，供 UI/诊断参考）。
    pub budget_bitrate_bps: u64,
    /// 码率硬上限（推荐上限 × 画质缩放；LAN 高清会抬高它）。
    pub max_bitrate_bps: u64,
    /// QoS 允许降到的最低码率（300 kbps 与用户目标取小）。
    pub min_bitrate_bps: u64,
    /// QoS 允许降到的最低帧率（5 FPS 与初始帧率取小）。
    pub min_fps: u32,
}

impl ResolvedSettings {
    /// 用户原始选择（可由解析结果还原；`fps` 用 `max_fps`）。
    #[must_use]
    pub const fn requested(&self) -> VideoSettings {
        VideoSettings {
            quality: self.quality,
            fps: self.max_fps,
            preference: self.preference,
            resolution: self.resolution,
        }
    }

    /// 应用 LAN 高清档：把初始目标与码率上限抬高到所选 LAN 码率（至少不低于原值）。
    ///
    /// 这是用户显式选择的覆盖档，因此它成为新的用户上限；QoS 仍只降不超该上限。
    /// 预算表不变，QoS 降档后按预算比例恢复，最高回到 LAN 档。
    #[must_use]
    pub fn with_lan_hd(mut self, lan_hd: LanHd) -> Self {
        let bps = lan_hd.bitrate_bps();
        self.target_bitrate_bps = self.target_bitrate_bps.max(bps);
        self.max_bitrate_bps = self.max_bitrate_bps.max(bps);
        // LAN 档把目标抬高后，自适应地板应回到正常的 300 kbps（而不是原先小档位的更低值）。
        self.min_bitrate_bps = MIN_BITRATE_BPS.min(self.target_bitrate_bps);
        self
    }
}

/// LAN 高清档：10–100 Mbps 的显式高码率覆盖（参考 mxpyrd 的局域网高清模式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LanHd {
    bitrate_mbps: u32,
}

impl LanHd {
    /// 允许的最小 LAN 高清码率（Mbps）。
    pub const MIN_MBPS: u32 = LAN_HD_MIN_MBPS;
    /// 允许的最大 LAN 高清码率（Mbps）。
    pub const MAX_MBPS: u32 = LAN_HD_MAX_MBPS;
    /// 推荐档位（Mbps）。
    pub const STEPS_MBPS: [u32; 7] = LAN_HD_STEPS_MBPS;

    /// 构造 LAN 高清档；超出 10–100 Mbps 会被钳制到边界。
    #[must_use]
    pub fn new(bitrate_mbps: u32) -> Self {
        Self {
            bitrate_mbps: bitrate_mbps.clamp(Self::MIN_MBPS, Self::MAX_MBPS),
        }
    }

    /// 按推荐档位下标（0..7）构造。
    #[must_use]
    pub fn from_step(index: usize) -> Option<Self> {
        Self::STEPS_MBPS.get(index).copied().map(Self::new)
    }

    /// 码率（Mbps）。
    #[must_use]
    pub const fn bitrate_mbps(self) -> u32 {
        self.bitrate_mbps
    }

    /// 码率（bps）。
    #[must_use]
    pub const fn bitrate_bps(self) -> u64 {
        self.bitrate_mbps as u64 * 1_000_000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 与 `USER_GUIDE.md` 码率表逐格对照（预算, 上限），单位 Mbps。
    #[rustfmt::skip]
    const EXPECTED_MBPS: [[(f64, f64); 5]; 8] = [
        [(0.09, 0.12), (0.17, 0.25), (0.35, 0.5),  (0.49, 0.71), (0.54, 0.77)],
        [(0.2, 0.28),  (0.4, 0.56),  (0.8, 1.1),   (1.1, 1.6),   (1.2, 1.7)],
        [(0.4, 0.5),   (0.8, 1.0),   (1.6, 2.0),   (2.3, 2.8),   (2.5, 3.1)],
        [(0.9, 1.2),   (1.8, 2.5),   (3.6, 5.0),   (5.1, 7.1),   (5.6, 7.7)],
        [(2.0, 2.5),   (4.0, 5.0),   (8.0, 10.0),  (11.3, 14.1), (12.4, 15.5)],
        [(4.2, 5.0),   (8.5, 10.0),  (17.0, 20.0), (24.0, 28.3), (26.3, 31.0)],
        [(8.5, 10.0),  (17.0, 20.0), (34.0, 40.0), (48.1, 56.6), (52.7, 62.0)],
        [(12.5, 16.0), (25.0, 32.0), (50.0, 64.0), (70.7, 90.5), (77.5, 99.1)],
    ];

    fn mbps(bps: u64) -> f64 {
        bps as f64 / 1_000_000.0
    }

    #[test]
    fn bitrate_table_matches_crossdesk_user_guide() {
        for (row, resolution) in Resolution::ALL.into_iter().enumerate() {
            for (col, fps) in TABLE_FPS.into_iter().enumerate() {
                let (budget, cap) = EXPECTED_MBPS[row][col];
                assert!(
                    (mbps(bitrate_budget(resolution, fps)) - budget).abs() < 1e-9,
                    "budget mismatch at {resolution}@{fps}: {} vs {budget}",
                    mbps(bitrate_budget(resolution, fps))
                );
                assert!(
                    (mbps(bitrate_cap(resolution, fps)) - cap).abs() < 1e-9,
                    "cap mismatch at {resolution}@{fps}: {} vs {cap}",
                    mbps(bitrate_cap(resolution, fps))
                );
                assert!(bitrate_budget(resolution, fps) <= bitrate_cap(resolution, fps));
            }
        }
    }

    #[test]
    fn highlighted_table_entries() {
        assert_eq!(bitrate_budget(Resolution::R1280x720, 30), 4_000_000);
        assert_eq!(bitrate_cap(Resolution::R1280x720, 30), 5_000_000);
        assert_eq!(bitrate_budget(Resolution::R1920x1080, 30), 8_500_000);
        assert_eq!(bitrate_cap(Resolution::R1920x1080, 30), 10_000_000);
        assert_eq!(bitrate_budget(Resolution::R1920x1080, 60), 17_000_000);
        assert_eq!(bitrate_cap(Resolution::R1920x1080, 60), 20_000_000);
        assert_eq!(bitrate_budget(Resolution::R2560x1440, 60), 34_000_000);
        assert_eq!(bitrate_cap(Resolution::R2560x1440, 60), 40_000_000);
        assert_eq!(bitrate_budget(Resolution::R3840x2160, 60), 50_000_000);
        assert_eq!(bitrate_cap(Resolution::R3840x2160, 60), 64_000_000);
        assert_eq!(bitrate_budget(Resolution::R3840x2160, 144), 77_500_000);
        assert_eq!(bitrate_cap(Resolution::R3840x2160, 144), 99_100_000);
    }

    #[test]
    fn non_table_fps_uses_crossdesk_scaling() {
        // 60 FPS 及以下线性：45 FPS = 17 Mbps × 45/60。
        assert_eq!(
            bitrate_budget(Resolution::R1920x1080, 45),
            (17_000_000.0_f64 * 0.75).round() as u64
        );
        // 超过 60 FPS 按平方根：90 FPS = 17 Mbps × sqrt(90/60)。
        assert_eq!(
            bitrate_budget(Resolution::R1920x1080, 90),
            (17_000_000.0 * 1.5_f64.sqrt()).round() as u64
        );
        // 最低帧率下限 5 FPS 也有预算（不返回 0）。
        assert_eq!(
            bitrate_budget(Resolution::R1920x1080, 5),
            (17_000_000.0_f64 / 12.0).round() as u64
        );
        assert_eq!(bitrate_budget(Resolution::R1920x1080, 0), 0);
        assert_eq!(bitrate_cap(Resolution::R1920x1080, 0), 0);
        // 4K144 的 99.1 Mbps 上限按 60 FPS 锚点折算也约为 99.15 Mbps。
        let derived = (64_000_000.0 * 2.4_f64.sqrt()).round() as u64;
        assert!(derived.abs_diff(bitrate_cap(Resolution::R3840x2160, 144)) <= 100_000);
    }

    #[test]
    fn default_is_1080p30_high_quality_first() {
        let settings = VideoSettings::default();
        assert_eq!(settings.resolution, Resolution::R1920x1080);
        assert_eq!(settings.fps, 30);
        assert_eq!(settings.quality, QualityPreset::High);
        assert_eq!(settings.preference, Preference::Quality);

        let resolved = settings.resolve();
        assert_eq!(resolved.resolution, Resolution::R1920x1080);
        assert_eq!(resolved.fps, 30);
        assert_eq!(resolved.max_fps, 30);
        assert_eq!(resolved.target_bitrate_bps, 8_500_000);
        assert_eq!(resolved.budget_bitrate_bps, 8_500_000);
        assert_eq!(resolved.max_bitrate_bps, 10_000_000);
        assert_eq!(resolved.min_bitrate_bps, 300_000);
        assert_eq!(resolved.min_fps, 5);
        assert_eq!(resolved.requested(), settings);
    }

    #[test]
    fn quality_presets_scale_budget_and_cap() {
        let high = VideoSettings::default();
        let medium = high.with_quality(QualityPreset::Medium).resolve();
        let low = high.with_quality(QualityPreset::Low).resolve();

        assert_eq!(medium.target_bitrate_bps, 6_375_000); // 8.5 × 0.75
        assert_eq!(medium.max_bitrate_bps, 7_500_000); // 10 × 0.75
        assert_eq!(low.target_bitrate_bps, 4_250_000); // 8.5 × 0.5
        assert_eq!(low.max_bitrate_bps, 5_000_000); // 10 × 0.5
        assert!(low.target_bitrate_bps < medium.target_bitrate_bps);
        assert!(medium.target_bitrate_bps < high.resolve().target_bitrate_bps);
        assert_eq!(QualityPreset::Low.label(), "流畅");
        assert_eq!(QualityPreset::Medium.label(), "均衡");
        assert_eq!(QualityPreset::High.label(), "清晰");
    }

    #[test]
    fn preference_fractions_are_applied_to_initial_target() {
        let base = VideoSettings::default();

        let quality = base.with_preference(Preference::Quality).resolve();
        assert_eq!(quality.target_bitrate_bps, 8_500_000); // 100%
        assert_eq!(quality.fps, 30);
        assert_eq!(quality.max_fps, 30);

        let balanced = base.with_preference(Preference::Balanced).resolve();
        assert_eq!(balanced.target_bitrate_bps, 4_080_000); // 8.5 × 0.48
        assert_eq!(balanced.fps, 30);
        assert_eq!(balanced.max_fps, 30);
        assert_eq!(balanced.max_bitrate_bps, 10_000_000);

        let frame_rate = base.with_preference(Preference::FrameRate).resolve();
        assert_eq!(frame_rate.target_bitrate_bps, 5_100_000); // 8.5 × 0.6
        assert_eq!(frame_rate.fps, 30);
        assert_eq!(frame_rate.max_fps, 30);

        assert_eq!(Preference::Quality.budget_fraction(), 1.0);
        assert_eq!(Preference::Balanced.budget_fraction(), 0.48);
        assert_eq!(Preference::FrameRate.budget_fraction(), 0.6);
        assert_eq!(Preference::Quality.label(), "画质优先");
        assert_eq!(Preference::Balanced.label(), "平衡");
        assert_eq!(Preference::FrameRate.label(), "帧率优先");
    }

    #[test]
    fn balanced_starts_at_30fps_and_keeps_requested_fps_as_ceiling() {
        let resolved = VideoSettings::default()
            .with_fps(60)
            .with_preference(Preference::Balanced)
            .resolve();
        assert_eq!(resolved.fps, 30);
        assert_eq!(resolved.max_fps, 60);
        // 30 FPS 预算 8.5 Mbps × 48% = 4.08 Mbps。
        assert_eq!(resolved.target_bitrate_bps, 4_080_000);
        // 上限按用户请求的 60 FPS 算：20 Mbps。
        assert_eq!(resolved.max_bitrate_bps, 20_000_000);

        // 请求 15 FPS 时不会抬高到 30 FPS。
        let slow = VideoSettings::default()
            .with_fps(15)
            .with_preference(Preference::Balanced)
            .resolve();
        assert_eq!(slow.fps, 15);
        assert_eq!(slow.max_fps, 15);
        assert_eq!(slow.target_bitrate_bps, 2_016_000); // 4.2 × 0.48（表内 15 FPS 预算 4.2 Mbps）
    }

    #[test]
    fn tiny_settings_never_raise_floor_above_user_target() {
        let resolved = VideoSettings::default()
            .with_resolution(Resolution::R320x180)
            .with_fps(15)
            .with_quality(QualityPreset::Low)
            .resolve();
        // 320x180@15 高画质预算 90 kbps × 0.5 = 45 kbps。
        assert_eq!(resolved.target_bitrate_bps, 45_000);
        assert_eq!(resolved.min_bitrate_bps, 45_000);
        assert_eq!(resolved.min_fps, 5);
        assert!(resolved.min_bitrate_bps <= resolved.target_bitrate_bps);
        assert!(resolved.target_bitrate_bps <= resolved.max_bitrate_bps);
    }

    #[test]
    fn resolution_and_fps_flow_through_to_resolved_settings() {
        let uhd = VideoSettings::default()
            .with_resolution(Resolution::R3840x2160)
            .with_fps(144)
            .resolve();
        assert_eq!(uhd.resolution, Resolution::R3840x2160);
        assert_eq!(uhd.fps, 144);
        assert_eq!(uhd.max_fps, 144);
        assert_eq!(uhd.budget_bitrate_bps, 77_500_000);
        assert_eq!(uhd.target_bitrate_bps, 77_500_000);
        assert_eq!(uhd.max_bitrate_bps, 99_100_000);

        let qhd60 = VideoSettings::default()
            .with_resolution(Resolution::R2560x1440)
            .with_fps(60)
            .resolve();
        assert_eq!(qhd60.target_bitrate_bps, 34_000_000);
        assert_eq!(qhd60.max_bitrate_bps, 40_000_000);

        // 帧率优先 4K144：60% 预算起步，仍保留 99.1 Mbps 上限。
        let fr = VideoSettings::default()
            .with_resolution(Resolution::R3840x2160)
            .with_fps(144)
            .with_preference(Preference::FrameRate)
            .resolve();
        assert_eq!(fr.target_bitrate_bps, 46_500_000);
        assert_eq!(fr.max_bitrate_bps, 99_100_000);

        // 平衡 144：初始 30 FPS（4.08 Mbps），但保留 144 FPS 上限。
        let balanced = VideoSettings::default()
            .with_fps(144)
            .with_preference(Preference::Balanced)
            .resolve();
        assert_eq!(balanced.fps, 30);
        assert_eq!(balanced.max_fps, 144);
        assert_eq!(balanced.target_bitrate_bps, 4_080_000);
        assert_eq!(balanced.max_bitrate_bps, 31_000_000);
    }

    #[test]
    fn fps_is_clamped_to_supported_range() {
        let zero = VideoSettings::default().with_fps(0).resolve();
        assert_eq!(zero.max_fps, 1);
        assert_eq!(zero.fps, 1);
        assert_eq!(zero.min_fps, 1);
        assert_eq!(
            zero.target_bitrate_bps,
            bitrate_budget(Resolution::R1920x1080, 1)
        );

        let huge = VideoSettings::default().with_fps(100_000).resolve();
        assert_eq!(huge.max_fps, MAX_FPS);
        assert_eq!(huge.fps, MAX_FPS);
        assert_eq!(
            huge.target_bitrate_bps,
            bitrate_budget(Resolution::R1920x1080, MAX_FPS)
        );
    }

    #[test]
    fn lan_hd_raises_target_and_cap_within_10_to_100_mbps() {
        let base = VideoSettings::default().resolve();
        assert_eq!(base.max_bitrate_bps, 10_000_000);

        let lan50 = base.with_lan_hd(LanHd::new(50));
        assert_eq!(lan50.target_bitrate_bps, 50_000_000);
        assert_eq!(lan50.max_bitrate_bps, 50_000_000);
        assert_eq!(lan50.min_bitrate_bps, 300_000);
        assert_eq!(lan50.resolution, Resolution::R1920x1080);
        assert_eq!(lan50.fps, 30);

        // 10 Mbps 刚好抬高默认 1080p30（8.5/10）到 10 Mbps。
        let lan10 = base.with_lan_hd(LanHd::new(10));
        assert_eq!(lan10.target_bitrate_bps, 10_000_000);
        assert_eq!(lan10.max_bitrate_bps, 10_000_000);

        // 不会降低原本更高的上限：4K144 高画质上限 99.1 Mbps。
        let uhd = VideoSettings::default()
            .with_resolution(Resolution::R3840x2160)
            .with_fps(144)
            .resolve();
        assert_eq!(uhd.max_bitrate_bps, 99_100_000);
        let uhd_lan = uhd.with_lan_hd(LanHd::new(50));
        assert_eq!(uhd_lan.target_bitrate_bps, 77_500_000);
        assert_eq!(uhd_lan.max_bitrate_bps, 99_100_000);

        // 小档位（300 kbps 地板原本被用户目标压低）开 LAN 高清后地板回到 300 kbps。
        let tiny = VideoSettings::default()
            .with_resolution(Resolution::R320x180)
            .with_fps(15)
            .with_quality(QualityPreset::Low)
            .resolve();
        assert_eq!(tiny.min_bitrate_bps, 45_000);
        let tiny_lan = tiny.with_lan_hd(LanHd::new(10));
        assert_eq!(tiny_lan.target_bitrate_bps, 10_000_000);
        assert_eq!(tiny_lan.max_bitrate_bps, 10_000_000);
        assert_eq!(tiny_lan.min_bitrate_bps, 300_000);
    }

    #[test]
    fn lan_hd_clamps_and_exposes_steps() {
        assert_eq!(LanHd::new(1).bitrate_mbps(), 10);
        assert_eq!(LanHd::new(1000).bitrate_mbps(), 100);
        assert_eq!(LanHd::new(35).bitrate_mbps(), 35);
        assert_eq!(LanHd::new(35).bitrate_bps(), 35_000_000);
        assert_eq!(LanHd::STEPS_MBPS, [10, 15, 20, 30, 50, 80, 100]);
        assert_eq!(LanHd::from_step(0).map(LanHd::bitrate_mbps), Some(10));
        assert_eq!(LanHd::from_step(6).map(LanHd::bitrate_mbps), Some(100));
        assert_eq!(LanHd::from_step(7), None);
        assert_eq!(LanHd::MIN_MBPS, 10);
        assert_eq!(LanHd::MAX_MBPS, 100);
    }

    #[test]
    fn resolution_helpers() {
        assert_eq!(Resolution::R1920x1080.width(), 1920);
        assert_eq!(Resolution::R1920x1080.height(), 1080);
        assert_eq!(Resolution::R1920x1080.pixels(), 2_073_600);
        assert_eq!(Resolution::R1920x1080.label(), "1920x1080");
        assert_eq!(Resolution::R1920x1080.to_string(), "1920x1080");
        assert_eq!(
            Resolution::from_dimensions(1280, 720),
            Some(Resolution::R1280x720)
        );
        assert_eq!(Resolution::from_dimensions(1366, 768), None);
        assert_eq!(
            Resolution::nearest_at_most(1366, 768),
            Resolution::R1280x720
        );
        assert_eq!(Resolution::nearest_at_most(5000, 3000), Resolution::MAX);
        assert_eq!(Resolution::nearest_at_most(100, 100), Resolution::MIN);
        assert_eq!(
            Resolution::R1280x720.downgrade(),
            Some(Resolution::R960x540)
        );
        assert_eq!(Resolution::R320x180.downgrade(), None);
        assert_eq!(
            Resolution::R1920x1080.upgrade(),
            Some(Resolution::R2560x1440)
        );
        assert_eq!(Resolution::R3840x2160.upgrade(), None);
        assert!(Resolution::R1280x720 < Resolution::R1920x1080);
    }

    #[test]
    fn video_settings_json_roundtrip_and_partial_defaults() {
        let settings = VideoSettings::default()
            .with_quality(QualityPreset::Medium)
            .with_fps(60)
            .with_preference(Preference::FrameRate)
            .with_resolution(Resolution::R2560x1440);
        let json = serde_json::to_string(&settings).expect("serialize");
        assert!(json.contains("\"resolution\":\"2560x1440\""), "{json}");
        assert!(json.contains("\"preference\":\"frame_rate\""), "{json}");
        let back: VideoSettings = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, settings);

        // 部分字段缺省时回落到默认（1080p30 高清/画质优先）。
        let partial: VideoSettings =
            serde_json::from_str(r#"{"fps":60,"preference":"balanced"}"#).expect("partial");
        assert_eq!(partial.fps, 60);
        assert_eq!(partial.preference, Preference::Balanced);
        assert_eq!(partial.quality, QualityPreset::High);
        assert_eq!(partial.resolution, Resolution::R1920x1080);
    }
}
