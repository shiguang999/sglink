// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 四级回落连接引擎。
//!
//! 依据 `docs/deploy/连接与端口方案-v7-四级回落.md`：
//! 按 **L1 局域网直连 → L2 P2P 直连 → L3 自研 TCP 中继 → L4 TURN 中继** 的顺序尝试，
//! **失败才降级**，任一级成功即停止；断开后重新从 L1 开始。
//!
//! 本 crate 只负责「顺序、超时、降级、记录、状态文案」这些可单测的编排逻辑；
//! 每一级真正的连接动作由调用方通过 [`Probe`] 注入（真实实现后续接入 mDNS/9587、
//! ICE、9585/TCP 中继、TURN）。因此本 crate 不依赖真实网络，测试可用
//! `tokio::time::pause` 确定性推进时间。
//!
//! # 行为约定
//!
//! - 尝试顺序固定为 [`Level::ALL`]（L1 → L4），**只按顺序**，不会因「另一级更快」而切换。
//! - 每级有独立超时（[`LevelTimeouts`]，默认按 v7：L1 2s、L2 5s、L3 5s、L4 8s）；
//!   超时与返回错误都算该级失败，继续下一级。
//! - 任一级成功立即返回，不再尝试后续层级。
//! - **强制**（[`ConnectConfig::force`]）后只尝试该级；**禁用**（[`ConnectConfig::disable`]）
//!   则跳过该级；强制优先于禁用。
//! - 每次 [`connect_with`] / [`ConnectionEngine::connect`] 都从计划的第一级开始，
//!   所以断开（[`ConnectionEngine::disconnect`]）后重连会重新从 L1 开始。
//! - 结果记录在可序列化的 [`ConnectReport`] / [`ConnectionState`] 中，含每级结果、耗时与最终层级。
//!
//! # 示例
//!
//! ```
//! use sglink_connect::{connect_with, ConnectConfig, Level, ProbeError};
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! // 假探针：L1 失败，L2 成功。
//! let probe = |level: Level| async move {
//!     match level {
//!         Level::LanDirect => Err(ProbeError::new("no LAN peer")),
//!         _ => Ok(()),
//!     }
//! };
//!
//! let report = connect_with(&probe, &ConnectConfig::default()).await;
//! assert_eq!(report.final_level, Some(Level::P2p));
//! assert_eq!(report.status_text(), "P2P 直连");
//! assert_eq!(report.attempts.len(), 2);
//! # }
//! ```
//!
//! 注意：`connect_with` 使用 `tokio::time::timeout`，必须在 tokio 运行时内调用。

mod config;
mod engine;
mod level;
mod report;
mod state;

#[cfg(test)]
mod tests;

pub use config::{ConnectConfig, LevelTimeouts};
pub use engine::{Probe, ProbeError, ProbeFuture, ProbeResult, connect_with};
pub use level::Level;
pub use report::{AttemptOutcome, AttemptRecord, ConnectReport};
pub use state::{ConnectionEngine, ConnectionSnapshot, ConnectionState};
