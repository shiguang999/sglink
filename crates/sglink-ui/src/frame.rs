// SPDX-License-Identifier: AGPL-3.0-or-later
//! 镜像帧渲染：把 RGBA 缓冲转成 Slint 图像。
//!
//! P2 的 PC 端接收链路（Android 采集编码 → QUIC → PC 解码）最终都产出 RGBA 帧，
//! 这里提供统一的「RGBA → slint::Image」转换与帧率统计，便于离线验证与后续接入。

use std::time::Instant;

use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

/// 用测试图案填充 RGBA 缓冲（渐变 + 网格 + 时间条），用于验证渲染链路。
pub fn test_pattern(width: u32, height: u32, tick: u32) -> Vec<u8> {
    let mut buffer = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let index = ((y * width + x) * 4) as usize;
            // 渐变底色
            let r = ((x * 255) / width.max(1)) as u8;
            let g = ((y * 255) / height.max(1)) as u8;
            let b = 90u8;
            // 网格线
            let grid = x % 64 < 2 || y % 64 < 2;
            // 移动色块（指示帧在刷新）
            let block = ((x + tick * 8) % width) < 40 && (height / 2..height / 2 + 40).contains(&y);
            let (r, g, b) = if grid {
                (255, 255, 255)
            } else if block {
                (255, 200, 40)
            } else {
                (r, g, b)
            };
            buffer[index] = r;
            buffer[index + 1] = g;
            buffer[index + 2] = b;
            buffer[index + 3] = 255;
        }
    }
    buffer
}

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
