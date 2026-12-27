// SPDX-License-Identifier: AGPL-3.0-or-later
//! Self-hosted TCP relay bookkeeping (v7 L3, `GET /relay?token=...` on 9585/TCP).
//!
//! A short-lived, single-use token pairs exactly two WebSocket connections.
//! The first connection to arrive waits for the second (bounded by
//! `pair_timeout`); once both are present the caller pipes binary/text frames
//! between them until one side closes. Token state lives in memory only.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::time::{Duration, Instant};

use axum::extract::ws::WebSocket;
use tokio::sync::oneshot;

/// Why a relay connection could not claim a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClaimError {
    /// The token was never issued, is already paired, or was cancelled.
    Invalid,
    /// The token passed its TTL before the first client connected.
    Expired,
}

/// What a connecting client became after claiming its token.
pub(crate) enum RelayClaim {
    /// First client: wait for the peer's socket to arrive on this receiver.
    Wait(oneshot::Receiver<WebSocket>),
    /// Second client: hand our own socket to the waiting first client.
    Join(oneshot::Sender<WebSocket>),
}

enum TicketState {
    /// Issued but not yet claimed by the first client.
    Issued,
    /// First client is waiting; the sender hands the second client's socket over.
    Waiting(oneshot::Sender<WebSocket>),
}

struct Ticket {
    expires_at: Instant,
    state: TicketState,
}

/// In-memory token table for the relay listener.
pub(crate) struct RelayHub {
    tokens: Mutex<HashMap<String, Ticket>>,
    token_ttl: Duration,
    pair_timeout: Duration,
}

impl RelayHub {
    pub(crate) fn new(token_ttl: Duration, pair_timeout: Duration) -> Self {
        Self {
            tokens: Mutex::new(HashMap::new()),
            token_ttl,
            pair_timeout,
        }
    }

    pub(crate) fn token_ttl(&self) -> Duration {
        self.token_ttl
    }

    pub(crate) fn pair_timeout(&self) -> Duration {
        self.pair_timeout
    }

    /// Mint a fresh 32-hex-character token that is valid for `token_ttl` from now.
    pub(crate) fn issue_token(&self) -> String {
        let mut tokens = self.lock();
        let now = Instant::now();
        // Expired *unclaimed* tokens are dropped eagerly. A ticket whose first
        // client is already waiting is governed by `pair_timeout` instead.
        tokens.retain(|_, ticket| {
            !matches!(&ticket.state, TicketState::Issued) || ticket.expires_at > now
        });
        loop {
            let token = random_token();
            if tokens.contains_key(&token) {
                continue;
            }
            tokens.insert(
                token.clone(),
                Ticket {
                    expires_at: now + self.token_ttl,
                    state: TicketState::Issued,
                },
            );
            return token;
        }
    }

    /// Claim `token`: the first caller becomes the waiter, the second caller
    /// receives the waiter's sender (and a copy of the token entry is consumed).
    pub(crate) fn claim(&self, token: &str) -> Result<RelayClaim, ClaimError> {
        let mut tokens = self.lock();
        let Some(mut ticket) = tokens.remove(token) else {
            return Err(ClaimError::Invalid);
        };
        match ticket.state {
            TicketState::Issued => {
                if ticket.expires_at <= Instant::now() {
                    return Err(ClaimError::Expired);
                }
                let (tx, rx) = oneshot::channel();
                ticket.state = TicketState::Waiting(tx);
                tokens.insert(token.to_string(), ticket);
                Ok(RelayClaim::Wait(rx))
            }
            // The ticket is single-use: it was removed above and is not reinserted.
            TicketState::Waiting(waiter) => Ok(RelayClaim::Join(waiter)),
        }
    }

    /// Drop a ticket that is still waiting for its second client (pair timeout
    /// or cancelled wait). Tokens already handed to a second client are gone.
    pub(crate) fn cancel_waiting(&self, token: &str) {
        let mut tokens = self.lock();
        if matches!(
            tokens.get(token).map(|ticket| &ticket.state),
            Some(TicketState::Waiting(_))
        ) {
            tokens.remove(token);
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Ticket>> {
        self.tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// 16 random bytes from the thread RNG, hex-encoded (32 chars).
fn random_token() -> String {
    use rand::RngCore;

    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut token = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        token.push(HEX[(byte >> 4) as usize] as char);
        token.push(HEX[(byte & 0x0f) as usize] as char);
    }
    token
}

// ---------------------------------------------------------------------------
// WP19a：原生 mxpyrd 中继（裸 TCP，默认 9586）
// ---------------------------------------------------------------------------
//
// 用户要求「自研 TCP 中继按 desk-gitea-demo/mxpyrd 的代码实现」，因此 9586/TCP
// 直接跑 mxpyrd 的帧协议（`sglink_relay::mxpyrd`，与 Go 实现逐帧对齐），
// 9585 的 `GET /relay?token=...`（WebSocket 载具）保留给旧客户端，两者**共享**
// 同一个 `RelayLoad`：9586 的会话在 claim 计入，9585 的 WS 会话也计入，
// 因此 mxpyrd `status` 的 `n` 反映整个进程的中继负载。

use std::sync::Arc;

use sglink_relay::mxpyrd::{MxpyrdConfig, MxpyrdRelay, RelayLoad};

/// 原生 mxpyrd 中继（9586/TCP）的运行时：绑定地址 + 共享负载计数。
#[derive(Clone, Debug)]
pub(crate) struct MxpyrdRuntime {
    relay: Arc<MxpyrdRelay>,
    load: Arc<RelayLoad>,
    addr: SocketAddr,
}

impl MxpyrdRuntime {
    /// 只构造状态机、不自己监听 —— 用于把 mxpyrd 帧**多路复用到 9585/TCP**（与 HTTP/WS 同端口）。
    pub(crate) fn without_listener(max_sessions: usize, addr: SocketAddr) -> Self {
        let load = Arc::new(RelayLoad::new(max_sessions));
        let mut config = MxpyrdConfig::from_env(Arc::clone(&load));
        config.relay_here = true;
        let relay = MxpyrdRelay::new(config);
        Self { relay, load, addr }
    }

    /// 绑定并启动独立的 mxpyrd 帧协议监听（在独立线程里 accept，`--bind-relay-tcp <IP:PORT>`）。
    pub(crate) fn spawn(addr: SocketAddr, max_sessions: usize) -> std::io::Result<Self> {
        let runtime = Self::without_listener(max_sessions, addr);
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(false)?;
        let bound = listener.local_addr()?;
        let relay_for_thread = Arc::clone(&runtime.relay);
        std::thread::Builder::new()
            .name("sglink-mxpyrd".to_string())
            .spawn(move || {
                for stream in listener.incoming() {
                    match stream {
                        Ok(stream) => {
                            let relay = Arc::clone(&relay_for_thread);
                            std::thread::spawn(move || relay.handle(stream));
                        }
                        Err(error) => {
                            eprintln!("[mxpyrd] accept 失败：{error}");
                            std::thread::sleep(std::time::Duration::from_millis(50));
                        }
                    }
                }
            })
            .map_err(std::io::Error::other)?;
        Ok(Self {
            addr: bound,
            ..runtime
        })
    }

    /// 实际监听地址（测试用 `127.0.0.1:0` 时读回内核分配的端口）。
    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// 共享负载计数（9585 WS 会话也要计入）。
    pub(crate) fn load(&self) -> &Arc<RelayLoad> {
        &self.load
    }

    /// 会话计数（`status.n` 的来源）。
    #[allow(dead_code)]
    pub(crate) fn sessions(&self) -> usize {
        self.load.current()
    }

    /// 上限（0 = 不限）。
    #[allow(dead_code)]
    pub(crate) fn max_sessions(&self) -> usize {
        self.load.max()
    }

    /// 分派裸 TCP 帧用（9585 同端口复用）。
    pub(crate) fn relay(&self) -> &Arc<MxpyrdRelay> {
        &self.relay
    }
}

/// 单条 WS 中继会话的负载占位：9585 的 WS 中继也计入 mxpyrd 的 `status.n`。
/// 会话期间占一个中继名额；`Drop` 时由 [`sglink_relay::mxpyrd::RelayGuard`] 归还。
#[derive(Debug)]
pub(crate) struct RelayLoadGuard(#[allow(dead_code)] Option<sglink_relay::mxpyrd::RelayGuard>);

impl RelayLoadGuard {
    /// 计入当前进程的中继负载；名额已满时 WS 路径仍然继续（旧通道不因 mxpyrd 上限被拒），
    /// 只是不计入 `status.n`。
    pub(crate) fn acquire(load: Option<&Arc<RelayLoad>>) -> Self {
        Self(load.and_then(|load| load.try_acquire()))
    }
}
