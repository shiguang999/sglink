// SPDX-License-Identifier: AGPL-3.0-or-later
//! 连接层级：尝试顺序、中文文案与 v7 元数据（端口、是否直连、Web 是否可用）。

use std::fmt;

use serde::{Deserialize, Serialize};

/// 四级回落中的连接层级（按尝试顺序从高到低排列）。
///
/// 序列化名称固定为 `lan_direct`、`p2p`、`tcp_relay`、`turn`，便于持久化与日志。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Level {
    /// L1 局域网直连：被控端 9587 TCP+UDP，数据不过服务器。
    #[serde(rename = "lan_direct")]
    LanDirect,
    /// L2 P2P 直连：STUN 9585/UDP + ICE 打洞，数据不过服务器。
    #[serde(rename = "p2p")]
    P2p,
    /// L3 自研 TCP 中继：9585/TCP，经服务器转发；浏览器不支持。
    #[serde(rename = "tcp_relay")]
    TcpRelay,
    /// L4 TURN 中继：9586/UDP（默认 multiplex-peer），经服务器转发。
    #[serde(rename = "turn")]
    Turn,
}

impl Level {
    /// 全部层级，按尝试顺序：L1 → L2 → L3 → L4。
    pub const ALL: [Self; 4] = [Self::LanDirect, Self::P2p, Self::TcpRelay, Self::Turn];

    /// 层级数量。
    pub const COUNT: usize = Self::ALL.len();

    /// 层级在 [`Level::ALL`] 中的下标（0..=3）。
    pub const fn index(self) -> usize {
        match self {
            Self::LanDirect => 0,
            Self::P2p => 1,
            Self::TcpRelay => 2,
            Self::Turn => 3,
        }
    }

    /// 界面/日志使用的中文文案。
    ///
    /// 与 v7 一致：`局域网直连` / `P2P 直连` / `TCP 中继` / `TURN 中继`。
    pub const fn label(self) -> &'static str {
        match self {
            Self::LanDirect => "局域网直连",
            Self::P2p => "P2P 直连",
            Self::TcpRelay => "TCP 中继",
            Self::Turn => "TURN 中继",
        }
    }

    /// 数据是否直连（不经过服务器）：L1/L2 为 `true`，L3/L4 为 `false`。
    pub const fn is_direct(self) -> bool {
        matches!(self, Self::LanDirect | Self::P2p)
    }

    /// 数据是否经过服务器转发：L3/L4 为 `true`。
    pub const fn uses_server(self) -> bool {
        !self.is_direct()
    }

    /// 浏览器（Web 客户端）是否可用：浏览器不会说自研 L3 协议，只有 L3 不可用。
    pub const fn available_for_web(self) -> bool {
        !matches!(self, Self::TcpRelay)
    }

    /// 该级数据通道的默认端口；L2 P2P 使用客户端临时 UDP 端口，无固定端口。
    pub const fn default_port(self) -> Option<u16> {
        match self {
            Self::LanDirect => Some(9587),
            Self::P2p => None,
            Self::TcpRelay => Some(9585),
            Self::Turn => Some(9586),
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}
