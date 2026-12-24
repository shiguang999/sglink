// SPDX-License-Identifier: AGPL-3.0-or-later
//! 采集 → Opus → 传输 → 解码 → 播放 的衔接辅助：[`AudioPipe`]。
//!
//! [`AudioPipe`] 把 [`OpusEncoder`] 与 [`OpusDecoder`] 组成一对，直接用
//! [`PcmFrame`] 进出：
//!
//! ```text
//! MicCapture::recv_frame_timeout → PcmFrame ──AudioPipe::encode_frame──▶ Opus 包
//!   …传输（sglink-stream / WebRTC / 任意可靠通道）…
//! Opus 包（或 None 丢包）──AudioPipe::decode──▶ PcmFrame ──SpeakerPlayback::enqueue_frame──▶ 设备
//! ```
//!
//! 注意：采集与解码通常在不同进程 / 两端，所以 [`AudioPipe`] 只是**便捷组合**；
//! 实际部署可以在一端只用 [`OpusEncoder`]，另一端只用 [`OpusDecoder`]。编码器与
//! 解码器都是有状态的（`&mut self`），不要跨线程共享同一个 `AudioPipe`。
//!
//! ```
//! use sglink_audio::{AudioConfig, AudioPipe, OpusConfig, PcmFrame};
//!
//! let cfg = AudioConfig::mono();
//! let mut pipe = AudioPipe::new(cfg, OpusConfig::default()).unwrap();
//!
//! let frame = PcmFrame::silent(cfg).unwrap();
//! let packet = pipe.encode_frame(&frame).unwrap();
//! let decoded = pipe.decode(Some(&packet)).unwrap();
//! assert_eq!(decoded.len(), frame.len());
//!
//! // 丢包时传 None：PLC 仍返回完整一帧（不 panic）。
//! let concealed = pipe.decode(None).unwrap();
//! assert_eq!(concealed.len(), frame.len());
//! ```

use crate::codec::{OpusDecoder, OpusEncoder};
use crate::config::{AudioConfig, OpusConfig};
use crate::error::AudioError;
use crate::frame::PcmFrame;

/// 编解码组合：`PcmFrame ↔ Opus 包`（含 PLC / FEC），默认 48 kHz 20 ms 帧。
#[derive(Debug)]
pub struct AudioPipe {
    encoder: OpusEncoder,
    decoder: OpusDecoder,
    config: AudioConfig,
}

impl AudioPipe {
    /// 按帧格式 `config` 与编码参数 `opus_config` 创建流水线。
    ///
    /// # Errors
    ///
    /// `config` / `opus_config` 非法，或 libopus 初始化失败。
    pub fn new(config: AudioConfig, opus_config: OpusConfig) -> Result<Self, AudioError> {
        let encoder = OpusEncoder::new(config, opus_config)?;
        let decoder = OpusDecoder::new(config)?;
        Ok(Self {
            encoder,
            decoder,
            config,
        })
    }

    /// 帧格式（编解码器共用，也是输出 `PcmFrame` 的 config）。
    #[must_use]
    pub const fn config(&self) -> AudioConfig {
        self.config
    }

    /// 底层编码器（只读）。
    #[must_use]
    pub const fn encoder(&self) -> &OpusEncoder {
        &self.encoder
    }

    /// 底层编码器（可变；`set_bitrate` / `in_dtx` / `reset` 等）。
    pub const fn encoder_mut(&mut self) -> &mut OpusEncoder {
        &mut self.encoder
    }

    /// 底层解码器（只读）。
    #[must_use]
    pub const fn decoder(&self) -> &OpusDecoder {
        &self.decoder
    }

    /// 底层解码器（可变；直接使用 `decode_into` / `decode_fec` 等）。
    pub const fn decoder_mut(&mut self) -> &mut OpusDecoder {
        &mut self.decoder
    }

    /// 编码一帧 `PcmFrame` → 一个 Opus 包（校验帧格式与编码器一致）。
    ///
    /// # Errors
    ///
    /// 帧格式不匹配 → [`AudioError::ConfigMismatch`]；libopus 编码失败 →
    /// [`AudioError::Opus`]。
    pub fn encode_frame(&mut self, frame: &PcmFrame) -> Result<Vec<u8>, AudioError> {
        self.encoder.encode_frame(frame)
    }

    /// 解码一个 Opus 包（`None` / 空切片 → PLC 丢包隐藏）→ 固定长度的一帧 `PcmFrame`。
    ///
    /// 包内实际帧长不足 `config.frame_duration_ms` 时（例如对端发了更短帧），返回的
    /// 帧会用静音补齐到 `config` 的帧长，保证可直接入队播放。
    ///
    /// # Errors
    ///
    /// 包损坏 / libopus 解码失败 → [`AudioError::Opus`]。
    pub fn decode(&mut self, packet: Option<&[u8]>) -> Result<PcmFrame, AudioError> {
        let samples_per_channel = self.config.samples_per_frame();
        let decoded = self.decoder.decode(packet, samples_per_channel)?;
        self.pad_to_frame(decoded)
    }

    /// 同 [`AudioPipe::decode`]，但显式要求包存在（空包 → [`AudioError::EmptyFecPacket`]）。
    ///
    /// # Errors
    ///
    /// 空包 → [`AudioError::EmptyFecPacket`]；其它同 [`AudioPipe::decode`]。
    pub fn decode_packet(&mut self, packet: &[u8]) -> Result<PcmFrame, AudioError> {
        if packet.is_empty() {
            return Err(AudioError::EmptyFecPacket);
        }
        self.decode(Some(packet))
    }

    /// 丢包隐藏：生成一帧 PLC 输出（`None` 的便捷入口）。
    ///
    /// # Errors
    ///
    /// libopus 失败 → [`AudioError::Opus`]。
    pub fn conceal(&mut self) -> Result<PcmFrame, AudioError> {
        self.decode(None)
    }

    /// 用**下一帧**包里的带内 FEC 恢复刚刚丢失的一帧 → 一帧 `PcmFrame`。
    ///
    /// 用法：第 N 帧丢失、第 N+1 帧到达时，先 `decode_fec(&packet_n1)` 得到第 N 帧，
    /// 再 `decode(Some(&packet_n1))` 正常解第 N+1 帧（不能对同一解码器先 PLC 再 FEC）。
    ///
    /// # Errors
    ///
    /// 空包 → [`AudioError::EmptyFecPacket`]；其它同 [`AudioPipe::decode`]。
    pub fn decode_fec(&mut self, next_packet: &[u8]) -> Result<PcmFrame, AudioError> {
        if next_packet.is_empty() {
            return Err(AudioError::EmptyFecPacket);
        }
        let samples_per_channel = self.config.samples_per_frame();
        let decoded = self.decoder.decode_fec(next_packet, samples_per_channel)?;
        self.pad_to_frame(decoded)
    }

    /// 运行时修改编码码率（bps）。
    ///
    /// # Errors
    ///
    /// 同 [`OpusEncoder::set_bitrate`]。
    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<(), AudioError> {
        self.encoder.set_bitrate(bitrate)
    }

    /// 编码器是否处于 DTX 静音态（用于决定是否跳过发包）。
    ///
    /// # Errors
    ///
    /// 同 [`OpusEncoder::in_dtx`]。
    pub fn in_dtx(&mut self) -> Result<bool, AudioError> {
        self.encoder.in_dtx()
    }

    /// 重置编码器 / 解码器状态（保留参数）。
    ///
    /// # Errors
    ///
    /// libopus 重置失败 → [`AudioError::Opus`]。
    pub fn reset(&mut self) -> Result<(), AudioError> {
        self.encoder.reset()?;
        self.decoder.reset()
    }

    /// 把（可能较短的）解码结果补齐到 `config` 的一帧长度。
    fn pad_to_frame(&self, mut decoded: Vec<i16>) -> Result<PcmFrame, AudioError> {
        let expected = self.config.samples_per_frame_interleaved();
        // 包内帧长可能比配置长（多帧合并包）：截断到一帧，避免 PcmFrame::new 报错。
        if decoded.len() > expected {
            decoded.truncate(expected);
        }
        if decoded.len() < expected {
            decoded.resize(expected, 0);
        }
        PcmFrame::new(self.config, decoded)
    }
}
