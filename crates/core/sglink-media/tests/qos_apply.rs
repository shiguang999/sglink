// SPDX-License-Identifier: AGPL-3.0-or-later
//! QoS ↔ 编码器联动（WP7g，不经 RTP）：默认 1080p30 画质优先配置 →
//! 连续差样本 → `QosAction::Downgrade` → `VideoEncoder::apply_qos_target` 重建 →
//! 下一帧为关键帧且可被 `VideoDecoder` 解码 → 恢复好样本 → 升档同样生效。
//!
//! 用真实 `VideoSettings::default().resolve()` 与 `VideoEncoderConfig::from_resolved`
//! 作为初始工作点，`QosController::from_resolved` 作为反馈控制器；反馈样本是合成的
//! `QosSample::congested()` / `QosSample::healthy()`（真实 RTC 统计回灌见 README 遗留）。

use sglink_media::{
    QosAction, QosConfig, QosController, QosSample, QosTarget, Resolution, VideoDecoder,
    VideoEncoder, VideoEncoderConfig, VideoSettings, YuvFrame,
};

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;

/// 解码亮度平面与参考帧的逐像素平均绝对误差。
fn luma_mae(expected: &YuvFrame, actual: &YuvFrame) -> f64 {
    assert_eq!(expected.y.len(), actual.y.len());
    let total: u64 = expected
        .y
        .iter()
        .zip(&actual.y)
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    total as f64 / expected.y.len() as f64
}

/// 编码一帧 → 断言为关键帧（重建后首帧）→ 解码校验尺寸/亮度/MAE → 返回帧序号。
fn encode_keyframe_and_decode(
    encoder: &mut VideoEncoder,
    decoder: &mut VideoDecoder,
    phase: u32,
    what: &str,
) -> u64 {
    let reference = YuvFrame::test_pattern(WIDTH, HEIGHT, phase);
    let packet = encoder
        .encode(&reference)
        .unwrap_or_else(|error| panic!("{what}: 编码失败: {error}"));
    assert!(
        packet.is_keyframe(),
        "{what}: 重建后下一帧必须是关键帧（带 SPS/PPS）"
    );
    assert!(!packet.is_empty(), "{what}: 关键帧码流不应为空");
    assert_eq!((packet.width, packet.height), (WIDTH as u32, HEIGHT as u32));

    let decoded = decoder
        .decode(&packet.data)
        .unwrap_or_else(|error| panic!("{what}: 解码失败: {error}"))
        .unwrap_or_else(|| panic!("{what}: 关键帧未解出"));
    assert_eq!(
        (decoded.width, decoded.height),
        (WIDTH, HEIGHT),
        "{what}: 解码尺寸"
    );
    assert_eq!(decoded.y.len(), WIDTH * HEIGHT);
    let min = decoded.y.iter().copied().min().expect("非空亮度平面");
    let max = decoded.y.iter().copied().max().expect("非空亮度平面");
    assert!(
        max - min > 32,
        "{what}: 亮度范围过窄（{min}..={max}），疑似空帧/纯色"
    );
    let mae = luma_mae(&reference, &decoded);
    assert!(mae < 20.0, "{what}: 亮度 MAE 过大: {mae:.2}");
    packet.frame_index
}

#[test]
fn qos_downgrade_then_upgrade_rebuilds_encoder_and_keeps_decoding() {
    // 1) 用户默认设置 → 初始工作点 1080p30 / 8.5 Mbps 目标 / 10 Mbps 上限。
    let resolved = VideoSettings::default().resolve();
    assert_eq!(resolved.resolution, Resolution::R1920x1080);
    assert_eq!(resolved.target_bitrate_bps, 8_500_000);
    let mut encoder =
        VideoEncoder::new(VideoEncoderConfig::from_resolved(&resolved)).expect("创建编码器");
    assert_eq!(
        (encoder.config().width, encoder.config().height),
        (WIDTH as u32, HEIGHT as u32)
    );
    assert_eq!(encoder.config().fps, 30);
    assert_eq!(encoder.config().bitrate_bps, 8_500_000);

    let mut qos = QosController::from_resolved(&resolved, QosConfig::default());
    let mut decoder = VideoDecoder::new().expect("创建解码器");

    // 初始工作点：首帧关键帧，解码器可解。
    let first_index = encode_keyframe_and_decode(&mut encoder, &mut decoder, 0, "初始帧");
    assert_eq!(first_index, 0, "首帧帧序号应为 0");

    // 2) 连续 3 个差样本（t=0/500/1000ms）→ 第 3 个触发降档：
    //    画质优先保留 1080p，30 → 15 FPS，目标码率 4.2 Mbps（15 FPS 预算）。
    let mut decision = qos.observe(&QosSample::congested(), 0);
    assert_eq!(decision.action, QosAction::Hold, "连坏 1/3 不降档");
    decision = qos.observe(&QosSample::congested(), 500);
    assert_eq!(decision.action, QosAction::Hold, "连坏 2/3 不降档");
    decision = qos.observe(&QosSample::congested(), 1_000);
    assert_eq!(
        decision.action,
        QosAction::Downgrade,
        "连续 3 个差样本应降一档"
    );
    assert_eq!(
        decision.target,
        QosTarget {
            resolution: Resolution::R1920x1080,
            fps: 15,
            target_bitrate_bps: 4_200_000,
        }
    );

    // 3) 把 QoS 目标交给编码器：帧率/码率变化 → 重建（OpenH264 无安全运行时 SetOption）。
    let rebuilt = encoder
        .apply_qos_target(decision.target)
        .expect("应用降档目标");
    assert!(rebuilt, "降档目标与当前配置不同，应重建编码器");
    assert_eq!(encoder.config().fps, 15);
    assert_eq!(encoder.config().bitrate_bps, 4_200_000);
    assert_eq!(
        (encoder.config().width, encoder.config().height),
        (WIDTH as u32, HEIGHT as u32),
        "画质优先降档保留 1080p 分辨率"
    );

    // 4) 重建后下一帧必须是关键帧，帧序号继续单调，解码器可解。
    let downgraded_index = encode_keyframe_and_decode(&mut encoder, &mut decoder, 1, "降档后");
    assert_eq!(
        downgraded_index,
        first_index + 1,
        "重建后帧序号应继续单调递增"
    );

    // 同一目标再次应用 → 无需重建（不会每帧都重置关键帧）。
    assert!(
        !encoder
            .apply_qos_target(decision.target)
            .expect("重复应用同一目标"),
        "目标未变化时不应重建编码器"
    );

    // 5) 恢复：连续好样本满 3 秒（1500→4500ms，且距上次调整 >= 1s 冷却）→ 升一档：
    //    15 → 30 FPS，目标码率 4.2M × 1.5 = 6.3 Mbps。
    assert_eq!(
        qos.observe(&QosSample::healthy(), 1_500).action,
        QosAction::Hold
    );
    assert_eq!(
        qos.observe(&QosSample::healthy(), 2_500).action,
        QosAction::Hold
    );
    assert_eq!(
        qos.observe(&QosSample::healthy(), 3_500).action,
        QosAction::Hold
    );
    let upgrade = qos.observe(&QosSample::healthy(), 4_500);
    assert_eq!(upgrade.action, QosAction::Upgrade, "好窗口满 3 秒应升一档");
    assert_eq!(upgrade.target.resolution, Resolution::R1920x1080);
    assert_eq!(upgrade.target.fps, 30);
    assert_eq!(upgrade.target.target_bitrate_bps, 6_300_000);

    assert!(
        encoder
            .apply_qos_target(upgrade.target)
            .expect("应用升档目标"),
        "升档目标应触发重建"
    );
    assert_eq!(encoder.config().fps, 30);
    assert_eq!(encoder.config().bitrate_bps, 6_300_000);
    let upgraded_index = encode_keyframe_and_decode(&mut encoder, &mut decoder, 2, "升档后");
    assert_eq!(
        upgraded_index,
        downgraded_index + 1,
        "升档重建后帧序号仍应连续递增"
    );
}
