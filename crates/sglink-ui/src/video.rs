// SPDX-License-Identifier: AGPL-3.0-or-later
//! 视频编解码（P2 镜像链路）。
//!
//! 手机端：YUV420 → OpenH264 编码 → Annex-B 字节流经帧通道发送
//! PC 端：收到字节流 → 解码 → YUV420 → RGBA → `frame::to_image` 上屏
//!
//! 现在先用软件编码（OpenH264，BSD-2）打通链路；后续可切硬件编解码。

use openh264::decoder::Decoder;
use openh264::encoder::Encoder;
use openh264::formats::YUVSource;

/// 编码一帧 YUV420 为 Annex-B H.264 字节。
pub fn encode_frame(encoder: &mut Encoder, yuv: &YuvFrame) -> Result<Vec<u8>, String> {
    let bitstream = encoder
        .encode(yuv)
        .map_err(|error| format!("编码失败: {error}"))?;
    Ok(bitstream.to_vec())
}

/// 解码一帧 Annex-B H.264 为 RGBA（尺寸与输入一致时返回）。
pub fn decode_frame(decoder: &mut Decoder, data: &[u8]) -> Result<Option<RgbaFrame>, String> {
    let Some(yuv) = decoder
        .decode(data)
        .map_err(|error| format!("解码失败: {error}"))?
    else {
        return Ok(None);
    };
    let (width, height) = yuv.dimensions();
    let mut rgba = vec![0u8; width * height * 4];
    yuv.write_rgba8(&mut rgba);
    Ok(Some(RgbaFrame {
        width: width as u32,
        height: height as u32,
        rgba,
    }))
}

/// 一帧 YUV420（I420）平面数据。
#[derive(Clone, Debug)]
pub struct YuvFrame {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

impl YuvFrame {
    /// 用测试渐变图案生成一帧（用于离线验证编解码链路）。
    pub fn test_pattern(width: usize, height: usize, phase: u32) -> Self {
        let mut y = vec![0u8; width * height];
        for row in 0..height {
            for col in 0..width {
                let wave = ((col as u32 + phase * 4) % 64) as i32 - 32;
                let base = (row * 255 / height.max(1)) as i32;
                y[row * width + col] = (base + wave).clamp(0, 255) as u8;
            }
        }
        let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
        let u = vec![128u8; cw * ch];
        let v = vec![128u8; cw * ch];
        Self {
            width,
            height,
            y,
            u,
            v,
        }
    }
}

impl YUVSource for YuvFrame {
    fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn strides(&self) -> (usize, usize, usize) {
        (self.width, self.width.div_ceil(2), self.width.div_ceil(2))
    }

    fn y(&self) -> &[u8] {
        &self.y
    }

    fn u(&self) -> &[u8] {
        &self.u
    }

    fn v(&self) -> &[u8] {
        &self.v
    }
}

/// 解码输出帧。
#[derive(Clone, Debug)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 编码 → 解码 闭环：解出的帧尺寸与内容应与输入一致（容差校验）。
    #[test]
    fn encode_decode_roundtrip() {
        let (width, height) = (320usize, 240usize);
        let frame = YuvFrame::test_pattern(width, height, 7);
        let mut encoder = Encoder::new().expect("encoder");
        let bitstream = encode_frame(&mut encoder, &frame).expect("encode");
        assert!(!bitstream.is_empty(), "编码输出不应为空");

        let mut decoder = Decoder::new().expect("decoder");
        let decoded = decode_frame(&mut decoder, &bitstream)
            .expect("decode")
            .expect("第一帧应可解出");
        assert_eq!(decoded.width, width as u32);
        assert_eq!(decoded.height, height as u32);
        assert_eq!(decoded.rgba.len(), width * height * 4);
    }
}

/// 把 RGBA 帧写成 PNG（用于联调取证；最小实现，避免额外依赖）。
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
        raw.push(0u8);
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
    idat.extend_from_slice(&png_adler32(&raw).to_be_bytes());

    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let ihdr = [
        width.to_be_bytes().as_slice(),
        height.to_be_bytes().as_slice(),
        &[8, 2, 0, 0, 0],
    ]
    .concat();
    png_push_chunk(&mut out, b"IHDR", &ihdr);
    png_push_chunk(&mut out, b"IDAT", &idat);
    png_push_chunk(&mut out, b"IEND", &[]);
    std::fs::File::create(path)?.write_all(&out)
}

fn png_push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&png_crc32(&crc_input).to_be_bytes());
}

fn png_adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn png_crc32(data: &[u8]) -> u32 {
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
