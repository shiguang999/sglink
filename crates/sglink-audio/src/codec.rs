// SPDX-License-Identifier: AGPL-3.0-or-later
//! Opus 编解码封装：`OpusEncoder` / `OpusDecoder`。
//!
//! 底层使用 `opus` 0.4（`opusic-sys` bundled libopus，不依赖系统库）。本模块只做
//! 安全封装、参数校验与帧长检查；不包含采集 / 播放、抖动缓冲、重采样与回声消除。

use opus::{Application, Bitrate, Channels};

use crate::config::{
    AudioConfig, MAX_PACKET_BYTES, MAX_SAMPLES_PER_CHANNEL, OpusApplication, OpusConfig,
};
use crate::error::AudioError;
use crate::frame::PcmFrame;

/// 把 `AudioConfig::channels` 映射为 `opus::Channels`（调用前已校验）。
fn opus_channels(channels: u16) -> Result<Channels, AudioError> {
    match channels {
        1 => Ok(Channels::Mono),
        2 => Ok(Channels::Stereo),
        other => Err(AudioError::UnsupportedChannels(other)),
    }
}

/// 把应用模式映射为 `opus::Application`。
fn opus_application(application: OpusApplication) -> Application {
    match application {
        OpusApplication::Voip => Application::Voip,
        OpusApplication::Audio => Application::Audio,
        OpusApplication::LowDelay => Application::LowDelay,
    }
}

/// 统一的 libopus 错误包装。
fn opus_error(operation: &'static str) -> impl FnOnce(opus::Error) -> AudioError {
    move |source| AudioError::Opus { operation, source }
}

/// 校验 `out_len`（每声道样本数）是否在 `1..=MAX_SAMPLES_PER_CHANNEL`。
fn check_out_len(out_len: usize) -> Result<(), AudioError> {
    if out_len == 0 || out_len > MAX_SAMPLES_PER_CHANNEL {
        return Err(AudioError::InvalidOutputLength {
            samples_per_channel: out_len,
            max: MAX_SAMPLES_PER_CHANNEL,
        });
    }
    Ok(())
}

/// Opus 编码器（48 kHz，1 / 2 声道，5–60 ms 帧）。
///
/// 一个实例维护一份编码状态，**不可并发使用**（`&mut self`）。每帧必须恰好是
/// `AudioConfig::samples_per_frame_interleaved()` 个交错 `i16`；本类型不做内部
/// 缓冲 / 重采样 / 分帧，调用方负责按 `frame_duration_ms`（默认 20 ms）对齐喂入。
///
/// ```
/// use sglink_audio::{AudioConfig, OpusConfig, OpusEncoder};
///
/// let cfg = AudioConfig::mono();
/// let mut encoder = OpusEncoder::new(cfg, OpusConfig::default()).unwrap();
/// let pcm = vec![0i16; cfg.samples_per_frame_interleaved()];
/// let packet = encoder.encode(&pcm).unwrap();
/// assert!(!packet.is_empty());
/// ```
#[derive(Debug)]
pub struct OpusEncoder {
    inner: opus::Encoder,
    config: AudioConfig,
    opus_config: OpusConfig,
}

impl OpusEncoder {
    /// 按 `config`（帧格式）与 `opus_config`（码率 / FEC / DTX / complexity 等）创建编码器。
    ///
    /// # Errors
    ///
    /// `config` 或 `opus_config` 非法，或 libopus 初始化 / 参数设置失败时返回
    /// [`AudioError`]。
    pub fn new(config: AudioConfig, opus_config: OpusConfig) -> Result<Self, AudioError> {
        config.validate()?;
        opus_config.validate()?;

        let channels = opus_channels(config.channels)?;
        let application = opus_application(opus_config.application);
        let mut inner = opus::Encoder::new(config.sample_rate, channels, application)
            .map_err(opus_error("encoder_create"))?;

        inner
            .set_complexity(i32::from(opus_config.complexity))
            .map_err(opus_error("set_complexity"))?;
        inner
            .set_bitrate(Bitrate::Bits(opus_config.bitrate as i32))
            .map_err(opus_error("set_bitrate"))?;
        inner
            .set_vbr(opus_config.vbr)
            .map_err(opus_error("set_vbr"))?;
        // FEC 只在 20 ms 帧且 SILK / hybrid 模式下真正嵌入冗余；其他帧长下设置无害。
        inner
            .set_inband_fec(opus_config.fec)
            .map_err(opus_error("set_inband_fec"))?;
        inner
            .set_packet_loss_perc(i32::from(opus_config.packet_loss_perc))
            .map_err(opus_error("set_packet_loss_perc"))?;
        inner
            .set_dtx(opus_config.dtx)
            .map_err(opus_error("set_dtx"))?;

        Ok(Self {
            inner,
            config,
            opus_config,
        })
    }

    /// 创建时使用的帧格式。
    pub fn config(&self) -> AudioConfig {
        self.config
    }

    /// 当前生效的 Opus 参数（`set_bitrate` 会同步更新 `bitrate`）。
    pub fn opus_config(&self) -> OpusConfig {
        self.opus_config
    }

    /// 编码一帧 PCM，返回一个 Opus 包。
    ///
    /// `pcm` 必须恰好是 `config.samples_per_frame_interleaved()` 个交错 `i16`。
    /// 启用 DTX 时，静音帧可能返回极短（1–2 字节）的包；正常语音帧不会是空包。
    ///
    /// # Errors
    ///
    /// 长度不匹配 → [`AudioError::InvalidFrameSize`]；libopus 编码失败 →
    /// [`AudioError::Opus`]。
    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, AudioError> {
        let expected = self.config.samples_per_frame_interleaved();
        if pcm.len() != expected {
            return Err(AudioError::InvalidFrameSize {
                expected,
                got: pcm.len(),
            });
        }
        self.inner
            .encode_vec(pcm, MAX_PACKET_BYTES)
            .map_err(opus_error("encode"))
    }

    /// 编码一个 [`PcmFrame`]（会检查帧格式与编码器一致）。
    pub fn encode_frame(&mut self, frame: &PcmFrame) -> Result<Vec<u8>, AudioError> {
        if frame.config() != self.config {
            return Err(AudioError::ConfigMismatch {
                expected: self.config,
                got: frame.config(),
            });
        }
        self.encode(frame.samples())
    }

    /// 运行时修改目标码率（bps）；校验失败不会改动当前码率。
    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<(), AudioError> {
        let mut next = self.opus_config;
        next.bitrate = bitrate;
        next.validate()?;
        self.inner
            .set_bitrate(Bitrate::Bits(bitrate as i32))
            .map_err(opus_error("set_bitrate"))?;
        self.opus_config = next;
        Ok(())
    }

    /// 查询编码器当前是否处于 DTX 静音状态（`OPUS_GET_IN_DTX`）。
    ///
    /// 仅在启用 `dtx` 且已编码过若干帧后有意义；用于发送端决定是否跳过发包。
    pub fn in_dtx(&mut self) -> Result<bool, AudioError> {
        self.inner.get_in_dtx().map_err(opus_error("get_in_dtx"))
    }

    /// 重置编码器状态（等效于新建实例，但保留当前参数）。
    pub fn reset(&mut self) -> Result<(), AudioError> {
        self.inner
            .reset_state()
            .map_err(opus_error("encoder_reset"))
    }
}

/// Opus 解码器（48 kHz，1 / 2 声道）。
///
/// 一个实例维护一份解码状态，**不可并发使用**（`&mut self`）。解码器必须按发送
/// 顺序喂包；丢包时用 [`OpusDecoder::decode`] 传 `None` 做丢包隐藏（PLC），或
/// 用 [`OpusDecoder::decode_fec`] 配合**下一帧**包做带内 FEC 恢复。
///
/// ```
/// use sglink_audio::{AudioConfig, OpusDecoder};
///
/// let cfg = AudioConfig::mono();
/// let mut decoder = OpusDecoder::new(cfg).unwrap();
/// // 丢包：PLC 生成一帧（不会 panic）
/// let pcm = decoder.decode(None, cfg.samples_per_frame()).unwrap();
/// assert_eq!(pcm.len(), cfg.samples_per_frame_interleaved());
/// ```
#[derive(Debug)]
pub struct OpusDecoder {
    inner: opus::Decoder,
    config: AudioConfig,
}

impl OpusDecoder {
    /// 按 `config` 创建解码器。
    ///
    /// # Errors
    ///
    /// `config` 非法或 libopus 初始化失败时返回 [`AudioError`]。
    pub fn new(config: AudioConfig) -> Result<Self, AudioError> {
        config.validate()?;
        let channels = opus_channels(config.channels)?;
        let inner = opus::Decoder::new(config.sample_rate, channels)
            .map_err(opus_error("decoder_create"))?;
        Ok(Self { inner, config })
    }

    /// 创建时使用的帧格式。
    pub fn config(&self) -> AudioConfig {
        self.config
    }

    /// 解码一个 Opus 包（或做丢包隐藏），返回交错 PCM。
    ///
    /// - `packet = Some(bytes)`：正常解码该包；返回的样本数可能小于 `out_len`
    ///   （取决于包内实际帧长），按实际样本数返回。
    /// - `packet = None`（或 `Some(&[])`）：**PLC**，生成 `out_len` 个每声道样本
    ///   （20 ms 帧即 `config.samples_per_frame()`），用于掩盖丢失的包。
    /// - `out_len` 是**每声道**样本数，必须为 `1..=5760`（最长 120 ms）；正常解码时
    ///   它同时是输出缓冲区的上限。
    ///
    /// 需要 FEC 恢复时，对丢失帧调用 [`OpusDecoder::decode_fec`] 并传入**下一帧**
    /// 的包，再正常解码下一帧。
    ///
    /// # Errors
    ///
    /// `out_len` 非法 → [`AudioError::InvalidOutputLength`]；包损坏 / libopus 解码
    /// 失败 → [`AudioError::Opus`]。
    pub fn decode(
        &mut self,
        packet: Option<&[u8]>,
        out_len: usize,
    ) -> Result<Vec<i16>, AudioError> {
        check_out_len(out_len)?;
        let channels = self.config.channels as usize;
        let mut out = vec![0i16; out_len * channels];
        let samples = self.decode_into(packet, &mut out)?;
        out.truncate(samples * channels);
        Ok(out)
    }

    /// 解码到调用方提供的交错缓冲区；返回实际解码的**每声道**样本数。
    ///
    /// `out.len()` 必须是非空的 `channels` 整数倍；`out.len() / channels` 是允许的
    /// 最大每声道样本数（上限 5760）。`packet = None` 时做 PLC，填满整个缓冲区。
    ///
    /// # Errors
    ///
    /// 输出缓冲区长度非法 → [`AudioError::InvalidOutputBuffer`] /
    /// [`AudioError::InvalidOutputLength`]；libopus 解码失败 → [`AudioError::Opus`]。
    pub fn decode_into(
        &mut self,
        packet: Option<&[u8]>,
        out: &mut [i16],
    ) -> Result<usize, AudioError> {
        let channels = self.config.channels as usize;
        if out.is_empty() || !out.len().is_multiple_of(channels) {
            return Err(AudioError::InvalidOutputBuffer {
                len: out.len(),
                channels: self.config.channels,
            });
        }
        check_out_len(out.len() / channels)?;

        // libopus 约定：data == NULL（长度 0）表示丢包，走 PLC。空切片也按丢包处理。
        let data: &[u8] = match packet {
            Some(bytes) if !bytes.is_empty() => bytes,
            _ => &[],
        };
        self.inner
            .decode(data, out, false)
            .map_err(opus_error("decode"))
    }

    /// 用**下一帧**包里的带内 FEC 数据恢复刚刚丢失的一帧，返回交错 PCM。
    ///
    /// 用法：第 N 帧丢失、第 N+1 帧到达时，先 `decode_fec(&packet[N+1], out_len)`
    /// 得到第 N 帧的近似重建，再 `decode(Some(&packet[N+1]), out_len)` 正常解码
    /// 第 N+1 帧。若对端编码器未嵌入 FEC 数据（未启用 `fec`、非 20 ms 帧、或
    /// CELT-only 模式），libopus 会退化为 PLC —— 仍返回 `out_len` 个样本、不报错。
    ///
    /// # Errors
    ///
    /// `next_packet` 为空 → [`AudioError::EmptyFecPacket`]；`out_len` 非法或 libopus
    /// 解码失败时返回对应 [`AudioError`]。
    pub fn decode_fec(
        &mut self,
        next_packet: &[u8],
        out_len: usize,
    ) -> Result<Vec<i16>, AudioError> {
        if next_packet.is_empty() {
            return Err(AudioError::EmptyFecPacket);
        }
        check_out_len(out_len)?;
        let channels = self.config.channels as usize;
        let mut out = vec![0i16; out_len * channels];
        let samples = self
            .inner
            .decode(next_packet, &mut out, true)
            .map_err(opus_error("decode_fec"))?;
        out.truncate(samples * channels);
        Ok(out)
    }

    /// 重置解码器状态（等效于新建实例）。
    pub fn reset(&mut self) -> Result<(), AudioError> {
        self.inner
            .reset_state()
            .map_err(opus_error("decoder_reset"))
    }
}
