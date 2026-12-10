// SPDX-License-Identifier: AGPL-3.0-or-later
//! 「打洞 → QUIC」端到端测试：两个 UDP socket 打洞后直接在同一个 socket 上跑 QUIC。

use std::net::SocketAddr;
use std::time::Duration;

use sglink_p2p::punch::{PunchConfig, PunchOutcome, bind_socket, punch};
use sglink_p2p::quic::{
    accept, close_connection, close_endpoint, connect, endpoint_over_socket, receive, send,
};

#[test]
fn quic_runs_over_punched_socket() {
    let a = bind_socket(false).expect("bind a");
    let b = bind_socket(false).expect("bind b");
    let addr_a: SocketAddr = a.local_addr().expect("addr a");
    let addr_b: SocketAddr = b.local_addr().expect("addr b");
    let token = [0x7Eu8; 16];

    // 1) 双方同时打洞
    let handle_a = std::thread::spawn(move || {
        punch(
            a,
            &[addr_b],
            &token,
            PunchConfig {
                timeout: Duration::from_secs(3),
                interval: Duration::from_millis(50),
            },
        )
    });
    let handle_b = std::thread::spawn(move || {
        punch(
            b,
            &[addr_a],
            &token,
            PunchConfig {
                timeout: Duration::from_secs(3),
                interval: Duration::from_millis(50),
            },
        )
    });

    let PunchOutcome::Punched {
        peer: peer_a,
        socket: socket_a,
    } = handle_a.join().unwrap()
    else {
        panic!("A 打洞失败");
    };
    let PunchOutcome::Punched {
        peer: peer_b,
        socket: socket_b,
    } = handle_b.join().unwrap()
    else {
        panic!("B 打洞失败");
    };

    // 2) 在两个已打洞的 socket 上分别建立 QUIC 端点（B 作为服务端）
    let endpoint_a = endpoint_over_socket(socket_a, false).expect("endpoint a");
    let endpoint_b = endpoint_over_socket(socket_b, true).expect("endpoint b");

    // 3) B 等待连入，A 主动连接
    let accept_handle = std::thread::spawn(move || {
        let connection = accept(&endpoint_b).expect("accept");
        let data = receive(&connection).expect("receive");
        close_connection(connection);
        close_endpoint(endpoint_b);
        data
    });

    // 稍等服务端就绪
    std::thread::sleep(Duration::from_millis(200));
    let connection = connect(&endpoint_a, peer_a).expect("connect over p2p");
    send(&connection, b"hello-over-p2p-quic").expect("send");

    // 等服务端收完数据并关闭（客户端提前关会让对端看到 "closed by peer"）
    let data = accept_handle.join().expect("join accept");
    close_connection(connection);
    close_endpoint(endpoint_a);
    assert_eq!(&data, b"hello-over-p2p-quic", "QUIC 数据应经打洞路径到达");
    let _ = peer_b;
}
