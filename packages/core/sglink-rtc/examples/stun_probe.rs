// SPDX-License-Identifier: AGPL-3.0-or-later
//! 真实 STUN 探针（L2 P2P）：两个 `RtcPeer` 都用 `RtcConfig::l2(host)`（`stun:<host>:9585`）在**同一台机器**上互连，
//! 量 ICE gathering 用时、是否连通、文本是否收到。
//!
//! 用法：`cargo run -p sglink-rtc --example stun_probe -- api.sglink.jdouzi.net`
//! （对端在同一台机器 → host candidate 就能连；STUN 只影响 srflx candidate 的收集时间。）

use std::time::{Duration, Instant};

use sglink_rtc::{PeerEvent, RtcConfig, RtcPeer};

/// 极简日志器：`SGLINK_RUST_LOG=debug`（或 `webrtc_ice=trace` 之类的前缀过滤）打印 webrtc-rs 日志。
struct ProbeLogger {
    filter: String,
}

impl log::Log for ProbeLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Trace
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let target = record.target();
        if self.filter.is_empty()
            || self.filter == "debug"
            || target.starts_with(&self.filter)
            || target.contains(&self.filter)
        {
            eprintln!("[{} {}] {}", record.level(), target, record.args());
        }
    }

    fn flush(&self) {}
}

#[tokio::main]
async fn main() {
    let filter = std::env::var("SGLINK_RUST_LOG").unwrap_or_default();
    if !filter.is_empty() {
        let logger: &'static ProbeLogger = Box::leak(Box::new(ProbeLogger {
            filter: filter.clone(),
        }));
        let _ = log::set_logger(logger);
        log::set_max_level(log::LevelFilter::Trace);
        log::debug!(target: "probe", "logger active, filter={filter}");
    }
    let host = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "api.sglink.jdouzi.net".to_string());
    let gather_secs: u64 = std::env::var("SGLINK_GATHER_SECS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(10);
    let config = RtcConfig::l2(&host).with_gather_timeout(Duration::from_secs(gather_secs));
    println!("gather_timeout={gather_secs}s");
    println!("STUN host: {host}（stun:{host}:9585）");

    let a = RtcPeer::new(config.clone()).await.expect("peer a");
    let b = RtcPeer::new(config).await.expect("peer b");

    let started = Instant::now();
    let offer = match tokio::time::timeout(Duration::from_secs(15), a.create_offer()).await {
        Ok(Ok(sdp)) => sdp,
        Ok(Err(error)) => {
            println!(
                "create_offer 失败（{:.1}s）：{error}",
                started.elapsed().as_secs_f64()
            );
            std::process::exit(1);
        }
        Err(_) => {
            println!("create_offer 15s 超时");
            std::process::exit(1);
        }
    };
    println!(
        "offer 完成（ICE gathering）：{:.2}s，SDP {} 字节",
        started.elapsed().as_secs_f64(),
        offer.len()
    );
    println!("  SDP 含 srflx candidate: {}", offer.contains("typ srflx"));
    println!("  SDP 含 host candidate: {}", offer.contains("typ host"));

    let answer_started = Instant::now();
    let answer = match tokio::time::timeout(Duration::from_secs(15), b.accept_offer(&offer)).await {
        Ok(Ok(sdp)) => sdp,
        Ok(Err(error)) => {
            println!(
                "accept_offer 失败（{:.1}s）：{error}",
                answer_started.elapsed().as_secs_f64()
            );
            std::process::exit(1);
        }
        Err(_) => {
            println!("accept_offer 15s 超时");
            std::process::exit(1);
        }
    };
    println!(
        "answer 完成（ICE gathering）：{:.2}s",
        answer_started.elapsed().as_secs_f64()
    );
    if let Err(error) = a.accept_answer(&answer).await {
        println!("accept_answer 失败：{error}");
        std::process::exit(1);
    }

    // 等 Connected（最多 12s）
    let wait_started = Instant::now();
    let mut connected = false;
    while wait_started.elapsed() < Duration::from_secs(12) {
        match tokio::time::timeout(Duration::from_millis(500), a.recv()).await {
            Ok(Some(PeerEvent::Connected)) => {
                connected = true;
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {}
        }
    }
    println!(
        "connected: {connected}（{:.2}s）",
        wait_started.elapsed().as_secs_f64()
    );
    if !connected {
        std::process::exit(2);
    }
    // 等 DataChannel 打开（最多 5s）
    let mut open = false;
    for _ in 0..50 {
        if a.is_channel_open() {
            open = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("channel open: {open}");
    if let Err(error) = a.send_text("stun-probe").await {
        println!("send_text 失败：{error}");
        std::process::exit(3);
    }
    let mut got = false;
    let recv_started = Instant::now();
    while recv_started.elapsed() < Duration::from_secs(5) {
        match tokio::time::timeout(Duration::from_millis(500), b.recv()).await {
            Ok(Some(PeerEvent::Data { binary, data })) if !binary && data == b"stun-probe" => {
                got = true;
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {}
        }
    }
    println!(
        "text received: {got}（{:.2}s）",
        recv_started.elapsed().as_secs_f64()
    );
    let _ = a.close().await;
    let _ = b.close().await;
    if got {
        println!("RESULT: OK total={:.2}s", started.elapsed().as_secs_f64());
    } else {
        println!("RESULT: FAIL");
        std::process::exit(4);
    }
}
