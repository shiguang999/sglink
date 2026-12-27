// SPDX-License-Identifier: AGPL-3.0-or-later
//! 实时音频处理（WP8d）：**AEC 回声消除 / NS 降噪 / AGC 自动增益 / 高通滤波**，基于
//! WebRTC APM（`webrtc-audio-processing` 2.1，PulseAudio 打包的 C++ 实现）。
//!
//! 双向通话时扬声器播放的远端声音会被麦克风重新采到，形成**回声 / 啸叫**，所以采集端
//! 必须做回声消除：
//!
//! ```text
//! 远端包 ──OpusDecoder/AudioPipe::decode──▶ far-end（扬声器正在播放的 PCM）
//!                                              │
//!                                              │  AecProcessor::process(near, Some(far))
//! 麦克风 ──MicCapture::recv_frame──▶ near-end ─┘──▶ 去回声 / 降噪 / 增益 ──▶ OpusEncoder
//! ```
//!
//! [`AecProcessor`] 包装 [`webrtc_audio_processing::Processor`]，把「交错 `i16`、10 / 20 ms
//! 帧」的接口翻译成 APM 的「非交错 `f32`、固定 10 ms」内部帧：
//!
//! ```
//! use sglink_audio::{AecConfig, AecProcessor, AudioConfig, PcmFrame};
//!
//! let cfg = AudioConfig::mono();
//! let mut aec = AecProcessor::new(AecConfig::voice_mono())?;
//!
//! let near = PcmFrame::silent(cfg)?;                        // 麦克风采到的帧
//! let far = PcmFrame::silent(cfg)?;                         // 扬声器正在播放的远端帧
//! let clean = aec.process_frame(&near, Some(&far))?;        // 回声消除后的采集帧
//! assert_eq!(clean.len(), near.len());
//! # Ok::<(), sglink_audio::AudioError>(())
//! ```
//!
//! ## 用法要点
//!
//! - **far-end 必须先于 near-end 送进来**：本 crate 的 [`AecProcessor::process_into`] 内部
//!   先 `analyze_render_frame(far)` 再 `process_capture_frame(near)`，符合 APM 的时序要求。
//!   远端音频与麦克风不同步（例如解码在另一个线程）时，用 [`AecProcessor::feed_far_end`]
//!   单独喂远端、再用 [`AecProcessor::process_capture`] 只处理采集帧。
//! - **`far_end = None`** 表示当前没有远端播放（纯本地录音 / 对端静音）：此时只做 NS / AGC /
//!   HPF，AEC 退化为「没有参考信号」，不会误消近端语音。
//! - **`stream_delay_ms`**：扬声器 → 麦克风的声学延迟。`None`（默认）让 AEC3 自己估计；
//!   已知设备链路固定延迟（如蓝牙耳机 150 ms）时显式设置收敛更快。
//! - **帧长只支持 10 / 20 ms**（APM 内部固定 10 ms；20 ms 帧自动拆成两个 10 ms 子帧）。
//! - 采样率固定 **48 kHz**（与 Opus / `MicCapture` / `AudioPipe` 一致），声道 1 / 2。
//! - 有状态类型，`&mut self` 串行使用；每路通话一个实例，不要跨线程共享。
//! - `reset()` 丢弃 AEC 已估计的滤波器 / 延迟等状态（保留配置），用于切设备 / 长静音后。

use webrtc_audio_processing::config as apm;
use webrtc_audio_processing::{Config as ApmConfig, Processor};

use crate::config::AudioConfig;
use crate::convert::{f32_to_i16, i16_to_f32};
use crate::error::AudioError;
use crate::frame::PcmFrame;

/// APM 内部帧长（毫秒）：WebRTC 的 AudioProcessing 固定按 10 ms 处理。
pub const APM_FRAME_DURATION_MS: u32 = 10;
/// 本模块支持的帧长（毫秒）。
pub const SUPPORTED_AEC_FRAME_DURATIONS_MS: [u32; 2] = [10, 20];

/// 降噪强度（对应 WebRTC 的 `NoiseSuppressionLevel`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoiseSuppressionLevel {
    /// 轻度抑制（语音失真最小）。
    Low,
    /// 中度抑制（推荐默认）。
    #[default]
    Moderate,
    /// 较强抑制。
    High,
    /// 最强抑制（语音失真最大）。
    VeryHigh,
}

impl From<NoiseSuppressionLevel> for apm::NoiseSuppressionLevel {
    fn from(level: NoiseSuppressionLevel) -> Self {
        match level {
            NoiseSuppressionLevel::Low => Self::Low,
            NoiseSuppressionLevel::Moderate => Self::Moderate,
            NoiseSuppressionLevel::High => Self::High,
            NoiseSuppressionLevel::VeryHigh => Self::VeryHigh,
        }
    }
}

/// AGC 工作模式（对应 WebRTC 的 `GainController1` 模式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgcMode {
    /// 自适应**模拟**增益：需要把系统 / 设备的模拟音量回接给 APM，本 crate 未做耦合，
    /// 未接设备音量控制时**不要用**。
    AdaptiveAnalog,
    /// 自适应**数字**增益（推荐）：没有模拟音量控制时的默认选择，纯数字域调增益。
    #[default]
    AdaptiveDigital,
    /// 固定数字增益：只做压缩（适合输入电平可预测的设备）。
    FixedDigital,
}

impl From<AgcMode> for apm::GainControllerMode {
    fn from(mode: AgcMode) -> Self {
        match mode {
            AgcMode::AdaptiveAnalog => Self::AdaptiveAnalog,
            AgcMode::AdaptiveDigital => Self::AdaptiveDigital,
            AgcMode::FixedDigital => Self::FixedDigital,
        }
    }
}

/// AGC（自动增益控制）参数，对应 WebRTC 的 `GainController1`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgcConfig {
    /// 工作模式（默认 [`AgcMode::AdaptiveDigital`]）。
    pub mode: AgcMode,
    /// 目标峰值电平，单位 dBFs（0..=31，默认 3 ≈ -3 dBFS）。
    pub target_level_dbfs: u8,
    /// 压缩阶段的最大增益（0..=90 dB，默认 9）。
    pub compression_gain_db: u8,
    /// 是否在压缩后硬限幅到目标电平（默认开）。
    pub enable_limiter: bool,
}

impl Default for AgcConfig {
    fn default() -> Self {
        Self {
            mode: AgcMode::AdaptiveDigital,
            target_level_dbfs: 3,
            compression_gain_db: 9,
            enable_limiter: true,
        }
    }
}

impl AgcConfig {
    /// 校验取值范围（`target_level_dbfs ≤ 31`、`compression_gain_db ≤ 90`）。
    fn validate(&self) -> Result<(), AudioError> {
        if self.target_level_dbfs > 31 {
            return Err(AudioError::UnsupportedAudioProcessingConfig(format!(
                "AGC target_level_dbfs {} > 31",
                self.target_level_dbfs
            )));
        }
        if self.compression_gain_db > 90 {
            return Err(AudioError::UnsupportedAudioProcessingConfig(format!(
                "AGC compression_gain_db {} > 90",
                self.compression_gain_db
            )));
        }
        Ok(())
    }
}

/// AEC / NS / AGC 的配置。
///
/// 默认值见 [`AecConfig::voice`]（立体声 48 kHz / 20 ms，AEC + 中度 NS + 数字 AGC + HPF）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AecConfig {
    /// 采样率（Hz）：必须是 48 000。
    pub sample_rate: u32,
    /// 声道数：1 或 2。
    pub channels: u16,
    /// 帧长（毫秒）：10 或 20。
    pub frame_duration_ms: u32,
    /// 是否启用回声消除（AEC3）。
    pub echo_cancellation: bool,
    /// 扬声器 → 麦克风的声学延迟（毫秒）；`None` = 让 AEC3 自动估计。
    pub stream_delay_ms: Option<u16>,
    /// 是否启用降噪及强度；`None` = 关闭。
    pub noise_suppression: Option<NoiseSuppressionLevel>,
    /// 是否启用 AGC；`None` = 关闭。
    pub gain_control: Option<AgcConfig>,
    /// 是否启用高通滤波（去直流 / 低频隆隆声；AEC / NS 也会强制打开）。
    pub high_pass_filter: bool,
}

impl Default for AecConfig {
    fn default() -> Self {
        Self::voice()
    }
}

impl AecConfig {
    /// 只指定帧格式的基础配置（AEC / NS / AGC / HPF **全关**，等价直通）。
    pub const fn new(sample_rate: u32, channels: u16, frame_duration_ms: u32) -> Self {
        Self {
            sample_rate,
            channels,
            frame_duration_ms,
            echo_cancellation: false,
            stream_delay_ms: None,
            noise_suppression: None,
            gain_control: None,
            high_pass_filter: false,
        }
    }

    /// 通话推荐配置：48 kHz / **立体声** / 20 ms，AEC3 + 中度 NS + 数字 AGC + HPF。
    pub const fn voice() -> Self {
        Self::voice_with_channels(2)
    }

    /// 通话推荐配置（单声道麦克风）。
    pub const fn voice_mono() -> Self {
        Self::voice_with_channels(1)
    }

    /// 通话推荐配置的公共构造（内部用）。
    const fn voice_with_channels(channels: u16) -> Self {
        Self {
            sample_rate: crate::config::SAMPLE_RATE,
            channels,
            frame_duration_ms: crate::config::FRAME_DURATION_MS,
            echo_cancellation: true,
            stream_delay_ms: None,
            noise_suppression: Some(NoiseSuppressionLevel::Moderate),
            gain_control: Some(AgcConfig {
                mode: AgcMode::AdaptiveDigital,
                target_level_dbfs: 3,
                compression_gain_db: 9,
                enable_limiter: true,
            }),
            high_pass_filter: true,
        }
    }

    /// 全直通（不做任何处理），便于对比 / 关闭 AEC。
    pub const fn passthrough() -> Self {
        Self::new(
            crate::config::SAMPLE_RATE,
            2,
            crate::config::FRAME_DURATION_MS,
        )
    }

    /// 校验配置：48 kHz、1 / 2 声道、10 / 20 ms 帧、AGC 取值范围。
    ///
    /// # Errors
    ///
    /// - 非 48 kHz → [`AudioError::UnsupportedSampleRate`]；
    /// - 声道数不是 1 / 2 → [`AudioError::UnsupportedChannels`]；
    /// - 帧长不是 10 / 20 ms → [`AudioError::UnsupportedAecFrameDuration`]；
    /// - AGC 参数越界 → [`AudioError::UnsupportedAudioProcessingConfig`]。
    pub fn validate(&self) -> Result<(), AudioError> {
        if self.sample_rate != crate::config::SAMPLE_RATE {
            return Err(AudioError::UnsupportedSampleRate(self.sample_rate));
        }
        if self.channels != 1 && self.channels != 2 {
            return Err(AudioError::UnsupportedChannels(self.channels));
        }
        if !SUPPORTED_AEC_FRAME_DURATIONS_MS.contains(&self.frame_duration_ms) {
            return Err(AudioError::UnsupportedAecFrameDuration(
                self.frame_duration_ms,
            ));
        }
        if let Some(agc) = self.gain_control {
            agc.validate()?;
        }
        Ok(())
    }

    /// 是否「全部子模块关闭」（此时 [`AecProcessor`] 直接直通，不进 APM）。
    #[must_use]
    pub const fn is_passthrough(&self) -> bool {
        !self.echo_cancellation
            && self.noise_suppression.is_none()
            && self.gain_control.is_none()
            && !self.high_pass_filter
    }

    /// 每帧**每声道**样本数（48 kHz / 20 ms → 960）。
    #[must_use]
    pub const fn samples_per_frame(&self) -> usize {
        (self.sample_rate as usize * self.frame_duration_ms as usize) / 1000
    }

    /// 每帧**交错**样本数（每声道样本数 × 声道数）。
    #[must_use]
    pub const fn samples_per_frame_interleaved(&self) -> usize {
        self.samples_per_frame() * self.channels as usize
    }

    /// 一个 APM 内部帧（10 ms）**每声道**的样本数（48 kHz → 480）。
    #[must_use]
    pub const fn chunk_samples(&self) -> usize {
        (self.sample_rate as usize * APM_FRAME_DURATION_MS as usize) / 1000
    }

    /// 一个 APM 内部帧（10 ms）的**交错**样本数。
    #[must_use]
    pub const fn chunk_samples_interleaved(&self) -> usize {
        self.chunk_samples() * self.channels as usize
    }

    /// 等价于 [`AudioConfig`]（采样率 / 声道 / 帧长），用于和 `PcmFrame` 比较。
    #[must_use]
    pub const fn audio_config(&self) -> AudioConfig {
        AudioConfig::new(self.sample_rate, self.channels, self.frame_duration_ms)
    }
}

/// 一次 `process_capture` 之后的 AEC 统计（数值全部来自 WebRTC APM，未做平滑）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AecStats {
    /// ERL = `10·log10(P_far / P_echo)`：远端能量与回声能量的比（越大回声越明显）。
    pub echo_return_loss_db: Option<f64>,
    /// ERLE = `10·log10(P_echo / P_out)`：回声被消除的倍数（越大越好）。
    pub echo_return_loss_enhancement_db: Option<f64>,
    /// 残余回声概率（0..1，越大越可能有回声残留）。
    pub residual_echo_likelihood: Option<f64>,
    /// 最近一段时间内残余回声概率的最大值。
    pub residual_echo_likelihood_recent_max: Option<f64>,
    /// AEC 估计出的扬声器 → 麦克风延迟（毫秒；`None` = 尚未估计出来）。
    pub delay_ms: Option<u32>,
}

impl From<webrtc_audio_processing::Stats> for AecStats {
    fn from(stats: webrtc_audio_processing::Stats) -> Self {
        Self {
            echo_return_loss_db: stats.echo_return_loss,
            echo_return_loss_enhancement_db: stats.echo_return_loss_enhancement,
            residual_echo_likelihood: stats.residual_echo_likelihood,
            residual_echo_likelihood_recent_max: stats.residual_echo_likelihood_recent_max,
            delay_ms: stats.delay_ms,
        }
    }
}

/// 实时音频处理器：AEC（回声消除）+ NS（降噪）+ AGC（自动增益）+ HPF（高通滤波）。
///
/// 一帧输入 → 一帧输出，长度与声道数不变（只做处理，不做重采样 / 重分帧）；20 ms 帧在
/// 内部拆成两个 10 ms 子帧送进 APM。
///
/// 有状态（AEC 滤波器、延迟估计、AGC 增益都是跨帧状态），`&mut self` 串行使用。
#[derive(Debug)]
pub struct AecProcessor {
    /// WebRTC APM 实例（`Processor` 本身是 `Send + Sync`，这里仍独占使用）。
    processor: Processor,
    /// 当前配置。
    config: AecConfig,
    /// 复用的近端（采集）子帧缓冲：`channels × 480` 个 `f32`。
    near_frame: Vec<Vec<f32>>,
    /// 复用的远端（播放）子帧缓冲：`channels × 480` 个 `f32`。
    far_frame: Vec<Vec<f32>>,
}

impl AecProcessor {
    /// 按配置创建处理器（会校验配置并初始化 APM）。
    ///
    /// # Errors
    ///
    /// 配置非法 → [`AudioError::UnsupportedSampleRate`] / [`AudioError::UnsupportedChannels`] /
    /// [`AudioError::UnsupportedAecFrameDuration`] / [`AudioError::UnsupportedAudioProcessingConfig`]；
    /// WebRTC 初始化失败 → [`AudioError::AudioProcessing`]。
    pub fn new(config: AecConfig) -> Result<Self, AudioError> {
        config.validate()?;
        let processor =
            Processor::new(config.sample_rate).map_err(|error| AudioError::AudioProcessing {
                operation: "processor_create",
                source: error,
            })?;
        processor.set_config(build_apm_config(&config));

        let chunk = config.chunk_samples();
        let near_frame = vec![vec![0.0_f32; chunk]; config.channels as usize];
        let far_frame = vec![vec![0.0_f32; chunk]; config.channels as usize];

        Ok(Self {
            processor,
            config,
            near_frame,
            far_frame,
        })
    }

    /// 当前配置。
    #[must_use]
    pub const fn config(&self) -> AecConfig {
        self.config
    }

    /// 是否直通（所有子模块关闭，`process*` 只做 `i16` 拷贝）。
    #[must_use]
    pub const fn is_passthrough(&self) -> bool {
        self.config.is_passthrough()
    }

    /// 每帧**每声道**样本数。
    #[must_use]
    pub const fn samples_per_frame(&self) -> usize {
        self.config.samples_per_frame()
    }

    /// 每帧**交错**样本数。
    #[must_use]
    pub const fn samples_per_frame_interleaved(&self) -> usize {
        self.config.samples_per_frame_interleaved()
    }

    /// 处理一帧：`near_end`（麦克风）→ 返回新分配的 `Vec<i16>`；`far_end` 为扬声器正在
    /// 播放的远端 PCM（没有远端播放时传 `None`）。
    ///
    /// # Errors
    ///
    /// `near_end` / `far_end` 长度不等于一帧（[`AudioError::InvalidFrameSize`]）；
    /// WebRTC 处理失败（[`AudioError::AudioProcessing`]）。
    pub fn process(
        &mut self,
        near_end: &[i16],
        far_end: Option<&[i16]>,
    ) -> Result<Vec<i16>, AudioError> {
        let mut out = vec![0_i16; self.samples_per_frame_interleaved()];
        self.process_into(near_end, far_end, &mut out)?;
        Ok(out)
    }

    /// 处理一帧到调用方缓冲区；`out.len()` 必须等于一帧的交错样本数。
    ///
    /// 内部顺序：**先**把 `far_end` 作为 render 参考送进 AEC，**再**处理 `near_end`。
    ///
    /// # Errors
    ///
    /// `near_end` / `far_end` / `out` 长度不是一帧 → [`AudioError::InvalidFrameSize`]；
    /// WebRTC 处理失败 → [`AudioError::AudioProcessing`]。
    pub fn process_into(
        &mut self,
        near_end: &[i16],
        far_end: Option<&[i16]>,
        out: &mut [i16],
    ) -> Result<(), AudioError> {
        let frame_samples = self.samples_per_frame_interleaved();
        if near_end.len() != frame_samples {
            return Err(AudioError::InvalidFrameSize {
                expected: frame_samples,
                got: near_end.len(),
            });
        }
        if out.len() != frame_samples {
            return Err(AudioError::InvalidFrameSize {
                expected: frame_samples,
                got: out.len(),
            });
        }
        if let Some(far) = far_end {
            if far.len() != frame_samples {
                return Err(AudioError::InvalidFrameSize {
                    expected: frame_samples,
                    got: far.len(),
                });
            }
            self.feed_far_end(far)?;
        }
        self.process_capture_into(near_end, out)
    }

    /// 只处理采集（近端）一帧 → 新分配的 `Vec<i16>`。远端参考需先前用
    /// [`AecProcessor::feed_far_end`] 喂入；没有远端时 AEC 只做 NS / AGC / HPF。
    ///
    /// # Errors
    ///
    /// 同 [`AecProcessor::process_capture_into`]。
    pub fn process_capture(&mut self, near_end: &[i16]) -> Result<Vec<i16>, AudioError> {
        let mut out = vec![0_i16; self.samples_per_frame_interleaved()];
        self.process_capture_into(near_end, &mut out)?;
        Ok(out)
    }

    /// 只处理采集（近端）一帧到调用方缓冲区。
    ///
    /// # Errors
    ///
    /// `near_end` / `out` 长度不是一帧 → [`AudioError::InvalidFrameSize`]；
    /// WebRTC 处理失败 → [`AudioError::AudioProcessing`]。
    pub fn process_capture_into(
        &mut self,
        near_end: &[i16],
        out: &mut [i16],
    ) -> Result<(), AudioError> {
        let frame_samples = self.samples_per_frame_interleaved();
        if near_end.len() != frame_samples {
            return Err(AudioError::InvalidFrameSize {
                expected: frame_samples,
                got: near_end.len(),
            });
        }
        if out.len() != frame_samples {
            return Err(AudioError::InvalidFrameSize {
                expected: frame_samples,
                got: out.len(),
            });
        }

        if self.config.is_passthrough() {
            out.copy_from_slice(near_end);
            return Ok(());
        }

        let Self {
            processor,
            near_frame,
            ..
        } = self;
        let channels = self.config.channels as usize;
        let chunk_interleaved = self.config.chunk_samples_interleaved();
        for (chunk, out_chunk) in near_end
            .chunks_exact(chunk_interleaved)
            .zip(out.chunks_exact_mut(chunk_interleaved))
        {
            deinterleave(chunk, channels, near_frame);
            processor
                .process_capture_frame(near_frame.iter_mut())
                .map_err(|error| AudioError::AudioProcessing {
                    operation: "process_capture_frame",
                    source: error,
                })?;
            interleave(near_frame, channels, out_chunk);
        }
        Ok(())
    }

    /// 把一个远端（扬声器正在播放）的 10 / 20 ms 帧作为 AEC 参考送进 APM。
    ///
    /// 与 [`AecProcessor::process`] 二选一：`process(near, Some(far))` 已包含本调用；
    /// 远端与采集不在同一节奏时（解码线程 / 播放队列）单独调用本方法。
    ///
    /// # Errors
    ///
    /// `far_end` 长度不是一帧 → [`AudioError::InvalidFrameSize`]；
    /// WebRTC 处理失败 → [`AudioError::AudioProcessing`]。
    pub fn feed_far_end(&mut self, far_end: &[i16]) -> Result<(), AudioError> {
        let frame_samples = self.samples_per_frame_interleaved();
        if far_end.len() != frame_samples {
            return Err(AudioError::InvalidFrameSize {
                expected: frame_samples,
                got: far_end.len(),
            });
        }
        if self.config.is_passthrough() {
            return Ok(());
        }

        let Self {
            processor,
            far_frame,
            ..
        } = self;
        let channels = self.config.channels as usize;
        let chunk_interleaved = self.config.chunk_samples_interleaved();
        for chunk in far_end.chunks_exact(chunk_interleaved) {
            deinterleave(chunk, channels, far_frame);
            // `analyze_render_frame` 不修改传入数据（我们不需要改动扬声器信号）。
            processor
                .analyze_render_frame(far_frame.iter())
                .map_err(|error| AudioError::AudioProcessing {
                    operation: "analyze_render_frame",
                    source: error,
                })?;
        }
        Ok(())
    }

    /// 处理一帧 [`PcmFrame`]（帧格式必须与配置一致）。
    ///
    /// 典型接线：`near` 来自 `MicCapture::recv_frame`，`far` 是即将
    /// `SpeakerPlayback::enqueue_frame` 的远端帧；返回的帧再交给 `AudioPipe::encode_frame`。
    ///
    /// # Errors
    ///
    /// 帧格式与配置不一致 → [`AudioError::ConfigMismatch`]；其余同
    /// [`AecProcessor::process`]。
    pub fn process_frame(
        &mut self,
        near_end: &PcmFrame,
        far_end: Option<&PcmFrame>,
    ) -> Result<PcmFrame, AudioError> {
        let expected = self.config.audio_config();
        if near_end.config() != expected {
            return Err(AudioError::ConfigMismatch {
                expected,
                got: near_end.config(),
            });
        }
        if let Some(far) = far_end {
            if far.config() != expected {
                return Err(AudioError::ConfigMismatch {
                    expected,
                    got: far.config(),
                });
            }
        }
        let processed = self.process(near_end.samples(), far_end.map(PcmFrame::samples))?;
        PcmFrame::new(expected, processed)
    }

    /// 一次采集处理后的 AEC 统计（ERLE、残余回声概率、估计延迟）。
    #[must_use]
    pub fn stats(&self) -> AecStats {
        AecStats::from(self.processor.get_stats())
    }

    /// 丢弃 AEC / AGC / NS 的已估计状态（保留配置）。切设备、长时间静音、重新建链后调用。
    pub fn reset(&mut self) {
        self.processor.reinitialize();
    }

    /// 运行时改「扬声器 → 麦克风」延迟（毫秒）；`None` = 让 AEC3 重新自动估计。
    ///
    /// # Errors
    ///
    /// 重配 APM 失败（当前实现不返回错误，保留 `Result` 以便将来扩展）。
    pub fn set_stream_delay_ms(&mut self, delay_ms: Option<u16>) -> Result<(), AudioError> {
        if self.config.stream_delay_ms == delay_ms {
            return Ok(());
        }
        self.config.stream_delay_ms = delay_ms;
        self.apply_config()
    }

    /// 运行时开 / 关回声消除（已估计的滤波器在重新打开时会重置）。
    ///
    /// # Errors
    ///
    /// 重配 APM 失败（当前实现不返回错误，保留 `Result` 以便将来扩展）。
    pub fn set_echo_cancellation(&mut self, enabled: bool) -> Result<(), AudioError> {
        if self.config.echo_cancellation == enabled {
            return Ok(());
        }
        self.config.echo_cancellation = enabled;
        self.apply_config()
    }

    /// 运行时设置降噪强度；`None` = 关闭降噪。
    ///
    /// # Errors
    ///
    /// 重配 APM 失败（当前实现不返回错误，保留 `Result` 以便将来扩展）。
    pub fn set_noise_suppression(
        &mut self,
        level: Option<NoiseSuppressionLevel>,
    ) -> Result<(), AudioError> {
        if self.config.noise_suppression == level {
            return Ok(());
        }
        self.config.noise_suppression = level;
        self.apply_config()
    }

    /// 运行时设置 AGC；`None` = 关闭 AGC。
    ///
    /// # Errors
    ///
    /// AGC 参数越界 → [`AudioError::UnsupportedAudioProcessingConfig`]；
    /// 重配 APM 失败 → [`AudioError::AudioProcessing`]。
    pub fn set_gain_control(&mut self, agc: Option<AgcConfig>) -> Result<(), AudioError> {
        if let Some(agc) = agc {
            agc.validate()?;
        }
        if self.config.gain_control == agc {
            return Ok(());
        }
        self.config.gain_control = agc;
        self.apply_config()
    }

    /// 运行时开 / 关高通滤波。
    ///
    /// # Errors
    ///
    /// 重配 APM 失败（当前实现不返回错误，保留 `Result` 以便将来扩展）。
    pub fn set_high_pass_filter(&mut self, enabled: bool) -> Result<(), AudioError> {
        if self.config.high_pass_filter == enabled {
            return Ok(());
        }
        self.config.high_pass_filter = enabled;
        self.apply_config()
    }

    /// 把当前配置推给 APM（只重初始化发生变化的子模块）。
    fn apply_config(&mut self) -> Result<(), AudioError> {
        self.processor.set_config(build_apm_config(&self.config));
        Ok(())
    }
}

/// 把 [`AecConfig`] 翻译成 WebRTC APM 的配置结构。
fn build_apm_config(config: &AecConfig) -> ApmConfig {
    let mut apm_config = ApmConfig::default();

    // 立体声采集 / 播放：让 AEC3 / NS 按多声道处理，避免内部降混成单声道。
    if config.channels > 1 {
        apm_config.pipeline.multi_channel_capture = true;
        apm_config.pipeline.multi_channel_render = true;
    }

    apm_config.high_pass_filter = config.high_pass_filter.then(apm::HighPassFilter::default);

    apm_config.echo_canceller = config.echo_cancellation.then(|| apm::EchoCanceller::Full {
        stream_delay_ms: config.stream_delay_ms,
    });

    apm_config.noise_suppression = config.noise_suppression.map(|level| apm::NoiseSuppression {
        level: level.into(),
        analyze_linear_aec_output: false,
    });

    apm_config.gain_controller = config.gain_control.map(|agc| {
        apm::GainController::GainController1(apm::GainController1 {
            mode: agc.mode.into(),
            target_level_dbfs: agc.target_level_dbfs,
            compression_gain_db: agc.compression_gain_db,
            enable_limiter: agc.enable_limiter,
            analog_gain_controller: None,
        })
    });

    apm_config
}

/// 交错 `i16` → 非交错 `f32`（长度必须正好是一个 APM 子帧）。
fn deinterleave(samples: &[i16], channels: usize, frame: &mut [Vec<f32>]) {
    debug_assert_eq!(samples.len(), frame[0].len() * channels);
    for (index, sample) in samples.iter().enumerate() {
        frame[index % channels][index / channels] = i16_to_f32(*sample);
    }
}

/// 非交错 `f32` → 交错 `i16`（长度必须正好是一个 APM 子帧）。
fn interleave(frame: &[Vec<f32>], channels: usize, out: &mut [i16]) {
    debug_assert_eq!(frame[0].len() * channels, out.len());
    for (index, sample) in out.iter_mut().enumerate() {
        *sample = f32_to_i16(frame[index % channels][index / channels]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AudioConfig;

    /// 确定性伪随机序列（线性同余），测试不依赖 `rand` 且每次运行一致。
    fn lcg(seed: &mut u64) -> i16 {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        // 取高位，得到 -amplitude..amplitude 附近的均匀分布。
        ((*seed >> 33) as i32 - (1 << 30)) as i16
    }

    fn noise_frame(config: &AecConfig, amplitude: f32, seed: &mut u64) -> Vec<i16> {
        let channels = config.channels as usize;
        (0..config.samples_per_frame())
            .flat_map(|_| {
                let value = f32::from(lcg(seed)) / 32_768.0 * amplitude;
                let sample = (value.clamp(-1.0, 1.0) * 32_767.0) as i16;
                std::iter::repeat_n(sample, channels)
            })
            .collect()
    }

    fn rms(samples: &[i16]) -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum: f64 = samples
            .iter()
            .map(|s| {
                let v = f64::from(*s) / 32_768.0;
                v * v
            })
            .sum();
        (sum / samples.len() as f64).sqrt()
    }

    /// 全部子模块关闭时输出与输入逐样本一致（不做任何处理）。
    #[test]
    fn passthrough_when_all_processing_disabled() {
        let config = AecConfig::passthrough();
        let mut processor = AecProcessor::new(config).expect("processor");
        assert!(processor.is_passthrough());

        let mut seed = 0x1234_5678_9abc_def0_u64;
        let near = noise_frame(&config, 0.5, &mut seed);
        let out = processor.process(&near, None).expect("process");
        assert_eq!(out, near);

        // 带 far-end 也直通（参考信号不影响输出）。
        let far = noise_frame(&config, 0.3, &mut seed);
        let out = processor.process(&near, Some(&far)).expect("process");
        assert_eq!(out, near);
    }

    /// 块长不匹配 / 非法配置都返回 `Err`，不 panic。
    #[test]
    fn invalid_block_lengths_and_configs_are_rejected() {
        let config = AecConfig::voice_mono();
        let mut processor = AecProcessor::new(config).expect("processor");
        let frame = config.samples_per_frame_interleaved();

        let mut too_short = vec![0_i16; frame - 1];
        let err = processor.process(&too_short, None).unwrap_err();
        assert!(matches!(err, AudioError::InvalidFrameSize { .. }));

        let near = vec![0_i16; frame];
        let mut out = vec![0_i16; frame - 2];
        let err = processor.process_into(&near, None, &mut out).unwrap_err();
        assert!(matches!(err, AudioError::InvalidFrameSize { .. }));

        let bad_far = vec![0_i16; frame / 2];
        let err = processor.process(&near, Some(&bad_far)).unwrap_err();
        assert!(matches!(err, AudioError::InvalidFrameSize { .. }));

        let err = processor.feed_far_end(&bad_far).unwrap_err();
        assert!(matches!(err, AudioError::InvalidFrameSize { .. }));

        // 20 ms 立体声的一帧不能喂给 20 ms 单声道处理器。
        let stereo = AecConfig::voice();
        let err = processor.process(&vec![0_i16; stereo.samples_per_frame_interleaved()], None);
        assert!(err.is_err());

        too_short.clear();

        // 配置校验：44.1 kHz / 3 声道 / 15 ms 帧都拒绝。
        let err = AecProcessor::new(AecConfig::new(44_100, 1, 20)).unwrap_err();
        assert!(matches!(err, AudioError::UnsupportedSampleRate(44_100)));
        let err = AecProcessor::new(AecConfig::new(48_000, 3, 20)).unwrap_err();
        assert!(matches!(err, AudioError::UnsupportedChannels(3)));
        let err = AecProcessor::new(AecConfig::new(48_000, 1, 15)).unwrap_err();
        assert!(matches!(err, AudioError::UnsupportedAecFrameDuration(15)));

        // AGC 参数越界。
        let err = AecProcessor::new(AecConfig {
            gain_control: Some(AgcConfig {
                target_level_dbfs: 40,
                ..AgcConfig::default()
            }),
            ..AecConfig::voice_mono()
        })
        .unwrap_err();
        assert!(matches!(
            err,
            AudioError::UnsupportedAudioProcessingConfig(_)
        ));
    }

    /// 10 ms 帧与 20 ms 帧都可用；20 ms 内部拆成两个 10 ms 子帧（长度不变）。
    #[test]
    fn ten_and_twenty_ms_frames_are_supported() {
        for frame_duration_ms in SUPPORTED_AEC_FRAME_DURATIONS_MS {
            let config = AecConfig {
                frame_duration_ms,
                ..AecConfig::voice_mono()
            };
            let mut processor = AecProcessor::new(config).expect("processor");
            let mut seed = 7_u64;
            for _ in 0..5 {
                let near = noise_frame(&config, 0.2, &mut seed);
                let out = processor
                    .process(&near, Some(&near))
                    .expect("process with far end");
                assert_eq!(out.len(), near.len());
            }
            assert_eq!(
                processor.samples_per_frame(),
                480 * frame_duration_ms as usize / 10
            );
        }
    }

    /// 静音 + 降噪：把白噪声压下去（输出 RMS 明显小于输入）。
    #[test]
    fn noise_suppression_attenuates_stationary_noise() {
        let config = AecConfig {
            echo_cancellation: false,
            noise_suppression: Some(NoiseSuppressionLevel::High),
            gain_control: None,
            high_pass_filter: true,
            ..AecConfig::voice_mono()
        };
        let mut processor = AecProcessor::new(config).expect("processor");
        let mut seed = 0xdead_beef_u64;

        // 先跑 100 帧让 NS 的噪声估计收敛。
        let mut input_rms = 0.0;
        let mut output_rms = 0.0;
        let mut frames = 0;
        for index in 0..200 {
            let near = noise_frame(&config, 0.05, &mut seed);
            let out = processor.process(&near, None).expect("process");
            if index >= 150 {
                input_rms += rms(&near);
                output_rms += rms(&out);
                frames += 1;
            }
        }
        let in_avg = input_rms / f64::from(frames);
        let out_avg = output_rms / f64::from(frames);
        let attenuation_db = 20.0 * (in_avg / out_avg.max(f64::MIN_POSITIVE)).log10();
        assert!(
            attenuation_db > 3.0,
            "NS 衰减不足：in={in_avg:.5} out={out_avg:.5} ({attenuation_db:.1} dB)"
        );
    }

    /// AGC 方向：目标电平高 → 提升增益；目标电平低 → 压低增益。
    ///
    /// 注意：WebRTC AGC1「自适应数字」在**纯音 / 非语音**下退化为固定压缩曲线（增益只由
    /// `target_level_dbfs` / `compression_gain_db` 决定，不随输入电平自适应），所以这里用
    /// 两个配置验证方向，而不是断言「输入越小增益越大」。真实语音下的自适应行为本机未验证。
    #[test]
    fn automatic_gain_control_boost_and_attenuate_directions() {
        fn measure(config: AecConfig, amplitude: f32) -> f64 {
            let mut processor = AecProcessor::new(config).expect("processor");
            let mut phase = 0.0_f32;
            let (mut input_rms, mut output_rms, mut frames) = (0.0, 0.0, 0);
            for index in 0..400 {
                let near: Vec<i16> = (0..config.samples_per_frame())
                    .map(|_| {
                        let value = (phase * std::f32::consts::TAU).sin() * amplitude;
                        phase = (phase + 300.0 / 48_000.0).fract();
                        (value * 32_767.0) as i16
                    })
                    .collect();
                let out = processor.process(&near, None).expect("process");
                if index >= 350 {
                    input_rms += rms(&near);
                    output_rms += rms(&out);
                    frames += 1;
                }
            }
            let gain = 20.0 * (output_rms / input_rms.max(f64::MIN_POSITIVE)).log10();
            assert!(frames > 0);
            gain
        }

        // 目标 0 dBFs + 大压缩增益 → 提升（实测约 +6 dB）。
        let boost = measure(
            AecConfig {
                echo_cancellation: false,
                noise_suppression: None,
                gain_control: Some(AgcConfig {
                    mode: AgcMode::AdaptiveDigital,
                    target_level_dbfs: 0,
                    compression_gain_db: 90,
                    enable_limiter: true,
                }),
                high_pass_filter: true,
                ..AecConfig::voice_mono()
            },
            // 约 -40 dBFS 的 300 Hz 正弦。
            0.01,
        );
        assert!(boost > 3.0, "AGC 没有提升安静输入：实测 {boost:.2} dB");

        // 目标 20 dBFs → 压低（实测约 -14 dB）。
        let attenuate = measure(
            AecConfig {
                echo_cancellation: false,
                noise_suppression: None,
                gain_control: Some(AgcConfig {
                    mode: AgcMode::AdaptiveDigital,
                    target_level_dbfs: 20,
                    compression_gain_db: 9,
                    enable_limiter: true,
                }),
                high_pass_filter: true,
                ..AecConfig::voice_mono()
            },
            0.1,
        );
        assert!(
            attenuate < -3.0,
            "AGC 没有压低过响输入：实测 {attenuate:.2} dB"
        );
    }

    /// `stream_delay_ms` 运行时设置 / 清除都可用，且不改帧长。
    #[test]
    fn stream_delay_can_be_set_and_cleared() {
        let config = AecConfig::voice_mono();
        let mut processor = AecProcessor::new(config).expect("processor");
        let mut seed = 11_u64;
        let near = noise_frame(&config, 0.1, &mut seed);

        processor
            .set_stream_delay_ms(Some(60))
            .expect("set delay 60 ms");
        assert_eq!(processor.config().stream_delay_ms, Some(60));
        let out = processor.process(&near, Some(&near)).expect("process");
        assert_eq!(out.len(), near.len());

        processor.set_stream_delay_ms(None).expect("clear delay");
        assert_eq!(processor.config().stream_delay_ms, None);
        let out = processor.process(&near, Some(&near)).expect("process");
        assert_eq!(out.len(), near.len());

        // 运行时开关各子模块都不 panic，配置跟着变。
        processor.set_echo_cancellation(false).expect("aec off");
        assert!(!processor.config().echo_cancellation);
        processor
            .set_noise_suppression(Some(NoiseSuppressionLevel::Low))
            .expect("ns low");
        assert_eq!(
            processor.config().noise_suppression,
            Some(NoiseSuppressionLevel::Low)
        );
        processor.set_gain_control(None).expect("agc off");
        assert_eq!(processor.config().gain_control, None);
        processor.set_high_pass_filter(false).expect("hpf off");
        processor.reset();
        let out = processor.process(&near, Some(&near)).expect("process");
        assert_eq!(out.len(), near.len());
        assert!(!processor.is_passthrough(), "降噪还开着，不算直通");

        // 全部关掉后回到直通（逐样本拷贝）。
        processor.set_noise_suppression(None).expect("ns off");
        assert!(processor.is_passthrough());
        let out = processor.process(&near, Some(&near)).expect("process");
        assert_eq!(out, near);
    }

    /// `PcmFrame` 入口：帧格式不符报 `ConfigMismatch`，正常时输出同格式。
    #[test]
    fn process_frame_checks_frame_config() {
        let config = AecConfig::voice_mono();
        let mut processor = AecProcessor::new(config).expect("processor");
        let near = PcmFrame::silent(AudioConfig::mono()).expect("frame");
        let far = PcmFrame::silent(AudioConfig::mono()).expect("frame");
        let out = processor
            .process_frame(&near, Some(&far))
            .expect("process frame");
        assert_eq!(out.config(), AudioConfig::mono());
        assert_eq!(out.len(), near.len());

        let stereo = PcmFrame::silent(AudioConfig::stereo()).expect("frame");
        let err = processor.process_frame(&stereo, None).unwrap_err();
        assert!(matches!(err, AudioError::ConfigMismatch { .. }));
    }

    /// 合成的回声路径：far 经 40 ms 延迟 + 0.4 衰减回到麦克风，AEC 应显著压掉回声。
    #[test]
    fn echo_canceller_reduces_synthetic_echo() {
        let config = AecConfig {
            echo_cancellation: true,
            // 这里只测 AEC，NS / AGC 关掉，避免它们影响能量对比。
            noise_suppression: None,
            gain_control: None,
            high_pass_filter: true,
            ..AecConfig::voice_mono()
        };
        let mut processor = AecProcessor::new(config).expect("processor");

        let mut seed = 0x5eed_u64;
        let frame = config.samples_per_frame();
        let delay_frames = 2; // 40 ms
        let mut far_history: Vec<Vec<i16>> = Vec::new();

        let mut input_rms = 0.0;
        let mut output_rms = 0.0;
        let mut measured = 0;

        // 8 秒（400 帧）：前 4 秒让 AEC3 收敛，后 4 秒统计。
        for index in 0..400 {
            let far = noise_frame(&config, 0.4, &mut seed);
            let near: Vec<i16> = if far_history.len() >= delay_frames {
                // 回声 = 40 ms 前的远端 × 0.4（整数运算，避免浮点误差）。
                far_history[far_history.len() - delay_frames]
                    .iter()
                    .map(|s| (*s as i32 * 2 / 5) as i16)
                    .collect()
            } else {
                vec![0_i16; frame]
            };
            far_history.push(far.clone());

            let out = processor
                .process(&near, Some(&far))
                .expect("process with echo");
            if index >= 200 {
                input_rms += rms(&near);
                output_rms += rms(&out);
                measured += 1;
            }
        }

        let in_avg = input_rms / f64::from(measured);
        let out_avg = output_rms / f64::from(measured);
        let erle_db = 20.0 * (in_avg / out_avg.max(f64::MIN_POSITIVE)).log10();
        let stats = processor.stats();
        assert!(
            erle_db > 6.0,
            "AEC 回声抑制不足：in={in_avg:.5} out={out_avg:.5} ({erle_db:.1} dB)，stats={stats:?}"
        );
        assert_eq!(stats.delay_ms.is_some(), true, "AEC3 应估出延迟");
    }

    /// 双讲（近端语音 + 回声）：AEC 打开时近端语音不会被完全消掉。
    #[test]
    fn echo_canceller_does_not_mute_near_end_speech() {
        let config = AecConfig {
            echo_cancellation: true,
            noise_suppression: None,
            gain_control: None,
            high_pass_filter: true,
            ..AecConfig::voice_mono()
        };
        let mut processor = AecProcessor::new(config).expect("processor");

        let mut seed = 0xabcdef_u64;
        let delay_frames = 2;
        let mut far_history: Vec<Vec<i16>> = Vec::new();
        let mut near_energy = 0.0;
        let mut out_energy = 0.0;
        let mut measured = 0;

        for index in 0..400 {
            let far = noise_frame(&config, 0.35, &mut seed);
            // 近端语音（300 Hz 正弦，约 -20 dBFS）持续存在。
            let mut phase = index as f32 * 960.0 / 48_000.0;
            let speech: Vec<i16> = (0..config.samples_per_frame())
                .map(|_| {
                    let value = (phase * std::f32::consts::TAU).sin() * 0.1;
                    phase += 300.0 / 48_000.0;
                    (value * 32_767.0) as i16
                })
                .collect();
            let echo: Vec<i16> = if far_history.len() >= delay_frames {
                far_history[far_history.len() - delay_frames]
                    .iter()
                    .map(|s| (*s as i32 * 2 / 5) as i16)
                    .collect()
            } else {
                vec![0_i16; config.samples_per_frame()]
            };
            let near: Vec<i16> = echo
                .iter()
                .zip(speech.iter())
                .map(|(echo, speech)| {
                    (i32::from(*echo) + i32::from(*speech)).clamp(-32_768, 32_767) as i16
                })
                .collect();
            far_history.push(far.clone());

            let out = processor
                .process(&near, Some(&far))
                .expect("process double talk");
            if index >= 250 {
                near_energy += rms(&speech);
                out_energy += rms(&out);
                measured += 1;
            }
        }

        let speech_avg = near_energy / f64::from(measured);
        let out_avg = out_energy / f64::from(measured);
        // 回声被消掉后，输出应该仍保留可观的近端语音能量（不是全静音）。
        assert!(
            out_avg > speech_avg * 0.3,
            "双讲时近端语音被过度抑制：speech={speech_avg:.5} out={out_avg:.5}"
        );
    }

    /// 立体声：两声道独立处理、长度不变（AEC 参考同样按帧喂入）。
    #[test]
    fn stereo_processing_preserves_frame_shape() {
        let config = AecConfig::voice();
        let mut processor = AecProcessor::new(config).expect("processor");
        let mut seed = 3_u64;
        for _ in 0..20 {
            let near = noise_frame(&config, 0.15, &mut seed);
            let far = noise_frame(&config, 0.1, &mut seed);
            let out = processor
                .process(&near, Some(&far))
                .expect("stereo process");
            assert_eq!(out.len(), near.len());
            // 左右声道都应有非零输出（处理没有把某个声道清零）。
            let left: Vec<i16> = out.iter().step_by(2).copied().collect();
            let right: Vec<i16> = out.iter().skip(1).step_by(2).copied().collect();
            assert!(rms(&left) > 0.0 && rms(&right) > 0.0);
        }
    }

    /// 远端单独喂入（`feed_far_end`）+ 只处理采集帧，等价于 `process(near, Some(far))` 的输出长度。
    #[test]
    fn split_far_end_feeding_works() {
        let config = AecConfig::voice_mono();
        let mut processor = AecProcessor::new(config).expect("processor");
        let mut seed = 99_u64;
        let far = noise_frame(&config, 0.2, &mut seed);
        let near = noise_frame(&config, 0.2, &mut seed);
        processor.feed_far_end(&far).expect("feed far end");
        let out = processor.process_capture(&near).expect("process capture");
        assert_eq!(out.len(), near.len());

        let mut out_buffer = vec![0_i16; near.len()];
        processor
            .process_capture_into(&near, &mut out_buffer)
            .expect("process capture into");
        assert_eq!(out_buffer.len(), near.len());
    }
}
