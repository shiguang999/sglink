// SPDX-License-Identifier: AGPL-3.0-or-later
//! 设备记录模型、归一化与搜索辅助函数。

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::DeviceError;

/// 当前 Unix 秒时间戳（时钟早于纪元时为 0）。
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// 保存在本地「我的设备」档案中的设备。
///
/// 记录的规范形式由 [`DeviceRecord::new`] 与
/// [`crate::DeviceStore`] 的修改方法产生：`id` 为小写并移除
/// 所有空白，`name`、`group`、`note` 与 `fingerprint` 会 trim，
/// 空白 `name` 回退为设备 ID，空白 `group` 表示
/// 「未分组」。
///
/// 为向后兼容，反序列化刻意宽松：
/// 缺失字段取默认值，`device_id` 可作为
/// `id` 的别名，`alias` 作为 `name`，`last_seen` 作为 `last_connected`。
/// 未知字段会被忽略。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceRecord {
    /// 规范设备 ID：小写并移除所有空白。
    ///
    /// `621 359 144` 与 `621359144` 是同一台设备。ID 可以是任意
    /// 字符串（常见的 9 位展示形式只是其中一种）；空 ID
    /// 会被存储拒绝。
    #[serde(alias = "device_id")]
    pub id: String,

    /// 显示名称或别名。空白名称回退为设备 ID。
    #[serde(alias = "alias")]
    pub name: String,

    /// 分组标签。空字符串表示「未分组」。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group: String,

    /// 设备是否受信任（例如跳过首次连接
    /// 确认）。
    pub trusted: bool,

    /// 最近一次成功连接的 Unix 秒时间戳。
    #[serde(alias = "last_seen", skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,

    /// 公钥指纹（如已知；不透明字符串，例如 `sha256:...`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,

    /// 自由格式备注。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,

    /// 记录首次添加时的 Unix 秒时间戳。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,

    /// 记录最近一次修改时的 Unix 秒时间戳。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

impl DeviceRecord {
    /// 用默认值创建记录。
    ///
    /// ID 会被规范化，空白名称回退为规范 ID。
    /// 记录添加时存储会填入 `created_at` / `updated_at`；
    /// 若调用方已有这些值，可用 [`DeviceRecord::with_created_at`] 与
    /// [`DeviceRecord::with_updated_at`] 显式传入。
    pub fn new(id: impl AsRef<str>, name: impl AsRef<str>) -> Self {
        let id = normalize_id(id.as_ref());
        let name = normalize_name(name.as_ref(), &id);
        Self {
            id,
            name,
            ..Self::default()
        }
    }

    /// 设置分组标签（会 trim；空白表示「未分组」）。
    pub fn with_group(mut self, group: impl AsRef<str>) -> Self {
        self.group = normalize_group(group.as_ref());
        self
    }

    /// 设置信任标志。
    pub fn with_trusted(mut self, trusted: bool) -> Self {
        self.trusted = trusted;
        self
    }

    /// 设置最近连接时间戳（Unix 秒）。
    pub fn with_last_connected(mut self, at: u64) -> Self {
        self.last_connected = Some(at);
        self
    }

    /// 设置公钥指纹（会 trim；空白表示清除）。
    pub fn with_fingerprint(mut self, fingerprint: impl AsRef<str>) -> Self {
        self.fingerprint = normalize_fingerprint(fingerprint.as_ref());
        self
    }

    /// 设置自由格式备注（会 trim；空白表示清除）。
    pub fn with_note(mut self, note: impl AsRef<str>) -> Self {
        self.note = note.as_ref().trim().to_owned();
        self
    }

    /// 设置创建时间戳（Unix 秒）。
    pub fn with_created_at(mut self, at: u64) -> Self {
        self.created_at = Some(at);
        self
    }

    /// 设置最近修改时间戳（Unix 秒）。
    pub fn with_updated_at(mut self, at: u64) -> Self {
        self.updated_at = Some(at);
        self
    }

    /// 本条记录是否匹配搜索查询。
    ///
    /// 匹配是对显示名称和规范设备 ID 的大小写不敏感子串测试，
    /// 两侧都移除所有空白。空查询或仅含空白的查询
    /// 匹配所有记录。
    pub fn matches(&self, query: &str) -> bool {
        let needle = normalize_search(query);
        if needle.is_empty() {
            return true;
        }
        normalize_search(&self.name).contains(&needle)
            || normalize_search(&self.id).contains(&needle)
    }

    /// 用于展示的设备 ID 格式。
    ///
    /// 9 位字母数字 ID 会分组为 `621 359 144` /
    /// `BD9 360 3B6`（大写）；其它 ID 原样返回。
    pub fn display_id(&self) -> String {
        format_device_id(&self.id)
    }
}

/// 把设备 ID 格式化为展示形式。
///
/// 9 位字母数字 ID 会分组为 `621 359 144` 或
/// `BD9 360 3B6`（大写）；其它 ID 原样返回。这仅是
/// 展示：存储的 ID 保持规范且不格式化。
pub fn format_device_id(id: &str) -> String {
    let compact: String = id.chars().filter(|ch| !ch.is_whitespace()).collect();
    if compact.len() == 9 && compact.chars().all(|ch| ch.is_ascii_alphanumeric()) {
        let upper = compact.to_ascii_uppercase();
        format!("{} {} {}", &upper[0..3], &upper[3..6], &upper[6..9])
    } else {
        id.to_owned()
    }
}

/// 使用 [`crate::DeviceStore::update`] 应用的部分更新。
///
/// 每个字段都是可选的：`None` 保持存储值不变。对于
/// 字符串字段，空值会清除它（`group`、`note`、`fingerprint`）
/// 或把名称重置为设备 ID（`name`）。
///
/// ```
/// use sglink_devices::DeviceUpdate;
///
/// let patch = DeviceUpdate::new().name("办公室电脑").group("办公").trusted(true);
/// assert!(!patch.is_empty());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceUpdate {
    /// 新的显示名称 / 别名；空白会重置为设备 ID。
    pub name: Option<String>,
    /// 新的分组；空白会把记录移出所有分组。
    pub group: Option<String>,
    /// 新的信任标志。
    pub trusted: Option<bool>,
    /// 新的自由格式备注；空白表示清除。
    pub note: Option<String>,
    /// 新的公钥指纹；空白表示清除。
    pub fingerprint: Option<String>,
    /// 新的最近连接时间戳（Unix 秒）。
    pub last_connected: Option<u64>,
}

impl DeviceUpdate {
    /// 创建空更新（所有字段均为 `None`）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 设置显示名称 / 别名。
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// 设置分组（空白表示「未分组」）。
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    /// 设置信任标志。
    pub fn trusted(mut self, trusted: bool) -> Self {
        self.trusted = Some(trusted);
        self
    }

    /// 设置备注（空白表示清除）。
    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// 设置指纹（空白表示清除）。
    pub fn fingerprint(mut self, fingerprint: impl Into<String>) -> Self {
        self.fingerprint = Some(fingerprint.into());
        self
    }

    /// 设置最近连接时间戳（Unix 秒）。
    pub fn last_connected(mut self, at: u64) -> Self {
        self.last_connected = Some(at);
        self
    }

    /// 是否没有设置任何字段。
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.group.is_none()
            && self.trusted.is_none()
            && self.note.is_none()
            && self.fingerprint.is_none()
            && self.last_connected.is_none()
    }
}

/// 规范化设备 ID：移除所有空白并转为小写。
pub(crate) fn normalize_id(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

/// trim 显示名称；空白名称回退为规范 ID。
pub(crate) fn normalize_name(raw: &str, id: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        id.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// trim 分组标签；空标签表示「未分组」。
pub(crate) fn normalize_group(raw: &str) -> String {
    raw.trim().to_owned()
}

/// trim 指纹；空白值表示没有指纹。
pub(crate) fn normalize_fingerprint(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// 在记录进入存储之前对其进行规范化。
pub(crate) fn normalize_record(mut record: DeviceRecord) -> Result<DeviceRecord, DeviceError> {
    record.id = normalize_id(&record.id);
    if record.id.is_empty() {
        return Err(DeviceError::InvalidId);
    }
    record.name = normalize_name(&record.name, &record.id);
    record.group = normalize_group(&record.group);
    record.note = record.note.trim().to_owned();
    record.fingerprint = record
        .fingerprint
        .as_deref()
        .and_then(normalize_fingerprint);
    Ok(record)
}

/// 为搜索规范化文本：移除所有空白并转为小写。
fn normalize_search(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_ids_names_groups_and_optional_fields() {
        let record = DeviceRecord::new("  621 359 144 ", "  我的手机  ")
            .with_group(" 办公 ")
            .with_note(" 备注 ")
            .with_fingerprint("  sha256:abc  ");
        assert_eq!(record.id, "621359144");
        assert_eq!(record.name, "我的手机");
        assert_eq!(record.group, "办公");
        assert_eq!(record.note, "备注");
        assert_eq!(record.fingerprint.as_deref(), Some("sha256:abc"));
        assert!(!record.trusted);
        assert_eq!(record.last_connected, None);
    }

    #[test]
    fn blank_name_falls_back_to_id_and_blank_fingerprint_is_none() {
        let record = DeviceRecord::new("BD9 360 3B6", "   ").with_fingerprint("   ");
        assert_eq!(record.id, "bd93603b6");
        assert_eq!(record.name, "bd93603b6");
        assert_eq!(record.fingerprint, None);
    }

    #[test]
    fn format_device_id_groups_nine_character_ids() {
        assert_eq!(format_device_id("621359144"), "621 359 144");
        assert_eq!(format_device_id("621 359 144"), "621 359 144");
        assert_eq!(format_device_id("bd93603b6"), "BD9 360 3B6");
        assert_eq!(format_device_id("0123456789abcdef"), "0123456789abcdef");
        assert_eq!(format_device_id("short"), "short");
        assert_eq!(format_device_id("62135914"), "62135914");
        assert_eq!(
            DeviceRecord::new("621359144", "x").display_id(),
            "621 359 144"
        );
    }

    #[test]
    fn search_normalizes_case_and_whitespace() {
        let record = DeviceRecord::new("621 359 144", "我的手机 · Pixel 8");
        assert!(record.matches("pixel"));
        assert!(record.matches("PIXEL   8"));
        assert!(record.matches("我的 手机"));
        assert!(record.matches("621359144"));
        assert!(record.matches("621 359 144"));
        assert!(record.matches("   "));
        assert!(!record.matches("macbook"));
        assert!(!record.matches("144621"));
    }

    #[test]
    fn serde_defaults_missing_fields_and_accepts_legacy_aliases()
    -> Result<(), Box<dyn std::error::Error>> {
        let bare: DeviceRecord = serde_json::from_str(r#"{"id":"621359144"}"#)?;
        assert_eq!(bare.id, "621359144");
        assert_eq!(bare.name, "");
        assert!(!bare.trusted);
        assert_eq!(bare.group, "");
        assert_eq!(bare.last_connected, None);
        assert_eq!(bare.fingerprint, None);

        let legacy: DeviceRecord = serde_json::from_str(
            r#"{"device_id":"BD9 360 3B6","alias":"旧电脑","last_seen":1700000000,"unknown_field":true}"#,
        )?;
        assert_eq!(legacy.id, "BD9 360 3B6");
        assert_eq!(legacy.name, "旧电脑");
        assert_eq!(legacy.last_connected, Some(1_700_000_000));
        Ok(())
    }

    #[test]
    fn serde_round_trip_preserves_all_fields() -> Result<(), Box<dyn std::error::Error>> {
        let record = DeviceRecord::new("621359144", "手机")
            .with_group("办公")
            .with_trusted(true)
            .with_last_connected(1_766_000_000)
            .with_fingerprint("sha256:deadbeef")
            .with_note("备用机")
            .with_created_at(1_700_000_000)
            .with_updated_at(1_766_000_000);
        let json = serde_json::to_string(&record)?;
        let parsed: DeviceRecord = serde_json::from_str(&json)?;
        assert_eq!(parsed, record);
        Ok(())
    }

    #[test]
    fn serializes_canonical_field_names_and_skips_empty_values()
    -> Result<(), Box<dyn std::error::Error>> {
        let record = DeviceRecord::new("621359144", "手机");
        let value = serde_json::to_value(&record)?;
        assert_eq!(value["id"], "621359144");
        assert_eq!(value["name"], "手机");
        assert_eq!(value["trusted"], false);
        assert!(value.get("group").is_none());
        assert!(value.get("note").is_none());
        assert!(value.get("fingerprint").is_none());
        assert!(value.get("last_connected").is_none());
        Ok(())
    }

    #[test]
    fn device_update_builders_and_emptiness() {
        assert!(DeviceUpdate::new().is_empty());
        let patch = DeviceUpdate::new()
            .name("新名字")
            .group("家里")
            .trusted(true)
            .note("备注")
            .fingerprint("sha256:abc")
            .last_connected(42);
        assert!(!patch.is_empty());
        assert_eq!(patch.name.as_deref(), Some("新名字"));
        assert_eq!(patch.group.as_deref(), Some("家里"));
        assert_eq!(patch.trusted, Some(true));
        assert_eq!(patch.note.as_deref(), Some("备注"));
        assert_eq!(patch.fingerprint.as_deref(), Some("sha256:abc"));
        assert_eq!(patch.last_connected, Some(42));
    }

    #[test]
    fn now_unix_is_after_the_epoch() {
        assert!(now_unix() > 0);
    }
}
