// SPDX-License-Identifier: AGPL-3.0-or-later
//! 集成测试共用的小工具：带超时的 `recv_until` 事件等待器。

#![allow(dead_code)]

use std::time::{Duration, Instant};

use sglink_rtc::{PeerEvent, RtcPeer};
use tokio::time::timeout;

/// 整个用例的等待上限（本机回环通常 < 1s；mock TURN 也远小于此；留足慢机/CI 余量）。
pub const DEADLINE: Duration = Duration::from_secs(20);

/// 读取事件直到满足 `pred`；所有事件都追加到 `seen` 便于失败时打印。
pub async fn recv_until(
    peer: &RtcPeer,
    what: &str,
    seen: &mut Vec<PeerEvent>,
    pred: impl Fn(&PeerEvent) -> bool,
) -> PeerEvent {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for {what}; events so far: {seen:?}"
        );
        let event = timeout(remaining, peer.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}; events so far: {seen:?}"))
            .unwrap_or_else(|| {
                panic!("event stream ended while waiting for {what}; events so far: {seen:?}")
            });
        let matched = pred(&event);
        seen.push(event.clone());
        if matched {
            return event;
        }
    }
}

/// 统计事件流里的 DataChannel 消息数。
pub fn data_count(events: &[PeerEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, PeerEvent::Data { .. }))
        .count()
}
