// SPDX-License-Identifier: AGPL-3.0-or-later
//! 连接结果：每级尝试记录、最终层级与可序列化报告。

use serde::{Deserialize, Serialize};

use crate::Level;

/// 单级尝试的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptOutcome {
    /// 连接成功。
    Succeeded,
    /// 探针返回错误（非超时）。
    Failed,
    /// 超过该级超时仍未成功，该级尝试已被取消。
    TimedOut,
}

impl AttemptOutcome {
    /// 界面/日志使用的中文文案。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Succeeded => "成功",
            Self::Failed => "失败",
            Self::TimedOut => "超时",
        }
    }

    /// 是否为成功。
    pub const fn is_success(self) -> bool {
        matches!(self, Self::Succeeded)
    }
}

/// 一次层级尝试的记录（可序列化）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptRecord {
    /// 尝试的层级。
    pub level: Level,
    /// 结果：成功 / 失败 / 超时。
    pub outcome: AttemptOutcome,
    /// 本次尝试耗时（毫秒；测试使用暂停时钟时同样为虚拟耗时）。
    pub elapsed_ms: u64,
    /// 失败原因（探针错误信息或超时说明）；成功时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl AttemptRecord {
    /// 本次尝试是否成功。
    pub fn is_success(&self) -> bool {
        self.outcome.is_success()
    }
}

/// 一次完整连接尝试（四级回落）的结果报告，可序列化。
///
/// `attempts` 只包含**实际尝试过**的层级：成功即停，后面的层级不会出现；
/// 被禁用或被强制跳过的层级也不会出现。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectReport {
    /// 按尝试顺序排列的每级记录。
    pub attempts: Vec<AttemptRecord>,
    /// 最终成功的层级；全部失败或没有可尝试层级时为 `None`。
    pub final_level: Option<Level>,
    /// 本次连接总耗时（毫秒，含所有尝试与超时等待）。
    pub elapsed_ms: u64,
}

impl ConnectReport {
    /// 序列化为 JSON 字符串（便于写日志或持久化最近一次连接结果）。
    ///
    /// # Errors
    ///
    /// 序列化失败时返回 [`serde_json::Error`]（本类型为纯数据，正常不会失败）。
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// 从 JSON 字符串恢复报告（[`ConnectReport::to_json`] 的逆操作）。
    ///
    /// # Errors
    ///
    /// JSON 非法或字段不匹配时返回 [`serde_json::Error`]。
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    /// 是否已连接（`final_level` 为 `Some`）。
    pub fn is_connected(&self) -> bool {
        self.final_level.is_some()
    }

    /// 最终层级的中文文案；未连接时为 `None`。
    pub fn final_level_label(&self) -> Option<&'static str> {
        self.final_level.map(Level::label)
    }

    /// 状态文案：成功时为最终层级（如「局域网直连」），失败时为「连接失败」。
    pub fn status_text(&self) -> &'static str {
        self.final_level.map_or("连接失败", Level::label)
    }

    /// 取某一层级的尝试记录（未尝试则 `None`）。
    pub fn attempt_for(&self, level: Level) -> Option<&AttemptRecord> {
        self.attempts.iter().find(|attempt| attempt.level == level)
    }

    /// 最后一次尝试记录。
    pub fn last_attempt(&self) -> Option<&AttemptRecord> {
        self.attempts.last()
    }
}
