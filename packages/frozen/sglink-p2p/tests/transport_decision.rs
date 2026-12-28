// SPDX-License-Identifier: AGPL-3.0-or-later
//! P2P 打洞决策与信令编解码测试（参考 PiuLink 的候选交换语义）。

use sglink_p2p::{
    Candidate, CandidateKind, P2pError, SignalMessage, Transport, decide, fallback_after_failure,
};

#[test]
fn prefers_direct_candidate_over_relay() {
    let remote = vec![
        Candidate::new("10.0.0.5:19222", CandidateKind::Relay),
        Candidate::new("192.168.1.10:19222", CandidateKind::Host),
        Candidate::new("117.69.71.130:42000", CandidateKind::ServerReflexive),
    ];
    match decide(&remote) {
        Transport::Direct { address } => {
            // host 优先级 126 > srflx 100，应选 host
            assert_eq!(address, "192.168.1.10:19222");
        }
        other => panic!("期望直连，实际 {other:?}"),
    }
}

#[test]
fn srflx_used_when_no_host() {
    let remote = vec![Candidate::new(
        "117.69.71.130:42000",
        CandidateKind::ServerReflexive,
    )];
    assert_eq!(
        decide(&remote),
        Transport::Direct {
            address: "117.69.71.130:42000".into()
        }
    );
}

#[test]
fn relay_only_goes_to_relay() {
    let remote = vec![Candidate::new(
        "api.sglink.jdouzi.net:443",
        CandidateKind::Relay,
    )];
    assert_eq!(decide(&remote), Transport::Relay);
}

#[test]
fn empty_candidates_are_unreachable() {
    assert_eq!(decide(&[]), Transport::Unreachable);
}

#[test]
fn fallback_uses_relay_after_direct_failure() {
    let remote = vec![
        Candidate::new("192.168.1.10:19222", CandidateKind::Host),
        Candidate::new("api.sglink.jdouzi.net:443", CandidateKind::Relay),
    ];
    // 打洞直连失败后，应回落到中继
    assert_eq!(fallback_after_failure(&remote), Transport::Relay);
    // 没有 relay 候选时彻底不可达
    assert_eq!(
        fallback_after_failure(&[Candidate::new("1.2.3.4:5", CandidateKind::Host)]),
        Transport::Unreachable
    );
}

#[test]
fn signal_messages_roundtrip() {
    let offer = SignalMessage::Offer {
        session: "abc123".into(),
        candidates: vec![Candidate::new("192.168.1.10:19222", CandidateKind::Host)],
    };
    let text = offer.encode().expect("encode");
    assert_eq!(SignalMessage::decode(&text).expect("decode"), offer);
    assert_eq!(offer.session(), "abc123");

    let answer = SignalMessage::Answer {
        session: "abc123".into(),
        candidates: vec![Candidate::new(
            "api.sglink.jdouzi.net:443",
            CandidateKind::Relay,
        )],
    };
    assert_eq!(
        SignalMessage::decode(&answer.encode().expect("encode")).expect("decode"),
        answer
    );

    let trickle = SignalMessage::Trickle {
        session: "abc123".into(),
        candidates: vec![Candidate::new(
            "117.69.71.130:42000",
            CandidateKind::ServerReflexive,
        )],
    };
    assert_eq!(
        SignalMessage::decode(&trickle.encode().expect("encode")).expect("decode"),
        trickle
    );

    // 非法 JSON 必须以 Codec 错误返回（具体文案随 serde_json 版本变化，只校验错误类别）
    assert!(matches!(
        SignalMessage::decode("not json"),
        Err(P2pError::Codec(_))
    ));
}
