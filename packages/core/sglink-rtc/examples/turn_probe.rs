// SPDX-License-Identifier: AGPL-3.0-or-later
//! 真实 TURN 端到端探针（L4）：两个 `RtcPeer` 都用**强制中继**（`RTCIceTransportPolicy::Relay`）
//! 经公网 coturn 中继（`turn:<host>:9585?transport=udp`）互连，验证 TURN Allocate 之后
//! 媒体/DataChannel 真的能过中继。
//!
//! 用法：
//! ```text
//! curl -s -X POST http://api.sglink.jdouzi.net:9585/api/turn-credentials -d '{}' -H 'Content-Type: application/json'
//! cargo run -p sglink-rtc --example turn_probe -- api.sglink.jdouzi.net <username> <password>
//! ```

use std::time::{Duration, Instant};

use sglink_rtc::{IceServer, PeerEvent, RTCIceTransportPolicy, RtcConfig, RtcPeer};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let host = args
        .next()
        .unwrap_or_else(|| "api.sglink.jdouzi.net".to_string());
    let Some(username) = args.next() else {
        eprintln!("用法: turn_probe <host> <username> <password>");
        std::process::exit(2);
    };
    let password = args.next().unwrap_or_default();

    let mut config = RtcConfig::l2(&host);
    config.ice_servers = vec![IceServer::turn(&host, username, password)];
    config.ice_transport_policy = RTCIceTransportPolicy::Relay;
    config.gather_timeout = Duration::from_secs(10);
    println!("TURN: turn:{host}:9585?transport=udp（策略 Relay，仅中继候选）");

    let a = RtcPeer::new(config.clone()).await.expect("peer a");
    let b = RtcPeer::new(config).await.expect("peer b");

    let started = Instant::now();
    let offer = match tokio::time::timeout(Duration::from_secs(20), a.create_offer()).await {
        Ok(Ok(sdp)) => sdp,
        Ok(Err(error)) => {
            println!(
                "create_offer 失败（{:.1}s）：{error}",
                started.elapsed().as_secs_f64()
            );
            std::process::exit(1);
        }
        Err(_) => {
            println!("create_offer 20s 超时");
            std::process::exit(1);
        }
    };
    println!(
        "offer 完成：{:.2}s，含 relay 候选: {}",
        started.elapsed().as_secs_f64(),
        offer.contains("typ relay")
    );
    let answer_started = Instant::now();
    let answer = match tokio::time::timeout(Duration::from_secs(20), b.accept_offer(&offer)).await {
        Ok(Ok(sdp)) => sdp,
        Ok(Err(error)) => {
            println!(
                "accept_offer 失败（{:.1}s）：{error}",
                answer_started.elapsed().as_secs_f64()
            );
            std::process::exit(1);
        }
        Err(_) => {
            println!("accept_offer 20s 超时");
            std::process::exit(1);
        }
    };
    println!(
        "answer 完成：{:.2}s，含 relay 候选: {}",
        answer_started.elapsed().as_secs_f64(),
        answer.contains("typ relay")
    );
    if let Err(error) = a.accept_answer(&answer).await {
        println!("accept_answer 失败：{error}");
        std::process::exit(1);
    }
    let wait_started = Instant::now();
    let mut connected = false;
    while wait_started.elapsed() < Duration::from_secs(15) {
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
    let mut open = false;
    for _ in 0..50 {
        if a.is_channel_open() {
            open = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("channel open: {open}");
    if let Err(error) = a.send_text("turn-probe").await {
        println!("send_text 失败：{error}");
        std::process::exit(3);
    }
    let mut got = false;
    let recv_started = Instant::now();
    while recv_started.elapsed() < Duration::from_secs(5) {
        match tokio::time::timeout(Duration::from_millis(500), b.recv()).await {
            Ok(Some(PeerEvent::Data { binary, data })) if !binary && data == b"turn-probe" => {
                got = true;
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {}
        }
    }
    println!(
        "text received via TURN: {got}（{:.2}s）",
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
