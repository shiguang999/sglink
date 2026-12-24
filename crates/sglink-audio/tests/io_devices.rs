// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cpal` 设备枚举 / 错误路径 / 真实采集与播放 smoke（WP8b）。
//!
//! 默认 `cargo test -p sglink-audio` 跑的用例**不打开麦克风 / 扬声器**、不需要权限：
//!
//! - 真实调用 [`enumerate_inputs`] / [`enumerate_outputs`]；无设备 / 主机不可用 /
//!   枚举失败时打印并跳过（测试不失败）。
//! - 设备选择错误路径：不存在的设备名触发 [`AudioError::DeviceNotFound`]；
//!   非法目标格式 / 0 容量在接触设备前就报错。
//!
//! 真实采集 / 播放 smoke 需要音频设备 + macOS 麦克风权限，默认 `#[ignore]`，并且
//! 必须显式设置 `SGLINK_AUDIO_IO_SMOKE=1` 才会真正打开设备：
//!
//! ```text
//! SGLINK_AUDIO_IO_SMOKE=1 cargo test -p sglink-audio --test io_devices -- --ignored --nocapture
//! ```
//!
//! 权限不足 / 无设备时打印跳过、不失败；采集成功则断言 ≥1 帧且是目标格式（48 kHz
//! 20 ms `PcmFrame`）。实测结果见 README §5。

use std::time::{Duration, Instant};

use sglink_audio::{
    AudioConfig, AudioError, CaptureConfig, MicCapture, PcmFrame, PlaybackConfig, SpeakerPlayback,
    enumerate_inputs, enumerate_outputs,
};

const SMOKE_ENV: &str = "SGLINK_AUDIO_IO_SMOKE";

fn smoke_enabled() -> bool {
    std::env::var(SMOKE_ENV).is_ok_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

fn print_device_list(direction: &str, devices: &[sglink_audio::AudioDeviceInfo]) {
    eprintln!("[io] {direction} devices: {}", devices.len());
    for (index, info) in devices.iter().enumerate() {
        eprintln!(
            "  [{index}] name={:?} id={:?} default={} channels={:?} rate={:?} format={:?}",
            info.name,
            info.id,
            info.is_default,
            info.default_channels,
            info.default_sample_rate,
            info.default_sample_format
        );
    }
}

#[test]
fn enumerate_inputs_and_outputs_are_best_effort() {
    // 输入设备。无设备 / 主机不可用会返回 Err（打印后跳过，不失败）。
    match enumerate_inputs() {
        Ok(inputs) => {
            print_device_list("input", &inputs);
            let defaults = inputs.iter().filter(|info| info.is_default).count();
            assert!(
                defaults <= 1,
                "at most one default input device: {defaults}"
            );
            assert!(
                inputs
                    .iter()
                    .all(|info| !info.name.is_empty() || !info.id.is_empty()),
                "each input device needs a name or id: {inputs:?}"
            );
            if !inputs.is_empty() && defaults == 1 {
                assert!(
                    inputs.iter().any(|info| info.is_default),
                    "default flag must point at one of the listed devices"
                );
            }
        }
        Err(error) => {
            eprintln!("[io] input enumeration skipped (no device/host?): {error}");
        }
    }

    // 输出设备。
    match enumerate_outputs() {
        Ok(outputs) => {
            print_device_list("output", &outputs);
            let defaults = outputs.iter().filter(|info| info.is_default).count();
            assert!(
                defaults <= 1,
                "at most one default output device: {defaults}"
            );
            assert!(
                outputs
                    .iter()
                    .all(|info| !info.name.is_empty() || !info.id.is_empty()),
                "each output device needs a name or id: {outputs:?}"
            );
        }
        Err(error) => {
            eprintln!("[io] output enumeration skipped (no device/host?): {error}");
        }
    }
}

#[test]
fn unknown_device_selector_reports_device_not_found() {
    // 仅枚举设备、不建流；任何机器上都能确定性地验证失败路径。
    let capture = CaptureConfig {
        device: Some("__sglink_no_such_input_device__".to_owned()),
        ..CaptureConfig::default()
    };
    match MicCapture::with_config(capture) {
        Err(AudioError::DeviceNotFound(name)) => {
            assert_eq!(name, "__sglink_no_such_input_device__");
        }
        other => panic!("expected DeviceNotFound from capture, got {other:?}"),
    }

    let playback = PlaybackConfig {
        device: Some("__sglink_no_such_output_device__".to_owned()),
        ..PlaybackConfig::default()
    };
    match SpeakerPlayback::with_config(playback) {
        Err(AudioError::DeviceNotFound(name)) => {
            assert_eq!(name, "__sglink_no_such_output_device__");
        }
        other => panic!("expected DeviceNotFound from playback, got {other:?}"),
    }
}

#[test]
fn invalid_configs_are_rejected_before_opening_devices() {
    // 目标采样率必须是 48 kHz（Opus 要求）——在打开设备前校验。
    let capture = CaptureConfig {
        target: AudioConfig::new(44_100, 2, 20),
        ..CaptureConfig::default()
    };
    match MicCapture::with_config(capture) {
        Err(AudioError::UnsupportedSampleRate(44_100)) => {}
        other => panic!("expected UnsupportedSampleRate, got {other:?}"),
    }

    // 容量为 0 非法。
    let capture = CaptureConfig {
        max_queued_frames: 0,
        ..CaptureConfig::default()
    };
    match MicCapture::with_config(capture) {
        Err(AudioError::InvalidQueueCapacity(0)) => {}
        other => panic!("expected InvalidQueueCapacity from capture, got {other:?}"),
    }

    let playback = PlaybackConfig {
        target: AudioConfig::new(48_000, 3, 20),
        ..PlaybackConfig::default()
    };
    match SpeakerPlayback::with_config(playback) {
        Err(AudioError::UnsupportedChannels(3)) => {}
        other => panic!("expected UnsupportedChannels, got {other:?}"),
    }
    let playback = PlaybackConfig {
        max_queued_frames: 0,
        ..PlaybackConfig::default()
    };
    match SpeakerPlayback::with_config(playback) {
        Err(AudioError::InvalidQueueCapacity(0)) => {}
        other => panic!("expected InvalidQueueCapacity from playback, got {other:?}"),
    }
}

/// 默认设备打开（容错）：真实调用 `MicCapture::new()` / `SpeakerPlayback::new()`，但**不**
/// `start()`，因此不录音、不出声。
///
/// 无设备 / 无权限 / 主机不可用 → 打印原因并跳过（不失败）；成功则检查选中的设备格式与
/// 目标格式（48 kHz / 20 ms / 立体声）。
#[test]
fn default_devices_open_best_effort() {
    match MicCapture::new() {
        Ok(mut capture) => {
            eprintln!(
                "[io] MicCapture::new ok: device={:?} format={:?} target={:?} resampled={} channel_mixed={}",
                capture.device_name(),
                capture.format(),
                capture.target(),
                capture.is_resampled(),
                capture.is_channel_mixed()
            );
            assert_eq!(capture.target(), AudioConfig::default());
            assert_eq!(capture.target().sample_rate, 48_000);
            assert!(capture.format().sample_rate > 0);
            assert!(capture.format().channels >= 1);
            assert!(!capture.is_running(), "new() must not start capturing");
            // 还没有 start：非阻塞取出应为空/None，但不应 panic。
            assert!(capture.try_recv_frame().is_none());
        }
        Err(error) => {
            eprintln!("[io] MicCapture::new failed (tolerated: no device or permission): {error}");
        }
    }

    match SpeakerPlayback::new() {
        Ok(playback) => {
            eprintln!(
                "[io] SpeakerPlayback::new ok: device={:?} format={:?} target={:?} resampled={} channel_mixed={}",
                playback.device_name(),
                playback.format(),
                playback.target(),
                playback.is_resampled(),
                playback.is_channel_mixed()
            );
            assert_eq!(playback.target(), AudioConfig::default());
            assert!(playback.format().sample_rate > 0);
            assert!(!playback.is_running(), "new() must not start playback");
            assert_eq!(playback.queued_frames(), 0);
        }
        Err(error) => {
            eprintln!(
                "[io] SpeakerPlayback::new failed (tolerated: no device/permission): {error}"
            );
        }
    }
}

/// 真实采集 smoke：打开默认输入设备，采集约 300 ms，检查是否产出 48 kHz/20 ms 帧。
///
/// - 无设备 / 权限不足 → 打印原因并跳过（**不失败**）；
/// - 成功 → 断言至少 1 帧、帧格式等于目标、帧长正确，并打印设备实际格式与统计。
#[test]
#[ignore = "needs an audio input device + macOS microphone permission; set SGLINK_AUDIO_IO_SMOKE=1 and run with --ignored"]
fn real_capture_smoke_300ms() {
    if !smoke_enabled() {
        eprintln!("[io] capture smoke skipped: set {SMOKE_ENV}=1 to enable");
        return;
    }
    match enumerate_inputs() {
        Ok(inputs) => print_device_list("input", &inputs),
        Err(error) => eprintln!("[io] input enumeration failed: {error}"),
    }

    let mut capture = match MicCapture::new() {
        Ok(capture) => capture,
        Err(error) => {
            eprintln!(
                "[io] capture smoke skipped: cannot open default input device: {error} \
                 (permission denied? cpal::ErrorKind::PermissionDenied)"
            );
            return;
        }
    };
    eprintln!(
        "[io] capture opened: device={:?} id={:?} format={:?} target={:?} resampled={} channel_mixed={} queue={} frames",
        capture.device_name(),
        capture.device_id(),
        capture.format(),
        capture.target(),
        capture.is_resampled(),
        capture.is_channel_mixed(),
        capture.max_queued_frames()
    );
    if let Err(error) = capture.start() {
        eprintln!("[io] capture smoke skipped: start failed: {error}");
        return;
    }

    let target = capture.target();
    let deadline = Instant::now() + Duration::from_millis(300);
    let mut frames = Vec::new();
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match capture.recv_frame_timeout(remaining.min(Duration::from_millis(80))) {
            Ok(frame) => frames.push(frame),
            Err(AudioError::CaptureTimeout { .. }) => {}
            Err(error) => {
                eprintln!("[io] capture smoke: recv stopped: {error}");
                break;
            }
        }
    }
    let stop_result = capture.stop();
    let stats = capture.stats();
    eprintln!(
        "[io] capture smoke: frames={} stats={stats:?} stop={stop_result:?}",
        frames.len()
    );
    assert!(
        !frames.is_empty(),
        "300 ms capture should produce at least one frame (stats: {stats:?})"
    );
    for frame in &frames {
        assert_eq!(
            frame.config(),
            target,
            "captured frame must be the target config"
        );
        assert_eq!(
            frame.len(),
            target.samples_per_frame_interleaved(),
            "captured frame length"
        );
    }

    let mean_square = frames
        .iter()
        .flat_map(|frame| frame.samples().iter())
        .map(|&sample| f64::from(sample).powi(2))
        .sum::<f64>()
        / (frames.len() * target.samples_per_frame_interleaved()) as f64;
    eprintln!("[io] capture smoke: mean square amplitude = {mean_square:.2}");
}

/// 真实播放 smoke：打开默认输出设备，播放 10 帧（200 ms）静音，确认输出回调在跑。
///
/// 无设备 / 无权限 → 打印跳过；成功 → 断言 `callbacks > 0` 且 `frames_played > 0`。
#[test]
#[ignore = "needs an audio output device; set SGLINK_AUDIO_IO_SMOKE=1 and run with --ignored"]
fn real_playback_smoke_silence() {
    if !smoke_enabled() {
        eprintln!("[io] playback smoke skipped: set {SMOKE_ENV}=1 to enable");
        return;
    }
    match enumerate_outputs() {
        Ok(outputs) => print_device_list("output", &outputs),
        Err(error) => eprintln!("[io] output enumeration failed: {error}"),
    }

    let mut playback = match SpeakerPlayback::new() {
        Ok(playback) => playback,
        Err(error) => {
            eprintln!("[io] playback smoke skipped: cannot open default output device: {error}");
            return;
        }
    };
    eprintln!(
        "[io] playback opened: device={:?} id={:?} format={:?} target={:?} resampled={} channel_mixed={} overflow={:?}",
        playback.device_name(),
        playback.device_id(),
        playback.format(),
        playback.target(),
        playback.is_resampled(),
        playback.is_channel_mixed(),
        playback.overflow_policy()
    );

    // 10 帧静音（200 ms），避免在用户机器上突然出声。
    let silent = PcmFrame::silent(playback.target()).expect("silent frame");
    for index in 0..10 {
        let report = playback
            .enqueue_frame(&silent)
            .unwrap_or_else(|error| panic!("enqueue frame {index}: {error}"));
        assert_eq!(report.pushed_frames, 1);
        assert_eq!(report.dropped_frames, 0);
    }
    assert_eq!(playback.queued_frames(), 10);
    if let Err(error) = playback.start() {
        eprintln!("[io] playback smoke skipped: start failed: {error}");
        return;
    }
    std::thread::sleep(Duration::from_millis(250));
    let stats = playback.stats();
    let stop_result = playback.stop();
    eprintln!(
        "[io] playback smoke: stats={stats:?} queued={} stop={stop_result:?}",
        playback.queued_frames()
    );
    assert!(
        stats.callbacks > 0,
        "no output callbacks in 250 ms: {stats:?}"
    );
    assert!(stats.frames_played > 0, "no frames played: {stats:?}");
}
