// SPDX-License-Identifier: AGPL-3.0-or-later
//! `PcmFrame`：与 `AudioConfig` 对齐的一帧交错 PCM（`i16`，小端有符号 16 bit）。

use std::time::Duration;

use crate::config::AudioConfig;
use crate::error::AudioError;

/// 一帧 16-bit 有符号 PCM（交错排列，`[L, R, L, R, ...]` 或 `[M, M, ...]`）。
///
/// 长度必须与 `AudioConfig` 精确匹配（48 kHz / 20 ms 立体声 = 1920 个 `i16`），
/// 这样编码器可以按帧边界对齐，不需要内部缓存或重采样。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmFrame {
    config: AudioConfig,
    samples: Vec<i16>,
}

impl PcmFrame {
    /// 用交错 PCM 构造一帧；会校验 `config` 与样本数。
    ///
    /// # Errors
    ///
    /// - `config` 非法（见 [`AudioConfig::validate`]）；
    /// - `samples.len()` 不等于 `config.samples_per_frame_interleaved()`。
    pub fn new(config: AudioConfig, samples: Vec<i16>) -> Result<Self, AudioError> {
        config.validate()?;
        let expected = config.samples_per_frame_interleaved();
        if samples.len() != expected {
            return Err(AudioError::InvalidFrameSize {
                expected,
                got: samples.len(),
            });
        }
        Ok(Self { config, samples })
    }

    /// 构造一帧静音（全 0）。
    pub fn silent(config: AudioConfig) -> Result<Self, AudioError> {
        config.validate()?;
        Ok(Self {
            samples: vec![0; config.samples_per_frame_interleaved()],
            config,
        })
    }

    /// 帧格式。
    pub fn config(&self) -> AudioConfig {
        self.config
    }

    /// 交错 PCM 样本（只读）。
    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    /// 交错 PCM 样本（可写，用于就地处理 / 生成测试信号）。
    pub fn samples_mut(&mut self) -> &mut [i16] {
        &mut self.samples
    }

    /// 取出底层交错 PCM 样本。
    pub fn into_samples(self) -> Vec<i16> {
        self.samples
    }

    /// 每声道的样本数（48 kHz / 20 ms → 960）。
    pub fn samples_per_channel(&self) -> usize {
        self.samples.len() / self.config.channels as usize
    }

    /// 交错样本总数（`samples.len()`）。
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// 是否为空（合法 `PcmFrame` 恒非空；为满足 `len` 的配套约定而提供）。
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// 一帧的时长。
    pub fn duration(&self) -> Duration {
        self.config.frame_duration()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_length_must_match_config() {
        let cfg = AudioConfig::mono();
        let ok = PcmFrame::new(cfg, vec![0; 960]).expect("960 mono samples = 20 ms");
        assert_eq!(ok.samples_per_channel(), 960);
        assert_eq!(ok.duration(), Duration::from_millis(20));
        assert!(!ok.is_empty());

        assert!(matches!(
            PcmFrame::new(cfg, vec![0; 959]),
            Err(AudioError::InvalidFrameSize {
                expected: 960,
                got: 959
            })
        ));
        assert!(matches!(
            PcmFrame::new(AudioConfig::new(48_000, 3, 20), vec![0; 2880]),
            Err(AudioError::UnsupportedChannels(3))
        ));
    }

    #[test]
    fn silent_frame_is_all_zero() {
        let frame = PcmFrame::silent(AudioConfig::stereo()).expect("silent stereo frame");
        assert_eq!(frame.len(), 1920);
        assert!(frame.samples().iter().all(|&s| s == 0));
    }
}
