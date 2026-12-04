// SPDX-License-Identifier: AGPL-3.0-or-later
//! 能力协商（PRD FR-1/FR-2/FR-3）。
//!
//! 能力用字符串标识而非位图：**前向兼容**。新版本增加能力时，老版本只是不认识
//! 该字符串并忽略，不会因为位含义变化而误判。这与上游 `Hello.caps: Vec<String>`
//! 的做法一致。
//!
//! 能力分三类：
//! * **角色能力**：本设备能当被控端/主控端（PRD FR-3.1/3.2）；
//! * **模式能力**：支持互联模式/远程模式（PRD §4.2）；
//! * **功能能力**：文件、剪贴板、通知、音频、多屏（PRD FR-4/FR-5）。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// 一项能力。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Capability {
    // --- 角色 ---
    /// 可作为被控端（接受远程控制）。
    Host,
    /// 可作为主控端（发起远程控制）。
    Controller,
    // --- 模式 ---
    /// 支持互联模式（常驻会话）。
    Link,
    /// 支持远程模式（按需会话）。
    Remote,
    // --- 远程控制 ---
    /// 屏幕采集与视频流。
    Screen,
    /// 输入注入（键鼠）。
    Input,
    /// 多显示器切换。
    MultiDisplay,
    /// 声音采集。
    Audio,
    // --- 互联 ---
    /// 文件传输。
    Files,
    /// 剪贴板同步。
    Clipboard,
    /// 通知转发。
    Notifications,
    // --- 传输 ---
    /// 支持局域网直连。
    Lan,
    /// 支持打洞直连。
    Holepunch,
    /// 接受经中继转发。
    Relay,
}

impl Capability {
    /// 线上标识字符串。
    pub fn as_str(&self) -> &'static str {
        match self {
            Capability::Host => "host",
            Capability::Controller => "controller",
            Capability::Link => "link",
            Capability::Remote => "remote",
            Capability::Screen => "screen",
            Capability::Input => "input",
            Capability::MultiDisplay => "multi-display",
            Capability::Audio => "audio",
            Capability::Files => "files",
            Capability::Clipboard => "clipboard",
            Capability::Notifications => "notifications",
            Capability::Lan => "lan",
            Capability::Holepunch => "holepunch",
            Capability::Relay => "relay",
        }
    }

    /// 从线上标识解析；未知能力返回 `None`（**不报错**，前向兼容）。
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "host" => Capability::Host,
            "controller" => Capability::Controller,
            "link" => Capability::Link,
            "remote" => Capability::Remote,
            "screen" => Capability::Screen,
            "input" => Capability::Input,
            "multi-display" => Capability::MultiDisplay,
            "audio" => Capability::Audio,
            "files" => Capability::Files,
            "clipboard" => Capability::Clipboard,
            "notifications" => Capability::Notifications,
            "lan" => Capability::Lan,
            "holepunch" => Capability::Holepunch,
            "relay" => Capability::Relay,
            _ => return None,
        })
    }
}

/// 一组能力。
///
/// 用 `BTreeSet` 而非位图：集合运算直接、序列化稳定（同一集合总是产出同一字节序，
/// 便于测试与日志比对），且天然去重。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilitySet(BTreeSet<Capability>);

impl CapabilitySet {
    /// 空集。
    pub fn new() -> Self {
        Self(BTreeSet::new())
    }

    /// 加入一项能力。
    pub fn insert(&mut self, cap: Capability) -> &mut Self {
        self.0.insert(cap);
        self
    }

    /// 链式构造。
    pub fn with(mut self, cap: Capability) -> Self {
        self.0.insert(cap);
        self
    }

    /// 是否包含某项能力。
    pub fn has(&self, cap: Capability) -> bool {
        self.0.contains(&cap)
    }

    /// 能力数量。
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// 交集：双方都能做的。
    pub fn intersect(&self, other: &Self) -> Self {
        Self(self.0.intersection(&other.0).copied().collect())
    }

    /// 本端是否满足对端的全部要求。
    pub fn satisfies(&self, required: &Self) -> bool {
        required.0.is_subset(&self.0)
    }

    /// 转成线上字符串列表（按稳定顺序）。
    pub fn to_wire(&self) -> Vec<String> {
        self.0.iter().map(|c| c.as_str().to_owned()).collect()
    }

    /// 从线上字符串列表解析，忽略不认识的项。
    pub fn from_wire(items: &[String]) -> Self {
        Self(items.iter().filter_map(|s| Capability::parse(s)).collect())
    }

    /// 迭代器。
    pub fn iter(&self) -> impl Iterator<Item = &Capability> {
        self.0.iter()
    }
}

impl FromIterator<Capability> for CapabilitySet {
    fn from_iter<T: IntoIterator<Item = Capability>>(iter: T) -> Self {
        Self(iter.into_iter().collect())
    }
}

/// 一台 Windows 桌面被控端的典型能力集。
pub fn windows_host() -> CapabilitySet {
    CapabilitySet::new()
        .with(Capability::Host)
        .with(Capability::Link)
        .with(Capability::Remote)
        .with(Capability::Screen)
        .with(Capability::Input)
        .with(Capability::MultiDisplay)
        .with(Capability::Audio)
        .with(Capability::Files)
        .with(Capability::Clipboard)
        .with(Capability::Notifications)
        .with(Capability::Lan)
        .with(Capability::Holepunch)
        .with(Capability::Relay)
}

/// 一个浏览器主控端的能力集：能看能控，但不提供被控能力、不转发通知。
pub fn browser_controller() -> CapabilitySet {
    CapabilitySet::new()
        .with(Capability::Controller)
        .with(Capability::Remote)
        .with(Capability::Link)
        .with(Capability::Files)
        .with(Capability::Clipboard)
        .with(Capability::Lan)
        .with(Capability::Holepunch)
        .with(Capability::Relay)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_capability_round_trips_through_its_wire_name() {
        let all = [
            Capability::Host,
            Capability::Controller,
            Capability::Link,
            Capability::Remote,
            Capability::Screen,
            Capability::Input,
            Capability::MultiDisplay,
            Capability::Audio,
            Capability::Files,
            Capability::Clipboard,
            Capability::Notifications,
            Capability::Lan,
            Capability::Holepunch,
            Capability::Relay,
        ];
        for cap in all {
            assert_eq!(Capability::parse(cap.as_str()), Some(cap));
        }
    }

    #[test]
    fn unknown_capabilities_are_ignored_not_fatal() {
        let wire = vec!["screen".to_owned(), "quantum-teleport".to_owned(), "files".to_owned()];
        let set = CapabilitySet::from_wire(&wire);
        assert_eq!(set.len(), 2);
        assert!(set.has(Capability::Screen));
        assert!(set.has(Capability::Files));
    }

    #[test]
    fn wire_round_trip_is_stable() {
        let set = windows_host();
        let wire = set.to_wire();
        assert_eq!(CapabilitySet::from_wire(&wire), set);
        // 顺序稳定：同一集合两次序列化结果一致。
        assert_eq!(set.to_wire(), CapabilitySet::from_wire(&wire).to_wire());
    }

    #[test]
    fn intersect_keeps_only_mutual_capabilities() {
        let host = windows_host();
        let controller = browser_controller();
        let mutual = host.intersect(&controller);
        assert!(mutual.has(Capability::Files));
        assert!(mutual.has(Capability::Clipboard));
        assert!(!mutual.has(Capability::Screen), "browser does not capture screens");
        assert!(!mutual.has(Capability::Host), "browser is not a host");
    }

    #[test]
    fn satisfies_requires_superset() {
        let host = windows_host();
        let need = CapabilitySet::new().with(Capability::Screen).with(Capability::Input);
        assert!(host.satisfies(&need));
        let impossible = CapabilitySet::new().with(Capability::Screen).with(Capability::Host);
        assert!(host.satisfies(&impossible));
        assert!(!browser_controller().satisfies(&impossible));
    }

    #[test]
    fn empty_set_behaviour() {
        let empty = CapabilitySet::new();
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);
        assert!(!empty.has(Capability::Screen));
        // 空需求任何端都满足。
        assert!(empty.satisfies(&empty));
    }

    #[test]
    fn serde_round_trip_preserves_set() {
        let set = windows_host();
        let json = serde_json::to_string(&set).unwrap();
        let back: CapabilitySet = serde_json::from_str(&json).unwrap();
        assert_eq!(back, set);
    }
}
