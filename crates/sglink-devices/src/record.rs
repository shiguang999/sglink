// SPDX-License-Identifier: AGPL-3.0-or-later
//! Device record model, normalization, and search helpers.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::DeviceError;

/// Current Unix time in seconds (0 if the clock is before the epoch).
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A device saved in the local "我的设备" archive.
///
/// The canonical form of a record is produced by [`DeviceRecord::new`] and
/// by the [`crate::DeviceStore`] mutators: `id` is lowercase with all
/// whitespace removed, `name`, `group`, `note` and `fingerprint` are trimmed,
/// a blank `name` falls back to the device ID and a blank `group` means
/// "ungrouped".
///
/// Deserialization is deliberately lenient for backward compatibility:
/// missing fields take their default values, `device_id` is accepted as an
/// alias for `id`, `alias` for `name`, and `last_seen` for `last_connected`.
/// Unknown fields are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceRecord {
    /// Canonical device ID: lowercase with all whitespace removed.
    ///
    /// `621 359 144` and `621359144` are the same device. IDs are arbitrary
    /// strings (the 9-character display form is the common case); an empty ID
    /// is rejected by the store.
    #[serde(alias = "device_id")]
    pub id: String,

    /// Display name or alias. A blank name falls back to the device ID.
    #[serde(alias = "alias")]
    pub name: String,

    /// Group label. An empty string means "ungrouped".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group: String,

    /// Whether the device is trusted (for example, skips first-connection
    /// confirmation).
    pub trusted: bool,

    /// Unix timestamp in seconds of the last successful connection.
    #[serde(alias = "last_seen", skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,

    /// Public-key fingerprint, if known (opaque string, e.g. `sha256:...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,

    /// Free-form note.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,

    /// Unix timestamp in seconds when the record was first added.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,

    /// Unix timestamp in seconds when the record was last modified.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

impl DeviceRecord {
    /// Create a record with defaults.
    ///
    /// The ID is canonicalized and a blank name falls back to the canonical
    /// ID. The store fills `created_at` / `updated_at` when the record is
    /// added; pass them explicitly with [`DeviceRecord::with_created_at`] and
    /// [`DeviceRecord::with_updated_at`] if the caller already knows them.
    pub fn new(id: impl AsRef<str>, name: impl AsRef<str>) -> Self {
        let id = normalize_id(id.as_ref());
        let name = normalize_name(name.as_ref(), &id);
        Self {
            id,
            name,
            ..Self::default()
        }
    }

    /// Set the group label (trimmed; blank means "ungrouped").
    pub fn with_group(mut self, group: impl AsRef<str>) -> Self {
        self.group = normalize_group(group.as_ref());
        self
    }

    /// Set the trust flag.
    pub fn with_trusted(mut self, trusted: bool) -> Self {
        self.trusted = trusted;
        self
    }

    /// Set the last-connected timestamp (Unix seconds).
    pub fn with_last_connected(mut self, at: u64) -> Self {
        self.last_connected = Some(at);
        self
    }

    /// Set the public-key fingerprint (trimmed; blank clears it).
    pub fn with_fingerprint(mut self, fingerprint: impl AsRef<str>) -> Self {
        self.fingerprint = normalize_fingerprint(fingerprint.as_ref());
        self
    }

    /// Set the free-form note (trimmed; blank clears it).
    pub fn with_note(mut self, note: impl AsRef<str>) -> Self {
        self.note = note.as_ref().trim().to_owned();
        self
    }

    /// Set the creation timestamp (Unix seconds).
    pub fn with_created_at(mut self, at: u64) -> Self {
        self.created_at = Some(at);
        self
    }

    /// Set the last-modified timestamp (Unix seconds).
    pub fn with_updated_at(mut self, at: u64) -> Self {
        self.updated_at = Some(at);
        self
    }

    /// Whether this record matches a search query.
    ///
    /// Matching is a case-insensitive substring test over the display name
    /// and the canonical device ID, with all whitespace removed from both
    /// sides. An empty or whitespace-only query matches every record.
    pub fn matches(&self, query: &str) -> bool {
        let needle = normalize_search(query);
        if needle.is_empty() {
            return true;
        }
        normalize_search(&self.name).contains(&needle)
            || normalize_search(&self.id).contains(&needle)
    }

    /// Device ID formatted for display.
    ///
    /// Nine-character alphanumeric IDs are grouped as `621 359 144` /
    /// `BD9 360 3B6` (uppercase); any other ID is returned unchanged.
    pub fn display_id(&self) -> String {
        format_device_id(&self.id)
    }
}

/// Format a device ID for display.
///
/// Nine-character alphanumeric IDs are grouped as `621 359 144` or
/// `BD9 360 3B6` (uppercase); any other ID is returned unchanged. This is
/// presentation only: the stored ID stays canonical and unformatted.
pub fn format_device_id(id: &str) -> String {
    let compact: String = id.chars().filter(|ch| !ch.is_whitespace()).collect();
    if compact.len() == 9 && compact.chars().all(|ch| ch.is_ascii_alphanumeric()) {
        let upper = compact.to_ascii_uppercase();
        format!("{} {} {}", &upper[0..3], &upper[3..6], &upper[6..9])
    } else {
        id.to_owned()
    }
}

/// A partial update applied with [`crate::DeviceStore::update`].
///
/// Every field is optional: `None` leaves the stored value untouched. For
/// string fields an empty value clears it (`group`, `note`, `fingerprint`)
/// or resets the name to the device ID (`name`).
///
/// ```
/// use sglink_devices::DeviceUpdate;
///
/// let patch = DeviceUpdate::new().name("办公室电脑").group("办公").trusted(true);
/// assert!(!patch.is_empty());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceUpdate {
    /// New display name / alias; blank resets it to the device ID.
    pub name: Option<String>,
    /// New group; blank removes the record from any group.
    pub group: Option<String>,
    /// New trust flag.
    pub trusted: Option<bool>,
    /// New free-form note; blank clears it.
    pub note: Option<String>,
    /// New public-key fingerprint; blank clears it.
    pub fingerprint: Option<String>,
    /// New last-connected timestamp (Unix seconds).
    pub last_connected: Option<u64>,
}

impl DeviceUpdate {
    /// Create an empty update (all fields `None`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the display name / alias.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Set the group (blank means "ungrouped").
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    /// Set the trust flag.
    pub fn trusted(mut self, trusted: bool) -> Self {
        self.trusted = Some(trusted);
        self
    }

    /// Set the note (blank clears it).
    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// Set the fingerprint (blank clears it).
    pub fn fingerprint(mut self, fingerprint: impl Into<String>) -> Self {
        self.fingerprint = Some(fingerprint.into());
        self
    }

    /// Set the last-connected timestamp (Unix seconds).
    pub fn last_connected(mut self, at: u64) -> Self {
        self.last_connected = Some(at);
        self
    }

    /// Whether no field is set.
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.group.is_none()
            && self.trusted.is_none()
            && self.note.is_none()
            && self.fingerprint.is_none()
            && self.last_connected.is_none()
    }
}

/// Canonicalize a device ID: drop all whitespace and lowercase.
pub(crate) fn normalize_id(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

/// Trim a display name; a blank name falls back to the canonical ID.
pub(crate) fn normalize_name(raw: &str, id: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        id.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Trim a group label; an empty label means "ungrouped".
pub(crate) fn normalize_group(raw: &str) -> String {
    raw.trim().to_owned()
}

/// Trim a fingerprint; a blank value is no fingerprint at all.
pub(crate) fn normalize_fingerprint(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Normalize a record before it enters the store.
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

/// Normalize text for search: drop all whitespace and lowercase.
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
