// SPDX-License-Identifier: AGPL-3.0-or-later
//! JSON 后端的设备档案及其 CRUD / 搜索 API。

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

/// 本构建可读取的最高存储文件版本，也是它写入的版本。
pub const STORE_VERSION: u32 = 1;

/// 在 Windows 上编辑过的文件可能带有的 UTF-8 字节序标记。
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// 用于保证进程内临时文件名唯一的序号。
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 由 [`DeviceStore::save_to`] 写入磁盘的文档。
#[derive(Debug, Serialize)]
struct DeviceFileRef<'a> {
    version: u32,
    devices: Vec<&'a DeviceRecord>,
}

/// 版本探测后由 [`DeviceStore::load`] 读取的设备列表。
#[derive(Debug, Deserialize)]
struct DeviceList {
    #[serde(default)]
    devices: Vec<DeviceRecord>,
}

/// 只读取顶层 version，使更新版本的文件在解释其记录
/// 之前就被拒绝。
#[derive(Debug, Deserialize)]
struct VersionProbe {
    #[serde(default)]
    version: Option<u32>,
}

/// 已保存设备的本地档案（「我的设备」）。
///
/// 记录保存在内存中，以规范设备 ID 为键。用
/// [`DeviceStore::load`]（文件不存在视为空档案）或
/// [`DeviceStore::load_from_dir`] 加载；修改只改变内存，
/// [`DeviceStore::save`] / [`DeviceStore::save_to`] 原子地持久化。文件格式与
/// 失败行为见 [crate 文档](crate)。
///
/// # 示例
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
    /// 创建空的、未绑定路径的存储。
    ///
    /// 可用 [`DeviceStore::load`] 绑定路径，或在调用 [`DeviceStore::save`] 前
    /// 使用 [`DeviceStore::set_path`]；未绑定时 `save_to(path)` 也可用。
    pub fn new() -> Self {
        Self::default()
    }

    /// 加载 `path` 处的档案，并把存储绑定到它。
    ///
    /// 文件不存在时得到绑定到 `path` 的空存储。无效 JSON、
    /// 无效记录和重复 ID 都会报错；`load` 绝不
    /// 修改文件。
    ///
    /// # 错误
    ///
    /// 除「未找到」外的读取失败返回 [`DeviceError::Io`]；
    /// JSON 格式错误或结构不符合预期返回 [`DeviceError::Corrupt`]；
    /// 文件版本更新返回 [`DeviceError::UnsupportedVersion`]；
    /// ID 为空的记录返回 [`DeviceError::InvalidRecord`]；
    /// 两个记录规范化后得到同一 ID 时返回
    /// [`DeviceError::DuplicateId`]。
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

    /// 加载 `<config_dir>/devices.json`，并把存储绑定到该文件。
    ///
    /// # 错误
    ///
    /// 同 [`DeviceStore::load`]。
    pub fn load_from_dir(config_dir: impl AsRef<Path>) -> Result<Self, DeviceError> {
        Self::load(devices_path(config_dir))
    }

    /// 本存储绑定的路径（用
    /// [`DeviceStore::new`]).
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 把存储绑定到 `path`，使 [`DeviceStore::save`] 无需显式目标
    /// 也能写入。不会读写该文件。
    pub fn set_path(&mut self, path: impl Into<PathBuf>) {
        self.path = Some(path.into());
    }

    /// 将档案原子地持久化到绑定的路径。
    ///
    /// # 错误
    ///
    /// 存储没有绑定路径时返回 [`DeviceError::NoPath`]；
    /// 写入失败时返回 [`DeviceError::Io`] 或 [`DeviceError::Serialize`]。
    /// 保存失败不会改动之前的文件，并会删除其
    /// 临时文件。
    pub fn save(&self) -> Result<(), DeviceError> {
        let path = self.path.as_deref().ok_or(DeviceError::NoPath)?;
        self.save_to(path)
    }

    /// 将档案原子地持久化到 `path`，不改变绑定的
    /// 路径。缺失的父目录会被创建。
    ///
    /// 数据写入目标目录中的唯一临时文件，
    /// 同步后重命名覆盖 `path`，因此读者看到的要么是旧文件，要么是
    /// 新文件，绝不会看到部分写入。
    ///
    /// # 错误
    ///
    /// 无法创建目录或临时文件、数据无法写入，或最终重命名
    /// 失败时返回 [`DeviceError::Io`]；记录无法编码时返回
    /// [`DeviceError::Serialize`]。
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

    /// 原子地持久化到 `<config_dir>/devices.json`。
    ///
    /// # 错误
    ///
    /// 同 [`DeviceStore::save_to`]。
    pub fn save_to_dir(&self, config_dir: impl AsRef<Path>) -> Result<(), DeviceError> {
        self.save_to(devices_path(config_dir))
    }

    /// 已保存设备的数量。
    pub fn len(&self) -> usize {
        self.devices.len()
    }

    /// 档案是否不包含任何设备。
    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    /// `trusted` 标志为真的记录数量。
    pub fn trusted_count(&self) -> usize {
        self.devices
            .values()
            .filter(|record| record.trusted)
            .count()
    }

    /// 按设备 ID 查找记录。
    ///
    /// 查找前会先规范化 ID，因此 `"621 359 144"` 能找到
    /// 存储为 `"621359144"` 的记录。
    pub fn get(&self, id: &str) -> Option<&DeviceRecord> {
        self.devices.get(&normalize_id(id))
    }

    /// 是否存在规范形式为 `id` 的记录。
    pub fn contains(&self, id: &str) -> bool {
        self.devices.contains_key(&normalize_id(id))
    }

    /// 新增一条记录。插入前会先规范化该记录。
    ///
    /// `created_at` / `updated_at` 缺省时默认为当前时间。
    ///
    /// # 错误
    ///
    /// 规范化后 ID 为空时返回 [`DeviceError::InvalidId`]，
    /// ID 已存在时返回 [`DeviceError::AlreadyExists`]
    /// （请改用 [`DeviceStore::upsert`] 或 [`DeviceStore::update`]）。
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

    /// 插入记录；若存在相同规范 ID 的记录则替换。
    /// 记录会先被规范化。
    ///
    /// 传入记录没有 `created_at` 时，已有记录保留原值。
    /// `updated_at` 缺省时默认为当前时间。
    ///
    /// # 错误
    ///
    /// 规范化后 ID 为空时返回
    /// [`DeviceError::InvalidId`]。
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

    /// 对已有记录应用部分更新。
    ///
    /// `patch` 中的 `None` 字段保持存储值不变；空字符串的处理
    /// 见 [`DeviceUpdate`]。当 patch 至少改动一个字段时，
    /// `updated_at` 会被刷新。
    ///
    /// # 错误
    ///
    /// `id` 未知时返回 [`DeviceError::NotFound`]。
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

    /// 修改设备的显示名称；空白名称会重置为 ID。
    ///
    /// # 错误
    ///
    /// `id` 未知时返回 [`DeviceError::NotFound`]。
    pub fn rename(
        &mut self,
        id: &str,
        name: impl AsRef<str>,
    ) -> Result<&DeviceRecord, DeviceError> {
        self.update(id, DeviceUpdate::new().name(name.as_ref()))
    }

    /// 把设备移动到 `group`；空白组表示「未分组」。
    ///
    /// # 错误
    ///
    /// `id` 未知时返回 [`DeviceError::NotFound`]。
    pub fn set_group(
        &mut self,
        id: &str,
        group: impl AsRef<str>,
    ) -> Result<&DeviceRecord, DeviceError> {
        self.update(id, DeviceUpdate::new().group(group.as_ref()))
    }

    /// 把设备标记为信任或不信任。
    ///
    /// # 错误
    ///
    /// `id` 未知时返回 [`DeviceError::NotFound`]。
    pub fn set_trusted(&mut self, id: &str, trusted: bool) -> Result<&DeviceRecord, DeviceError> {
        self.update(id, DeviceUpdate::new().trusted(trusted))
    }

    /// 替换设备的自由格式备注；空白备注会清空它。
    ///
    /// # 错误
    ///
    /// `id` 未知时返回 [`DeviceError::NotFound`]。
    pub fn set_note(
        &mut self,
        id: &str,
        note: impl AsRef<str>,
    ) -> Result<&DeviceRecord, DeviceError> {
        self.update(id, DeviceUpdate::new().note(note.as_ref()))
    }

    /// 设置或清除设备的公钥指纹（`None` 或空白表示清除）。
    ///
    /// # 错误
    ///
    /// `id` 未知时返回 [`DeviceError::NotFound`]。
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

    /// 记录一次发生在 `at`（Unix 秒）的成功连接。
    ///
    /// 若设备还不在档案中，会创建一条最小记录，
    /// 名称为规范 ID。已有字段（名称、分组、信任、
    /// 备注、指纹）保持不变；`last_connected` 与 `updated_at` 会
    /// 刷新。
    ///
    /// # 错误
    ///
    /// 规范化后 `id` 为空时返回
    /// [`DeviceError::InvalidId`]。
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

    /// 移除设备并返回被移除的记录。
    ///
    /// # 错误
    ///
    /// `id` 未知时返回 [`DeviceError::NotFound`]。
    pub fn remove(&mut self, id: &str) -> Result<DeviceRecord, DeviceError> {
        let key = normalize_id(id);
        self.devices.remove(&key).ok_or(DeviceError::NotFound(key))
    }

    /// 所有记录，按最近连接时间从新到旧排序。
    ///
    /// 从未连接过的记录（`last_connected == None`）排在最后。
    /// 并列时按显示名称（大小写不敏感）再按 ID 排序，
    /// 因此顺序是确定的。
    pub fn list(&self) -> Vec<&DeviceRecord> {
        self.filter("", None, None)
    }

    /// 搜索显示名称与设备 ID，忽略大小写和空白。
    ///
    /// 空或仅含空白的查询匹配所有记录。结果的顺序
    /// 与 [`DeviceStore::list`] 相同。
    pub fn search(&self, query: &str) -> Vec<&DeviceRecord> {
        self.filter(query, None, None)
    }

    /// 某个分组内的记录，排序同 [`DeviceStore::list`]。
    ///
    /// 匹配前会 trim `group`；空组选择未分组的
    /// 记录。
    pub fn filter_by_group(&self, group: &str) -> Vec<&DeviceRecord> {
        self.filter("", Some(group), None)
    }

    /// 仅信任的记录，排序同 [`DeviceStore::list`]。
    pub fn trusted(&self) -> Vec<&DeviceRecord> {
        self.filter("", None, Some(true))
    }

    /// 「我的设备」工具栏使用的组合筛选。
    ///
    /// - `query`：名称/ID 搜索，规则同 [`DeviceStore::search`]；空字符串
    ///   匹配所有记录。
    /// - `group`：`None` 匹配所有组；`Some("")` 匹配未分组
    ///   记录；`Some(label)` 在 trim 后匹配该组。
    /// - `trusted`：`None` 同时匹配信任与不信任的记录。
    ///
    /// 结果排序同 [`DeviceStore::list`]。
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

    /// 去重后的非空分组标签，已排序。
    pub fn groups(&self) -> Vec<String> {
        self.devices
            .values()
            .filter(|record| !record.group.is_empty())
            .map(|record| record.group.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// 每个非空分组的记录数，按分组标签排序。
    pub fn group_counts(&self) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for record in self.devices.values() {
            if !record.group.is_empty() {
                *counts.entry(record.group.clone()).or_insert(0) += 1;
            }
        }
        counts
    }

    /// 未分组记录的数量。
    pub fn ungrouped_count(&self) -> usize {
        self.devices
            .values()
            .filter(|record| record.group.is_empty())
            .count()
    }
}

/// 按最后连接时间排序（最新在前，从未连接的在后），然后
/// 按名称（大小写不敏感）和 ID 排序。
fn sort_records(records: &mut [&DeviceRecord]) {
    records.sort_by(|left, right| {
        right
            .last_connected
            .cmp(&left.last_connected)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.id.cmp(&right.id))
    });
}

/// 通过同目录下的唯一临时文件和原子重命名把 `bytes` 写入 `path`。
/// 失败时会删除临时文件。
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

/// 在目标旁边创建新的临时文件。`create_new(true)` 使名称分配
/// 即使多个进程同时保存也不会竞态。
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
