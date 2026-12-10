// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink P2P 打洞层（参考 PiuLink 的 `services/rendezvous` + `engines/rust/tunnel`）。
//!
//! 设计目标：**局域网不通时优先 P2P 直连，打洞失败才回落中继**。
//!
//! 本 crate 负责与传输无关的部分（可单测）：
//! - [`Candidate`]：ICE 候选（host / srflx / relay）的编解码与优先级
//! - [`SignalMessage`]：两端经服务器交换的打洞信令（Offer / Answer / Candidates / 结果）
//! - [`decide`]：拿到对端候选后的连接决策（直连 / 中继 / 失败）
//!
//! 真正的 UDP 打洞与 QUIC 传输在后续接入（需要 STUN/TURN 服务器），
//! 接口已按参考实现对齐，替换实现不影响上层。

pub mod duplex;
pub mod punch;
pub mod quic;
pub mod stun;
pub mod tunnel;

use serde::{Deserialize, Serialize};

/// ICE 候选类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CandidateKind {
    /// 本机地址（同一局域网可直接用）。
    Host,
    /// 经 STUN 得到的公网映射地址（跨 NAT 打洞用）。
    ServerReflexive,
    /// 中继地址（TURN / sglink-relay 兜底）。
    Relay,
}

impl CandidateKind {
    /// 优先级权重：host > srflx > relay（与 ICE 推荐一致）。
    pub fn priority(self) -> u32 {
        match self {
            Self::Host => 126,
            Self::ServerReflexive => 100,
            Self::Relay => 0,
        }
    }

    /// 是否可用于打洞直连。
    pub fn is_direct(self) -> bool {
        matches!(self, Self::Host | Self::ServerReflexive)
    }
}

/// 一条 ICE 候选。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    /// 地址（`ip:port`）。
    pub address: String,
    /// 候选类型。
    pub kind: CandidateKind,
    /// 优先级（越大越优先）。
    pub priority: u32,
}

impl Candidate {
    /// 构造候选（优先级按类型自动计算，host 地址越多数字越小优先级同）。
    pub fn new(address: impl Into<String>, kind: CandidateKind) -> Self {
        Self {
            address: address.into(),
            kind,
            priority: kind.priority(),
        }
    }

    /// 是否为中继候选。
    pub fn is_relay(&self) -> bool {
        self.kind == CandidateKind::Relay
    }
}

/// 打洞信令消息（经服务器转发，与 PiuLink 的 v2/open、v2/exchange 对应）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum SignalMessage {
    /// 发起方创建会话（携带本方候选）。
    Offer {
        /// 会话 ID。
        session: String,
        /// 发起方候选。
        candidates: Vec<Candidate>,
    },
    /// 应答方回应（携带本方候选）。
    Answer {
        /// 会话 ID。
        session: String,
        /// 应答方候选。
        candidates: Vec<Candidate>,
    },
    /// 单向补充候选（ICE trickle）。
    Trickle {
        /// 会话 ID。
        session: String,
        /// 新增候选。
        candidates: Vec<Candidate>,
    },
    /// 会话关闭。
    Close {
        /// 会话 ID。
        session: String,
    },
}

impl SignalMessage {
    /// 会话 ID。
    pub fn session(&self) -> &str {
        match self {
            Self::Offer { session, .. }
            | Self::Answer { session, .. }
            | Self::Trickle { session, .. }
            | Self::Close { session } => session,
        }
    }

    /// 编码为 JSON（服务器只做透明转发）。
    pub fn encode(&self) -> Result<String, P2pError> {
        serde_json::to_string(self).map_err(|error| P2pError::Codec(error.to_string()))
    }

    /// 从 JSON 解析。
    pub fn decode(text: &str) -> Result<Self, P2pError> {
        serde_json::from_str(text).map_err(|error| P2pError::Codec(error.to_string()))
    }
}

/// 错误类型。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum P2pError {
    /// 编解码失败。
    #[error("codec: {0}")]
    Codec(String),
}

/// 连接方式决策结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    /// P2P 直连到指定地址。
    Direct {
        /// 对端地址。
        address: String,
    },
    /// 打洞失败，走服务器中继。
    Relay,
    /// 无可用路径。
    Unreachable,
}

/// 根据对端候选决定连接方式。
///
/// 规则（与参考实现一致）：
/// 1. 有 host/srflx 候选 → 尝试 P2P 直连（按优先级取最高）
/// 2. 只有 relay 候选 → 直接走中继
/// 3. 没有任何候选 → 不可达
pub fn decide(remote: &[Candidate]) -> Transport {
    let mut best: Option<&Candidate> = None;
    for candidate in remote.iter().filter(|c| c.kind.is_direct()) {
        if best.is_none_or(|current| candidate.priority > current.priority) {
            best = Some(candidate);
        }
    }
    match best {
        Some(candidate) => Transport::Direct {
            address: candidate.address.clone(),
        },
        None if remote.iter().any(Candidate::is_relay) => Transport::Relay,
        None => Transport::Unreachable,
    }
}

/// 打洞失败后的回落判定：尝试过直连但连不上 → 中继。
pub fn fallback_after_failure(remote: &[Candidate]) -> Transport {
    if remote.iter().any(Candidate::is_relay) {
        Transport::Relay
    } else {
        Transport::Unreachable
    }
}
