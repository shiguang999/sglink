// SPDX-License-Identifier: AGPL-3.0-or-later
//! 回落配置：每级超时、强制层级、禁用层级与尝试计划。

use std::collections::BTreeSet;
use std::time::Duration;

use crate::Level;

/// 每级超时配置。默认值按 v7 建议：L1 2s、L2 5s、L3 5s、L4 8s。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelTimeouts {
    timeouts: [Duration; Level::COUNT],
}

impl Default for LevelTimeouts {
    fn default() -> Self {
        Self {
            timeouts: [
                Duration::from_secs(2),
                Duration::from_secs(5),
                Duration::from_secs(5),
                Duration::from_secs(8),
            ],
        }
    }
}

impl LevelTimeouts {
    /// 按 L1 / L2 / L3 / L4 顺序构造每级超时。
    pub const fn new(
        lan_direct: Duration,
        p2p: Duration,
        tcp_relay: Duration,
        turn: Duration,
    ) -> Self {
        Self {
            timeouts: [lan_direct, p2p, tcp_relay, turn],
        }
    }

    /// 取某级超时。
    pub fn get(&self, level: Level) -> Duration {
        self.timeouts[level.index()]
    }

    /// 设置某级超时。
    pub fn set(&mut self, level: Level, timeout: Duration) {
        self.timeouts[level.index()] = timeout;
    }

    /// 链式设置某级超时。
    pub fn with(mut self, level: Level, timeout: Duration) -> Self {
        self.set(level, timeout);
        self
    }
}

/// 一次连接/重连的回落配置。
///
/// 默认按 L1 → L4 全部尝试，使用 [`LevelTimeouts::default`] 的超时。
///
/// **强制与禁用的优先级**：`force` 指定的层级是**唯一**尝试的层级；即使它同时也在
/// 禁用集合中，也仍然尝试（强制优先），其余层级全部跳过。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConnectConfig {
    timeouts: LevelTimeouts,
    forced: Option<Level>,
    disabled: BTreeSet<Level>,
}

impl ConnectConfig {
    /// 默认配置：L1 → L4 依次尝试，使用默认超时。
    pub fn new() -> Self {
        Self::default()
    }

    /// Web 客户端配置：浏览器不支持 L3 自研 TCP 中继 → L1 → L2 → L4（禁用 L3）。
    pub fn web() -> Self {
        Self::default().disable(Level::TcpRelay)
    }

    /// 仅尝试指定层级（等价于 [`ConnectConfig::force`]）。
    pub fn only(level: Level) -> Self {
        Self::default().force(level)
    }

    /// 强制只尝试 `level`（跳过其余层级，不回落）。
    pub fn force(mut self, level: Level) -> Self {
        self.forced = Some(level);
        self
    }

    /// 禁用 `level`（顺序回落时跳过它）。
    pub fn disable(mut self, level: Level) -> Self {
        self.disabled.insert(level);
        self
    }

    /// 取消禁用 `level`。
    pub fn enable(mut self, level: Level) -> Self {
        self.disabled.remove(&level);
        self
    }

    /// 替换整组每级超时。
    pub fn with_timeouts(mut self, timeouts: LevelTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// 设置某级超时。
    pub fn with_timeout(mut self, level: Level, timeout: Duration) -> Self {
        self.timeouts.set(level, timeout);
        self
    }

    /// 当前强制层级（若有）。
    pub fn forced_level(&self) -> Option<Level> {
        self.forced
    }

    /// 某级是否被禁用。
    pub fn is_disabled(&self, level: Level) -> bool {
        self.disabled.contains(&level)
    }

    /// 已禁用的层级集合。
    pub fn disabled_levels(&self) -> &BTreeSet<Level> {
        &self.disabled
    }

    /// 每级超时配置。
    pub fn timeouts(&self) -> &LevelTimeouts {
        &self.timeouts
    }

    /// 某级超时。
    pub fn timeout_for(&self, level: Level) -> Duration {
        self.timeouts.get(level)
    }

    /// 本次连接实际会尝试的层级顺序。
    ///
    /// - 设置了强制层级：只返回该级（强制优先于禁用）。
    /// - 否则：按 [`Level::ALL`] 顺序返回未被禁用的层级；可能为空（全部禁用）。
    pub fn plan(&self) -> Vec<Level> {
        match self.forced {
            Some(level) => vec![level],
            None => Level::ALL
                .into_iter()
                .filter(|level| !self.disabled.contains(level))
                .collect(),
        }
    }
}
