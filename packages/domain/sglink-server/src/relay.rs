// SPDX-License-Identifier: AGPL-3.0-or-later
//! 自托管 TCP 中继的簿记（v7 L3，9585/TCP 上的 `GET /relay?token=...`）。
//!
//! 一个短期、一次性的 token 恰好配对两个 WebSocket 连接。
//! 先到的连接等待第二个（受
//! `pair_timeout` 限制）；两者都到齐后，调用方在它们之间转发二进制/文本帧，
//! 直到一侧关闭。token 状态只保存在内存中。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::time::{Duration, Instant};

use axum::extract::ws::WebSocket;
use tokio::sync::oneshot;

/// 中继连接未能认领 token 的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClaimError {
    /// token 从未签发、已经配对或已被取消。
    Invalid,
    /// token 在第一个客户端连接之前已超过 TTL。
    Expired,
}

/// 连接客户端认领 token 后的身份。
pub(crate) enum RelayClaim {
    /// 第一个客户端：在该接收端等待对端 socket 到达。
    Wait(oneshot::Receiver<WebSocket>),
    /// 第二个客户端：把自己的 socket 交给等待中的第一个客户端。
    Join(oneshot::Sender<WebSocket>),
}

enum TicketState {
    /// 已签发但尚未被第一个客户端认领。
    Issued,
    /// 第一个客户端正在等待；其中保存的发送端会交出第二个客户端的 socket。
    Waiting(oneshot::Sender<WebSocket>),
}

struct Ticket {
    expires_at: Instant,
    state: TicketState,
}

/// 中继监听的内存 token 表。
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

    /// 签发一个全新的 32 位十六进制 token，自现在起 `token_ttl` 内有效。
    pub(crate) fn issue_token(&self) -> String {
        let mut tokens = self.lock();
        let now = Instant::now();
        // 已过期且 *未被认领* 的 token 会被立即清理。第一个客户端已在等待的票据
        // 则改由 `pair_timeout` 管理。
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

    /// 认领 `token`：第一个调用方成为等待者，第二个调用方
    /// 收到等待者的发送端（并消费一份 token 条目副本）。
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
            // 该票据是一次性的：上面已经移除，不会再插回。
            TicketState::Waiting(waiter) => Ok(RelayClaim::Join(waiter)),
        }
    }

    /// 丢弃仍在等待第二个客户端的票据（配对超时
    /// 或取消等待）。已交给第二个客户端的 token 已经不存在。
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

/// 来自线程 RNG 的 16 个随机字节，以十六进制编码（32 个字符）。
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
// 原生 mxpyrd 中继（裸 TCP，默认 9586）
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
