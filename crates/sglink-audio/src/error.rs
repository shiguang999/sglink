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

    /// 重采样 / 设备 I/O 用了无效采样率（必须大于 0）。
    #[error("invalid sample rate {0} Hz (must be greater than 0)")]
    InvalidSampleRate(u32),

    /// 交错样本长度不是声道数的整数倍。
    #[error("sample buffer length {len} is not a multiple of {channels} channel(s)")]
    InvalidChannelAlignment {
        /// 传入的交错样本数。
        len: usize,
        /// 声道数。
        channels: u16,
    },

    /// 设备 / 流采用的采样格式不在本 crate 支持范围内（例如 24-bit / DSD）。
    #[error("unsupported device sample format: {0}")]
    UnsupportedSampleFormat(String),

    /// 找不到默认音频设备（输入或输出）。
    #[error("no default {direction} audio device available")]
    NoDefaultDevice {
        /// `"input"` 或 `"output"`。
        direction: &'static str,
    },

    /// 按名称 / ID 指定的音频设备不存在。
    #[error("audio device not found: {0}")]
    DeviceNotFound(String),

    /// 设备没有可用的输入 / 输出流配置。
    #[error("no supported {direction} audio stream configuration found")]
    NoSupportedConfig {
        /// `"input"` 或 `"output"`。
        direction: &'static str,
    },

    /// cpal 音频 I/O 操作失败（设备不可用 / 权限拒绝 / 配置不支持 / 流错误）。
    #[error("audio I/O `{operation}` failed: {source}")]
    AudioIo {
        /// 失败的 I/O 操作（`default_input_device` / `build_input_stream` / `play` 等）。
        operation: &'static str,
        /// 原始 `cpal::Error`（可用 `kind()` 区分 `PermissionDenied` / `DeviceBusy` 等）。
        #[source]
        source: cpal::Error,
    },

    /// 采集通道已关闭（采集器被停止并丢弃，或发送端全部释放）。
    #[error("audio capture channel closed (capture stopped or dropped)")]
    CaptureClosed,

    /// 等待采集帧超时。
    #[error("timed out waiting for a captured audio frame after {timeout_ms} ms")]
    CaptureTimeout {
        /// 等待毫秒数。
        timeout_ms: u64,
    },

    /// 采集接收端已被 `spawn_reader` / `take_receiver` 取走。
    #[error("capture receiver has already been taken")]
    ReceiverTaken,

    /// 有界队列的容量为 0（至少保留 1 帧）。
    #[error("invalid audio queue capacity {0} frames (expected >= 1)")]
    InvalidQueueCapacity(usize),

    /// 入队样本数不是 `AudioConfig` 整帧（20 ms 交错）的整数倍。
    #[error(
        "PCM length {len} is not a multiple of the frame size {frame_samples} interleaved samples"
    )]
    InvalidFrameAlignment {
        /// 实际传入的交错样本数。
        len: usize,
        /// 一帧的交错样本数（`samples_per_frame_interleaved()`）。
        frame_samples: usize,
    },

    /// AEC / NS / AGC 的帧长不受支持（WebRTC APM 只接受 10 / 20 ms 帧）。
    #[error("unsupported AEC frame duration {0} ms (only 10 or 20 ms are supported)")]
    UnsupportedAecFrameDuration(u32),

    /// AEC / NS / AGC 配置本身不合法（取值越界等）。
    #[error("unsupported audio processing configuration: {0}")]
    UnsupportedAudioProcessingConfig(String),

    /// WebRTC 音频处理（AEC3 / NS / AGC）返回了错误。
    #[cfg(feature = "aec")]
    #[error("WebRTC audio processing `{operation}` failed: {source}")]
    AudioProcessing {
        /// 失败的 APM 操作（`processor_create` / `process_capture_frame` 等）。
        operation: &'static str,
        /// 原始 `webrtc_audio_processing::Error`。
        #[source]
        source: webrtc_audio_processing::Error,
    },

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
