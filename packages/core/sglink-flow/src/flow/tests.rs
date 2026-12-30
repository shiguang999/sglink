// SPDX-License-Identifier: AGPL-3.0-or-later
//! flow 信令负载 / 匹配与入站候选分类的单元测试。

use serde_json::{Value, json};
use sglink_connect::Level;
use sglink_link::Signal;

use crate::error::FlowError;
use crate::lan::{LanCandidate, is_lan_candidate_request};

use super::signals::{
    classify_incoming, is_incoming_candidate, is_rtc_signal, rtc_signal_payload, sdp_from_signal,
};
use super::types::{IncomingKind, RTC_ANSWER_TYPE, RTC_OFFER_TYPE};

fn signal(from: &str, data: Value) -> Signal {
    Signal {
        from: from.to_string(),
        to: "bob".to_string(),
        data,
    }
}

#[test]
fn l2_payload_is_exactly_type_and_sdp() {
    let payload = rtc_signal_payload(RTC_OFFER_TYPE, "v=0", Level::P2p);
    assert_eq!(payload, json!({"type": "rtc_offer", "sdp": "v=0"}));
    let payload = rtc_signal_payload(RTC_ANSWER_TYPE, "v=0", Level::P2p);
    assert_eq!(payload, json!({"type": "rtc_answer", "sdp": "v=0"}));
}

#[test]
fn l4_payload_is_tagged_with_turn_level() {
    let payload = rtc_signal_payload(RTC_OFFER_TYPE, "v=0", Level::Turn);
    assert_eq!(
        payload,
        json!({"type": "rtc_offer", "sdp": "v=0", "level": "turn"})
    );
    let payload = rtc_signal_payload(RTC_ANSWER_TYPE, "v=0", Level::Turn);
    assert_eq!(
        payload,
        json!({"type": "rtc_answer", "sdp": "v=0", "level": "turn"})
    );
}

#[test]
fn rtc_signal_matching_respects_peer_type_and_level() {
    let l2_offer = signal("alice", json!({"type": "rtc_offer", "sdp": "v=0"}));
    let l4_offer = signal(
        "alice",
        json!({"type": "rtc_offer", "sdp": "v=0", "level": "turn"}),
    );
    let l2_answer = signal("alice", json!({"type": "rtc_answer", "sdp": "v=0"}));
    assert!(is_rtc_signal(
        &l2_offer,
        "alice",
        RTC_OFFER_TYPE,
        Level::P2p
    ));
    assert!(!is_rtc_signal(&l2_offer, "bob", RTC_OFFER_TYPE, Level::P2p));
    assert!(!is_rtc_signal(
        &l2_offer,
        "alice",
        RTC_ANSWER_TYPE,
        Level::P2p
    ));
    assert!(!is_rtc_signal(
        &l2_offer,
        "alice",
        RTC_OFFER_TYPE,
        Level::Turn
    ));
    assert!(is_rtc_signal(
        &l4_offer,
        "alice",
        RTC_OFFER_TYPE,
        Level::Turn
    ));
    assert!(!is_rtc_signal(
        &l4_offer,
        "alice",
        RTC_OFFER_TYPE,
        Level::P2p
    ));
    assert!(is_rtc_signal(
        &l2_answer,
        "alice",
        RTC_ANSWER_TYPE,
        Level::P2p
    ));
    assert!(!is_rtc_signal(
        &l2_answer,
        "alice",
        RTC_ANSWER_TYPE,
        Level::Turn
    ));
}

#[test]
fn unrelated_signals_do_not_match_rtc_predicates() {
    let relay_token = signal("alice", json!({"type": "relay_token", "token": "abc"}));
    let chat = signal("alice", json!({"kind": "chat", "text": "hi"}));
    let not_object = signal("alice", json!("rtc_offer"));
    for candidate in [&relay_token, &chat, &not_object] {
        assert!(!is_rtc_signal(
            candidate,
            "alice",
            RTC_OFFER_TYPE,
            Level::P2p
        ));
        assert!(!is_rtc_signal(
            candidate,
            "alice",
            RTC_ANSWER_TYPE,
            Level::Turn
        ));
    }
}

#[test]
fn sdp_extraction_requires_a_string_sdp() {
    let good = signal(
        "alice",
        json!({"type": "rtc_offer", "sdp": "v=0\r\na=ice-ufrag:AbCd1234\r\n"}),
    );
    assert_eq!(
        sdp_from_signal(&good).unwrap(),
        "v=0\r\na=ice-ufrag:AbCd1234\r\n"
    );

    let missing = signal("alice", json!({"type": "rtc_offer"}));
    assert!(matches!(
        sdp_from_signal(&missing),
        Err(FlowError::Protocol(_))
    ));
    let wrong_type = signal("alice", json!({"type": "rtc_offer", "sdp": 42}));
    assert!(matches!(
        sdp_from_signal(&wrong_type),
        Err(FlowError::Protocol(_))
    ));
}

#[test]
fn incoming_classification_only_accepts_offers_and_relay_tokens() {
    let l2 = signal("alice", json!({"type": "rtc_offer", "sdp": "v=0"}));
    let l4 = signal(
        "alice",
        json!({"type": "rtc_offer", "sdp": "v=0", "level": "turn"}),
    );
    let relay = signal("alice", json!({"type": "relay_token", "token": "tok"}));

    assert_eq!(classify_incoming(&l2), Some(IncomingKind::Rtc(Level::P2p)));
    assert_eq!(classify_incoming(&l4), Some(IncomingKind::Rtc(Level::Turn)));
    assert_eq!(
        classify_incoming(&relay),
        Some(IncomingKind::Relay("tok".to_string()))
    );

    let answer = signal("alice", json!({"type": "rtc_answer", "sdp": "v=0"}));
    let chat = signal("alice", json!({"kind": "chat", "text": "hi"}));
    let bogus_level = signal(
        "alice",
        json!({"type": "rtc_offer", "sdp": "v=0", "level": "webrtc"}),
    );
    let no_sdp = signal("alice", json!({"type": "rtc_offer"}));
    let bad_sdp = signal("alice", json!({"type": "rtc_offer", "sdp": 42}));
    let empty_token = signal("alice", json!({"type": "relay_token", "token": " "}));
    let not_object = signal("alice", json!("rtc_offer"));
    for candidate in [
        &answer,
        &chat,
        &bogus_level,
        &no_sdp,
        &bad_sdp,
        &empty_token,
        &not_object,
    ] {
        assert_eq!(classify_incoming(candidate), None, "{candidate:?}");
    }
}

#[test]
fn incoming_candidates_follow_the_connect_plan() {
    let l2 = signal("alice", json!({"type": "rtc_offer", "sdp": "v=0"}));
    let l4 = signal(
        "alice",
        json!({"type": "rtc_offer", "sdp": "v=0", "level": "turn"}),
    );
    let relay = signal("alice", json!({"type": "relay_token", "token": "tok"}));

    let all = [Level::LanDirect, Level::P2p, Level::TcpRelay, Level::Turn];
    assert!(is_incoming_candidate(&l2, &all));
    assert!(is_incoming_candidate(&l4, &all));
    assert!(is_incoming_candidate(&relay, &all));

    let l2_only = [Level::P2p];
    assert!(is_incoming_candidate(&l2, &l2_only));
    assert!(!is_incoming_candidate(&l4, &l2_only));
    assert!(!is_incoming_candidate(&relay, &l2_only));

    let l3_only = [Level::TcpRelay];
    assert!(!is_incoming_candidate(&l2, &l3_only));
    assert!(is_incoming_candidate(&relay, &l3_only));

    let l4_only = [Level::Turn];
    assert!(!is_incoming_candidate(&l2, &l4_only));
    assert!(is_incoming_candidate(&l4, &l4_only));

    let l1_only = [Level::LanDirect];
    assert!(!is_incoming_candidate(&l2, &l1_only));
    assert!(!is_incoming_candidate(&l4, &l1_only));
    assert!(!is_incoming_candidate(&relay, &l1_only));
}

#[test]
fn lan_candidate_control_signals_are_not_incoming_connection_candidates() {
    let request = signal("alice", json!({"type": "lan_candidate_request"}));
    let candidate = signal(
        "alice",
        json!({"type": "lan_candidate", "ips": ["192.168.1.20"], "port": 9587}),
    );
    let all = [Level::LanDirect, Level::P2p, Level::TcpRelay, Level::Turn];
    for signal in [&request, &candidate] {
        assert_eq!(classify_incoming(signal), None, "{signal:?}");
        assert!(!is_incoming_candidate(signal, &all), "{signal:?}");
    }
    assert!(is_lan_candidate_request(&request.data));
    assert!(!is_lan_candidate_request(&candidate.data));
    assert!(LanCandidate::parse(&candidate.data).is_some());
    assert!(LanCandidate::parse(&request.data).is_none());
}
