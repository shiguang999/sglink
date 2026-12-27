// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-connect` 单测：用假探针与 tokio 暂停时钟确定性覆盖四级回落行为。
//!
//! 不访问真实网络、不真实 sleep：超时测试使用 `#[tokio::test(start_paused = true)]`。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;

/// 记录探针被调用的层级顺序。
///
/// `std::sync::Mutex` 只在同步方法里短暂加锁，不跨 `await` 持有。
#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<Level>>>);

impl Calls {
    fn new() -> Self {
        Self::default()
    }

    fn push(&self, level: Level) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(level);
    }

    fn snapshot(&self) -> Vec<Level> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// 假探针对某一级的脚本化行为。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// 立即成功。
    Succeed,
    /// 立即失败（附错误信息）。
    Fail(&'static str),
    /// 永不完成（模拟卡住的连接尝试，只能被超时取消）。
    Hang,
    /// 等待指定虚拟时间后成功（模拟慢速握手）。
    Delayed(Duration),
}

/// 构造一个记录调用顺序的假探针。
fn scripted_probe<F>(calls: Calls, step_for: F) -> impl Probe
where
    F: Fn(Level) -> Step + Send + Sync + 'static,
{
    move |level: Level| {
        let calls = calls.clone();
        let step = step_for(level);
        async move {
            calls.push(level);
            match step {
                Step::Succeed => Ok(()),
                Step::Fail(message) => Err(ProbeError::new(message)),
                Step::Hang => std::future::pending::<ProbeResult>().await,
                Step::Delayed(delay) => {
                    tokio::time::sleep(delay).await;
                    Ok(())
                }
            }
        }
    }
}

fn attempted_levels(report: &ConnectReport) -> Vec<Level> {
    report
        .attempts
        .iter()
        .map(|attempt| attempt.level)
        .collect()
}

// ---------------------------------------------------------------------------
// 配置 / 顺序 / 文案 / 元数据
// ---------------------------------------------------------------------------

#[test]
fn default_plan_is_l1_to_l4_with_v7_timeouts() {
    assert_eq!(
        Level::ALL,
        [Level::LanDirect, Level::P2p, Level::TcpRelay, Level::Turn]
    );
    assert_eq!(Level::COUNT, 4);

    let config = ConnectConfig::default();
    assert_eq!(config.plan(), Level::ALL.to_vec());
    assert_eq!(config.forced_level(), None);
    assert!(!config.is_disabled(Level::Turn));
    assert!(config.disabled_levels().is_empty());
    assert_eq!(config.timeout_for(Level::LanDirect), Duration::from_secs(2));
    assert_eq!(config.timeout_for(Level::P2p), Duration::from_secs(5));
    assert_eq!(config.timeout_for(Level::TcpRelay), Duration::from_secs(5));
    assert_eq!(config.timeout_for(Level::Turn), Duration::from_secs(8));
    assert_eq!(config.timeouts(), &LevelTimeouts::default());
    assert_eq!(ConnectConfig::new(), ConnectConfig::default());
}

#[test]
fn level_labels_and_metadata_match_v7() {
    assert_eq!(Level::LanDirect.label(), "局域网直连");
    assert_eq!(Level::P2p.label(), "P2P 直连");
    assert_eq!(Level::TcpRelay.label(), "TCP 中继");
    assert_eq!(Level::Turn.label(), "TURN 中继");
    assert_eq!(Level::LanDirect.to_string(), "局域网直连");
    assert_eq!(Level::P2p.to_string(), "P2P 直连");
    assert_eq!(Level::TcpRelay.to_string(), "TCP 中继");
    assert_eq!(Level::Turn.to_string(), "TURN 中继");

    assert!(Level::LanDirect.is_direct());
    assert!(Level::P2p.is_direct());
    assert!(!Level::TcpRelay.is_direct());
    assert!(!Level::Turn.is_direct());
    assert!(!Level::LanDirect.uses_server());
    assert!(!Level::P2p.uses_server());
    assert!(Level::TcpRelay.uses_server());
    assert!(Level::Turn.uses_server());

    assert!(Level::LanDirect.available_for_web());
    assert!(Level::P2p.available_for_web());
    assert!(!Level::TcpRelay.available_for_web());
    assert!(Level::Turn.available_for_web());

    assert_eq!(Level::LanDirect.default_port(), Some(9587));
    assert_eq!(Level::P2p.default_port(), None);
    assert_eq!(Level::TcpRelay.default_port(), Some(9585));
    assert_eq!(Level::Turn.default_port(), Some(9586));

    for (index, level) in Level::ALL.into_iter().enumerate() {
        assert_eq!(level.index(), index);
    }

    assert_eq!(AttemptOutcome::Succeeded.label(), "成功");
    assert_eq!(AttemptOutcome::Failed.label(), "失败");
    assert_eq!(AttemptOutcome::TimedOut.label(), "超时");
    assert!(AttemptOutcome::Succeeded.is_success());
    assert!(!AttemptOutcome::Failed.is_success());
    assert!(!AttemptOutcome::TimedOut.is_success());
}

#[test]
fn connection_state_labels() {
    assert_eq!(ConnectionState::Disconnected.label(), "未连接");
    assert_eq!(ConnectionState::Connecting.label(), "正在连接");
    assert_eq!(
        ConnectionState::Connected {
            level: Level::LanDirect
        }
        .label(),
        "局域网直连"
    );
    assert_eq!(
        ConnectionState::Connected { level: Level::P2p }.label(),
        "P2P 直连"
    );
    assert_eq!(
        ConnectionState::Connected {
            level: Level::TcpRelay
        }
        .label(),
        "TCP 中继"
    );
    assert_eq!(
        ConnectionState::Connected { level: Level::Turn }.label(),
        "TURN 中继"
    );
    assert_eq!(ConnectionState::Failed.label(), "连接失败");

    assert_eq!(
        ConnectionState::Connected { level: Level::P2p }.level(),
        Some(Level::P2p)
    );
    assert_eq!(ConnectionState::Failed.level(), None);
    assert_eq!(ConnectionState::Disconnected.level(), None);
    assert!(ConnectionState::Connected { level: Level::Turn }.is_connected());
    assert!(!ConnectionState::Connecting.is_connected());
    assert!(!ConnectionState::Failed.is_connected());
}

// ---------------------------------------------------------------------------
// 四级各自成功 + 逐级失败降级 + 成功即停
// ---------------------------------------------------------------------------

#[tokio::test]
async fn l1_success_stops_immediately() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |_| Step::Succeed);

    let report = connect_with(&probe, &ConnectConfig::default()).await;

    assert_eq!(report.final_level, Some(Level::LanDirect));
    assert_eq!(report.final_level_label(), Some("局域网直连"));
    assert_eq!(report.status_text(), "局域网直连");
    assert!(report.is_connected());
    // 成功即停：L2/L3/L4 的探针一次都不能被调用。
    assert_eq!(calls.snapshot(), vec![Level::LanDirect]);
    assert_eq!(attempted_levels(&report), vec![Level::LanDirect]);
    assert_eq!(report.attempts.len(), 1);
    assert_eq!(report.attempts[0].outcome, AttemptOutcome::Succeeded);
    assert!(report.attempts[0].is_success());
    assert_eq!(report.attempts[0].elapsed_ms, 0);
    assert_eq!(report.attempts[0].detail, None);
    assert_eq!(report.elapsed_ms, 0);
    assert_eq!(report.last_attempt(), Some(&report.attempts[0]));
}

#[tokio::test]
async fn l2_success_after_l1_failure() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |level| match level {
        Level::LanDirect => Step::Fail("no peer on LAN"),
        _ => Step::Succeed,
    });

    let report = connect_with(&probe, &ConnectConfig::default()).await;

    assert_eq!(report.final_level, Some(Level::P2p));
    assert_eq!(report.status_text(), "P2P 直连");
    // 成功即停：L3/L4 不尝试。
    assert_eq!(calls.snapshot(), vec![Level::LanDirect, Level::P2p]);
    assert_eq!(
        attempted_levels(&report),
        vec![Level::LanDirect, Level::P2p]
    );
    assert_eq!(report.attempts.len(), 2);
    assert_eq!(report.attempts[0].outcome, AttemptOutcome::Failed);
    assert_eq!(report.attempts[0].detail.as_deref(), Some("no peer on LAN"));
    assert_eq!(report.attempts[1].outcome, AttemptOutcome::Succeeded);
    assert_eq!(report.attempts[1].detail, None);
}

#[tokio::test]
async fn l3_success_after_l1_l2_failures() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |level| match level {
        Level::LanDirect | Level::P2p => Step::Fail("unreachable"),
        _ => Step::Succeed,
    });

    let report = connect_with(&probe, &ConnectConfig::default()).await;

    assert_eq!(report.final_level, Some(Level::TcpRelay));
    assert_eq!(report.status_text(), "TCP 中继");
    // 成功即停：L4 不尝试。
    assert_eq!(
        calls.snapshot(),
        vec![Level::LanDirect, Level::P2p, Level::TcpRelay]
    );
    assert_eq!(
        attempted_levels(&report),
        vec![Level::LanDirect, Level::P2p, Level::TcpRelay]
    );
    assert!(
        report.attempts[..2]
            .iter()
            .all(|attempt| attempt.outcome == AttemptOutcome::Failed)
    );
    assert_eq!(report.attempts[2].outcome, AttemptOutcome::Succeeded);
    assert_eq!(report.attempts[2].level, Level::TcpRelay);
}

#[tokio::test]
async fn l4_success_after_three_failures() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |level| match level {
        Level::Turn => Step::Succeed,
        _ => Step::Fail("blocked"),
    });

    let report = connect_with(&probe, &ConnectConfig::default()).await;

    assert_eq!(report.final_level, Some(Level::Turn));
    assert_eq!(report.status_text(), "TURN 中继");
    assert_eq!(calls.snapshot(), Level::ALL.to_vec());
    assert_eq!(attempted_levels(&report), Level::ALL.to_vec());
    assert_eq!(
        report
            .attempts
            .iter()
            .map(|attempt| attempt.outcome)
            .collect::<Vec<_>>(),
        vec![
            AttemptOutcome::Failed,
            AttemptOutcome::Failed,
            AttemptOutcome::Failed,
            AttemptOutcome::Succeeded
        ]
    );
    assert_eq!(
        report.last_attempt().map(|attempt| attempt.level),
        Some(Level::Turn)
    );
}

// ---------------------------------------------------------------------------
// 全失败 / 超时降级
// ---------------------------------------------------------------------------

#[tokio::test]
async fn all_levels_fail_reports_every_attempt() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |_| Step::Fail("blocked"));

    let report = connect_with(&probe, &ConnectConfig::default()).await;

    assert!(!report.is_connected());
    assert_eq!(report.final_level, None);
    assert_eq!(report.final_level_label(), None);
    assert_eq!(report.status_text(), "连接失败");
    assert_eq!(calls.snapshot(), Level::ALL.to_vec());
    assert_eq!(attempted_levels(&report), Level::ALL.to_vec());
    assert_eq!(report.attempts.len(), 4);
    assert!(
        report
            .attempts
            .iter()
            .all(|attempt| attempt.outcome == AttemptOutcome::Failed)
    );
    assert!(
        report
            .attempts
            .iter()
            .all(|attempt| attempt.detail.as_deref() == Some("blocked"))
    );
    assert_eq!(
        report.last_attempt().map(|attempt| attempt.level),
        Some(Level::Turn)
    );
    assert_eq!(
        report.attempt_for(Level::P2p).map(|a| a.outcome),
        Some(AttemptOutcome::Failed)
    );
    assert_eq!(
        report.attempt_for(Level::LanDirect).map(|a| a.outcome),
        Some(AttemptOutcome::Failed)
    );
}

#[tokio::test(start_paused = true)]
async fn timeout_falls_back_to_next_level() {
    let calls = Calls::new();
    let config = ConnectConfig::default()
        .with_timeout(Level::LanDirect, Duration::from_millis(10))
        .with_timeout(Level::P2p, Duration::from_millis(20));
    let probe = scripted_probe(calls.clone(), |level| match level {
        // 慢速握手：本会成功，但超过 L1 的 10 ms 超时。
        Level::LanDirect => Step::Delayed(Duration::from_secs(60)),
        // 永久卡住：只能被 L2 的 20 ms 超时取消。
        Level::P2p => Step::Hang,
        _ => Step::Succeed,
    });

    let report = connect_with(&probe, &config).await;

    assert_eq!(report.final_level, Some(Level::TcpRelay));
    assert_eq!(report.status_text(), "TCP 中继");
    assert_eq!(calls.snapshot(), attempted_levels(&report));
    assert_eq!(
        attempted_levels(&report),
        vec![Level::LanDirect, Level::P2p, Level::TcpRelay]
    );

    assert_eq!(report.attempts[0].outcome, AttemptOutcome::TimedOut);
    assert_eq!(report.attempts[0].elapsed_ms, 10);
    assert_eq!(report.attempts[0].detail.as_deref(), Some("超时（10 ms）"));
    assert!(!report.attempts[0].is_success());

    assert_eq!(report.attempts[1].outcome, AttemptOutcome::TimedOut);
    assert_eq!(report.attempts[1].elapsed_ms, 20);
    assert_eq!(report.attempts[1].detail.as_deref(), Some("超时（20 ms）"));

    assert_eq!(report.attempts[2].outcome, AttemptOutcome::Succeeded);
    assert_eq!(report.attempts[2].elapsed_ms, 0);
    assert_eq!(report.elapsed_ms, 30);
}

#[tokio::test(start_paused = true)]
async fn all_levels_timing_out_fails_with_summed_elapsed() {
    let calls = Calls::new();
    let timeouts = LevelTimeouts::new(
        Duration::from_millis(1),
        Duration::from_millis(2),
        Duration::from_millis(3),
        Duration::from_millis(4),
    );
    let config = ConnectConfig::default().with_timeouts(timeouts);
    let probe = scripted_probe(calls.clone(), |_| Step::Hang);

    let report = connect_with(&probe, &config).await;

    assert_eq!(report.final_level, None);
    assert_eq!(report.status_text(), "连接失败");
    assert_eq!(calls.snapshot(), Level::ALL.to_vec());
    assert_eq!(attempted_levels(&report), Level::ALL.to_vec());
    assert!(
        report
            .attempts
            .iter()
            .all(|attempt| attempt.outcome == AttemptOutcome::TimedOut)
    );
    assert_eq!(
        report
            .attempts
            .iter()
            .map(|attempt| attempt.elapsed_ms)
            .collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    assert_eq!(report.elapsed_ms, 10);
}

#[tokio::test(start_paused = true)]
async fn delayed_probe_success_records_elapsed() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |level| match level {
        Level::LanDirect => Step::Fail("no LAN peer"),
        Level::P2p => Step::Delayed(Duration::from_millis(5)),
        _ => Step::Succeed,
    });

    let report = connect_with(&probe, &ConnectConfig::default()).await;

    assert_eq!(report.final_level, Some(Level::P2p));
    assert_eq!(
        attempted_levels(&report),
        vec![Level::LanDirect, Level::P2p]
    );
    assert_eq!(report.attempts[0].elapsed_ms, 0);
    assert_eq!(report.attempts[1].elapsed_ms, 5);
    assert_eq!(report.elapsed_ms, 5);
}

// ---------------------------------------------------------------------------
// 强制 / 禁用
// ---------------------------------------------------------------------------

#[tokio::test]
async fn force_p2p_only_attempts_p2p() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |_| Step::Succeed);
    let config = ConnectConfig::default().force(Level::P2p);
    assert_eq!(config.plan(), vec![Level::P2p]);
    assert_eq!(config.forced_level(), Some(Level::P2p));

    let report = connect_with(&probe, &config).await;

    assert_eq!(report.final_level, Some(Level::P2p));
    assert_eq!(report.status_text(), "P2P 直连");
    assert_eq!(report.attempts.len(), 1);
    assert_eq!(report.attempts[0].level, Level::P2p);
    // L1 即便能成功也不会被尝试（强制仅 P2P）。
    assert_eq!(calls.snapshot(), vec![Level::P2p]);
}

#[tokio::test]
async fn forced_level_failure_does_not_fall_back() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |level| match level {
        Level::TcpRelay => Step::Fail("relay down"),
        _ => Step::Succeed,
    });

    let report = connect_with(&probe, &ConnectConfig::only(Level::TcpRelay)).await;

    assert_eq!(report.final_level, None);
    assert_eq!(report.status_text(), "连接失败");
    assert_eq!(calls.snapshot(), vec![Level::TcpRelay]);
    assert_eq!(report.attempts.len(), 1);
    assert_eq!(report.attempts[0].outcome, AttemptOutcome::Failed);
    assert_eq!(report.attempts[0].detail.as_deref(), Some("relay down"));
}

#[test]
fn force_takes_precedence_over_disable() {
    let config = ConnectConfig::default()
        .force(Level::Turn)
        .disable(Level::Turn)
        .disable(Level::LanDirect);
    assert_eq!(config.plan(), vec![Level::Turn]);
    assert!(config.is_disabled(Level::Turn));
    assert!(config.is_disabled(Level::LanDirect));
    assert!(!config.is_disabled(Level::P2p));

    // enable 可取消禁用；关闭强制后回到顺序回落。
    let relaxed = config.enable(Level::LanDirect);
    assert!(!relaxed.is_disabled(Level::LanDirect));
    assert_eq!(relaxed.plan(), vec![Level::Turn]);
}

#[tokio::test]
async fn disabled_l3_is_skipped_and_falls_through_to_l4() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |level| match level {
        Level::Turn => Step::Succeed,
        _ => Step::Fail("blocked"),
    });
    let config = ConnectConfig::default().disable(Level::TcpRelay);
    assert_eq!(
        config.plan(),
        vec![Level::LanDirect, Level::P2p, Level::Turn]
    );
    assert!(config.is_disabled(Level::TcpRelay));

    let report = connect_with(&probe, &config).await;

    assert_eq!(report.final_level, Some(Level::Turn));
    assert_eq!(report.status_text(), "TURN 中继");
    assert_eq!(
        calls.snapshot(),
        vec![Level::LanDirect, Level::P2p, Level::Turn]
    );
    assert_eq!(
        attempted_levels(&report),
        vec![Level::LanDirect, Level::P2p, Level::Turn]
    );
    assert!(report.attempt_for(Level::TcpRelay).is_none());
    assert_eq!(report.attempts.len(), 3);
}

#[tokio::test]
async fn web_preset_skips_tcp_relay() {
    assert_eq!(
        ConnectConfig::web().plan(),
        vec![Level::LanDirect, Level::P2p, Level::Turn]
    );
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |level| match level {
        Level::Turn => Step::Succeed,
        _ => Step::Fail("blocked"),
    });

    let report = connect_with(&probe, &ConnectConfig::web()).await;

    assert_eq!(report.final_level, Some(Level::Turn));
    assert_eq!(
        calls.snapshot(),
        vec![Level::LanDirect, Level::P2p, Level::Turn]
    );
}

#[tokio::test]
async fn all_levels_disabled_fails_without_probing() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |_| Step::Succeed);
    let config = ConnectConfig::default()
        .disable(Level::LanDirect)
        .disable(Level::P2p)
        .disable(Level::TcpRelay)
        .disable(Level::Turn);
    assert!(config.plan().is_empty());

    let report = connect_with(&probe, &config).await;

    assert_eq!(report.final_level, None);
    assert_eq!(report.status_text(), "连接失败");
    assert!(report.attempts.is_empty());
    assert_eq!(report.elapsed_ms, 0);
    assert!(calls.snapshot().is_empty());
}

mod engine_state;
