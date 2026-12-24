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

/// BT.601 limited-range I420 → 紧凑 RGBA（alpha = 255）。
///
/// 与 `sglink-media::capture` 的 RGBA → I420（BT.601 limited range）互逆：
/// `Y ∈ [16, 235]`、`U/V ∈ [16, 240]`；用整数近似并在 `0..=255` 截断。
/// 这是控制端把 `DecodedFrame.yuv` 渲染到 `MirrorWindow` 的最后一环。
pub fn yuv420_to_rgba(yuv: &sglink_media::YuvFrame) -> Vec<u8> {
    let width = u32::try_from(yuv.width).unwrap_or(u32::MAX);
    let height = u32::try_from(yuv.height).unwrap_or(u32::MAX);
    i420_to_rgba(&yuv.y, &yuv.u, &yuv.v, width, height)
}

/// 裸 I420 平面 → 紧凑 RGBA（宽高为像素尺寸；平面过短时按黑/中性色补齐，不 panic）。
pub fn i420_to_rgba(y: &[u8], u: &[u8], v: &[u8], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut rgba = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
    let chroma_width = w.div_ceil(2);
    for row in 0..h {
        let y_row = row * w;
        let uv_row = (row / 2) * chroma_width;
        for col in 0..w {
            let yy = i32::from(y.get(y_row + col).copied().unwrap_or(16));
            let uu = i32::from(u.get(uv_row + col / 2).copied().unwrap_or(128));
            let vv = i32::from(v.get(uv_row + col / 2).copied().unwrap_or(128));
            let c = yy - 16;
            let d = uu - 128;
            let e = vv - 128;
            let r = clamp_u8((298 * c + 409 * e + 128) >> 8);
            let g = clamp_u8((298 * c - 100 * d - 208 * e + 128) >> 8);
            let b = clamp_u8((298 * c + 516 * d + 128) >> 8);
            let index = (row * w + col) * 4;
            if let Some(pixel) = rgba.get_mut(index..index + 4) {
                pixel[0] = r;
                pixel[1] = g;
                pixel[2] = b;
                pixel[3] = 255;
            }
        }
    }
    rgba
}

fn clamp_u8(value: i32) -> u8 {
    value.clamp(0, 255) as u8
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

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(width: usize, height: usize, y: u8, u: u8, v: u8) -> Vec<u8> {
        let chroma = width.div_ceil(2) * height.div_ceil(2);
        i420_to_rgba(
            &vec![y; width * height],
            &vec![u; chroma],
            &vec![v; chroma],
            width as u32,
            height as u32,
        )
    }

    #[test]
    fn i420_to_rgba_has_expected_size_and_opaque_alpha() {
        let rgba = solid_rgba(4, 2, 128, 128, 128);
        assert_eq!(rgba.len(), 4 * 2 * 4);
        assert!(rgba.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255));
        // 中性灰：Y=128 → 约 130，U/V=128 → 无色偏。
        for pixel in rgba.as_chunks::<4>().0 {
            assert!(pixel[0].abs_diff(pixel[1]) <= 1, "{pixel:?}");
            assert!(pixel[1].abs_diff(pixel[2]) <= 1, "{pixel:?}");
        }
    }

    #[test]
    fn i420_to_rgba_maps_black_and_white_exactly() {
        for pixel in solid_rgba(2, 2, 16, 128, 128).as_chunks::<4>().0 {
            assert_eq!(pixel, &[0, 0, 0, 255]);
        }
        for pixel in solid_rgba(2, 2, 235, 128, 128).as_chunks::<4>().0 {
            assert_eq!(pixel, &[255, 255, 255, 255]);
        }
    }

    #[test]
    fn i420_to_rgba_reconstructs_bt601_primaries() {
        // 红：BT.601 limited Y=82 / U=90 / V=240（sglink-media 的 RGBA→I420 取值）。
        let red = solid_rgba(2, 2, 82, 90, 240);
        let pixel = &red[..4];
        assert_eq!(pixel[0], 255, "{pixel:?}");
        assert!(pixel[1] <= 2, "{pixel:?}");
        assert_eq!(pixel[2], 0, "{pixel:?}");

        // 绿：Y=144 / U=54 / V=34；蓝：Y=41 / U=240 / V=110。
        let green = solid_rgba(2, 2, 144, 54, 34);
        let pixel = &green[..4];
        assert!(pixel[0] <= 2, "{pixel:?}");
        assert!(pixel[1] >= 250, "{pixel:?}");
        assert!(pixel[2] <= 2, "{pixel:?}");

        let blue = solid_rgba(2, 2, 41, 240, 110);
        let pixel = &blue[..4];
        assert!(pixel[0] <= 2, "{pixel:?}");
        assert!(pixel[1] <= 2, "{pixel:?}");
        assert!(pixel[2] >= 250, "{pixel:?}");
    }

    #[test]
    fn yuv420_to_rgba_accepts_a_valid_yuv_frame() {
        let frame = sglink_media::YuvFrame::new(2, 2, vec![16, 16, 16, 16], vec![128], vec![128])
            .expect("valid I420");
        let rgba = yuv420_to_rgba(&frame);
        assert_eq!(
            rgba,
            vec![0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]
        );
    }
}
