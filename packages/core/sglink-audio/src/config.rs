// SPDX-License-Identifier: AGPL-3.0-or-later
//! 音频参数与校验：`AudioConfig`（采样率 / 声道 / 帧长）与 `OpusConfig`（码率 / FEC / DTX /
//! complexity 等）。

use std::time::Duration;

use crate::error::AudioError;

/// 本项目音频的统一采样率：48 kHz（Opus 全频带、WebRTC 音频轨默认值）。
pub const SAMPLE_RATE: u32 = 48_000;
/// 默认帧长：20 ms（Opus 的 FEC / DTX 推荐帧长，也是 WebRTC 的 `minptime`）。
pub const FRAME_DURATION_MS: u32 = 20;
/// 48 kHz / 20 ms 下每声道的样本数（`960`）。
pub const SAMPLES_PER_FRAME: usize = 960;
/// 支持的帧长（毫秒）。Opus 还支持 2.5 ms，但本 crate 以整毫秒配置，暂不开放。
pub const SUPPORTED_FRAME_DURATIONS_MS: [u32; 5] = [5, 10, 20, 40, 60];
/// 单声道 / 48 kHz 下 Opus 支持的最小码率（bps）。
pub const MIN_BITRATE: u32 = 500;
/// 48 kHz 下 Opus 支持的最大码率（bps）。
pub const MAX_BITRATE: u32 = 512_000;
/// `OpusConfig::complexity` 的最大值（0 = 最快，10 = 最高质量）。
pub const MAX_COMPLEXITY: u8 = 10;
/// 单个 Opus 包的最大字节数（60 ms 帧的上界 3825 字节 + 余量）。
pub const MAX_PACKET_BYTES: usize = 4_000;
/// 单次 `decode` / PLC 允许的最大每声道样本数（120 ms @ 48 kHz）。
pub const MAX_SAMPLES_PER_CHANNEL: usize = 5_760;

/// 音频帧格式：采样率、声道数与帧长。
///
/// 字段公开，可直接用结构体字面量构造；真正使用前会由 [`AudioConfig::validate`]
/// （以及 `OpusEncoder::new` / `OpusDecoder::new` / `PcmFrame::new`）校验：
///
/// - `sample_rate` 必须为 [`SAMPLE_RATE`]（48 kHz）；
/// - `channels` 必须为 1 或 2；
/// - `frame_duration_ms` 必须为 [`SUPPORTED_FRAME_DURATIONS_MS`] 之一（5 / 10 / 20 / 40 / 60）。
///
/// 默认值为 48 kHz / 2 声道 / 20 ms（960 样本/声道）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AudioConfig {
    /// 采样率（Hz）。当前仅支持 48000。
    pub sample_rate: u32,
    /// 声道数：1（单声道）或 2（立体声）。
    pub channels: u16,
    /// 每帧时长（毫秒）：5 / 10 / 20 / 40 / 60。
    pub frame_duration_ms: u32,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            sample_rate: SAMPLE_RATE,
            channels: 2,
            frame_duration_ms: FRAME_DURATION_MS,
        }
    }
}

impl AudioConfig {
    /// 直接构造配置（不校验）；使用前调用 [`AudioConfig::validate`] 或交给编解码器校验。
    pub const fn new(sample_rate: u32, channels: u16, frame_duration_ms: u32) -> Self {
        Self {
            sample_rate,
            channels,
            frame_duration_ms,
        }
    }

    /// 48 kHz / 单声道 / 20 ms（麦克风语音的常用配置）。
    pub const fn mono() -> Self {
        Self {
            sample_rate: SAMPLE_RATE,
            channels: 1,
            frame_duration_ms: FRAME_DURATION_MS,
        }
    }

    /// 48 kHz / 立体声 / 20 ms（系统声音 / 音乐 / WebRTC 默认 Opus 声道数）。
    pub const fn stereo() -> Self {
        Self {
            sample_rate: SAMPLE_RATE,
            channels: 2,
            frame_duration_ms: FRAME_DURATION_MS,
        }
    }

    /// 校验配置是否被本 crate 支持。
    pub fn validate(&self) -> Result<(), AudioError> {
        if self.sample_rate != SAMPLE_RATE {
            return Err(AudioError::UnsupportedSampleRate(self.sample_rate));
        }
        if self.channels != 1 && self.channels != 2 {
            return Err(AudioError::UnsupportedChannels(self.channels));
        }
        if !SUPPORTED_FRAME_DURATIONS_MS.contains(&self.frame_duration_ms) {
            return Err(AudioError::UnsupportedFrameDuration(self.frame_duration_ms));
        }
        Ok(())
    }

    /// 每帧**每声道**的样本数（48 kHz / 20 ms → 960）。
    pub const fn samples_per_frame(&self) -> usize {
        (self.sample_rate as usize * self.frame_duration_ms as usize) / 1000
    }

    /// 每帧**交错**样本总数（`samples_per_frame × channels`）。
    pub const fn samples_per_frame_interleaved(&self) -> usize {
        self.samples_per_frame() * self.channels as usize
    }

    /// 一帧的时长。
    pub const fn frame_duration(&self) -> Duration {
        Duration::from_millis(self.frame_duration_ms as u64)
    }
}

/// Opus 编码器的应用模式（对应 `OPUS_APPLICATION_*`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OpusApplication {
    /// 语音 / 视频通话：优先可懂度与抗丢包（SILK/hybrid，FEC 最有效）。
    #[default]
    Voip,
    /// 音乐 / 系统声音：优先保真度（CELT/hybrid）。
    Audio,
    /// 最低延迟（受限低延迟模式）。
    LowDelay,
}

/// Opus 编码参数。
///
/// 默认：64 kbps、`fec = true`、`dtx = false`、`complexity = 8`、
/// `packet_loss_perc = 10`、[`OpusApplication::Voip`]、`vbr = true`。
///
/// 用 `OpusConfig { bitrate: 32_000, ..OpusConfig::default() }` 覆盖单个字段；
/// `OpusEncoder::new` 会调用 [`OpusConfig::validate`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpusConfig {
    /// 目标码率（bps），500..=512000。16k = 语音、64k = 默认、128k = 高质量音乐。
    pub bitrate: u32,
    /// 是否启用带内前向纠错（in-band FEC，`useinbandfec`）。仅 20 ms 帧真正有效。
    pub fec: bool,
    /// 是否启用不连续传输（DTX）：静音时发很小的包甚至不发。
    pub dtx: bool,
    /// 编码复杂度 0..=10（越高越慢、质量越好）。
    pub complexity: u8,
    /// 预期丢包率百分比 0..=100，用于指导 FEC / 码率分配。
    pub packet_loss_perc: u8,
    /// 应用模式（语音 / 音乐 / 低延迟）。
    pub application: OpusApplication,
    /// 是否启用可变码率（VBR）；关闭后接近恒定码率。
    pub vbr: bool,
}

impl Default for OpusConfig {
    fn default() -> Self {
        Self {
            bitrate: 64_000,
            fec: true,
            dtx: false,
            complexity: 8,
            packet_loss_perc: 10,
            application: OpusApplication::Voip,
            vbr: true,
        }
    }
}

impl OpusConfig {
    /// 校验码率、complexity 与丢包率范围。
    pub fn validate(&self) -> Result<(), AudioError> {
        if !(MIN_BITRATE..=MAX_BITRATE).contains(&self.bitrate) {
            return Err(AudioError::InvalidBitrate(self.bitrate));
        }
        if self.complexity > MAX_COMPLEXITY {
            return Err(AudioError::InvalidComplexity(self.complexity));
        }
        if self.packet_loss_perc > 100 {
            return Err(AudioError::InvalidPacketLoss(self.packet_loss_perc));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_48k_stereo_20ms() {
        let cfg = AudioConfig::default();
        cfg.validate().expect("default config must be valid");
        assert_eq!(cfg.sample_rate, 48_000);
        assert_eq!(cfg.channels, 2);
        assert_eq!(cfg.frame_duration_ms, 20);
        assert_eq!(cfg.samples_per_frame(), 960);
        assert_eq!(cfg.samples_per_frame_interleaved(), 1_920);
        assert_eq!(cfg.frame_duration(), Duration::from_millis(20));
        assert_eq!(AudioConfig::mono().samples_per_frame_interleaved(), 960);
    }

    #[test]
    fn supported_frame_durations() {
        for ms in SUPPORTED_FRAME_DURATIONS_MS {
            let cfg = AudioConfig::new(SAMPLE_RATE, 1, ms);
            cfg.validate().expect("supported duration");
            assert_eq!(cfg.samples_per_frame(), 48 * ms as usize);
        }
    }

    #[test]
    fn rejects_unsupported_audio_configs() {
        assert!(matches!(
            AudioConfig::new(44_100, 2, 20).validate(),
            Err(AudioError::UnsupportedSampleRate(44_100))
        ));
        assert!(matches!(
            AudioConfig::new(48_000, 0, 20).validate(),
            Err(AudioError::UnsupportedChannels(0))
        ));
        assert!(matches!(
            AudioConfig::new(48_000, 3, 20).validate(),
            Err(AudioError::UnsupportedChannels(3))
        ));
        assert!(matches!(
            AudioConfig::new(48_000, 2, 25).validate(),
            Err(AudioError::UnsupportedFrameDuration(25))
        ));
        assert!(AudioConfig::new(48_000, 2, 20).validate().is_ok());
    }

    #[test]
    fn validates_opus_config_ranges() {
        let cfg = OpusConfig::default();
        cfg.validate().expect("default opus config");
        assert_eq!(cfg.bitrate, 64_000);
        assert!(cfg.fec);
        assert!(!cfg.dtx);
        assert!(cfg.vbr);

        assert!(matches!(
            OpusConfig { bitrate: 0, ..cfg }.validate(),
            Err(AudioError::InvalidBitrate(0))
        ));
        assert!(matches!(
            OpusConfig {
                bitrate: 512_001,
                ..cfg
            }
            .validate(),
            Err(AudioError::InvalidBitrate(512_001))
        ));
        assert!(matches!(
            OpusConfig {
                complexity: 11,
                ..cfg
            }
            .validate(),
            Err(AudioError::InvalidComplexity(11))
        ));
        assert!(matches!(
            OpusConfig {
                packet_loss_perc: 101,
                ..cfg
            }
            .validate(),
            Err(AudioError::InvalidPacketLoss(101))
        ));
        for bitrate in [MIN_BITRATE, 16_000, 64_000, 128_000, MAX_BITRATE] {
            OpusConfig { bitrate, ..cfg }
                .validate()
                .expect("bitrate within range");
        }
        for complexity in 0..=MAX_COMPLEXITY {
            OpusConfig { complexity, ..cfg }
                .validate()
                .expect("complexity within range");
        }
    }
}
