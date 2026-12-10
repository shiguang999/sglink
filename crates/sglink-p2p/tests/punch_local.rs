// SPDX-License-Identifier: AGPL-3.0-or-later
//! 本地打洞测试：两个 UDP socket 互相发送探测包，验证打洞逻辑与令牌校验。

use std::net::SocketAddr;
use std::time::Duration;

/// 把绑定在 0.0.0.0 的本地地址转成对端可达的形式（Linux 上发往 0.0.0.0 是无效的）。
fn reachable(addr: SocketAddr) -> SocketAddr {
    if addr.ip().is_unspecified() {
        SocketAddr::new(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            addr.port(),
        )
    } else {
        addr
    }
}

use sglink_p2p::punch::{PunchConfig, PunchOutcome, bind_socket, parse_probe, probe_packet, punch};

#[test]
fn two_peers_punch_each_other() {
    let a = bind_socket(false).expect("bind a");
    let b = bind_socket(false).expect("bind b");
    let addr_a = reachable(a.local_addr().expect("addr a"));
    let addr_b = reachable(b.local_addr().expect("addr b"));
    let token = [0x5Au8; 16];

    // 双方并发执行打洞（同一个令牌）
    let handle_a = std::thread::spawn({
        move || {
            punch(
                a,
                &[addr_b],
                &token,
                PunchConfig {
                    timeout: Duration::from_secs(15),
                    interval: Duration::from_millis(20),
                },
            )
        }
    });
    let handle_b = std::thread::spawn({
        move || {
            punch(
                b,
                &[addr_a],
                &token,
                PunchConfig {
                    timeout: Duration::from_secs(15),
                    interval: Duration::from_millis(20),
                },
            )
        }
    });

    let result_a = handle_a.join().expect("join a");
    let result_b = handle_b.join().expect("join b");

    let punched_a = matches!(result_a, PunchOutcome::Punched { .. });
    let punched_b = matches!(result_b, PunchOutcome::Punched { .. });
    assert!(punched_a, "A 应打洞成功");
    assert!(punched_b, "B 应打洞成功");
}

#[test]
fn wrong_token_is_ignored() {
    let a = bind_socket(false).expect("bind a");
    let b = bind_socket(false).expect("bind b");
    let addr_b = reachable(b.local_addr().expect("addr b"));
    let token_a = [0x11u8; 16];
    // B 使用不同令牌发送探测包，A 不应认为打洞成功
    let wrong = probe_packet(&[0x22u8; 16]);
    b.send_to(&wrong, a.local_addr().expect("addr a"))
        .expect("send");

    let outcome = punch(
        a,
        &[addr_b],
        &token_a,
        PunchConfig {
            timeout: Duration::from_millis(400),
            interval: Duration::from_millis(50),
        },
    );
    assert!(
        matches!(outcome, PunchOutcome::Timeout),
        "令牌不匹配不应打洞成功"
    );
}

#[test]
fn probe_packet_format() {
    let token = [3u8; 16];
    let packet = probe_packet(&token);
    assert_eq!(packet.len(), 24);
    assert_eq!(parse_probe(&packet), Some(&token[..]));
    assert_eq!(parse_probe(&[0u8; 10]), None);
    assert_eq!(parse_probe(b"not-sglinkp1-data-here"), None);
}
