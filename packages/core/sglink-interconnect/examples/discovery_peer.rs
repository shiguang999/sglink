// SPDX-License-Identifier: AGPL-3.0-or-later
//! 用于本地发现测试的伪手机对端：广播公告，并打印它听到的
//! 任何 PC 公告。
//!
//! 用法：discovery_peer [device-id-hex] [seconds]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use sglink_interconnect::{DiscoveryAnnouncement, DiscoverySocket, LinkRole};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let device_id = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "ffeeddccbbaa99887766554433221100".to_string());
    let seconds: u64 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(30);

    // 发现端口由 PC 侧占用；手机侧使用临时端口，
    // 并回应它听到的任何对端（广播会同时到达两边）。
    let socket = DiscoverySocket::bind(0).expect("bind discovery socket");
    let target: SocketAddr = "255.255.255.255:1716".parse().unwrap();
    let announce =
        DiscoveryAnnouncement::new(LinkRole::Phone, device_id.clone(), "fake-phone", 19176);
    let started = Instant::now();
    let mut heard = 0;
    println!("discovery peer {device_id} broadcasting on 1716 for {seconds}s");
    while started.elapsed() < Duration::from_secs(seconds) {
        let _ = socket.announce(&announce, target);
        for _ in 0..20 {
            if let Ok(Some((remote, from))) = socket.poll()
                && remote.device_id != device_id
            {
                println!("heard {:?} {} from {from}", remote.role, remote.device_id);
                heard += 1;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    println!("done, heard {heard} peer(s)");
}
