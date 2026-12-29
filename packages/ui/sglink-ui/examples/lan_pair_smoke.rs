// SPDX-License-Identifier: AGPL-3.0-or-later
//! 无 GUI 冒烟：被控端 `remote_flow::spawn_lan_listener`（`0.0.0.0:9587` 的
//! `LanListener` + `run_host_session`/xcap）+ 控制端 `sglink_flow::lan_connect`
//! → `ControllerSession` 收帧 + 发输入（与 UI 的 IP 模式同一条 L1 局域网直连链路）。
//!
//! 运行：
//! ```bash
//! cargo run -p sglink-ui --example lan_pair_smoke
//! ```
//! 需要本机允许屏幕录制（xcap 采集）且 9587 端口空闲；无辅助功能权限时自动降级
//! noop 注入。`SGLINK_SMOKE_FRAMES` 控制最多收多少帧（默认 3）。

use std::time::{Duration, Instant};

use sglink_stream::{ControllerSession, StreamError};
use sglink_ui::remote_flow::{self, RemoteFlowState};
use sglink_ui::remote_session::{key_events, tap_event};

const HOST_ID: &str = "BOB000001";
const CONTROLLER_ID: &str = "ALICE0001";
const CODE: &str = "ABC234";
const ADDRESS: &str = "127.0.0.1:9587";

fn main() {
    let want_frames: usize = std::env::var("SGLINK_SMOKE_FRAMES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(3);

    let state = RemoteFlowState::new();
    let listener_state = state.clone();
    // 被控端：UI 启动时同样是这个调用（本机连接码 + canonical device_id）。
    let _listener = remote_flow::spawn_lan_listener(
        CODE.to_string(),
        "0.0.0.0:9587".to_string(),
        HOST_ID.to_string(),
        listener_state,
        move |line| println!("{line}"),
    );
    // 等监听线程 bind 完成（0.0.0.0:9587）。
    std::thread::sleep(Duration::from_millis(700));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let outcome = runtime.block_on(async {
        let connection = tokio::time::timeout(
            Duration::from_secs(10),
            sglink_flow::lan_connect(ADDRESS, CODE, CONTROLLER_ID, remote_flow::LAN_DEVICE_NAME),
        )
        .await
        .map_err(|_| "lan_connect timed out (10s)".to_string())?
        .map_err(|error| format!("lan_connect failed: {error}"))?;
        println!("[smoke] 已连接：{}", connection.transport_label());
        let mut session = ControllerSession::new(connection)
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

    // 等被控端发现连接关闭、跑完 HostSession 收尾并清掉 host_peer（最多 10s）。
    let wait_deadline = Instant::now() + Duration::from_secs(10);
    while state.snapshot().host_peer.is_some() && Instant::now() < wait_deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(300));
    let snapshot = state.snapshot();
    println!(
        "[smoke] 结束：host_peer={:?} active={} connected={}",
        snapshot.host_peer, snapshot.active, snapshot.connected
    );
    match outcome {
        Ok(frames) => {
            println!(
                "[smoke] OK：通过 9587 LanListener + run_host_session 收到 {frames} 帧，输入已发送"
            );
        }
        Err(error) => {
            eprintln!("[smoke] FAILED：{error}");
            std::process::exit(1);
        }
    }
}
