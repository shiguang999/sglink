// SPDX-License-Identifier: AGPL-3.0-or-later
//! # sglink-audio
//!
//! SgLink 的音频编解码层（WP8a）：**Opus 编码 / 解码**（48 kHz、1 / 2 声道、20 ms 帧、
//! 码率 / FEC / DTX / complexity 可配、PLC 丢包隐藏、带内 FEC 恢复）。
//!
//! 底层用 `opus` 0.4（`opusic-sys` 的 bundled libopus，源码随 crate 提供、cmake 编译，
//! **不依赖系统 libopus**）。本 crate 只负责「PCM ↔ Opus 包」；采集 / 播放（`cpal`）、
//! 回声消除（WebRTC APM）、抖动缓冲、重采样尚未实现，见 README「限制与遗留」。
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
//! - [`AudioError`]：配置 / 帧长 / libopus 错误。
//!
//! ## 与 WebRTC 的关系
//!
//! 编码结果可直接交给 `sglink-rtc` 的 `SampleTrack::write_sample`（Opus，PT 111，每包
//! 一个 20 ms 帧）；`tests/rtc_loopback.rs` 验证了「编码 → RTP 回环 → 解码」。
//! 本 crate 不依赖 `sglink-rtc`（仅 dev-dependency 用于该集成测试）。

mod codec;
mod config;
mod error;
mod frame;

pub use codec::{OpusDecoder, OpusEncoder};
pub use config::{
    AudioConfig, FRAME_DURATION_MS, MAX_BITRATE, MAX_COMPLEXITY, MAX_PACKET_BYTES,
    MAX_SAMPLES_PER_CHANNEL, MIN_BITRATE, OpusApplication, OpusConfig, SAMPLE_RATE,
    SAMPLES_PER_FRAME, SUPPORTED_FRAME_DURATIONS_MS,
};
pub use error::AudioError;
pub use frame::PcmFrame;
pub use opus::{ErrorCode as OpusErrorCode, version as opus_version};
