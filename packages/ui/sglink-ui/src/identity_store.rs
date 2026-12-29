// SPDX-License-Identifier: AGPL-3.0-or-later
//! 本地设备身份与连接码存储（远程页用）。
//!
//! - 设备密钥（Ed25519 种子）：首次启动随机生成，持久化到配置目录；
//!   不再使用「固定种子」（那会让所有安装得到同一个设备 ID）。
//! - 连接码：6 位随机字符（去掉 0/O/1/I 等易混字符），可重新生成，持久化。
//!
//! 配置目录：`$SGLINK_CONFIG_DIR`（测试/调试用）→ `$XDG_CONFIG_HOME/sglink`
//! → `$HOME/.config/sglink` → `%APPDATA%\\SgLink`。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sglink_identity::DeviceKey;
use sglink_identity::auth::{is_valid_connection_code, random_connection_code};

const KEY_FILE: &str = "identity.key";
const CODE_FILE: &str = "access.code";
/// 临时密码（每次启动 / 点刷新重新生成；不保证长期有效）。
const TEMP_CODE_FILE: &str = "access.temp";
/// 去掉 0/O/1/I 等易混字符的 32 字符表（与 sglink-identity 的握手鉴权共用一份定义）。
pub use sglink_identity::auth::CONNECTION_CODE_ALPHABET as CODE_ALPHABET;
/// 连接码长度。
pub use sglink_identity::auth::CONNECTION_CODE_LEN as CODE_LEN;

/// 配置目录（不创建）。
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SGLINK_CONFIG_DIR") {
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

/// 读取或生成设备密钥（持久化）。
pub fn load_or_create_key(dir: &Path) -> io::Result<DeviceKey> {
    let path = dir.join(KEY_FILE);
    if let Ok(text) = fs::read_to_string(&path)
        && let Some(key) = parse_key(text.trim())
    {
        return Ok(key);
    }
    let key = DeviceKey::generate();
    fs::create_dir_all(dir)?;
    write_private(&path, hex_encode(&key.seed()).as_bytes())?;
    Ok(key)
}

/// 读取或生成 6 位连接码（持久化）。
pub fn load_or_create_code(dir: &Path) -> io::Result<String> {
    let path = dir.join(CODE_FILE);
    if let Ok(text) = fs::read_to_string(&path) {
        let code = text.trim().to_string();
        if is_valid_code(&code) {
            return Ok(code);
        }
    }
    let code = random_code();
    fs::create_dir_all(dir)?;
    write_private(&path, code.as_bytes())?;
    Ok(code)
}

/// 重新生成连接码并持久化（旧码立即失效）。
pub fn regenerate_code(dir: &Path) -> io::Result<String> {
    let code = random_code();
    fs::create_dir_all(dir)?;
    write_private(&dir.join(CODE_FILE), code.as_bytes())?;
    Ok(code)
}

/// 生成并持久化一个新的临时密码（`access.temp`），旧临时密码立即失效。
///
/// 临时密码与固定密码（`access.code`）相互独立：修改固定密码不会影响临时密码。
/// 调用方在启动时调用一次（每次启动换新），「刷新」按钮再次调用。
pub fn regenerate_temp_code(dir: &Path) -> io::Result<String> {
    let code = random_code();
    fs::create_dir_all(dir)?;
    write_private(&dir.join(TEMP_CODE_FILE), code.as_bytes())?;
    Ok(code)
}

/// 把固定密码设为用户自定义的 6 位连接码并持久化（`access.code`）。
///
/// 接受首尾空白与小写输入（规范化成大写）；不符合连接码字符表 / 长度时返回
/// 可展示的中文错误，不写盘。
pub fn set_fixed_code(dir: &Path, raw: &str) -> Result<String, String> {
    let normalized = sglink_identity::auth::normalize_connection_code(raw)
        .map_err(|_| "固定密码需为 6 位大写字母（不含 I/O）或数字 2-9".to_string())?;
    fs::create_dir_all(dir)
        .and_then(|()| write_private(&dir.join(CODE_FILE), normalized.as_bytes()))
        .map_err(|error| format!("保存固定密码失败：{error}"))?;
    Ok(normalized)
}

/// 随机 6 位连接码（复用 sglink-identity 的无偏随机实现）。
pub fn random_code() -> String {
    random_connection_code()
}

/// 是否为合法连接码（6 位、全部在字符表内）。
pub fn is_valid_code(code: &str) -> bool {
    is_valid_connection_code(code)
}

fn parse_key(text: &str) -> Option<DeviceKey> {
    let bytes = hex_decode(text)?;
    let seed: [u8; 32] = bytes.try_into().ok()?;
    Some(DeviceKey::from_seed(seed))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    fs::write(path, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "sglink-identity-store-{}-{tag}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn key_is_random_and_persistent() {
        let dir_a = temp_dir("a");
        let dir_b = temp_dir("b");
        let a1 = load_or_create_key(&dir_a).expect("key a");
        let a2 = load_or_create_key(&dir_a).expect("key a again");
        let b = load_or_create_key(&dir_b).expect("key b");
        assert_eq!(a1.device_id(), a2.device_id(), "同一目录应得到同一设备 ID");
        assert_ne!(a1.device_id(), b.device_id(), "不同安装应得到不同设备 ID");
        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn code_is_six_chars_and_persistent() {
        let dir = temp_dir("code");
        let code = load_or_create_code(&dir).expect("code");
        assert_eq!(code.len(), CODE_LEN);
        assert!(is_valid_code(&code), "连接码字符应在字符表内：{code}");
        assert_eq!(load_or_create_code(&dir).expect("again"), code);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn regenerate_changes_code() {
        let dir = temp_dir("regen");
        let first = load_or_create_code(&dir).expect("first");
        let second = regenerate_code(&dir).expect("second");
        assert!(is_valid_code(&second));
        assert_ne!(first, second, "重新生成应得到新连接码");
        assert_eq!(load_or_create_code(&dir).expect("reload"), second);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_code_rejected() {
        assert!(!is_valid_code("abc"));
        assert!(!is_valid_code("ABCDE0"), "字符表不含 0");
        assert!(is_valid_code("ABCDEF"));
    }

    #[test]
    fn temp_code_is_random_persisted_and_independent_of_fixed_code() {
        let dir = temp_dir("temp-code");
        let fixed = load_or_create_code(&dir).expect("fixed");
        let first = regenerate_temp_code(&dir).expect("temp");
        assert!(is_valid_code(&first));
        assert_eq!(first.len(), CODE_LEN);
        let second = regenerate_temp_code(&dir).expect("temp again");
        assert_ne!(first, second, "刷新后临时密码应改变");
        assert_eq!(
            fs::read_to_string(dir.join(TEMP_CODE_FILE))
                .expect("temp file")
                .trim(),
            second,
            "临时密码应持久化在 access.temp"
        );
        assert_eq!(
            load_or_create_code(&dir).expect("fixed again"),
            fixed,
            "临时密码不影响固定密码"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fixed_code_can_be_customized_and_invalid_input_is_rejected() {
        let dir = temp_dir("set-fixed");
        let before = load_or_create_code(&dir).expect("initial");
        let saved = set_fixed_code(&dir, "  ghjklm ").expect("custom code");
        assert_eq!(saved, "GHJKLM", "输入应规范化为大写");
        assert_eq!(load_or_create_code(&dir).expect("reload"), "GHJKLM");
        assert_ne!(before, saved);

        for invalid in ["", "ABC", "ABCDE0", "ABCDE1", "ABCDEO", "ABCDEFG"] {
            assert!(set_fixed_code(&dir, invalid).is_err(), "应拒绝 {invalid:?}");
        }
        assert_eq!(
            load_or_create_code(&dir).expect("unchanged"),
            "GHJKLM",
            "非法输入不应写盘"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
