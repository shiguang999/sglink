// SPDX-License-Identifier: AGPL-3.0-or-later
//! 线性重采样：把设备采样率（如 44.1 kHz / 96 kHz）流式转换到 48 kHz，或反向用于播放。
//!
//! 这是**线性插值**（质量一般、延迟极低、无需额外依赖），用于把任意采样率的设备
//! 采集/播放接到 Opus 固定的 48 kHz。要求高保真音乐时后续可换带限/多相重采样器；
//! 本模块只保证：长度按比例、相位连续、无爆音、可流式分块调用。
//!
//! - [`LinearResampler`]：有状态，适合 cpal 回调里逐块 feed（保留跨块的历史样本）。
//! - [`resample_linear`]：一次性便捷函数（内部 process + finish）。
//!
//! 声道数只支持 1 / 2；样本为交错 `i16`。`from_rate == to_rate` 时是恒等变换。
//!
//! # 示例
//!
//! ```
//! use sglink_audio::resample_linear;
//!
//! let input: Vec<i16> = (0..441).map(|i| ((i as f32 / 44_100.0 * 440.0 * std::f32::consts::TAU).sin() * 10_000.0) as i16).collect();
//! let output = resample_linear(&input, 1, 44_100, 48_000).unwrap();
//! assert_eq!(output.len(), 480, "10 ms @ 44.1 kHz -> 10 ms @ 48 kHz");
//! ```

use crate::error::AudioError;

/// 流式线性重采样器（交错 `i16`、1 或 2 声道）。
///
/// 调用 [`LinearResampler::process`] 逐块喂入任意长度的输入，输出样本追加到 `out`；
/// 采集结束时调用 [`LinearResampler::finish`] 把最后一帧的插值端点补齐。
/// 不调用 `finish` 也能持续流式工作（最多少输出 1 个端点样本）。
///
/// 输出位置用**整数有理数**计算（第 k 个输出位于输入帧 `k × from_rate / to_rate`），
/// 因此无论输入怎么分块，输出序列完全一致、不会累积浮点相位误差。
#[derive(Debug, Clone)]
pub struct LinearResampler {
    from_rate: u32,
    to_rate: u32,
    channels: u16,
    /// 尚未消费的输入样本（交错，帧对齐）；`buf` 的第 0 帧对应全局输入帧 `base_input_frame`。
    buf: Vec<i16>,
    /// `buf[0]` 对应的全局输入帧号。
    base_input_frame: u64,
    /// 累计喂入的输入帧数（不含 `finish` 的端点重复帧）。
    total_input_frames: u64,
    /// 累计已输出的输出帧数。
    emitted_outputs: u64,
}

impl LinearResampler {
    /// 创建重采样器。
    ///
    /// # Errors
    ///
    /// 采样率为 0 → [`AudioError::InvalidSampleRate`]；声道数不是 1 / 2 →
    /// [`AudioError::UnsupportedChannels`]。
    pub fn new(from_rate: u32, to_rate: u32, channels: u16) -> Result<Self, AudioError> {
        if from_rate == 0 || to_rate == 0 {
            return Err(AudioError::InvalidSampleRate(0));
        }
        if channels != 1 && channels != 2 {
            return Err(AudioError::UnsupportedChannels(channels));
        }
        Ok(Self {
            from_rate,
            to_rate,
            channels,
            buf: Vec::new(),
            base_input_frame: 0,
            total_input_frames: 0,
            emitted_outputs: 0,
        })
    }

    /// 输入采样率（Hz）。
    #[must_use]
    pub const fn from_rate(&self) -> u32 {
        self.from_rate
    }

    /// 输出采样率（Hz）。
    #[must_use]
    pub const fn to_rate(&self) -> u32 {
        self.to_rate
    }

    /// 声道数。
    #[must_use]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 输入、输出采样率相同（恒等变换）。
    #[must_use]
    pub const fn is_identity(&self) -> bool {
        self.from_rate == self.to_rate
    }

    /// 当前内部缓存中保留的输入帧数（诊断用）。
    #[must_use]
    pub fn buffered_frames(&self) -> usize {
        self.buf.len() / self.channels as usize
    }

    /// 逐块重采样：把 `input` 追加到内部缓冲，并尽可能多地把插值结果追加到 `out`。
    ///
    /// `input` 长度不是声道数整数倍时，尾部多余样本会被忽略（不会 panic）。
    /// 输出数量 ≈ `input_frames × to_rate / from_rate`，允许跨块边界少 1 帧（`finish` 补齐）。
    pub fn process(&mut self, input: &[i16], out: &mut Vec<i16>) {
        let channels = self.channels as usize;
        let aligned = input.len() - input.len() % channels;
        self.buf.extend_from_slice(&input[..aligned]);
        self.total_input_frames += (aligned / channels) as u64;
        self.emit_until(out);
    }

    /// 结束流：把最后一个输入帧当作插值右端点，补齐末尾的输出样本。
    ///
    /// 只应在最后一次 [`LinearResampler::process`] 之后调用一次；之后再 `process`
    /// 会继续（但端点已重复，一般不需要）。
    pub fn finish(&mut self, out: &mut Vec<i16>) {
        let channels = self.channels as usize;
        if self.buf.len() < channels {
            return;
        }
        let last: Vec<i16> = self.buf[self.buf.len() - channels..].to_vec();
        // 端点重复帧只用于插值，不计入 `total_input_frames`（否则会多算输出）。
        self.buf.extend_from_slice(&last);
        self.emit_until(out);
    }

    /// 清空历史状态（重新开始一段独立的流）。
    pub fn reset(&mut self) {
        self.buf.clear();
        self.base_input_frame = 0;
        self.total_input_frames = 0;
        self.emitted_outputs = 0;
    }

    /// 第 `k` 个输出帧在输入流中的精确位置：`(整数帧号, 小数部分)`。
    fn output_position(&self, k: u64) -> (u64, f64) {
        let numerator = u128::from(k) * u128::from(self.from_rate);
        let denominator = u128::from(self.to_rate);
        let index = (numerator / denominator) as u64;
        let remainder = (numerator % denominator) as f64;
        (index, remainder / f64::from(self.to_rate))
    }

    /// 根据「已喂入的输入帧数」得到精确的输出帧上限：
    /// `ceil(total_input_frames × to_rate / from_rate)`（整数运算，避免浮点边界多输 1 帧）。
    fn max_outputs(&self) -> u64 {
        ((u128::from(self.total_input_frames) * u128::from(self.to_rate))
            .div_ceil(u128::from(self.from_rate))) as u64
    }

    /// 在 `emitted_outputs < max` 且「插值右端点已到达」的前提下尽量多输出。
    fn emit_until(&mut self, out: &mut Vec<i16>) {
        let channels = self.channels as usize;
        let limit = self.max_outputs();
        loop {
            if self.emitted_outputs >= limit {
                break;
            }
            let (global_index, frac) = self.output_position(self.emitted_outputs);
            let Some(local) = global_index.checked_sub(self.base_input_frame) else {
                break;
            };
            let local = local as usize;
            let frames = self.buf.len() / channels;
            // 需要下一帧才能插值；最后一帧留待下一次 feed 或 finish 处理。
            if local + 1 >= frames {
                break;
            }
            let base = local * channels;
            let next = (local + 1) * channels;
            for channel in 0..channels {
                let a = f64::from(self.buf[base + channel]);
                let b = f64::from(self.buf[next + channel]);
                let value = (a + (b - a) * frac).round();
                out.push(value.clamp(-32768.0, 32767.0) as i16);
            }
            self.emitted_outputs += 1;
        }

        // 保留「下一个待输出位置的前一帧」起的历史帧（整数运算，分块无关）。
        let (next_index, _) = self.output_position(self.emitted_outputs);
        let keep_from_global = next_index.saturating_sub(1);
        let drain_frames = keep_from_global
            .saturating_sub(self.base_input_frame)
            .min((self.buf.len() / channels) as u64) as usize;
        if drain_frames > 0 {
            self.buf.drain(..drain_frames * channels);
            self.base_input_frame += drain_frames as u64;
        }
    }
}

/// 一次性线性重采样：`input`（交错 `i16`）从 `from_rate` 转成 `to_rate`。
///
/// 输出帧数 = `ceil(input_frames × to_rate / from_rate)`（`from == to` 时输出等于输入）。
///
/// # Errors
///
/// 同 [`LinearResampler::new`]。
pub fn resample_linear(
    input: &[i16],
    channels: u16,
    from_rate: u32,
    to_rate: u32,
) -> Result<Vec<i16>, AudioError> {
    let mut resampler = LinearResampler::new(from_rate, to_rate, channels)?;
    let channels = channels as usize;
    let input_frames = input.len() / channels;
    let expected = (input_frames * to_rate as usize).div_ceil(from_rate as usize);
    let mut out = Vec::with_capacity(expected * channels);
    resampler.process(input, &mut out);
    resampler.finish(&mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, rate: u32, frames: usize, channels: u16, amp: f32) -> Vec<i16> {
        let mut out = Vec::with_capacity(frames * channels as usize);
        for i in 0..frames {
            let t = i as f32 / rate as f32;
            let s = ((t * freq * std::f32::consts::TAU).sin() * amp) as i16;
            for _ in 0..channels {
                out.push(s);
            }
        }
        out
    }

    fn rms(samples: &[i16]) -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        (samples.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
    }

    /// 比较（只比前 `min_len` 个样本）的归一化相关系数。
    fn correlation(a: &[i16], b: &[i16]) -> f64 {
        assert_eq!(a.len(), b.len());
        let n = a.len() as f64;
        let mean_a = a.iter().map(|&s| f64::from(s)).sum::<f64>() / n;
        let mean_b = b.iter().map(|&s| f64::from(s)).sum::<f64>() / n;
        let mut num = 0.0;
        let mut den_a = 0.0;
        let mut den_b = 0.0;
        for (&x, &y) in a.iter().zip(b) {
            let dx = f64::from(x) - mean_a;
            let dy = f64::from(y) - mean_b;
            num += dx * dy;
            den_a += dx * dx;
            den_b += dy * dy;
        }
        num / (den_a.sqrt() * den_b.sqrt())
    }

    #[test]
    fn resamples_44100_to_48000_with_expected_length_and_waveform() {
        // 10 ms @ 44.1 kHz = 441 帧 → 10 ms @ 48 kHz = 480 帧。
        let input = sine(440.0, 44_100, 441, 1, 12_000.0);
        let output = resample_linear(&input, 1, 44_100, 48_000).unwrap();
        assert_eq!(output.len(), 480, "441 -> 480 samples");

        // 与 48 kHz 下同频正弦对齐比较（跳过端点 / 起始瞬态）。
        let reference = sine(440.0, 48_000, 480, 1, 12_000.0);
        let got = &output[8..472];
        let want = &reference[8..472];
        let corr = correlation(got, want);
        assert!(
            corr > 0.995,
            "44.1k->48k sine correlation too low: {corr:.4}"
        );
        let ratio = rms(got) / rms(want);
        assert!((ratio - 1.0).abs() < 0.05, "RMS ratio off: {ratio:.4}");
    }

    #[test]
    fn resamples_integer_ratios_exactly() {
        // 96 kHz → 48 kHz：2:1 抽取；线性插值在整数倍下取偶数位样本。
        let input: Vec<i16> = (0..96).map(|i| (i as i16) * 300 - 14000).collect();
        let output = resample_linear(&input, 1, 96_000, 48_000).unwrap();
        assert_eq!(output.len(), 48);
        for (i, &value) in output.iter().enumerate() {
            assert!(
                (i32::from(value) - (i32::from(input[i * 2]))).abs() <= 1,
                "96k->48k output[{i}] = {value}, expected ~{}",
                input[i * 2]
            );
        }

        // 48 kHz → 44.1 kHz：480 帧 → 441 帧。
        let input = sine(1_000.0, 48_000, 480, 1, 10_000.0);
        let output = resample_linear(&input, 1, 48_000, 44_100).unwrap();
        assert_eq!(output.len(), 441);
        let reference = sine(1_000.0, 44_100, 441, 1, 10_000.0);
        let corr = correlation(&output[8..433], &reference[8..433]);
        assert!(corr > 0.99, "48k->44.1k correlation too low: {corr:.4}");
    }

    #[test]
    fn identity_rate_is_a_noop() {
        let input = sine(330.0, 48_000, 200, 1, 8_000.0);
        let output = resample_linear(&input, 1, 48_000, 48_000).unwrap();
        assert_eq!(output, input);
    }

    #[test]
    fn streaming_chunks_match_one_shot() {
        let input = sine(440.0, 44_100, 441, 2, 10_000.0);
        let channels: u16 = 2;
        let channels_usize = channels as usize;
        let one_shot = resample_linear(&input, channels, 44_100, 48_000).unwrap();

        let mut resampler = LinearResampler::new(44_100, 48_000, channels).unwrap();
        let mut chunked = Vec::new();
        // 故意用不整齐的块大小（1 帧 / 7 帧 / 23 帧 …），覆盖跨块插值历史。
        let mut offset = 0usize;
        let mut step = 1usize;
        while offset < input.len() {
            let take = (step * channels_usize).min(input.len() - offset);
            resampler.process(&input[offset..offset + take], &mut chunked);
            offset += take;
            step = step * 3 + 2;
        }
        resampler.finish(&mut chunked);

        assert_eq!(chunked.len(), one_shot.len(), "chunked output length");
        assert_eq!(
            chunked, one_shot,
            "chunked interpolation must match one-shot"
        );
        assert!(resampler.buffered_frames() <= 2);
    }

    #[test]
    fn stereo_channels_stay_independent_through_resampling() {
        let left = sine(440.0, 44_100, 441, 1, 10_000.0);
        let right = sine(1_320.0, 44_100, 441, 1, 10_000.0);
        let mut input = Vec::with_capacity(441 * 2);
        for (l, r) in left.iter().zip(&right) {
            input.push(*l);
            input.push(*r);
        }
        let output = resample_linear(&input, 2, 44_100, 48_000).unwrap();
        assert_eq!(output.len(), 480 * 2);

        let out_left: Vec<i16> = output.iter().step_by(2).copied().collect();
        let out_right: Vec<i16> = output.iter().skip(1).step_by(2).copied().collect();
        let ref_left = sine(440.0, 48_000, 480, 1, 10_000.0);
        let ref_right = sine(1_320.0, 48_000, 480, 1, 10_000.0);
        assert!(correlation(&out_left[8..472], &ref_left[8..472]) > 0.995);
        assert!(correlation(&out_right[8..472], &ref_right[8..472]) > 0.995);
        // 左右不应互相串扰。
        assert!(correlation(&out_left[8..472], &ref_right[8..472]).abs() < 0.2);
    }

    #[test]
    fn empty_and_invalid_inputs_are_handled() {
        assert_eq!(
            resample_linear(&[], 1, 44_100, 48_000).unwrap(),
            Vec::<i16>::new()
        );
        // 非法对齐（3 个样本、2 声道）时尾部被忽略，不 panic。
        let out = resample_linear(&[1, 2, 3], 2, 48_000, 48_000).unwrap();
        assert_eq!(out, vec![1, 2]);
        assert!(matches!(
            LinearResampler::new(0, 48_000, 1),
            Err(AudioError::InvalidSampleRate(0))
        ));
        assert!(matches!(
            LinearResampler::new(48_000, 0, 1),
            Err(AudioError::InvalidSampleRate(0))
        ));
        assert!(matches!(
            LinearResampler::new(48_000, 48_000, 3),
            Err(AudioError::UnsupportedChannels(3))
        ));
    }

    #[test]
    fn long_stream_keeps_phase_continuity_across_many_chunks() {
        // 100 块 × 441 帧 @ 44.1 kHz = 1 s → 48000 帧 @ 48 kHz；跨块不应出现相位跳变。
        let mut resampler = LinearResampler::new(44_100, 48_000, 1).unwrap();
        let mut out = Vec::new();
        let mut input_phase = 0usize;
        for _ in 0..100 {
            let block_input = sine(1_000.0, 44_100, 441, 1, 9_000.0);
            resampler.process(&block_input, &mut out);
            input_phase += block_input.len();
        }
        assert_eq!(input_phase, 44_100);
        resampler.finish(&mut out);
        assert_eq!(out.len(), 48_000);

        let reference = sine(1_000.0, 48_000, 48_000, 1, 9_000.0);
        let corr = correlation(&out[16..47_984], &reference[16..47_984]);
        assert!(corr > 0.99, "1 s streaming correlation too low: {corr:.4}");
    }
}
