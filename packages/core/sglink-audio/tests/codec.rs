// SPDX-License-Identifier: AGPL-3.0-or-later
//! Opus 编解码集成测试（离线合成 PCM，不依赖音频设备 / 网络）。
//!
//! 覆盖：正弦 / 双音单帧与多帧往返（能量 / 相关性 / SNR / 延迟对齐）、立体声声道
//! 独立性、20 ms 帧边界对齐、PLC 丢包隐藏与重同步、16k / 64k / 128k 码率与质量、
//! 带内 FEC 恢复（与 PLC / 关闭 FEC 对比）、DTX 静音压缩、参数校验与错误路径。

mod common;

use common::{
    MAX_LAG, best_lag, channel, decode_frames, encode_frames, interleave, noise_mono, pearson, rms,
    snr_db, tone_mono,
};
use sglink_audio::{
    AudioConfig, AudioError, OpusApplication, OpusConfig, OpusDecoder, OpusEncoder, PcmFrame,
};

/// 音乐 / 系统声音风格的 Opus 参数：Audio 应用模式，64 kbps。
fn audio_64k() -> OpusConfig {
    OpusConfig {
        bitrate: 64_000,
        application: OpusApplication::Audio,
        ..OpusConfig::default()
    }
}

#[test]
fn sine_and_double_tone_roundtrip() {
    let cfg = AudioConfig::stereo(); // 48 kHz / 2ch / 20ms
    let frames = 25; // 500 ms
    let total = frames * cfg.samples_per_frame();
    let mono = tone_mono(&[(440.0, 0.4), (880.0, 0.2)], total, 0);
    let pcm = interleave(&[mono.clone(), mono.clone()]);

    let mut encoder = OpusEncoder::new(cfg, audio_64k()).expect("encoder");
    let mut decoder = OpusDecoder::new(cfg).expect("decoder");
    let packets = encode_frames(&mut encoder, cfg, &pcm);
    assert_eq!(packets.len(), frames);
    assert!(
        packets.iter().all(|p| !p.is_empty() && p.len() < 400),
        "64 kbps / 20 ms packets should be tens-to-hundreds of bytes"
    );
    let decoded = decode_frames(&mut decoder, cfg, &packets);
    assert_eq!(
        decoded.len(),
        pcm.len(),
        "25 × 20 ms frames must decode to exactly 25 × 960 samples/channel"
    );

    // 取左声道做延迟对齐后的质量评估。
    let original = channel(&pcm, 2, 0);
    let recovered = channel(&decoded, 2, 0);
    let (lag, corr) = best_lag(&original, &recovered, MAX_LAG);
    assert!(lag <= MAX_LAG, "codec delay {lag} exceeds {MAX_LAG}");
    let snr = snr_db(&original, &recovered, lag);
    let in_rms = rms(&original);
    let out_rms = rms(&recovered);
    eprintln!(
        "25-frame double tone: lag={lag}, corr={corr:.4}, snr={snr:.2} dB, \
         in_rms={in_rms:.1}, out_rms={out_rms:.1}"
    );
    assert!(
        corr > 0.95,
        "double-tone correlation too low: {corr:.4} (lag {lag})"
    );
    assert!(snr > 15.0, "double-tone SNR too low: {snr:.2} dB");
    assert!(
        in_rms > 5_000.0 && (0.8..=1.2).contains(&(out_rms / in_rms)),
        "decoded energy off: in_rms={in_rms:.1}, out_rms={out_rms:.1}"
    );

    // 单帧（20 ms）也能独立往返；首帧含 codec lookahead，能量略低是正常的。
    let single = tone_mono(&[(440.0, 0.4), (880.0, 0.2)], cfg.samples_per_frame(), 0);
    let single_pcm = interleave(&[single.clone(), single.clone()]);
    let frame = PcmFrame::new(cfg, single_pcm).expect("20 ms stereo frame");
    assert_eq!(frame.len(), 1_920);
    assert_eq!(frame.duration().as_millis(), 20);
    let mut encoder = OpusEncoder::new(cfg, audio_64k()).expect("encoder");
    let mut decoder = OpusDecoder::new(cfg).expect("decoder");
    let packet = encoder.encode_frame(&frame).expect("encode frame");
    assert!(!packet.is_empty());
    let decoded = decoder
        .decode(Some(&packet), cfg.samples_per_frame())
        .expect("decode frame");
    assert_eq!(decoded.len(), frame.len());
    let recovered = channel(&decoded, 2, 0);
    let (lag, corr) = best_lag(&single, &recovered, MAX_LAG);
    let snr = snr_db(&single, &recovered, lag);
    eprintln!(
        "single 20 ms frame: lag={lag}, corr={corr:.4}, snr={snr:.2} dB, \
         rms_ratio={:.2}",
        rms(&recovered) / rms(&single)
    );
    assert!(
        corr > 0.9,
        "single-frame correlation too low: {corr:.4} (lag {lag})"
    );
    assert!(snr > 8.0, "single-frame SNR too low: {snr:.2} dB");
    let ratio = rms(&recovered) / rms(&single);
    assert!(
        (0.5..=1.2).contains(&ratio),
        "single-frame energy ratio out of range: {ratio:.2}"
    );
}

#[test]
fn stereo_channels_stay_independent() {
    let cfg = AudioConfig::stereo();
    let frames = 20;
    let total = frames * cfg.samples_per_frame();
    let left = tone_mono(&[(440.0, 0.4)], total, 0);
    let right = tone_mono(&[(1_320.0, 0.4)], total, 0);
    let pcm = interleave(&[left.clone(), right.clone()]);

    let mut encoder = OpusEncoder::new(cfg, audio_64k()).expect("encoder");
    let mut decoder = OpusDecoder::new(cfg).expect("decoder");
    let packets = encode_frames(&mut encoder, cfg, &pcm);
    let decoded = decode_frames(&mut decoder, cfg, &packets);

    let decoded_left = channel(&decoded, 2, 0);
    let decoded_right = channel(&decoded, 2, 1);
    assert_ne!(
        decoded_left, decoded_right,
        "left/right must not be collapsed into one channel"
    );

    let (lag_l, corr_l) = best_lag(&left, &decoded_left, MAX_LAG);
    let (lag_r, corr_r) = best_lag(&right, &decoded_right, MAX_LAG);
    // 交叉相关：左声道原始信号 vs 解码右声道。
    let (_, cross_lr) = best_lag(&left, &decoded_right, MAX_LAG);
    assert!(
        corr_l > 0.95,
        "left channel correlation too low: {corr_l:.4} (lag {lag_l})"
    );
    assert!(
        corr_r > 0.95,
        "right channel correlation too low: {corr_r:.4} (lag {lag_r})"
    );
    eprintln!(
        "stereo L/R: corr_l={corr_l:.4} (lag {lag_l}), corr_r={corr_r:.4} (lag {lag_r}), \
         cross={cross_lr:.4}"
    );
    assert!(
        cross_lr < 0.3,
        "left signal leaked into right channel: cross corr {cross_lr:.4}"
    );
}

#[test]
fn frame_boundaries_align_with_20ms_grid() {
    let cfg = AudioConfig::mono();
    let frames = 12usize;
    // 每帧一个不同频率：只有帧边界对齐，逐帧相关性才会高。
    let mut pcm = Vec::new();
    for f in 0..frames {
        let freq = 300.0 + 170.0 * f as f32;
        pcm.extend(tone_mono(&[(freq, 0.5)], cfg.samples_per_frame(), f * 960));
    }
    assert_eq!(pcm.len(), frames * 960);

    let mut encoder = OpusEncoder::new(cfg, audio_64k()).expect("encoder");
    let mut decoder = OpusDecoder::new(cfg).expect("decoder");
    let packets = encode_frames(&mut encoder, cfg, &pcm);
    assert_eq!(packets.len(), frames);

    let mut decoded_frames = Vec::new();
    for packet in &packets {
        let frame = decoder
            .decode(Some(packet), cfg.samples_per_frame())
            .expect("decode 20 ms packet");
        assert_eq!(
            frame.len(),
            960,
            "each 20 ms packet must decode to exactly 960 samples/channel"
        );
        decoded_frames.push(frame);
    }
    let decoded: Vec<i16> = decoded_frames.iter().flatten().copied().collect();
    assert_eq!(decoded.len(), pcm.len());

    let (lag, corr) = best_lag(&pcm, &decoded, MAX_LAG);
    assert!(
        lag <= MAX_LAG && corr > 0.95,
        "stream alignment off: lag={lag}, corr={corr:.4}"
    );
    // 逐帧检查：解码帧 f 的后 960-lag 个样本应与原始帧 f 的前 960-lag 个样本对齐。
    for f in 0..frames {
        let original = &pcm[f * 960..(f + 1) * 960 - lag];
        let recovered = &decoded_frames[f][lag..];
        let frame_corr = pearson(original, recovered);
        assert!(
            frame_corr > 0.9,
            "frame {f} misaligned: correlation {frame_corr:.4} at lag {lag}"
        );
    }

    // 编码器拒绝非整帧输入（不悄悄缓存 / 截断）。
    assert!(matches!(
        encoder.encode(&pcm[..959]),
        Err(AudioError::InvalidFrameSize {
            expected: 960,
            got: 959
        })
    ));
    assert!(matches!(
        encoder.encode(&pcm[..961]),
        Err(AudioError::InvalidFrameSize {
            expected: 960,
            got: 961
        })
    ));

    // 帧格式与编码器不一致时 encode_frame 返回 ConfigMismatch。
    let mono_frame = PcmFrame::new(AudioConfig::mono(), pcm[..960].to_vec()).expect("mono frame");
    let mut stereo_encoder = OpusEncoder::new(AudioConfig::stereo(), audio_64k()).expect("encoder");
    assert!(matches!(
        stereo_encoder.encode_frame(&mono_frame),
        Err(AudioError::ConfigMismatch { .. })
    ));
}

#[test]
fn plc_handles_loss_without_panic_and_resyncs() {
    let cfg = AudioConfig::mono();
    let frames = 12usize;
    let pcm = tone_mono(&[(440.0, 0.4), (880.0, 0.2)], frames * 960, 0);
    let mut encoder = OpusEncoder::new(cfg, audio_64k()).expect("encoder");
    let packets = encode_frames(&mut encoder, cfg, &pcm);

    // 正常解码的参考帧。
    let mut clean_decoder = OpusDecoder::new(cfg).expect("decoder");
    let clean: Vec<Vec<i16>> = packets
        .iter()
        .map(|p| {
            clean_decoder
                .decode(Some(p), cfg.samples_per_frame())
                .expect("clean decode")
        })
        .collect();

    // 全新解码器先来一次 PLC：不 panic，输出静音。
    let mut fresh = OpusDecoder::new(cfg).expect("decoder");
    let initial = fresh
        .decode(None, cfg.samples_per_frame())
        .expect("initial PLC");
    assert_eq!(initial.len(), 960);
    assert!(
        rms(&initial) < 1.0,
        "PLC before any packet should be silence, rms={:.2}",
        rms(&initial)
    );

    // 前 5 帧正常 → 连续丢 3 帧（PLC）→ 第 8 帧恢复。
    let mut decoder = OpusDecoder::new(cfg).expect("decoder");
    let mut loss_frames: Vec<Vec<i16>> = Vec::new();
    for packet in &packets[..5] {
        loss_frames.push(
            decoder
                .decode(Some(packet), cfg.samples_per_frame())
                .expect("decode"),
        );
    }
    let mut plc_rms = Vec::new();
    for _ in 0..3 {
        let concealed = decoder
            .decode(None, cfg.samples_per_frame())
            .expect("PLC must not panic or error");
        assert_eq!(concealed.len(), 960, "PLC must emit one 20 ms frame");
        plc_rms.push(rms(&concealed));
        loss_frames.push(concealed);
    }
    assert!(
        plc_rms[0] > plc_rms[1] && plc_rms[1] > plc_rms[2] && plc_rms[0] > 500.0,
        "consecutive PLC should decay smoothly: {plc_rms:?}"
    );
    assert!(
        plc_rms[2] > 0.0,
        "PLC should still produce decaying energy, not all zeros: {plc_rms:?}"
    );

    // 丢包后继续正常解码：2 帧内重新对齐（与 clean 参考做相关）。
    for packet in &packets[8..] {
        let decoded = decoder
            .decode(Some(packet), cfg.samples_per_frame())
            .expect("decode after loss");
        assert_eq!(decoded.len(), 960);
        loss_frames.push(decoded);
    }
    let first_loss_corr = pearson(&loss_frames[5], &clean[5]);
    assert!(
        first_loss_corr > 0.8,
        "first PLC frame should extrapolate the tone, corr={first_loss_corr:.4}"
    );
    let resync_corr = pearson(&loss_frames[10], &clean[10]);
    assert!(
        resync_corr > 0.9,
        "decoder failed to resync after losses, corr={resync_corr:.4}"
    );

    // `Some(&[])` 与 `None` 等价（都表示丢包）。
    let mut dec_a = OpusDecoder::new(cfg).expect("decoder");
    let mut dec_b = OpusDecoder::new(cfg).expect("decoder");
    for packet in &packets[..5] {
        dec_a.decode(Some(packet), 960).expect("decode");
        dec_b.decode(Some(packet), 960).expect("decode");
    }
    let none_plc = dec_a.decode(None, 960).expect("PLC");
    let empty_plc = dec_b.decode(Some(&[]), 960).expect("PLC via empty slice");
    assert_eq!(none_plc, empty_plc, "None and Some(&[]) must both mean PLC");
}

#[test]
fn bitrate_controls_size_and_quality() {
    let cfg = AudioConfig::stereo();
    let frames = 50usize; // 1 s
    let noise = noise_mono(frames * 960, 0x1234_5678);
    let pcm = interleave(&[noise.clone(), noise.clone()]);

    let mut results = Vec::new();
    for bitrate in [16_000u32, 64_000, 128_000] {
        let opus_config = OpusConfig {
            bitrate,
            fec: false,
            packet_loss_perc: 0,
            application: OpusApplication::Audio,
            ..OpusConfig::default()
        };
        let mut encoder = OpusEncoder::new(cfg, opus_config).expect("encoder");
        let mut decoder = OpusDecoder::new(cfg).expect("decoder");
        let packets = encode_frames(&mut encoder, cfg, &pcm);
        assert_eq!(packets.len(), frames);
        let total_bytes: usize = packets.iter().map(Vec::len).sum();
        let avg_bytes = total_bytes as f64 / frames as f64;
        let decoded = decode_frames(&mut decoder, cfg, &packets);
        let original = channel(&pcm, 2, 0);
        let recovered = channel(&decoded, 2, 0);
        let (lag, corr) = best_lag(&original, &recovered, MAX_LAG);
        let snr = snr_db(&original, &recovered, lag);
        results.push((bitrate, avg_bytes, corr, snr));
    }

    let (_, avg_16, corr_16, snr_16) = results[0];
    let (_, avg_64, corr_64, snr_64) = results[1];
    let (_, avg_128, corr_128, snr_128) = results[2];
    eprintln!(
        "bitrate sweep: 16k avg={avg_16:.1}B corr={corr_16:.3} snr={snr_16:.2}dB | \
         64k avg={avg_64:.1}B corr={corr_64:.3} snr={snr_64:.2}dB | \
         128k avg={avg_128:.1}B corr={corr_128:.3} snr={snr_128:.2}dB"
    );

    // 1) 平均包长接近目标码率（20 ms/帧：bitrate × 0.02 / 8 字节），并随码率单调增长。
    for (bitrate, avg) in [(16_000u32, avg_16), (64_000, avg_64), (128_000, avg_128)] {
        let target = f64::from(bitrate) * 0.020 / 8.0;
        let ratio = avg / target;
        assert!(
            (0.5..=1.5).contains(&ratio),
            "{bitrate} bps: avg {avg:.1}B is far from target {target:.1}B (ratio {ratio:.2})"
        );
    }
    assert!(
        avg_16 < avg_64 && avg_64 < avg_128,
        "packet size must grow with bitrate: {avg_16:.1} / {avg_64:.1} / {avg_128:.1}"
    );
    assert!(
        avg_64 > avg_16 * 2.0,
        "64k should be much larger than 16k: {avg_16:.1} vs {avg_64:.1}"
    );
    assert!(
        avg_128 > avg_64 * 1.5,
        "128k should be clearly larger than 64k: {avg_64:.1} vs {avg_128:.1}"
    );

    // 2) 宽带噪声下质量随码率提升（SNR 与相关性均单调）。
    assert!(
        corr_16 < corr_64 && corr_64 < corr_128,
        "correlation should grow with bitrate: {corr_16:.3} / {corr_64:.3} / {corr_128:.3}"
    );
    assert!(
        corr_64 > corr_16 + 0.2 && corr_128 > corr_64 + 0.1,
        "correlation gains too small: {corr_16:.3} / {corr_64:.3} / {corr_128:.3}"
    );
    assert!(
        snr_16 < snr_64 && snr_64 < snr_128,
        "SNR should grow with bitrate: {snr_16:.2} / {snr_64:.2} / {snr_128:.2} dB"
    );
    assert!(
        snr_64 > snr_16 + 1.0 && snr_128 > snr_64 + 2.0 && snr_128 > 3.0,
        "SNR gains too small: {snr_16:.2} / {snr_64:.2} / {snr_128:.2} dB"
    );

    // 3) 运行时 set_bitrate：16k → 128k 后平均包长明显增大，且配置同步更新。
    let mut encoder = OpusEncoder::new(
        cfg,
        OpusConfig {
            bitrate: 16_000,
            fec: false,
            packet_loss_perc: 0,
            application: OpusApplication::Audio,
            ..OpusConfig::default()
        },
    )
    .expect("encoder");
    let small: usize = encode_frames(&mut encoder, cfg, &pcm[..20 * 1_920])
        .iter()
        .map(Vec::len)
        .sum();
    encoder.set_bitrate(128_000).expect("set_bitrate");
    assert_eq!(encoder.opus_config().bitrate, 128_000);
    let large: usize = encode_frames(&mut encoder, cfg, &pcm[20 * 1_920..40 * 1_920])
        .iter()
        .map(Vec::len)
        .sum();
    assert!(
        large > small * 2,
        "set_bitrate(128k) should increase output size: 16k total={small}B, 128k total={large}B"
    );
    assert!(
        matches!(encoder.set_bitrate(0), Err(AudioError::InvalidBitrate(0))),
        "set_bitrate must validate"
    );
    assert_eq!(
        encoder.opus_config().bitrate,
        128_000,
        "failed set_bitrate must not change config"
    );
}

#[test]
fn fec_recovers_lost_frame() {
    let cfg = AudioConfig::mono();
    let frames = 12usize;
    // 每帧换频率：PLC 难以猜中下一帧，FEC 携带的 LBRR 数据才能恢复。
    let mut pcm_frames = Vec::new();
    for f in 0..frames {
        let freq = 300.0 + 170.0 * f as f32;
        pcm_frames.push(tone_mono(&[(freq, 0.5)], 960, f * 960));
    }
    let pcm: Vec<i16> = pcm_frames.iter().flatten().copied().collect();
    let lost = 7usize;

    let fec_on = OpusConfig {
        bitrate: 32_000,
        fec: true,
        packet_loss_perc: 25,
        ..OpusConfig::default()
    };
    let mut encoder = OpusEncoder::new(cfg, fec_on).expect("encoder");
    let packets = encode_frames(&mut encoder, cfg, &pcm);

    // clean 参考：正常解码全部包。
    let mut clean_decoder = OpusDecoder::new(cfg).expect("decoder");
    let clean: Vec<Vec<i16>> = packets
        .iter()
        .map(|p| clean_decoder.decode(Some(p), 960).expect("clean decode"))
        .collect();

    // PLC 与 FEC 是两条互斥的恢复路径：各自需要一个从同一状态出发的解码器
    //（真实使用中丢包时二选一，不能先 PLC 再对同一解码器做 FEC）。
    let mut plc_decoder = OpusDecoder::new(cfg).expect("decoder");
    let mut fec_decoder = OpusDecoder::new(cfg).expect("decoder");
    for packet in &packets[..lost] {
        plc_decoder.decode(Some(packet), 960).expect("decode");
        fec_decoder.decode(Some(packet), 960).expect("decode");
    }
    // 第 7 帧丢失：PLC 输出 vs 用第 8 帧 FEC 恢复。
    let plc = plc_decoder.decode(None, 960).expect("PLC");
    let fec = fec_decoder
        .decode_fec(&packets[lost + 1], 960)
        .expect("FEC decode");
    let next = fec_decoder
        .decode(Some(&packets[lost + 1]), 960)
        .expect("decode next frame");
    assert_eq!(plc.len(), 960);
    assert_eq!(fec.len(), 960);
    assert_eq!(next.len(), 960);
    assert_ne!(fec, plc, "FEC recovery must differ from PLC");

    let plc_corr = pearson(&plc, &clean[lost]);
    let fec_corr = pearson(&fec, &clean[lost]);
    let fec_snr = snr_db(&clean[lost], &fec, 0);
    let plc_snr = snr_db(&clean[lost], &plc, 0);
    let next_corr = pearson(&next, &clean[lost + 1]);
    eprintln!(
        "FEC: plc corr={plc_corr:.3} snr={plc_snr:.2}dB | fec corr={fec_corr:.3} \
         snr={fec_snr:.2}dB | next corr={next_corr:.3}"
    );
    assert!(
        fec_corr > 0.9,
        "FEC-recovered frame should match clean decode: corr={fec_corr:.4}"
    );
    assert!(
        fec_corr > plc_corr + 0.25,
        "FEC should clearly beat PLC: fec={fec_corr:.4}, plc={plc_corr:.4}"
    );
    assert!(
        fec_snr > 8.0 && fec_snr > plc_snr + 5.0,
        "FEC SNR should clearly beat PLC: fec={fec_snr:.2}dB, plc={plc_snr:.2}dB"
    );
    assert!(
        next_corr > 0.9,
        "frame after the lost one must still decode correctly: corr={next_corr:.4}"
    );

    // 对照：关闭 FEC 时没有 LBRR 数据，decode_fec 退化为 PLC，相关性明显更低。
    let fec_off = OpusConfig {
        fec: false,
        ..fec_on
    };
    let mut encoder = OpusEncoder::new(cfg, fec_off).expect("encoder");
    let packets_off = encode_frames(&mut encoder, cfg, &pcm);
    let mut clean_decoder = OpusDecoder::new(cfg).expect("decoder");
    let clean_off: Vec<Vec<i16>> = packets_off
        .iter()
        .map(|p| clean_decoder.decode(Some(p), 960).expect("clean decode"))
        .collect();
    let mut plc_decoder = OpusDecoder::new(cfg).expect("decoder");
    let mut fec_decoder = OpusDecoder::new(cfg).expect("decoder");
    for packet in &packets_off[..lost] {
        plc_decoder.decode(Some(packet), 960).expect("decode");
        fec_decoder.decode(Some(packet), 960).expect("decode");
    }
    let plc_off = plc_decoder.decode(None, 960).expect("PLC");
    let fec_off_out = fec_decoder
        .decode_fec(&packets_off[lost + 1], 960)
        .expect("decode_fec falls back to PLC");
    let corr_off = pearson(&fec_off_out, &clean_off[lost]);
    assert!(
        corr_off < 0.7,
        "without FEC, decode_fec should fall back to PLC: corr={corr_off:.4}"
    );
    assert!(
        fec_corr > corr_off + 0.3,
        "enabled FEC should beat disabled FEC: on={fec_corr:.4}, off={corr_off:.4}"
    );
    assert_eq!(plc_off.len(), 960);

    // 空包不能做 FEC 恢复。
    assert!(matches!(
        fec_decoder.decode_fec(&[], 960),
        Err(AudioError::EmptyFecPacket)
    ));
}

#[test]
fn dtx_shrinks_silence_packets() {
    let cfg = AudioConfig::mono();
    let silent = vec![0i16; 960];
    let frames = 30usize;

    let mut plain = OpusEncoder::new(
        cfg,
        OpusConfig {
            bitrate: 32_000,
            dtx: false,
            ..OpusConfig::default()
        },
    )
    .expect("encoder");
    let plain_sizes: Vec<usize> = (0..frames)
        .map(|_| plain.encode(&silent).expect("encode silence").len())
        .collect();
    assert!(
        !plain.in_dtx().expect("in_dtx"),
        "dtx=false must never report in-DTX"
    );
    let plain_last10: usize = plain_sizes[20..].iter().sum();
    assert!(
        plain_last10 > 150,
        "non-DTX silence should keep sending normal-size packets: {plain_last10}B / 10 frames"
    );

    let mut dtx = OpusEncoder::new(
        cfg,
        OpusConfig {
            bitrate: 32_000,
            dtx: true,
            ..OpusConfig::default()
        },
    )
    .expect("encoder");
    let dtx_packets: Vec<Vec<u8>> = (0..frames)
        .map(|_| dtx.encode(&silent).expect("encode silence"))
        .collect();
    let dtx_sizes: Vec<usize> = dtx_packets.iter().map(Vec::len).collect();
    assert!(
        dtx.in_dtx().expect("in_dtx"),
        "DTX encoder should be in DTX after 30 silent frames"
    );
    let dtx_last10: usize = dtx_sizes[20..].iter().sum();
    assert!(
        dtx_sizes[20..].iter().all(|&len| len <= 2),
        "DTX silence packets should shrink to ~1 byte: {:?}",
        &dtx_sizes[20..]
    );
    assert!(
        dtx_last10 * 5 < plain_last10,
        "DTX should cut silence bytes by >5x: dtx={dtx_last10}B, plain={plain_last10}B"
    );

    // 1 字节的 DTX 包也能被解码成完整 20 ms 帧（不 panic）。
    let mut decoder = OpusDecoder::new(cfg).expect("decoder");
    for packet in &dtx_packets[20..] {
        let frame = decoder
            .decode(Some(packet), cfg.samples_per_frame())
            .expect("decode DTX packet");
        assert_eq!(frame.len(), 960);
    }
}

#[test]
fn invalid_arguments_are_rejected() {
    // 构造参数校验。
    assert!(matches!(
        OpusEncoder::new(AudioConfig::new(44_100, 2, 20), OpusConfig::default()),
        Err(AudioError::UnsupportedSampleRate(44_100))
    ));
    assert!(matches!(
        OpusDecoder::new(AudioConfig::new(48_000, 3, 20)),
        Err(AudioError::UnsupportedChannels(3))
    ));
    assert!(matches!(
        OpusEncoder::new(
            AudioConfig::default(),
            OpusConfig {
                bitrate: 0,
                ..OpusConfig::default()
            }
        ),
        Err(AudioError::InvalidBitrate(0))
    ));
    assert!(matches!(
        OpusEncoder::new(
            AudioConfig::default(),
            OpusConfig {
                complexity: 11,
                ..OpusConfig::default()
            }
        ),
        Err(AudioError::InvalidComplexity(11))
    ));
    assert!(matches!(
        OpusEncoder::new(
            AudioConfig::default(),
            OpusConfig {
                packet_loss_perc: 101,
                ..OpusConfig::default()
            }
        ),
        Err(AudioError::InvalidPacketLoss(101))
    ));
    assert!(matches!(
        PcmFrame::new(AudioConfig::stereo(), vec![0; 1_919]),
        Err(AudioError::InvalidFrameSize {
            expected: 1_920,
            got: 1_919
        })
    ));

    let cfg = AudioConfig::stereo();
    let mut encoder = OpusEncoder::new(cfg, audio_64k()).expect("encoder");
    let mut decoder = OpusDecoder::new(cfg).expect("decoder");

    // 编码输入长度错误。
    assert!(matches!(
        encoder.encode(&[0i16; 10]),
        Err(AudioError::InvalidFrameSize {
            expected: 1_920,
            got: 10
        })
    ));
    // 解码输出长度错误。
    assert!(matches!(
        decoder.decode(None, 0),
        Err(AudioError::InvalidOutputLength {
            samples_per_channel: 0,
            ..
        })
    ));
    assert!(matches!(
        decoder.decode(None, 5_761),
        Err(AudioError::InvalidOutputLength {
            samples_per_channel: 5_761,
            ..
        })
    ));
    // decode_into：缓冲区长度不是声道数整数倍。
    assert!(matches!(
        decoder.decode_into(None, &mut [0i16; 3]),
        Err(AudioError::InvalidOutputBuffer { len: 3, .. })
    ));
    assert!(matches!(
        decoder.decode_into(None, &mut []),
        Err(AudioError::InvalidOutputBuffer { len: 0, .. })
    ));
    // 损坏的包 → libopus 错误，而不是 panic。
    assert!(matches!(
        decoder.decode(Some(&[0xFF, 0xFF, 0xFF]), 960),
        Err(AudioError::Opus { .. })
    ));
    assert!(matches!(
        decoder.decode_fec(&[], 960),
        Err(AudioError::EmptyFecPacket)
    ));

    // 合法的 decode_into 返回实际每声道样本数。
    let pcm = vec![0i16; 1_920];
    let packet = encoder.encode(&pcm).expect("encode silence");
    let mut out = vec![0i16; 1_920];
    let samples = decoder
        .decode_into(Some(&packet), &mut out)
        .expect("decode_into");
    assert_eq!(samples, 960);
    // 用更大的输出缓冲区也返回实际帧长（而不是填满）。
    let mut big = vec![0i16; 2 * 1_920];
    let samples = decoder
        .decode_into(Some(&packet), &mut big)
        .expect("decode_into big buffer");
    assert_eq!(samples, 960);

    // reset 后仍可继续使用。
    encoder.reset().expect("encoder reset");
    decoder.reset().expect("decoder reset");
    let packet = encoder.encode(&pcm).expect("encode after reset");
    assert_eq!(
        decoder
            .decode(Some(&packet), cfg.samples_per_frame())
            .expect("decode after reset")
            .len(),
        1_920
    );
}
