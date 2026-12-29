// SPDX-License-Identifier: AGPL-3.0-or-later
//! 无 GUI 冒烟：真实 `sglink-server` + `spawn_presence`（被控端 accept_incoming +
//! `HostSession`/xcap）+ `connect_flow`（控制端 `connect_peer_as_offerer`）+
//! `ControllerSession` 收帧 + 发输入。
//!
//! 运行：
//! ```bash
//! cargo build -p sglink-server --bin sglink-server
//! cargo run -p sglink-ui --example flow_pair_smoke
//! ```
//! 可选 `SGLINK_SERVER_BIN` 指定 server 可执行文件；`SGLINK_SMOKE_FRAMES` 控制最多收多少帧
//! （默认 3）。需要本机允许屏幕录制（xcap 采集）；无辅助功能权限时自动降级 noop 注入。

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use sglink_stream::{ControllerSession, StreamError};
use sglink_ui::remote_flow::{self, RemoteFlowState};
use sglink_ui::remote_session::{key_events, tap_event};

const HOST_ID: &str = "BOB000001";
const CONTROLLER_ID: &str = "ALICE0001";

fn main() {
    let server_bin = std::env::var("SGLINK_SERVER_BIN")
        .unwrap_or_else(|_| "target/debug/sglink-server".to_string());
    let want_frames: usize = std::env::var("SGLINK_SMOKE_FRAMES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(3);

    // 选一个本机空闲端口启动真实 server（随机端口，:memory: DB）。
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        listener.local_addr().expect("local addr").port()
    };
    let address = format!("127.0.0.1:{port}");
    let mut server = spawn_server(&server_bin, &address);
    wait_port(&address, Duration::from_secs(8));

    let state = RemoteFlowState::new();
    let log_state = state.clone();
    let presence = remote_flow::spawn_presence(
        address.clone(),
        HOST_ID.to_string(),
        "ABC234".to_string(),
        "TMP234".to_string(),
        9587,
        log_state,
        move |line| println!("{line}"),
    );
    // 等 presence register 完成。
    std::thread::sleep(Duration::from_millis(900));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let outcome = runtime.block_on(async {
        let flow = tokio::time::timeout(
            Duration::from_secs(30),
            remote_flow::connect_flow(&address, CONTROLLER_ID, HOST_ID, "ABC234"),
        )
        .await
        .map_err(|_| "connect_flow timed out (30s)".to_string())?
        .map_err(|error| format!("connect_flow failed: {error}"))?;
        println!(
            "[smoke] 已连接：{} · {}",
            flow.connection.transport_label(),
            flow.message
        );
        let mut session = ControllerSession::new(flow.connection)
            .map_err(|error| format!("ControllerSession::new: {error}"))?;
        let mut frames = 0usize;
        let mut last_error = None;
        let deadline = Instant::now() + Duration::from_secs(25);
        while frames < want_frames && Instant::now() < deadline {
            match session.recv_frame_timeout(Duration::from_secs(5)).await {
                Ok(Some(frame)) => {
                    frames += 1;
                    println!(
                        "[smoke] 收到帧 #{frames}: {}x{} seq={} pts={}ms keyframe={}",
                        frame.width, frame.height, frame.sequence, frame.pts_ms, frame.keyframe
                    );
                    if frames == 1 {
                        let rgba = sglink_ui::frame::yuv420_to_rgba(&frame.yuv);
                        println!(
                            "[smoke] YUV→RGBA: {} bytes, 首像素 {:?}",
                            rgba.len(),
                            &rgba[..4.min(rgba.len())]
                        );
                        let tap = tap_event(0.5, 0.5);
                        let sent = session
                            .send_input(&tap)
                            .await
                            .map_err(|error| format!("send_input tap: {error}"))?;
                        println!("[smoke] 已发送 Tap（{sent} 字节）");
                        for event in key_events(4) {
                            let sent = session
                                .send_input(&event)
                                .await
                                .map_err(|error| format!("send_input key: {error}"))?;
                            println!("[smoke] 已发送 Key {event:?}（{sent} 字节）");
                        }
                    }
                }
                Ok(None) => {
                    last_error = Some("对端关闭了连接（被控端可能采集失败/无权限）".to_string());
                    break;
                }
                Err(StreamError::Timeout { .. }) => continue,
                Err(error) => {
                    last_error = Some(format!("recv_frame_timeout: {error}"));
                    break;
                }
            }
        }
        // 给 HostSession 一点时间读完输入并结束。
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let _ = session.close().await;
        match last_error {
            Some(error) => Err(error),
            None if frames < want_frames => Err(format!("只收到 {frames}/{want_frames} 帧")),
            None => Ok(frames),
        }
    });
    drop(presence);

    // 等被控端发现连接关闭、跑完 HostSession 收尾并清掉 host_peer（最多 10s）。
    let wait_deadline = Instant::now() + Duration::from_secs(10);
    while state.snapshot().host_peer.is_some() && Instant::now() < wait_deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(300));
    let _ = server.kill();
    let _ = server.wait();
    let snapshot = state.snapshot();
    println!(
        "[smoke] 结束：host_peer={:?} active={} connected={}",
        snapshot.host_peer, snapshot.active, snapshot.connected
    );
    match outcome {
        Ok(frames) => {
            println!("[smoke] OK：收到 {frames} 帧，输入已发送");
        }
        Err(error) => {
            eprintln!("[smoke] FAILED：{error}");
            std::process::exit(1);
        }
    }
}

fn spawn_server(binary: &str, address: &str) -> Child {
    Command::new(binary)
        .args([
            "--role",
            "signal",
            "--bind-signal",
            address,
            "--db",
            ":memory:",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap_or_else(|error| {
            panic!("spawn {binary}: {error}（先 cargo build -p sglink-server --bin sglink-server）")
        })
}

fn wait_port(address: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if std::net::TcpStream::connect(address).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    eprintln!("[smoke] server 未在 {timeout:?} 内监听 {address}");
    let _ = std::io::stdout().flush();
    std::process::exit(1);
}
