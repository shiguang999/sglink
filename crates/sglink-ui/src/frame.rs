// SPDX-License-Identifier: AGPL-3.0-or-later
//! 镜像帧渲染：把 RGBA 缓冲转成 Slint 图像。
//!
//! P2 的 PC 端接收链路（Android 采集编码 → QUIC → PC 解码）最终都产出 RGBA 帧，
//! 这里提供统一的「RGBA → slint::Image」转换与帧率统计，便于离线验证与后续接入。

use std::time::Instant;

use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

/// RGBA 缓冲 → Slint 图像（Slint 的 RGB8 需要去掉 alpha）。
pub fn to_image(rgba: &[u8], width: u32, height: u32) -> Image {
    let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    let dst = pixels.make_mut_bytes();
    let count = (width as usize * height as usize).min(rgba.len() / 4);
    for index in 0..count {
        let src = index * 4;
        let dst_index = index * 3;
        if dst_index + 2 < dst.len() {
            dst[dst_index] = rgba[src];
            dst[dst_index + 1] = rgba[src + 1];
            dst[dst_index + 2] = rgba[src + 2];
        }
    }
    Image::from_rgb8(pixels)
}

/// 简单帧率统计（滑动窗口）。
pub struct FpsCounter {
    frames: u32,
    window_start: Instant,
}

impl Default for FpsCounter {
    fn default() -> Self {
        Self::new()
    }
}

impl FpsCounter {
    pub fn new() -> Self {
        Self {
            frames: 0,
            window_start: Instant::now(),
        }
    }

    /// 记录一帧，返回稳定的帧率（每秒更新一次，其余返回 None）。
    pub fn tick(&mut self) -> Option<f32> {
        self.frames += 1;
        let elapsed = self.window_start.elapsed().as_secs_f32();
        if elapsed >= 1.0 {
            let fps = self.frames as f32 / elapsed;
            self.frames = 0;
            self.window_start = Instant::now();
            Some(fps)
        } else {
            None
        }
    }
}

/// 把 RGBA 缓冲写成 PNG（用于会话缩略图；无第三方依赖的最小实现）。
pub fn write_png(
    path: &std::path::Path,
    rgba: &[u8],
    width: u32,
    height: u32,
) -> std::io::Result<()> {
    use std::io::Write;

    let w = width as usize;
    let h = height as usize;
    let mut raw = Vec::with_capacity(h * (w * 3 + 1));
    for row in 0..h {
        raw.push(0u8); // filter: none
        for col in 0..w {
            let index = (row * w + col) * 4;
            raw.push(rgba[index]);
            raw.push(rgba[index + 1]);
            raw.push(rgba[index + 2]);
        }
    }
    let mut idat = vec![0x78u8, 0x01];
    let mut offset = 0usize;
    while offset < raw.len() {
        let len = (raw.len() - offset).min(65_535);
        let last = offset + len == raw.len();
        idat.push(u8::from(last));
        idat.extend_from_slice(&(len as u16).to_le_bytes());
        idat.extend_from_slice(&(!(len as u16)).to_le_bytes());
        idat.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
    }
    idat.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let ihdr = [
        width.to_be_bytes().as_slice(),
        height.to_be_bytes().as_slice(),
        &[8, 2, 0, 0, 0],
    ]
    .concat();
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &idat);
    push_png_chunk(&mut out, b"IEND", &[]);

    let mut file = std::fs::File::create(path)?;
    file.write_all(&out)?;
    Ok(())
}

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xffff_ffff
}
