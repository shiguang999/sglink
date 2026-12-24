// SPDX-License-Identifier: AGPL-3.0-or-later
//! JSON-backed device archive and its CRUD / search API.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::DeviceError;
use crate::path::devices_path;
use crate::record::{
    DeviceRecord, DeviceUpdate, normalize_fingerprint, normalize_group, normalize_id,
    normalize_name, normalize_record, now_unix,
};

/// Highest store file version this build reads, and the version it writes.
pub const STORE_VERSION: u32 = 1;

/// UTF-8 byte-order mark that may prefix files edited on Windows.
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// Sequence used to keep temporary file names unique within one process.
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// On-disk document written by [`DeviceStore::save_to`].
#[derive(Debug, Serialize)]
struct DeviceFileRef<'a> {
    version: u32,
    devices: Vec<&'a DeviceRecord>,
}

/// Device list read by [`DeviceStore::load`] after the version probe.
#[derive(Debug, Deserialize)]
struct DeviceList {
    #[serde(default)]
    devices: Vec<DeviceRecord>,
}

/// Reads only the top-level version so a newer file is rejected before its
/// records are interpreted.
#[derive(Debug, Deserialize)]
struct VersionProbe {
    #[serde(default)]
    version: Option<u32>,
}

/// Local archive of saved devices ("我的设备").
///
/// Records are kept in memory, keyed by canonical device ID. Load with
/// [`DeviceStore::load`] (a missing file is an empty archive) or
/// [`DeviceStore::load_from_dir`]; mutations change memory only, and
/// [`DeviceStore::save`] / [`DeviceStore::save_to`] persist atomically. See
/// the [crate docs](crate) for the file format and failure behaviour.
///
/// # Example
///
/// ```
/// use sglink_devices::{DeviceRecord, DeviceStore};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut store = DeviceStore::new();
/// store.add(DeviceRecord::new("621 359 144", "我的手机"))?;
/// assert_eq!(store.get("621 359 144").map(|d| d.name.as_str()), Some("我的手机"));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Default)]
pub struct DeviceStore {
    path: Option<PathBuf>,
    devices: BTreeMap<String, DeviceRecord>,
}

impl DeviceStore {
    /// Create an empty, unbound store.
    ///
    /// Use [`DeviceStore::load`] to bind a path, or [`DeviceStore::set_path`]
    /// before calling [`DeviceStore::save`]; `save_to(path)` works unbound.
    pub fn new() -> Self {
        Self::default()
    }

    /// Load the archive at `path` and bind the store to it.
    ///
    /// A missing file yields an empty store bound to `path`. Invalid JSON,
    /// invalid records and duplicate IDs are reported as errors; `load` never
    /// modifies the file.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Io`] for read failures other than "not found",
    /// [`DeviceError::Corrupt`] for malformed JSON or an unexpected shape,
    /// [`DeviceError::UnsupportedVersion`] for a newer file version,
    /// [`DeviceError::InvalidRecord`] for a record with an empty ID, and
    /// [`DeviceError::DuplicateId`] when two records canonicalize to the same
    /// ID.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, DeviceError> {
        let path = path.as_ref();
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok(Self {
                    path: Some(path.to_path_buf()),
                    devices: BTreeMap::new(),
                });
            }
            Err(error) => {
                return Err(DeviceError::Io {
                    action: "read",
                    path: path.to_path_buf(),
                    source: error,
                });
            }
        };
        let bytes = bytes.strip_prefix(UTF8_BOM).unwrap_or(&bytes);
        let value: Value = serde_json::from_slice(bytes).map_err(|error| DeviceError::Corrupt {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        if !value.is_object() {
            return Err(DeviceError::Corrupt {
                path: path.to_path_buf(),
                message: "top-level JSON value must be an object".to_owned(),
            });
        }
        let probe: VersionProbe =
            serde_json::from_value(value.clone()).map_err(|error| DeviceError::Corrupt {
                path: path.to_path_buf(),
                message: error.to_string(),
            })?;
        let version = probe.version.unwrap_or(STORE_VERSION);
        if version == 0 || version > STORE_VERSION {
            return Err(DeviceError::UnsupportedVersion {
                found: version,
                supported: STORE_VERSION,
                path: path.to_path_buf(),
            });
        }
        let file: DeviceList =
            serde_json::from_value(value).map_err(|error| DeviceError::Corrupt {
                path: path.to_path_buf(),
                message: error.to_string(),
            })?;
        let mut devices = BTreeMap::new();
        for (index, raw) in file.devices.into_iter().enumerate() {
            let record = normalize_record(raw).map_err(|_| DeviceError::InvalidRecord {
                index: index + 1,
                path: path.to_path_buf(),
                message: "device id must not be empty".to_owned(),
            })?;
            let id = record.id.clone();
            if devices.insert(id.clone(), record).is_some() {
                return Err(DeviceError::DuplicateId(id));
            }
        }
        Ok(Self {
            path: Some(path.to_path_buf()),
            devices,
        })
    }

    /// Load `<config_dir>/devices.json` and bind the store to that file.
    ///
    /// # Errors
    ///
    /// Same as [`DeviceStore::load`].
    pub fn load_from_dir(config_dir: impl AsRef<Path>) -> Result<Self, DeviceError> {
        Self::load(devices_path(config_dir))
    }

    /// Path this store is bound to (`None` for a store made with
    /// [`DeviceStore::new`]).
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Bind the store to `path` so [`DeviceStore::save`] can write without an
    /// explicit target. Does not read or write the file.
    pub fn set_path(&mut self, path: impl Into<PathBuf>) {
        self.path = Some(path.into());
    }

    /// Atomically persist the archive to the bound path.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NoPath`] when the store has no bound path, and
    /// [`DeviceError::Io`] or [`DeviceError::Serialize`] if the write fails. A
    /// failed save leaves the previous file untouched and removes its
    /// temporary file.
    pub fn save(&self) -> Result<(), DeviceError> {
        let path = self.path.as_deref().ok_or(DeviceError::NoPath)?;
        self.save_to(path)
    }

    /// Atomically persist the archive to `path` without changing the bound
    /// path. Missing parent directories are created.
    ///
    /// The data is written to a unique temporary file in the target directory,
    /// synced, and renamed over `path`, so readers see either the old file or
    /// the new file, never a partial write.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Io`] when directories or the temporary file
    /// cannot be created, the data cannot be written, or the final rename
    /// fails, and [`DeviceError::Serialize`] if the records cannot be encoded.
    pub fn save_to(&self, path: impl AsRef<Path>) -> Result<(), DeviceError> {
        let path = path.as_ref();
        let file = DeviceFileRef {
            version: STORE_VERSION,
            devices: self.devices.values().collect(),
        };
        let mut json = serde_json::to_vec_pretty(&file)
            .map_err(|error| DeviceError::Serialize(error.to_string()))?;
        json.push(b'\n');
        write_atomic(path, &json)
    }

    /// Atomically persist to `<config_dir>/devices.json`.
    ///
    /// # Errors
    ///
    /// Same as [`DeviceStore::save_to`].
    pub fn save_to_dir(&self, config_dir: impl AsRef<Path>) -> Result<(), DeviceError> {
        self.save_to(devices_path(config_dir))
    }

    /// Number of saved devices.
    pub fn len(&self) -> usize {
        self.devices.len()
    }

    /// Whether the archive contains no devices.
    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    /// Number of records whose `trusted` flag is set.
    pub fn trusted_count(&self) -> usize {
        self.devices
            .values()
            .filter(|record| record.trusted)
            .count()
    }

    /// Look up a record by device ID.
    ///
    /// The ID is canonicalized before lookup, so `"621 359 144"` finds a
    /// record stored as `"621359144"`.
    pub fn get(&self, id: &str) -> Option<&DeviceRecord> {
        self.devices.get(&normalize_id(id))
    }

    /// Whether a record with the canonical form of `id` exists.
    pub fn contains(&self, id: &str) -> bool {
        self.devices.contains_key(&normalize_id(id))
    }

    /// Add a new record. The record is normalized before insertion.
    ///
    /// `created_at` / `updated_at` default to the current time when absent.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::InvalidId`] if the ID is empty after
    /// normalization and [`DeviceError::AlreadyExists`] if the ID is already
    /// saved (use [`DeviceStore::upsert`] or [`DeviceStore::update`] instead).
    pub fn add(&mut self, record: DeviceRecord) -> Result<&DeviceRecord, DeviceError> {
        let mut record = normalize_record(record)?;
        let now = now_unix();
        record.created_at.get_or_insert(now);
        record.updated_at.get_or_insert(now);
        match self.devices.entry(record.id.clone()) {
            Entry::Occupied(_) => Err(DeviceError::AlreadyExists(record.id)),
            Entry::Vacant(slot) => Ok(&*slot.insert(record)),
        }
    }

    /// Insert a record, replacing an existing record with the same canonical
    /// ID. The record is normalized first.
    ///
    /// An existing record keeps its original `created_at` when the incoming
    /// record has none. `updated_at` defaults to the current time when absent.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::InvalidId`] if the ID is empty after
    /// normalization.
    pub fn upsert(&mut self, record: DeviceRecord) -> Result<&DeviceRecord, DeviceError> {
        let mut record = normalize_record(record)?;
        let now = now_unix();
        if record.updated_at.is_none() {
            record.updated_at = Some(now);
        }
        match self.devices.entry(record.id.clone()) {
            Entry::Occupied(mut slot) => {
                if record.created_at.is_none() {
                    record.created_at = slot.get().created_at;
                }
                if record.created_at.is_none() {
                    record.created_at = Some(now);
                }
                slot.insert(record);
                Ok(&*slot.into_mut())
            }
            Entry::Vacant(slot) => {
                if record.created_at.is_none() {
                    record.created_at = Some(now);
                }
                Ok(&*slot.insert(record))
            }
        }
    }

    /// Apply a partial update to an existing record.
    ///
    /// `None` fields in `patch` leave the stored value untouched; see
    /// [`DeviceUpdate`] for how blank strings are treated. `updated_at` is
    /// refreshed when the patch changes at least one field.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NotFound`] when `id` is unknown.
    pub fn update(&mut self, id: &str, patch: DeviceUpdate) -> Result<&DeviceRecord, DeviceError> {
        let key = normalize_id(id);
        let record = self
            .devices
            .get_mut(&key)
            .ok_or_else(|| DeviceError::NotFound(key.clone()))?;
        let mut changed = false;
        if let Some(name) = patch.name {
            let name = normalize_name(&name, &record.id);
            record.name = name;
            changed = true;
        }
        if let Some(group) = patch.group {
            record.group = normalize_group(&group);
            changed = true;
        }
        if let Some(trusted) = patch.trusted {
            record.trusted = trusted;
            changed = true;
        }
        if let Some(note) = patch.note {
            record.note = note.trim().to_owned();
            changed = true;
        }
        if let Some(fingerprint) = patch.fingerprint {
            record.fingerprint = normalize_fingerprint(&fingerprint);
            changed = true;
        }
        if let Some(last_connected) = patch.last_connected {
            record.last_connected = Some(last_connected);
            changed = true;
        }
        if changed {
            record.updated_at = Some(now_unix());
        }
        Ok(record)
    }

    /// Change a device's display name; a blank name resets it to the ID.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NotFound`] when `id` is unknown.
    pub fn rename(
        &mut self,
        id: &str,
        name: impl AsRef<str>,
    ) -> Result<&DeviceRecord, DeviceError> {
        self.update(id, DeviceUpdate::new().name(name.as_ref()))
    }

    /// Move a device to `group`; a blank group means "ungrouped".
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NotFound`] when `id` is unknown.
    pub fn set_group(
        &mut self,
        id: &str,
        group: impl AsRef<str>,
    ) -> Result<&DeviceRecord, DeviceError> {
        self.update(id, DeviceUpdate::new().group(group.as_ref()))
    }

    /// Mark a device as trusted or untrusted.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NotFound`] when `id` is unknown.
    pub fn set_trusted(&mut self, id: &str, trusted: bool) -> Result<&DeviceRecord, DeviceError> {
        self.update(id, DeviceUpdate::new().trusted(trusted))
    }

    /// Replace a device's free-form note; a blank note clears it.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NotFound`] when `id` is unknown.
    pub fn set_note(
        &mut self,
        id: &str,
        note: impl AsRef<str>,
    ) -> Result<&DeviceRecord, DeviceError> {
        self.update(id, DeviceUpdate::new().note(note.as_ref()))
    }

    /// Set or clear a device's public-key fingerprint (`None` or blank clears).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NotFound`] when `id` is unknown.
    pub fn set_fingerprint(
        &mut self,
        id: &str,
        fingerprint: Option<&str>,
    ) -> Result<&DeviceRecord, DeviceError> {
        self.update(
            id,
            DeviceUpdate::new().fingerprint(fingerprint.unwrap_or_default()),
        )
    }

    /// Record a successful connection at `at` (Unix seconds).
    ///
    /// If the device is not in the archive yet, a minimal record is created
    /// with the canonical ID as its name. Existing fields (name, group, trust,
    /// note, fingerprint) are kept; `last_connected` and `updated_at` are
    /// refreshed.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::InvalidId`] when `id` is empty after
    /// normalization.
    pub fn record_connection(&mut self, id: &str, at: u64) -> Result<&DeviceRecord, DeviceError> {
        let key = normalize_id(id);
        if key.is_empty() {
            return Err(DeviceError::InvalidId);
        }
        let now = now_unix();
        let record = self.devices.entry(key.clone()).or_insert_with(|| {
            let mut record = DeviceRecord::new(&key, &key);
            record.created_at = Some(now);
            record
        });
        record.last_connected = Some(at);
        record.updated_at = Some(now);
        Ok(record)
    }

    /// Remove a device and return the removed record.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NotFound`] when `id` is unknown.
    pub fn remove(&mut self, id: &str) -> Result<DeviceRecord, DeviceError> {
        let key = normalize_id(id);
        self.devices.remove(&key).ok_or(DeviceError::NotFound(key))
    }

    /// All records ordered by most recent connection first.
    ///
    /// Records that were never connected (`last_connected == None`) come last.
    /// Ties are broken by display name (case-insensitive) and then by ID, so
    /// the order is deterministic.
    pub fn list(&self) -> Vec<&DeviceRecord> {
        self.filter("", None, None)
    }

    /// Search display names and device IDs, ignoring case and whitespace.
    ///
    /// An empty or whitespace-only query matches every record. Results use
    /// the same order as [`DeviceStore::list`].
    pub fn search(&self, query: &str) -> Vec<&DeviceRecord> {
        self.filter(query, None, None)
    }

    /// Records in one group, ordered like [`DeviceStore::list`].
    ///
    /// `group` is trimmed before matching; an empty group selects ungrouped
    /// records.
    pub fn filter_by_group(&self, group: &str) -> Vec<&DeviceRecord> {
        self.filter("", Some(group), None)
    }

    /// Trusted records only, ordered like [`DeviceStore::list`].
    pub fn trusted(&self) -> Vec<&DeviceRecord> {
        self.filter("", None, Some(true))
    }

    /// Combined filter used by the "我的设备" toolbar.
    ///
    /// - `query`: name/ID search, same rules as [`DeviceStore::search`]; empty
    ///   matches everything.
    /// - `group`: `None` matches every group; `Some("")` matches ungrouped
    ///   records; `Some(label)` matches that group after trimming.
    /// - `trusted`: `None` matches trusted and untrusted records.
    ///
    /// Results are ordered like [`DeviceStore::list`].
    pub fn filter(
        &self,
        query: &str,
        group: Option<&str>,
        trusted: Option<bool>,
    ) -> Vec<&DeviceRecord> {
        let group = group.map(str::trim);
        let mut records: Vec<&DeviceRecord> = self
            .devices
            .values()
            .filter(|record| record.matches(query))
            .filter(|record| match group {
                None => true,
                Some("") => record.group.is_empty(),
                Some(label) => record.group == label,
            })
            .filter(|record| trusted.is_none_or(|flag| record.trusted == flag))
            .collect();
        sort_records(&mut records);
        records
    }

    /// Distinct non-empty group labels, sorted.
    pub fn groups(&self) -> Vec<String> {
        self.devices
            .values()
            .filter(|record| !record.group.is_empty())
            .map(|record| record.group.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// Number of records per non-empty group, sorted by group label.
    pub fn group_counts(&self) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for record in self.devices.values() {
            if !record.group.is_empty() {
                *counts.entry(record.group.clone()).or_insert(0) += 1;
            }
        }
        counts
    }

    /// Number of records without a group.
    pub fn ungrouped_count(&self) -> usize {
        self.devices
            .values()
            .filter(|record| record.group.is_empty())
            .count()
    }
}

/// Sort records by last connection (newest first, never-connected last), then
/// by name (case-insensitive) and ID.
fn sort_records(records: &mut [&DeviceRecord]) {
    records.sort_by(|left, right| {
        right
            .last_connected
            .cmp(&left.last_connected)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.id.cmp(&right.id))
    });
}

/// Write `bytes` to `path` via a unique temporary file in the same directory
/// and an atomic rename. On failure the temporary file is removed.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), DeviceError> {
    let parent = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    if let Some(dir) = parent {
        fs::create_dir_all(dir).map_err(|error| DeviceError::Io {
            action: "create directory for",
            path: dir.to_path_buf(),
            source: error,
        })?;
    }
    let file_name = path.file_name().ok_or_else(|| DeviceError::Io {
        action: "resolve file name of",
        path: path.to_path_buf(),
        source: io::Error::new(ErrorKind::InvalidInput, "path has no file name"),
    })?;
    let dir = parent.unwrap_or_else(|| Path::new("."));
    let (tmp_path, mut file) = create_temp_file(dir, file_name, path)?;
    if let Err(error) = write_all_and_sync(&mut file, bytes) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(DeviceError::Io {
            action: "write",
            path: path.to_path_buf(),
            source: error,
        });
    }
    drop(file);
    if let Err(error) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DeviceError::Io {
            action: "replace",
            path: path.to_path_buf(),
            source: error,
        });
    }
    Ok(())
}

fn write_all_and_sync(file: &mut fs::File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

/// Create a fresh temporary file next to the target. `create_new(true)` makes
/// the name allocation race-free even when several processes save at once.
fn create_temp_file(
    dir: &Path,
    file_name: &OsStr,
    target: &Path,
) -> Result<(PathBuf, fs::File), DeviceError> {
    let pid = std::process::id();
    for _ in 0..16 {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let mut name = OsString::from(".");
        name.push(file_name);
        name.push(format!(".{pid}.{sequence}.tmp"));
        let candidate = dir.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(DeviceError::Io {
                    action: "create temporary file for",
                    path: target.to_path_buf(),
                    source: error,
                });
            }
        }
    }
    Err(DeviceError::Io {
        action: "create temporary file for",
        path: target.to_path_buf(),
        source: io::Error::new(
            ErrorKind::AlreadyExists,
            "could not allocate a unique temporary file name",
        ),
    })
}
