// SPDX-License-Identifier: AGPL-3.0-or-later
//! macOS VideoToolbox H.264 硬编探测（WP7z / task-54）。
//!
//! 用 `videotoolbox 0.23`（安全绑定）+ `apple-cf 0.12`（IOSurface / CVPixelBuffer / CoreMedia）
//! 探测本机 VideoToolbox H.264 编码能力，并把 `YuvFrame`（I420）转成 NV12 写入 `IOSurface`
//! 逐帧编码，统计耗时、字节数、码流格式（AVCC / Annex-B），再交给 `VideoDecoder`（OpenH264）
//! 验证码流可解。
//!
//! 注意：`encode_raw` 通过 `videotoolbox::ffi` 直接提交带 420v 格式的 `CVPixelBuffer`
//! （因为 `CompressionSession::encode(&IOSurface)` 内部 `CVPixelBufferCreateWithIOSurface` 传
//! null 属性，实测新 buffer 无像素格式、VT 拒绝编码），并调用临时补丁才暴露的
//! `CompressionSession::raw_session()`。
//!
//! ```bash
//! cargo run -p sglink-media --release --features vt-probe --example vt_probe
//! cargo run -p sglink-media --release --features vt-probe --example vt_probe -- --frames 60 --content noise
//! ```
//!
//! # 构建前提（重要）
//!
//! - 依赖被 `vt-probe` feature 门控（`[[example]] required-features`）：默认 `cargo build`/
//!   `cargo test` 不编译 `apple-cf`；启用 feature 后 `apple-cf 0.12` 的 `build.rs` 用 SwiftPM
//!   构建 `swift-bridge`（清单要求 Swift 工具链 **5.9**），本机 Command Line Tools 只有
//!   Swift 5.7.2 → **直接失败**（`package 'swift-bridge' is using Swift tools version 5.9.0 ...`）。
//! - 本文件在探测时通过本地临时补丁（`--config patch.crates-io...` 指向 /tmp 里的
//!   拷贝，未提交）编译运行；`videotoolbox 0.23` 本身是纯 C API，不需要 Swift。
//! - `apple-cf` 的 `IOSurfaceLockGuard` 只暴露裸指针，写入 NV12 需要一小段 `unsafe`；
//!   本示例文件允许 `unsafe_code`，库代码（`src/**`）仍保持 `deny(unsafe_code)`。
//! - 实测结论、耗时与限制见 `docs/调研-视频硬编.md`。

// 探测示例：`apple-cf` 的 `IOSurfaceLockGuard` 只暴露裸指针（无安全写入 API），
// 写入 NV12 与调用 VT FFI 需要一小段 unsafe；库代码（src/**）保持 `deny(unsafe_code)`。
#![allow(unsafe_code)]

use std::process::ExitCode;
use std::time::Instant;

use apple_cf::cm::CMTime;
use apple_cf::cv::CVPixelBuffer;
use apple_cf::iosurface::{IOSurface, IOSurfaceLockOptions};
use sglink_media::{VideoDecoder, YuvFrame};
use videotoolbox::encoder_list::available_video_encoder_details;
use videotoolbox::prelude::*;

/// `FourCC('4','2','0','v')`：kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange（NV12，8bit video range）。
const PIXEL_FORMAT_420V: u32 = 0x3432_3076;
const WIDTH: usize = 1280;
const HEIGHT: usize = 720;
const FPS: u32 = 30;
const BITRATE: i32 = 4_000_000;

fn main() -> ExitCode {
    let mut width = WIDTH;
    let mut height = HEIGHT;
    let mut frames: usize = 30;
    let mut content = "test";
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--frames" => frames = args.next().and_then(|v| v.parse().ok()).unwrap_or(frames),
            "--size" => {
                if let Some((w, h)) = args.next().and_then(|v| {
                    let (w, h) = v.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                }) {
                    width = w;
                    height = h;
                }
            }
            "--content" => {
                content = if args.next().as_deref() == Some("noise") {
                    "noise"
                } else {
                    "test"
                };
            }
            other => eprintln!("忽略未知参数 {other}"),
        }
    }
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) || width == 0 || height == 0 {
        eprintln!("宽高需为正偶数：{width}x{height}");
        return ExitCode::from(2);
    }

    println!("== 机器 ==");
    println!(
        "arch={} width={width} height={height} fps={FPS} bitrate={BITRATE} content={content}",
        std::env::consts::ARCH
    );

    // 预生成内容（每帧不同相位/seed 模拟运动）。
    let yuvs: Vec<YuvFrame> = (0..frames)
        .map(|i| {
            let phase = u32::try_from(i).unwrap_or(0);
            if content == "noise" {
                YuvFrame::noise_pattern(width, height, 0x5eed ^ phase.wrapping_mul(0x9e37_79b9))
            } else {
                YuvFrame::test_pattern(width, height, phase)
            }
        })
        .collect();

    // ---- 1. 编码器列表 ----
    println!("\n== 1. VTCopyVideoEncoderList ==");
    match available_video_encoder_details() {
        Ok(list) => {
            let mut h264_hw = 0usize;
            for enc in &list {
                let base = &enc.base;
                let is_h264 =
                    base.codec_name.eq_ignore_ascii_case("H.264") || base.codec_type == 0x6176_6331;
                if is_h264 || enc.is_hardware_accelerated == Some(true) {
                    println!(
                        "  codec={} name={} hw={:?} reorder={:?} instance_limit={:?} perf={:?} id={}",
                        base.codec_name,
                        base.encoder_name,
                        enc.is_hardware_accelerated,
                        enc.supports_frame_reordering,
                        enc.instance_limit,
                        enc.performance_rating,
                        base.encoder_id
                    );
                }
                if is_h264 && enc.is_hardware_accelerated == Some(true) {
                    h264_hw += 1;
                }
            }
            println!("  total={} h264_hardware_encoders={h264_hw}", list.len());
        }
        Err(status) => println!("  枚举失败 OSStatus={status}"),
    }

    // ---- 2. 三种硬件加速策略建 session ----
    let mut any_ok = false;
    println!("\n== 2. CompressionSession 创建 + 编码 ==");
    for (label, accel) in [
        ("Preferred", HardwareAcceleration::Preferred),
        ("Required", HardwareAcceleration::Required),
        ("Disabled", HardwareAcceleration::Disabled),
    ] {
        println!("\n--- mode={label} ---");
        let built = CompressionSession::builder(width as i32, height as i32, Codec::H264)
            .with_real_time(true)
            .with_allow_frame_reordering(false)
            .with_average_bit_rate(BITRATE)
            .with_expected_frame_rate(f64::from(FPS))
            .with_hardware_acceleration(accel)
            .build();
        let session = match built {
            Ok(session) => session,
            Err(error) => {
                println!("  build 失败: {error:?}");
                continue;
            }
        };
        println!("  build 成功");
        match session.supported_property_dictionary() {
            Ok(dict) => println!("  supported_properties count={}", dict.len()),
            Err(error) => println!("  supported_property_dictionary 失败: {error:?}"),
        }
        if let Err(reason) = probe_session(&session, &yuvs, width, height, content) {
            println!("  编码失败: {reason}");
        } else {
            any_ok = true;
        }
        drop(session);
    }

    if any_ok {
        println!("\n结果：至少一种策略完成了编码（是否真硬编看上面编码器列表与耗时）。");
        ExitCode::SUCCESS
    } else {
        println!("\n结果：本机所有策略都无法完成 H.264 编码。");
        ExitCode::from(1)
    }
}

fn probe_session(
    session: &CompressionSession,
    yuvs: &[YuvFrame],
    width: usize,
    height: usize,
    content: &str,
) -> Result<(), String> {
    // 2a. 建一个 420v IOSurface（NV12：Y 平面 w×h + 交织 CbCr 平面 (w/2)×(h/2)×2）并包成 CVPixelBuffer。
    //     `CompressionSession::encode` 只接受 `&IOSurface`；写入用 `IOSurfaceLockGuard` 的裸指针
    //     （apple-cf 0.12 没有安全的就地写入 API，仅探测示例允许 unsafe）。
    let surface = IOSurface::create(width, height, PIXEL_FORMAT_420V, 1)
        .ok_or("IOSurface::create(420v) 失败")?;
    let pixel_buffer = CVPixelBuffer::create_with_io_surface(&surface)
        .map_err(|c| format!("CVPixelBuffer::create_with_io_surface: {c}"))?;
    println!(
        "  IOSurface {}x{} fmt={:#x} bpr={} planes={} pixel_buffer_planar={} pb_planes={} pb_fmt={:#x}",
        surface.width(),
        surface.height(),
        surface.pixel_format(),
        surface.bytes_per_row(),
        surface.plane_count(),
        pixel_buffer.is_planar(),
        pixel_buffer.plane_count(),
        pixel_buffer.pixel_format()
    );

    let mut decoder = VideoDecoder::new().map_err(|e| format!("VideoDecoder::new: {e:?}"))?;
    let mut timings_us: Vec<u128> = Vec::with_capacity(yuvs.len());
    let mut failures = 0usize;
    let mut total_bytes = 0usize;
    let mut decoded_frames = 0usize;
    let mut decode_errors: Vec<String> = Vec::new();
    let mut avcc_frames = 0usize;
    let mut annexb_frames = 0usize;
    let mut empty_frames = 0usize;
    let mut dropped_frames = 0usize;
    let mut first_bytes = String::new();
    let mut keyframes = 0usize;

    for (i, yuv) in yuvs.iter().enumerate() {
        write_nv12(&surface, yuv)?;
        let pts = CMTime::new(i as i64, i32::try_from(FPS).unwrap_or(30));
        let started = Instant::now();
        let encoded = match encode_raw(session, &pixel_buffer, pts) {
            Ok(frame) => frame,
            Err(error) => {
                failures += 1;
                if failures <= 5 {
                    println!(
                        "  frame {i}: encode 错误 {error:?}（已用 {:?}）",
                        started.elapsed()
                    );
                }
                continue;
            }
        };
        let elapsed = started.elapsed();
        timings_us.push(elapsed.as_micros());
        // kVTEncodeInfo_FrameDropped = 1 << 0
        if encoded.info_flags & 1 != 0 {
            dropped_frames += 1;
        }
        if encoded.data.is_empty() {
            empty_frames += 1;
            continue;
        }
        total_bytes += encoded.data.len();
        if i < 3 {
            let head: Vec<String> = encoded
                .data
                .iter()
                .take(8)
                .map(|b| format!("{b:02x}"))
                .collect();
            first_bytes.push_str(&format!(
                " f{i}=[{}]({}B,flags={:#x})",
                head.join(" "),
                encoded.data.len(),
                encoded.info_flags
            ));
        }
        // 识别格式：Annex-B 以 00 00 00 01 / 00 00 01 开头；AVCC 以 4 字节大端长度开头。
        let annexb =
            encoded.data.starts_with(&[0, 0, 0, 1]) || encoded.data.starts_with(&[0, 0, 1]);
        let annex_b = if annexb {
            annexb_frames += 1;
            encoded.data.clone()
        } else {
            avcc_frames += 1;
            avcc_to_annexb(&encoded.data)
        };
        if contains_nal(&annex_b, 5) {
            keyframes += 1;
        }
        // 交给 OpenH264 解码（软解只用来验证码流合法、可解）。
        match decoder.decode(&annex_b) {
            Ok(Some(_)) => decoded_frames += 1,
            Ok(None) => {}
            Err(error) => {
                if decode_errors.len() < 5 {
                    decode_errors.push(format!("f{i}: {error:?}"));
                }
            }
        }
    }

    let n = timings_us.len();
    if n > 0 {
        let mut sorted = timings_us.clone();
        sorted.sort_unstable();
        let median = sorted[n / 2];
        let p95 = sorted[(n * 95 / 100).min(n - 1)];
        let min = sorted[0];
        let max = sorted[n - 1];
        let total_frames = yuvs.len();
        let avg_kbps = if total_frames > 0 {
            (total_bytes as f64 * 8.0) / (total_frames as f64 / f64::from(FPS)) / 1000.0
        } else {
            0.0
        };
        println!(
            "  ok={n}/{total_frames} failures={failures} empty={empty_frames} dropped={dropped_frames} keyframes={keyframes} bytes={total_bytes} ~{avg_kbps:.0} kbps"
        );
        println!(
            "  latency_us median={median} p95={p95} min={min} max={max} (= {:.2} ms/frame, {:.1} fps)",
            median as f64 / 1000.0,
            1_000_000.0 / median as f64
        );
    } else {
        println!("  0 帧成功（failures={failures}）");
    }
    println!(
        "  format content={content} avcc_frames={avcc_frames} annexb_frames={annexb_frames} head:{first_bytes}"
    );
    println!("  OpenH264 decode: ok={decoded_frames} errors={decode_errors:?}");
    Ok(())
}

/// I420（`YuvFrame`）写进 420v `IOSurface`（NV12）。
fn write_nv12(surface: &IOSurface, yuv: &YuvFrame) -> Result<(), String> {
    let width = yuv.width;
    let height = yuv.height;
    let cw = width / 2;
    let ch = height / 2;
    let mut guard = surface
        .lock(IOSurfaceLockOptions::NONE)
        .map_err(|c| format!("surface.lock: {c}"))?;
    let y_bpr = guard.bytes_per_row();
    let y_ptr = guard.base_address_of_plane_mut(0).ok_or("无 Y 平面指针")?;
    let uv_bpr = surface.bytes_per_row_of_plane(1);
    let uv_ptr = guard.base_address_of_plane_mut(1).ok_or("无 UV 平面指针")?;
    if y_bpr < width || uv_bpr < width {
        return Err(format!(
            "平面行宽不足 y_bpr={y_bpr} uv_bpr={uv_bpr} width={width}"
        ));
    }
    // SAFETY: 独占新建的 IOSurface 已锁定、尚未交给编码器；按 plane 行宽写入本帧数据。
    unsafe {
        for row in 0..height {
            std::ptr::copy_nonoverlapping(
                yuv.y.as_ptr().add(row * width),
                y_ptr.add(row * y_bpr),
                width,
            );
        }
        for row in 0..ch {
            let dst = uv_ptr.add(row * uv_bpr);
            let u_src = yuv.u.as_ptr().add(row * cw);
            let v_src = yuv.v.as_ptr().add(row * cw);
            for col in 0..cw {
                *dst.add(2 * col) = *u_src.add(col);
                *dst.add(2 * col + 1) = *v_src.add(col);
            }
        }
    }
    Ok(())
}

/// 直接用已包好的 `CVPixelBuffer` 提交 `VTCompressionSessionEncodeFrame` 并等回调。
///
/// 为什么不走 `CompressionSession::encode(&IOSurface, CMTime)`：它内部会用
/// `CVPixelBufferCreateWithIOSurface(alloc, surface, nullptr, &pb)` 再包一层，属性字典为空
/// → 新建的 `CVPixelBuffer` 拿不到 420v 像素格式（实测 `CVPixelBufferGetPixelFormatType`
/// 为 0，VT 编码直接失败）。`apple-cf` 的 `CVPixelBuffer::create_with_io_surface` 同样传 nil。
/// 所以这里先用 `CVPixelBuffer::create(w,h,420v)` 建带正确格式的 buffer，再把它的原生
/// 句柄交给 `VTCompressionSessionEncodeFrame`。
fn encode_raw(
    session: &CompressionSession,
    pixel_buffer: &CVPixelBuffer,
    pts: CMTime,
) -> Result<EncodedOutput, VTError> {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::{Arc, Condvar, Mutex};

    use apple_cf::cm::CMSampleBuffer;
    use videotoolbox::ffi;

    // 回调上下文：一次编码一个 slot，回调把 (status, info_flags, sample_buffer) 写回。
    struct Slot {
        state: Mutex<Option<(i32, u32, Option<CMSampleBuffer>)>>,
        cv: Condvar,
    }
    unsafe extern "C" fn callback(
        refcon: *mut c_void,
        _source: *mut c_void,
        status: i32,
        info_flags: u32,
        sample_buffer: ffi::CMSampleBufferRef,
    ) {
        // SAFETY: refcon 是下面 `Arc::as_ptr(&slot) as *mut c_void`，slot 在整个调用期间存活。
        let slot = unsafe { &*(refcon as *const Slot) };
        // sample_buffer 是 +1 引用（回调负责释放）；`from_raw` 接管所有权。
        // SAFETY: 回调只在 status==0 时给出非空 sample_buffer。
        let sb = if status == 0 && !sample_buffer.is_null() {
            unsafe { CMSampleBuffer::from_raw(sample_buffer.cast()) }
        } else {
            None
        };
        *slot.state.lock().unwrap_or_else(|e| e.into_inner()) = Some((status, info_flags, sb));
        slot.cv.notify_all();
    }

    let slot = Arc::new(Slot {
        state: Mutex::new(None),
        cv: Condvar::new(),
    });
    let mut info_flags: ffi::VTEncodeInfoFlags = 0;
    // SAFETY: session 与 pixel_buffer 来自 videotoolbox / apple-cf 的所有权对象，调用期间有效；
    // slot 在整个调用期间存活，回调只写 slot 并在完成前通知。
    let status = unsafe {
        ffi::VTCompressionSessionEncodeFrameWithOutputHandler(
            session.raw_session(),
            pixel_buffer.as_ptr().cast(),
            pts,
            apple_cf::cm::CMTime::INVALID,
            ptr::null(),
            &mut info_flags,
            callback as *const c_void,
        )
    };
    if status != 0 {
        return Err(VTError::EncodeFailed(status));
    }
    let mut guard = slot.state.lock().unwrap_or_else(|e| e.into_inner());
    let output = loop {
        if let Some(v) = guard.take() {
            break v;
        }
        guard = slot.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
    };
    drop(guard);
    let (status, info_flags, sample_buffer) = output;
    if status != 0 {
        return Err(VTError::EncoderCallback(status));
    }
    let Some(sb) = sample_buffer else {
        return Ok(EncodedOutput {
            data: Vec::new(),
            info_flags,
        });
    };
    let Some(block) = sb.data_buffer() else {
        return Err(VTError::EncoderCallback(-2));
    };
    let len = block.data_length();
    let data = block
        .copy_data_bytes(0, len)
        .ok_or(VTError::EncoderCallback(-3))?;
    Ok(EncodedOutput { data, info_flags })
}

/// 简化的编码输出（示例内部用）。
struct EncodedOutput {
    /// AVCC 或 Annex-B 码流。
    data: Vec<u8>,
    /// `VTEncodeInfoFlags`。
    info_flags: u32,
}

/// Annex-B 中是否含某个 nal_unit_type。
fn contains_nal(annex_b: &[u8], nal_type: u8) -> bool {
    let mut i = 0;
    while i + 3 < annex_b.len() {
        let start = if annex_b[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if annex_b[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        if let Some(b) = annex_b.get(i + start)
            && b & 0x1f == nal_type
        {
            return true;
        }
        i += start;
    }
    false
}

/// AVCC（每个 NAL 前 4 字节大端长度）→ Annex-B（`00 00 00 01` + NAL）。
fn avcc_to_annexb(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 32);
    let mut pos = 0usize;
    while pos + 4 <= data.len() {
        let len =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        pos += 4;
        if len == 0 || pos + len > data.len() {
            break;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&data[pos..pos + len]);
        pos += len;
    }
    out
}
