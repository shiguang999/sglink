// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 中继服务器：`sglink-relay <监听地址>`（默认 `0.0.0.0:19090`）。
//!
//! 跨网使用：两端都连到该端口并声明同一房间号，中继负责双向转发（无需公网端口映射）。

use std::sync::Arc;

fn main() {
    let address = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "0.0.0.0:19090".to_string());
    let relay = match sglink_relay::Relay::bind(&address) {
        Ok(relay) => Arc::new(relay),
        Err(error) => {
            eprintln!("[relay] 监听 {address} 失败: {error}");
            std::process::exit(1);
        }
    };
    if let Ok(local) = relay.local_addr() {
        println!("[relay] 已监听 {local}（设备发送 SGLINK-JOIN <房间号> 加入）");
        println!(
            "[relay] 设备目录 TTL {} 秒（SGLINK-REGISTER / SGLINK-LOOKUP）",
            sglink_relay::DEFAULT_DIRECTORY_TTL_SECONDS
        );
    }
    let _paired = relay.spawn();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}
