// SPDX-License-Identifier: AGPL-3.0-or-later
//! Android **被控端（Host）** 探针模块。
//!
//! - 本文件顶层：**纯函数**（`json_field` / `summarize_capture_state`），把 `host_capture.json` 转成 UI 摘要。
//!   无 Android 依赖，宿主测试（`cargo test -p sglink-android`）与 Android 构建共同编译、共用同一实现。
//! - `jni` 子模块（文件 `android_host_jni.rs`，`#[cfg(target_os = "android")]`，用 `include!` 内联）：
//!   JNI 探针本身（HostProbe DEX 加载 / 授权 Intent Parcel 往返 / HostAgent 拉起与结果读取）。
//!   jni 0.22 依赖只在 Android 目标启用，因此与纯函数分开放；原 WP10d 的模块注释随 JNI 部分移到该文件。
//! - WP10e（task-53）：`start_host_capture` 拉起透明 `AgentActivity` → `VirtualDisplay`+`ImageReader` 抓一帧。
//! - WP10g（task-58）：`start_host_sequence(app, frames, interval_ms, save_all)` 抓 N 帧并统计 fps；
//!   `start_host_encoder_probe(app, duration_ms)` 走 `encoder=avc`（MediaCodec H.264 探针）。

/// 从平铺 JSON 对象里取字符串字段（状态文件只有 `"k":"v"` / `"k":123`，不做嵌套解析，也不引 serde）。
fn json_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle)? + needle.len();
    let rest = &json[start..];
    if let Some(stripped) = rest.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = stripped.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(n) = chars.next() {
                        out.push(n);
                    }
                }
                '"' => return Some(out),
                other => out.push(other),
            }
        }
        None
    } else {
        // WP10g：累加/浮点字段（fps=11.79、avg_rgb=39.1、span_ms=763.0）带 `.`，一起当数字读。
        // 数组（如 `"duplicate_frames":[1,2]`）原样取到匹配的 `]`；字符串已在上面分支处理。
        let end = if rest.starts_with('[') {
            rest.find(']').map(|i| i + 1).unwrap_or(rest.len())
        } else {
            rest.find(|c: char| !(c.is_ascii_digit() || c == '-' || c == '.'))
                .unwrap_or(rest.len())
        };
        Some(rest[..end].to_string())
    }
}

/// 把 `host_capture.json` 转成给 UI 的一行摘要（宿主测试可测，纯函数）。
///
/// - `{"status":"ok","width":W,"height":H,"png_bytes":N,"non_black":K,...}` →
///   `抓帧成功：W×H · PNG N 字节 · 非黑像素 K（x.x%）`
/// - 其它状态（starting/authorized/capturing/failed）→ `HostAgent 状态=<s>：<detail>`
///
/// `frame_present`：`host_frame.png` 是否存在且长度等于 `png_bytes`（文件名/大小一致性检查）。
pub fn summarize_capture_state(json: &str, frame_present: bool) -> String {
    let json = json.trim();
    let status = json_field(json, "status").unwrap_or_default();
    if status != "ok" {
        let detail = json_field(json, "detail").unwrap_or_default();
        if status.is_empty() {
            return format!("状态文件格式异常：{json}");
        }
        return if detail.is_empty() {
            format!("HostAgent 状态={status}")
        } else {
            format!("HostAgent 状态={status}：{detail}")
        };
    }
    let num = |k: &str| -> i64 {
        json_field(json, k)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
    };
    let (w, h, bytes, non_black) = (
        num("width"),
        num("height"),
        num("png_bytes"),
        num("non_black"),
    );
    let pct = if w > 0 && h > 0 {
        100.0 * non_black as f64 / (w as f64 * h as f64)
    } else {
        0.0
    };
    let frame_note = if frame_present {
        " · host_frame.png 已落盘"
    } else {
        " · host_frame.png 缺失或大小不符"
    };
    // WP10g：多帧 / MediaCodec 探针的摘要。
    let mode = json_field(json, "mode").unwrap_or_default();
    if mode == "avc" {
        let f = |k: &str| -> f64 {
            json_field(json, k)
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        let codec = json_field(json, "codec").unwrap_or_else(|| "?".into());
        // WP10h（task-59）：码流落盘摘要「码流 X KB / N NAL / N 帧 / SPS+PPS」。
        let encoded_bytes = num("encoded_bytes");
        let stream_note = if encoded_bytes > 0 {
            format!(
                " · 码流 {:.1} KB / {} NAL / {} 帧 / {}",
                encoded_bytes as f64 / 1024.0,
                num("nal_count"),
                num("encoded_frames"),
                if num("has_sps_pps") == 1 {
                    "SPS+PPS"
                } else {
                    "缺 SPS/PPS"
                }
            )
        } else {
            String::new()
        };
        return format!(
            "MediaCodec H.264 探针：{frames:.0} 帧 · {fps:.2} fps · {kbps:.0} kbps · {bytes} 字节 · 关键帧 {keys} · {w}×{h} @ {br} bps · {name}{stream_note}",
            frames = f("encoded_frames"),
            fps = f("frames_per_sec"),
            kbps = f("kbps"),
            bytes = num("total_bytes"),
            keys = num("key_frames"),
            br = num("target_bitrate"),
            name = codec.split(" hw=").next().unwrap_or(&codec)
        );
    }
    if num("frames") > 1 || json_field(json, "fps").is_some() {
        let fps = json_field(json, "fps").unwrap_or_default();
        let fps_moving = json_field(json, "fps_moving").unwrap_or_default();
        let span_ms = json_field(json, "span_ms").unwrap_or_default();
        let dup = json_field(json, "duplicate_frames").unwrap_or_default();
        let dup = dup.trim_start_matches('[').trim_end_matches(']');
        let burst = num("burst_frames");
        let req = num("requested_frames");
        let partial = if req > 0 && num("frames") < req {
            "（未收齐）"
        } else {
            ""
        };
        let burst_note = if burst > 0 {
            format!(" · 突发 {burst}")
        } else {
            String::new()
        };
        return format!(
            "多帧抓取成功：{w}×{h} · {frames}/{req} 帧{partial} · {fps} fps（画面变化 {fps_moving} fps · {span_ms} ms） · 首帧 PNG {bytes} 字节 · 非黑 {pct:.1}% · 重复帧 [{dup}]{burst_note}{frame_note}",
            frames = num("frames")
        );
    }
    format!("抓帧成功：{w}×{h} · PNG {bytes} 字节 · 非黑像素 {non_black}（{pct:.1}%）{frame_note}")
}

/// JNI 探针子模块（仅 Android 目标编译）。源码 `android_host_jni.rs` 以 `include!` 内联进本模块，
/// 使其能直接 `use super::{json_field, summarize_capture_state}`。
#[cfg(target_os = "android")]
#[allow(unsafe_code)] // JNI 调用与 `as_cast_raw` 必须 unsafe，已集中在 android_host_jni.rs（WP10d 起既有做法）。
pub mod jni {
    include!("android_host_jni.rs");
}
