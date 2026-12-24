// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink Rust server (WP4 skeleton): 9585 signaling + self-hosted TCP relay,
//! 9588 admin placeholder and 9589 web placeholder, in one binary.
//!
//! See this crate's `README.md` for CLI/environment configuration, the route
//! table and the WebSocket protocols. The crate exposes just enough of the
//! server for integration tests: [`ServerConfig`], [`Role`] and
//! [`RunningServer`].

mod config;
mod pages;
mod relay;
mod server;
mod signal;

use std::time::Instant;

use serde_json::{Value, json};

pub use config::{ConfigError, Role, ServerConfig};
pub use server::{RunningServer, ServerError};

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
