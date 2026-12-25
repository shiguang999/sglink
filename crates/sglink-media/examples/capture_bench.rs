// SPDX-License-Identifier: AGPL-3.0-or-later
//! 采集 → YUV420 性能基准：合成 RGBA 的 `to_yuv420` / `resized`，以及真实 xcap 采集。
//!
//! ```bash
//! # 性能数字必须用 release 构建（debug 未优化，只能用于功能验证）
//! cargo run -p sglink-media --release --example capture_bench
//! cargo run -p sglink-media --release --example capture_bench -- --frames 30 --warmup 5
//! # 无屏幕录制权限/无头环境：只跑合成 RGBA 场景，不调用 xcap
//! cargo run -p sglink-media --release --example capture_bench -- --no-real
//! ```
//!
//! 可选参数：
//! - `--frames N`：每个场景测量的帧数（默认 20）；
//! - `--warmup N`：测量前预热帧数（默认 3）；
//! - `--monitor INDEX`：真实采集的显示器下标（默认 0）；
//! - `--no-real`：跳过真实 xcap 采集（只跑合成 RGBA 场景）；
//! - `--help`：显示帮助。
//!
//! 输出每场景的 `median` / `min` / `mean` / `p95`（毫秒/帧）与 `fps = 1000 / median`。
//! 真实 `capture()` 的耗时包含 xcap 抓帧和 `Monitor::all()`；`with_target_size` 的
//! `capture()` 还包含 RGBA 双线性缩放；`capture_yuv()` 还包含 `to_yuv420`。
//! 真实采集失败（macOS 未授权录屏、无显示器等）时打印错误与提示并跳过「真实」段，
//! 合成段结果仍然有效；不会用测试图案冒充真实采集。

use std::process::ExitCode;
use std::time::Instant;

use sglink_media::capture::{CapturedFrame, ScreenCapture, list_monitors};

/// 合成 RGBA 的测试分辨率（2560×1440 是本机实际桌面尺寸）。
const SYNTHETIC_SIZES: [(u32, u32); 3] = [(2560, 1440), (1920, 1080), (1280, 720)];
/// `resized` 的目标分辨率（与 `XcapFrameSource::with_target_size(0, 1280, 720)` 一致）。
const TARGET_SIZE: (u32, u32) = (1280, 720);

#[derive(Debug, Clone, Copy)]
struct Options {
    frames: usize,
    warmup: usize,
    monitor: usize,
    no_real: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            frames: 20,
            warmup: 3,
            monitor: 0,
            no_real: false,
        }
    }
}

static USAGE: &str = "用法: capture_bench [--frames N] [--warmup N] [--monitor INDEX] [--no-real]\n\
\n\
选项:\n\
\x20 --frames N       每个场景测量的帧数（默认 20，至少 1）\n\
\x20 --warmup N       测量前预热帧数（默认 3）\n\
\x20 --monitor INDEX  真实采集的显示器下标（默认 0）\n\
\x20 --no-real        跳过真实 xcap 采集，只跑合成 RGBA 场景\n\
\x20 -h, --help       显示本帮助";

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--frames" => {
                let value = iter.next().ok_or("--frames 缺少参数")?;
                options.frames = value
                    .parse::<usize>()
                    .map_err(|_| format!("--frames 需要正整数，得到 {value:?}"))?;
                if options.frames == 0 {
                    return Err("--frames 必须至少为 1".to_owned());
                }
            }
            "--warmup" => {
                let value = iter.next().ok_or("--warmup 缺少参数")?;
                options.warmup = value
                    .parse::<usize>()
                    .map_err(|_| format!("--warmup 需要非负整数，得到 {value:?}"))?;
            }
            "--monitor" => {
                let value = iter.next().ok_or("--monitor 缺少参数")?;
                options.monitor = value
                    .parse::<usize>()
                    .map_err(|_| format!("--monitor 需要非负整数，得到 {value:?}"))?;
            }
            "--no-real" => options.no_real = true,
            other => return Err(format!("未知参数: {other}")),
        }
    }
    Ok(options)
}

/// 一组每帧耗时（毫秒）的汇总统计。
#[derive(Debug, Clone, Copy)]
struct Stats {
    count: usize,
    min_ms: f64,
    median_ms: f64,
    mean_ms: f64,
    p95_ms: f64,
}

impl Stats {
    fn from_samples_ms(mut samples: Vec<f64>) -> Self {
        assert!(!samples.is_empty(), "至少需要一个样本");
        samples.sort_by(f64::total_cmp);
        let count = samples.len();
        let median_ms = if count % 2 == 1 {
            samples[count / 2]
        } else {
            (samples[count / 2 - 1] + samples[count / 2]) / 2.0
        };
        let min_ms = samples[0];
        let mean_ms = samples.iter().sum::<f64>() / count as f64;
        // 最近秩（nearest-rank）：第 ceil(0.95·n) 个样本。
        let rank = ((count as f64 * 0.95).ceil() as usize).clamp(1, count);
        let p95_ms = samples[rank - 1];
        Self {
            count,
            min_ms,
            median_ms,
            mean_ms,
            p95_ms,
        }
    }

    fn fps(&self) -> f64 {
        if self.median_ms > 0.0 {
            1000.0 / self.median_ms
        } else {
            0.0
        }
    }
}

fn report(label: &str, stats: &Stats, note: &str) {
    let fps = if stats.count > 1 { stats.fps() } else { 0.0 };
    println!(
        "{label:<46} n={:<3} median={:>8.2} ms  min={:>8.2}  mean={:>8.2}  p95={:>8.2}  ~{fps:>7.1} fps  {note}",
        stats.count, stats.median_ms, stats.min_ms, stats.mean_ms, stats.p95_ms
    );
}

fn run_iterations(warmup: usize, frames: usize, mut body: impl FnMut()) -> Vec<f64> {
    for _ in 0..warmup {
        body();
    }
    let mut samples = Vec::with_capacity(frames);
    for _ in 0..frames {
        let started = Instant::now();
        body();
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    samples
}

/// 合成 RGBA 场景：`to_yuv420`（三种分辨率）+ `resized` / `resized + to_yuv420` 到 1280×720。
fn bench_synthetic(options: &Options) {
    println!(
        "== 合成 RGBA（release 构建；frames={} warmup={}）==",
        options.frames, options.warmup
    );
    for (width, height) in SYNTHETIC_SIZES {
        let frame = CapturedFrame::test_pattern(width, height)
            .unwrap_or_else(|error| panic!("test_pattern({width}x{height}) 失败: {error}"));

        let samples = run_iterations(options.warmup, options.frames, || {
            let yuv = std::hint::black_box(frame.to_yuv420());
            std::hint::black_box(yuv.y.len());
        });
        report(
            &format!("to_yuv420 {width}x{height}"),
            &Stats::from_samples_ms(samples),
            "[合成]",
        );

        if (width, height) != TARGET_SIZE && width >= TARGET_SIZE.0 && height >= TARGET_SIZE.1 {
            let samples = run_iterations(options.warmup, options.frames, || {
                let scaled = frame
                    .resized(TARGET_SIZE.0, TARGET_SIZE.1)
                    .expect("合法的 1280x720 目标");
                std::hint::black_box(scaled.rgba.len());
            });
            report(
                &format!(
                    "resized {width}x{height} -> {}x{}",
                    TARGET_SIZE.0, TARGET_SIZE.1
                ),
                &Stats::from_samples_ms(samples),
                "[合成]",
            );

            let samples = run_iterations(options.warmup, options.frames, || {
                let scaled = frame
                    .resized(TARGET_SIZE.0, TARGET_SIZE.1)
                    .expect("合法的 1280x720 目标");
                let yuv = std::hint::black_box(scaled.to_yuv420());
                std::hint::black_box(yuv.y.len());
            });
            report(
                &format!(
                    "resized->to_yuv420 {width}x{height} -> {}x{}",
                    TARGET_SIZE.0, TARGET_SIZE.1
                ),
                &Stats::from_samples_ms(samples),
                "[合成：目标路径，不含 xcap]",
            );
        }
    }
}

/// 真实 xcap 场景（要求当前进程有屏幕录制权限/可用图形会话）。
///
/// 返回 `false` 表示真实采集不可用（已打印原因，调用方决定退出码）。
fn bench_real(options: &Options) -> bool {
    println!(
        "== 真实 xcap（显示器 {}；frames={} warmup={}）==",
        options.monitor, options.frames, options.warmup
    );
    let started = Instant::now();
    let monitors = match list_monitors() {
        Ok(monitors) => monitors,
        Err(error) => {
            eprintln!("list_monitors 失败: {error}");
            if let Some(hint) = error.hint() {
                eprintln!("提示: {hint}");
            }
            return false;
        }
    };
    println!(
        "list_monitors: {} 个显示器，耗时 {:.2} ms",
        monitors.len(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    for (index, monitor) in monitors.iter().enumerate() {
        println!(
            "  [{index}] id={} name={:?} size={}x{} scale={:?} primary={:?}",
            monitor.id,
            monitor.name,
            monitor.width,
            monitor.height,
            monitor.scale_factor,
            monitor.is_primary
        );
    }
    if monitors.is_empty() {
        eprintln!("当前没有可采集的活动显示器");
        return false;
    }
    let full_capture = match ScreenCapture::new(options.monitor).capture() {
        Ok(frame) => frame,
        Err(error) => {
            eprintln!("capture 失败: {error}");
            if let Some(hint) = error.hint() {
                eprintln!("提示: {hint}");
            }
            return false;
        }
    };
    let (full_w, full_h) = (full_capture.width, full_capture.height);
    println!(
        "真实抓帧尺寸: {full_w}x{full_h}（RGBA {:.2} MiB）",
        full_capture.rgba.len() as f64 / (1024.0 * 1024.0)
    );

    // 全尺寸 capture()：xcap 抓帧（含 Monitor::all()）。
    let samples = run_iterations(options.warmup, options.frames, || {
        let frame = ScreenCapture::new(options.monitor)
            .capture()
            .expect("真实 capture 预热后失败（权限/显示器变更？）");
        std::hint::black_box(frame.rgba.len());
    });
    let full_capture_stats = Stats::from_samples_ms(samples);
    report(
        &format!("real capture {full_w}x{full_h}"),
        &full_capture_stats,
        "[xcap 抓帧]",
    );

    // 全尺寸 to_yuv420：用刚抓到的真实桌面帧（内容无关，耗时只取决于尺寸）。
    let samples = run_iterations(options.warmup, options.frames, || {
        let yuv = std::hint::black_box(full_capture.to_yuv420());
        std::hint::black_box(yuv.y.len());
    });
    report(
        &format!("real to_yuv420 {full_w}x{full_h}"),
        &Stats::from_samples_ms(samples),
        "[对真实桌面帧转换]",
    );

    // 全尺寸 capture_yuv()：抓帧 + 转换。
    let samples = run_iterations(options.warmup, options.frames, || {
        let yuv = ScreenCapture::new(options.monitor)
            .capture_yuv()
            .expect("真实 capture_yuv 预热后失败（权限/显示器变更？）");
        std::hint::black_box(yuv.y.len());
    });
    report(
        &format!("real capture_yuv {full_w}x{full_h}"),
        &Stats::from_samples_ms(samples),
        "[抓帧+转换]",
    );

    // 目标分辨率路径：with_target_size(1280, 720) 的 capture()（抓帧 + RGBA 双线性缩放）。
    let target =
        match ScreenCapture::new(options.monitor).with_target_size(TARGET_SIZE.0, TARGET_SIZE.1) {
            Ok(capture) => capture,
            Err(error) => {
                eprintln!(
                    "with_target_size({}x{}) 失败: {error}",
                    TARGET_SIZE.0, TARGET_SIZE.1
                );
                return false;
            }
        };
    let target_frame = target.capture().expect("目标尺寸 capture 失败");
    assert_eq!(
        (target_frame.width, target_frame.height),
        TARGET_SIZE,
        "目标尺寸 capture 应返回 1280x720"
    );
    let samples = run_iterations(options.warmup, options.frames, || {
        let frame = target.capture().expect("目标尺寸 capture 预热后失败");
        std::hint::black_box(frame.rgba.len());
    });
    report(
        &format!(
            "real capture target {}x{} (含 resize)",
            TARGET_SIZE.0, TARGET_SIZE.1
        ),
        &Stats::from_samples_ms(samples),
        "[xcap 抓帧+resize]",
    );

    // 目标尺寸帧的 to_yuv420。
    let samples = run_iterations(options.warmup, options.frames, || {
        let yuv = std::hint::black_box(target_frame.to_yuv420());
        std::hint::black_box(yuv.y.len());
    });
    report(
        &format!("real to_yuv420 {}x{}", TARGET_SIZE.0, TARGET_SIZE.1),
        &Stats::from_samples_ms(samples),
        "[目标帧转换]",
    );

    // 目标分辨率 capture_yuv()：抓帧 + resize + to_yuv420（XcapFrameSource 实际走的路径）。
    let samples = run_iterations(options.warmup, options.frames, || {
        let yuv = target
            .capture_yuv()
            .expect("目标尺寸 capture_yuv 预热后失败");
        std::hint::black_box(yuv.y.len());
    });
    let target_stats = Stats::from_samples_ms(samples);
    report(
        &format!(
            "real capture_yuv target {}x{}",
            TARGET_SIZE.0, TARGET_SIZE.1
        ),
        &target_stats,
        "[XcapFrameSource 路径：抓帧+resize+转换]",
    );

    // 粗略拆分：单次全尺寸 capture 中位耗时之外，resize 与 to_yuv420 的合成数据在上一节。
    println!(
        "小结: 全尺寸 capture 中位 {:.2} ms；目标 capture_yuv 中位 {:.2} ms（{:.1} fps）",
        full_capture_stats.median_ms,
        target_stats.median_ms,
        target_stats.fps()
    );
    true
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let options = match parse_args(&args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("参数错误: {message}");
            println!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    println!("== sglink-media capture_bench ==");
    if cfg!(debug_assertions) {
        println!(
            "警告: 当前是 debug（未优化）构建，耗时不代表性能；请用 `cargo run -p sglink-media --release --example capture_bench`。"
        );
    }
    bench_synthetic(&options);

    let mut real_ok = true;
    if options.no_real {
        println!("== 真实 xcap：已用 --no-real 跳过 ==");
    } else {
        real_ok = bench_real(&options);
        if !real_ok {
            println!("== 真实 xcap 不可用：已跳过（合成段结果不受影响）==");
        }
    }
    // 真实采集不可用（权限/无显示器）时退出码为 0：合成基准仍成功，避免 CI 误红；
    // 需要严格校验真实采集时看输出中的「真实 xcap」段（或改用 capture_smoke 的
    // SGLINK_CAPTURE_REQUIRE=1）。
    let _ = real_ok;
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_defaults_and_overrides() {
        let defaults = parse_args(&[]).expect("默认参数");
        assert_eq!(defaults.frames, 20);
        assert_eq!(defaults.warmup, 3);
        assert_eq!(defaults.monitor, 0);
        assert!(!defaults.no_real);

        let options = parse_args(&[
            "--frames".to_owned(),
            "5".to_owned(),
            "--warmup".to_owned(),
            "1".to_owned(),
            "--monitor".to_owned(),
            "2".to_owned(),
            "--no-real".to_owned(),
        ])
        .expect("自定义参数");
        assert_eq!(options.frames, 5);
        assert_eq!(options.warmup, 1);
        assert_eq!(options.monitor, 2);
        assert!(options.no_real);

        assert!(parse_args(&["--frames".to_owned(), "0".to_owned()]).is_err());
        assert!(parse_args(&["--frames".to_owned()]).is_err());
        assert!(parse_args(&["--frames".to_owned(), "-1".to_owned()]).is_err());
        assert!(parse_args(&["--bogus".to_owned()]).is_err());
    }

    #[test]
    fn stats_median_handles_odd_and_even_counts() {
        let odd = Stats::from_samples_ms(vec![3.0, 1.0, 2.0]);
        assert_eq!(odd.count, 3);
        assert_eq!(odd.median_ms, 2.0);
        assert_eq!(odd.min_ms, 1.0);
        assert!((odd.mean_ms - 2.0).abs() < f64::EPSILON);
        assert_eq!(odd.p95_ms, 3.0);

        let even = Stats::from_samples_ms(vec![4.0, 1.0, 3.0, 2.0]);
        assert_eq!(even.count, 4);
        assert_eq!(even.median_ms, 2.5);
        assert_eq!(even.min_ms, 1.0);
        assert_eq!(even.p95_ms, 4.0);

        let single = Stats::from_samples_ms(vec![0.5]);
        assert_eq!(single.median_ms, 0.5);
        assert_eq!(single.fps(), 2000.0);
    }
}
