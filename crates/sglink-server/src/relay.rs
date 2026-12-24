// SPDX-License-Identifier: AGPL-3.0-or-later
//! Self-hosted TCP relay bookkeeping (v7 L3, `GET /relay?token=...` on 9585/TCP).
//!
//! A short-lived, single-use token pairs exactly two WebSocket connections.
//! The first connection to arrive waits for the second (bounded by
//! `pair_timeout`); once both are present the caller pipes binary/text frames
//! between them until one side closes. Token state lives in memory only.

use std::collections::HashMap;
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
