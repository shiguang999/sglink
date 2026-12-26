// SPDX-License-Identifier: AGPL-3.0-or-later
//! # sglink-audio
//!
//! SgLink 的音频层（WP8a + WP8b + WP8d）：**Opus 编解码** + **`cpal` 设备 I/O** +
//! **AEC / NS / AGC 实时音频处理**。
//!
//! - WP8a：Opus 编码 / 解码（48 kHz、1 / 2 声道、20 ms 帧、码率 / FEC / DTX / complexity
//!   可配、PLC 丢包隐藏、带内 FEC 恢复）。底层用 `opus` 0.4（`opusic-sys` 的 bundled
//!   libopus，源码随 crate 提供、cmake 编译，**不依赖系统 libopus**）。
//! - WP8b：`cpal` 0.18 设备枚举（[`enumerate_inputs`] / [`enumerate_outputs`]）、麦克风
//!   采集（[`MicCapture`]）、扬声器播放（[`SpeakerPlayback`]）、采样格式转换（[`f32_to_i16`]
//!   等）、线性重采样（[`LinearResampler`] / [`resample_linear`]）、20 ms 分帧
//!   （[`FrameChunker`]）、有界队列与溢出丢帧（[`PcmQueue`] / [`OverflowPolicy`]），以及
//!   `采集 → 20ms 帧 → Opus → … → 解码 → 播放` 的便捷组合 [`AudioPipe`]。
//! - WP8d：实时音频处理 [`AecProcessor`]（**AEC 回声消除 / NS 降噪 / AGC 自动增益 / HPF**），
//!   基于 WebRTC APM（`webrtc-audio-processing` 2.1，bundled C++ 源码、meson + ninja 构建）。
//!   接口是交错 `i16`、48 kHz、10 / 20 ms 帧：`process(near_end, far_end)`，`far_end` 就是
//!   扬声器正在播放的远端 PCM；另有 `reset`、`stream_delay_ms`、各子模块运行时开关。
//!
//! **没有做**：系统声音 loopback 采集、自适应抖动缓冲、设备热插拔重建、RTP 层 NACK/FEC。
//! 见 README「限制与遗留」。
//!
//! ## 快速开始
//!
//! ```
//! use sglink_audio::{AudioConfig, OpusConfig, OpusDecoder, OpusEncoder};
//!
//! let cfg = AudioConfig::stereo(); // 48 kHz / 2 声道 / 20 ms
//! let mut encoder = OpusEncoder::new(cfg, OpusConfig::default())?;
//! let mut decoder = OpusDecoder::new(cfg)?;
//!
//! // 一帧 20 ms 的 440 Hz + 880 Hz 双音（立体声）
//! let pcm: Vec<i16> = (0..cfg.samples_per_frame())
//!     .flat_map(|i| {
//!         let t = i as f32 / cfg.sample_rate as f32;
//!         let s = ((t * 440.0 * std::f32::consts::TAU).sin()
//!             + (t * 880.0 * std::f32::consts::TAU).sin())
//!             * 8_000.0;
//!         [s as i16, s as i16]
//!     })
//!     .collect();
//!
//! let packet = encoder.encode(&pcm)?; // 一个 Opus 包
//! let decoded = decoder.decode(Some(&packet), cfg.samples_per_frame())?;
//! assert_eq!(decoded.len(), pcm.len());
//!
//! // 丢包：传 None 走 PLC（丢包隐藏），不 panic
//! let concealed = decoder.decode(None, cfg.samples_per_frame())?;
//! assert_eq!(concealed.len(), pcm.len());
//! # Ok::<(), sglink_audio::AudioError>(())
//! ```
//!
//! ## 关键类型
//!
//! - [`AudioConfig`]：采样率 / 声道数 / 帧长（48 kHz、1 或 2 声道、5–60 ms，默认 20 ms）。
//! - [`OpusConfig`]：码率、FEC、DTX、complexity、丢包率估计、应用模式、VBR。
//! - [`PcmFrame`]：与 `AudioConfig` 对齐的一帧交错 `i16` PCM。
//! - [`OpusEncoder`] / [`OpusDecoder`]：有状态编解码器，`&mut self` 串行使用。
//! - [`AudioError`]：配置 / 帧长 / libopus 错误 / 音频 I/O（`AudioIo`）错误。
//! - [`MicCapture`] / [`SpeakerPlayback`]：cpal 采集 / 播放（目标 48 kHz，自动重采样与混声道）。
//! - [`AudioPipe`]：`PcmFrame ↔ Opus 包` 的编解码组合（含 PLC / FEC）。
//! - [`enumerate_inputs`] / [`enumerate_outputs`]：设备枚举（名称 / ID / 是否默认）。
//!
//! ## 与 WebRTC 的关系
//!
//! 编码结果可直接交给 `sglink-rtc` 的 `SampleTrack::write_sample`（Opus，PT 111，每包
//! 一个 20 ms 帧）；`tests/rtc_loopback.rs` 验证了「编码 → RTP 回环 → 解码」。
//! 本 crate 不依赖 `sglink-rtc`（仅 dev-dependency 用于该集成测试）。

#[cfg(feature = "aec")]
mod aec;
mod codec;
mod config;
mod convert;
mod error;
mod frame;
mod io;
mod pipe;
mod queue;
mod resample;

#[cfg(feature = "aec")]
pub use aec::{
    APM_FRAME_DURATION_MS, AecConfig, AecProcessor, AecStats, AgcConfig, AgcMode,
    NoiseSuppressionLevel, SUPPORTED_AEC_FRAME_DURATIONS_MS,
};
pub use codec::{OpusDecoder, OpusEncoder};
pub use config::{
    AudioConfig, FRAME_DURATION_MS, MAX_BITRATE, MAX_COMPLEXITY, MAX_PACKET_BYTES,
    MAX_SAMPLES_PER_CHANNEL, MIN_BITRATE, OpusApplication, OpusConfig, SAMPLE_RATE,
    SAMPLES_PER_FRAME, SUPPORTED_FRAME_DURATIONS_MS,
};
pub use convert::{
    PcmSample, f32_to_i16, f64_to_i16, i8_to_i16, i16_to_f32, i16_to_f64, i16_to_i8, i16_to_i32,
    i16_to_i64, i16_to_u8, i16_to_u16, i16_to_u32, i16_to_u64, i32_to_i16, i64_to_i16,
    is_supported_sample_format, mix_channels, samples_from_i16, samples_to_i16, u8_to_i16,
    u16_to_i16, u32_to_i16, u64_to_i16,
};
/// CPAL 的采样格式枚举（`AudioSampleFormat::F32` 等）；供 [`SelectedStreamFormat`] 使用。
pub use cpal::SampleFormat as AudioSampleFormat;
pub use error::AudioError;
pub use frame::PcmFrame;
pub use io::{
    AudioDeviceInfo, AudioInput, AudioOutput, CaptureConfig, CaptureStats, MicCapture,
    PlaybackConfig, PlaybackStats, SelectedStreamFormat, SpeakerPlayback, choose_stream_format,
    enumerate_inputs, enumerate_outputs,
};
pub use opus::{ErrorCode as OpusErrorCode, version as opus_version};
pub use pipe::AudioPipe;
pub use queue::{
    DEFAULT_QUEUE_CAPACITY_FRAMES, FrameChunker, OverflowPolicy, PcmQueue, PushReport, QueueStats,
};
pub use resample::{LinearResampler, resample_linear};
