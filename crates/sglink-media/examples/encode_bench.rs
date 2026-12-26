// SPDX-License-Identifier: AGPL-3.0-or-later
//! OpenH264 编码性能基准（WP7y）。
//!
//! 两组测量：
//! 1. **封装路径**（`sglink_media::VideoEncoder::encode`，含 YUV 校验 + `to_vec` 拷贝）：
//!    分辨率 1280×720 / 640×360 × 内容（`test_pattern` / `noise_pattern`）× 码率 1M/4M
//!    × 目标帧率 15/30/60；另对比 profile（Baseline/Main/High）、`skip_frames` 开关、
//!    周期关键帧间隔（30/60）。
//! 2. **OpenH264 原始 API**（`openh264::encoder::Encoder`，与本 crate 同一 `openh264 0.9.10`）：
//!    穷举 `ComplexityMode::{Low, Medium, High}` × `UsageType::{ScreenContentRealTime,
//!    CameraVideoRealTime, ScreenContentNonRealTime, CameraVideoNonRealTime}`，用于判断
//!    `EncoderConfig::complexity / usage_type` 是否值得暴露。`sglink-media` 的
//!    `build_encoder` 固定 `ScreenContentRealTime + ComplexityMode::Medium + 单线程`。
//!
//! ```bash
//! # 性能数字必须用 release 构建
//! cargo run -p sglink-media --release --example encode_bench
//! cargo run -p sglink-media --release --example encode_bench -- --rounds 3 --frames 60
//! cargo run -p sglink-media --release --example encode_bench -- --quick   # 冒烟
//! ```
//!
//! 口径：每个场景新建编码器，先编码 `--warmup` 帧（含首帧 IDR/初始化）丢弃，再逐帧
//! `Instant::now()` 测 `encode`；`fps = 1000 / median_ms`；随机内容是 `noise_pattern`
//! （高熵压力，每帧一个新 seed；低分辨率 + 高码率会触发 OpenH264 `Native:3`，按失败列出，
//! 不当作延迟样本）；其余内容是 `test_pattern`（行渐变 + 相位波纹，低熵）。
//! 被 OpenH264 跳过的帧（`Skipped`，data 为空）仍计入耗时并单列计数；输出码率
//! `Kbps_out = bytes × 8 / (frames / cfg_fps)` 只是粗略观测（跳过的帧拉低它）。

use std::process::ExitCode;
use std::time::Instant;

use openh264::OpenH264API;
use openh264::encoder::{
    BitRate, Complexity, Encoder, FrameRate, FrameType, IntraFramePeriod, Profile, RateControlMode,
    UsageType, VuiConfig,
};
use sglink_media::{H264Profile, VideoEncoder, VideoEncoderConfig, YuvFrame};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Content {
    Pattern,
    Noise,
}

impl Content {
    const fn label(self) -> &'static str {
        match self {
            Self::Pattern => "test_pattern",
            Self::Noise => "noise_pattern",
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Path {
    /// 走 `sglink_media::VideoEncoder`（固定 `ScreenContentRealTime` + Medium）。
    Wrapped {
        profile: H264Profile,
        skip_frames: bool,
        keyframe_interval: u32,
    },
    /// 直接调 OpenH264 原始 API，可穷举复杂度/用途。
    Raw {
        complexity: Complexity,
        usage: UsageType,
        threads: u16,
    },
}

#[derive(Debug, Clone, Copy)]
struct Case {
    width: u32,
    height: u32,
    content: Content,
    bitrate_bps: u32,
    fps: u32,
    path: Path,
}

impl Case {
    const fn wrapped(
        width: u32,
        height: u32,
        content: Content,
        bitrate_bps: u32,
        fps: u32,
    ) -> Self {
        Self {
            width,
            height,
            content,
            bitrate_bps,
            fps,
            path: Path::Wrapped {
                profile: H264Profile::High,
                skip_frames: true,
                keyframe_interval: 0,
            },
        }
    }

    fn label(&self) -> String {
        let base = format!(
            "{}x{} {} {}k@{}",
            self.width,
            self.height,
            self.content.label(),
            self.bitrate_bps / 1000,
            self.fps
        );
        match self.path {
            Path::Wrapped {
                profile,
                skip_frames,
                keyframe_interval,
            } => format!(
                "{base} wrapped profile={profile:?} skip={skip_frames} gop={keyframe_interval}"
            ),
            Path::Raw {
                complexity,
                usage,
                threads,
            } => format!("{base} raw cx={complexity:?} usage={usage:?} threads={threads}"),
        }
    }
}

fn main_matrix(full: bool) -> Vec<Case> {
    let mut cases = Vec::new();
    for (w, h) in [(1280, 720), (640, 360)] {
        for content in [Content::Pattern, Content::Noise] {
            for bitrate in [1_000_000u32, 4_000_000] {
                for fps in [15u32, 30, 60] {
                    if !full && fps != 30 {
                        continue;
                    }
                    cases.push(Case::wrapped(w, h, content, bitrate, fps));
                }
            }
        }
    }
    if !full {
        return cases;
    }
    // 720p30 4M：profile / skip_frames / 关键帧间隔 对比。
    for profile in [H264Profile::Baseline, H264Profile::Main] {
        for content in [Content::Pattern, Content::Noise] {
            cases.push(Case {
                path: Path::Wrapped {
                    profile,
                    skip_frames: true,
                    keyframe_interval: 0,
                },
                ..Case::wrapped(1280, 720, content, 4_000_000, 30)
            });
        }
    }
    for content in [Content::Pattern, Content::Noise] {
        for bitrate in [1_000_000u32, 4_000_000] {
            cases.push(Case {
                path: Path::Wrapped {
                    profile: H264Profile::High,
                    skip_frames: false,
                    keyframe_interval: 0,
                },
                ..Case::wrapped(1280, 720, content, bitrate, 30)
            });
            for gop in [30u32, 60] {
                cases.push(Case {
                    path: Path::Wrapped {
                        profile: H264Profile::High,
                        skip_frames: true,
                        keyframe_interval: gop,
                    },
                    ..Case::wrapped(1280, 720, content, bitrate, 30)
                });
            }
        }
    }
    // OpenH264 原始 API：复杂度 × 实时用途（720p；渐变 4M、噪声 1M），另加单线程 vs 多线程。
    // NonRealTime 用途被 OpenH264 `ParamValidationExt` 直接拒绝（Invalid usage type），
    // 不进入测量，只在文档记录。
    for (content, bitrate) in [(Content::Pattern, 4_000_000), (Content::Noise, 1_000_000)] {
        for complexity in [Complexity::Low, Complexity::Medium, Complexity::High] {
            for usage in [
                UsageType::ScreenContentRealTime,
                UsageType::CameraVideoRealTime,
            ] {
                cases.push(Case {
                    width: 1280,
                    height: 720,
                    content,
                    bitrate_bps: bitrate,
                    fps: 30,
                    path: Path::Raw {
                        complexity,
                        usage,
                        threads: 1,
                    },
                });
            }
            for threads in [0u16, 2, 3] {
                cases.push(Case {
                    width: 1280,
                    height: 720,
                    content,
                    bitrate_bps: bitrate,
                    fps: 30,
                    path: Path::Raw {
                        complexity,
                        usage: UsageType::ScreenContentRealTime,
                        threads,
                    },
                });
            }
        }
    }
    cases
}

struct Stats {
    median: f64,
    p95: f64,
    min: f64,
    mean: f64,
    fps: f64,
}

fn stats(samples: &mut [f64]) -> Stats {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    let median = if n % 2 == 1 {
        samples[n / 2]
    } else {
        (samples[n / 2 - 1] + samples[n / 2]) / 2.0
    };
    let p95 = samples[(n * 95).div_ceil(100).saturating_sub(1).min(n - 1)];
    let mean = samples.iter().sum::<f64>() / n as f64;
    Stats {
        median,
        p95,
        min: samples[0],
        mean,
        fps: if median > 0.0 {
            1000.0 / median
        } else {
            f64::INFINITY
        },
    }
}

/// 统一的结果：是否跳过只用来统计，`size` 是输出字节数。
struct Outcome {
    skipped: bool,
    size: usize,
}

fn make_frame(c: &Case, index: usize) -> YuvFrame {
    let (w, h) = (c.width as usize, c.height as usize);
    match c.content {
        Content::Pattern => YuvFrame::test_pattern(w, h, index as u32),
        Content::Noise => YuvFrame::noise_pattern(w, h, index as u32),
    }
}

fn raw_config(
    c: &Case,
    complexity: Complexity,
    usage: UsageType,
    threads: u16,
) -> openh264::encoder::EncoderConfig {
    openh264::encoder::EncoderConfig::new()
        .bitrate(BitRate::from_bps(c.bitrate_bps))
        .max_frame_rate(FrameRate::from_hz(c.fps as f32))
        .usage_type(usage)
        .rate_control_mode(RateControlMode::Bitrate)
        .complexity(complexity)
        .profile(Profile::High)
        .skip_frames(true)
        .intra_frame_period(IntraFramePeriod::from_num_frames(0))
        .scene_change_detect(true)
        .adaptive_quantization(false)
        .background_detection(false)
        .num_threads(threads)
        .vui(VuiConfig::bt709())
}

fn run_case(
    c: &Case,
    frames: usize,
    warmup: usize,
    rounds: usize,
) -> Result<(Stats, usize, u64), String> {
    let mut all = Vec::with_capacity(frames * rounds);
    let mut skipped = 0usize;
    let mut bytes = 0u64;
    for _ in 0..rounds {
        // 两种路径统一成「逐帧 encode」闭包：返回 (是否被跳过, 输出字节数)。
        let (mut encode_wrapped, mut encode_raw);
        match c.path {
            Path::Wrapped {
                profile,
                skip_frames,
                keyframe_interval,
            } => {
                let mut encoder = VideoEncoder::new(
                    VideoEncoderConfig::new(c.width, c.height, c.fps, c.bitrate_bps)
                        .with_profile(profile)
                        .with_skip_frames(skip_frames)
                        .with_keyframe_interval_frames(keyframe_interval),
                )
                .map_err(|e| e.to_string())?;
                for i in 0..warmup {
                    encoder
                        .encode(&make_frame(c, i))
                        .map_err(|e| e.to_string())?;
                }
                // 预热后强制一次 IDR，保证每个场景都含关键帧开销。
                encoder.force_keyframe();
                encode_wrapped = Some(encoder);
                encode_raw = None;
            }
            Path::Raw {
                complexity,
                usage,
                threads,
            } => {
                let mut encoder = Encoder::with_api_config(
                    OpenH264API::from_source(),
                    raw_config(c, complexity, usage, threads),
                )
                .map_err(|e| e.to_string())?;
                for i in 0..warmup {
                    encoder
                        .encode(&make_frame(c, i))
                        .map_err(|e| e.to_string())?;
                }
                encoder.force_intra_frame();
                encode_wrapped = None;
                encode_raw = Some(encoder);
            }
        }
        for i in 0..frames {
            let frame = make_frame(c, warmup + i);
            let started = Instant::now();
            let outcome = if let Some(encoder) = encode_wrapped.as_mut() {
                let packet = encoder.encode(&frame).map_err(|e| e.to_string())?;
                Outcome {
                    skipped: packet.is_skipped(),
                    size: packet.len(),
                }
            } else if let Some(encoder) = encode_raw.as_mut() {
                let bitstream = encoder.encode(&frame).map_err(|e| e.to_string())?;
                Outcome {
                    skipped: matches!(bitstream.frame_type(), FrameType::Skip),
                    size: bitstream.to_vec().len(),
                }
            } else {
                unreachable!()
            };
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
            all.push(elapsed_ms);
            if outcome.skipped {
                skipped += 1;
            }
            bytes += outcome.size as u64;
        }
    }
    Ok((stats(&mut all), skipped, bytes))
}

fn main() -> ExitCode {
    let mut frames = 45usize;
    let mut warmup = 10usize;
    let mut rounds = 1usize;
    let mut full = true;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = |v: Option<String>| v.and_then(|v| v.parse::<usize>().ok()).filter(|v| *v > 0);
        match arg.as_str() {
            "--frames" => frames = value(args.next()).unwrap_or(frames),
            "--warmup" => warmup = value(args.next()).unwrap_or(warmup),
            "--rounds" => rounds = value(args.next()).unwrap_or(rounds),
            "--quick" => full = false,
            "--help" | "-h" => {
                println!("用法: encode_bench [--frames N] [--warmup N] [--rounds N] [--quick]");
                return ExitCode::SUCCESS;
            }
            other => eprintln!("忽略未知参数: {other}"),
        }
    }
    println!("# encode_bench: frames={frames} warmup={warmup} rounds={rounds} full={full}");
    println!("case | median_ms | p95_ms | min_ms | mean_ms | fps | skipped | Kbps_out | status");
    let cases = main_matrix(full);
    let mut failures = 0usize;
    for c in &cases {
        let no_skip = matches!(
            c.path,
            Path::Wrapped {
                skip_frames: false,
                ..
            }
        );
        match run_case(c, frames, warmup, rounds) {
            Ok((s, skipped, bytes)) => {
                let total = (frames * rounds) as f64;
                let kbps = bytes as f64 * 8.0 / (total / f64::from(c.fps)) / 1000.0;
                println!(
                    "{} | {:.2} | {:.2} | {:.2} | {:.2} | {:.1} | {} | {:.0} | ok",
                    c.label(),
                    s.median,
                    s.p95,
                    s.min,
                    s.mean,
                    s.fps,
                    skipped,
                    kbps
                );
            }
            Err(e) => {
                // skip_frames=false 时 OpenH264 在 RC_BITRATE_MODE 下本就不保证控码，
                // 噪声内容会因码率失控触发 Native:3；该失败只记录，不当作延迟样本。
                if !no_skip {
                    failures += 1;
                }
                println!(
                    "{} | - | - | - | - | - | - | - | ERR{no_skip}: {e}",
                    c.label(),
                    no_skip = if no_skip {
                        "(skip=false 预期失败)"
                    } else {
                        ""
                    }
                );
            }
        }
    }
    if failures > 0 {
        eprintln!("{failures} 个场景失败");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
