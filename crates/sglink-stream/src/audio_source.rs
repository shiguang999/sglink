// SPDX-License-Identifier: AGPL-3.0-or-later
//! 音频源：把测试音（或自定义 PCM 源）适配成 [`crate::HostSession`] 的音频输入。
//!
//! [`AudioSource::next_audio`] 每次返回下一帧 16-bit 交错 PCM（[`PcmFrame`]，
//! 48 kHz、1/2 声道、5–60 ms）；`Ok(None)` 表示**音频源耗尽**（例如
//! [`SineToneSource`] 的 N 帧已取完）。`HostSession` 在会话循环里按帧长
//! （默认 20 ms）节奏取帧 → `AudioPipe::encode_frame` 编码为 Opus 包 →
//! `StreamSender::send_audio` 发送。
//!
//! 与 [`crate::FrameSource`] 的区别：
//!
//! - 帧源产出 I420 视频帧；音频源产出 [`PcmFrame`]（16-bit 交错 PCM）；
//! - 音频的编码（Opus）由 `HostSession` 用 `sglink-audio::AudioPipe` 完成，
//!   调用方只提供 PCM 帧；视频编码由调用方通过 `StreamSender` 注入。
//!
//! 本模块**不做**真实麦克风采集：`sglink_audio::MicCapture` 是阻塞式 cpal 采集，
//! 需要阻塞/异步桥接与权限处理，尚未接入会话（见 README §6）。自定义源可以包
//! `MicCapture` 实现 [`AudioSource`]（`next_audio` 返回 `recv_frame` 的帧即可）。

use std::f32::consts::TAU;

use sglink_audio::{AudioConfig, PcmFrame};

use crate::error::StreamError;

/// 会话的音频来源：每次调用取下一帧 PCM（48 kHz、1/2 声道、5–60 ms）。
///
/// 这是一个**同步** trait（测试音 / 预录 PCM 都在本地同步生成帧）；编码、20 ms
/// 节奏与发送由 [`crate::HostSession::run`] 负责。
///
/// 约定：
///
/// - `Ok(Some(frame))`：拿到下一帧；
/// - `Ok(None)`：音频源耗尽（一次性的测试音 / 预录帧）；
/// - `Err(_)`：音频源失败（设备错误、参数非法等）。
///
/// trait 要求 `Send`，这样 `HostSession` 可以放进 `tokio::spawn` 的任务中。
pub trait AudioSource: Send {
    /// 取下一帧 PCM；`Ok(None)` 表示没有更多帧（会话停止取音频）。
    ///
    /// # Errors
    ///
    /// 音频源自身失败时返回 [`StreamError`]（例如 [`StreamError::Source`] /
    /// [`StreamError::Audio`]）。
    fn next_audio(&mut self) -> Result<Option<PcmFrame>, StreamError>;
}

/// 装箱的音频源同样是音频源（便于 UI 在运行时选择测试音 / 麦克风源）。
impl<T: AudioSource + ?Sized> AudioSource for Box<T> {
    fn next_audio(&mut self) -> Result<Option<PcmFrame>, StreamError> {
        (**self).next_audio()
    }
}

/// 连续相位的正弦测试音源（默认 48 kHz / 2 声道 / 20 ms、440 Hz、振幅 0.4）。
///
/// - 第 `i` 帧覆盖**全局**样本下标 `i × samples_per_frame .. (i+1) × samples_per_frame`，
///   相位跨帧连续（不会在每帧开头重置），因此对端解码后可以直接与源 PCM 做相关性 /
///   SNR 校验（Opus lookahead 会让解码结果整体延后若干样本，见 `tests/audio_e2e.rs`）；
/// - 每帧各声道样本相同（单声道/立体声用同一正弦）；声道数、帧长由 [`AudioConfig`]
///   决定（`SineToneSource::new` 默认立体声 20 ms；`with_config(AudioConfig::mono(), n)`
///   可改为单声道）；
/// - 产出 `frames` 帧后 `next_audio` 返回 `Ok(None)`；`frames == 0` 立即耗尽。
///
/// [`TestToneSource`] 是本类型的别名，两个名字等价。
///
/// ```
/// use sglink_stream::{AudioSource, TestToneSource};
///
/// let mut source = TestToneSource::new(2).expect("valid source");
/// let first = source.next_audio().unwrap().expect("frame 0");
/// assert_eq!(first.config().sample_rate, 48_000);
/// assert_eq!(first.config().channels, 2);
/// assert_eq!(first.len(), 1_920, "48 kHz / 2ch / 20 ms");
/// assert!(source.next_audio().unwrap().is_some());
/// assert!(source.next_audio().unwrap().is_none(), "exhausted after 2 frames");
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct SineToneSource {
    config: AudioConfig,
    frames: u32,
    produced: u32,
    next_sample: u64,
    tone_hz: f32,
    amplitude: f32,
}

/// [`SineToneSource`] 的别名（“测试音源”）。
pub type TestToneSource = SineToneSource;

/// 默认测试音频率（Hz）。
const DEFAULT_TONE_HZ: f32 = 440.0;
/// 默认振幅系数（相对 [`i16::MAX`]；0.4 → 峰值约 13 106）。
const DEFAULT_AMPLITUDE: f32 = 0.4;

impl SineToneSource {
    /// 创建立体声（48 kHz / 2ch / 20 ms）`frames` 帧的 440 Hz 正弦测试音。
    ///
    /// `frames == 0` 合法：音频源立即耗尽。
    ///
    /// # Errors
    ///
    /// 当前默认 `AudioConfig` 不会失败；错误只可能来自音频配置校验（保留以便
    /// 与 [`SineToneSource::with_config`] 一致的返回类型）。
    pub fn new(frames: u32) -> Result<Self, StreamError> {
        Self::with_config(AudioConfig::stereo(), frames)
    }

    /// 按指定 [`AudioConfig`]（48 kHz、1/2 声道、5/10/20/40/60 ms）创建 `frames` 帧
    /// 440 Hz 测试音。
    ///
    /// # Errors
    ///
    /// `config` 非法（44.1 kHz / 3 声道 / 不支持的帧长）→ [`StreamError::Source`]。
    pub fn with_config(config: AudioConfig, frames: u32) -> Result<Self, StreamError> {
        config.validate().map_err(|error| {
            StreamError::Source(format!(
                "SineToneSource 需要合法的音频帧格式（48 kHz、1/2 声道、5–60 ms）：{error}"
            ))
        })?;
        Ok(Self {
            config,
            frames,
            produced: 0,
            next_sample: 0,
            tone_hz: DEFAULT_TONE_HZ,
            amplitude: DEFAULT_AMPLITUDE,
        })
    }

    /// 按指定帧格式、帧数、频率与振幅创建测试音。
    ///
    /// - `frequency_hz` 必须在 `(0, sample_rate / 2)`（Nyquist）内；
    /// - `amplitude` 必须在 `(0, 1]` 内（相对 [`i16::MAX`]）。
    ///
    /// # Errors
    ///
    /// 帧格式 / 频率 / 振幅非法 → [`StreamError::Source`]。
    pub fn tone(
        config: AudioConfig,
        frames: u32,
        frequency_hz: f32,
        amplitude: f32,
    ) -> Result<Self, StreamError> {
        let mut source = Self::with_config(config, frames)?;
        let nyquist = config.sample_rate as f32 / 2.0;
        if !frequency_hz.is_finite() || frequency_hz <= 0.0 || frequency_hz >= nyquist {
            return Err(StreamError::Source(format!(
                "SineToneSource 频率必须在 (0, {nyquist}) Hz 内，得到 {frequency_hz}"
            )));
        }
        if !amplitude.is_finite() || amplitude <= 0.0 || amplitude > 1.0 {
            return Err(StreamError::Source(format!(
                "SineToneSource 振幅必须在 (0, 1] 内，得到 {amplitude}"
            )));
        }
        source.tone_hz = frequency_hz;
        source.amplitude = amplitude;
        Ok(source)
    }

    /// 音频帧格式（48 kHz、声道数、帧长）。
    #[must_use]
    pub const fn config(&self) -> AudioConfig {
        self.config
    }

    /// 计划生成的总帧数。
    #[must_use]
    pub const fn frame_count(&self) -> u32 {
        self.frames
    }

    /// 已经产出的帧数。
    #[must_use]
    pub const fn produced(&self) -> u32 {
        self.produced
    }

    /// 还能产出多少帧。
    #[must_use]
    pub const fn remaining(&self) -> u32 {
        self.frames.saturating_sub(self.produced)
    }

    /// 是否已耗尽（已产出全部帧）。
    #[must_use]
    pub const fn is_exhausted(&self) -> bool {
        self.produced >= self.frames
    }

    /// 正弦频率（Hz）。
    #[must_use]
    pub const fn frequency_hz(&self) -> f32 {
        self.tone_hz
    }

    /// 振幅系数（相对 [`i16::MAX`]，`(0, 1]`）。
    #[must_use]
    pub const fn amplitude(&self) -> f32 {
        self.amplitude
    }
}

impl AudioSource for SineToneSource {
    fn next_audio(&mut self) -> Result<Option<PcmFrame>, StreamError> {
        if self.produced >= self.frames {
            return Ok(None);
        }
        let samples_per_channel = self.config.samples_per_frame();
        let channels = usize::from(self.config.channels);
        let scale = self.amplitude * f32::from(i16::MAX);
        let mut samples = Vec::with_capacity(self.config.samples_per_frame_interleaved());
        for index in 0..samples_per_channel {
            let t = (self.next_sample + index as u64) as f32 / self.config.sample_rate as f32;
            let sample = ((t * self.tone_hz * TAU).sin() * scale).round() as i16;
            samples.extend(std::iter::repeat_n(sample, channels));
        }
        self.next_sample += samples_per_channel as u64;
        self.produced += 1;
        PcmFrame::new(self.config, samples)
            .map(Some)
            .map_err(StreamError::Audio)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_tone_yields_exact_count_and_frame_shape() {
        let mut source = SineToneSource::new(3).expect("valid source");
        assert_eq!(source.config(), AudioConfig::stereo());
        assert_eq!(source.frame_count(), 3);
        assert_eq!(source.frequency_hz(), 440.0);
        assert_eq!(source.amplitude(), 0.4);
        assert_eq!(source.produced(), 0);
        assert_eq!(source.remaining(), 3);
        assert!(!source.is_exhausted());

        for index in 0..3u32 {
            let frame = source
                .next_audio()
                .expect("test tone never fails")
                .expect("frame within count");
            assert_eq!(frame.config(), AudioConfig::stereo());
            assert_eq!(
                frame.len(),
                1_920,
                "48 kHz / 2ch / 20 ms = 1920 interleaved i16"
            );
            assert_eq!(frame.samples_per_channel(), 960);
            let peak = frame
                .samples()
                .iter()
                .map(|s| i32::from(*s).abs())
                .max()
                .unwrap_or(0);
            assert!(
                (10_000..=13_500).contains(&peak),
                "frame {index}: peak {peak} not near 0.4 * 32767"
            );
            assert_eq!(source.produced(), index + 1);
            assert_eq!(source.remaining(), 3 - index - 1);
        }
        assert!(source.is_exhausted());
        assert!(
            source
                .next_audio()
                .expect("exhaustion is not an error")
                .is_none()
        );
        assert!(source.next_audio().expect("still exhausted").is_none());
        assert_eq!(source.produced(), 3, "exhausted source does not advance");
    }

    #[test]
    fn sine_tone_phase_is_continuous_across_frames() {
        // 两帧拼起来应等于一段连续正弦：第 0 帧最后一个样本与第 1 帧第一个样本的
        // 跳变不超过一个样本步长（440 Hz @ 48 kHz 每样本约 0.0576 rad，最大差值
        // ≈ 0.4*32767*0.0576 ≈ 755；这里给宽裕上限 900）。
        let mut source =
            SineToneSource::tone(AudioConfig::mono(), 2, 440.0, 0.4).expect("valid mono tone");
        let first = source
            .next_audio()
            .unwrap()
            .expect("frame 0")
            .into_samples();
        let second = source
            .next_audio()
            .unwrap()
            .expect("frame 1")
            .into_samples();
        assert_eq!(first.len(), 960);
        assert_eq!(second.len(), 960);
        let jump = i32::from(first[959]).abs_diff(i32::from(second[0]));
        assert!(
            jump < 900,
            "phase discontinuity between frames: jump={jump}"
        );
        // 每帧内部也不是常数（确实是正弦，而非静音/常量）。
        let min = *first.iter().min().unwrap();
        let max = *first.iter().max().unwrap();
        assert!(
            i32::from(max) - i32::from(min) > 20_000,
            "range {min}..={max}"
        );
        // 立体声两声道样本相同。
        let mut stereo = SineToneSource::new(1).expect("stereo source");
        let frame = stereo.next_audio().unwrap().unwrap();
        let interleaved = frame.samples();
        assert!(
            interleaved
                .as_chunks::<2>()
                .0
                .iter()
                .all(|pair| pair[0] == pair[1]),
            "left/right channels must carry the same test tone"
        );
    }

    #[test]
    fn zero_frame_source_is_immediately_exhausted() {
        let mut source = SineToneSource::new(0).expect("zero frames is valid");
        assert!(source.is_exhausted());
        assert_eq!(source.remaining(), 0);
        assert!(source.next_audio().expect("no error").is_none());
    }

    #[test]
    fn custom_config_and_tone_parameters_are_honoured() {
        let mono_10ms = AudioConfig::new(48_000, 1, 10);
        let mut source = SineToneSource::tone(mono_10ms, 4, 1_000.0, 0.25).expect("custom tone");
        assert_eq!(source.config(), mono_10ms);
        assert_eq!(source.frequency_hz(), 1_000.0);
        assert_eq!(source.amplitude(), 0.25);
        let frame = source.next_audio().unwrap().expect("frame 0");
        assert_eq!(frame.len(), 480, "48 kHz / 1ch / 10 ms");
        assert_eq!(frame.config(), mono_10ms);
        let peak = frame
            .samples()
            .iter()
            .map(|s| i32::from(*s).abs())
            .max()
            .unwrap_or(0);
        assert!(
            (6_000..=8_500).contains(&peak),
            "peak {peak} not near 0.25 * 32767"
        );

        // 立体声 40 ms：1920 样本/声道 → 3840 交错样本。
        let stereo_40ms = AudioConfig::new(48_000, 2, 40);
        let mut source = SineToneSource::with_config(stereo_40ms, 1).expect("stereo 40ms");
        let frame = source.next_audio().unwrap().expect("frame 0");
        assert_eq!(frame.len(), 3_840);
        assert_eq!(frame.duration(), std::time::Duration::from_millis(40));
    }

    #[test]
    fn invalid_tone_parameters_are_rejected_without_panic() {
        let config = AudioConfig::mono();
        for frequency in [0.0, -440.0, 24_000.0, 30_000.0, f32::NAN, f32::INFINITY] {
            let error = SineToneSource::tone(config, 1, frequency, 0.4)
                .expect_err("invalid frequency must be rejected");
            assert!(matches!(error, StreamError::Source(_)), "{error:?}");
        }
        for amplitude in [0.0, -0.1, 1.5, f32::NAN, f32::INFINITY] {
            let error = SineToneSource::tone(config, 1, 440.0, amplitude)
                .expect_err("invalid amplitude must be rejected");
            assert!(matches!(error, StreamError::Source(_)), "{error:?}");
        }
        for bad in [
            AudioConfig::new(44_100, 2, 20),
            AudioConfig::new(48_000, 3, 20),
            AudioConfig::new(48_000, 1, 25),
        ] {
            let error = SineToneSource::with_config(bad, 1).expect_err("invalid config");
            assert!(matches!(error, StreamError::Source(_)), "{error:?}");
        }
    }

    #[test]
    fn boxed_audio_source_is_an_audio_source() {
        let mut source: Box<dyn AudioSource> =
            Box::new(SineToneSource::new(1).expect("valid source"));
        assert!(source.next_audio().expect("frame").is_some());
        assert!(source.next_audio().expect("exhausted").is_none());
    }

    #[test]
    fn test_tone_source_alias_is_the_same_type() {
        let mut source = TestToneSource::new(1).expect("valid alias source");
        assert!(source.next_audio().expect("frame").is_some());
        assert!(source.is_exhausted());
    }
}
