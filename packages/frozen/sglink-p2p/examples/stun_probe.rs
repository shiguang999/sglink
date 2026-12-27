// SPDX-License-Identifier: AGPL-3.0-or-later
fn main() {
    for server in sglink_p2p::stun::default_servers() {
        let addr: std::net::SocketAddr = match server.parse() {
            Ok(addr) => addr,
            Err(_) => {
                use std::net::ToSocketAddrs;
                match server.to_socket_addrs().ok().and_then(|mut it| it.next()) {
                    Some(addr) => addr,
                    None => continue,
                }
            }
        };
        match sglink_p2p::stun::query(&addr, std::time::Duration::from_secs(3)) {
            Ok(mapped) => println!("[stun] {server} => 公网映射 {mapped}"),
            Err(error) => println!("[stun] {server} 失败: {error}"),
        }
    }
}
