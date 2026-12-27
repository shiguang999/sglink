// SPDX-License-Identifier: AGPL-3.0-or-later
//! 采集吞吐实测（WP7w / task-49）：xcap 同步抓帧 vs 后台连续抓帧 + 只保留最新帧。
//!
//! ```bash
//! # 必须 release 构建（debug 未优化，数字无意义）
//! cargo run -p sglink-stream --release --example capture_throughput
//! cargo run -p sglink-stream --release --example capture_throughput -- --seconds 10 \
//!     --targets 1280x720,960x540,640x360
//! # 无屏幕录制权限 / 无头：只跑合成场景，不碰真实屏幕
//! cargo run -p sglink-stream --release --example capture_throughput -- --no-real
//! ```
//!
//! 两种模式各自复刻 `HostSession::run` 的视频时隙语义（不含 WebRTC 发送，回环发送
//! 约 1 ms，可忽略）：
//!
//! | 模式 | 循环体 | 对应 |
//! |---|---|---|
//! | `sync`（**改动前**） | `capture_yuv()` → `encode()`，按 fps 间隔排下一帧 | 旧 `HostSession` 在 tokio 任务里直接同步抓帧 |
//! | `threaded`（**改动后**） | `frame_ready()` 非阻塞检查 → 有则 `next_frame()` + `encode()`，否则 2 ms 退避 | 新 `HostSession` + 后台线程连续抓帧的 `XcapFrameSource` |
//!
//! 统计每档 target 的：编码帧率（fps）、抓帧/编码耗时 p50/p95、循环迭代频率
//! （≈ 会话循环每秒能服务音频/输入的次数，20 ms 音频帧需要 50 Hz）、线程模式下的
//! 丢帧数（`captured_frames - consumed`）。
//!
//! 合成模式（`--no-real`）用 `CapturedFrame::test_pattern` 造一帧 2560×1440 RGBA，
//! `resized` 到 target 后 `to_yuv420`，模拟抓帧耗时**不计**（只测 CPU 侧：resize +
//! YUV 转换 + 编码），用于对比不同 target 的 CPU 成本。

use std::process::ExitCode;
use std::time::{Duration, Instant};

use sglink_media::capture::{CapturedFrame, ScreenCapture};
use sglink_media::{VideoEncoder, VideoEncoderConfig};
use sglink_stream::{FrameSource, XcapFrameSource};

/// 本机桌面分辨率（合成 RGBA 的尺寸，与 `docs/调研-采集性能.md` 一致）。
const DESKTOP: (u32, u32) = (2560, 1440);
/// 编码器帧率（被控端 UI 默认 30）。
const ENCODER_FPS: u32 = 30;
/// 会话循环里「帧源没新帧」的重试间隔，与 `HostSession::run` 的
/// `CAPTURE_POLL_INTERVAL` 保持一致。
const POLL_INTERVAL: Duration = Duration::from_millis(2);

#[derive(Debug, Clone, Copy)]
struct Options {
    seconds: u64,
    monitor: usize,
    no_real: bool,
    fps: u32,
    targets: [(u32, u32); 3],
}

impl Default for Options {
    fn default() -> Self {
        Self {
            seconds: 6,
            monitor: 0,
            no_real: false,
            fps: ENCODER_FPS,
            targets: [(1280, 720), (960, 540), (640, 360)],
        }
    }
}

static USAGE: &str = "用法: capture_throughput [--seconds N] [--monitor INDEX] [--fps N]\n\
\x20                          [--targets WxH,WxH,WxH] [--no-real]\n\
\n\
选项:\n\
\x20 --seconds N      每档 target 的测量时长，默认 6（每档跑 sync + threaded 两轮）\n\
\x20 --monitor INDEX  真实采集的显示器下标，默认 0\n\
\x20 --fps N          编码器目标帧率，默认 30\n\
\x20 --targets LIST   三档目标分辨率，默认 1280x720,960x540,640x360\n\
\x20 --no-real        跳过真实 xcap 抓帧（只跑合成 RGBA 的 CPU 段）\n\
\x20 --help           显示帮助\n";

fn main() -> ExitCode {
    let options = match parse_args(std::env::args().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("参数错误：{error}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "采集吞吐实测：{} s/轮，encoder {} fps，显示器 #{}，真实抓帧 {}",
        options.seconds,
        options.fps,
        options.monitor,
        if options.no_real {
            "关（合成）"
        } else {
            "开"
        },
    );
    println!(
        "本机桌面 {}×{}；同步抓帧是 xcap 的硬下限，threaded 只会丢旧帧、不会让抓帧变快。",
        DESKTOP.0, DESKTOP.1
    );
    if options.no_real {
        println!(
            "合成模式：不计 xcap 抓帧耗时，threaded 也不按 fps 节奏（只对比 CPU 侧 resize + \
             YUV 转换 + 编码成本，两列的 fps 不能横比）。"
        );
    }
    println!();

    let mut failed = false;
    for (width, height) in options.targets {
        println!("=== target {width}×{height} ===");
        match run_sync(&options, width, height) {
            Ok(report) => report.print("sync（改动前：会话里同步抓帧）"),
            Err(error) => {
                eprintln!("  sync 失败：{error}");
                failed = true;
                continue;
            }
        }
        match run_threaded(&options, width, height) {
            Ok(report) => report.print("threaded（改动后：后台连续抓帧 + 最新帧）"),
            Err(error) => {
                eprintln!("  threaded 失败：{error}");
                failed = true;
            }
        }
        println!();
    }

    if failed {
        eprintln!(
            "部分场景失败（多为 macOS 未授权屏幕录制 / 无显示器）；提示：{}",
            sglink_media::capture::SCREEN_RECORDING_HINT
        );
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// 一轮测量的结果。
#[derive(Debug)]
struct Report {
    label: &'static str,
    frames: u64,
    elapsed: Duration,
    /// 消费者侧「拿到一帧」的耗时：`sync` 是真实抓帧，`threaded` 只是从槽里取
    /// （后台线程在抓，取是 0 ms 级）。
    fetch: Stats,
    fetch_label: &'static str,
    encode: Stats,
    loop_iterations: u64,
    dropped: u64,
    /// `threaded` 且真实抓帧时：后台线程实际抓了多少帧/秒（= 采集硬上限）。
    background_fps: Option<f64>,
}

impl Report {
    fn print(&self, title: &str) {
        let seconds = self.elapsed.as_secs_f64();
        println!("  {title}");
        println!(
            "    编码帧率 {:.2} fps（{} 帧 / {:.2} s）",
            self.frames as f64 / seconds,
            self.frames,
            seconds
        );
        println!(
            "    {} {}  编码 {}",
            self.fetch_label,
            self.fetch.summary(),
            self.encode.summary()
        );
        if let Some(fps) = self.background_fps {
            println!("    后台抓帧线程实际 {fps:.2} 帧/秒（这是 xcap 的硬上限）");
        }
        println!(
            "    会话循环 {:.1} 次/秒（音频 20 ms 一帧需要 50 次/秒）{}",
            self.loop_iterations as f64 / seconds,
            if self.dropped == 0 {
                String::new()
            } else {
                format!("；丢弃旧帧 {}", self.dropped)
            }
        );
        println!("    （{}）", self.label);
    }
}

/// 耗时统计（毫秒）。
#[derive(Debug, Default)]
struct Stats {
    samples: Vec<f64>,
}

impl Stats {
    fn push(&mut self, duration: Duration) {
        self.samples.push(duration.as_secs_f64() * 1000.0);
    }

    fn summary(&self) -> String {
        if self.samples.is_empty() {
            return "n/a".to_owned();
        }
        let mut sorted = self.samples.clone();
        sorted.sort_by(f64::total_cmp);
        let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
        let median = sorted[sorted.len() / 2];
        let p95 = sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)];
        let min = sorted[0];
        let max = sorted[sorted.len() - 1];
        format!(
            "median {median:6.2} ms / p95 {p95:6.2} ms / mean {mean:6.2} ms / min {min:6.2} / max {max:6.2}"
        )
    }
}

/// 改动前的路径：会话循环里同步 `capture_yuv()` → `encode()`。
fn run_sync(options: &Options, width: u32, height: u32) -> Result<Report, String> {
    let mut encoder = build_encoder(options, width, height)?;
    let capture = ScreenCapture::new(options.monitor)
        .with_target_size(width, height)
        .map_err(|error| error.to_string())?;
    let synthetic = if options.no_real {
        Some(synthetic_source()?)
    } else {
        None
    };
    let interval = Duration::from_millis(u64::from((1000 / options.fps.max(1)).max(1)));
    let deadline = Instant::now() + Duration::from_secs(options.seconds);
    let started = Instant::now();
    let mut frames = 0u64;
    let mut loop_iterations = 0u64;
    let mut capture_stats = Stats::default();
    let mut encode_stats = Stats::default();

    while Instant::now() < deadline {
        loop_iterations += 1;
        let frame = match &synthetic {
            // 合成模式：抓帧本身不计时（只测 CPU 侧 resize + YUV 转换）。
            Some(synthetic) => {
                let begin = Instant::now();
                let rgba = synthetic
                    .resized(width, height)
                    .map_err(|e| e.to_string())?;
                let frame = rgba.to_yuv420();
                capture_stats.push(begin.elapsed());
                frame
            }
            None => {
                let begin = Instant::now();
                let frame = capture.capture_yuv().map_err(|error| error.to_string())?;
                capture_stats.push(begin.elapsed());
                frame
            }
        };
        let begin = Instant::now();
        encoder.encode(&frame).map_err(|error| error.to_string())?;
        encode_stats.push(begin.elapsed());
        frames += 1;
        // 与 `HostSession::run` 一样「不追帧」：下一帧从本次完成后开始计时。
        let next_video_at = Instant::now() + interval;
        let now = Instant::now();
        if let Some(wait) = next_video_at.checked_duration_since(now) {
            std::thread::sleep(wait);
        }
    }

    Ok(Report {
        label: "sync：抓帧期间 tokio 任务被占用，音频/输入只能按抓帧节奏得到服务",
        frames,
        elapsed: started.elapsed(),
        fetch: capture_stats,
        fetch_label: "抓帧（同步，阻塞会话循环）",
        encode: encode_stats,
        loop_iterations,
        dropped: 0,
        background_fps: None,
    })
}

/// 改动后的路径：`XcapFrameSource` 后台连续抓帧，会话循环非阻塞取最新帧。
fn run_threaded(options: &Options, width: u32, height: u32) -> Result<Report, String> {
    let mut encoder = build_encoder(options, width, height)?;
    let synthetic = if options.no_real {
        Some(synthetic_source()?)
    } else {
        None
    };
    let mut source = match &synthetic {
        Some(_) => {
            // 合成模式没有后台线程：把「合成抓帧」放在当前线程里，语义等价于
            // 「帧总是就绪」（CPU 段只有 resize + YUV 转换）。
            None
        }
        None => Some(
            XcapFrameSource::with_target_size(options.monitor, width, height)
                .map_err(|error| error.to_string())?,
        ),
    };
    let deadline = Instant::now() + Duration::from_secs(options.seconds);
    let started = Instant::now();
    let mut frames = 0u64;
    let mut loop_iterations = 0u64;
    let mut dropped = 0u64;
    let mut capture_stats = Stats::default();
    let mut encode_stats = Stats::default();

    while Instant::now() < deadline {
        loop_iterations += 1;
        let frame = match (&mut source, &synthetic) {
            (_, Some(synthetic)) => {
                let begin = Instant::now();
                let rgba = synthetic
                    .resized(width, height)
                    .map_err(|e| e.to_string())?;
                let frame = rgba.to_yuv420();
                capture_stats.push(begin.elapsed());
                frame
            }
            (Some(source), None) => {
                if !source.frame_ready() {
                    std::thread::sleep(POLL_INTERVAL);
                    continue;
                }
                let begin = Instant::now();
                let frame = source
                    .next_frame()
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| "XcapFrameSource 不应返回 None".to_owned())?;
                capture_stats.push(begin.elapsed());
                frame
            }
            (None, None) => unreachable!("real 模式一定有帧源"),
        };
        let begin = Instant::now();
        encoder.encode(&frame).map_err(|error| error.to_string())?;
        encode_stats.push(begin.elapsed());
        frames += 1;
        if let Some(source) = source.as_ref() {
            dropped = source.captured_frames().saturating_sub(frames);
        }
    }

    let elapsed = started.elapsed();
    let background_fps = source
        .as_ref()
        .map(|source| source.captured_frames() as f64 / elapsed.as_secs_f64());
    Ok(Report {
        label: "threaded：抓帧在独立线程，会话循环只做非阻塞检查（音频/输入不等待）",
        frames,
        elapsed,
        fetch: capture_stats,
        fetch_label: "取帧（非阻塞，抓帧在后台线程）",
        encode: encode_stats,
        loop_iterations,
        dropped,
        background_fps,
    })
}

fn build_encoder(options: &Options, width: u32, height: u32) -> Result<VideoEncoder, String> {
    // 4 Mbps 与 UI 的 720p30 目标位率一致；`skip_frames=false` 让编码耗时更诚实。
    let config =
        VideoEncoderConfig::new(width, height, options.fps, 4_000_000).with_skip_frames(false);
    VideoEncoder::new(config).map_err(|error| error.to_string())
}

/// 合成 2560×1440 RGBA 帧（固定内容，足以测 CPU 侧 resize + YUV 转换成本）。
fn synthetic_source() -> Result<CapturedFrame, String> {
    CapturedFrame::test_pattern(DESKTOP.0, DESKTOP.1).map_err(|error| error.to_string())
}

fn parse_args(arguments: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut options = Options::default();
    let mut arguments = arguments.peekable();
    while let Some(argument) = arguments.next() {
        let (flag, inline) = match argument.split_once('=') {
            Some((flag, value)) => (flag.to_owned(), Some(value.to_owned())),
            None => (argument, None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            if let Some(value) = inline.clone() {
                return Ok(value);
            }
            arguments.next().ok_or_else(|| format!("{name} 缺少参数值"))
        };
        match flag.as_str() {
            "--help" | "-h" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "--seconds" => {
                options.seconds = value("--seconds")?
                    .parse()
                    .map_err(|_| "--seconds 需要正整数".to_owned())?;
            }
            "--monitor" => {
                options.monitor = value("--monitor")?
                    .parse()
                    .map_err(|_| "--monitor 需要非负整数".to_owned())?;
            }
            "--fps" => {
                options.fps = value("--fps")?
                    .parse()
                    .map_err(|_| "--fps 需要正整数".to_owned())?;
            }
            "--targets" => options.targets = parse_targets(&value("--targets")?)?,
            "--no-real" => options.no_real = true,
            other => return Err(format!("未知参数 {other}")),
        }
    }
    if options.seconds == 0 {
        return Err("--seconds 必须 > 0".to_owned());
    }
    Ok(Some(options))
}

fn parse_targets(value: &str) -> Result<[(u32, u32); 3], String> {
    let mut parsed = Vec::new();
    for item in value.split(',') {
        let (width, height) = item
            .split_once(['x', 'X'])
            .ok_or_else(|| format!("--targets 需要 WxH，得到 {item}"))?;
        parsed.push((
            width
                .parse::<u32>()
                .map_err(|_| format!("非法宽度 {width}"))?,
            height
                .parse::<u32>()
                .map_err(|_| format!("非法高度 {height}"))?,
        ));
    }
    parsed
        .try_into()
        .map_err(|_| "--targets 需要正好三档（本任务测 1280x720 / 960x540 / 640x360）".to_owned())
}
