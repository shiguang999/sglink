// SPDX-License-Identifier: AGPL-3.0-or-later
//! Local device archive for SgLink's "我的设备" (My devices) page.
//!
//! [`DeviceStore`] keeps one [`DeviceRecord`] per saved device: display
//! name/alias, group, trust flag, last-connected time, public-key fingerprint,
//! note and creation/update timestamps. The archive is a single JSON file in
//! the SgLink config directory (`devices.json`, version [`STORE_VERSION`]):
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
//! # Behaviour
//!
//! - **Loading**: a missing file is an empty archive. Malformed JSON is
//!   reported as [`DeviceError::Corrupt`]; a record with an empty ID as
//!   [`DeviceError::InvalidRecord`]; duplicate canonical IDs as
//!   [`DeviceError::DuplicateId`]. A corrupted file is never rewritten
//!   automatically, so a bad edit or partial copy cannot silently wipe the
//!   user's list. A file written by a newer schema is rejected with
//!   [`DeviceError::UnsupportedVersion`]. Missing fields default, and the
//!   legacy aliases `device_id`, `alias` and `last_seen` are accepted.
//! - **Saving**: [`DeviceStore::save`] / [`DeviceStore::save_to`] write a
//!   unique temporary file in the target directory, `sync_all` it, then rename
//!   it over the destination. Readers therefore see either the old complete
//!   file or the new complete file, never a partial write. The temporary file
//!   is removed if the save fails.
//! - **Mutation**: CRUD methods update memory only; call
//!   [`DeviceStore::save`] afterwards to persist. `load` binds the store to
//!   its file so `save()` needs no path. A store made with
//!   [`DeviceStore::new`] can use `save_to(path)` or [`DeviceStore::set_path`].
//! - **Normalization**: device IDs are canonicalized to lowercase with all
//!   whitespace removed, so `621 359 144` and `621359144` are the same
//!   device. Names, groups and notes are trimmed; a blank name falls back to
//!   the device ID and a blank group means "ungrouped".
//!
//! # Example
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
//! The module is pure `std` + `serde`/`serde_json`/`thiserror`; it performs
//! synchronous file I/O and does not depend on a GUI toolkit, an async
//! runtime, or a hard-coded home directory. Use [`default_path`] (or
//! [`devices_path`] with the shell's config directory) to locate the default
//! file.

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
