// SPDX-License-Identifier: AGPL-3.0-or-later
//! 采样格式转换与声道重混（纯函数）。
//!
//! 本 crate 的内部 PCM 格式统一为 **48 kHz、交错 `i16`**（与 Opus / [`PcmFrame`] 一致）。
//! cpal 设备回调里拿到的采样格式可能是 `f32` / `f64` / `i16` / `i32` / `u16` …，这里
//! 提供无状态、可单测的纯函数把它们转成 `i16`，以及反向转换（播放）。
//!
//! 约定：
//!
//! - **浮点**：`[-1.0, 1.0]` 满幅映射到 `[-32768, 32767]`；`NaN` → `0`；越界饱和。
//!   反方向 `i16 → f32/f64` 除以 `32768.0`，因此 `i16 → f32 → i16` 可精确往返。
//! - **无符号**：`u16` 的 `32768` / `u8` 的 `128` / `u32` 的 `2^31` / `u64` 的 `2^63`
//!   为零点（偏移二进制，CPAL 的约定）。
//! - **整数**：取高位（算术右移）保持满幅；如 `i32 → i16` 为 `>> 16`。
//!
//! [`PcmFrame`]: crate::PcmFrame

use cpal::{SampleFormat, SizedSample};

use crate::error::AudioError;

/// f32（`[-1.0, 1.0]`）→ `i16`。`NaN` → `0`；越界饱和到 `-32768..=32767`。
#[inline]
#[must_use]
pub fn f32_to_i16(sample: f32) -> i16 {
    if sample.is_nan() {
        return 0;
    }
    let scaled = f64::from(sample.clamp(-1.0, 1.0)) * 32768.0;
    scaled.round().clamp(-32768.0, 32767.0) as i16
}

/// f64（`[-1.0, 1.0]`）→ `i16`；语义同 [`f32_to_i16`]。
#[inline]
#[must_use]
pub fn f64_to_i16(sample: f64) -> i16 {
    if sample.is_nan() {
        return 0;
    }
    let scaled = sample.clamp(-1.0, 1.0) * 32768.0;
    scaled.round().clamp(-32768.0, 32767.0) as i16
}

/// `i16` → f32（除以 `32768.0`，范围 `[-1.0, 0.99997]`）。
#[inline]
#[must_use]
pub fn i16_to_f32(sample: i16) -> f32 {
    f32::from(sample) / 32768.0
}

/// `i16` → f64（除以 `32768.0`）。
#[inline]
#[must_use]
pub fn i16_to_f64(sample: i16) -> f64 {
    f64::from(sample) / 32768.0
}

/// `i8` → `i16`（左移 8 位；`-128 → -32768`、`127 → 32512`）。
#[inline]
#[must_use]
pub fn i8_to_i16(sample: i8) -> i16 {
    i16::from(sample) << 8
}

/// `i16` → `i8`（算术右移 8 位，满幅保留）。
#[inline]
#[must_use]
pub fn i16_to_i8(sample: i16) -> i8 {
    (sample >> 8) as i8
}

/// `u8` → `i16`（零点 128；`0 → -32768`、`128 → 0`、`255 → 32512`）。
#[inline]
#[must_use]
pub fn u8_to_i16(sample: u8) -> i16 {
    (i16::from(sample) - 128) << 8
}

/// `i16` → `u8`（零点 128）。
#[inline]
#[must_use]
pub fn i16_to_u8(sample: i16) -> u8 {
    ((sample >> 8) + 128) as u8
}

/// `u16` → `i16`（零点 32768；`0 → -32768`、`32768 → 0`、`65535 → 32767`）。
#[inline]
#[must_use]
pub fn u16_to_i16(sample: u16) -> i16 {
    (i32::from(sample) - 32768) as i16
}

/// `i16` → `u16`（零点 32768）。
#[inline]
#[must_use]
pub fn i16_to_u16(sample: i16) -> u16 {
    (i32::from(sample) + 32768) as u16
}

/// `i32` → `i16`（取高 16 位；`i32::MIN → i16::MIN`、`i32::MAX → i16::MAX`）。
#[inline]
#[must_use]
pub fn i32_to_i16(sample: i32) -> i16 {
    (sample >> 16) as i16
}

/// `i16` → `i32`（左移 16 位，满幅保留）。
#[inline]
#[must_use]
pub fn i16_to_i32(sample: i16) -> i32 {
    i32::from(sample) << 16
}

/// `u32` → `i16`（零点 `2^31`，取高 16 位）。
#[inline]
#[must_use]
pub fn u32_to_i16(sample: u32) -> i16 {
    (((i64::from(sample)) - (1i64 << 31)) >> 16) as i16
}

/// `i16` → `u32`（零点 `2^31`）。
#[inline]
#[must_use]
pub fn i16_to_u32(sample: i16) -> u32 {
    ((i64::from(sample) + 32768) << 16) as u32
}

/// `i64` → `i16`（取高 16 位）。
#[inline]
#[must_use]
pub fn i64_to_i16(sample: i64) -> i16 {
    (sample >> 48) as i16
}

/// `i16` → `i64`（左移 48 位）。
#[inline]
#[must_use]
pub fn i16_to_i64(sample: i16) -> i64 {
    i64::from(sample) << 48
}

/// `u64` → `i16`（零点 `2^63`，取高 16 位）。
#[inline]
#[must_use]
pub fn u64_to_i16(sample: u64) -> i16 {
    (((sample as i128) - (1i128 << 63)) >> 48) as i16
}

/// `i16` → `u64`（零点 `2^63`）。
#[inline]
#[must_use]
pub fn i16_to_u64(sample: i16) -> u64 {
    ((i128::from(sample) + 32768) << 48) as u64
}

/// 设备采样类型 ↔ 内部 `i16` 的转换（供 cpal 流回调泛型使用）。
///
/// 覆盖 CPAL 的常用采样类型：`i8` / `i16` / `i32` / `i64` / `u8` / `u16` / `u32` /
/// `u64` / `f32` / `f64`。`I24` / `U24` / `DSD` 不在本 crate 支持范围内，选配置时会
/// 优先避开（若无其它选择，建流时返回 [`AudioError::UnsupportedSampleFormat`]）。
///
/// [`AudioError::UnsupportedSampleFormat`]: crate::AudioError::UnsupportedSampleFormat
pub trait PcmSample: SizedSample + Send + 'static {
    /// 设备采样值 → 内部 `i16`。
    fn to_i16(self) -> i16;

    /// 内部 `i16` → 设备采样值。
    fn from_i16(value: i16) -> Self;
}

macro_rules! impl_pcm_sample {
    ($ty:ty, $to:expr, $from:expr) => {
        impl PcmSample for $ty {
            #[inline]
            fn to_i16(self) -> i16 {
                ($to)(self)
            }

            #[inline]
            fn from_i16(value: i16) -> Self {
                ($from)(value)
            }
        }
    };
}

impl_pcm_sample!(i8, i8_to_i16, i16_to_i8);
impl_pcm_sample!(i16, |sample: i16| sample, |value: i16| value);
impl_pcm_sample!(i32, i32_to_i16, i16_to_i32);
impl_pcm_sample!(i64, i64_to_i16, i16_to_i64);
impl_pcm_sample!(u8, u8_to_i16, i16_to_u8);
impl_pcm_sample!(u16, u16_to_i16, i16_to_u16);
impl_pcm_sample!(u32, u32_to_i16, i16_to_u32);
impl_pcm_sample!(u64, u64_to_i16, i16_to_u64);
impl_pcm_sample!(f32, f32_to_i16, i16_to_f32);
impl_pcm_sample!(f64, f64_to_i16, i16_to_f64);

/// 该 CPAL 采样格式是否被本 crate 的 [`PcmSample`] 覆盖。
#[must_use]
pub fn is_supported_sample_format(format: SampleFormat) -> bool {
    matches!(
        format,
        SampleFormat::I8
            | SampleFormat::I16
            | SampleFormat::I32
            | SampleFormat::I64
            | SampleFormat::U8
            | SampleFormat::U16
            | SampleFormat::U32
            | SampleFormat::U64
            | SampleFormat::F32
            | SampleFormat::F64
    )
}

/// 把一个设备采样格式的切片整体转成 `i16`。
#[must_use]
pub fn samples_to_i16<T: PcmSample>(samples: &[T]) -> Vec<i16> {
    samples.iter().copied().map(PcmSample::to_i16).collect()
}

/// 把 `i16` 切片整体转成目标设备采样类型。
#[must_use]
pub fn samples_from_i16<T: PcmSample>(samples: &[i16]) -> Vec<T> {
    samples.iter().copied().map(T::from_i16).collect()
}

/// 声道重混：把 `from` 声道的交错 `i16` PCM 转成 `to` 声道。
///
/// 只支持目标声道 `1` 或 `2`：
///
/// - `from == to`：原样复制；
/// - `from == 1, to == 2`：单声道复制到左右两路（`[s] → [s, s]`，不衰减）；
/// - `to == 1`：把每帧所有声道取平均（`i32` 累加防溢出；整数除法向零截断）；
/// - `from > 2, to == 2`：取每帧前两路；
/// - `from == 2, to == 2` 走直通。
///
/// # Errors
///
/// `from == 0` 或 `to ∉ {1, 2}` → [`AudioError::UnsupportedChannels`]；
/// `samples.len()` 不是 `from` 的整数倍 → [`AudioError::InvalidChannelAlignment`]。
pub fn mix_channels(samples: &[i16], from: u16, to: u16) -> Result<Vec<i16>, AudioError> {
    if from == 0 {
        return Err(AudioError::UnsupportedChannels(0));
    }
    if to != 1 && to != 2 {
        return Err(AudioError::UnsupportedChannels(to));
    }
    if !samples.len().is_multiple_of(from as usize) {
        return Err(AudioError::InvalidChannelAlignment {
            len: samples.len(),
            channels: from,
        });
    }
    let from = from as usize;
    let frames = samples.len() / from;

    if from == to as usize {
        return Ok(samples.to_vec());
    }
    if from == 1 {
        // 单声道 → 双声道：复制。
        let mut out = Vec::with_capacity(frames * 2);
        for &sample in samples {
            out.extend_from_slice(&[sample, sample]);
        }
        return Ok(out);
    }
    if to == 1 {
        // 多声道 → 单声道：每帧平均（i32 累加防溢出；整数除法向零截断）。
        let mut out = Vec::with_capacity(frames);
        for frame in samples.chunks_exact(from) {
            let sum: i32 = frame.iter().map(|&s| i32::from(s)).sum();
            out.push((sum / from as i32) as i16);
        }
        return Ok(out);
    }
    // to == 2, from > 2：取每帧前两路（一帧内是交错排列，前两个即 L/R）。
    let mut out = Vec::with_capacity(frames * 2);
    for frame in samples.chunks_exact(from) {
        out.extend_from_slice(&frame[..2]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AudioError;

    #[test]
    fn float_to_i16_maps_full_scale_and_saturates() {
        assert_eq!(f32_to_i16(0.0), 0);
        assert_eq!(f32_to_i16(1.0), i16::MAX);
        assert_eq!(f32_to_i16(-1.0), i16::MIN);
        assert_eq!(f32_to_i16(0.5), 16384);
        assert_eq!(f32_to_i16(-0.5), -16384);
        // 越界饱和，不回绕。
        assert_eq!(f32_to_i16(2.5), i16::MAX);
        assert_eq!(f32_to_i16(-2.5), i16::MIN);
        // NaN 归零；±inf 饱和。
        assert_eq!(f32_to_i16(f32::NAN), 0);
        assert_eq!(f32_to_i16(f32::INFINITY), i16::MAX);
        assert_eq!(f32_to_i16(f32::NEG_INFINITY), i16::MIN);
    }

    #[test]
    fn f64_and_i16_float_roundtrips_are_exact() {
        for sample in [i16::MIN, -32767, -12345, -1, 0, 1, 12345, 32767] {
            assert_eq!(f32_to_i16(i16_to_f32(sample)), sample, "f32 roundtrip");
            assert_eq!(f64_to_i16(i16_to_f64(sample)), sample, "f64 roundtrip");
        }
        assert_eq!(f64_to_i16(f64::NAN), 0);
        assert_eq!(f64_to_i16(1.5), i16::MAX);
        assert_eq!(f64_to_i16(-1.5), i16::MIN);
        assert!((i16_to_f32(i16::MAX) - 0.999_97).abs() < 1e-4);
    }

    #[test]
    fn unsigned_to_i16_uses_offset_binary_zero_point() {
        assert_eq!(u16_to_i16(0), i16::MIN);
        assert_eq!(u16_to_i16(32768), 0);
        assert_eq!(u16_to_i16(65535), i16::MAX);
        assert_eq!(i16_to_u16(0), 32768);
        assert_eq!(i16_to_u16(i16::MIN), 0);
        assert_eq!(i16_to_u16(i16::MAX), u16::MAX);
        for sample in [i16::MIN, -12345, -1, 0, 1, 12345, i16::MAX] {
            assert_eq!(u16_to_i16(i16_to_u16(sample)), sample);
        }

        assert_eq!(u8_to_i16(0), i16::MIN);
        assert_eq!(u8_to_i16(128), 0);
        assert_eq!(u8_to_i16(255), 32512);
        assert_eq!(i16_to_u8(-32768), 0);
        assert_eq!(i16_to_u8(0), 128);
        assert_eq!(i16_to_u8(32512), 255);

        assert_eq!(u32_to_i16(0), i16::MIN);
        assert_eq!(u32_to_i16(1 << 31), 0);
        assert_eq!(u32_to_i16(u32::MAX), i16::MAX);
        assert_eq!(i16_to_u32(0), 1 << 31);
        assert_eq!(i16_to_u32(i16::MAX), u32::MAX - 65535);
        assert_eq!(u32_to_i16(i16_to_u32(-12345)), -12345);

        assert_eq!(u64_to_i16(0), i16::MIN);
        assert_eq!(u64_to_i16(1 << 63), 0);
        assert_eq!(u64_to_i16(u64::MAX), i16::MAX);
        assert_eq!(i16_to_u64(0), 1 << 63);
        assert_eq!(u64_to_i16(i16_to_u64(-12345)), -12345);
    }

    #[test]
    fn signed_integer_formats_take_the_high_bits() {
        assert_eq!(i8_to_i16(i8::MIN), i16::MIN);
        assert_eq!(i8_to_i16(0), 0);
        assert_eq!(i8_to_i16(i8::MAX), 32512);
        assert_eq!(i16_to_i8(i16::MIN), i8::MIN);
        assert_eq!(i16_to_i8(i16::MAX), i8::MAX);
        assert_eq!(i16_to_i8(0), 0);

        assert_eq!(i32_to_i16(i32::MIN), i16::MIN);
        assert_eq!(i32_to_i16(0), 0);
        assert_eq!(i32_to_i16(i32::MAX), i16::MAX);
        assert_eq!(i32_to_i16(0x1234_5678), 0x1234);
        for sample in [i16::MIN, -12345, 0, 12345, i16::MAX] {
            assert_eq!(i32_to_i16(i16_to_i32(sample)), sample);
            assert_eq!(i64_to_i16(i16_to_i64(sample)), sample);
        }
        assert_eq!(i64_to_i16(i64::MIN), i16::MIN);
        assert_eq!(i64_to_i16(i64::MAX), i16::MAX);
    }

    #[test]
    fn generic_sample_conversions_match_scalar_helpers() {
        assert_eq!(samples_to_i16(&[1.0f32, 0.0, -1.0]), vec![32767, 0, -32768]);
        assert_eq!(
            samples_to_i16(&[0u16, 32768, 65535]),
            vec![-32768, 0, 32767]
        );
        assert_eq!(
            samples_to_i16(&[i16::MIN, 0, i16::MAX]),
            vec![i16::MIN, 0, i16::MAX]
        );
        assert_eq!(
            samples_from_i16::<f32>(&[0, 32767]),
            vec![0.0, 32767.0 / 32768.0]
        );
        assert_eq!(samples_from_i16::<u16>(&[0]), vec![32768]);
        assert!(is_supported_sample_format(SampleFormat::F32));
        assert!(is_supported_sample_format(SampleFormat::I16));
        assert!(!is_supported_sample_format(SampleFormat::I24));
        assert!(!is_supported_sample_format(SampleFormat::U24));
        assert!(!is_supported_sample_format(SampleFormat::DsdU8));
    }

    #[test]
    fn mix_channels_handles_mono_stereo_and_multichannel() {
        // 直通。
        let stereo = [10i16, -10, 20, -20];
        assert_eq!(mix_channels(&stereo, 2, 2).unwrap(), stereo);

        // 单 → 双：复制，不衰减。
        assert_eq!(
            mix_channels(&[100, -100], 1, 2).unwrap(),
            vec![100, 100, -100, -100]
        );

        // 双 → 单：平均（整数除法向零截断：(-1 + 0) / 2 == 0）。
        assert_eq!(mix_channels(&[100, 300], 2, 1).unwrap(), vec![200]);
        assert_eq!(mix_channels(&[-1, 0], 2, 1).unwrap(), vec![0]);
        assert_eq!(mix_channels(&[-2, 0], 2, 1).unwrap(), vec![-1]);
        assert_eq!(mix_channels(&[-32768, -32768], 2, 1).unwrap(), vec![-32768]);
        assert_eq!(mix_channels(&[32767, 32767], 2, 1).unwrap(), vec![32767]);

        // 4 → 单：四路平均；4 → 双：取前两路。
        assert_eq!(mix_channels(&[10, 20, 30, 40], 4, 1).unwrap(), vec![25]);
        assert_eq!(mix_channels(&[10, 20, 30, 40], 4, 2).unwrap(), vec![10, 20]);

        // 空输入合法。
        assert_eq!(mix_channels(&[], 2, 1).unwrap(), Vec::<i16>::new());
    }

    #[test]
    fn mix_channels_rejects_bad_arguments() {
        assert!(matches!(
            mix_channels(&[1, 2, 3], 2, 1),
            Err(AudioError::InvalidChannelAlignment {
                len: 3,
                channels: 2
            })
        ));
        assert!(matches!(
            mix_channels(&[], 0, 1),
            Err(AudioError::UnsupportedChannels(0))
        ));
        assert!(matches!(
            mix_channels(&[1, 2], 1, 3),
            Err(AudioError::UnsupportedChannels(3))
        ));
    }
}
