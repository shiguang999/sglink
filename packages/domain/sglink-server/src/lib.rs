// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink Rust 服务端（v2）：9585 信令 + 自托管 TCP 中继 + 账号、
//! 设备与 TURN 凭据 API，9588 管理 API + 控制台，以及 9589
//! Web 客户端，全部集成在一个二进制中。账号、会话与设备状态持久化
//! 在 SQLite 中（`--db` / `SGLINK_DB_PATH`，默认 `sglink.db`）。
//!
//! CLI/环境配置、路由对照表以及 WebSocket 协议见本 crate 的 `README.md`。
//! 本 crate 只暴露集成测试所需的
//! 服务端接口：[`ServerConfig`]、[`Role`]、
//! [`RunningServer`]，以及纯 TURN REST 辅助函数 [`turn_password`]、
//! [`mint_credentials`]、[`is_expired`] 与 [`TurnCredentials`]。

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

/// Unix 秒时间戳，用于 `/health` 响应体。
pub(crate) fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// 共享的 `/health` JSON 响应体：`{ ok, service, version, time, uptime_secs, role }`。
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
