// SPDX-License-Identifier: AGPL-3.0-or-later
//! OpenH264 软件编解码封装（`openh264 0.9`，`source` 特性，BSD-2）。
//!
//! - 输入：YUV420（I420）帧 [`YuvFrame`]，要求宽高为正偶数；
//! - 编码输出：Annex-B（`00 00 00 01` 起始码 + NAL）[`EncodedFrame`]；
//! - 解码输出：同尺寸的 I420 [`YuvFrame`]（内部按 stride 拷成紧凑平面）；
//! - 低延迟设置：`ScreenContentRealTime` + `RC_BITRATE_MODE`、无 B 帧、单线程、
//!   首帧/重建后首帧为 IDR；默认 H.264 High profile，可切 Main/Baseline。
//!
//! # 运行时改码率/帧率/分辨率的限制（重要）
//!
//! `openh264 0.9.10` 的公开安全 API 只能在**创建/重建编码器**时设置码率、帧率、
//! 分辨率（`EncoderConfig` 仅在首次编码或尺寸变化时下发）；没有公开的逐帧
//! `SetOption` 安全接口（`raw_api()` 是 `unsafe`，本 crate 禁用 `unsafe_code`）。
//!
//! 因此 [`VideoEncoder::set_bitrate`] / [`VideoEncoder::set_fps`] /
//! [`VideoEncoder::set_resolution`] / [`VideoEncoder::apply_qos_target`] 的实现是
//! **重建编码器**：
//!
//! - 重建后的下一帧一定是 IDR（带 SPS/PPS），调用方应把它当作关键帧发给对端；
//! - 重建会丢弃旧参考帧，因此不会产生依赖旧帧的 P 帧；
//! - 每次重建有少量初始化开销；QoS 只在档位变化时调用，不会每帧重建。
//!
//! 真实硬件编码（NVENC/VideoToolbox/MediaCodec 等）与采集不在本 crate 范围内。

use openh264::OpenH264API;
use openh264::decoder::{DecodedYUV, Decoder};
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig as OpenH264Config, FrameRate, FrameType,
    IntraFramePeriod, Profile, RateControlMode, SpsPpsStrategy, UsageType, VuiConfig,
};
use openh264::formats::YUVSource;
use serde::{Deserialize, Serialize};

use crate::error::MediaError;
use crate::qos::QosTarget;
use crate::quality::{MAX_FPS, Resolution, ResolvedSettings};

/// OpenH264 允许的最大横向/纵向尺寸（见 openh264 文档：3840×2160 或 2160×3840）。
const MAX_ENCODER_LONG_EDGE: u32 = 3840;
const MAX_ENCODER_SHORT_EDGE: u32 = 2160;
/// 本封装允许的最大目标码率（1 Gbps；OpenH264 内部用 i32，足够）。
const MAX_ENCODER_BITRATE_BPS: u32 = 1_000_000_000;

/// H.264 profile（默认 High；与浏览器/硬件解码器互通有问题时可切 Baseline/Main）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum H264Profile {
    /// Constrained Baseline 兼容性最好（WebRTC 默认协商档）。
    Baseline,
    /// Main profile。
    Main,
    /// High profile（默认，压缩效率更好）。
    #[default]
    High,
}

impl H264Profile {
    const fn to_openh264(self) -> Profile {
        match self {
            Self::Baseline => Profile::Baseline,
            Self::Main => Profile::Main,
            Self::High => Profile::High,
        }
    }
}

/// 编码器配置：分辨率、帧率、目标码率 + 关键帧/跳帧/profile 选项。
///
/// 用 [`VideoEncoderConfig::new`] 得到默认选项（周期关键帧 0=由 OpenH264 决定、
/// 允许跳帧、High profile），再按需用 `with_*` 覆盖。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoEncoderConfig {
    /// 宽度（像素，正偶数）。
    pub width: u32,
    /// 高度（像素，正偶数）。
    pub height: u32,
    /// 目标帧率（1–240）。
    pub fps: u32,
    /// 目标码率（bps，1–1 Gbps）。
    pub bitrate_bps: u32,
    /// 周期关键帧间隔（帧数）；0 表示交给 OpenH264（首帧/场景切换）。
    pub keyframe_interval_frames: u32,
    /// 是否允许编码器为达码率跳帧（默认 true；跳过的帧 `kind == Skipped`）。
    pub skip_frames: bool,
    /// H.264 profile。
    pub profile: H264Profile,
}

impl VideoEncoderConfig {
    /// 构造默认编码器配置：`width, height, fps, bitrate_bps`。
    #[must_use]
    pub const fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Self {
        Self {
            width,
            height,
            fps,
            bitrate_bps,
            keyframe_interval_frames: 0,
            skip_frames: true,
            profile: H264Profile::High,
        }
    }

    /// 从解析后的画面设置构造（初始目标码率、初始帧率、所选分辨率）。
    #[must_use]
    pub fn from_resolved(resolved: &ResolvedSettings) -> Self {
        let bitrate_bps = u32::try_from(resolved.target_bitrate_bps).unwrap_or(u32::MAX);
        Self::new(
            resolved.resolution.width(),
            resolved.resolution.height(),
            resolved.fps,
            bitrate_bps,
        )
    }

    /// 设置目标码率（bps）。
    #[must_use]
    pub const fn with_bitrate_bps(mut self, bitrate_bps: u32) -> Self {
        self.bitrate_bps = bitrate_bps;
        self
    }

    /// 设置帧率。
    #[must_use]
    pub const fn with_fps(mut self, fps: u32) -> Self {
        self.fps = fps;
        self
    }

    /// 设置分辨率（同时更新宽高）。
    #[must_use]
    pub const fn with_resolution(mut self, resolution: Resolution) -> Self {
        self.width = resolution.width();
        self.height = resolution.height();
        self
    }

    /// 设置周期关键帧间隔（帧数；0 = 交给 OpenH264）。
    #[must_use]
    pub const fn with_keyframe_interval_frames(mut self, frames: u32) -> Self {
        self.keyframe_interval_frames = frames;
        self
    }

    /// 设置是否允许编码器跳帧。
    #[must_use]
    pub const fn with_skip_frames(mut self, skip_frames: bool) -> Self {
        self.skip_frames = skip_frames;
        self
    }

    /// 设置 H.264 profile。
    #[must_use]
    pub const fn with_profile(mut self, profile: H264Profile) -> Self {
        self.profile = profile;
        self
    }

    /// 校验配置（I420 需要偶数宽高；尺寸不超过 OpenH264 上限；fps/码率在合理范围）。
    ///
    /// # Errors
    ///
    /// 返回 [`MediaError::InvalidConfig`]。
    pub fn validate(&self) -> Result<(), MediaError> {
        if self.width == 0 || self.height == 0 {
            return Err(MediaError::InvalidConfig(format!(
                "宽高必须为正：{}x{}",
                self.width, self.height
            )));
        }
        if !self.width.is_multiple_of(2) || !self.height.is_multiple_of(2) {
            return Err(MediaError::InvalidConfig(format!(
                "YUV420 要求宽高为偶数：{}x{}",
                self.width, self.height
            )));
        }
        if self.width.max(self.height) > MAX_ENCODER_LONG_EDGE
            || self.width.min(self.height) > MAX_ENCODER_SHORT_EDGE
        {
            return Err(MediaError::InvalidConfig(format!(
                "分辨率 {}x{} 超过 OpenH264 上限（3840×2160 / 2160×3840）",
                self.width, self.height
            )));
        }
        if self.fps == 0 || self.fps > MAX_FPS {
            return Err(MediaError::InvalidConfig(format!(
                "帧率必须在 1..={MAX_FPS}：{}",
                self.fps
            )));
        }
        if self.bitrate_bps == 0 || self.bitrate_bps > MAX_ENCODER_BITRATE_BPS {
            return Err(MediaError::InvalidConfig(format!(
                "码率必须在 1..={MAX_ENCODER_BITRATE_BPS} bps：{}",
                self.bitrate_bps
            )));
        }
        Ok(())
    }
}

/// 一帧 YUV420（I420）平面数据：`Y = w×h`，`U/V = (w/2)×(h/2)`，紧凑无 padding。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YuvFrame {
    /// 宽度（正偶数）。
    pub width: usize,
    /// 高度（正偶数）。
    pub height: usize,
    /// 亮度平面，长度 `width × height`。
    pub y: Vec<u8>,
    /// U 平面，长度 `(width/2) × (height/2)`。
    pub u: Vec<u8>,
    /// V 平面，长度 `(width/2) × (height/2)`。
    pub v: Vec<u8>,
}

impl YuvFrame {
    /// 从平面数据构造并校验。
    ///
    /// # Errors
    ///
    /// 尺寸非法或平面长度不匹配时返回 [`MediaError::InvalidFrame`]。
    pub fn new(
        width: usize,
        height: usize,
        y: Vec<u8>,
        u: Vec<u8>,
        v: Vec<u8>,
    ) -> Result<Self, MediaError> {
        let frame = Self {
            width,
            height,
            y,
            u,
            v,
        };
        frame.validate()?;
        Ok(frame)
    }

    /// 校验尺寸与各平面长度。
    ///
    /// # Errors
    ///
    /// 尺寸非法或平面长度不匹配时返回 [`MediaError::InvalidFrame`]。
    pub fn validate(&self) -> Result<(), MediaError> {
        if self.width == 0 || self.height == 0 {
            return Err(MediaError::InvalidFrame(format!(
                "宽高必须为正：{}x{}",
                self.width, self.height
            )));
        }
        if !self.width.is_multiple_of(2) || !self.height.is_multiple_of(2) {
            return Err(MediaError::InvalidFrame(format!(
                "YUV420 要求宽高为偶数：{}x{}",
                self.width, self.height
            )));
        }
        let (chroma_width, chroma_height) = (self.width / 2, self.height / 2);
        if self.y.len() != self.width * self.height {
            return Err(MediaError::InvalidFrame(format!(
                "Y 平面长度 {} 应为 {}",
                self.y.len(),
                self.width * self.height
            )));
        }
        let expected_chroma = chroma_width * chroma_height;
        if self.u.len() != expected_chroma || self.v.len() != expected_chroma {
            return Err(MediaError::InvalidFrame(format!(
                "U/V 平面长度 {}/{} 应为 {expected_chroma}",
                self.u.len(),
                self.v.len()
            )));
        }
        Ok(())
    }

    /// 尺寸 `(width, height)`。
    #[must_use]
    pub const fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// 生成测试渐变图案（行渐变 + 随 `phase` 移动的波纹），U/V 中性 128。
    ///
    /// 与旧 `sglink-ui/src/video.rs` 的 `test_pattern` 同一思路，用于离线验证链路。
    ///
    /// # Panics
    ///
    /// `width`/`height` 非正或为奇数时 panic（测试辅助函数，不做错误处理）。
    #[must_use]
    pub fn test_pattern(width: usize, height: usize, phase: u32) -> Self {
        assert!(
            width > 0 && height > 0 && width.is_multiple_of(2) && height.is_multiple_of(2),
            "test_pattern 需要正的偶数宽高，得到 {width}x{height}"
        );
        let mut y = vec![0u8; width * height];
        for row in 0..height {
            let base = (row * 255 / height) as i32;
            for col in 0..width {
                let wave = ((col as u32 + phase * 4) % 64) as i32 - 32;
                y[row * width + col] = (base + wave).clamp(0, 255) as u8;
            }
        }
        let (chroma_width, chroma_height) = (width / 2, height / 2);
        Self {
            width,
            height,
            y,
            u: vec![128u8; chroma_width * chroma_height],
            v: vec![128u8; chroma_width * chroma_height],
        }
    }

    /// 生成确定性伪随机噪声帧（高熵、帧间变化大），用于验证码率设置/编码压力。
    ///
    /// # Panics
    ///
    /// `width`/`height` 非正或为奇数时 panic（测试辅助函数，不做错误处理）。
    #[must_use]
    pub fn noise_pattern(width: usize, height: usize, seed: u32) -> Self {
        assert!(
            width > 0 && height > 0 && width.is_multiple_of(2) && height.is_multiple_of(2),
            "noise_pattern 需要正的偶数宽高，得到 {width}x{height}"
        );
        let mut state = seed
            .wrapping_mul(0x9E37_79B9)
            .wrapping_add(0x7F4A_7C15)
            .wrapping_add(0x1234_5678);
        let mut y = vec![0u8; width * height];
        for value in &mut y {
            *value = xorshift32(&mut state);
        }
        let (chroma_width, chroma_height) = (width / 2, height / 2);
        let mut u = vec![0u8; chroma_width * chroma_height];
        let mut v = vec![0u8; chroma_width * chroma_height];
        for value in &mut u {
            *value = xorshift32(&mut state);
        }
        for value in &mut v {
            *value = xorshift32(&mut state);
        }
        Self {
            width,
            height,
            y,
            u,
            v,
        }
    }
}

fn xorshift32(state: &mut u32) -> u8 {
    let mut value = *state;
    value ^= value << 13;
    value ^= value >> 17;
    value ^= value << 5;
    *state = value;
    (value >> 24) as u8
}

impl YUVSource for YuvFrame {
    fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn strides(&self) -> (usize, usize, usize) {
        // 紧凑 I420：Y stride = width，U/V stride = width/2。
        (self.width, self.width / 2, self.width / 2)
    }

    fn y(&self) -> &[u8] {
        &self.y
    }

    fn u(&self) -> &[u8] {
        &self.u
    }

    fn v(&self) -> &[u8] {
        &self.v
    }
}

/// 编码输出帧类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodedFrameKind {
    /// 关键帧（IDR/I，带 SPS/PPS；可直接作为请求关键帧的响应）。
    Keyframe,
    /// 前向预测帧（P，依赖之前的关键帧/参考帧）。
    Delta,
    /// 编码器为达码率跳过的帧（`data` 通常为空，不应发送）。
    Skipped,
}

/// 一帧编码结果：Annex-B 字节流 + 类型/序号/尺寸。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    /// Annex-B 码流（`00 00 00 01` / `00 00 01` 起始码分隔的 NAL 单元）。
    pub data: Vec<u8>,
    /// 帧类型（关键帧 / 增量帧 / 跳过）。
    pub kind: EncodedFrameKind,
    /// 从 0 开始的单调帧序号（重建编码器后继续递增）。
    pub frame_index: u64,
    /// 编码宽（像素）。
    pub width: u32,
    /// 编码高（像素）。
    pub height: u32,
}

impl EncodedFrame {
    /// 是否关键帧（IDR/I）。
    #[must_use]
    pub const fn is_keyframe(&self) -> bool {
        matches!(self.kind, EncodedFrameKind::Keyframe)
    }

    /// 是否被编码器跳过（无码流可发）。
    #[must_use]
    pub const fn is_skipped(&self) -> bool {
        matches!(self.kind, EncodedFrameKind::Skipped)
    }

    /// Annex-B 字节数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// 是否没有码流数据。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Annex-B 字节切片。
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    /// 取出 Annex-B 字节流。
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.data
    }
}

/// OpenH264 编码器封装。
pub struct VideoEncoder {
    config: VideoEncoderConfig,
    inner: Encoder,
    frame_index: u64,
    frames_encoded: u64,
}

impl std::fmt::Debug for VideoEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoEncoder")
            .field("config", &self.config)
            .field("frame_index", &self.frame_index)
            .finish_non_exhaustive()
    }
}

impl VideoEncoder {
    /// 创建编码器（OpenH264 源码内置编码器，`source` 特性）。
    ///
    /// # Errors
    ///
    /// 配置非法或 OpenH264 初始化失败时返回错误。
    pub fn new(config: VideoEncoderConfig) -> Result<Self, MediaError> {
        config.validate()?;
        let inner = build_encoder(&config)?;
        Ok(Self {
            config,
            inner,
            frame_index: 0,
            frames_encoded: 0,
        })
    }

    /// 当前配置。
    #[must_use]
    pub const fn config(&self) -> VideoEncoderConfig {
        self.config
    }

    /// 编码一帧 YUV420 → Annex-B。
    ///
    /// 帧尺寸必须与当前配置一致；尺寸变化请先调用 [`VideoEncoder::set_resolution`]
    /// 或 [`VideoEncoder::reconfigure`]（会重建编码器）。
    ///
    /// # Errors
    ///
    /// 帧非法、尺寸与配置不一致或 OpenH264 编码失败时返回错误。
    pub fn encode(&mut self, frame: &YuvFrame) -> Result<EncodedFrame, MediaError> {
        frame.validate()?;
        if frame.width != self.config.width as usize || frame.height != self.config.height as usize
        {
            return Err(MediaError::InvalidFrame(format!(
                "帧尺寸 {}x{} 与编码器配置 {}x{} 不一致，请先 reconfigure",
                frame.width, frame.height, self.config.width, self.config.height
            )));
        }
        let bitstream = self
            .inner
            .encode(frame)
            .map_err(|error| MediaError::Encode(error.to_string()))?;
        let kind = match bitstream.frame_type() {
            FrameType::IDR | FrameType::I => EncodedFrameKind::Keyframe,
            FrameType::P | FrameType::IPMixed => EncodedFrameKind::Delta,
            FrameType::Skip => EncodedFrameKind::Skipped,
            FrameType::Invalid => {
                return Err(MediaError::Encode(
                    "OpenH264 返回无效帧类型（编码器未就绪或参数非法）".to_owned(),
                ));
            }
        };
        let data = bitstream.to_vec();
        let frame_index = self.frame_index;
        self.frame_index += 1;
        self.frames_encoded += 1;
        Ok(EncodedFrame {
            data,
            kind,
            frame_index,
            width: self.config.width,
            height: self.config.height,
        })
    }

    /// 编码一帧并直接返回 Annex-B 字节（不关心帧类型/序号时使用）。
    ///
    /// # Errors
    ///
    /// 同 [`VideoEncoder::encode`]。
    pub fn encode_bytes(&mut self, frame: &YuvFrame) -> Result<Vec<u8>, MediaError> {
        Ok(self.encode(frame)?.data)
    }

    /// 请求下一帧输出关键帧（IDR）。
    ///
    /// 尚未编码过任何帧时无需调用：首帧必为 IDR。OpenH264 在调用时若未初始化可能
    /// 不安全工作，因此这里只在至少编码过一帧后转发。
    pub fn force_keyframe(&mut self) {
        if self.frames_encoded > 0 {
            self.inner.force_intra_frame();
        }
    }

    /// 运行时改码率（bps）：**重建编码器**，下一帧为关键帧。
    ///
    /// 限制见模块文档：`openh264 0.9.10` 没有公开的安全运行时 `SetOption`。
    ///
    /// # Errors
    ///
    /// 新码率非法或重建失败时返回错误（失败时保留旧编码器与旧配置）。
    pub fn set_bitrate(&mut self, bitrate_bps: u32) -> Result<(), MediaError> {
        if bitrate_bps == self.config.bitrate_bps {
            return Ok(());
        }
        self.reconfigure(VideoEncoderConfig {
            bitrate_bps,
            ..self.config
        })
    }

    /// 运行时改帧率：**重建编码器**，下一帧为关键帧。
    ///
    /// # Errors
    ///
    /// 新帧率非法或重建失败时返回错误（失败时保留旧编码器与旧配置）。
    pub fn set_fps(&mut self, fps: u32) -> Result<(), MediaError> {
        if fps == self.config.fps {
            return Ok(());
        }
        self.reconfigure(VideoEncoderConfig { fps, ..self.config })
    }

    /// 运行时改分辨率：**重建编码器**，下一帧为关键帧。
    ///
    /// # Errors
    ///
    /// 分辨率非法或重建失败时返回错误（失败时保留旧编码器与旧配置）。
    pub fn set_resolution(&mut self, resolution: Resolution) -> Result<(), MediaError> {
        let width = resolution.width();
        let height = resolution.height();
        if width == self.config.width && height == self.config.height {
            return Ok(());
        }
        self.reconfigure(VideoEncoderConfig {
            width,
            height,
            ..self.config
        })
    }

    /// 用新配置重建编码器（先构建新编码器，成功后才替换；失败保留旧编码器）。
    ///
    /// 重建后 `frame_index` 继续递增（保持流内单调），下一帧为关键帧。
    ///
    /// # Errors
    ///
    /// 配置非法或 OpenH264 初始化失败时返回错误。
    pub fn reconfigure(&mut self, config: VideoEncoderConfig) -> Result<(), MediaError> {
        config.validate()?;
        let inner = build_encoder(&config)?;
        self.inner = inner;
        self.config = config;
        self.frames_encoded = 0;
        Ok(())
    }

    /// 应用 QoS 建议目标（分辨率/帧率/目标码率）；只有变化时才重建编码器。
    ///
    /// 返回 `Ok(true)` 表示已重建（下一帧为关键帧），`Ok(false)` 表示无需改动。
    ///
    /// # Errors
    ///
    /// 目标无法编码或重建失败时返回错误（失败时保留旧编码器）。
    pub fn apply_qos_target(&mut self, target: QosTarget) -> Result<bool, MediaError> {
        let bitrate_bps = u32::try_from(target.target_bitrate_bps).unwrap_or(u32::MAX);
        let config = VideoEncoderConfig {
            width: target.resolution.width(),
            height: target.resolution.height(),
            fps: target.fps,
            bitrate_bps,
            ..self.config
        };
        if config == self.config {
            return Ok(false);
        }
        self.reconfigure(config)?;
        Ok(true)
    }
}

fn build_encoder(config: &VideoEncoderConfig) -> Result<Encoder, MediaError> {
    let openh264_config = OpenH264Config::new()
        .bitrate(BitRate::from_bps(config.bitrate_bps))
        .max_frame_rate(FrameRate::from_hz(config.fps as f32))
        .usage_type(UsageType::ScreenContentRealTime)
        .rate_control_mode(RateControlMode::Bitrate)
        .complexity(Complexity::Medium)
        .profile(config.profile.to_openh264())
        .skip_frames(config.skip_frames)
        .intra_frame_period(IntraFramePeriod::from_num_frames(
            config.keyframe_interval_frames,
        ))
        .sps_pps_strategy(SpsPpsStrategy::ConstantId)
        .scene_change_detect(true)
        // ScreenContentRealTime 下 OpenH264 不支持 AQ/背景检测（会自动关掉），显式关闭避免告警。
        .adaptive_quantization(false)
        .background_detection(false)
        .num_threads(1)
        .vui(VuiConfig::bt709());
    Encoder::with_api_config(OpenH264API::from_source(), openh264_config)
        .map_err(|error| MediaError::Encode(format!("创建 OpenH264 编码器失败: {error}")))
}

/// OpenH264 解码器封装：Annex-B → YUV420（I420）。
pub struct VideoDecoder {
    inner: Decoder,
}

impl std::fmt::Debug for VideoDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoDecoder").finish_non_exhaustive()
    }
}

impl VideoDecoder {
    /// 创建解码器。
    ///
    /// # Errors
    ///
    /// OpenH264 解码器初始化失败时返回错误。
    pub fn new() -> Result<Self, MediaError> {
        let inner = Decoder::new()
            .map_err(|error| MediaError::Decode(format!("创建 OpenH264 解码器失败: {error}")))?;
        Ok(Self { inner })
    }

    /// 解码一个 Annex-B 访问单元（可含 SPS/PPS/IDR 或多帧）。
    ///
    /// - 返回 `Ok(Some(frame))`：解出一帧 YUV420；
    /// - 返回 `Ok(None)`：输入为空或需要更多数据（例如只收到 SPS/PPS）；
    /// - 返回 `Err`：码流损坏/解码失败。
    ///
    /// # Errors
    ///
    /// OpenH264 解码失败时返回 [`MediaError::Decode`]。
    pub fn decode(&mut self, annex_b: &[u8]) -> Result<Option<YuvFrame>, MediaError> {
        if annex_b.is_empty() {
            return Ok(None);
        }
        let decoded = self
            .inner
            .decode(annex_b)
            .map_err(|error| MediaError::Decode(error.to_string()))?;
        Ok(decoded.as_ref().map(yuv_from_decoded))
    }

    /// 刷出解码器内部剩余帧（流结束/需要强制输出时调用）。
    ///
    /// # Errors
    ///
    /// OpenH264 flush 失败时返回 [`MediaError::Decode`]。
    pub fn flush(&mut self) -> Result<Vec<YuvFrame>, MediaError> {
        let frames = self
            .inner
            .flush_remaining()
            .map_err(|error| MediaError::Decode(error.to_string()))?;
        Ok(frames.iter().map(yuv_from_decoded).collect())
    }
}

fn yuv_from_decoded(decoded: &DecodedYUV<'_>) -> YuvFrame {
    let (width, height) = decoded.dimensions();
    let (stride_y, stride_u, stride_v) = decoded.strides();
    let (chroma_width, chroma_height) = decoded.dimensions_uv();
    YuvFrame {
        width,
        height,
        y: copy_plane(decoded.y(), stride_y, width, height),
        u: copy_plane(decoded.u(), stride_u, chroma_width, chroma_height),
        v: copy_plane(decoded.v(), stride_v, chroma_width, chroma_height),
    }
}

/// 把带 stride/padding 的解码平面拷成紧凑平面。
fn copy_plane(source: &[u8], stride: usize, width: usize, height: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(width * height);
    for row in 0..height {
        let start = row * stride;
        out.extend_from_slice(&source[start..start + width]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quality::VideoSettings;

    fn annexb_nal_types(data: &[u8]) -> Vec<u8> {
        let mut types = Vec::new();
        let mut index = 0usize;
        while index + 3 < data.len() {
            if data[index] == 0 && data[index + 1] == 0 && data[index + 2] == 1 {
                let header = index + 3;
                if header < data.len() {
                    types.push(data[header] & 0x1F);
                }
                index = header;
            } else {
                index += 1;
            }
        }
        types
    }

    fn luma_mae(left: &YuvFrame, right: &YuvFrame) -> f64 {
        assert_eq!(left.y.len(), right.y.len());
        let total: u64 = left
            .y
            .iter()
            .zip(&right.y)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        total as f64 / left.y.len() as f64
    }

    #[test]
    fn single_frame_roundtrip_keeps_dimensions_and_luma() {
        let (width, height) = (320usize, 240usize);
        let frame = YuvFrame::test_pattern(width, height, 7);
        let mut encoder = VideoEncoder::new(VideoEncoderConfig::new(
            width as u32,
            height as u32,
            30,
            1_000_000,
        ))
        .expect("encoder");
        let packet = encoder.encode(&frame).expect("encode");
        assert!(packet.is_keyframe(), "首帧必须是关键帧");
        assert!(!packet.is_empty(), "编码输出不应为空");
        assert_eq!((packet.width, packet.height), (width as u32, height as u32));
        assert_eq!(packet.frame_index, 0);

        // Annex-B：起始码 + SPS(7)/PPS(8)/IDR(5)。
        let types = annexb_nal_types(&packet.data);
        assert!(types.contains(&7), "缺少 SPS，NAL 类型: {types:?}");
        assert!(types.contains(&8), "缺少 PPS，NAL 类型: {types:?}");
        assert!(types.contains(&5), "缺少 IDR，NAL 类型: {types:?}");

        let mut decoder = VideoDecoder::new().expect("decoder");
        let decoded = decoder
            .decode(&packet.data)
            .expect("decode")
            .expect("首帧应可解出");
        assert_eq!((decoded.width, decoded.height), (width, height));
        assert_eq!(decoded.y.len(), width * height);
        assert_eq!(decoded.u.len(), width / 2 * (height / 2));
        assert_eq!(decoded.v.len(), width / 2 * (height / 2));
        let mae = luma_mae(&frame, &decoded);
        assert!(mae < 20.0, "解码亮度与输入的 MAE 过大: {mae}");
    }

    #[test]
    fn multi_frame_roundtrip_has_delta_frames_and_decodes_every_frame() {
        let (width, height) = (320usize, 240usize);
        let mut encoder = VideoEncoder::new(
            VideoEncoderConfig::new(width as u32, height as u32, 30, 1_500_000)
                .with_skip_frames(false),
        )
        .expect("encoder");
        let mut decoder = VideoDecoder::new().expect("decoder");

        let mut keyframes = 0usize;
        let mut deltas = 0usize;
        for phase in 0..12u32 {
            let frame = YuvFrame::test_pattern(width, height, phase);
            let packet = encoder.encode(&frame).expect("encode");
            assert_eq!(packet.frame_index, u64::from(phase));
            match packet.kind {
                EncodedFrameKind::Keyframe => keyframes += 1,
                EncodedFrameKind::Delta => deltas += 1,
                EncodedFrameKind::Skipped => panic!("skip_frames=false 不应跳帧"),
            }
            let decoded = decoder
                .decode(&packet.data)
                .expect("decode")
                .expect("每一帧都应解出");
            assert_eq!((decoded.width, decoded.height), (width, height));
        }
        assert!(keyframes >= 1, "至少首帧应为关键帧");
        assert!(deltas >= 1, "12 帧里应出现增量帧");
    }

    #[test]
    fn higher_bitrate_produces_larger_bitstream_on_noisy_content() {
        // 720p 起 OpenH264 的 RC_BITRATE_MODE 对噪声内容稳定（低分辨率 + 高码率 + 纯噪声
        // 会触发 OpenH264 内部 Native:3 错误，见 README「限制」）。
        let (width, height) = (1280usize, 720usize);
        let low_config = VideoEncoderConfig::new(width as u32, height as u32, 30, 300_000);
        let high_config = VideoEncoderConfig::new(width as u32, height as u32, 30, 4_000_000);
        let mut low = VideoEncoder::new(low_config).expect("low encoder");
        let mut high = VideoEncoder::new(high_config).expect("high encoder");

        let mut low_total = 0usize;
        let mut high_total = 0usize;
        for seed in 0..30u32 {
            let frame = YuvFrame::noise_pattern(width, height, seed);
            low_total += low.encode(&frame).expect("low encode").len();
            high_total += high.encode(&frame).expect("high encode").len();
        }
        assert!(low_total > 0 && high_total > 0);
        assert!(
            high_total > low_total * 2,
            "高码率输出应明显大于低码率：low={low_total} high={high_total}"
        );
    }

    #[test]
    fn force_keyframe_emits_an_idr_on_demand() {
        let (width, height) = (320usize, 240usize);
        let mut encoder = VideoEncoder::new(
            VideoEncoderConfig::new(width as u32, height as u32, 30, 1_000_000)
                .with_skip_frames(false),
        )
        .expect("encoder");
        let mut decoder = VideoDecoder::new().expect("decoder");

        for phase in 0..3u32 {
            let packet = encoder
                .encode(&YuvFrame::test_pattern(width, height, phase))
                .expect("encode");
            decoder
                .decode(&packet.data)
                .expect("decode")
                .expect("frame");
        }
        encoder.force_keyframe();
        let packet = encoder
            .encode(&YuvFrame::test_pattern(width, height, 3))
            .expect("encode");
        assert_eq!(packet.kind, EncodedFrameKind::Keyframe);
        let types = annexb_nal_types(&packet.data);
        assert!(types.contains(&5), "强制关键帧应含 IDR: {types:?}");
        decoder
            .decode(&packet.data)
            .expect("decode")
            .expect("frame");
    }

    #[test]
    fn set_bitrate_rebuilds_and_next_frame_is_keyframe() {
        let (width, height) = (320usize, 240usize);
        let mut encoder = VideoEncoder::new(
            VideoEncoderConfig::new(width as u32, height as u32, 30, 500_000)
                .with_skip_frames(false),
        )
        .expect("encoder");
        let mut decoder = VideoDecoder::new().expect("decoder");
        let frame = YuvFrame::test_pattern(width, height, 1);
        let first = encoder.encode(&frame).expect("encode");
        decoder.decode(&first.data).expect("decode");
        let second = encoder
            .encode(&YuvFrame::test_pattern(width, height, 2))
            .expect("encode");
        decoder.decode(&second.data).expect("decode");
        assert!(!second.is_keyframe());

        encoder.set_bitrate(2_000_000).expect("set bitrate");
        assert_eq!(encoder.config().bitrate_bps, 2_000_000);
        // 相同码率不重建。
        encoder.set_bitrate(2_000_000).expect("noop set bitrate");

        let third = encoder.encode(&frame).expect("encode after rebuild");
        assert!(third.is_keyframe(), "重建后首帧必须是关键帧");
        assert_eq!(third.frame_index, 2, "帧序号应保持单调");
        let decoded = decoder.decode(&third.data).expect("decode").expect("frame");
        assert_eq!((decoded.width, decoded.height), (width, height));
    }

    #[test]
    fn set_resolution_rebuilds_and_decoder_follows_new_dimensions() {
        let (small_w, small_h) = (320usize, 240usize);
        let mut encoder = VideoEncoder::new(
            VideoEncoderConfig::new(small_w as u32, small_h as u32, 30, 800_000)
                .with_skip_frames(false),
        )
        .expect("encoder");
        let mut decoder = VideoDecoder::new().expect("decoder");

        let first = encoder
            .encode(&YuvFrame::test_pattern(small_w, small_h, 0))
            .expect("encode small");
        let decoded = decoder.decode(&first.data).expect("decode").expect("frame");
        assert_eq!((decoded.width, decoded.height), (small_w, small_h));

        encoder
            .set_resolution(Resolution::R640x360)
            .expect("set resolution");
        assert_eq!(
            (encoder.config().width, encoder.config().height),
            (640, 360)
        );

        // 旧尺寸帧会被拒绝，必须先 reconfigure。
        let stale = encoder.encode(&YuvFrame::test_pattern(small_w, small_h, 1));
        assert!(matches!(stale, Err(MediaError::InvalidFrame(_))));

        let resized = encoder
            .encode(&YuvFrame::test_pattern(640, 360, 1))
            .expect("encode resized");
        assert!(resized.is_keyframe(), "改分辨率后首帧必须是关键帧");
        let decoded = decoder
            .decode(&resized.data)
            .expect("decode")
            .expect("frame");
        assert_eq!((decoded.width, decoded.height), (640, 360));
    }

    #[test]
    fn apply_qos_target_only_reconfigures_on_change() {
        let mut encoder = VideoEncoder::new(
            VideoEncoderConfig::new(320, 180, 30, 300_000).with_skip_frames(false),
        )
        .expect("encoder");
        let target = QosTarget {
            resolution: Resolution::R640x360,
            fps: 15,
            target_bitrate_bps: 800_000,
        };
        assert!(encoder.apply_qos_target(target).expect("apply"));
        assert_eq!(encoder.config().width, 640);
        assert_eq!(encoder.config().height, 360);
        assert_eq!(encoder.config().fps, 15);
        assert_eq!(encoder.config().bitrate_bps, 800_000);
        let packet = encoder
            .encode(&YuvFrame::test_pattern(640, 360, 0))
            .expect("encode");
        assert!(packet.is_keyframe());
        assert!(!encoder.apply_qos_target(target).expect("noop apply"));
    }

    #[test]
    fn encoder_config_from_resolved_uses_initial_work_point() {
        let resolved = VideoSettings::default().resolve();
        let config = VideoEncoderConfig::from_resolved(&resolved);
        assert_eq!((config.width, config.height), (1920, 1080));
        assert_eq!(config.fps, 30);
        assert_eq!(config.bitrate_bps, 8_500_000);
        assert_eq!(config.profile, H264Profile::High);
        assert!(config.skip_frames);
        assert_eq!(config.keyframe_interval_frames, 0);

        // 平衡 60 FPS：初始 30 FPS、4.08 Mbps（初始工作点，不是 60 FPS 上限）。
        let balanced = VideoSettings::default()
            .with_fps(60)
            .with_preference(crate::quality::Preference::Balanced)
            .resolve();
        let config = VideoEncoderConfig::from_resolved(&balanced);
        assert_eq!(config.fps, 30);
        assert_eq!(config.bitrate_bps, 4_080_000);
    }

    #[test]
    fn invalid_configs_and_frames_are_rejected() {
        assert!(matches!(
            VideoEncoderConfig::new(0, 240, 30, 1_000_000).validate(),
            Err(MediaError::InvalidConfig(_))
        ));
        assert!(matches!(
            VideoEncoderConfig::new(321, 240, 30, 1_000_000).validate(),
            Err(MediaError::InvalidConfig(_))
        ));
        assert!(matches!(
            VideoEncoderConfig::new(3841, 2160, 30, 1_000_000).validate(),
            Err(MediaError::InvalidConfig(_))
        ));
        assert!(matches!(
            VideoEncoderConfig::new(1920, 1080, 0, 1_000_000).validate(),
            Err(MediaError::InvalidConfig(_))
        ));
        assert!(matches!(
            VideoEncoderConfig::new(1920, 1080, 30, 0).validate(),
            Err(MediaError::InvalidConfig(_))
        ));
        assert!(
            VideoEncoderConfig::new(1920, 1080, 30, 8_500_000)
                .validate()
                .is_ok()
        );
        assert!(matches!(
            VideoEncoder::new(VideoEncoderConfig::new(1920, 1080, 30, 0)),
            Err(MediaError::InvalidConfig(_))
        ));

        // 奇数/零尺寸、平面长度错误。
        assert!(matches!(
            YuvFrame::new(3, 2, vec![0; 6], vec![0; 1], vec![0; 1]),
            Err(MediaError::InvalidFrame(_))
        ));
        assert!(matches!(
            YuvFrame::new(2, 2, vec![0; 3], vec![0; 1], vec![0; 1]),
            Err(MediaError::InvalidFrame(_))
        ));
        assert!(matches!(
            YuvFrame::new(2, 2, vec![0; 4], vec![0; 2], vec![0; 1]),
            Err(MediaError::InvalidFrame(_))
        ));
        assert!(YuvFrame::new(2, 2, vec![0; 4], vec![0; 1], vec![0; 1]).is_ok());

        // 帧尺寸与编码器配置不一致。
        let mut encoder =
            VideoEncoder::new(VideoEncoderConfig::new(320, 240, 30, 500_000)).expect("encoder");
        let wrong = YuvFrame::test_pattern(320, 180, 0);
        assert!(matches!(
            encoder.encode(&wrong),
            Err(MediaError::InvalidFrame(_))
        ));
    }

    #[test]
    fn baseline_and_main_profiles_still_roundtrip() {
        for profile in [H264Profile::Baseline, H264Profile::Main, H264Profile::High] {
            let (width, height) = (320usize, 240usize);
            let mut encoder = VideoEncoder::new(
                VideoEncoderConfig::new(width as u32, height as u32, 30, 800_000)
                    .with_profile(profile)
                    .with_skip_frames(false),
            )
            .unwrap_or_else(|error| panic!("{profile:?} encoder: {error}"));
            let mut decoder = VideoDecoder::new().expect("decoder");
            for phase in 0..3u32 {
                let packet = encoder
                    .encode(&YuvFrame::test_pattern(width, height, phase))
                    .unwrap_or_else(|error| panic!("{profile:?} encode: {error}"));
                let decoded = decoder
                    .decode(&packet.data)
                    .unwrap_or_else(|error| panic!("{profile:?} decode: {error}"))
                    .unwrap_or_else(|| panic!("{profile:?} frame missing"));
                assert_eq!((decoded.width, decoded.height), (width, height));
            }
        }
    }
}
