// SPDX-License-Identifier: AGPL-3.0-or-later
//! 解码 `.h264`（Annex-B）文件并用 `sglink-media` 的 `VideoDecoder`（OpenH264 软解）验证可解性。
//!
//! 用途：把 Android 被控端 MediaCodec 编码输出（`files/host_encoded.h264`，Annex-B）取回宿主后，
//! 在宿主上离线解码，确认「采集 → 编码 → 可解码」闭环：
//!
//! ```bash
//! adb exec-out run-as com.sglink.android cat files/host_encoded.h264 > /tmp/android-host-encoded.h264
//! cargo run -p sglink-media --release --example decode_h264_file -- --file /tmp/android-host-encoded.h264
//! ```
//!
//! 解析：按 `00 00 01` / `00 00 00 01` 起始码切 NAL，统计类型（SPS=7 / PPS=8 / IDR=5 / 非 IDR
//! 切片=1 …）；非 VCL 的 SPS/PPS 先喂给解码器，再逐 VCL NAL 解码（OpenH264 内部会攒成访问单元）。
//! 首帧统计：尺寸、Y 平面非黑比例（limited range 黑=16，阈值取 Y>24 跳过抖动）、平均 Y、checksum。
//!
//! 参数：`--file <path>`（默认 `/tmp/android-host-encoded.h264`）、`--max-frames N`、
//! `--dump-pgm <path>`（把首帧 Y 平面写成 P5 PGM，便于肉眼确认不是黑帧）。
//!
//! 退出码：0=至少解出一帧；1=文件/参数错误或 0 帧（打印 OpenH264 报错与原因判断）。

use std::fs;
use std::process::ExitCode;

use sglink_media::{VideoDecoder, YuvFrame};

/// limited range 黑电平 16；+8 余量避开编码量化抖动。
const NON_BLACK_Y: u8 = 24;
/// 默认取回路径（与 `adb exec-out … > /tmp/android-host-encoded.h264` 一致）。
const DEFAULT_FILE: &str = "/tmp/android-host-encoded.h264";

fn main() -> ExitCode {
    let mut file = DEFAULT_FILE.to_string();
    let mut max_frames = usize::MAX;
    let mut dump_pgm: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--file" => {
                if let Some(v) = args.next() {
                    file = v;
                }
            }
            "--max-frames" => {
                if let Some(v) = args.next().and_then(|v| v.parse().ok()) {
                    max_frames = v;
                }
            }
            "--dump-pgm" => dump_pgm = args.next(),
            "--help" | "-h" => {
                println!(
                    "用法: decode_h264_file [--file <path>] [--max-frames N] [--dump-pgm <path>]"
                );
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("未知参数: {other}");
                return ExitCode::FAILURE;
            }
        }
    }

    let data = match fs::read(&file) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("读取失败 {file}: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("文件: {file}");
    println!("字节数: {}", data.len());

    let nals = split_nals(&data);
    if nals.is_empty() {
        eprintln!("没有找到 Annex-B 起始码（00 00 01）：不是 Annex-B 码流？");
        return ExitCode::FAILURE;
    }
    let mut type_counts = [0usize; 32];
    let mut first_vcl_index = None;
    let mut sps_before_vcl = false;
    let mut pps_before_vcl = false;
    let mut first_sps_offset = None;
    for (i, nal) in nals.iter().enumerate() {
        let nal_type = nal.nal_type;
        type_counts[nal_type as usize] += 1;
        if first_vcl_index.is_none() && is_vcl(nal_type) {
            first_vcl_index = Some(i);
        }
        if first_vcl_index.is_none() {
            if nal_type == 7 {
                sps_before_vcl = true;
                first_sps_offset.get_or_insert(nal.start);
            }
            if nal_type == 8 {
                pps_before_vcl = true;
            }
        }
    }
    println!(
        "NAL 数: {}（SPS {} / PPS {} / IDR {} / 非IDR切片 {} / SEI {} / AUD {}）",
        nals.len(),
        type_counts[7],
        type_counts[8],
        type_counts[5],
        type_counts[1],
        type_counts[6],
        type_counts[9]
    );
    println!(
        "参数集: SPS={} PPS={} · 首个 VCL 前{}有 SPS/PPS{}",
        if type_counts[7] > 0 { "有" } else { "缺" },
        if type_counts[8] > 0 { "有" } else { "缺" },
        if sps_before_vcl && pps_before_vcl {
            "已"
        } else {
            "没"
        },
        first_sps_offset.map_or(String::new(), |o| format!("（首个 SPS 偏移 {o} B）"))
    );
    if let Some(idx) = first_vcl_index {
        println!("首个 VCL NAL: #{idx}（0 起）");
    }

    let mut decoder = match VideoDecoder::new() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("创建 OpenH264 解码器失败: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut frames: Vec<YuvFrame> = Vec::new();
    let mut decode_errors: Vec<String> = Vec::new();
    let mut pending_params: Vec<u8> = Vec::new();
    for nal in &nals {
        let bytes = &data[nal.start..nal.end];
        if !is_vcl(nal.nal_type) {
            // SPS/PPS/SEI/AUD 先攒起来，跟下一个 VCL 一起喂（也可逐个喂，OpenH264 两者都接受）。
            pending_params.extend_from_slice(bytes);
            continue;
        }
        if !pending_params.is_empty() {
            if let Err(e) = decoder.decode(&pending_params) {
                decode_errors.push(format!("参数集段: {e}"));
            }
            pending_params.clear();
        }
        match decoder.decode(bytes) {
            Ok(Some(frame)) => {
                frames.push(frame);
                if frames.len() >= max_frames {
                    break;
                }
            }
            Ok(None) => {}
            Err(e) => {
                if decode_errors.len() < 5 {
                    decode_errors.push(format!("NAL #{} type={}: {e}", nal.index, nal.nal_type));
                } else if decode_errors.len() == 5 {
                    decode_errors.push("…（后续错误省略）".into());
                }
            }
        }
    }
    let flushed = decoder.flush().unwrap_or_default();
    if !flushed.is_empty() {
        println!("flush 补出 {} 帧", flushed.len());
        for frame in flushed {
            if frames.len() < max_frames {
                frames.push(frame);
            }
        }
    }

    println!("解码帧数: {}", frames.len());
    if let Some(first) = frames.first() {
        let (w, h) = first.dimensions();
        let (non_black, avg_y, checksum) = y_stats(first);
        let pct = 100.0 * non_black as f64 / (w as f64 * h as f64);
        println!(
            "尺寸: {w}×{h} · 首帧非黑 {non_black} px（{pct:.2}%，Y>{NON_BLACK_Y}）· 平均 Y={avg_y:.1} · Y checksum={checksum}"
        );
        if let Some(path) = &dump_pgm {
            match write_pgm(path, first) {
                Ok(()) => println!("首帧 Y 平面已写: {path}"),
                Err(e) => eprintln!("写 PGM 失败 {path}: {e}"),
            }
        }
    }
    if let Some(last) = frames.last() {
        let (n, avg_y, _) = y_stats(last);
        let (w, h) = last.dimensions();
        println!(
            "末帧: {w}×{h} · 非黑 {:.2}% · 平均 Y={avg_y:.1} · 总亮度采样 {n}",
            100.0 * n as f64 / (w as f64 * h as f64)
        );
    }
    if !decode_errors.is_empty() {
        println!("OpenH264 报错 {} 条：", decode_errors.len());
        for e in &decode_errors {
            println!("  - {e}");
        }
    }

    if frames.is_empty() {
        eprintln!("解码 0 帧：码流不可解（见上方 OpenH264 报错）");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

struct Nal {
    index: usize,
    start: usize,
    end: usize,
    nal_type: u8,
}

const fn is_vcl(nal_type: u8) -> bool {
    // 1 = 非 IDR 切片，5 = IDR 切片（2/3/4 为数据分区，探针流不会出现）。
    matches!(nal_type, 1..=5)
}

/// 按 3 字节起始码切 NAL（4 字节起始码 `00 00 00 01` 的前导 0 视为上一 NAL 的 trailing zero）。
fn split_nals(data: &[u8]) -> Vec<Nal> {
    let mut starts: Vec<usize> = Vec::new();
    let mut i = 0usize;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::with_capacity(starts.len());
    for (k, &start_code) in starts.iter().enumerate() {
        let payload = start_code + 3;
        if payload >= data.len() {
            continue;
        }
        let end = starts.get(k + 1).copied().unwrap_or(data.len());
        if end <= payload {
            continue;
        }
        nals.push(Nal {
            index: k,
            start: start_code,
            end,
            nal_type: data[payload] & 0x1F,
        });
    }
    nals
}

/// Y 平面统计：(非黑像素数, 平均 Y, 稀疏加权 checksum)。
fn y_stats(frame: &YuvFrame) -> (usize, f64, i64) {
    let mut non_black = 0usize;
    let mut sum = 0u64;
    let mut checksum = 0i64;
    let stride = 7usize; // 稀疏采样，避免 1280×622 全集循环太慢（探针够用）
    for (i, &y) in frame.y.iter().enumerate() {
        if y > NON_BLACK_Y {
            non_black += 1;
        }
        sum += u64::from(y);
        if i % stride == 0 {
            checksum = checksum.wrapping_mul(31).wrapping_add(i64::from(y));
        }
    }
    let avg = if frame.y.is_empty() {
        0.0
    } else {
        sum as f64 / frame.y.len() as f64
    };
    (non_black, avg, checksum)
}

/// 首帧 Y 平面写成 P5 PGM（灰度，肉眼确认不是全黑；宽高见文件头）。
fn write_pgm(path: &str, frame: &YuvFrame) -> std::io::Result<()> {
    let mut out = Vec::with_capacity(frame.y.len() + 32);
    out.extend_from_slice(format!("P5\n{} {}\n255\n", frame.width, frame.height).as_bytes());
    out.extend_from_slice(&frame.y);
    fs::write(path, out)
}
