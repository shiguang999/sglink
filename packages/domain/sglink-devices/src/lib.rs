// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink「我的设备」页面的本地设备档案。
//!
//! [`DeviceStore`] 为每个已保存设备保留一条 [`DeviceRecord`]：显示
//! 名称/别名、分组、信任标志、最近连接时间、公钥指纹、
//! 备注以及创建/更新时间戳。档案是 SgLink 配置目录中的
//! 单个 JSON 文件（`devices.json`，版本 [`STORE_VERSION`]）：
//!
//! ```json
//! {
//!   "version": 1,
//!   "devices": [
//!     {
//!       "id": "621359144",
//!       "name": "我的手机 · Pixel 8",
//!       "trusted": true,
//!       "last_connected": 1766000000,
//!       "fingerprint": "sha256:deadbeef"
//!     }
//!   ]
//! }
//! ```
//!
//! # 行为
//!
//! - **加载**：文件不存在视为空档案。格式错误的 JSON 报告为
//!   [`DeviceError::Corrupt`]；ID 为空的记录报告为
//!   [`DeviceError::InvalidRecord`]；重复的规范 ID 报告为
//!   [`DeviceError::DuplicateId`]。损坏的文件绝不会被自动重写，
//!   因此错误的编辑或复制不完整不会悄悄清空
//!   用户的列表。由更新 schema 写入的文件会被
//!   [`DeviceError::UnsupportedVersion`] 拒绝。缺失字段取默认值，并接受
//!   旧别名 `device_id`、`alias` 与 `last_seen`。
//! - **保存**：[`DeviceStore::save`] / [`DeviceStore::save_to`] 在目标目录写入
//!   唯一的临时文件，对其 `sync_all`，然后重命名
//!   覆盖目标。因此读者看到的要么是旧的完整
//!   文件，要么是新的完整文件，绝不会看到部分写入。保存失败时
//!   临时文件会被删除。
//! - **修改**：CRUD 方法只更新内存；之后调用
//!   [`DeviceStore::save`] 持久化。`load` 会把存储绑定到
//!   其文件，因此 `save()` 无需路径。用
//!   [`DeviceStore::new`] 创建的存储可使用 `save_to(path)` 或 [`DeviceStore::set_path`]。
//! - **归一化**：设备 ID 规范化为小写并移除
//!   所有空白，因此 `621 359 144` 与 `621359144` 是同一台
//!   设备。名称、分组与备注会 trim；空白名称回退为
//!   设备 ID，空白分组表示「未分组」。
//!
//! # 示例
//!
//! ```
//! use sglink_devices::{DeviceRecord, DeviceStore};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let path = std::env::temp_dir().join(format!(
//!     "sglink-devices-doc-{}.json",
//!     std::process::id()
//! ));
//! let _ = std::fs::remove_file(&path);
//!
//! let mut store = DeviceStore::load(&path)?;
//! store.add(
//!     DeviceRecord::new("621 359 144", "我的手机 · Pixel 8")
//!         .with_group("办公")
//!         .with_trusted(true)
//!         .with_last_connected(1_766_000_000),
//! )?;
//! store.save()?;
//!
//! let found = store.search("pixel");
//! assert_eq!(found.len(), 1);
//! assert_eq!(found[0].display_id(), "621 359 144");
//!
//! let reloaded = DeviceStore::load(&path)?;
//! assert_eq!(reloaded.len(), 1);
//! assert_eq!(reloaded.trusted_count(), 1);
//! # let _ = std::fs::remove_file(&path);
//! # Ok(())
//! # }
//! ```
//!
//! 本模块只依赖 `std` + `serde`/`serde_json`/`thiserror`；它执行
//! 同步文件 I/O，不依赖 GUI 工具包、异步
//! 运行时，也没有硬编码的主目录。用 [`default_path`]（或
//! 传入 shell 配置目录的 [`devices_path`]）定位默认
//! 文件。

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod error;
mod path;
mod record;
mod store;

pub use error::DeviceError;
pub use path::{CONFIG_DIR_ENV, DEVICES_FILE_NAME, default_config_dir, default_path, devices_path};
pub use record::{DeviceRecord, DeviceUpdate, format_device_id, now_unix};
pub use store::{DeviceStore, STORE_VERSION};
