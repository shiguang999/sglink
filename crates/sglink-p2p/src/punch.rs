// SPDX-License-Identifier: AGPL-3.0-or-later
//! UDP 打洞：双方同时向对端（srflx/host）地址发送探测包，把 NAT 映射「打开」。
//!
//! 流程（与 ICE 的 connectivity check 等价）：
//! 1. 双方从同一个本地 UDP socket 向对方候选地址发送 `PUNCH` 探测包（重复若干次）
//! 2. 收到对方探测包即视为打洞成功（该 socket 的 NAT 映射已建立）
//! 3. 之后这个 socket 直接用来承载 QUIC（`sglink-transport`）
//!
//! 注意：打洞成功率取决于 NAT 类型（对称型 NAT 需要 TURN 中继兜底）。

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

/// 探测包魔数（8 字节），避免误把其他流量当探测包。
pub const PUNCH_MAGIC: &[u8; 8] = b"SGLINKP1";

/// 打洞配置。
#[derive(Debug, Clone, Copy)]
pub struct PunchConfig {
    /// 总共尝试时长。
    pub timeout: Duration,
    /// 每次探测间隔。
    pub interval: Duration,
}

impl Default for PunchConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            interval: Duration::from_millis(200),
        }
    }
}

/// 打洞结果。
#[derive(Debug)]
pub enum PunchOutcome {
    /// 成功：返回对端实际地址与（可复用的）socket。
    Punched {
        /// 对端地址。
        peer: SocketAddr,
        /// 已建立映射的 UDP socket（后续给 QUIC 用）。
        socket: UdpSocket,
    },
    /// 超时失败（应回落中继）。
    Timeout,
}

/// 构造探测包：魔数 + 会话令牌。
pub fn probe_packet(token: &[u8; 16]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(24);
    packet.extend_from_slice(PUNCH_MAGIC);
    packet.extend_from_slice(token);
    packet
}

/// 是否是本协议的探测包（并取出令牌）。
pub fn parse_probe(data: &[u8]) -> Option<&[u8]> {
    if data.len() >= 24 && &data[..8] == PUNCH_MAGIC {
        Some(&data[8..24])
    } else {
        None
    }
}

/// 在已绑定的 UDP socket 上执行打洞。
///
/// `candidates`：对端候选地址（按优先级排列，逐个尝试）。
pub fn punch(
    socket: UdpSocket,
    candidates: &[SocketAddr],
    token: &[u8; 16],
    config: PunchConfig,
) -> PunchOutcome {
    let _ = socket.set_nonblocking(false);
    let _ = socket.set_read_timeout(Some(config.interval));
    let packet = probe_packet(token);
    let deadline = Instant::now() + config.timeout;
    let mut buffer = [0u8; 128];

    while Instant::now() < deadline {
        for peer in candidates {
            let _ = socket.send_to(&packet, peer);
        }
        match socket.recv_from(&mut buffer) {
            Ok((size, from)) => {
                if let Some(peer_token) = parse_probe(&buffer[..size])
                    && peer_token == token
                {
                    return PunchOutcome::Punched { peer: from, socket };
                }
                // 收到非探测包：忽略，继续
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => continue,
        }
    }
    PunchOutcome::Timeout
}

/// 绑定一个用于打洞的 UDP socket。
pub fn bind_socket(ipv6: bool) -> std::io::Result<UdpSocket> {
    let address = if ipv6 { "[::]:0" } else { "0.0.0.0:0" };
    UdpSocket::bind(address)
}
