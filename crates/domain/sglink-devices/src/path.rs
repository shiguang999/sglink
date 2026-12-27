// SPDX-License-Identifier: AGPL-3.0-or-later
//! Config-directory and default file-path helpers.

use std::path::{Path, PathBuf};

/// File name of the device archive inside a config directory.
pub const DEVICES_FILE_NAME: &str = "devices.json";

/// Environment variable that overrides the config directory (tests/debugging).
pub const CONFIG_DIR_ENV: &str = "SGLINK_CONFIG_DIR";

/// Return `<config_dir>/devices.json`.
pub fn devices_path(config_dir: impl AsRef<Path>) -> PathBuf {
    config_dir.as_ref().join(DEVICES_FILE_NAME)
}

/// Best-effort default config directory.
///
/// Precedence: `$SGLINK_CONFIG_DIR` -> `$XDG_CONFIG_HOME/sglink` ->
/// `$HOME/.config/sglink` -> `%APPDATA%\SgLink` -> `./.sglink`.
///
/// No home directory is hard-coded; the precedence mirrors the desktop
/// shell's `identity_store::config_dir` so keys and device records live side
/// by side. Callers that already know their config directory should pass it
/// to [`crate::DeviceStore::load_from_dir`] or [`crate::devices_path`]
/// instead of relying on the environment.
pub fn default_config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(CONFIG_DIR_ENV) {
        return PathBuf::from(dir);
    }
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(dir).join("sglink");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".config").join("sglink");
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("SgLink");
    }
    PathBuf::from(".sglink")
}

/// Default archive path: `default_config_dir()/devices.json`.
pub fn default_path() -> PathBuf {
    devices_path(default_config_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_path_joins_the_file_name() {
        assert_eq!(
            devices_path("/tmp/sglink"),
            PathBuf::from("/tmp/sglink/devices.json")
        );
        assert_eq!(
            devices_path(Path::new("cfg")),
            PathBuf::from("cfg/devices.json")
        );
    }

    #[test]
    fn default_path_ends_with_the_file_name() {
        let path = default_path();
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some(DEVICES_FILE_NAME)
        );
    }
}
