// SPDX-License-Identifier: AGPL-3.0-or-later
//! 配置目录与默认文件路径辅助函数。

use std::path::{Path, PathBuf};

/// 配置目录内设备档案的文件名。
pub const DEVICES_FILE_NAME: &str = "devices.json";

/// 覆盖配置目录的环境变量（测试/调试用）。
pub const CONFIG_DIR_ENV: &str = "SGLINK_CONFIG_DIR";

/// 返回 `<config_dir>/devices.json`。
pub fn devices_path(config_dir: impl AsRef<Path>) -> PathBuf {
    config_dir.as_ref().join(DEVICES_FILE_NAME)
}

/// 尽力确定的默认配置目录。
///
/// 优先级：`$SGLINK_CONFIG_DIR` -> `$XDG_CONFIG_HOME/sglink` ->
/// `$HOME/.config/sglink` -> `%APPDATA%\SgLink` -> `./.sglink`.
///
/// 不硬编码主目录；该优先级与桌面 shell 的
/// `identity_store::config_dir` 一致，使密钥与设备记录相邻
/// 存放。已知自身配置目录的调用方应把它传给
/// [`crate::DeviceStore::load_from_dir`] 或 [`crate::devices_path`]，
/// 而不是依赖环境变量。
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

/// 默认档案路径：`default_config_dir()/devices.json`。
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
