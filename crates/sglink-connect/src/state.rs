// SPDX-License-Identifier: AGPL-3.0-or-later
//! 有状态连接引擎与可序列化连接状态。

use serde::{Deserialize, Serialize};

use crate::config::ConnectConfig;
use crate::engine::{Probe, connect_with};
use crate::level::Level;
use crate::report::ConnectReport;

/// 引擎对外的连接状态（可序列化，内部标签字段为 `state`）。
///
/// 序列化示例：`{"state":"connected","level":"p2p"}`、`{"state":"disconnected"}`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ConnectionState {
    /// 未连接（初始状态，或调用 [`ConnectionEngine::disconnect`] 之后）。
    Disconnected,
    /// 正在连接（`connect` 执行期间）。
    Connecting,
    /// 已连接，`level` 为最终成功的层级。
    Connected {
        /// 当前连接层级。
        level: Level,
    },
    /// 本次连接的全部尝试均失败（或没有可尝试的层级）。
    Failed,
}

impl ConnectionState {
    /// 状态文案：`未连接` / `正在连接` / 层级文案 / `连接失败`。
    pub fn label(&self) -> &'static str {
        match self {
            Self::Disconnected => "未连接",
            Self::Connecting => "正在连接",
            Self::Connected { level } => level.label(),
            Self::Failed => "连接失败",
        }
    }

    /// 已连接时返回当前层级。
    pub fn level(&self) -> Option<Level> {
        match self {
            Self::Connected { level } => Some(*level),
            _ => None,
        }
    }

    /// 是否处于已连接状态。
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }
}

/// 可序列化的连接快照：当前状态 + 最近一次连接报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionSnapshot {
    /// 当前连接状态。
    pub state: ConnectionState,
    /// 最近一次 `connect` 的报告；尚未连接过时为 `None`。
    pub last_report: Option<ConnectReport>,
}

/// 有状态的四级回落连接引擎。
///
/// 保存配置、当前状态与最近一次报告。`connect` 每次都从 [`ConnectConfig::plan`] 的第一级
/// （默认 L1 局域网直连）开始，不会沿用上一次成功的层级；因此断开后再次 `connect`
/// 就是「从 L1 重新尝试」的重连。
#[derive(Debug, Clone)]
pub struct ConnectionEngine {
    config: ConnectConfig,
    state: ConnectionState,
    last_report: Option<ConnectReport>,
}

impl Default for ConnectionEngine {
    fn default() -> Self {
        Self::new(ConnectConfig::default())
    }
}

impl ConnectionEngine {
    /// 用给定配置创建引擎（初始状态 [`ConnectionState::Disconnected`]）。
    pub fn new(config: ConnectConfig) -> Self {
        Self {
            config,
            state: ConnectionState::Disconnected,
            last_report: None,
        }
    }

    /// 当前配置。
    pub fn config(&self) -> &ConnectConfig {
        &self.config
    }

    /// 替换配置（只影响之后的 `connect`，不改变当前状态）。
    pub fn set_config(&mut self, config: ConnectConfig) {
        self.config = config;
    }

    /// 当前状态。
    pub fn state(&self) -> &ConnectionState {
        &self.state
    }

    /// 当前状态文案（`未连接` / `正在连接` / `局域网直连` 等 / `连接失败`）。
    pub fn status_text(&self) -> &'static str {
        self.state.label()
    }

    /// 最近一次 `connect` 的报告；尚未连接过时为 `None`。
    pub fn last_report(&self) -> Option<&ConnectReport> {
        self.last_report.as_ref()
    }

    /// 是否已连接。
    pub fn is_connected(&self) -> bool {
        self.state.is_connected()
    }

    /// 已连接时的当前层级。
    pub fn connected_level(&self) -> Option<Level> {
        self.state.level()
    }

    /// 可序列化的连接快照（状态 + 最近报告）。
    pub fn snapshot(&self) -> ConnectionSnapshot {
        ConnectionSnapshot {
            state: self.state.clone(),
            last_report: self.last_report.clone(),
        }
    }

    /// 按当前配置执行一次完整回落尝试，并更新状态与最近报告。
    ///
    /// 每次都从计划的第一级（默认 L1）开始；成功即停，全部失败则状态为
    /// [`ConnectionState::Failed`]。返回本次报告。
    pub async fn connect<P>(&mut self, probe: &P) -> ConnectReport
    where
        P: Probe + ?Sized,
    {
        self.state = ConnectionState::Connecting;
        let report = connect_with(probe, &self.config).await;
        self.state = match report.final_level {
            Some(level) => ConnectionState::Connected { level },
            None => ConnectionState::Failed,
        };
        self.last_report = Some(report.clone());
        report
    }

    /// 主动断开：状态回到 [`ConnectionState::Disconnected`]，保留最近一次报告。
    ///
    /// 之后调用 [`ConnectionEngine::connect`] 会重新从 L1 开始。
    pub fn disconnect(&mut self) {
        self.state = ConnectionState::Disconnected;
    }

    /// 重连：先断开再连接，始终从计划的第一级（默认 L1）重新开始。
    pub async fn reconnect<P>(&mut self, probe: &P) -> ConnectReport
    where
        P: Probe + ?Sized,
    {
        self.disconnect();
        self.connect(probe).await
    }
}

impl ConnectionSnapshot {
    /// 序列化为 JSON 字符串（便于把当前状态/最近报告交给 UI 或持久化）。
    ///
    /// # Errors
    ///
    /// 序列化失败时返回 [`serde_json::Error`]（本类型为纯数据，正常不会失败）。
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// 从 JSON 字符串恢复快照（[`ConnectionSnapshot::to_json`] 的逆操作）。
    ///
    /// # Errors
    ///
    /// JSON 非法或字段不匹配时返回 [`serde_json::Error`]。
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}
