// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink Rust server (v2): 9585 signaling + self-hosted TCP relay + account,
//! device and TURN-credential APIs, 9588 admin API + console, and the 9589
//! web client, in one binary. Account, session and device state is persisted
//! in SQLite (`--db` / `SGLINK_DB_PATH`, default `sglink.db`).
//!
//! See this crate's `README.md` for CLI/environment configuration, the route
//! table and the WebSocket protocols. The crate exposes just enough of the
//! server for integration tests: [`ServerConfig`], [`Role`],
//! [`RunningServer`] and the pure TURN REST helpers [`turn_password`],
//! [`mint_credentials`], [`is_expired`] and [`TurnCredentials`].

mod admin;
mod admin_auth;
mod api;
mod auth;
mod config;
mod db;
mod devices;
mod mxpyrd_ws;
mod pages;
mod relay;
mod resources;
mod server;
mod signal;
mod state;
mod turn;

use std::time::Instant;

use serde_json::{Value, json};

pub use config::{ConfigError, Role, ServerConfig, ServerOptions};
pub use db::StoreError;
pub use server::{RelayTcp, RunningServer, ServerError};
pub use turn::{TurnCredentials, is_expired, mint_credentials, turn_password};

/// Unix timestamp in seconds, used by the `/health` payloads.
pub(crate) fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Shared `/health` JSON body: `{ ok, service, version, time, uptime_secs, role }`.
pub(crate) fn health_json(service: &str, role: Role, started_at: Instant) -> Value {
    json!({
        "ok": true,
        "service": service,
        "version": env!("CARGO_PKG_VERSION"),
        "time": unix_secs(),
        "uptime_secs": started_at.elapsed().as_secs(),
        "role": role.as_str(),
    })
}
