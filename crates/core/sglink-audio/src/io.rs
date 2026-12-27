// SPDX-License-Identifier: AGPL-3.0-or-later
//! cpal 音频 I/O（WP8b）：设备枚举、麦克风采集、扬声器播放。
//!
//! - [`enumerate_inputs`] / [`enumerate_outputs`]：列出系统输入 / 输出设备（名称、ID、
//!   是否系统默认、默认配置摘要）。不打开流，通常不需要麦克风权限。
//! - [`MicCapture`]：打开默认输入设备（或按名称 / ID 指定），优先选择 **48 kHz、目标
//!   声道数**（默认 2ch）；设备不支持时取最近的采样率 / 声道并自动**线性重采样到
//!   48 kHz**、混到目标声道；回调里把设备样本转成 `i16`、切成 20 ms 的 [`PcmFrame`]，
//!   经**有界 std mpsc 通道**交给消费者（通道满时丢新帧，计入 `frames_dropped`）。
//!   提供 [`MicCapture::start`] / [`MicCapture::stop`]、`try_recv_frame` /
//!   `recv_frame_timeout` / `take_receiver` / `spawn_reader`。
//! - [`SpeakerPlayback`]：打开默认输出设备（或指定），把调用方入队的 48 kHz `i16` PCM
//!   （[`PcmFrame`] 或任意对齐的样本）经线性重采样 / 声道混音 / 格式转换后送给设备；
//!   队列有界，溢出按 [`OverflowPolicy`] 丢最旧（默认）或丢最新。
//!
//! ## 线程与平台
//!
//! `MicCapture` / `SpeakerPlayback` 内部持有 `cpal::Stream`。macOS CoreAudio 的
//! `Stream` 不是 `Send`，因此**请在创建它们的线程里持有并 start/stop**；把
//! `take_receiver()` 得到的 `Receiver<PcmFrame>` 或 `spawn_reader` 的回调交给工作线程
//! 是安全的（`PcmFrame` / `Receiver` 都是 `Send`）。
//!
//! ## 限制（详见 README）
//!
//! - 没有 AEC / NS / AGC、没有自适应抖动缓冲、没有设备热插拔重建、没有系统声音
//!   loopback 采集；
//! - 采集 / 播放回调里为简化做少量 `Vec` 分配（非严格 RT 安全）；真正的通话前应改为
//!   预分配 / 无锁环形缓冲；
//! - 仅支持 f32/f64/i16/i32/i64/u8/u16/u32/u64 设备采样类型（I24/U24/DSD 会报错，
//!   选配置时会优先避开）。

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    Device, SampleFormat, Stream, StreamConfig, SupportedStreamConfig, SupportedStreamConfigRange,
};

use crate::config::AudioConfig;
use crate::convert::{PcmSample, is_supported_sample_format, mix_channels, samples_to_i16};
use crate::error::AudioError;
use crate::frame::PcmFrame;
use crate::queue::{DEFAULT_QUEUE_CAPACITY_FRAMES, FrameChunker, OverflowPolicy, PcmQueue};
use crate::resample::LinearResampler;

/// 设备列表里的一个音频设备（输入或输出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    /// 人类可读设备名（`cpal::DeviceDescription::name`，失败时退化为 `Device` 的显示名）。
    pub name: String,
    /// 设备 ID（`<host>:<backend-id>`，如 `coreaudio:…` / `wasapi:{…}` / `alsa:hw:0,0`），
    /// 可传给 `CaptureConfig.device` / `PlaybackConfig.device` 精确选择。
    pub id: String,
    /// 是否为系统默认输入 / 输出设备。
    pub is_default: bool,
    /// 默认配置的声道数（取不到时为 `None`）。
    pub default_channels: Option<u16>,
    /// 默认配置的采样率（Hz；取不到时为 `None`）。
    pub default_sample_rate: Option<u32>,
    /// 默认配置的采样格式（`"f32"` / `"i16"` …；取不到时为 `None`）。
    pub default_sample_format: Option<String>,
}

/// 从设备支持配置中**实际选中**的流格式（可能不同于目标：靠重采样 / 混声道补齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectedStreamFormat {
    /// 设备侧声道数。
    pub channels: u16,
    /// 设备侧采样率（Hz）。
    pub sample_rate: u32,
    /// 设备侧采样格式。
    pub sample_format: SampleFormat,
}

impl SelectedStreamFormat {
    /// 设备采样率是否与目标不同（需要重采样）。
    #[must_use]
    pub const fn needs_resample(&self, target: AudioConfig) -> bool {
        self.sample_rate != target.sample_rate
    }

    /// 设备声道数是否与目标不同（需要混声道）。
    #[must_use]
    pub const fn needs_channel_mix(&self, target: AudioConfig) -> bool {
        self.channels != target.channels
    }

    /// 是否完全等于目标格式（无需重采样 / 混声道）。
    #[must_use]
    pub const fn matches(&self, target: AudioConfig) -> bool {
        self.sample_rate == target.sample_rate && self.channels == target.channels
    }
}

/// 在设备支持配置里为目标格式选一个「最近」的具体配置。
///
/// 评分顺序（越小越好）：
///
/// 1. 采样格式被本 crate 支持（f32/f64/i16/i32/i64/u8/u16/u32/u64；I24/U24/DSD 排后）；
/// 2. 采样率离目标（48 kHz）最近——范围内含 48k 就直接选 48k，否则取最近端点；
/// 3. 声道数离目标最近；
/// 4. 采样格式偏好：`f32 > i16 > f64 > i32 > i8 > u8 > u16 > u32 > i64 > u64`。
///
/// 因此「48 kHz 单声道」优先于「44.1 kHz 立体声」；「48 kHz 立体声」优先于
/// 「48 kHz 单声道」。空列表返回 `None`。
#[must_use]
pub fn choose_stream_format(
    ranges: &[SupportedStreamConfigRange],
    target: AudioConfig,
) -> Option<SelectedStreamFormat> {
    let preferred_rate = target.sample_rate;
    let preferred_channels = target.channels;
    ranges
        .iter()
        .map(|range| {
            let min = range.min_sample_rate();
            let max = range.max_sample_rate();
            let rate = if (min..=max).contains(&preferred_rate) {
                preferred_rate
            } else if preferred_rate < min {
                min
            } else {
                max
            };
            let sample_format = range.sample_format();
            let score = (
                u8::from(!is_supported_sample_format(sample_format)),
                rate.abs_diff(preferred_rate),
                range.channels().abs_diff(preferred_channels),
                format_rank(sample_format),
            );
            (
                score,
                SelectedStreamFormat {
                    channels: range.channels(),
                    sample_rate: rate,
                    sample_format,
                },
            )
        })
        .min_by_key(|(score, _)| *score)
        .map(|(_, format)| format)
}

/// 采样格式的偏好排序（0 最好；不支持的类型排 100）。
fn format_rank(format: SampleFormat) -> u8 {
    match format {
        SampleFormat::F32 => 0,
        SampleFormat::I16 => 1,
        SampleFormat::F64 => 2,
        SampleFormat::I32 => 3,
        SampleFormat::I8 => 4,
        SampleFormat::U8 => 5,
        SampleFormat::U16 => 6,
        SampleFormat::U32 => 7,
        SampleFormat::I64 => 8,
        SampleFormat::U64 => 9,
        // I24 / U24 / DSD 未实现（需要额外的 24-bit 打包处理）。
        _ => 100,
    }
}

fn device_name(device: &Device) -> String {
    device
        .description()
        .map(|description| description.name().to_owned())
        .unwrap_or_else(|_| device.to_string())
}

fn device_id(device: &Device) -> String {
    device.id().map(|id| id.to_string()).unwrap_or_default()
}

fn device_info(
    device: &Device,
    default_id: Option<&str>,
    default_config: Option<SupportedStreamConfig>,
) -> AudioDeviceInfo {
    let id = device_id(device);
    let is_default = default_id.is_some_and(|wanted| wanted == id);
    AudioDeviceInfo {
        name: device_name(device),
        id,
        is_default,
        default_channels: default_config.as_ref().map(SupportedStreamConfig::channels),
        default_sample_rate: default_config
            .as_ref()
            .map(SupportedStreamConfig::sample_rate),
        default_sample_format: default_config
            .as_ref()
            .map(|config| config.sample_format().to_string()),
    }
}

/// 枚举系统输入设备（麦克风等）。不打开流、通常不需要权限。
///
/// 无设备时返回空 `Vec`；主机不可用 / 枚举失败返回 [`AudioError::AudioIo`]。
/// 调用方应容错（无设备 / 无权限的机器上跳过 UI 或提示）。
///
/// # Errors
///
/// `cpal::HostTrait::input_devices` 失败 → [`AudioError::AudioIo`]。
pub fn enumerate_inputs() -> Result<Vec<AudioDeviceInfo>, AudioError> {
    let host = cpal::default_host();
    let default_id = host.default_input_device().as_ref().map(device_id);
    let devices = host.input_devices().map_err(|source| AudioError::AudioIo {
        operation: "input_devices",
        source,
    })?;
    Ok(devices
        .map(|device| {
            let config = device.default_input_config().ok();
            device_info(&device, default_id.as_deref(), config)
        })
        .collect())
}

/// 枚举系统输出设备（扬声器 / 耳机等）。语义同 [`enumerate_inputs`]。
///
/// # Errors
///
/// `cpal::HostTrait::output_devices` 失败 → [`AudioError::AudioIo`]。
pub fn enumerate_outputs() -> Result<Vec<AudioDeviceInfo>, AudioError> {
    let host = cpal::default_host();
    let default_id = host.default_output_device().as_ref().map(device_id);
    let devices = host
        .output_devices()
        .map_err(|source| AudioError::AudioIo {
            operation: "output_devices",
            source,
        })?;
    Ok(devices
        .map(|device| {
            let config = device.default_output_config().ok();
            device_info(&device, default_id.as_deref(), config)
        })
        .collect())
}

fn matches_selector(device: &Device, wanted: &str) -> bool {
    device_name(device) == wanted || device_id(device) == wanted
}

fn open_input_device(selector: Option<&str>) -> Result<Device, AudioError> {
    let host = cpal::default_host();
    match selector {
        None => host
            .default_input_device()
            .ok_or(AudioError::NoDefaultDevice { direction: "input" }),
        Some(wanted) => {
            let mut devices = host.input_devices().map_err(|source| AudioError::AudioIo {
                operation: "input_devices",
                source,
            })?;
            devices
                .find(|device| matches_selector(device, wanted))
                .ok_or_else(|| AudioError::DeviceNotFound(wanted.to_owned()))
        }
    }
}

fn open_output_device(selector: Option<&str>) -> Result<Device, AudioError> {
    let host = cpal::default_host();
    match selector {
        None => host
            .default_output_device()
            .ok_or(AudioError::NoDefaultDevice {
                direction: "output",
            }),
        Some(wanted) => {
            let mut devices = host
                .output_devices()
                .map_err(|source| AudioError::AudioIo {
                    operation: "output_devices",
                    source,
                })?;
            devices
                .find(|device| matches_selector(device, wanted))
                .ok_or_else(|| AudioError::DeviceNotFound(wanted.to_owned()))
        }
    }
}

/// 收集设备支持配置；若 `supported_*_configs` 为空 / 失败则退回到默认配置。
fn device_ranges(
    device: &Device,
    input: bool,
) -> Result<Vec<SupportedStreamConfigRange>, AudioError> {
    let ranges: Vec<SupportedStreamConfigRange> = if input {
        device
            .supported_input_configs()
            .map(|configs| configs.collect::<Vec<_>>())
            .unwrap_or_default()
    } else {
        device
            .supported_output_configs()
            .map(|configs| configs.collect::<Vec<_>>())
            .unwrap_or_default()
    };
    if !ranges.is_empty() {
        return Ok(ranges);
    }
    let default_config = if input {
        device.default_input_config().ok()
    } else {
        device.default_output_config().ok()
    };
    let config = default_config.ok_or(AudioError::NoSupportedConfig {
        direction: if input { "input" } else { "output" },
    })?;
    Ok(vec![SupportedStreamConfigRange::new(
        config.channels(),
        config.sample_rate(),
        config.sample_rate(),
        *config.buffer_size(),
        config.sample_format(),
    )])
}

/// 采集配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureConfig {
    /// 目标 PCM 格式：48 kHz / 1 或 2 声道 / 5–60 ms（默认立体声 20 ms）。
    /// 设备侧格式不同时会自动重采样 / 混声道到该目标。
    pub target: AudioConfig,
    /// 设备选择：`None` = 系统默认输入设备；`Some(name 或 id)` = 精确匹配。
    pub device: Option<String>,
    /// 采集→消费者通道容量（以目标帧计；默认 20 帧 = 400 ms）。满时**丢新帧**，
    /// 并计入 [`CaptureStats::frames_dropped`]。
    pub max_queued_frames: usize,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            target: AudioConfig::default(),
            device: None,
            max_queued_frames: DEFAULT_QUEUE_CAPACITY_FRAMES,
        }
    }
}

/// 播放配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackConfig {
    /// 目标 PCM 格式：调用方入队的 `PcmFrame` / `i16` 必须是 48 kHz、该声道数。
    /// 设备侧格式不同时会自动重采样 / 混声道到设备。
    pub target: AudioConfig,
    /// 设备选择：`None` = 系统默认输出设备；`Some(name 或 id)` = 精确匹配。
    pub device: Option<String>,
    /// 队列容量（以目标帧计；默认 20 帧 = 400 ms）。
    pub max_queued_frames: usize,
    /// 溢出策略：默认 `DropOldest`（丢最旧，保持低延迟）。
    pub overflow: OverflowPolicy,
}

impl Default for PlaybackConfig {
    fn default() -> Self {
        Self {
            target: AudioConfig::default(),
            device: None,
            max_queued_frames: DEFAULT_QUEUE_CAPACITY_FRAMES,
            overflow: OverflowPolicy::default(),
        }
    }
}

/// [`MicCapture`] 的累计统计快照。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CaptureStats {
    /// cpal 回调次数。
    pub callbacks: u64,
    /// 从设备回调收到的设备侧样本总数（未混声道 / 未重采样）。
    pub input_samples: u64,
    /// 成功送入消费者通道的 20 ms 帧数。
    pub frames_produced: u64,
    /// 通道满导致丢弃的帧数（丢新帧策略）。
    pub frames_dropped: u64,
    /// cpal 流错误回调次数（xrun / 设备掉线等）。
    pub stream_errors: u64,
}

/// [`SpeakerPlayback`] 的累计统计快照。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlaybackStats {
    /// cpal 输出回调次数。
    pub callbacks: u64,
    /// 实际播放的目标帧数（48 kHz、目标声道；从队列取出并写入设备）。
    pub frames_played: u64,
    /// 因队列 / 重采样器补给不足，用静音填补的**设备输出帧**数（欠载）。
    pub underrun_frames: u64,
    /// 入队时因溢出被丢弃的目标帧数。
    pub dropped_frames: u64,
    /// cpal 流错误回调次数（xrun / 设备掉线等）。
    pub stream_errors: u64,
}

#[derive(Debug, Default)]
struct CaptureCounters {
    callbacks: AtomicU64,
    input_samples: AtomicU64,
    frames_produced: AtomicU64,
    frames_dropped: AtomicU64,
    stream_errors: AtomicU64,
}

#[derive(Debug, Default)]
struct PlaybackCounters {
    callbacks: AtomicU64,
    frames_played: AtomicU64,
    underrun_frames: AtomicU64,
    stream_errors: AtomicU64,
}

fn read(counter: &AtomicU64) -> u64 {
    counter.load(Ordering::Relaxed)
}

/// 采集回调的转换流水线：设备采样 → i16 → 混声道 → 重采样到 48k → 切 20 ms 帧 → channel。
struct CapturePipeline {
    device_channels: u16,
    target: AudioConfig,
    resampler: Option<LinearResampler>,
    chunker: FrameChunker,
    tx: SyncSender<PcmFrame>,
    counters: Arc<CaptureCounters>,
}

impl CapturePipeline {
    fn new(
        format: SelectedStreamFormat,
        target: AudioConfig,
        tx: SyncSender<PcmFrame>,
        counters: Arc<CaptureCounters>,
    ) -> Result<Self, AudioError> {
        let resampler = if format.needs_resample(target) {
            Some(LinearResampler::new(
                format.sample_rate,
                target.sample_rate,
                target.channels,
            )?)
        } else {
            None
        };
        let chunker = FrameChunker::new(target)?;
        Ok(Self {
            device_channels: format.channels,
            target,
            resampler,
            chunker,
            tx,
            counters,
        })
    }

    fn process<T: PcmSample>(&mut self, data: &[T]) {
        self.counters.callbacks.fetch_add(1, Ordering::Relaxed);
        self.counters
            .input_samples
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        if data.is_empty() {
            return;
        }

        let raw = samples_to_i16(data);
        let mixed = match mix_channels(&raw, self.device_channels, self.target.channels) {
            Ok(mixed) => mixed,
            // 设备在构建后被换掉 / 返回了异常声道数：丢弃本次回调，不 panic。
            Err(_) => return,
        };

        let resampled_buf;
        let pcm: &[i16] = if let Some(resampler) = &mut self.resampler {
            let mut out = Vec::new();
            resampler.process(&mixed, &mut out);
            resampled_buf = out;
            &resampled_buf
        } else {
            &mixed
        };

        let mut frames = Vec::new();
        self.chunker.push(pcm, &mut frames);
        for samples in frames {
            let Ok(frame) = PcmFrame::new(self.target, samples) else {
                continue;
            };
            match self.tx.try_send(frame) {
                Ok(()) => {
                    self.counters
                        .frames_produced
                        .fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Full(_)) => {
                    // 消费者落后：丢新帧（默认策略），计入统计。
                    self.counters.frames_dropped.fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => {
                    // 消费者已放弃接收；采集流继续跑但不堆积数据。
                }
            }
        }
    }
}

/// 麦克风采集：打开输入设备 → 48 kHz 20 ms `PcmFrame` 流（经有界 channel）。
///
/// ```
/// # fn demo() -> Result<(), sglink_audio::AudioError> {
/// use std::time::Duration;
/// use sglink_audio::MicCapture;
///
/// let mut capture = MicCapture::new()?; // 默认输入设备；目标 48 kHz / 2ch / 20ms
/// capture.start()?;
/// // 等第一帧（超时不影响后续 stop）：
/// if let Ok(frame) = capture.recv_frame_timeout(Duration::from_millis(500)) {
///     assert_eq!(frame.config().sample_rate, 48_000);
/// }
/// capture.stop()?;
/// # Ok(())
/// # }
/// ```
///
/// `new()` 会在**构造时**打开设备并建流（尚未 `play()`）；无输入设备 → `NoDefaultDevice`；
/// 指定设备不存在 → `DeviceNotFound`；macOS 麦克风权限被拒 → `AudioIo { source }`，可
/// 用 `source.kind() == cpal::ErrorKind::PermissionDenied` 识别。[`Drop`] 会释放流。
pub struct MicCapture {
    device_name: String,
    device_id: String,
    format: SelectedStreamFormat,
    target: AudioConfig,
    stream: Stream,
    receiver: Option<Receiver<PcmFrame>>,
    counters: Arc<CaptureCounters>,
    running: bool,
    max_queued_frames: usize,
}

impl fmt::Debug for MicCapture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MicCapture")
            .field("device_name", &self.device_name)
            .field("device_id", &self.device_id)
            .field("format", &self.format)
            .field("target", &self.target)
            .field("running", &self.running)
            .field("max_queued_frames", &self.max_queued_frames)
            .field("receiver_taken", &self.receiver.is_none())
            .finish_non_exhaustive()
    }
}

impl MicCapture {
    /// 打开系统默认输入设备，目标格式 `AudioConfig::default()`（48 kHz / 2ch / 20 ms）。
    ///
    /// # Errors
    ///
    /// 无默认输入设备、设备不可用、权限被拒、无可用配置、采样格式不支持等。
    pub fn new() -> Result<Self, AudioError> {
        Self::with_config(CaptureConfig::default())
    }

    /// 按 [`CaptureConfig`] 打开输入设备并建流（未启动；调用 [`MicCapture::start`]）。
    ///
    /// # Errors
    ///
    /// `target` 非法、设备不存在 / 无默认设备、配置选择失败、采样格式不支持、
    /// 或 `build_input_stream` / `build_stream.play` 失败（权限 / 设备忙等）。
    pub fn with_config(config: CaptureConfig) -> Result<Self, AudioError> {
        config.target.validate()?;
        if config.max_queued_frames == 0 {
            return Err(AudioError::InvalidQueueCapacity(0));
        }
        let device = open_input_device(config.device.as_deref())?;
        let ranges = device_ranges(&device, true)?;
        let format = choose_stream_format(&ranges, config.target)
            .ok_or(AudioError::NoSupportedConfig { direction: "input" })?;
        if !is_supported_sample_format(format.sample_format) {
            return Err(AudioError::UnsupportedSampleFormat(
                format.sample_format.to_string(),
            ));
        }
        let (tx, rx) = mpsc::sync_channel::<PcmFrame>(config.max_queued_frames);
        let counters = Arc::new(CaptureCounters::default());
        let pipeline = CapturePipeline::new(format, config.target, tx, Arc::clone(&counters))?;
        let stream = build_capture_stream(&device, format, pipeline, Arc::clone(&counters))?;

        Ok(Self {
            device_name: device_name(&device),
            device_id: device_id(&device),
            format,
            target: config.target,
            stream,
            receiver: Some(rx),
            counters,
            running: false,
            max_queued_frames: config.max_queued_frames,
        })
    }

    /// 开始采集（等价于 cpal `Stream::play`；cpal 0.18 建流后默认是停止状态）。
    ///
    /// # Errors
    ///
    /// 流启动失败（设备掉线 / 流失效）→ [`AudioError::AudioIo`]。
    pub fn start(&mut self) -> Result<(), AudioError> {
        self.stream.play().map_err(|source| AudioError::AudioIo {
            operation: "input_stream_play",
            source,
        })?;
        self.running = true;
        Ok(())
    }

    /// 暂停采集（cpal `Stream::pause`）。暂停期间不产生新帧；通道里已排队的帧仍可读取。
    ///
    /// # Errors
    ///
    /// 后端不支持暂停或设备掉线 → [`AudioError::AudioIo`]。失败时 `is_running` 保持 true。
    pub fn stop(&mut self) -> Result<(), AudioError> {
        self.stream.pause().map_err(|source| AudioError::AudioIo {
            operation: "input_stream_pause",
            source,
        })?;
        self.running = false;
        Ok(())
    }

    /// 是否已 start 且未 stop。
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.running
    }

    /// 实际打开的设备名。
    #[must_use]
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// 实际打开的 device id。
    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// 设备侧实际选中的流格式。
    #[must_use]
    pub const fn format(&self) -> SelectedStreamFormat {
        self.format
    }

    /// 目标 PCM 格式（输出 `PcmFrame` 的 config）。
    #[must_use]
    pub const fn target(&self) -> AudioConfig {
        self.target
    }

    /// 设备采样率是否与目标不同（正在线性重采样到 48 kHz）。
    #[must_use]
    pub const fn is_resampled(&self) -> bool {
        self.format.needs_resample(self.target)
    }

    /// 设备声道数是否与目标不同（正在自动混声道）。
    #[must_use]
    pub const fn is_channel_mixed(&self) -> bool {
        self.format.needs_channel_mix(self.target)
    }

    /// 通道容量（帧）。
    #[must_use]
    pub const fn max_queued_frames(&self) -> usize {
        self.max_queued_frames
    }

    /// 当前累计统计。
    #[must_use]
    pub fn stats(&self) -> CaptureStats {
        CaptureStats {
            callbacks: read(&self.counters.callbacks),
            input_samples: read(&self.counters.input_samples),
            frames_produced: read(&self.counters.frames_produced),
            frames_dropped: read(&self.counters.frames_dropped),
            stream_errors: read(&self.counters.stream_errors),
        }
    }

    /// 非阻塞取一帧；通道为空 / 已关闭 / 接收端已被取走时返回 `None`。
    pub fn try_recv_frame(&mut self) -> Option<PcmFrame> {
        self.receiver.as_mut()?.try_recv().ok()
    }

    /// 阻塞等待一帧；采集被停止且通道排空（或接收端被丢弃）时返回
    /// [`AudioError::CaptureClosed`]。
    ///
    /// # Errors
    ///
    /// 接收端已被取走 → [`AudioError::ReceiverTaken`]；通道关闭 → [`AudioError::CaptureClosed`]。
    pub fn recv_frame(&mut self) -> Result<PcmFrame, AudioError> {
        self.receiver
            .as_ref()
            .ok_or(AudioError::ReceiverTaken)?
            .recv()
            .map_err(|_| AudioError::CaptureClosed)
    }

    /// 等待一帧，最多 `timeout`；超时返回 [`AudioError::CaptureTimeout`]。
    ///
    /// # Errors
    ///
    /// 同 [`MicCapture::recv_frame`]，超时 → [`AudioError::CaptureTimeout`]。
    pub fn recv_frame_timeout(&mut self, timeout: Duration) -> Result<PcmFrame, AudioError> {
        match self
            .receiver
            .as_ref()
            .ok_or(AudioError::ReceiverTaken)?
            .recv_timeout(timeout)
        {
            Ok(frame) => Ok(frame),
            Err(RecvTimeoutError::Timeout) => Err(AudioError::CaptureTimeout {
                timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            }),
            Err(RecvTimeoutError::Disconnected) => Err(AudioError::CaptureClosed),
        }
    }

    /// 取走接收端（移到别的线程 / 交给 async 任务用）；之后本对象的 `recv_*` 返回
    /// [`AudioError::ReceiverTaken`]，`try_recv_frame` 返回 `None`。
    pub fn take_receiver(&mut self) -> Option<Receiver<PcmFrame>> {
        self.receiver.take()
    }

    /// 起一个 std 线程，逐帧调用 `on_frame`，直到采集通道关闭（采集器被丢弃）。
    ///
    /// 返回线程 `JoinHandle`；采集器 `stop()` 不会结束该线程，**丢弃 `MicCapture`**
    /// （`stream` 随之释放、回调里的 `SyncSender` 被丢弃）后通道断开，线程退出。
    /// 接收端已被取走时返回 [`AudioError::ReceiverTaken`]。
    ///
    /// # Errors
    ///
    /// 接收端已被 `take_receiver` / 之前调用过 `spawn_reader` → [`AudioError::ReceiverTaken`]。
    pub fn spawn_reader(
        &mut self,
        mut on_frame: impl FnMut(PcmFrame) + Send + 'static,
    ) -> Result<thread::JoinHandle<()>, AudioError> {
        let receiver = self.receiver.take().ok_or(AudioError::ReceiverTaken)?;
        Ok(thread::spawn(move || {
            while let Ok(frame) = receiver.recv() {
                on_frame(frame);
            }
        }))
    }
}

/// [`MicCapture`] 的语义别名（`AudioInput` 与 `MicCapture` 完全等价）。
///
/// 面向调用方的命名：`AudioInput` = 输入设备采集；`MicCapture` 是同一类型的主名。
pub type AudioInput = MicCapture;

fn build_capture_stream(
    device: &Device,
    format: SelectedStreamFormat,
    mut pipeline: CapturePipeline,
    counters: Arc<CaptureCounters>,
) -> Result<Stream, AudioError> {
    let config = StreamConfig {
        channels: format.channels,
        sample_rate: format.sample_rate,
        buffer_size: cpal::BufferSize::Default,
    };
    let on_error = move |_error: cpal::Error| {
        // 不 panic（回调在音频线程上）：错误计数，供 stats() 观察。
        counters.stream_errors.fetch_add(1, Ordering::Relaxed);
    };
    let result = match format.sample_format {
        SampleFormat::F32 => device.build_input_stream::<f32, _, _>(
            config,
            move |data, _info| pipeline.process(data),
            on_error,
            None,
        ),
        SampleFormat::F64 => device.build_input_stream::<f64, _, _>(
            config,
            move |data, _info| pipeline.process(data),
            on_error,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream::<i16, _, _>(
            config,
            move |data, _info| pipeline.process(data),
            on_error,
            None,
        ),
        SampleFormat::I32 => device.build_input_stream::<i32, _, _>(
            config,
            move |data, _info| pipeline.process(data),
            on_error,
            None,
        ),
        SampleFormat::I64 => device.build_input_stream::<i64, _, _>(
            config,
            move |data, _info| pipeline.process(data),
            on_error,
            None,
        ),
        SampleFormat::I8 => device.build_input_stream::<i8, _, _>(
            config,
            move |data, _info| pipeline.process(data),
            on_error,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream::<u16, _, _>(
            config,
            move |data, _info| pipeline.process(data),
            on_error,
            None,
        ),
        SampleFormat::U32 => device.build_input_stream::<u32, _, _>(
            config,
            move |data, _info| pipeline.process(data),
            on_error,
            None,
        ),
        SampleFormat::U64 => device.build_input_stream::<u64, _, _>(
            config,
            move |data, _info| pipeline.process(data),
            on_error,
            None,
        ),
        SampleFormat::U8 => device.build_input_stream::<u8, _, _>(
            config,
            move |data, _info| pipeline.process(data),
            on_error,
            None,
        ),
        other => {
            return Err(AudioError::UnsupportedSampleFormat(other.to_string()));
        }
    };
    result.map_err(|source| AudioError::AudioIo {
        operation: "build_input_stream",
        source,
    })
}

/// 播放回调流水线：有界队列（48k、目标声道）→ 重采样到设备率 → 混到设备声道 → 设备格式。
struct PlaybackPipeline {
    target: AudioConfig,
    device_channels: u16,
    device_rate: u32,
    queue: Arc<Mutex<PcmQueue>>,
    resampler: Option<LinearResampler>,
    /// 已重采样、仍为目标声道 / 设备采样率的待输出样本（交错）。
    pending: VecDeque<i16>,
    counters: Arc<PlaybackCounters>,
}

impl PlaybackPipeline {
    fn new(
        format: SelectedStreamFormat,
        target: AudioConfig,
        queue: Arc<Mutex<PcmQueue>>,
        counters: Arc<PlaybackCounters>,
    ) -> Result<Self, AudioError> {
        let resampler = if format.needs_resample(target) {
            Some(LinearResampler::new(
                target.sample_rate,
                format.sample_rate,
                target.channels,
            )?)
        } else {
            None
        };
        Ok(Self {
            target,
            device_channels: format.channels,
            device_rate: format.sample_rate,
            queue,
            resampler,
            pending: VecDeque::new(),
            counters,
        })
    }

    fn fill<T: PcmSample>(&mut self, out: &mut [T]) {
        self.counters.callbacks.fetch_add(1, Ordering::Relaxed);
        let device_channels = self.device_channels as usize;
        let target_channels = self.target.channels as usize;
        let out_frames = out.len() / device_channels;
        let needed_target_samples = out_frames * target_channels;
        let target_rate = self.target.sample_rate;

        // 1) 用队列 + 重采样器补 `pending`，直到够本次回调（或队列耗尽）。
        while self.pending.len() < needed_target_samples {
            let missing_target_frames =
                (needed_target_samples - self.pending.len()).div_ceil(target_channels);
            let input_frames = usize::try_from(
                (missing_target_frames as u64 * u64::from(target_rate))
                    .div_ceil(u64::from(self.device_rate)),
            )
            .unwrap_or(usize::MAX)
            .saturating_add(2);
            let mut pulled = vec![0i16; input_frames.saturating_mul(target_channels)];
            let got = {
                let mut queue = match self.queue.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                queue.pop(&mut pulled)
            };
            if got == 0 {
                break;
            }
            pulled.truncate(got);
            if let Some(resampler) = &mut self.resampler {
                let mut resampled = Vec::new();
                resampler.process(&pulled, &mut resampled);
                self.pending.extend(resampled);
            } else {
                self.pending.extend(pulled);
            }
        }

        // 2) 取出 pending → 混到设备声道 → 写 out；不足部分补静音。
        let take = needed_target_samples.min(self.pending.len());
        let take = take - take % target_channels;
        let mut written_samples = 0usize;
        let mut played_frames = 0usize;
        if take > 0 {
            let slice: Vec<i16> = self.pending.drain(..take).collect();
            played_frames = take / target_channels;
            let mixed = mix_channels(&slice, self.target.channels, self.device_channels)
                .unwrap_or_default();
            written_samples = mixed.len().min(out.len());
            for (slot, &sample) in out.iter_mut().zip(mixed.iter()) {
                *slot = T::from_i16(sample);
            }
        }
        for slot in out.iter_mut().skip(written_samples) {
            *slot = T::from_i16(0);
        }

        self.counters
            .frames_played
            .fetch_add(played_frames as u64, Ordering::Relaxed);
        let filled_frames = written_samples / device_channels;
        self.counters.underrun_frames.fetch_add(
            out_frames.saturating_sub(filled_frames) as u64,
            Ordering::Relaxed,
        );
    }
}

/// 扬声器播放：从有界队列取 48 kHz PCM → 重采样 / 混声道 → 设备输出。
///
/// ```
/// # fn demo() -> Result<(), sglink_audio::AudioError> {
/// use sglink_audio::{PcmFrame, SpeakerPlayback};
///
/// let mut playback = SpeakerPlayback::new()?; // 默认输出；目标 48 kHz / 2ch / 20ms
/// playback.enqueue_frame(&PcmFrame::silent(playback.target())?)?;
/// playback.start()?;
/// playback.stop()?;
/// # Ok(())
/// # }
/// ```
///
/// 构造时打开设备并建流（尚未 `play()`）。入队方法可从任意线程调用
/// （内部 `Arc<Mutex<PcmQueue>>`）；`start` / `stop` 在创建线程调用。
/// [Drop] 会释放流。
pub struct SpeakerPlayback {
    device_name: String,
    device_id: String,
    format: SelectedStreamFormat,
    target: AudioConfig,
    stream: Stream,
    queue: Arc<Mutex<PcmQueue>>,
    counters: Arc<PlaybackCounters>,
    running: bool,
    max_queued_frames: usize,
    overflow: OverflowPolicy,
}

impl fmt::Debug for SpeakerPlayback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpeakerPlayback")
            .field("device_name", &self.device_name)
            .field("device_id", &self.device_id)
            .field("format", &self.format)
            .field("target", &self.target)
            .field("running", &self.running)
            .field("max_queued_frames", &self.max_queued_frames)
            .field("overflow", &self.overflow)
            .finish_non_exhaustive()
    }
}

impl SpeakerPlayback {
    /// 打开系统默认输出设备，目标格式 `AudioConfig::default()`（48 kHz / 2ch / 20 ms）。
    ///
    /// # Errors
    ///
    /// 无默认输出设备、设备不可用、权限被拒、无可用配置、采样格式不支持等。
    pub fn new() -> Result<Self, AudioError> {
        Self::with_config(PlaybackConfig::default())
    }

    /// 按 [`PlaybackConfig`] 打开输出设备并建流（未启动；调用 [`SpeakerPlayback::start`]）。
    ///
    /// # Errors
    ///
    /// `target` 非法、容量为 0、设备不存在 / 无默认设备、配置选择失败、采样格式
    /// 不支持、或 `build_output_stream` 失败。
    pub fn with_config(config: PlaybackConfig) -> Result<Self, AudioError> {
        config.target.validate()?;
        if config.max_queued_frames == 0 {
            return Err(AudioError::InvalidQueueCapacity(0));
        }
        let device = open_output_device(config.device.as_deref())?;
        let ranges = device_ranges(&device, false)?;
        let format =
            choose_stream_format(&ranges, config.target).ok_or(AudioError::NoSupportedConfig {
                direction: "output",
            })?;
        if !is_supported_sample_format(format.sample_format) {
            return Err(AudioError::UnsupportedSampleFormat(
                format.sample_format.to_string(),
            ));
        }
        let queue = Arc::new(Mutex::new(PcmQueue::new(
            config.target,
            config.max_queued_frames,
            config.overflow,
        )?));
        let counters = Arc::new(PlaybackCounters::default());
        let pipeline = PlaybackPipeline::new(
            format,
            config.target,
            Arc::clone(&queue),
            Arc::clone(&counters),
        )?;
        let stream = build_playback_stream(&device, format, pipeline, Arc::clone(&counters))?;

        Ok(Self {
            device_name: device_name(&device),
            device_id: device_id(&device),
            format,
            target: config.target,
            stream,
            queue,
            counters,
            running: false,
            max_queued_frames: config.max_queued_frames,
            overflow: config.overflow,
        })
    }

    /// 开始播放（cpal `Stream::play`）。
    ///
    /// # Errors
    ///
    /// 流启动失败（设备掉线 / 流失效）→ [`AudioError::AudioIo`]。
    pub fn start(&mut self) -> Result<(), AudioError> {
        self.stream.play().map_err(|source| AudioError::AudioIo {
            operation: "output_stream_play",
            source,
        })?;
        self.running = true;
        Ok(())
    }

    /// 暂停播放（cpal `Stream::pause`）；队列内容保留，重新 `start` 后继续。
    ///
    /// # Errors
    ///
    /// 后端不支持暂停或设备掉线 → [`AudioError::AudioIo`]。
    pub fn stop(&mut self) -> Result<(), AudioError> {
        self.stream.pause().map_err(|source| AudioError::AudioIo {
            operation: "output_stream_pause",
            source,
        })?;
        self.running = false;
        Ok(())
    }

    /// 是否已 start 且未 stop。
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.running
    }

    /// 实际打开的设备名。
    #[must_use]
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// 实际打开的 device id。
    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// 设备侧实际选中的流格式。
    #[must_use]
    pub const fn format(&self) -> SelectedStreamFormat {
        self.format
    }

    /// 目标 PCM 格式（入队 `PcmFrame` / `i16` 的格式）。
    #[must_use]
    pub const fn target(&self) -> AudioConfig {
        self.target
    }

    /// 设备采样率是否与目标不同（正在把 48 kHz 线性重采样到设备率）。
    #[must_use]
    pub const fn is_resampled(&self) -> bool {
        self.format.needs_resample(self.target)
    }

    /// 设备声道数是否与目标不同（正在自动混声道到设备）。
    #[must_use]
    pub const fn is_channel_mixed(&self) -> bool {
        self.format.needs_channel_mix(self.target)
    }

    /// 队列容量（帧）。
    #[must_use]
    pub const fn max_queued_frames(&self) -> usize {
        self.max_queued_frames
    }

    /// 溢出策略。
    #[must_use]
    pub const fn overflow_policy(&self) -> OverflowPolicy {
        self.overflow
    }

    /// 当前队列中的帧数。
    #[must_use]
    pub fn queued_frames(&self) -> usize {
        self.lock_queue().len_frames()
    }

    fn lock_queue(&self) -> std::sync::MutexGuard<'_, PcmQueue> {
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 入队一帧 48 kHz PCM（`frame.config()` 必须等于 [`SpeakerPlayback::target`]）。
    ///
    /// 队列满时按 [`PlaybackConfig::overflow`] 丢帧；返回本次 `pushed/dropped` 帧数。
    ///
    /// # Errors
    ///
    /// 帧格式不匹配 → [`AudioError::ConfigMismatch`]。
    pub fn enqueue_frame(&self, frame: &PcmFrame) -> Result<crate::queue::PushReport, AudioError> {
        if frame.config() != self.target {
            return Err(AudioError::ConfigMismatch {
                expected: self.target,
                got: frame.config(),
            });
        }
        self.lock_queue().push(frame.samples())
    }

    /// 入队交错 `i16` PCM（必须是 **48 kHz、`target.channels`** 交错，且为
    /// `target.samples_per_frame_interleaved()` 的整数倍；即一个或多个整 20 ms 帧）。
    ///
    /// # Errors
    ///
    /// 长度不是整帧整数倍 → [`AudioError::InvalidFrameAlignment`]。
    pub fn enqueue_pcm(&self, samples: &[i16]) -> Result<crate::queue::PushReport, AudioError> {
        self.lock_queue().push(samples)
    }

    /// 清空队列（停止 / 切换音源时用）。
    pub fn clear(&self) {
        self.lock_queue().clear();
    }

    /// 当前累计统计。
    #[must_use]
    pub fn stats(&self) -> PlaybackStats {
        let dropped_frames = self.lock_queue().stats().dropped_frames;
        PlaybackStats {
            callbacks: read(&self.counters.callbacks),
            frames_played: read(&self.counters.frames_played),
            underrun_frames: read(&self.counters.underrun_frames),
            dropped_frames,
            stream_errors: read(&self.counters.stream_errors),
        }
    }
}

/// [`SpeakerPlayback`] 的语义别名（`AudioOutput` 与 `SpeakerPlayback` 完全等价）。
///
/// 面向调用方的命名：`AudioOutput` = 输出设备播放；`SpeakerPlayback` 是同一类型的主名。
pub type AudioOutput = SpeakerPlayback;

fn build_playback_stream(
    device: &Device,
    format: SelectedStreamFormat,
    mut pipeline: PlaybackPipeline,
    counters: Arc<PlaybackCounters>,
) -> Result<Stream, AudioError> {
    let config = StreamConfig {
        channels: format.channels,
        sample_rate: format.sample_rate,
        buffer_size: cpal::BufferSize::Default,
    };
    let on_error = move |_error: cpal::Error| {
        counters.stream_errors.fetch_add(1, Ordering::Relaxed);
    };
    let result = match format.sample_format {
        SampleFormat::F32 => device.build_output_stream::<f32, _, _>(
            config,
            move |data, _info| pipeline.fill(data),
            on_error,
            None,
        ),
        SampleFormat::F64 => device.build_output_stream::<f64, _, _>(
            config,
            move |data, _info| pipeline.fill(data),
            on_error,
            None,
        ),
        SampleFormat::I16 => device.build_output_stream::<i16, _, _>(
            config,
            move |data, _info| pipeline.fill(data),
            on_error,
            None,
        ),
        SampleFormat::I32 => device.build_output_stream::<i32, _, _>(
            config,
            move |data, _info| pipeline.fill(data),
            on_error,
            None,
        ),
        SampleFormat::I64 => device.build_output_stream::<i64, _, _>(
            config,
            move |data, _info| pipeline.fill(data),
            on_error,
            None,
        ),
        SampleFormat::I8 => device.build_output_stream::<i8, _, _>(
            config,
            move |data, _info| pipeline.fill(data),
            on_error,
            None,
        ),
        SampleFormat::U16 => device.build_output_stream::<u16, _, _>(
            config,
            move |data, _info| pipeline.fill(data),
            on_error,
            None,
        ),
        SampleFormat::U32 => device.build_output_stream::<u32, _, _>(
            config,
            move |data, _info| pipeline.fill(data),
            on_error,
            None,
        ),
        SampleFormat::U64 => device.build_output_stream::<u64, _, _>(
            config,
            move |data, _info| pipeline.fill(data),
            on_error,
            None,
        ),
        SampleFormat::U8 => device.build_output_stream::<u8, _, _>(
            config,
            move |data, _info| pipeline.fill(data),
            on_error,
            None,
        ),
        other => {
            return Err(AudioError::UnsupportedSampleFormat(other.to_string()));
        }
    };
    result.map_err(|source| AudioError::AudioIo {
        operation: "build_output_stream",
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::SupportedBufferSize;

    fn range(
        channels: u16,
        min_rate: u32,
        max_rate: u32,
        format: SampleFormat,
    ) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(
            channels,
            min_rate,
            max_rate,
            SupportedBufferSize::Unknown,
            format,
        )
    }

    #[test]
    fn choose_stream_format_prefers_48k_then_target_channels() {
        let target = AudioConfig::stereo();
        // 48k 立体声是理想选择。
        let ranges = vec![
            range(1, 44_100, 44_100, SampleFormat::I16),
            range(2, 44_100, 48_000, SampleFormat::F32),
            range(2, 48_000, 48_000, SampleFormat::I16),
        ];
        let chosen = choose_stream_format(&ranges, target).expect("some format");
        assert_eq!(
            chosen,
            SelectedStreamFormat {
                channels: 2,
                sample_rate: 48_000,
                sample_format: SampleFormat::F32
            },
            "48k stereo f32 (same rate/channels as i16, but f32 preferred) beats 44.1k options"
        );
        assert!(chosen.matches(target));
    }

    #[test]
    fn choose_stream_format_falls_back_to_nearest_rate_and_channels() {
        let target = AudioConfig::stereo();
        // 只有 44.1k 立体声与 48k 单声道 → 选 48k 单声道（采样率优先）。
        let ranges = vec![
            range(2, 44_100, 44_100, SampleFormat::F32),
            range(1, 48_000, 48_000, SampleFormat::F32),
        ];
        let chosen = choose_stream_format(&ranges, target).expect("some format");
        assert_eq!((chosen.channels, chosen.sample_rate), (1, 48_000));
        assert!(!chosen.matches(target));
        assert!(chosen.needs_channel_mix(target));
        assert!(!chosen.needs_resample(target));

        // 只有 44.1k 立体声 → 选它并重采样到 48k。
        let chosen = choose_stream_format(&ranges[..1], target).expect("some format");
        assert_eq!((chosen.channels, chosen.sample_rate), (2, 44_100));
        assert!(chosen.needs_resample(target));
        assert!(!chosen.needs_channel_mix(target));

        // 只有 96k 单声道 → 取最近端点 96k 并重采样 + 复制到双声道。
        let ranges = vec![range(1, 96_000, 192_000, SampleFormat::F32)];
        let chosen = choose_stream_format(&ranges, target).expect("some format");
        assert_eq!((chosen.channels, chosen.sample_rate), (1, 96_000));
        assert!(chosen.needs_resample(target));
        assert!(chosen.needs_channel_mix(target));

        // 空列表 → None。
        assert!(choose_stream_format(&[], target).is_none());
    }

    #[test]
    fn choose_stream_format_prefers_supported_formats_over_unsupported() {
        let target = AudioConfig::mono();
        let ranges = vec![
            range(1, 48_000, 48_000, SampleFormat::I24),
            range(1, 48_000, 48_000, SampleFormat::F32),
        ];
        let chosen = choose_stream_format(&ranges, target).expect("some format");
        assert_eq!(chosen.sample_format, SampleFormat::F32);

        // 只有不支持的格式时仍返回（建流时明确报 UnsupportedSampleFormat）。
        let chosen = choose_stream_format(&ranges[..1], target).expect("some format");
        assert_eq!(chosen.sample_format, SampleFormat::I24);
    }

    #[test]
    fn selected_format_helpers_reflect_target() {
        let target = AudioConfig::mono();
        let same = SelectedStreamFormat {
            channels: 1,
            sample_rate: 48_000,
            sample_format: SampleFormat::F32,
        };
        assert!(same.matches(target));
        assert!(!same.needs_resample(target));
        assert!(!same.needs_channel_mix(target));

        let resample = SelectedStreamFormat {
            channels: 1,
            sample_rate: 44_100,
            sample_format: SampleFormat::F32,
        };
        assert!(!resample.matches(target));
        assert!(resample.needs_resample(target));
        assert!(!resample.needs_channel_mix(target));

        let mix = SelectedStreamFormat {
            channels: 2,
            sample_rate: 48_000,
            sample_format: SampleFormat::I16,
        };
        assert!(!mix.needs_resample(target));
        assert!(mix.needs_channel_mix(target));
    }
}
