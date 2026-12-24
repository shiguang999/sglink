// SPDX-License-Identifier: AGPL-3.0-or-later
//! `AudioPipe`（`PcmFrame ↔ Opus 包`）与「采集 → 分帧 → Opus → 队列 → 播放」衔接的
//! 离线集成测试（合成 PCM，不需要音频设备）。
//!
//! | 用例 | 覆盖 |
//! |---|---|
//! | `audio_pipe_roundtrips_stereo_frames` | 25 帧 440+880 Hz 立体声：`encode_frame` → `decode` → `PcmFrame`；延迟对齐、相关性、SNR |
//! | `audio_pipe_plc_and_short_packet_padding` | `decode(None)` / `conceal()` PLC 完整一帧；`decode_packet(&[])` → `EmptyFecPacket`；10 ms 短包解码后用静音补齐到 20 ms 帧 |
//! | `audio_pipe_reset_and_bitrate_control` | `set_bitrate` 生效（包变大）、`reset` 后继续可用 |
//! | `capture_chunking_to_opus_to_playback_queue` | `FrameChunker` 任意块 → 整帧 → `AudioPipe` → `PcmQueue` 播放队列 → 解出 PCM 与原始信号相关 |

mod common;

use common::{MAX_LAG, best_lag, interleave, snr_db, tone_mono};
use sglink_audio::{
    AudioConfig, AudioError, AudioPipe, FrameChunker, OpusConfig, OpusEncoder, OverflowPolicy,
    PcmFrame, PcmQueue,
};

fn stereo_pcm(frames: usize) -> Vec<i16> {
    let cfg = AudioConfig::stereo();
    let mono = tone_mono(
        &[(440.0, 0.4), (880.0, 0.2)],
        frames * cfg.samples_per_frame(),
        0,
    );
    interleave(&[mono.clone(), mono])
}

#[test]
fn audio_pipe_roundtrips_stereo_frames() {
    let cfg = AudioConfig::stereo();
    let frame_count = 25; // 500 ms
    let pcm = stereo_pcm(frame_count);
    let mut pipe = AudioPipe::new(cfg, OpusConfig::default()).expect("AudioPipe");
    assert_eq!(pipe.config(), cfg);

    let mut decoded_pcm = Vec::with_capacity(pcm.len());
    let mut packets = Vec::with_capacity(frame_count);
    for (index, chunk) in pcm
        .chunks_exact(cfg.samples_per_frame_interleaved())
        .enumerate()
    {
        let frame = PcmFrame::new(cfg, chunk.to_vec()).expect("PcmFrame");
        let packet = pipe
            .encode_frame(&frame)
            .unwrap_or_else(|error| panic!("encode frame {index}: {error}"));
        assert!(!packet.is_empty(), "frame {index} produced an empty packet");
        assert!(
            packet.len() < 400,
            "64 kbps stereo packet too large: {}",
            packet.len()
        );
        packets.push(packet.clone());

        let out = pipe
            .decode(Some(&packet))
            .unwrap_or_else(|error| panic!("decode frame {index}: {error}"));
        assert_eq!(out.config(), cfg, "decoded frame config");
        assert_eq!(out.len(), frame.len(), "decoded frame length");
        decoded_pcm.extend_from_slice(out.samples());
    }

    let (lag, corr) = best_lag(&pcm, &decoded_pcm, MAX_LAG);
    let snr = snr_db(&pcm, &decoded_pcm, lag);
    eprintln!("[pipe] stereo roundtrip: lag={lag} corr={corr:.4} snr={snr:.2} dB");
    assert!(lag <= MAX_LAG);
    assert!(corr > 0.9, "correlation too low: {corr:.4}");
    assert!(snr > 8.0, "SNR too low: {snr:.2} dB");

    // 帧数 / 包大小自洽。
    assert_eq!(packets.len(), frame_count);
    assert!(packets.iter().map(Vec::len).sum::<usize>() > 0);
}

#[test]
fn audio_pipe_plc_and_short_packet_padding() {
    let cfg = AudioConfig::mono();
    let mut pipe = AudioPipe::new(cfg, OpusConfig::default()).expect("AudioPipe");
    let frame =
        PcmFrame::new(cfg, tone_mono(&[(440.0, 0.5)], cfg.samples_per_frame(), 0)).expect("frame");
    let packet = pipe.encode_frame(&frame).expect("encode");

    // 正常解码。
    let normal = pipe.decode(Some(&packet)).expect("decode");
    assert_eq!(normal.config(), cfg);
    assert_eq!(normal.len(), frame.len());

    // 丢包：None / 空切片 → PLC，仍是一整帧 48 kHz / 20 ms。
    let plc_none = pipe.decode(None).expect("PLC via None");
    assert_eq!(plc_none.config(), cfg);
    assert_eq!(plc_none.len(), frame.len());
    let plc_empty = pipe.decode(Some(&[])).expect("PLC via empty slice");
    assert_eq!(plc_empty.len(), frame.len());
    // conceal() 是 None 的便捷入口（刷新解码器状态，不 panic）。
    let concealed = pipe.conceal().expect("conceal");
    assert_eq!(concealed.config(), cfg);
    assert_eq!(concealed.len(), frame.len());

    // decode_packet 拒绝空包；decode_fec 也拒绝空包。
    assert!(matches!(
        pipe.decode_packet(&[]),
        Err(AudioError::EmptyFecPacket)
    ));
    assert!(matches!(
        pipe.decode_fec(&[]),
        Err(AudioError::EmptyFecPacket)
    ));

    // 10 ms 短包 → 20 ms 的 AudioPipe 解码后用静音补齐到 960 样本/声道。
    let short_cfg = AudioConfig::new(48_000, 1, 10);
    let mut short_encoder =
        OpusEncoder::new(short_cfg, OpusConfig::default()).expect("10 ms encoder");
    let short_pcm = tone_mono(&[(440.0, 0.5)], short_cfg.samples_per_frame(), 0);
    let short_packet = short_encoder.encode(&short_pcm).expect("encode 10 ms");
    let mut pipe_20 =
        AudioPipe::new(AudioConfig::mono(), OpusConfig::default()).expect("pipe 20ms");
    let padded = pipe_20
        .decode(Some(&short_packet))
        .expect("decode short packet with 20 ms pipe");
    assert_eq!(padded.config(), AudioConfig::mono());
    assert_eq!(padded.len(), 960);
    assert!(
        padded.samples()[480..].iter().all(|&s| s == 0),
        "tail of a shorter packet must be zero-padded"
    );
    assert!(
        padded.samples()[..480].iter().any(|&s| s != 0),
        "decoded part of the short packet must not be silent"
    );
}

#[test]
fn audio_pipe_reset_and_bitrate_control() {
    let cfg = AudioConfig::mono();
    let frame = PcmFrame::new(
        cfg,
        tone_mono(&[(1_000.0, 0.5)], cfg.samples_per_frame(), 0),
    )
    .expect("frame");
    let mut pipe = AudioPipe::new(
        cfg,
        OpusConfig {
            bitrate: 16_000,
            ..OpusConfig::default()
        },
    )
    .expect("pipe");

    let before = pipe.encode_frame(&frame).expect("encode 16k");
    pipe.set_bitrate(128_000).expect("set_bitrate 128k");
    // 重建编码器状态对同一帧重新编码，高码率包明显更大。
    pipe.reset().expect("reset");
    let after = pipe.encode_frame(&frame).expect("encode 128k");
    eprintln!(
        "[pipe] bitrate 16k -> {} B, 128k -> {} B",
        before.len(),
        after.len()
    );
    assert!(
        after.len() > before.len(),
        "128 kbps packet ({}) should be larger than 16 kbps ({})",
        after.len(),
        before.len()
    );
    // 非法码率不改变当前配置。
    assert!(matches!(
        pipe.set_bitrate(0),
        Err(AudioError::InvalidBitrate(0))
    ));
    assert_eq!(pipe.encoder().opus_config().bitrate, 128_000);
    // reset 后仍可继续解码。
    let decoded = pipe.decode(Some(&after)).expect("decode after reset");
    assert_eq!(decoded.len(), frame.len());
}

#[test]
fn capture_chunking_to_opus_to_playback_queue() {
    // 模拟「采集回调给任意长度块 → 切成 20 ms 帧 → Opus → 远端解码 → 播放队列」。
    let cfg = AudioConfig::mono();
    let frame_count = 12; // 240 ms
    let pcm = tone_mono(
        &[(440.0, 0.4), (660.0, 0.2)],
        frame_count * cfg.samples_per_frame(),
        0,
    );

    // 用不整齐的块大小喂入（1 帧 + 37 样本、333 样本、…），跨块残留由 FrameChunker 处理。
    let mut chunker = FrameChunker::new(cfg).expect("chunker");
    let mut frames: Vec<Vec<i16>> = Vec::new();
    let mut offset = 0usize;
    let mut chunk_len = 997usize;
    while offset < pcm.len() {
        let end = (offset + chunk_len).min(pcm.len());
        chunker.push(&pcm[offset..end], &mut frames);
        offset = end;
        chunk_len = (chunk_len * 7 + 13) % 2_000 + 37;
    }
    assert_eq!(frames.len(), frame_count);
    assert!(frames.iter().all(|frame| frame.len() == 960));

    let mut encoder_pipe = AudioPipe::new(cfg, OpusConfig::default()).expect("encode pipe");
    let mut decoder_pipe = AudioPipe::new(cfg, OpusConfig::default()).expect("decode pipe");
    let mut queue = PcmQueue::new(cfg, frame_count + 4, OverflowPolicy::DropOldest).expect("queue");

    for (index, samples) in frames.iter().enumerate() {
        let frame = PcmFrame::new(cfg, samples.clone()).expect("PcmFrame");
        let packet = encoder_pipe.encode_frame(&frame).expect("encode");
        // 模拟接收端解码 → 入播放队列。
        let decoded = decoder_pipe
            .decode(Some(&packet))
            .unwrap_or_else(|error| panic!("decode frame {index}: {error}"));
        let report = queue
            .push(decoded.samples())
            .expect("enqueue decoded frame");
        assert_eq!(report.pushed_frames, 1);
        assert_eq!(report.dropped_frames, 0);
    }
    assert_eq!(queue.len_frames(), frame_count);

    // 播放回调按任意块大小出队（这里 512 样本一块），拼回整段 PCM。
    let mut played = Vec::with_capacity(queue.len_samples());
    let mut buffer = [0i16; 512];
    loop {
        let got = queue.pop(&mut buffer);
        if got == 0 {
            break;
        }
        played.extend_from_slice(&buffer[..got]);
    }
    assert_eq!(
        played.len(),
        pcm.len(),
        "queued frames should reconstruct the stream"
    );
    let (lag, corr) = best_lag(&pcm, &played, MAX_LAG);
    let snr = snr_db(&pcm, &played, lag);
    eprintln!("[pipe] capture->queue chain: lag={lag} corr={corr:.4} snr={snr:.2} dB");
    assert!(corr > 0.9, "pipeline correlation too low: {corr:.4}");
    assert!(snr > 8.0, "pipeline SNR too low: {snr:.2} dB");
}
