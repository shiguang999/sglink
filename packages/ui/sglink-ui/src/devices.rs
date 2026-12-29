// SPDX-License-Identifier: AGPL-3.0-or-later
//! 「我的设备」页的本地设备档案接线。
//!
//! 把 `sglink-devices` 的 [`DeviceStore`] 接到 Slint 页面：
//! - 启动时从配置目录加载 `devices.json`（`$SGLINK_CONFIG_DIR` → …，与
//!   [`crate::identity_store::config_dir`] 一致）；文件不存在 = 空档案；
//!   损坏/不支持的档案**不覆盖**，保留原文件并在空态里显示错误。
//! - 把 [`sglink_devices::DeviceRecord`] 映射为 UI 展示字段（显示 ID、分组标签、
//!   相对最近连接时间、由名称猜测的头像类型）。
//! - 分组 chips（全部 / 已信任 / 办公 / 家里 / 未分组）+ 搜索（名称 / ID /
//!   备注）过滤，保持档案的最近连接排序。
//! - 连接成功后写回最近连接时间（`DeviceStore::record_connection` + 原子保存）；
//!   档案里没有该设备时由 store 自动补一条最小记录（name = 设备 ID）。
//! - 「添加设备」表单与设备「…」菜单的写入：新增 / 重命名 / 改分组 /
//!   设置信任 / 删除，全部走 `DeviceStore` 的原子保存；保存失败回滚内存，
//!   界面不会显示未落盘的状态。
//!
//! 本模块不依赖 Slint：`main.rs` 只做模型/属性的搬运，逻辑都在这里可单测。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use sglink_devices::{DeviceRecord as StoreRecord, DeviceStore, devices_path, now_unix};

use crate::remote_flow::canonical_device_id;

/// 筛选 chip 的取值（与 `main.slint` 的 `device-filter` 一致）。
pub const FILTER_ALL: i32 = 0;
/// 只看已信任设备。
pub const FILTER_TRUSTED: i32 = 1;
/// 只看「办公」分组。
pub const FILTER_OFFICE: i32 = 2;
/// 只看「家里」分组。
pub const FILTER_HOME: i32 = 3;
/// 只看未分组（`group == ""`）。
pub const FILTER_UNGROUPED: i32 = 4;

/// 「添加设备」表单的名称长度上限（字符数）。
pub const MAX_DEVICE_NAME_CHARS: usize = 48;
/// 分组标签长度上限（字符数）。
pub const MAX_GROUP_CHARS: usize = 16;
/// 「添加设备」表单里「是否信任」的默认值（新设备默认信任）。
pub const DEFAULT_TRUSTED: bool = true;

const GROUP_OFFICE: &str = "办公";
const GROUP_HOME: &str = "家里";
/// 未分组在 UI 上的展示标签。
pub const UNGROUPED_LABEL: &str = "未分组";

/// 一条设备在「我的设备」列表中的展示字段（由 [`StoreRecord`] 派生）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceView {
    /// canonical 设备 ID（去空白、小写），用于连接。
    pub id: String,
    /// 展示名称；store 已保证空白名称回退为设备 ID。
    pub name: String,
    /// 展示用设备 ID（9 位字母数字按 `621 359 144` 分段，其它原样）。
    pub display_id: String,
    /// 原始分组（空 = 未分组）。
    pub group: String,
    /// 分组展示标签（空分组 → [`UNGROUPED_LABEL`]）。
    pub group_label: String,
    /// 最近连接时间的相对文案（`2 分钟前` / `昨天` / `从未连接`）。
    pub last_seen: String,
    /// 是否信任。
    pub trusted: bool,
    /// 头像类型：0 手机 / 1 桌面 / 2 笔记本 / 3 平板（由名称猜测，仅供参考）。
    pub kind: i32,
}

/// 一次「过滤 + 搜索」后的页面快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicePage {
    /// 当前过滤/搜索命中的设备（保持 store 的最近连接排序）。
    pub items: Vec<DeviceView>,
    /// 档案里的设备总数（不受过滤/搜索影响）。
    pub total: usize,
    /// 档案里的已信任设备数（不受过滤/搜索影响）。
    pub trusted: usize,
}

/// 「添加设备」表单的原始输入（未校验、未 trim，字段名与 Slint 属性一致）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewDevice {
    /// 名称（必填）。
    pub name: String,
    /// 设备 ID（9 位字母数字，可带空格/连字符）。
    pub id: String,
    /// 分组（可选，空 = 未分组）。
    pub group: String,
    /// 是否信任（新设备默认 `true`，见 [`DEFAULT_TRUSTED`]）。
    pub trusted: bool,
}

/// 通过校验的「添加设备」输入：设备 ID 已 canonical 化，名称/分组已 trim。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedDevice {
    /// trim 后的名称（非空）。
    pub name: String,
    /// canonical 设备 ID（大写、无空白，例如 `621359144`）。
    pub id: String,
    /// trim 后的分组；空串 = 未分组。
    pub group: String,
    /// 是否信任。
    pub trusted: bool,
}

/// 校验「添加设备」表单：名称必填、设备 ID 必须能归一化成 9 位字母数字
/// （[`crate::remote_flow::canonical_device_id`]，`621 359 144` / `621-359-144`
/// 都接受）、分组可选。返回可直接写进档案的字段。
///
/// 错误文案直接用于表单内联提示，因此都是面向用户的中文说明。
pub fn validate_new_device(input: &NewDevice) -> Result<ValidatedDevice, String> {
    let name = validate_device_name(&input.name)?;
    let id = canonical_device_id(&input.id).ok_or_else(|| {
        let shown = input.id.trim();
        if shown.is_empty() {
            "设备 ID 必填：9 位字母或数字，例如 621 359 144".to_string()
        } else {
            format!(
                "设备 ID「{shown}」无效：需为 9 位字母或数字（可含空格/连字符），例如 621 359 144"
            )
        }
    })?;
    let group = validate_group_label(&input.group)?;
    Ok(ValidatedDevice {
        name,
        id,
        group,
        trusted: input.trusted,
    })
}

/// 校验设备名称：trim 后必填、不超过 [`MAX_DEVICE_NAME_CHARS`] 个字符。
pub fn validate_device_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("设备名称必填，请输入一个可识别的名称".to_string());
    }
    if name.chars().count() > MAX_DEVICE_NAME_CHARS {
        return Err(format!("设备名称过长：最多 {MAX_DEVICE_NAME_CHARS} 个字符"));
    }
    Ok(name.to_string())
}

/// 校验分组标签：trim 后可选，空串 = 未分组；不超过 [`MAX_GROUP_CHARS`] 个字符。
pub fn validate_group_label(raw: &str) -> Result<String, String> {
    let group = raw.trim();
    if group.chars().count() > MAX_GROUP_CHARS {
        return Err(format!("分组名过长：最多 {MAX_GROUP_CHARS} 个字符"));
    }
    Ok(group.to_string())
}

/// 可跨线程共享的设备档案：`Arc<Mutex<DeviceStore>>`，每次操作短暂加锁。
///
/// 加载失败（损坏 / 未来版本 / 读失败）时保留一个**未绑定路径**的空 store：
/// UI 显示空态+错误，`record_connection` 拒绝写入，因此不会覆盖原文件。
#[derive(Clone)]
pub struct DeviceArchive {
    inner: Arc<Mutex<DeviceStore>>,
    path: PathBuf,
    load_error: Option<String>,
}

impl std::fmt::Debug for DeviceArchive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceArchive")
            .field("path", &self.path)
            .field("load_error", &self.load_error)
            .finish_non_exhaustive()
    }
}

impl DeviceArchive {
    /// 从默认配置目录加载（`$SGLINK_CONFIG_DIR` → `$XDG_CONFIG_HOME/sglink`
    /// → `$HOME/.config/sglink` → `%APPDATA%\\SgLink` → `./.sglink`），
    /// 与 [`crate::identity_store::config_dir`] 同一套优先级。
    ///
    /// 只读；文件不存在时为空档案（绑定路径，之后连接成功才会创建文件）。
    pub fn load_default() -> Self {
        Self::load_from_dir(crate::identity_store::config_dir())
    }

    /// 加载 `<config_dir>/devices.json`。
    pub fn load_from_dir(config_dir: impl AsRef<Path>) -> Self {
        Self::load(devices_path(config_dir))
    }

    /// 加载指定档案文件。读取/解析失败时不 panic：空档案 + [`Self::load_error`]。
    pub fn load(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let (store, load_error) = match DeviceStore::load(&path) {
            Ok(store) => (store, None),
            Err(error) => (DeviceStore::new(), Some(error.to_string())),
        };
        Self {
            inner: Arc::new(Mutex::new(store)),
            path,
            load_error,
        }
    }

    /// 档案文件路径（即使加载失败也是尝试读取的路径）。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 给 UI 展示的路径（在 `$HOME` 下时缩成 `~/...`）。
    pub fn display_path(&self) -> String {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
            && let Ok(relative) = self.path.strip_prefix(&home)
        {
            return format!("~/{}", relative.display());
        }
        self.path.display().to_string()
    }

    /// 加载失败原因（`None` = 正常加载，包括文件不存在）。
    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    /// 档案里的设备总数。
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// 档案是否为空。
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// 档案里的已信任设备数。
    pub fn trusted_count(&self) -> usize {
        self.lock().trusted_count()
    }

    /// 计算当前筛选/搜索下的页面快照。
    ///
    /// `filter` 取 [`FILTER_ALL`]..=[`FILTER_UNGROUPED`]（未知值按全部处理），
    /// `query` 匹配名称 / 设备 ID / 备注（忽略大小写与空白）。
    pub fn page(&self, filter: i32, query: &str, now: u64) -> DevicePage {
        let store = self.lock();
        let total = store.len();
        let trusted = store.trusted_count();
        let items = store
            .list()
            .into_iter()
            .filter(|record| matches_filter(record, filter))
            .filter(|record| matches_query(record, query))
            .map(|record| device_view(record, now))
            .collect();
        DevicePage {
            items,
            total,
            trusted,
        }
    }

    /// 「近期连接」卡片的数据：只含**连接过**（`last_connected` 非空）的设备，
    /// 按最近连接时间倒序，最多 `limit` 条。没有连接记录 → 空（页面显示空态）。
    ///
    /// 新连接但不在档案里的设备由 [`Self::record_connection`] 自动补记录，
    /// 因此这里能直接覆盖「近期连接」的需求，不需要另存一份历史。
    pub fn recent(&self, now: u64, limit: usize) -> Vec<DeviceView> {
        let store = self.lock();
        let mut connected: Vec<&StoreRecord> = store
            .list()
            .into_iter()
            .filter(|record| record.last_connected.is_some())
            .collect();
        connected.sort_by(|left, right| {
            right
                .last_connected
                .unwrap_or(0)
                .cmp(&left.last_connected.unwrap_or(0))
                .then_with(|| left.id.cmp(&right.id))
        });
        connected
            .into_iter()
            .take(limit)
            .map(|record| device_view(record, now))
            .collect()
    }

    /// 记录一次成功的连接：更新最近连接时间并原子保存。
    ///
    /// 设备不在档案中时由 [`DeviceStore::record_connection`] 自动补一条
    /// 最小记录（name = canonical 设备 ID）；已有名称/分组/信任/备注保留。
    ///
    /// 加载失败（[`Self::load_error`] 为 `Some`）时直接拒绝，避免把损坏的
    /// 用户档案覆盖成空列表。写入失败返回可展示的错误文案。
    pub fn record_connection(&self, id: &str, at: u64) -> Result<(), String> {
        let mut store = self.lock();
        if store.path().is_none() {
            return Err(format!(
                "设备档案未加载（{}），未写入最近连接",
                self.load_error.as_deref().unwrap_or("路径未知")
            ));
        }
        store
            .record_connection(id, at)
            .map_err(|error| format!("记录最近连接失败：{error}"))?;
        store
            .save()
            .map_err(|error| format!("保存设备档案失败：{error}"))
    }

    /// 切换一条已有设备的信任标记并原子保存（屏幕墙搜索 `screen-wall-filter`）。
    ///
    /// 返回切换后的 `(canonical 设备 ID, 是否已信任)`。加载失败的档案拒绝写入；
    /// 保存失败时回滚内存标记，保证界面不显示未落盘的信任状态。
    pub fn toggle_trusted(&self, id: &str) -> Result<(String, bool), String> {
        let mut store = self.lock();
        if store.path().is_none() {
            return Err(format!(
                "设备档案未加载（{}），未切换信任",
                self.load_error.as_deref().unwrap_or("路径未知")
            ));
        }
        let Some(current) = store.get(id) else {
            return Err(format!("档案里没有设备 {id}，未切换信任"));
        };
        let canonical = current.id.clone();
        let next = !current.trusted;
        store
            .set_trusted(&canonical, next)
            .map_err(|error| format!("切换信任失败：{error}"))?;
        if let Err(error) = store.save() {
            let _ = store.set_trusted(&canonical, !next);
            return Err(format!("保存设备档案失败：{error}"));
        }
        Ok((canonical, next))
    }

    /// 新增一台设备（「添加设备」表单）：校验 → 写 store → 原子保存。
    ///
    /// - 名称必填；设备 ID 由 [`crate::remote_flow::canonical_device_id`] 归一化，
    ///   因此 `621 359 144` 与 `621-359-144` 都会写成 `621359144`；
    /// - canonical ID 已在档案里时拒绝（不静默覆盖已有名称/分组/信任）；
    /// - 保存失败时回滚内存里的新增，界面不会显示未落盘的设备。
    ///
    /// 返回新增记录的展示字段（名称 / 展示 ID / 分组 / 信任）。
    pub fn add_device(&self, input: &NewDevice) -> Result<DeviceView, String> {
        let device = validate_new_device(input)?;
        let mut store = self.writable("添加设备")?;
        if let Some(existing) = store.get(&device.id) {
            return Err(format!(
                "设备 {}（{}）已在档案里，未重复添加",
                existing.display_id(),
                existing.name
            ));
        }
        let snapshot = store.clone();
        let record = StoreRecord::new(&device.id, &device.name)
            .with_group(&device.group)
            .with_trusted(device.trusted);
        store
            .add(record)
            .map_err(|error| format!("添加设备失败：{error}"))?;
        if let Err(error) = store.save() {
            *store = snapshot;
            return Err(format!("保存设备档案失败：{error}（已撤销添加）"));
        }
        let now = current_unix();
        store
            .get(&device.id)
            .map(|record| device_view(record, now))
            .ok_or_else(|| "添加后未能读回设备记录".to_string())
    }

    /// 重命名一条已有设备并原子保存，返回 `(canonical 设备 ID, 新名称)`。
    ///
    /// 名称必填（空名称会给用户「设备没名字」的错觉，这里直接拒绝而不是回退成
    /// 设备 ID）。保存失败时回滚内存，保证界面与磁盘一致。
    pub fn rename_device(&self, id: &str, name: &str) -> Result<(String, String), String> {
        let name = validate_device_name(name)?;
        let mut store = self.writable("重命名设备")?;
        let canonical = store
            .get(id)
            .map(|record| record.id.clone())
            .ok_or_else(|| format!("档案里没有设备 {id}，未重命名"))?;
        let snapshot = store.clone();
        store
            .rename(&canonical, &name)
            .map_err(|error| format!("重命名失败：{error}"))?;
        if let Err(error) = store.save() {
            *store = snapshot;
            return Err(format!("保存设备档案失败：{error}（已撤销重命名）"));
        }
        Ok((canonical, name))
    }

    /// 修改设备分组并原子保存，返回 `(canonical 设备 ID, 新分组)`。
    ///
    /// 空分组 = 未分组（界面展示为 [`UNGROUPED_LABEL`]）。
    pub fn set_device_group(&self, id: &str, group: &str) -> Result<(String, String), String> {
        let group = validate_group_label(group)?;
        let mut store = self.writable("修改分组")?;
        let canonical = store
            .get(id)
            .map(|record| record.id.clone())
            .ok_or_else(|| format!("档案里没有设备 {id}，未修改分组"))?;
        let snapshot = store.clone();
        store
            .set_group(&canonical, &group)
            .map_err(|error| format!("修改分组失败：{error}"))?;
        if let Err(error) = store.save() {
            *store = snapshot;
            return Err(format!("保存设备档案失败：{error}（已撤销分组修改）"));
        }
        Ok((canonical, group))
    }

    /// 显式设置设备信任标记（不是切换）并原子保存，返回 `(canonical ID, 新标记)`。
    ///
    /// 与 [`Self::toggle_trusted`] 的区别：菜单里「信任 / 取消信任」按显式目标值
    /// 写入，避免界面与档案状态不同步时越点越乱。
    pub fn set_device_trusted(&self, id: &str, trusted: bool) -> Result<(String, bool), String> {
        let mut store = self.writable("设置信任")?;
        let canonical = store
            .get(id)
            .map(|record| record.id.clone())
            .ok_or_else(|| format!("档案里没有设备 {id}，未设置信任"))?;
        let snapshot = store.clone();
        store
            .set_trusted(&canonical, trusted)
            .map_err(|error| format!("设置信任失败：{error}"))?;
        if let Err(error) = store.save() {
            *store = snapshot;
            return Err(format!("保存设备档案失败：{error}（已撤销信任修改）"));
        }
        Ok((canonical, trusted))
    }

    /// 从档案删除一条设备并原子保存，返回 `(canonical ID, 删除前的名称)`。
    ///
    /// 删除只影响本机档案（不会登出/影响对方设备）。保存失败时把整条记录恢复
    /// 回内存，避免界面少一台但文件里还有。
    pub fn remove_device(&self, id: &str) -> Result<(String, String), String> {
        let mut store = self.writable("删除设备")?;
        let canonical = store
            .get(id)
            .map(|record| record.id.clone())
            .ok_or_else(|| format!("档案里没有设备 {id}，未删除"))?;
        let snapshot = store.clone();
        let removed = store
            .remove(&canonical)
            .map_err(|error| format!("删除设备失败：{error}"))?;
        if let Err(error) = store.save() {
            *store = snapshot;
            return Err(format!("保存设备档案失败：{error}（已撤销删除）"));
        }
        let name = if removed.name.trim().is_empty() {
            removed.display_id()
        } else {
            removed.name.clone()
        };
        Ok((canonical, name))
    }

    /// 取可写 store：加载失败（路径未绑定）的档案拒绝一切写入，避免把损坏的
    /// 用户档案覆盖成空列表。`action` 用于拼出可读的拒绝原因。
    fn writable(&self, action: &str) -> Result<std::sync::MutexGuard<'_, DeviceStore>, String> {
        let store = self.lock();
        if store.path().is_none() {
            return Err(format!(
                "设备档案未加载（{}），无法{action}",
                self.load_error.as_deref().unwrap_or("路径未知")
            ));
        }
        Ok(store)
    }

    /// 屏幕墙快照：由真实档案生成卡片列表 + 筛选 + 页面文案。
    ///
    /// - `tiles` 只含当前 `filter` 命中的设备；`total` / `trusted` 始终是整份档案的数。
    /// - `status` / `metrics` 为顶部胶囊与指标文案；空档案显示同口径的 0 计数，
    ///   由界面切换到空态。
    pub fn wall(&self, filter: i32, now: u64) -> ScreenWallPage {
        let _ = now;
        let store = self.lock();
        let records = store.list();
        wall_page(&records, filter)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DeviceStore> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 档案里「从未连接」（`last_connected == None`）的台数。与
/// [`format_last_seen`] 的「从未连接」口径一致（时间戳存在即算连过）。
pub fn wall_never_connected(records: &[&StoreRecord]) -> usize {
    records
        .iter()
        .filter(|record| record.last_connected.is_none())
        .count()
}

/// 在 Rust 侧与 `main.slint` 的 `ScreenWallTile` 一一对应的展示字段（纯数据，便于单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenWallTileView {
    /// 档案名称。
    pub name: String,
    /// 展示用设备 ID（`621 359 144`）。
    pub display_id: String,
    /// 档案里的原始分组（空 = 未分组）。
    pub group: String,
    /// 分组展示标签（空 → `未分组`）。
    pub group_label: String,
    /// 是否已信任（档案标记；不代表在线/可控制）。
    pub trusted: bool,
    /// 头像类型（[`infer_kind`]）。
    pub kind: i32,
    /// 色调档位 0..=3（由 `kind` 决定；`main.rs` 映射为 Slint `color`）。
    pub tint: i32,
}

/// 屏幕墙顶部筛选（与 `main.slint` 的 `screen-wall-filter` 对应）。
pub const WALL_FILTER_ALL: i32 = 0;
/// 只看已信任设备。
pub const WALL_FILTER_TRUSTED: i32 = 1;

/// 屏幕墙筛选值的展示标签。
pub const WALL_FILTER_LABELS: [&str; 2] = ["全部设备", "已信任"];

/// 一次屏幕墙快照（真实档案派生；**不**包含在线/时延/链路等会话字段）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenWallPage {
    /// 当前筛选命中的设备（保持 store 的最近连接排序）。
    pub tiles: Vec<ScreenWallTileView>,
    /// 整份档案的设备总数（不受筛选影响）。
    pub total: usize,
    /// 整份档案的已信任数（不受筛选影响）。
    pub trusted: usize,
    /// 当前筛选（未知值按全部处理）。
    pub filter: i32,
    /// 状态胶囊文案（例如 `6 台档案 · 3 台已信任`）。
    pub status: String,
    /// 指标区文案（例如 `6 台档案 · 3 台已信任 · 1 台从未连接`）。
    pub metrics: String,
}

/// 按头像类型给出屏幕墙占位画面色调档位：0 手机 / 1 桌面 / 2 笔记本 / 3 平板。
pub fn tint_for_kind(kind: i32) -> i32 {
    match kind {
        0..=3 => kind,
        _ => 0,
    }
}

/// 屏幕墙筛选是否命中某条记录；未知值按「全部」容错。
pub fn wall_filter_matches(record: &StoreRecord, filter: i32) -> bool {
    match filter {
        WALL_FILTER_TRUSTED => record.trusted,
        _ => true,
    }
}

/// 屏幕墙筛选值规整为已支持的取值。
pub fn normalize_wall_filter(filter: i32) -> i32 {
    if filter == WALL_FILTER_TRUSTED {
        WALL_FILTER_TRUSTED
    } else {
        WALL_FILTER_ALL
    }
}

/// 把一条档案记录映射为屏幕墙卡片字段。
///
/// - `device_id` = [`sglink_devices::format_device_id`] 的展示形；连接时再用
///   [`crate::remote_flow::canonical_device_id`] 归一化（见 `main.rs`）。
/// - `kind`/`tint` 仅由名称推断的头像，不代表真实设备平台。
pub fn wall_tile_view(record: &StoreRecord) -> ScreenWallTileView {
    let kind = infer_kind(&record.name);
    ScreenWallTileView {
        name: record.name.clone(),
        display_id: record.display_id(),
        group: record.group.clone(),
        group_label: group_label(&record.group),
        trusted: record.trusted,
        kind,
        tint: tint_for_kind(kind),
    }
}

/// 从档案记录列表生成屏幕墙页快照（不依赖 Slint / 系统时钟）。
pub fn wall_page(records: &[&StoreRecord], filter: i32) -> ScreenWallPage {
    let filter = normalize_wall_filter(filter);
    let total = records.len();
    let trusted = records.iter().filter(|record| record.trusted).count();
    let tiles = records
        .iter()
        .filter(|record| wall_filter_matches(record, filter))
        .map(|record| wall_tile_view(record))
        .collect();
    ScreenWallPage {
        tiles,
        total,
        trusted,
        filter,
        status: wall_status_label(total, trusted),
        metrics: wall_metrics(total, trusted, wall_never_connected(records)),
    }
}

/// 屏幕墙指标文案：全部为档案事实（台数 / 已信任数 / 从未连接数）。
pub fn wall_metrics(total: usize, trusted: usize, never_connected: usize) -> String {
    format!("{total} 台档案 · {trusted} 台已信任 · {never_connected} 台从未连接")
}

/// 屏幕墙状态胶囊文案（只陈述档案数，不宣称「已连接」）。
pub fn wall_status_label(total: usize, trusted: usize) -> String {
    format!("{total} 台档案 · {trusted} 台已信任")
}

/// 当前筛选 chip 是否命中某条记录。
///
/// `filter` 为未知值时按「全部」处理（兼容旧调用/异常值）。
pub fn matches_filter(record: &StoreRecord, filter: i32) -> bool {
    match filter {
        FILTER_TRUSTED => record.trusted,
        FILTER_OFFICE => record.group == GROUP_OFFICE,
        FILTER_HOME => record.group == GROUP_HOME,
        FILTER_UNGROUPED => record.group.is_empty(),
        _ => true,
    }
}

/// 搜索是否命中：名称 / 设备 ID / 备注；忽略大小写与全部空白。
///
/// 空查询（或全空白）命中所有记录。分组与指纹不参与搜索（与页面提示
/// 「搜索名称 / ID / 备注」一致）。
pub fn matches_query(record: &StoreRecord, query: &str) -> bool {
    let needle = normalize_search(query);
    if needle.is_empty() {
        return true;
    }
    normalize_search(&record.name).contains(&needle)
        || normalize_search(&record.id).contains(&needle)
        || normalize_search(&record.note).contains(&needle)
}

fn normalize_search(raw: &str) -> String {
    raw.chars()
        .filter(|character| !character.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

/// 最近连接时间的相对文案。
///
/// `None` → `从未连接`；未来时间（时钟偏差）按 `刚刚` 处理。阈值：
/// <60s 刚刚 · <1h N 分钟前 · <1d N 小时前 · <2d 昨天 · <7d N 天前 ·
/// <14d 上周 · <30d N 周前 · <365d N 个月前 · 否则 N 年前。
pub fn format_last_seen(last_connected: Option<u64>, now: u64) -> String {
    let Some(at) = last_connected else {
        return "从未连接".to_string();
    };
    let diff = now.saturating_sub(at);
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    if diff < MINUTE {
        "刚刚".to_string()
    } else if diff < HOUR {
        format!("{} 分钟前", diff / MINUTE)
    } else if diff < DAY {
        format!("{} 小时前", diff / HOUR)
    } else if diff < 2 * DAY {
        "昨天".to_string()
    } else if diff < 7 * DAY {
        format!("{} 天前", diff / DAY)
    } else if diff < 14 * DAY {
        "上周".to_string()
    } else if diff < 30 * DAY {
        format!("{} 周前", diff / (7 * DAY))
    } else if diff < 365 * DAY {
        format!("{} 个月前", diff / (30 * DAY))
    } else {
        format!("{} 年前", diff / (365 * DAY))
    }
}

/// 由设备名称猜测头像类型：0 手机 / 1 桌面 / 2 笔记本 / 3 平板。
///
/// 档案里没有类型字段，头像仅作展示；猜不出来按手机（0）处理。
pub fn infer_kind(name: &str) -> i32 {
    let lower = name.to_lowercase();
    if lower.contains("平板")
        || lower.contains("ipad")
        || lower.contains("tablet")
        || lower.contains("pad")
    {
        3
    } else if lower.contains("macbook")
        || lower.contains("笔记本")
        || lower.contains("laptop")
        || lower.contains("notebook")
    {
        2
    } else if lower.contains("电脑")
        || lower.contains("desktop")
        || lower.contains("imac")
        || lower.contains("windows")
        || lower.contains("主机")
        || lower.contains("pc")
    {
        1
    } else {
        0
    }
}

/// 分组展示标签：空分组 → `未分组`，其它用分组名（store 已 trim）。
pub fn group_label(group: &str) -> String {
    let trimmed = group.trim();
    if trimmed.is_empty() {
        UNGROUPED_LABEL.to_string()
    } else {
        trimmed.to_string()
    }
}

/// 把一条 store 记录映射为 UI 展示字段。
pub fn device_view(record: &StoreRecord, now: u64) -> DeviceView {
    DeviceView {
        id: record.id.clone(),
        name: record.name.clone(),
        display_id: record.display_id(),
        group: record.group.clone(),
        group_label: group_label(&record.group),
        last_seen: format_last_seen(record.last_connected, now),
        trusted: record.trusted,
        kind: infer_kind(&record.name),
    }
}

/// 当前 Unix 秒（UI 线程算相对时间用）。
pub fn current_unix() -> u64 {
    now_unix()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "sglink-ui-devices-{}-{tag}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn seeded_store(dir: &Path) -> DeviceStore {
        let mut store = DeviceStore::load_from_dir(dir).expect("load empty");
        let records = [
            StoreRecord::new("621 359 144", "我的手机 · Pixel 8")
                .with_group("办公")
                .with_trusted(true)
                .with_last_connected(1_800_000_000)
                .with_note("主力机"),
            StoreRecord::new("870123456", "办公室电脑")
                .with_group("办公")
                .with_trusted(true)
                .with_last_connected(1_799_999_000),
            StoreRecord::new("246 813 579", "MacBook Pro")
                .with_group("家里")
                .with_last_connected(1_799_900_000)
                .with_note("开发机"),
            StoreRecord::new("512908337", "客厅平板")
                .with_group("家里")
                .with_last_connected(1_799_000_000),
            StoreRecord::new("335700218", "备用手机").with_group("备用"),
            StoreRecord::new("111222333", "书房主机")
                .with_trusted(true)
                .with_note("办公室备用机"),
        ];
        for record in records {
            store.add(record).expect("add record");
        }
        store.save().expect("save seeded store");
        store
    }

    #[test]
    fn maps_store_record_to_view_fields() {
        let record = StoreRecord::new("621 359 144", "我的手机 · Pixel 8")
            .with_group("")
            .with_trusted(true)
            .with_last_connected(1_799_999_880)
            .with_note("主力机");
        let view = device_view(&record, 1_800_000_000);
        assert_eq!(view.id, "621359144");
        assert_eq!(view.name, "我的手机 · Pixel 8");
        assert_eq!(view.display_id, "621 359 144");
        assert_eq!(view.group, "");
        assert_eq!(view.group_label, "未分组");
        assert_eq!(view.last_seen, "2 分钟前");
        assert!(view.trusted);
        assert_eq!(view.kind, 0);

        let desktop = device_view(&StoreRecord::new("870123456", "办公室电脑"), 1_800_000_000);
        assert_eq!(desktop.kind, 1);
        assert_eq!(desktop.group_label, "未分组");
        assert_eq!(desktop.last_seen, "从未连接");

        let laptop = device_view(&StoreRecord::new("246813579", "MacBook Pro"), 1_800_000_000);
        assert_eq!(laptop.kind, 2);
        let tablet = device_view(&StoreRecord::new("512908337", "客厅平板"), 1_800_000_000);
        assert_eq!(tablet.kind, 3);
    }

    #[test]
    fn relative_time_covers_every_bucket_and_rejects_future_skew() {
        let now = 1_800_000_000;
        let ago = |seconds: u64| format_last_seen(Some(now - seconds), now);
        assert_eq!(format_last_seen(None, now), "从未连接");
        assert_eq!(format_last_seen(Some(now + 10_000), now), "刚刚");
        assert_eq!(ago(0), "刚刚");
        assert_eq!(ago(59), "刚刚");
        assert_eq!(ago(60), "1 分钟前");
        assert_eq!(ago(120), "2 分钟前");
        assert_eq!(ago(3599), "59 分钟前");
        assert_eq!(ago(3600), "1 小时前");
        assert_eq!(ago(86_399), "23 小时前");
        assert_eq!(ago(86_400), "昨天");
        assert_eq!(ago(2 * 86_400 - 1), "昨天");
        assert_eq!(ago(2 * 86_400), "2 天前");
        assert_eq!(ago(7 * 86_400 - 1), "6 天前");
        assert_eq!(ago(7 * 86_400), "上周");
        assert_eq!(ago(14 * 86_400 - 1), "上周");
        assert_eq!(ago(14 * 86_400), "2 周前");
        assert_eq!(ago(30 * 86_400 - 1), "4 周前");
        assert_eq!(ago(30 * 86_400), "1 个月前");
        assert_eq!(ago(365 * 86_400 - 1), "12 个月前");
        assert_eq!(ago(365 * 86_400), "1 年前");
        assert_eq!(ago(2 * 365 * 86_400), "2 年前");
    }

    #[test]
    fn empty_or_missing_archive_is_empty_and_does_not_create_a_file() {
        let dir = temp_dir("empty");
        let archive = DeviceArchive::load_from_dir(&dir);
        assert!(archive.load_error().is_none(), "缺失文件不算错误");
        assert_eq!(archive.path(), dir.join("devices.json"));
        assert_eq!(archive.len(), 0);
        assert!(archive.is_empty());
        assert_eq!(archive.trusted_count(), 0);
        let page = archive.page(FILTER_ALL, "", 1_800_000_000);
        assert_eq!(page.total, 0);
        assert_eq!(page.trusted, 0);
        assert!(page.items.is_empty());
        assert!(
            !dir.join("devices.json").exists(),
            "只读加载不应创建/改动档案文件"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_archive_reports_error_without_overwriting_it() {
        let dir = temp_dir("corrupt");
        let path = dir.join("devices.json");
        let broken = "{ this is not valid devices json";
        std::fs::write(&path, broken).expect("write corrupt archive");

        let archive = DeviceArchive::load_from_dir(&dir);
        assert!(archive.load_error().is_some(), "损坏 JSON 应报告错误");
        assert!(archive.is_empty(), "损坏档案按空列表展示");
        assert_eq!(archive.page(FILTER_ALL, "", 1_800_000_000).total, 0);

        // 拒绝写入：原损坏文件必须保持原样（不能静默清空用户档案）。
        assert!(
            archive
                .record_connection("621359144", 1_800_000_000)
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_returns_only_connected_devices_newest_first_without_fake_placeholders() {
        let dir = temp_dir("recent");
        let archive = DeviceArchive::load_from_dir(&dir);
        assert!(
            archive.recent(1_800_000_000, 3).is_empty(),
            "空档案的近期连接必须为空（界面显示空态，不注入占位数据）"
        );

        let _store = seeded_store(&dir);
        let archive = DeviceArchive::load_from_dir(&dir);
        let recent = archive.recent(1_800_000_000, 3);
        assert_eq!(recent.len(), 3, "最多返回 limit 条");
        assert_eq!(
            recent
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            vec!["我的手机 · Pixel 8", "办公室电脑", "MacBook Pro"],
            "按最近连接时间倒序（从未连接的设备不出现）"
        );
        assert_eq!(recent[0].id, "621359144");
        assert_eq!(recent[0].display_id, "621 359 144");
        assert!(
            !recent
                .iter()
                .any(|item| item.name == "备用手机" || item.name == "书房主机"),
            "从未连接的设备不应出现在近期连接"
        );

        // 一次新连接（未知设备会自动补记录）→ 立刻排到最前。
        archive
            .record_connection("BD93603B6", 1_800_000_100)
            .expect("record");
        let recent = archive.recent(1_800_000_100, 3);
        assert_eq!(
            recent[0].id, "bd93603b6",
            "档案里的 id 是 normalize 后的小写"
        );
        assert_eq!(recent[0].name, "bd93603b6", "未知设备以设备 ID 作为名称");
        assert_eq!(recent.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filters_and_searches_real_store_records() {
        let dir = temp_dir("filter");
        let _store = seeded_store(&dir);
        let archive = DeviceArchive::load_from_dir(&dir);
        let now = 1_800_000_100;

        let all = archive.page(FILTER_ALL, "", now);
        assert_eq!(all.total, 6);
        assert_eq!(all.trusted, 3);
        assert_eq!(
            all.items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            [
                "621359144",
                "870123456",
                "246813579",
                "512908337",
                "111222333",
                "335700218"
            ],
            "保持 store 的最近连接降序；从未连接按名称升序（书房主机 < 备用手机）排最后"
        );
        assert_eq!(all.items[0].last_seen, "1 分钟前");

        let trusted = archive.page(FILTER_TRUSTED, "", now);
        assert_eq!(trusted.items.len(), 3);
        assert!(trusted.items.iter().all(|item| item.trusted));

        let office = archive.page(FILTER_OFFICE, "", now);
        assert_eq!(
            office
                .items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["我的手机 · Pixel 8", "办公室电脑"]
        );
        let home = archive.page(FILTER_HOME, "", now);
        assert_eq!(
            home.items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["MacBook Pro", "客厅平板"]
        );
        let ungrouped = archive.page(FILTER_UNGROUPED, "", now);
        assert_eq!(
            ungrouped
                .items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["书房主机"]
        );
        // 未知 filter 值按「全部」容错。
        assert_eq!(archive.page(99, "", now).items.len(), 6);

        // 名称（忽略大小写/空白）
        assert_eq!(archive.page(FILTER_ALL, "PIXEL   8", now).items.len(), 1);
        // ID（带空格的显示形 / 不带空格都能命中）
        assert_eq!(archive.page(FILTER_ALL, "621 359", now).items.len(), 1);
        assert_eq!(archive.page(FILTER_ALL, "621359144", now).items.len(), 1);
        // 备注（note 也参与搜索）
        assert_eq!(
            archive.page(FILTER_ALL, "主力机", now).items[0].name,
            "我的手机 · Pixel 8"
        );
        let office_note = archive.page(FILTER_ALL, "办公室", now);
        assert_eq!(
            office_note
                .items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["办公室电脑", "书房主机"],
            "名称 + 备注都命中；分组不参与搜索"
        );
        // 分组不参与搜索。
        assert!(archive.page(FILTER_ALL, "家里", now).items.is_empty());
        // 组合：办公分组 + 查询「电脑」。
        assert_eq!(
            archive.page(FILTER_OFFICE, "电脑", now).items[0].name,
            "办公室电脑"
        );
        // 无命中。
        assert!(
            archive
                .page(FILTER_ALL, "不存在的设备", now)
                .items
                .is_empty()
        );
        assert_eq!(archive.page(FILTER_ALL, "不存在", now).total, 6);
        // 空/全空白查询返回全部。
        assert_eq!(archive.page(FILTER_ALL, "   ", now).items.len(), 6);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_connection_updates_existing_device_and_persists() {
        let dir = temp_dir("record");
        let _store = seeded_store(&dir);
        let archive = DeviceArchive::load_from_dir(&dir);
        let at = 1_800_123_456;
        archive
            .record_connection("621 359 144", at)
            .expect("record");

        // 内存：最近连接更新、原名称/分组/信任/备注保留；排序提前。
        let page = archive.page(FILTER_ALL, "", at);
        assert_eq!(page.items[0].id, "621359144");
        assert_eq!(page.items[0].last_seen, "刚刚");
        assert_eq!(page.items[0].name, "我的手机 · Pixel 8");
        assert!(page.items[0].trusted);
        assert_eq!(page.items[0].group, "办公");

        // 磁盘：重新加载后仍然保留。
        let reloaded = DeviceStore::load_from_dir(&dir).expect("reload");
        let record = reloaded.get("621359144").expect("device present");
        assert_eq!(record.last_connected, Some(at));
        assert_eq!(record.name, "我的手机 · Pixel 8");
        assert_eq!(record.note, "主力机");
        assert!(record.trusted);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_connection_auto_adds_unknown_device_with_id_as_name() {
        let dir = temp_dir("autoadd");
        let archive = DeviceArchive::load_from_dir(&dir);
        let at = 1_800_000_000;
        archive
            .record_connection("621 359 144", at)
            .expect("record");

        let page = archive.page(FILTER_ALL, "", at);
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].id, "621359144");
        assert_eq!(page.items[0].name, "621359144", "最小记录 name = 设备 ID");
        assert_eq!(page.items[0].display_id, "621 359 144");
        assert_eq!(page.items[0].last_seen, "刚刚");
        assert!(!page.items[0].trusted);
        assert_eq!(page.items[0].group_label, "未分组");
        assert!(dir.join("devices.json").exists(), "保存后应创建档案文件");

        let reloaded = DeviceStore::load_from_dir(&dir).expect("reload");
        assert_eq!(
            reloaded.get("621359144").and_then(|r| r.last_connected),
            Some(at)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_error_surfaces_for_ui_and_blocks_persistence() {
        let dir = temp_dir("error");
        let path = dir.join("devices.json");
        std::fs::write(&path, "[]").expect("write non-object json");
        let archive = DeviceArchive::load_from_dir(&dir);
        let error = archive.load_error().expect("error surfaced");
        assert!(
            error.contains("top-level") || error.contains("corrupt"),
            "{error}"
        );
        assert!(archive.record_connection("870123456", 1).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[]");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn display_path_shortens_home_and_keeps_other_paths() {
        let dir = temp_dir("path");
        let path = dir.join("devices.json");
        let archive = DeviceArchive::load(&path);
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
            && path.starts_with(&home)
        {
            assert!(archive.display_path().starts_with("~/"));
        } else {
            assert_eq!(archive.display_path(), path.display().to_string());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kind_inference_handles_common_device_names() {
        assert_eq!(infer_kind("我的手机 · Pixel 8"), 0);
        assert_eq!(infer_kind("备用手机"), 0);
        assert_eq!(infer_kind("办公室电脑"), 1);
        assert_eq!(infer_kind("Windows 主机"), 1);
        assert_eq!(infer_kind("MacBook Pro"), 2);
        assert_eq!(infer_kind("工作笔记本"), 2);
        assert_eq!(infer_kind("客厅平板"), 3);
        assert_eq!(infer_kind("iPad Air"), 3);
        assert_eq!(group_label("  "), UNGROUPED_LABEL);
        assert_eq!(group_label("办公"), "办公");
    }

    #[test]
    fn wall_tiles_map_real_archive_records_to_screen_wall_fields() {
        let record = StoreRecord::new("621 359 144", "我的手机 · Pixel 8")
            .with_group("办公")
            .with_trusted(true);
        let tile = wall_tile_view(&record);
        assert_eq!(tile.name, "我的手机 · Pixel 8");
        assert_eq!(tile.display_id, "621 359 144");
        assert_eq!(tile.group, "办公");
        assert_eq!(tile.group_label, "办公");
        assert!(tile.trusted);
        assert_eq!(tile.kind, 0, "手机头像");
        assert_eq!(tile.tint, 0);
        // 连接用的 canonical ID 与展示 ID 等价（空格可去）。
        assert_eq!(
            crate::remote_flow::canonical_device_id(&tile.display_id).as_deref(),
            Some("621359144")
        );

        let laptop = wall_tile_view(&StoreRecord::new("246813579", "MacBook Pro"));
        assert_eq!(laptop.kind, 2);
        assert_eq!(laptop.tint, 2, "色调档位跟随头像类型");
        assert_eq!(laptop.group_label, "未分组");
        assert!(!laptop.trusted, "未信任 ≠ 只读；信任标记来自档案");
        let desktop =
            wall_tile_view(&StoreRecord::new("870123456", "办公室电脑").with_trusted(true));
        assert_eq!(desktop.kind, 1);
        assert_eq!(desktop.tint, 1);
        let tablet = wall_tile_view(&StoreRecord::new("512908337", "iPad Air"));
        assert_eq!(tablet.kind, 3);
        assert_eq!(tablet.tint, 3);
        // 未知头像类型回退到手机色。
        assert_eq!(tint_for_kind(99), 0);
    }

    #[test]
    fn wall_page_is_empty_for_missing_archive_and_metrics_stay_zero() {
        let dir = temp_dir("wall-empty");
        let archive = DeviceArchive::load_from_dir(&dir);
        let now = 1_800_000_000;
        let page = archive.wall(WALL_FILTER_ALL, now);
        assert!(page.tiles.is_empty(), "空档案不得注入 demo 卡片");
        assert_eq!(page.total, 0);
        assert_eq!(page.trusted, 0);
        assert_eq!(page.status, "0 台档案 · 0 台已信任");
        assert_eq!(page.metrics, "0 台档案 · 0 台已信任 · 0 台从未连接");
        // 空档案上「已信任」筛选同样为空（空态）。
        assert!(archive.wall(WALL_FILTER_TRUSTED, now).tiles.is_empty());
        // 只读加载不创建 devices.json。
        assert!(!dir.join("devices.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wall_page_counts_and_filters_real_records_without_fake_link_metrics() {
        let dir = temp_dir("wall-real");
        let _store = seeded_store(&dir);
        let archive = DeviceArchive::load_from_dir(&dir);
        let now = 1_800_000_100;

        let all = archive.wall(WALL_FILTER_ALL, now);
        assert_eq!(all.total, 6);
        assert_eq!(all.trusted, 3);
        assert_eq!(all.tiles.len(), 6);
        // 最近连接降序；从未连接（书房主机、备用手机）排最后。
        assert_eq!(
            all.tiles
                .iter()
                .map(|tile| tile.name.as_str())
                .collect::<Vec<_>>(),
            [
                "我的手机 · Pixel 8",
                "办公室电脑",
                "MacBook Pro",
                "客厅平板",
                "书房主机",
                "备用手机"
            ]
        );
        assert_eq!(all.tiles[0].display_id, "621 359 144");
        assert_eq!(all.tiles[0].kind, 0);
        assert_eq!(all.tiles[1].kind, 1);
        assert_eq!(all.tiles[2].kind, 2, "MacBook → 笔记本头像");
        assert_eq!(all.tiles[3].kind, 3, "平板头像");
        assert!(all.tiles[0].trusted, "Pixel 8 已信任");
        assert!(all.tiles[1].trusted);
        assert!(!all.tiles[2].trusted, "MacBook Pro 未信任");
        assert!(!all.tiles[3].trusted);
        assert!(all.tiles[4].trusted, "书房主机已信任");
        assert!(!all.tiles[5].trusted, "备用手机未信任");
        assert_eq!(all.status, "6 台档案 · 3 台已信任");
        assert_eq!(all.metrics, "6 台档案 · 3 台已信任 · 2 台从未连接");
        assert!(
            !all.metrics.contains("直连")
                && !all.metrics.contains("中继")
                && !all.metrics.contains("ms"),
            "屏幕墙指标不得再写死链路/时延：{}",
            all.metrics
        );

        let trusted = archive.wall(WALL_FILTER_TRUSTED, now);
        assert_eq!(trusted.tiles.len(), 3);
        assert!(trusted.tiles.iter().all(|tile| tile.trusted));
        assert_eq!(trusted.total, 6, "筛选后总数仍是整份档案");
        assert_eq!(trusted.trusted, 3);
        assert_eq!(trusted.metrics, "6 台档案 · 3 台已信任 · 2 台从未连接");

        // 未知筛选值按全部处理。
        assert_eq!(archive.wall(7, now).tiles.len(), 6);
        assert_eq!(archive.wall(7, now).filter, WALL_FILTER_ALL);
        assert_eq!(normalize_wall_filter(99), WALL_FILTER_ALL);
        assert_eq!(
            normalize_wall_filter(WALL_FILTER_TRUSTED),
            WALL_FILTER_TRUSTED
        );
        assert_eq!(WALL_FILTER_LABELS, ["全部设备", "已信任"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toggle_trusted_flips_persists_and_drives_wall_counts() {
        let dir = temp_dir("wall-trust");
        let _store = seeded_store(&dir);
        let archive = DeviceArchive::load_from_dir(&dir);
        let now = 1_800_000_100;
        // 「备用手机」初始未信任。
        assert!(!archive.wall(WALL_FILTER_ALL, now).tiles[5].trusted);

        let (id, trusted) = archive.toggle_trusted("335 700 218").expect("toggle");
        assert_eq!(id, "335700218");
        assert!(trusted);
        let after = archive.wall(WALL_FILTER_TRUSTED, now);
        assert_eq!(after.trusted, 4);
        assert_eq!(after.tiles.len(), 4);
        assert!(after.tiles.iter().any(|tile| tile.name == "备用手机"));
        assert_eq!(after.status, "6 台档案 · 4 台已信任");

        // 落盘：重新加载后信任标记保留，其它字段不变。
        let reloaded = DeviceStore::load_from_dir(&dir).expect("reload");
        let record = reloaded.get("335700218").expect("device present");
        assert!(record.trusted);
        assert_eq!(record.name, "备用手机");
        assert_eq!(record.group, "备用");
        assert_eq!(record.last_connected, None, "最近连接时间保持不变");

        // 再切一次恢复未信任。
        let (_, trusted) = archive.toggle_trusted("335700218").expect("toggle back");
        assert!(!trusted);
        assert_eq!(archive.trusted_count(), 3);
        let reloaded = DeviceStore::load_from_dir(&dir).expect("reload again");
        assert!(!reloaded.get("335700218").expect("present").trusted);

        // 不存在的设备报错，不写盘。
        assert!(archive.toggle_trusted("000000000").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toggle_trusted_refuses_corrupt_archive_without_overwriting_it() {
        let dir = temp_dir("wall-corrupt");
        let path = dir.join("devices.json");
        let broken = "{ not devices json";
        std::fs::write(&path, broken).expect("write corrupt archive");
        let archive = DeviceArchive::load_from_dir(&dir);
        let error = archive
            .toggle_trusted("621359144")
            .expect_err("must refuse");
        assert!(error.contains("未切换信任"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_device_form_validation_normalizes_fields() {
        let blank_name = validate_new_device(&NewDevice {
            name: "   ".into(),
            id: "621 359 144".into(),
            group: String::new(),
            trusted: true,
        })
        .expect_err("名称必填");
        assert!(blank_name.contains("名称必填"), "{blank_name}");

        let blank_id = validate_new_device(&NewDevice {
            name: "手机".into(),
            ..Default::default()
        })
        .expect_err("设备 ID 必填");
        assert!(blank_id.contains("必填"), "{blank_id}");

        let short_id = validate_new_device(&NewDevice {
            name: "手机".into(),
            id: "62135914".into(),
            ..Default::default()
        })
        .expect_err("8 位 ID 非法");
        assert!(
            short_id.contains("9 位") && short_id.contains("62135914"),
            "{short_id}"
        );

        let full_width = validate_new_device(&NewDevice {
            name: "手机".into(),
            id: "６２１３５９１４４".into(),
            ..Default::default()
        })
        .expect_err("全角数字不是 canonical ID");
        assert!(full_width.contains("9 位"), "{full_width}");

        let ok = validate_new_device(&NewDevice {
            name: " 我的手机 ".into(),
            id: "621 359 144".into(),
            group: " 办公 ".into(),
            trusted: true,
        })
        .expect("合法输入");
        assert_eq!(
            ok,
            ValidatedDevice {
                name: "我的手机".into(),
                id: "621359144".into(),
                group: "办公".into(),
                trusted: true,
            }
        );

        // 连字符 / 小写也在 canonical 化里归一。
        let lowered = validate_new_device(&NewDevice {
            name: "电脑".into(),
            id: "bd9-360-3b6".into(),
            ..Default::default()
        })
        .expect("小写 + 连字符");
        assert_eq!(lowered.id, "BD93603B6");
        assert_eq!(lowered.group, "");
        assert!(
            !lowered.trusted,
            "校验只搬运表单值，不替用户默认信任（默认值由界面提供）"
        );

        assert_eq!(validate_device_name(" 手机 ").unwrap(), "手机");
        assert!(validate_device_name(&"名".repeat(MAX_DEVICE_NAME_CHARS)).is_ok());
        assert!(validate_device_name(&"名".repeat(MAX_DEVICE_NAME_CHARS + 1)).is_err());
        assert_eq!(validate_group_label("   ").unwrap(), "");
        assert!(validate_group_label(&"组".repeat(MAX_GROUP_CHARS)).is_ok());
        assert!(validate_group_label(&"组".repeat(MAX_GROUP_CHARS + 1)).is_err());
    }

    #[test]
    fn add_device_persists_name_group_and_trust_flag() {
        let dir = temp_dir("add");
        let archive = DeviceArchive::load_from_dir(&dir);
        let view = archive
            .add_device(&NewDevice {
                name: "  新手机 · Pixel 9  ".into(),
                id: "621-359-144".into(),
                group: " 办公 ".into(),
                trusted: true,
            })
            .expect("add device");
        assert_eq!(view.id, "621359144");
        assert_eq!(view.name, "新手机 · Pixel 9");
        assert_eq!(view.display_id, "621 359 144");
        assert_eq!(view.group, "办公");
        assert_eq!(view.group_label, "办公");
        assert!(view.trusted);
        assert_eq!(view.last_seen, "从未连接");
        assert_eq!(archive.len(), 1);
        assert_eq!(archive.trusted_count(), 1);
        assert!(
            dir.join("devices.json").exists(),
            "添加成功后应创建档案文件"
        );

        // 未信任 + 未分组：写入空分组，展示为「未分组」。
        let plain = archive
            .add_device(&NewDevice {
                name: "备用机".into(),
                id: "bd93603b6".into(),
                ..Default::default()
            })
            .expect("add plain device");
        assert_eq!(plain.display_id, "BD9 360 3B6");
        assert!(!plain.trusted);
        assert_eq!(plain.group_label, UNGROUPED_LABEL);
        assert_eq!(archive.len(), 2);

        // 磁盘：重新加载后字段完整（store 负责 created/updated 时间戳）。
        let reloaded = DeviceStore::load_from_dir(&dir).expect("reload");
        assert_eq!(reloaded.len(), 2);
        let record = reloaded.get("621359144").expect("device present");
        assert_eq!(record.name, "新手机 · Pixel 9");
        assert_eq!(record.group, "办公");
        assert!(record.trusted);
        assert!(record.created_at.is_some());
        let plain = reloaded.get("bd93603b6").expect("present");
        assert_eq!(plain.name, "备用机");
        assert_eq!(plain.group, "");
        assert!(!plain.trusted);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_device_rejects_duplicate_invalid_and_blank_input_without_writing() {
        let dir = temp_dir("add-reject");
        let _store = seeded_store(&dir);
        let archive = DeviceArchive::load_from_dir(&dir);
        let before = std::fs::read_to_string(dir.join("devices.json")).expect("archive bytes");

        let duplicate = archive
            .add_device(&NewDevice {
                name: "重复的手机".into(),
                id: "621 359 144".into(),
                group: String::new(),
                trusted: false,
            })
            .expect_err("ID 重复必须拒绝");
        assert!(duplicate.contains("已在档案里"), "{duplicate}");
        assert!(duplicate.contains("621 359 144"), "{duplicate}");
        assert!(
            duplicate.contains("我的手机"),
            "提示里要带上已有记录的昵称：{duplicate}"
        );

        let blank_name = archive
            .add_device(&NewDevice {
                name: "   ".into(),
                id: "999888777".into(),
                ..Default::default()
            })
            .expect_err("名称必填");
        assert!(blank_name.contains("名称必填"), "{blank_name}");

        let invalid = archive
            .add_device(&NewDevice {
                name: "手机".into(),
                id: "62135914".into(),
                ..Default::default()
            })
            .expect_err("ID 非 9 位");
        assert!(invalid.contains("9 位"), "{invalid}");

        let long_name = archive
            .add_device(&NewDevice {
                name: "名".repeat(MAX_DEVICE_NAME_CHARS + 1),
                id: "999888777".into(),
                ..Default::default()
            })
            .expect_err("名称过长");
        assert!(long_name.contains("名称过长"), "{long_name}");

        let long_group = archive
            .add_device(&NewDevice {
                name: "手机".into(),
                id: "999888777".into(),
                group: "组".repeat(MAX_GROUP_CHARS + 1),
                ..Default::default()
            })
            .expect_err("分组过长");
        assert!(long_group.contains("分组名过长"), "{long_group}");

        assert_eq!(archive.len(), 6, "非法输入不得改动内存档案");
        assert_eq!(
            std::fs::read_to_string(dir.join("devices.json")).expect("archive bytes"),
            before,
            "非法输入不得写盘"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_group_trust_and_remove_persist_to_disk() {
        let dir = temp_dir("mutate");
        let _store = seeded_store(&dir);
        let archive = DeviceArchive::load_from_dir(&dir);
        let now = 1_800_000_100;

        let (id, name) = archive
            .rename_device("621 359 144", "  主力机 Pixel 8 ")
            .expect("rename");
        assert_eq!(id, "621359144");
        assert_eq!(name, "主力机 Pixel 8");
        assert_eq!(
            archive.page(FILTER_ALL, "主力机", now).items[0].name,
            "主力机 Pixel 8"
        );
        assert!(
            archive.page(FILTER_ALL, "我的手机", now).items.is_empty(),
            "旧名称不再命中搜索"
        );

        let (id, group) = archive
            .set_device_group("870123456", "家里")
            .expect("group");
        assert_eq!(id, "870123456");
        assert_eq!(group, "家里");
        assert_eq!(archive.page(FILTER_HOME, "", now).items.len(), 3);
        let (_, group) = archive
            .set_device_group("870123456", "   ")
            .expect("clear group");
        assert_eq!(group, "", "空分组 = 未分组");
        assert_eq!(archive.page(FILTER_UNGROUPED, "", now).items.len(), 2);

        let (id, trusted) = archive
            .set_device_trusted("246813579", true)
            .expect("trust");
        assert_eq!(id, "246813579");
        assert!(trusted);
        assert_eq!(archive.trusted_count(), 4);
        let (_, trusted) = archive
            .set_device_trusted("246813579", false)
            .expect("untrust");
        assert!(!trusted);
        assert_eq!(archive.trusted_count(), 3);

        let (id, name) = archive.remove_device("335 700 218").expect("remove");
        assert_eq!(id, "335700218");
        assert_eq!(name, "备用手机");
        assert_eq!(archive.len(), 5);
        assert!(archive.page(FILTER_ALL, "备用手机", now).items.is_empty());

        // 磁盘状态与内存一致。
        let reloaded = DeviceStore::load_from_dir(&dir).expect("reload");
        assert_eq!(reloaded.len(), 5);
        assert_eq!(
            reloaded.get("621359144").expect("present").name,
            "主力机 Pixel 8"
        );
        assert_eq!(reloaded.get("870123456").expect("present").group, "");
        assert!(!reloaded.get("246813579").expect("present").trusted);
        assert!(reloaded.get("335700218").is_none());

        // 未知设备 / 空名称分别报错，且不写盘。
        assert!(archive.rename_device("000000000", "x").is_err());
        let blank = archive
            .rename_device("621359144", "  ")
            .expect_err("空名称必须拒绝");
        assert!(blank.contains("名称必填"), "{blank}");
        assert!(archive.set_device_group("000000000", "办公").is_err());
        assert!(archive.set_device_trusted("000000000", true).is_err());
        assert!(archive.remove_device("000000000").is_err());
        assert_eq!(archive.len(), 5);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_mutations_roll_back_when_save_fails() {
        let dir = temp_dir("save-fail");
        let _store = seeded_store(&dir);
        let archive = DeviceArchive::load_from_dir(&dir);
        assert!(archive.load_error().is_none());

        // 把档案文件换成同名目录：原子保存的最后一步 rename 必然失败（不依赖
        // 权限位，root/非 root 都稳定复现）。
        let path = dir.join("devices.json");
        std::fs::remove_file(&path).expect("remove archive file");
        std::fs::create_dir(&path).expect("block archive path with a directory");

        let error = archive
            .add_device(&NewDevice {
                name: "新手机".into(),
                id: "999888777".into(),
                group: "办公".into(),
                trusted: true,
            })
            .expect_err("保存失败必须报错");
        assert!(error.contains("保存设备档案失败"), "{error}");
        assert_eq!(archive.len(), 6, "添加失败必须回滚内存");

        let error = archive
            .rename_device("621359144", "改过的名字")
            .expect_err("保存失败必须报错");
        assert!(error.contains("保存设备档案失败"), "{error}");
        assert_eq!(
            archive
                .page(FILTER_ALL, "我的手机", 1_800_000_000)
                .items
                .len(),
            1,
            "重命名失败必须回滚名称"
        );

        let error = archive
            .set_device_group("621359144", "家里")
            .expect_err("保存失败必须报错");
        assert!(error.contains("保存设备档案失败"), "{error}");
        assert_eq!(
            archive.page(FILTER_ALL, "Pixel", 1_800_000_000).items[0].group,
            "办公"
        );

        let error = archive
            .set_device_trusted("335700218", true)
            .expect_err("保存失败必须报错");
        assert!(error.contains("保存设备档案失败"), "{error}");
        assert!(
            !archive.page(FILTER_ALL, "备用手机", 1_800_000_000).items[0].trusted,
            "信任失败必须回滚标记"
        );

        let error = archive
            .remove_device("621359144")
            .expect_err("保存失败必须报错");
        assert!(error.contains("保存设备档案失败"), "{error}");
        assert_eq!(archive.len(), 6, "删除失败必须恢复记录");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_mutations_refuse_corrupt_archive_without_overwriting_it() {
        let dir = temp_dir("mutate-corrupt");
        let path = dir.join("devices.json");
        let broken = "{ not devices json";
        std::fs::write(&path, broken).expect("write corrupt archive");
        let archive = DeviceArchive::load_from_dir(&dir);

        let add = archive
            .add_device(&NewDevice {
                name: "手机".into(),
                id: "621 359 144".into(),
                ..Default::default()
            })
            .expect_err("损坏档案拒绝写入");
        assert!(add.contains("未加载"), "{add}");
        let rename = archive
            .rename_device("621359144", "x")
            .expect_err("损坏档案拒绝写入");
        assert!(rename.contains("未加载"), "{rename}");
        let group = archive
            .set_device_group("621359144", "办公")
            .expect_err("损坏档案拒绝写入");
        assert!(group.contains("未加载"), "{group}");
        let trusted = archive
            .set_device_trusted("621359144", true)
            .expect_err("损坏档案拒绝写入");
        assert!(trusted.contains("未加载"), "{trusted}");
        let remove = archive
            .remove_device("621359144")
            .expect_err("损坏档案拒绝写入");
        assert!(remove.contains("未加载"), "{remove}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
