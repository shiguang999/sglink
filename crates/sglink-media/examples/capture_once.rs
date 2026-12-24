// SPDX-License-Identifier: AGPL-3.0-or-later
//! 尝试**真实**枚举显示器并抓取 1 帧，打印尺寸 / 耗时 / 是否成功，可选保存 PPM。
//!
//! ```bash
//! cargo run -p sglink-media --example capture_once
//! cargo run -p sglink-media --example capture_once -- --monitor 0 --target 1280x720 --ppm /tmp/frame.ppm
//! ```
//!
//! 参数：
//! - `--monitor <INDEX>`：显示器下标（0 起，顺序同 `list_monitors()`；默认 0）；
//! - `--target <WxH>`：抓帧后缩放到目标分辨率（宽高必须为正偶数）；
//! - `--ppm <PATH>`：把抓到的 RGBA 写成 P6 PPM（RGB24；不依赖额外图片库）。
//!
//! macOS 首次运行若没有「屏幕录制」权限，`capture()` 会失败（xcap 常见报错
//! `Failed to copy data`）或返回黑屏/仅壁纸画面；本示例**如实报告失败并返回非零退出码**，
//! 不会用测试图案冒充成功。授权路径：系统设置 → 隐私与安全性 → 录屏 → 打开运行本程序
//! 的终端/应用 → 重启该应用再运行。
//! Linux Wayland 首次采集可能弹出 portal 屏幕共享授权；无 `DISPLAY`/`WAYLAND_DISPLAY`
//! 或远程会话下 `list_monitors()` 可能直接失败。

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use sglink_media::capture::{CaptureError, CapturedFrame, ScreenCapture, list_monitors};

#[derive(Debug, Default)]
struct Options {
    monitor: usize,
    target: Option<(u32, u32)>,
    ppm: Option<PathBuf>,
}

fn usage() {
    println!(
        "用法: capture_once [--monitor INDEX] [--target WxH] [--ppm PATH]\n\
         \n\
         选项:\n\
         \x20 --monitor INDEX  显示器下标（0 起，默认 0）\n\
         \x20 --target WxH     抓帧后缩放到 WxH（宽高必须为正偶数，例如 1280x720）\n\
         \x20 --ppm PATH       保存为 P6 PPM（RGB24）\n\
         \x20 -h, --help       显示本帮助"
    );
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--monitor" => {
                let value = iter.next().ok_or("--monitor 缺少参数")?;
                options.monitor = value
                    .parse::<usize>()
                    .map_err(|_| format!("--monitor 需要非负整数，得到 {value:?}"))?;
            }
            "--target" => {
                let value = iter.next().ok_or("--target 缺少参数")?;
                let (width, height) = value
                    .split_once(['x', 'X'])
                    .ok_or_else(|| format!("--target 需要 WxH 形式，得到 {value:?}"))?;
                let width = width
                    .parse::<u32>()
                    .map_err(|_| format!("--target 宽度非法: {value:?}"))?;
                let height = height
                    .parse::<u32>()
                    .map_err(|_| format!("--target 高度非法: {value:?}"))?;
                options.target = Some((width, height));
            }
            "--ppm" => {
                let value = iter.next().ok_or("--ppm 缺少参数")?;
                options.ppm = Some(PathBuf::from(value));
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    Ok(options)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        usage();
        return ExitCode::SUCCESS;
    }
    let options = match parse_args(&args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("参数错误: {message}");
            usage();
            return ExitCode::from(2);
        }
    };
    run(&options)
}

fn report_error(context: &str, error: &CaptureError) {
    eprintln!("{context}: {error}");
    if let Some(hint) = error.hint() {
        eprintln!("提示: {hint}");
    }
}

fn run(options: &Options) -> ExitCode {
    println!("== sglink-media capture_once ==");

    // 1. 枚举显示器。
    let list_started = Instant::now();
    let monitors = match list_monitors() {
        Ok(monitors) => monitors,
        Err(error) => {
            report_error("[1/3] list_monitors 失败", &error);
            eprintln!("结果: 失败（未枚举到显示器，未抓取任何帧）");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "[1/3] list_monitors: {} 个显示器，耗时 {:.2} ms",
        monitors.len(),
        list_started.elapsed().as_secs_f64() * 1000.0
    );
    for (index, monitor) in monitors.iter().enumerate() {
        println!(
            "  [{index}] id={} name={:?} size={}x{} x={:?} y={:?} scale={:?} rotation={:?} primary={:?} builtin={:?}",
            monitor.id,
            monitor.name,
            monitor.width,
            monitor.height,
            monitor.x,
            monitor.y,
            monitor.scale_factor,
            monitor.rotation,
            monitor.is_primary,
            monitor.is_builtin
        );
    }
    if monitors.is_empty() {
        eprintln!("结果: 失败（当前没有可采集的活动显示器）");
        return ExitCode::FAILURE;
    }

    // 2. 抓取 1 帧（可选缩放）。
    println!("[2/3] 抓取显示器下标 {} ...", options.monitor);
    let capture = ScreenCapture::new(options.monitor);
    let capture = match options.target {
        Some((width, height)) => match capture.with_target_size(width, height) {
            Ok(capture) => capture,
            Err(error) => {
                report_error("目标分辨率非法", &error);
                eprintln!("结果: 失败（未抓取任何帧）");
                return ExitCode::from(2);
            }
        },
        None => capture,
    };
    let capture_started = Instant::now();
    let frame = match capture.capture() {
        Ok(frame) => frame,
        Err(error) => {
            report_error("[2/3] capture 失败", &error);
            eprintln!("结果: 失败（真实抓帧未成功；不会用测试图案冒充）");
            return ExitCode::FAILURE;
        }
    };
    let capture_elapsed = capture_started.elapsed();
    let mib = frame.rgba.len() as f64 / (1024.0 * 1024.0);
    println!(
        "[2/3] capture 成功: {}x{}，RGBA {:.2} MiB，耗时 {:.2} ms",
        frame.width,
        frame.height,
        mib,
        capture_elapsed.as_secs_f64() * 1000.0
    );
    if let Some(monitor) = monitors.get(options.monitor) {
        println!(
            "  元数据: {}x{} scale={:?}；实际像素尺寸以抓帧结果 {}x{} 为准",
            monitor.width, monitor.height, monitor.scale_factor, frame.width, frame.height
        );
    }

    // 3. RGBA → I420（BT.601 limited range），并可选写 PPM。
    println!("[3/3] RGBA → I420（BT.601 limited range）...");
    let yuv_started = Instant::now();
    let yuv = frame.to_yuv420();
    println!(
        "  I420: {}x{}，Y {} 字节 / U {} 字节 / V {} 字节，耗时 {:.2} ms",
        yuv.width,
        yuv.height,
        yuv.y.len(),
        yuv.u.len(),
        yuv.v.len(),
        yuv_started.elapsed().as_secs_f64() * 1000.0
    );

    if let Some(path) = &options.ppm {
        match write_ppm(path, &frame) {
            Ok(bytes) => println!("已保存 PPM: {}（{bytes} 字节，RGB24）", path.display()),
            Err(error) => {
                eprintln!("保存 PPM 失败 ({}): {error}", path.display());
                eprintln!("结果: 抓帧与转换成功，但保存 PPM 失败");
                return ExitCode::FAILURE;
            }
        }
    }

    println!("结果: 成功");
    ExitCode::SUCCESS
}

/// 手写 P6 PPM（RGB24），避免为示例引入图片编码依赖。
fn write_ppm(path: &Path, frame: &CapturedFrame) -> std::io::Result<usize> {
    let header = format!("P6\n{} {}\n255\n", frame.width, frame.height);
    let pixel_bytes = frame.rgba.len() / 4 * 3;
    let mut out = Vec::with_capacity(header.len() + pixel_bytes);
    out.extend_from_slice(header.as_bytes());
    for pixel in frame.rgba.as_chunks::<4>().0 {
        out.extend_from_slice(&pixel[..3]);
    }
    std::fs::write(path, &out)?;
    Ok(out.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_defaults_and_options() {
        let defaults = parse_args(&[]).expect("defaults");
        assert_eq!(defaults.monitor, 0);
        assert_eq!(defaults.target, None);
        assert_eq!(defaults.ppm, None);

        let options = parse_args(&[
            "--monitor".to_owned(),
            "2".to_owned(),
            "--target".to_owned(),
            "1280x720".to_owned(),
            "--ppm".to_owned(),
            "/tmp/frame.ppm".to_owned(),
        ])
        .expect("options");
        assert_eq!(options.monitor, 2);
        assert_eq!(options.target, Some((1280, 720)));
        assert_eq!(options.ppm, Some(PathBuf::from("/tmp/frame.ppm")));
    }

    #[test]
    fn parse_args_rejects_bad_values() {
        assert!(parse_args(&["--monitor".to_owned()]).is_err());
        assert!(parse_args(&["--monitor".to_owned(), "-1".to_owned()]).is_err());
        assert!(parse_args(&["--target".to_owned(), "1280".to_owned()]).is_err());
        assert!(parse_args(&["--target".to_owned(), "axb".to_owned()]).is_err());
        assert!(parse_args(&["--bogus".to_owned()]).is_err());
    }

    #[test]
    fn write_ppm_writes_p6_rgb24() {
        let frame = CapturedFrame::from_rgba(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 0]).expect("frame");
        let dir = std::env::temp_dir();
        let path = dir.join(format!("sglink-capture-once-{}.ppm", std::process::id()));
        let bytes = write_ppm(&path, &frame).expect("write ppm");
        let content = std::fs::read(&path).expect("read ppm");
        let _ = std::fs::remove_file(&path);
        assert_eq!(bytes, content.len());
        assert_eq!(&content[..11], b"P6\n2 1\n255\n");
        assert_eq!(&content[11..], &[1, 2, 3, 4, 5, 6]);
    }
}
