// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 中继服务器：`sglink-relay <监听地址>`（默认 `0.0.0.0:19090`）。
//!
//! 默认跑 mxpyrd 兼容的裸 TCP 帧协议（`SGLINK_RELAY_PROTO=mxpyrd`）：两端先连到
//! 同一台中继服务器，被控端 `register`、viewer `connect`，配对后 `relay` /
//! `relay-ack` 切成裸字节管道。历史文本协议用 `SGLINK_RELAY_PROTO=legacy` 保留。
//!
//! 可选环境变量（是否接受它们由 [`sglink_relay::mxpyrd::MxpyrdConfig::from_env`] 决定）：
//! `SGLINK_RELAY_MAX_SESSIONS`、`SGLINK_RELAY_SECRET`、`SGLINK_RELAY_ACCESS_KEY`、
//! `SGLINK_RELAY_NODES`。

use std::sync::Arc;

fn main() {
    let address = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "0.0.0.0:19090".to_string());
    let protocol = sglink_relay::RelayProtocol::from_env();
    let relay = match sglink_relay::Relay::bind(&address) {
        Ok(relay) => Arc::new(relay),
        Err(error) => {
            eprintln!("[relay] 监听 {address} 失败: {error}");
            std::process::exit(1);
        }
    };
    let (_paired, mxpyrd) = relay.spawn_with(protocol);
    if let Ok(local) = relay.local_addr() {
        println!("[relay] 已监听 {local}，协议 {}", protocol.name());
        match protocol {
            sglink_relay::RelayProtocol::Mxpyrd => {
                let (n, max) = mxpyrd.status();
                println!(
                    "[relay] mxpyrd 帧协议：register/connect/paired/relay/relay-to/join/status（当前 {n} 会话，上限 {}）",
                    if max == 0 {
                        "不限".to_string()
                    } else {
                        max.to_string()
                    }
                );
            }
            sglink_relay::RelayProtocol::Legacy => {
                println!(
                    "[relay] legacy 文本协议：SGLINK-JOIN / SGLINK-REGISTER / SGLINK-LOOKUP / SGLINK-SIGNAL"
                );
                println!(
                    "[relay] 设备目录 TTL {} 秒",
                    sglink_relay::DEFAULT_DIRECTORY_TTL_SECONDS
                );
            }
        }
    }
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}
