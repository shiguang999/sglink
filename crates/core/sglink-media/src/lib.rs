// SPDX-License-Identifier: AGPL-3.0-or-later
//! # sglink-media
//!
//! SgLink 媒体质量、软件编解码与屏幕采集（WP7e / WP7l）：
//!
//! - [`quality`]：画质档位（低/中/高）、画面偏好（画质/平衡/帧率）、按分辨率 × 帧率的
//!   码率预算表（对齐 CrossDesk `USER_GUIDE.md`）、用户上限、LAN 高清档（10–100 Mbps）；
//! - [`qos`]：纯逻辑 QoS 自适应控制器（RTT/ACK 时延/丢包/接收估计/帧时间 → 码率、
//!   帧率、分辨率建议），带滞回、恢复窗口与上下限；
//! - [`codec`]：OpenH264 0.9 封装（[`codec::VideoEncoder`] / [`codec::VideoDecoder`]，
//!   YUV420 → Annex-B，可配置码率/帧率/分辨率；运行时改参数通过重建编码器实现）。
//! - [`capture`]：xcap 0.11 屏幕采集（[`capture::list_monitors`] /
//!   [`capture::ScreenCapture`] / [`capture::CapturedFrame`]），RGBA → BT.601 limited-range
//!   I420，可直接喂 [`codec::VideoEncoder`]；需要系统屏幕录制/共享权限（macOS 见模块文档）。
//!
//! 对应文档：
//! - [技术框架选型 v5 · §5 画质「清晰 / 流畅 / 跟手」](../../../docs/技术框架选型-v5-全平台与音视频.md)
//! - [调研 · CrossDesk vs mxpyrd 画质与框架对比](../../../docs/调研-CrossDesk-vs-mxpyrd-画质与框架对比.md)
//! - [实施计划 v8 · §9 S2 WP7e](../../../docs/计划-v8-实施计划.md)
//! - [实施计划 v8 · §15 S5 WP7l](../../../docs/计划-v8-实施计划.md)
//!
//! ## 最小用法
//!
//! ```
//! use sglink_media::{Preference, QualityPreset, VideoSettings};
//! use sglink_media::qos::{QosConfig, QosController, QosSample};
//!
//! // 1. 用户选择 → 初始目标与上限（默认 1080p30 高清 / 画质优先 = 8.5 Mbps 目标 / 10 Mbps 上限）
//! let settings = VideoSettings::default();
//! let resolved = settings.resolve();
//! assert_eq!(resolved.target_bitrate_bps, 8_500_000);
//! assert_eq!(resolved.max_bitrate_bps, 10_000_000);
//!
//! // 2. QoS 控制器：连续 3 个差样本才降档，连续 3 秒好样本才升档
//! let mut qos = QosController::from_resolved(&resolved, QosConfig::default());
//! let mut decision = qos.observe(&QosSample::congested(), 0);
//! assert_eq!(decision.action, sglink_media::QosAction::Hold);
//! decision = qos.observe(&QosSample::congested(), 500);
//! decision = qos.observe(&QosSample::congested(), 1000);
//! assert_eq!(decision.action, sglink_media::QosAction::Downgrade);
//! assert_eq!(decision.target.fps, 15);
//!
//! // 3. 把目标交给编码器（真实编码需要 OpenH264；这里只演示配置换算）
//! let mut encoder_config = sglink_media::VideoEncoderConfig::from_resolved(&resolved);
//! encoder_config = encoder_config.with_fps(decision.target.fps);
//! assert_eq!(encoder_config.fps, 15);
//!
//! // 低/中/高、偏好、LAN 高清均可显式选择
//! let _ = settings
//!     .with_quality(QualityPreset::Medium)
//!     .with_preference(Preference::FrameRate)
//!     .with_resolution(sglink_media::Resolution::R2560x1440)
//!     .with_fps(60);
//! ```
//!
//! 设计细节与限制见 [`quality`]、[`qos`]、[`codec`]、[`capture`] 模块文档及 `README.md`。

pub mod capture;
pub mod codec;
pub mod error;
pub mod qos;
pub mod quality;

pub use capture::{CaptureError, CapturedFrame, MonitorInfo, ScreenCapture};
pub use codec::{
    EncodedFrame, EncodedFrameKind, H264Profile, VideoDecoder, VideoEncoder, VideoEncoderConfig,
    YuvFrame,
};
pub use error::MediaError;
pub use qos::{QosAction, QosBounds, QosConfig, QosController, QosDecision, QosSample, QosTarget};
pub use quality::{
    BALANCED_START_FPS, LAN_HD_MAX_MBPS, LAN_HD_MIN_MBPS, LAN_HD_STEPS_MBPS, LanHd, MAX_FPS,
    MIN_BITRATE_BPS, MIN_FPS, Preference, QualityPreset, Resolution, ResolvedSettings, TABLE_FPS,
    VideoSettings, bitrate_budget, bitrate_cap,
};
