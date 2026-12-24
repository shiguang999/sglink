// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-audio` 的错误类型。

use thiserror::Error;

use crate::config::AudioConfig;

/// `sglink-audio` 的错误。
#[derive(Debug, Error)]
pub enum AudioError {
    /// 采样率不受支持（当前仅支持 Opus 的 48 kHz）。
    #[error("unsupported sample rate {0} Hz (only 48000 Hz is supported)")]
    UnsupportedSampleRate(u32),

    /// 声道数不受支持（仅支持 1 / 2）。
    #[error("unsupported channel count {0} (only 1 or 2 channels are supported)")]
    UnsupportedChannels(u16),

    /// 帧长不受支持（支持 5 / 10 / 20 / 40 / 60 ms）。
    #[error("unsupported frame duration {0} ms (supported: 5, 10, 20, 40, 60)")]
    UnsupportedFrameDuration(u32),

    /// 码率超出 Opus 允许的范围。
    #[error("invalid bitrate {0} bps (expected 500..=512000)")]
    InvalidBitrate(u32),

    /// `complexity` 超出 0..=10。
    #[error("invalid complexity {0} (expected 0..=10)")]
    InvalidComplexity(u8),

    /// 丢包率估计超出 0..=100。
    #[error("invalid packet loss percentage {0} (expected 0..=100)")]
    InvalidPacketLoss(u8),

    /// 传给编码器的 PCM 长度与 `AudioConfig` 的 20 ms 帧不匹配。
    #[error("PCM frame size mismatch: expected {expected} interleaved samples, got {got}")]
    InvalidFrameSize {
        /// 期望的交错样本数（每帧样本数 × 声道数）。
        expected: usize,
        /// 实际传入的交错样本数。
        got: usize,
    },

    /// `PcmFrame` 的 `AudioConfig` 与编解码器的配置不一致。
    #[error("audio config mismatch: expected {expected:?}, got {got:?}")]
    ConfigMismatch {
        /// 编解码器的配置。
        expected: AudioConfig,
        /// 传入帧的配置。
        got: AudioConfig,
    },

    /// `decode` 的 `out_len` 不合法（每声道样本数，1..=5760）。
    #[error("invalid output length {samples_per_channel} samples/channel (expected 1..={max})")]
    InvalidOutputLength {
        /// 调用方要求的每声道样本数。
        samples_per_channel: usize,
        /// 允许的最大值（120 ms @ 48 kHz）。
        max: usize,
    },

    /// `decode_into` 的输出缓冲区长度不是声道数的整数倍。
    #[error("output buffer length {len} is not a non-empty multiple of {channels} channels")]
    InvalidOutputBuffer {
        /// 输出缓冲区的交错样本数。
        len: usize,
        /// 声道数。
        channels: u16,
    },

    /// 调用 FEC 恢复时没有提供「下一帧」数据包。
    #[error("FEC recovery requires the next (non-empty) packet")]
    EmptyFecPacket,

    /// libopus 返回了错误。
    #[error("libopus {operation} failed: {source}")]
    Opus {
        /// 失败的 libopus 操作（`encoder_create` / `encode` / `decode` 等）。
        operation: &'static str,
        /// 原始 `opus::Error`。
        #[source]
        source: opus::Error,
    },
}
