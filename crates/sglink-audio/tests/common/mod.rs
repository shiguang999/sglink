// SPDX-License-Identifier: AGPL-3.0-or-later
//! 集成测试共用夹具：离线合成 PCM、相关性 / SNR / 对齐估计、逐帧编解码辅助。
#![allow(dead_code)]

use sglink_audio::{AudioConfig, OpusDecoder, OpusEncoder};

/// 测试采样率（与 `AudioConfig` 一致）。
pub const SAMPLE_RATE: f32 = 48_000.0;

/// 允许的最大编码延迟（每声道样本数）。Opus 的 lookahead 约 6.5 ms ≈ 312 样本；
/// 取 8 ms 留余量，同时避开 440 Hz 周期（109 样本）的整数倍造成的相关峰歧义。
pub const MAX_LAG: usize = 384;

/// 生成一段连续相位的多音正弦（单声道，`i16`）。
///
/// `components` 是 `(频率 Hz, 幅度 0.0..1.0)`；`start` 是起始样本序号（用于跨帧保持相位）。
pub fn tone_mono(components: &[(f32, f32)], samples: usize, start: usize) -> Vec<i16> {
    (0..samples)
        .map(|i| {
            let t = (start + i) as f32 / SAMPLE_RATE;
            let s: f32 = components
                .iter()
                .map(|(freq, amp)| amp * (std::f32::consts::TAU * freq * t).sin())
                .sum();
            (s.clamp(-1.0, 1.0) * 32_767.0) as i16
        })
        .collect()
}

/// 把多个声道（等长单声道样本）交错成 `PcmFrame` 所需的 PCM。
pub fn interleave(channels: &[Vec<i16>]) -> Vec<i16> {
    assert!(!channels.is_empty(), "need at least one channel");
    let len = channels[0].len();
    assert!(
        channels.iter().all(|c| c.len() == len),
        "all channels must have the same length"
    );
    let mut out = Vec::with_capacity(len * channels.len());
    for i in 0..len {
        for ch in channels {
            out.push(ch[i]);
        }
    }
    out
}

/// 取交错 PCM 的第 `ch` 个声道。
pub fn channel(samples: &[i16], channels: usize, ch: usize) -> Vec<i16> {
    assert!(ch < channels);
    samples.iter().skip(ch).step_by(channels).copied().collect()
}

/// 均方根幅度。
pub fn rms(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
}

/// Pearson 相关系数（`-1..=1`；任一序列无方差时返回 0）。
pub fn pearson(a: &[i16], b: &[i16]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for i in 0..n {
        let (x, y) = (a[i] as f64, b[i] as f64);
        sa += x;
        sb += y;
        saa += x * x;
        sbb += y * y;
        sab += x * y;
    }
    let n = n as f64;
    let var_a = saa - sa * sa / n;
    let var_b = sbb - sb * sb / n;
    if var_a <= 0.0 || var_b <= 0.0 {
        return 0.0;
    }
    (sab - sa * sb / n) / (var_a.sqrt() * var_b.sqrt())
}

/// 在 `0..=max_lag` 内搜索使 `original[..n-lag]` 与 `decoded[lag..]` 相关性最大的延迟。
///
/// Opus 编解码器有固定 lookahead，解码输出相对输入整体后移约 312 样本（6.5 ms）。
/// 返回 `(lag, correlation)`。
pub fn best_lag(original: &[i16], decoded: &[i16], max_lag: usize) -> (usize, f64) {
    let mut best = (0usize, f64::NEG_INFINITY);
    for lag in 0..=max_lag {
        if lag >= decoded.len() || lag >= original.len() {
            break;
        }
        let corr = pearson(&original[..original.len() - lag], &decoded[lag..]);
        if corr > best.1 {
            best = (lag, corr);
        }
    }
    best
}

/// 对齐后的 SNR（dB）：`original[i]` 对 `decoded[i + lag]`。
pub fn snr_db(original: &[i16], decoded: &[i16], lag: usize) -> f64 {
    assert!(lag < original.len().min(decoded.len()), "lag out of range");
    let n = original.len().min(decoded.len()) - lag;
    let signal: f64 = original[..n].iter().map(|&x| (x as f64).powi(2)).sum();
    let noise: f64 = (0..n)
        .map(|i| (original[i] as f64 - decoded[i + lag] as f64).powi(2))
        .sum();
    if noise == 0.0 {
        return f64::INFINITY;
    }
    10.0 * (signal / noise).log10()
}

/// 确定性伪随机宽带噪声（xorshift32），幅度约 ±0.5 满量程。
///
/// 用于码率 / 质量测试：与纯正弦不同，低码率会明显丢失高频细节，SNR 随码率单调上升。
pub fn noise_mono(samples: usize, seed: u32) -> Vec<i16> {
    let mut x = seed;
    (0..samples)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            // 取高 24 bit 映射到约 ±0.5 满量程的 i16。
            (((x >> 8) as i32 - 0x80_0000) / 2) as i16
        })
        .collect()
}

/// 把整段交错 PCM 按帧切开并逐帧编码，返回每帧一个 Opus 包。
pub fn encode_frames(encoder: &mut OpusEncoder, config: AudioConfig, pcm: &[i16]) -> Vec<Vec<u8>> {
    let frame_len = config.samples_per_frame_interleaved();
    assert_eq!(
        pcm.len() % frame_len,
        0,
        "PCM length must be a whole number of frames"
    );
    pcm.chunks_exact(frame_len)
        .map(|frame| encoder.encode(frame).expect("encode frame"))
        .collect()
}

/// 逐包解码并拼成连续交错 PCM。
pub fn decode_frames(
    decoder: &mut OpusDecoder,
    config: AudioConfig,
    packets: &[Vec<u8>],
) -> Vec<i16> {
    let mut out = Vec::with_capacity(packets.len() * config.samples_per_frame_interleaved());
    for packet in packets {
        let frame = decoder
            .decode(Some(packet), config.samples_per_frame())
            .expect("decode packet");
        assert_eq!(
            frame.len(),
            config.samples_per_frame_interleaved(),
            "each 20 ms packet must decode to exactly one frame"
        );
        out.extend(frame);
    }
    out
}
