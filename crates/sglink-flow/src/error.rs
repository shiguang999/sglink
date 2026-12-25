// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-flow` 的错误类型。

use std::time::Duration;

use sglink_connect::{ConnectReport, Level};
use sglink_link::LinkError;
use sglink_rtc::PeerError;
use thiserror::Error;

/// 连接编排过程中的错误。
///
/// 四级回落中每一级的失败原因会写入 [`ConnectReport`] 的 `attempts[].detail`；
/// 全部层级都失败时返回 [`FlowError::ConnectFailed`]（内含完整报告），
/// 单次 `connect_peer` 的最近报告也可从 [`FlowClient::last_report`] 取得。
///
/// [`FlowClient::last_report`]: crate::FlowClient::last_report
#[derive(Debug, Error)]
pub enum FlowError {
    /// 信令 / 中继 / 链接层错误（`sglink-link`）。
    #[error("link error: {0}")]
    Link(#[from] LinkError),
    /// WebRTC 传输层错误（`sglink-rtc`）。
    #[error("webrtc error: {0}")]
    Rtc(#[from] PeerError),
    /// 本地 I/O 错误（TURN 凭据 HTTP 请求的 TCP 读写等）。
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// TLS 配置 / 握手错误（`https://` TURN 凭据请求的私有 CA 缺失、证书不受信任等）。
    #[error("TLS error: {0}")]
    Tls(String),
    /// 对端设备不在线（`lookup` 返回 `device_not_found`）。
    ///
    /// 仅在 [`FlowConfig::preflight_lookup`] 开启（默认）时由 `connect_peer`
    /// 快速返回；此时还没有跑回落引擎，`last_report()` 为 `None`。
    ///
    /// [`FlowConfig::preflight_lookup`]: crate::FlowConfig::preflight_lookup
    #[error("peer `{0}` is offline (not registered on the signaling server)")]
    PeerOffline(String),
    /// 四级回落全部失败；`report` 含每级尝试记录与失败原因。
    #[error("connection failed at every level: {}", summarize_report(.0))]
    ConnectFailed(ConnectReport),
    /// 信令内容不符合约定，或某一级报告成功却没有产生连接句柄。
    #[error("protocol error: {0}")]
    Protocol(String),
    /// 请求了尚未实现的层级。
    #[error("level `{0}` is not implemented yet")]
    UnimplementedLevel(Level),
    /// L1 局域网直连握手失败（6 位连接码不对、协议不匹配、对端非本协议等）。
    #[error("LAN direct handshake failed: {0}")]
    LanHandshake(String),
    /// 建连后的 6 位连接码 challenge-response 认证失败（错码 / 超时 / 帧协议不符）。
    ///
    /// 发生在 L2 / L3 / L4 建连成功之后（L1 的连接码握手在 `lan_connect` /
    /// `LanListener` 内完成）。该级按失败处理，回落引擎会继续尝试下一级；
    /// 未配置 `FlowConfig::connection_code` 时不会出现。
    #[error("connection code authentication failed: {0}")]
    Auth(String),
    /// `FlowConfig::connection_code` 不是合法的 6 位连接码（字符表外的字符 / 长度不对）。
    ///
    /// 这是**本地配置错误**：在 `connect_peer` / `accept_incoming` 开始前返回，
    /// 不跑回落引擎，`last_report()` 为 `None`。
    #[error("invalid connection code configuration: {0}")]
    ConnectionCode(String),
    /// `POST /api/turn-credentials` 返回非 200（例如 503 `turn_disabled`、429 `rate_limited`）。
    #[error("turn credentials request returned HTTP {status}: {body}")]
    TurnCredentials {
        /// HTTP 状态码。
        status: u16,
        /// 响应体（通常是 sglink-server 的 JSON 错误）。
        body: String,
    },
    /// `/api/turn-credentials` 响应不是预期的 HTTP / JSON。
    #[error("invalid turn credentials response: {0}")]
    TurnResponse(String),
    /// 连接在传输层失败（例如 RTC 在 DataChannel 打开后报告 `Failed`）。
    #[error("connection failed: {0}")]
    ConnectionFailed(String),
    /// 等待某个操作超时（`recv_timeout`、TURN 凭据 HTTP 等）。
    #[error("{operation} timed out after {elapsed:?}")]
    Timeout {
        /// 超时的操作。
        operation: &'static str,
        /// 等待时长。
        elapsed: Duration,
    },
}

impl FlowError {
    /// 若错误来自四级回落全部失败，返回其中的 [`ConnectReport`]。
    pub fn connect_report(&self) -> Option<&ConnectReport> {
        match self {
            Self::ConnectFailed(report) => Some(report),
            _ => None,
        }
    }
}

/// 把 `ConnectReport` 压成一行：`L1 局域网直连=失败; L2 P2P 直连=超时; ...`。
fn summarize_report(report: &ConnectReport) -> String {
    if report.attempts.is_empty() {
        return "no level was attempted".to_string();
    }
    report
        .attempts
        .iter()
        .map(|attempt| {
            let mut text = format!(
                "L{} {}={}",
                attempt.level.index() + 1,
                attempt.level.label(),
                attempt.outcome.label()
            );
            if let Some(detail) = &attempt.detail {
                text.push_str(&format!(" ({detail})"));
            }
            text
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sglink_connect::{AttemptOutcome, AttemptRecord};

    #[test]
    fn connect_failed_display_lists_every_attempt() {
        let report = ConnectReport {
            attempts: vec![
                AttemptRecord {
                    level: Level::LanDirect,
                    outcome: AttemptOutcome::Failed,
                    elapsed_ms: 0,
                    detail: Some("not implemented".to_string()),
                },
                AttemptRecord {
                    level: Level::P2p,
                    outcome: AttemptOutcome::TimedOut,
                    elapsed_ms: 500,
                    detail: Some("超时（500 ms）".to_string()),
                },
            ],
            final_level: None,
            elapsed_ms: 500,
        };
        let error = FlowError::ConnectFailed(report.clone());
        let text = error.to_string();
        assert!(text.contains("L1 局域网直连=失败"), "{text}");
        assert!(text.contains("L2 P2P 直连=超时"), "{text}");
        assert_eq!(error.connect_report(), Some(&report));
    }

    #[test]
    fn connect_failed_display_handles_empty_report() {
        let report = ConnectReport {
            attempts: Vec::new(),
            final_level: None,
            elapsed_ms: 0,
        };
        let error = FlowError::ConnectFailed(report);
        assert!(error.to_string().contains("no level was attempted"));
        assert!(error.connect_report().is_some());
    }

    #[test]
    fn only_connect_failed_exposes_a_report() {
        let error = FlowError::PeerOffline("bob".to_string());
        assert!(error.connect_report().is_none());
        assert!(error.to_string().contains("bob"));
    }
}
