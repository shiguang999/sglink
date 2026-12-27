// SPDX-License-Identifier: AGPL-3.0-or-later
//! 有状态引擎、序列化与探针 trait 的测试。

use super::*;

// ---------------------------------------------------------------------------
// 有状态引擎：重复 connect / 断开后重连 / 状态与快照
// ---------------------------------------------------------------------------

#[tokio::test]
async fn repeated_connect_restarts_from_l1() {
    let calls = Calls::new();
    let first_probe = scripted_probe(calls.clone(), |level| match level {
        Level::LanDirect => Step::Fail("first attempt: no LAN peer"),
        _ => Step::Succeed,
    });
    let second_probe = scripted_probe(calls.clone(), |_| Step::Succeed);
    let mut engine = ConnectionEngine::default();

    let first = engine.connect(&first_probe).await;
    assert_eq!(first.final_level, Some(Level::P2p));
    assert_eq!(engine.status_text(), "P2P 直连");
    assert_eq!(engine.connected_level(), Some(Level::P2p));

    // 第二次 connect 必须重新从 L1 开始，而不是接着上次的 L2/L3 继续。
    let second = engine.connect(&second_probe).await;
    assert_eq!(second.final_level, Some(Level::LanDirect));
    assert_eq!(second.attempts.len(), 1);
    assert_eq!(second.attempts[0].level, Level::LanDirect);
    assert_eq!(
        calls.snapshot(),
        vec![Level::LanDirect, Level::P2p, Level::LanDirect]
    );
    assert_eq!(engine.status_text(), "局域网直连");
}

#[tokio::test]
async fn disconnect_then_reconnect_starts_from_l1() {
    let calls = Calls::new();
    let first_probe = scripted_probe(calls.clone(), |level| match level {
        Level::LanDirect => Step::Fail("no LAN peer"),
        _ => Step::Succeed,
    });
    let second_probe = scripted_probe(calls.clone(), |_| Step::Succeed);
    let mut engine = ConnectionEngine::default();

    // 初始状态。
    assert_eq!(engine.state(), &ConnectionState::Disconnected);
    assert_eq!(engine.status_text(), "未连接");
    assert!(!engine.is_connected());
    assert_eq!(engine.connected_level(), None);
    assert!(engine.last_report().is_none());
    assert_eq!(
        engine.snapshot(),
        ConnectionSnapshot {
            state: ConnectionState::Disconnected,
            last_report: None,
        }
    );

    let first = engine.connect(&first_probe).await;
    assert_eq!(first.final_level, Some(Level::P2p));
    assert_eq!(
        engine.state(),
        &ConnectionState::Connected { level: Level::P2p }
    );
    assert_eq!(engine.status_text(), "P2P 直连");
    assert!(engine.is_connected());
    assert_eq!(engine.last_report(), Some(&first));

    // 断开：状态回到未连接，最近报告保留；再连必须从 L1 开始。
    engine.disconnect();
    assert_eq!(engine.state(), &ConnectionState::Disconnected);
    assert_eq!(engine.status_text(), "未连接");
    assert!(!engine.is_connected());
    assert_eq!(engine.connected_level(), None);
    assert!(engine.last_report().is_some());

    let second = engine.reconnect(&second_probe).await;
    assert_eq!(second.final_level, Some(Level::LanDirect));
    assert_eq!(second.attempts.len(), 1);
    assert_eq!(second.attempts[0].level, Level::LanDirect);
    assert_eq!(
        calls.snapshot(),
        vec![Level::LanDirect, Level::P2p, Level::LanDirect]
    );
    assert_eq!(engine.status_text(), "局域网直连");
    assert_eq!(
        engine.state(),
        &ConnectionState::Connected {
            level: Level::LanDirect
        }
    );
}

#[tokio::test]
async fn failed_connect_sets_failed_state_and_can_retry_from_l1() {
    let calls = Calls::new();
    let failing = scripted_probe(calls.clone(), |_| Step::Fail("blocked"));
    let ok = scripted_probe(calls.clone(), |_| Step::Succeed);
    let mut engine = ConnectionEngine::default();

    let report = engine.connect(&failing).await;
    assert_eq!(report.final_level, None);
    assert_eq!(engine.state(), &ConnectionState::Failed);
    assert_eq!(engine.status_text(), "连接失败");
    assert!(!engine.is_connected());
    assert_eq!(engine.last_report(), Some(&report));
    assert_eq!(engine.snapshot().state, ConnectionState::Failed);

    let retry = engine.connect(&ok).await;
    assert_eq!(retry.final_level, Some(Level::LanDirect));
    assert_eq!(
        calls.snapshot(),
        vec![
            Level::LanDirect,
            Level::P2p,
            Level::TcpRelay,
            Level::Turn,
            Level::LanDirect
        ]
    );
    assert_eq!(engine.status_text(), "局域网直连");
}

#[tokio::test]
async fn engine_applies_configured_force_and_disable() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |_| Step::Succeed);
    let mut engine = ConnectionEngine::new(ConnectConfig::default().force(Level::Turn));
    assert_eq!(engine.config().forced_level(), Some(Level::Turn));

    let report = engine.connect(&probe).await;
    assert_eq!(report.final_level, Some(Level::Turn));
    assert_eq!(engine.status_text(), "TURN 中继");
    assert_eq!(calls.snapshot(), vec![Level::Turn]);

    // set_config 只影响之后的 connect。
    engine.set_config(ConnectConfig::default().disable(Level::LanDirect));
    assert!(engine.config().is_disabled(Level::LanDirect));
    let report = engine.connect(&probe).await;
    assert_eq!(report.final_level, Some(Level::P2p));
    assert_eq!(engine.status_text(), "P2P 直连");
}

// ---------------------------------------------------------------------------
// 序列化 / 探针错误 / trait 对象安全
// ---------------------------------------------------------------------------

#[tokio::test]
async fn report_and_state_serialize_to_json() {
    let calls = Calls::new();
    let probe = scripted_probe(calls.clone(), |level| match level {
        Level::LanDirect => Step::Fail("no LAN peer"),
        _ => Step::Succeed,
    });
    let report = connect_with(&probe, &ConnectConfig::default()).await;

    let value = serde_json::to_value(&report).expect("report should serialize");
    assert_eq!(value["final_level"], "p2p");
    assert_eq!(value["attempts"][0]["level"], "lan_direct");
    assert_eq!(value["attempts"][0]["outcome"], "failed");
    assert_eq!(value["attempts"][0]["detail"], "no LAN peer");
    assert_eq!(value["attempts"][0]["elapsed_ms"], 0);
    assert_eq!(value["attempts"][1]["level"], "p2p");
    assert_eq!(value["attempts"][1]["outcome"], "succeeded");
    // 成功的尝试不写 detail 字段。
    assert!(value["attempts"][1].get("detail").is_none());
    assert_eq!(value["attempts"][1]["elapsed_ms"], 0);
    assert_eq!(value["elapsed_ms"], 0);

    let roundtrip: ConnectReport =
        serde_json::from_value(value.clone()).expect("report should round-trip");
    assert_eq!(roundtrip, report);
    let text = serde_json::to_string(&report).expect("report should serialize to string");
    assert_eq!(
        serde_json::from_str::<ConnectReport>(&text).expect("report should parse from string"),
        report
    );
    let report_text = report
        .to_json()
        .expect("report should serialize via helper");
    assert_eq!(
        ConnectReport::from_json(&report_text).expect("report should parse via helper"),
        report
    );
    assert!(ConnectReport::from_json("not json").is_err());

    let state = ConnectionState::Connected { level: Level::Turn };
    let state_json = serde_json::to_value(&state).expect("state should serialize");
    assert_eq!(
        state_json,
        serde_json::json!({ "state": "connected", "level": "turn" })
    );
    assert_eq!(
        serde_json::from_value::<ConnectionState>(state_json).expect("state should round-trip"),
        state
    );

    for (state, expected) in [
        (ConnectionState::Disconnected, "disconnected"),
        (ConnectionState::Connecting, "connecting"),
        (ConnectionState::Failed, "failed"),
    ] {
        let json = serde_json::to_value(&state).expect("state should serialize");
        assert_eq!(json, serde_json::json!({ "state": expected }));
    }

    let snapshot = ConnectionSnapshot {
        state: state.clone(),
        last_report: Some(report.clone()),
    };
    let snapshot_json = serde_json::to_value(&snapshot).expect("snapshot should serialize");
    assert_eq!(snapshot_json["state"]["state"], "connected");
    assert_eq!(snapshot_json["state"]["level"], "turn");
    assert_eq!(snapshot_json["last_report"]["final_level"], "p2p");
    assert_eq!(
        serde_json::from_value::<ConnectionSnapshot>(snapshot_json)
            .expect("snapshot should round-trip"),
        snapshot
    );
    let snapshot_text = snapshot
        .to_json()
        .expect("snapshot should serialize via helper");
    assert_eq!(
        ConnectionSnapshot::from_json(&snapshot_text).expect("snapshot should parse via helper"),
        snapshot
    );
}

#[test]
fn attempt_record_detail_is_optional_in_json() {
    let record: AttemptRecord = serde_json::from_value(serde_json::json!({
        "level": "turn",
        "outcome": "timed_out",
        "elapsed_ms": 8000
    }))
    .expect("attempt without detail should deserialize");
    assert_eq!(record.level, Level::Turn);
    assert_eq!(record.outcome, AttemptOutcome::TimedOut);
    assert_eq!(record.elapsed_ms, 8000);
    assert_eq!(record.detail, None);
}

#[test]
fn probe_error_displays_and_converts_message() {
    let from_str: ProbeError = "boom".into();
    let from_string: ProbeError = String::from("boom").into();
    let constructed = ProbeError::new("boom");

    assert_eq!(from_str.to_string(), "boom");
    assert_eq!(from_str.message(), "boom");
    assert_eq!(from_str, from_string);
    assert_eq!(from_str, constructed);
}

#[tokio::test]
async fn probe_trait_is_object_safe() {
    let calls = Calls::new();
    let concrete = scripted_probe(calls.clone(), |_| Step::Succeed);
    let probe: &dyn Probe = &concrete;

    let report = connect_with(probe, &ConnectConfig::default()).await;

    assert_eq!(report.final_level, Some(Level::LanDirect));
    assert_eq!(calls.snapshot(), vec![Level::LanDirect]);
}
