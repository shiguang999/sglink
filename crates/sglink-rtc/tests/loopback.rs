// SPDX-License-Identifier: AGPL-3.0-or-later
//! 两 peer 本机回环：真实 UDP socket（127.0.0.1 临时端口）+ 两线程。
//!
//! 流程：offer/answer SDP 交换（含 host 候选）→ ICE 连通性检查 → DTLS 握手 →
//! SCTP 关联 → DataChannel 打开 → A 发 "hello"、B 回 "world"（文本）→
//! A 发二进制、B 回二进制。全部断言。

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use sglink_rtc::{PeerConfig, PeerEvent, RtcPeer};

/// 整个用例的等待上限（本机回环通常 < 1s；留足慢机/CI 余量）。
const DEADLINE: Duration = Duration::from_secs(15);

/// 带事件缓存的测试驱动：`wait_for` 不会丢掉同批次到达的其它事件。
struct Harness {
    peer: RtcPeer,
    events: Vec<PeerEvent>,
    deadline: Instant,
}

impl Harness {
    fn new(peer: RtcPeer) -> Self {
        Self {
            peer,
            events: Vec::new(),
            deadline: Instant::now() + DEADLINE,
        }
    }

    /// 等待（并返回）第一条满足 `pred` 的事件；之前的事件保留在 `events` 里。
    fn wait_for(&mut self, what: &str, pred: impl Fn(&PeerEvent) -> bool) -> PeerEvent {
        loop {
            if let Some(event) = self.events.iter().find(|e| pred(e)) {
                return event.clone();
            }
            let now = Instant::now();
            assert!(
                now < self.deadline,
                "timed out waiting for {what}; events so far: {:?}",
                self.events
            );
            let wait = (self.deadline - now).min(Duration::from_millis(50));
            let new_events = self.peer.poll(wait).expect("poll failed");
            self.events.extend(new_events);
        }
    }

    fn wait_for_text(&mut self, expected: &str) -> PeerEvent {
        self.wait_for(&format!("text {expected:?}"), |e| {
            matches!(e, PeerEvent::Data { binary: false, data, .. } if data == expected.as_bytes())
        })
    }

    fn wait_for_binary(&mut self, expected: &[u8]) -> PeerEvent {
        self.wait_for(
            &format!("binary {expected:?}"),
            |e| matches!(e, PeerEvent::Data { binary: true, data, .. } if data == expected),
        )
    }
}

#[test]
fn two_peers_loopback_data_channel() {
    let (offer_tx, offer_rx) = mpsc::channel::<String>();
    let (answer_tx, answer_rx) = mpsc::channel::<String>();

    // B：answerer，在独立线程里驱动自己的 peer / UDP socket。
    let b_thread = thread::spawn(move || -> Result<Vec<PeerEvent>, String> {
        let mut b = Harness::new(RtcPeer::new(PeerConfig::loopback()).map_err(|e| e.to_string())?);

        let offer = offer_rx
            .recv_timeout(DEADLINE)
            .map_err(|e| format!("B: receive offer: {e}"))?;
        let answer = b.peer.accept_offer(&offer).map_err(|e| e.to_string())?;
        answer_tx
            .send(answer)
            .map_err(|e| format!("B: send answer: {e}"))?;

        // A 打开 DataChannel 后先发文本 "hello"。
        b.wait_for_text("hello");
        b.peer.send_text("world").map_err(|e| e.to_string())?;

        // 再等 A 的二进制消息，然后回一条二进制。
        b.wait_for_binary(&[0, 1, 2, 255]);
        b.peer.send_binary(&[9, 8, 7]).map_err(|e| e.to_string())?;

        // 多 poll 一小会儿，把 SACK/ACK 发回 A（UDP 上丢包重传的收尾；非必需但更真实）。
        let _ = b.peer.poll(Duration::from_millis(300));

        assert!(
            b.events
                .iter()
                .any(|e| matches!(e, PeerEvent::ChannelOpen { label, .. } if label == "sglink")),
            "B: ChannelOpen event missing: {:?}",
            b.events
        );
        Ok(b.events)
    });

    // A：offerer，在主线程驱动。
    let mut a = Harness::new(RtcPeer::new(PeerConfig::loopback()).expect("A: create peer"));

    let offer = a.peer.create_offer().expect("A: create offer");
    assert!(
        offer.contains("m=application"),
        "offer should have an application (DataChannel) m-line:\n{offer}"
    );
    assert!(
        offer.contains("a=candidate:"),
        "offer should carry the host candidate:\n{offer}"
    );
    offer_tx.send(offer).expect("A: send offer to B");

    let answer = answer_rx
        .recv_timeout(DEADLINE)
        .expect("A: receive answer from B");
    assert!(
        answer.contains("a=candidate:"),
        "answer should carry the host candidate:\n{answer}"
    );
    a.peer.accept_answer(&answer).expect("A: accept answer");

    // 等 DataChannel 打开（隐含 ICE + DTLS + SCTP 都已就绪）。
    let open = a.wait_for("ChannelOpen", |e| {
        matches!(e, PeerEvent::ChannelOpen { .. })
    });
    assert!(
        matches!(&open, PeerEvent::ChannelOpen { label, .. } if label == "sglink"),
        "unexpected ChannelOpen event: {open:?}"
    );
    assert!(a.peer.is_connected(), "A should report connected");

    a.peer.send_text("hello").expect("A: send hello");
    a.wait_for_text("world");

    a.peer.send_binary(&[0, 1, 2, 255]).expect("A: send binary");
    a.wait_for_binary(&[9, 8, 7]);

    let b_events = b_thread
        .join()
        .expect("B thread panicked")
        .expect("B thread failed");

    // 两边都应观察到 Connected 事件（在 ChannelOpen 之前）。
    assert!(
        a.events.iter().any(|e| matches!(e, PeerEvent::Connected)),
        "A: Connected event missing: {:?}",
        a.events
    );
    assert!(
        b_events.iter().any(|e| matches!(e, PeerEvent::Connected)),
        "B: Connected event missing: {b_events:?}"
    );

    // 至少双向各收到一条文本 + 一条二进制。
    let a_data = a
        .events
        .iter()
        .filter(|e| matches!(e, PeerEvent::Data { .. }))
        .count();
    let b_data = b_events
        .iter()
        .filter(|e| matches!(e, PeerEvent::Data { .. }))
        .count();
    assert_eq!(a_data, 2, "A should receive world + binary reply");
    assert_eq!(b_data, 2, "B should receive hello + binary");
}
