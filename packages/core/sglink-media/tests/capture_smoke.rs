// SPDX-License-Identifier: AGPL-3.0-or-later
//! 真实屏幕采集的**容错 smoke**（xcap）。
//!
//! 默认行为：
//! - `list_monitors()` / `capture()` 失败（无图形会话、macOS 未授予屏幕录制权限、
//!   Wayland 无 portal、远程/CI 无显示器……）时，**打印原因并跳过**，不让默认
//!   `cargo test` 因环境/权限变红；成功时断言尺寸/长度/BT.601 范围。
//! - `SGLINK_CAPTURE_REQUIRE=1`：把上述「环境不可用」改为测试失败（用于确认有权限的
//!   机器上真实采集可用）。
//! - `SGLINK_CAPTURE_SKIP=1`：完全跳过真实调用（无桌面/Wayland 可能弹 portal 的 CI）。
//!
//! 手工验证（例如 macOS 授权后）：
//!
//! ```bash
//! SGLINK_CAPTURE_REQUIRE=1 cargo test -p sglink-media --test capture_smoke -- --nocapture
//! # 或直接跑示例：
//! cargo run -p sglink-media --example capture_once
//! ```
//!
//! 注意：容错 smoke 成功只代表「后端返回了尺寸合法的帧」；macOS 未授权时 xcap 也可能
//! 返回黑屏/仅壁纸图，那不算真实验证，需人工看示例输出或 PPM。

use std::time::Instant;

use sglink_media::capture::{CaptureError, ScreenCapture, list_monitors};

fn skipped() -> bool {
    std::env::var("SGLINK_CAPTURE_SKIP").is_ok_and(|value| !value.is_empty() && value != "0")
}

fn required() -> bool {
    matches!(
        std::env::var("SGLINK_CAPTURE_REQUIRE").as_deref(),
        Ok("1" | "true" | "yes")
    )
}

/// 环境/权限不可用：默认打印并跳过；`SGLINK_CAPTURE_REQUIRE=1` 时失败。
fn unavailable(message: String) {
    if required() {
        panic!("真实采集不可用（SGLINK_CAPTURE_REQUIRE 已设置）: {message}");
    }
    eprintln!("[capture_smoke 容错跳过] {message}");
    eprintln!("[capture_smoke 容错跳过] 如需严格验证请设置 SGLINK_CAPTURE_REQUIRE=1");
}

#[test]
fn list_monitors_smoke() {
    if skipped() {
        eprintln!("[capture_smoke] SGLINK_CAPTURE_SKIP 已设置，跳过 list_monitors");
        return;
    }
    let started = Instant::now();
    match list_monitors() {
        Ok(monitors) => {
            let elapsed = started.elapsed();
            println!(
                "[capture_smoke] list_monitors 成功: {} 个显示器，耗时 {elapsed:?}",
                monitors.len()
            );
            for (index, monitor) in monitors.iter().enumerate() {
                println!(
                    "[capture_smoke]   [{index}] id={} name={:?} size={}x{} x={:?} y={:?} scale={:?} rotation={:?} primary={:?} builtin={:?}",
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
                unavailable("list_monitors 成功但返回空列表（无活动显示器/无图形会话）".to_owned());
                return;
            }
            for monitor in &monitors {
                assert!(
                    monitor.width > 0 && monitor.height > 0,
                    "显示器元数据尺寸应 > 0: {monitor:?}"
                );
                assert!(!monitor.name.is_empty(), "显示器名称不应为空: {monitor:?}");
                if let Some(scale) = monitor.scale_factor {
                    assert!(scale > 0.0, "scale_factor 应 > 0: {monitor:?}");
                }
            }
        }
        Err(error) => {
            unavailable(format!("list_monitors 失败: {error}"));
            if let Some(hint) = error.hint() {
                eprintln!("[capture_smoke] 提示: {hint}");
            }
        }
    }
}

#[test]
fn capture_one_frame_smoke() {
    if skipped() {
        eprintln!("[capture_smoke] SGLINK_CAPTURE_SKIP 已设置，跳过 capture");
        return;
    }
    let monitors = match list_monitors() {
        Ok(monitors) => monitors,
        Err(error) => {
            unavailable(format!("capture 未尝试：list_monitors 失败: {error}"));
            return;
        }
    };
    let Some(monitor) = monitors.first() else {
        unavailable("capture 未尝试：没有可用显示器".to_owned());
        return;
    };
    println!(
        "[capture_smoke] 尝试采集显示器 0: name={:?} metadata={}x{} ...",
        monitor.name, monitor.width, monitor.height
    );

    let started = Instant::now();
    match ScreenCapture::new(0).capture() {
        Ok(frame) => {
            let elapsed = started.elapsed();
            println!(
                "[capture_smoke] capture 成功: {}x{}，RGBA {} 字节，耗时 {elapsed:?}",
                frame.width,
                frame.height,
                frame.rgba.len()
            );
            assert!(frame.width > 0, "抓帧宽度应 > 0");
            assert!(frame.height > 0, "抓帧高度应 > 0");
            assert_eq!(
                frame.rgba.len(),
                frame.width as usize * frame.height as usize * 4,
                "RGBA 长度应为 width×height×4"
            );

            // 转 I420 并检查尺寸/平面长度/BT.601 limited-range。
            let yuv_started = Instant::now();
            let yuv = frame.to_yuv420();
            println!(
                "[capture_smoke] to_yuv420: {}x{}，Y {} / U {} / V {}，耗时 {:?}",
                yuv.width,
                yuv.height,
                yuv.y.len(),
                yuv.u.len(),
                yuv.v.len(),
                yuv_started.elapsed()
            );
            assert_eq!(yuv.width % 2, 0, "I420 宽应为偶数");
            assert_eq!(yuv.height % 2, 0, "I420 高应为偶数");
            assert_eq!(yuv.width, frame.width as usize + (frame.width as usize & 1));
            assert_eq!(
                yuv.height,
                frame.height as usize + (frame.height as usize & 1)
            );
            assert_eq!(yuv.y.len(), yuv.width * yuv.height);
            let chroma_len = (yuv.width / 2) * (yuv.height / 2);
            assert_eq!(yuv.u.len(), chroma_len);
            assert_eq!(yuv.v.len(), chroma_len);
            assert!(
                yuv.y.iter().all(|&value| (16..=235).contains(&value)),
                "Y 必须落在 BT.601 limited range 16..=235"
            );
            assert!(
                yuv.u
                    .iter()
                    .chain(yuv.v.iter())
                    .all(|&value| (16..=240).contains(&value)),
                "U/V 必须落在 BT.601 limited range 16..=240"
            );
        }
        Err(error) => {
            unavailable(format!(
                "capture 失败（耗时 {:?}）: {error}",
                started.elapsed()
            ));
            if let Some(hint) = error.hint() {
                eprintln!("[capture_smoke] 提示: {hint}");
            }
        }
    }
}

#[test]
fn capture_with_target_size_smoke() {
    if skipped() {
        eprintln!("[capture_smoke] SGLINK_CAPTURE_SKIP 已设置，跳过 target-size capture");
        return;
    }
    let monitors = match list_monitors() {
        Ok(monitors) => monitors,
        Err(error) => {
            unavailable(format!(
                "target-size capture 未尝试：list_monitors 失败: {error}"
            ));
            return;
        }
    };
    if monitors.is_empty() {
        unavailable("target-size capture 未尝试：没有可用显示器".to_owned());
        return;
    }
    // 320×180 是码率表最小档，也是缩放 + I420 的常用目标。
    let target = (320u32, 180u32);
    let capture = ScreenCapture::new(0)
        .with_target_size(target.0, target.1)
        .expect("320x180 是合法目标尺寸");
    let started = Instant::now();
    match capture.capture() {
        Ok(frame) => {
            println!(
                "[capture_smoke] target-size capture 成功: {}x{}，耗时 {:?}",
                frame.width,
                frame.height,
                started.elapsed()
            );
            assert_eq!(frame.dimensions(), target, "抓帧应缩放到目标尺寸");
            assert_eq!(frame.rgba.len(), 320 * 180 * 4);
            let yuv = capture.capture_yuv();
            match yuv {
                Ok(yuv) => {
                    assert_eq!((yuv.width, yuv.height), (320, 180));
                    assert_eq!(yuv.y.len(), 320 * 180);
                    assert_eq!(yuv.u.len(), 160 * 90);
                    assert_eq!(yuv.v.len(), 160 * 90);
                }
                Err(error) => unavailable(format!("capture_yuv 失败: {error}")),
            }
        }
        Err(error) => {
            unavailable(format!(
                "target-size capture 失败（耗时 {:?}）: {error}",
                started.elapsed()
            ));
            if let Some(hint) = error.hint() {
                eprintln!("[capture_smoke] 提示: {hint}");
            }
        }
    }
}

#[test]
fn out_of_range_monitor_index_is_reported() {
    if skipped() {
        eprintln!("[capture_smoke] SGLINK_CAPTURE_SKIP 已设置，跳过越界下标检查");
        return;
    }
    match list_monitors() {
        Ok(monitors) if !monitors.is_empty() => {
            let index = monitors.len() + 1;
            match ScreenCapture::new(index).capture() {
                Err(CaptureError::MonitorNotFound {
                    index: got_index,
                    available,
                }) => {
                    assert_eq!(got_index, index, "MonitorNotFound.index 应为请求下标");
                    assert_eq!(available, monitors.len(), "available 应为枚举数量");
                    println!(
                        "[capture_smoke] 越界下标 {index} 正确返回 MonitorNotFound（available={available}）"
                    );
                }
                other => panic!("越界下标应返回 MonitorNotFound，实际: {other:?}"),
            }
        }
        Ok(_) => eprintln!("[capture_smoke] 无显示器，跳过越界下标检查"),
        Err(error) => eprintln!("[capture_smoke] list_monitors 不可用，跳过越界下标检查: {error}"),
    }
}
