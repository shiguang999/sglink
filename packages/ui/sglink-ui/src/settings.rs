// SPDX-License-Identifier: AGPL-3.0-or-later
//! 设置 → 网络 的本机持久化（`<config_dir>/settings.json`）。
//!
//! 与 `ui/main.slint` 设置页「网络」表单一一对应：
//! - `server_address`：信令服务器地址（默认 `api.sglink.jdouzi.net:9585`）；
//! - `connect_mode`：连接方式（`auto` / `lan_only` / `p2p_only` / `relay_only`）；
//! - `p2p_timeout_secs`：L2 P2P 穿透最多等待秒数（默认 12，范围 `1..=120`）。
//! - `lan_port` / `lan_listen_ip`：L1 局域网监听的端口与绑定 IP（默认 `9587` /
//!   空 = 所有网卡 `0.0.0.0`）；
//! - `only_view`：连接设备时的「仅观看」开关（不发送鼠标/键盘输入）；
//! - `recent_lan`：最近通过「IP:端口」连过的局域网地址（新的在前，最多 6 条）。
//!
//! 读取：文件不存在 → 默认值（不创建文件）；读取失败 / JSON 损坏 → 默认值 + warn；
//! 单个字段非法（服务器地址无效、连接方式未知、超时越界）→ 该字段回退默认值 + warn，
//! 其余合法字段保留。写入：同目录临时文件 + `sync_all` + `rename` 原子替换。
//!
//! 服务器地址的校验复用 `sglink-link` 的 `SignalClient::new`（与 `Endpoint::new` →
//! `Endpoint::connect` 的解析规则完全一致）：`host:port`、`ws://host:port`、
//! `wss://host:port`、`http://host:port`、`https://host:port`（端口必填，不能带路径/查询），
//! 保存规范化后的 endpoint（明文 `host:port`，TLS `wss://host:port`）。

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// 默认信令服务器（v7 定稿：9585 主入口 = 信令 + 自研 TCP 中继 + STUN/TURN 控制）。
pub const DEFAULT_SERVER_ADDRESS: &str = "api.sglink.jdouzi.net:9585";
/// 默认 L2 P2P 穿透等待秒数（对应 mxpyrd 截图的「P2P 穿透最多等 12 秒」）。
pub const DEFAULT_P2P_TIMEOUT_SECS: u32 = 12;
/// P2P 等待秒数下限。
pub const MIN_P2P_TIMEOUT_SECS: u32 = 1;
/// P2P 等待秒数上限。
pub const MAX_P2P_TIMEOUT_SECS: u32 = 120;
/// 默认 L1 局域网直连 / 监听端口。
pub const DEFAULT_LAN_PORT: u16 = 9587;
/// 本机 IP 历史最多保存的条数。
pub const MAX_RECENT_LAN: usize = 6;
/// 设置文件名（与 `identity.key` / `access.code` / `devices.json` 同目录）。
pub const SETTINGS_FILE: &str = "settings.json";

/// 临时文件序号（同一进程内多次保存不重名；`create_new(true)` 防并发覆盖）。
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 连接方式（设置 → 网络 的「连接方式」下拉 4 档）。
///
/// 语义只影响 **控制端 ID 连接** 的回落计划（`FlowConfig::connect`）：
/// - [`ConnectMode::Auto`]：L1 局域网（有 LAN 目标时）→ L2 P2P → L3 TCP 中继 → L4 TURN；
/// - [`ConnectMode::LanOnly`]：只允许 L1 局域网直连（禁用 L2/L3/L4，不回落 P2P / 中转）；
///   仅局域网请用「远程 → IP 连接」（不走信令）；ID 连接仍会先连信令做在线查找；
/// - [`ConnectMode::P2pOnly`]：允许 L1 + L2（禁用 L3/L4，不回落到服务器中转）；
/// - [`ConnectMode::RelayOnly`]：只允许 L3 TCP 中继 + L4 TURN（禁用 L1/L2）。
///
/// 被控端 `accept_incoming` / LAN 监听不受它影响（仍接受所有层级）。
/// 注意：应用启动时的在线保活（`spawn_presence`）始终连接信令服务器，不随本设置关闭。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectMode {
    /// 自动（推荐）：局域网直连 + 公网 P2P，不通自动中转。
    #[default]
    Auto,
    /// 仅局域网（只允许 L1 局域网直连，不回落 P2P / 中转）。
    LanOnly,
    /// 局域网 + 公网仅 P2P 穿透。
    P2pOnly,
    /// 局域网 + 公网仅服务器中转。
    RelayOnly,
}

impl ConnectMode {
    /// 下拉选项顺序（与 UI 的 `net-connect-mode` int 值一致）。
    pub const ALL: [Self; 4] = [Self::Auto, Self::LanOnly, Self::P2pOnly, Self::RelayOnly];

    /// UI 用的下标（0..=3）。
    pub const fn index(self) -> i32 {
        match self {
            Self::Auto => 0,
            Self::LanOnly => 1,
            Self::P2pOnly => 2,
            Self::RelayOnly => 3,
        }
    }

    /// 从 UI 的 int 值还原；未知值返回 `None`（由调用方报错，不静默改值）。
    pub fn from_index(index: i32) -> Option<Self> {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
    }

    /// UI / 日志用的中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动（推荐）",
            Self::LanOnly => "仅局域网（不连服务器）",
            Self::P2pOnly => "局域网 + 公网仅 P2P 穿透",
            Self::RelayOnly => "局域网 + 公网仅服务器中转",
        }
    }

    /// 持久化用的稳定字符串（与 `serde` 的 `rename_all = "snake_case"` 一致）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::LanOnly => "lan_only",
            Self::P2pOnly => "p2p_only",
            Self::RelayOnly => "relay_only",
        }
    }
}

/// 设置 → 网络 的持久化内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkSettings {
    /// 信令服务器地址（规范化后的 `host:port` 或 `wss://host:port`）。
    pub server_address: String,
    /// 连接方式。
    pub connect_mode: ConnectMode,
    /// L2 P2P 穿透最多等待秒数（`1..=120`）。
    pub p2p_timeout_secs: u32,
    /// L1 局域网监听端口（默认 [`DEFAULT_LAN_PORT`]）。
    #[serde(default = "default_lan_port")]
    pub lan_port: u16,
    /// L1 局域网监听绑定的本机 IPv4；空字符串 = 所有网卡（`0.0.0.0`）。
    #[serde(default)]
    pub lan_listen_ip: String,
    /// 连接设备时「仅观看」（只收画面、不发送输入）。
    #[serde(default)]
    pub only_view: bool,
    /// 最近连接过的局域网地址（`ip:端口`，新的在前）。
    #[serde(default)]
    pub recent_lan: Vec<RecentLan>,
}

/// 一条「IP 连接」历史（只保存局域网 / 已知地址 + 时间，不保存连接码）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentLan {
    /// 连接目标 `ip:port`（已规范化）。
    pub address: String,
    /// 最近一次成功连接的 Unix 秒。
    pub last_connected_at: u64,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self {
            server_address: DEFAULT_SERVER_ADDRESS.to_string(),
            connect_mode: ConnectMode::Auto,
            p2p_timeout_secs: DEFAULT_P2P_TIMEOUT_SECS,
            lan_port: DEFAULT_LAN_PORT,
            lan_listen_ip: String::new(),
            only_view: false,
            recent_lan: Vec::new(),
        }
    }
}

/// `serde` 默认值：老版本 `settings.json` 没有 `lan_port` 时用 9587。
fn default_lan_port() -> u16 {
    DEFAULT_LAN_PORT
}

/// 设置文件路径：`<config_dir>/settings.json`（与身份/连接码/设备档案同目录）。
pub fn settings_path(config_dir: impl AsRef<Path>) -> PathBuf {
    config_dir.as_ref().join(SETTINGS_FILE)
}

/// 默认配置目录下的设置文件路径（`identity_store::config_dir()`）。
pub fn default_path() -> PathBuf {
    settings_path(crate::identity_store::config_dir())
}

/// 校验并规范化信令服务器地址。
///
/// 复用 `sglink_link::SignalClient::new`（`Endpoint::connect` 内部用的同一个解析器）：
/// 接受 `host:port` / `ws://host:port` / `wss://host:port` / `http://host:port` /
/// `https://host:port`，端口必填，不能带路径/查询（末尾的 `/ws` 会被接受并去掉）。
/// 返回规范化后的 endpoint：明文 `host:port`，TLS `wss://host:port`。
pub fn validate_server_address(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("服务器地址不能为空".to_string());
    }
    let client = sglink_link::SignalClient::new(trimmed).map_err(|error| {
        format!(
            "服务器地址无效：需要 host:port（端口必填），或 ws:// / wss:// / https:// 开头（{error}）"
        )
    })?;
    Ok(client.endpoint().to_string())
}

/// 校验 P2P 穿透等待秒数（`1..=120`）。
pub fn validate_p2p_timeout_secs(secs: u32) -> Result<u32, String> {
    if (MIN_P2P_TIMEOUT_SECS..=MAX_P2P_TIMEOUT_SECS).contains(&secs) {
        Ok(secs)
    } else {
        Err(format!(
            "P2P 穿透最多等需为 {MIN_P2P_TIMEOUT_SECS}–{MAX_P2P_TIMEOUT_SECS} 秒"
        ))
    }
}

/// 解析 UI 输入框里的 P2P 超时文本（trim 后必须是 1..=120 的十进制整数）。
pub fn parse_p2p_timeout_input(raw: &str) -> Result<u32, String> {
    let message =
        format!("P2P 穿透最多等需为 {MIN_P2P_TIMEOUT_SECS}–{MAX_P2P_TIMEOUT_SECS} 的整数（秒）");
    let secs = raw.trim().parse::<u32>().map_err(|_| message.clone())?;
    validate_p2p_timeout_secs(secs).map_err(|_| message)
}

/// 校验局域网监听端口（`1..=65535`；`0` 表示随机端口，不适合让对方手动填写）。
pub fn validate_lan_port(port: u16) -> Result<u16, String> {
    if port == 0 {
        Err("局域网端口需为 1–65535".to_string())
    } else {
        Ok(port)
    }
}

/// 解析 UI 端口输入框（trim 后必须是 1–65535 的十进制整数）。
pub fn parse_lan_port_input(raw: &str) -> Result<u16, String> {
    let message = "局域网端口需为 1–65535 的整数".to_string();
    let port = raw.trim().parse::<u16>().map_err(|_| message.clone())?;
    validate_lan_port(port).map_err(|_| message)
}

/// 校验并规范化「L1 局域网监听 IP」：空 = 所有网卡（`0.0.0.0`），否则必须是 IPv4。
pub fn validate_lan_listen_ip(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    match trimmed.parse::<std::net::Ipv4Addr>() {
        Ok(ip) => Ok(ip.to_string()),
        Err(_) => Err(format!(
            "监听 IP 需要是本机 IPv4（例如 192.168.1.20），留空 = 所有网卡（{trimmed}）"
        )),
    }
}

/// 校验「IP 连接」历史里的地址：`host:port` 或 `ip:port`（端口 1–65535）。
pub fn validate_lan_address(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let Some((host, port)) = trimmed.rsplit_once(':') else {
        return Err(format!("不是「IP:端口」格式：{trimmed}"));
    };
    if host.is_empty() {
        return Err(format!("IP / 主机为空：{trimmed}"));
    }
    let port = port
        .parse::<u16>()
        .map_err(|_| format!("端口无效：{trimmed}"))?;
    validate_lan_port(port)?;
    Ok(format!("{host}:{port}"))
}

/// 记录一次成功连接的局域网地址（去重、新的在前、最多 [`MAX_RECENT_LAN`] 条）。
pub fn record_recent_lan(items: &mut Vec<RecentLan>, address: &str, at: u64) {
    let Ok(address) = validate_lan_address(address) else {
        return;
    };
    items.retain(|item| item.address != address);
    items.insert(
        0,
        RecentLan {
            address,
            last_connected_at: at,
        },
    );
    items.truncate(MAX_RECENT_LAN);
}

impl NetworkSettings {
    /// 校验并返回规范化后的设置（不写盘）。
    pub fn validate(&self) -> Result<Self, String> {
        Ok(Self {
            server_address: validate_server_address(&self.server_address)?,
            connect_mode: self.connect_mode,
            p2p_timeout_secs: validate_p2p_timeout_secs(self.p2p_timeout_secs)?,
            lan_port: validate_lan_port(self.lan_port)?,
            lan_listen_ip: validate_lan_listen_ip(&self.lan_listen_ip)?,
            only_view: self.only_view,
            recent_lan: self
                .recent_lan
                .iter()
                .filter_map(|item| {
                    validate_lan_address(&item.address)
                        .ok()
                        .map(|address| RecentLan {
                            address,
                            last_connected_at: item.last_connected_at,
                        })
                })
                .take(MAX_RECENT_LAN)
                .collect(),
        })
    }

    /// 读取设置。文件不存在 → 默认值（不创建）；读取失败 / 损坏 / 非法字段 →
    /// 回退默认值并记 warn（逐字段：合法字段保留）。
    pub fn load(path: &Path) -> Self {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Self::default();
            }
            Err(error) => {
                crate::log_warn!(
                    "[设置] 读取网络设置 {} 失败：{error}；使用默认值",
                    path.display()
                );
                return Self::default();
            }
        };
        let (settings, warnings) = parse_settings(&text);
        for warning in warnings {
            crate::log_warn!("[设置] {}：{warning}；该字段回退默认值", path.display());
        }
        settings
    }

    /// 校验并原子保存设置（先校验，非法值不写盘）。
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let normalized = self.validate()?;
        let mut text = serde_json::to_string_pretty(&normalized)
            .map_err(|error| format!("序列化网络设置失败：{error}"))?;
        text.push('\n');
        write_atomic(path, text.as_bytes())
            .map_err(|error| format!("写入 {} 失败：{error}", path.display()))
    }
}

/// 解析设置文本 → `(设置, 逐字段告警)`。顶层不是 JSON 对象 / JSON 语法错误 →
/// 默认值 + 一条告警（文件内容损坏）。
fn parse_settings(text: &str) -> (NetworkSettings, Vec<String>) {
    let value: serde_json::Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            return (
                NetworkSettings::default(),
                vec![format!("JSON 解析失败（{error}）")],
            );
        }
    };
    let Some(object) = value.as_object() else {
        return (
            NetworkSettings::default(),
            vec!["顶层不是 JSON 对象".to_string()],
        );
    };
    let mut settings = NetworkSettings::default();
    let mut warnings = Vec::new();

    if let Some(value) = object.get("server_address") {
        match value.as_str() {
            Some(raw) => match validate_server_address(raw) {
                Ok(normalized) => settings.server_address = normalized,
                Err(error) => warnings.push(format!("server_address {error}")),
            },
            None => warnings.push("server_address 不是字符串".to_string()),
        }
    }

    if let Some(value) = object.get("connect_mode") {
        match serde_json::from_value::<ConnectMode>(value.clone()) {
            Ok(mode) => settings.connect_mode = mode,
            Err(_) => warnings.push(format!(
                "connect_mode 非法（{value}）：应为 auto / lan_only / p2p_only / relay_only"
            )),
        }
    }

    if let Some(value) = object.get("p2p_timeout_secs") {
        match value.as_u64().and_then(|secs| u32::try_from(secs).ok()) {
            Some(secs) => match validate_p2p_timeout_secs(secs) {
                Ok(secs) => settings.p2p_timeout_secs = secs,
                Err(error) => warnings.push(format!("p2p_timeout_secs={secs} {error}")),
            },
            None => warnings.push(format!("p2p_timeout_secs 非法（{value}）：应为整数秒")),
        }
    }

    if let Some(value) = object.get("lan_port") {
        match value.as_u64().and_then(|port| u16::try_from(port).ok()) {
            Some(port) => match validate_lan_port(port) {
                Ok(port) => settings.lan_port = port,
                Err(error) => warnings.push(format!("lan_port={port} {error}")),
            },
            None => warnings.push(format!("lan_port 非法（{value}）：应为 1–65535 的整数")),
        }
    }

    if let Some(value) = object.get("lan_listen_ip") {
        match value.as_str() {
            Some(raw) => match validate_lan_listen_ip(raw) {
                Ok(ip) => settings.lan_listen_ip = ip,
                Err(error) => warnings.push(format!("lan_listen_ip {error}")),
            },
            None => warnings.push("lan_listen_ip 不是字符串".to_string()),
        }
    }

    if let Some(value) = object.get("only_view") {
        match value.as_bool() {
            Some(flag) => settings.only_view = flag,
            None => warnings.push("only_view 不是布尔值".to_string()),
        }
    }

    if let Some(value) = object.get("recent_lan") {
        match serde_json::from_value::<Vec<RecentLan>>(value.clone()) {
            Ok(items) => {
                settings.recent_lan = items
                    .into_iter()
                    .filter_map(|item| {
                        validate_lan_address(&item.address)
                            .ok()
                            .map(|address| RecentLan {
                                address,
                                last_connected_at: item.last_connected_at,
                            })
                    })
                    .take(MAX_RECENT_LAN)
                    .collect();
            }
            Err(_) => {
                warnings.push("recent_lan 非法：应为 [{address, last_connected_at}]".to_string())
            }
        }
    }

    (settings, warnings)
}

/// 原子写：同目录唯一临时文件 → 写 + `sync_all` → `rename` 覆盖目标；失败时清理临时文件。
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    if let Some(dir) = parent {
        fs::create_dir_all(dir)?;
    }
    let dir = parent.unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "设置路径没有文件名"))?;

    let pid = std::process::id();
    let mut temp: Option<(PathBuf, fs::File)> = None;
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
            Ok(file) => {
                temp = Some((candidate, file));
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    let Some((temp_path, mut file)) = temp else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "无法分配临时文件名",
        ));
    };

    let write_result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "sglink-ui-settings-{}-{tag}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn write_settings(dir: &Path, text: &str) -> PathBuf {
        let path = settings_path(dir);
        fs::write(&path, text).expect("write settings");
        path
    }

    #[test]
    fn defaults_match_the_product_defaults() {
        let settings = NetworkSettings::default();
        assert_eq!(settings.server_address, "api.sglink.jdouzi.net:9585");
        assert_eq!(settings.connect_mode, ConnectMode::Auto);
        assert_eq!(settings.p2p_timeout_secs, 12);
        assert_eq!(settings.lan_port, DEFAULT_LAN_PORT);
        assert_eq!(settings.lan_listen_ip, "");
        assert!(!settings.only_view);
        assert!(settings.recent_lan.is_empty());
    }

    #[test]
    fn missing_file_returns_defaults_without_creating_it() {
        let dir = temp_dir("missing");
        let path = settings_path(&dir);
        assert_eq!(NetworkSettings::load(&path), NetworkSettings::default());
        assert!(!path.exists(), "读取缺失的设置文件不应创建它");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_then_load_roundtrips_all_fields() {
        let dir = temp_dir("roundtrip");
        let path = settings_path(&dir);
        let settings = NetworkSettings {
            server_address: "wss://relay.example.com:9585".to_string(),
            connect_mode: ConnectMode::P2pOnly,
            p2p_timeout_secs: 30,
            lan_port: 9600,
            lan_listen_ip: "192.168.1.20".to_string(),
            only_view: true,
            recent_lan: vec![RecentLan {
                address: "192.168.1.30:9600".to_string(),
                last_connected_at: 1_800_000_000,
            }],
        };
        settings.save(&path).expect("save");
        assert_eq!(NetworkSettings::load(&path), settings);

        // 明文地址保持 host:port；JSON 里是 snake_case 的 connect_mode。
        let text = fs::read_to_string(&path).expect("read settings");
        assert!(text.contains("\"server_address\": \"wss://relay.example.com:9585\""));
        assert!(text.contains("\"connect_mode\": \"p2p_only\""));
        assert!(text.contains("\"p2p_timeout_secs\": 30"));
        assert!(text.contains("\"lan_port\": 9600"));
        assert!(text.contains("\"lan_listen_ip\": \"192.168.1.20\""));
        assert!(text.contains("\"only_view\": true"));
        assert!(text.contains("\"address\": \"192.168.1.30:9600\""));
        // 原子写不留下临时文件。
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "不应残留临时文件：{leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_json_falls_back_to_defaults() {
        let dir = temp_dir("corrupt");
        let path = write_settings(&dir, "{ this is not json");
        assert_eq!(NetworkSettings::load(&path), NetworkSettings::default());
        // 损坏的原文保留（不静默覆盖；下一次保存才会替换）。
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            "{ this is not json"
        );
        let _ = fs::remove_dir_all(&dir);

        // 顶层是数组同样视为损坏。
        let dir = temp_dir("not-object");
        let path = write_settings(&dir, "[1, 2, 3]");
        assert_eq!(NetworkSettings::load(&path), NetworkSettings::default());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_values_fall_back_per_field_and_keep_valid_ones() {
        let dir = temp_dir("invalid");
        let path = write_settings(
            &dir,
            r#"{
                "server_address": "wss://relay.example.com:9585",
                "connect_mode": "warp",
                "p2p_timeout_secs": 0
            }"#,
        );
        let loaded = NetworkSettings::load(&path);
        assert_eq!(loaded.server_address, "wss://relay.example.com:9585");
        assert_eq!(
            loaded.connect_mode,
            ConnectMode::Auto,
            "未知连接方式回退默认"
        );
        assert_eq!(loaded.p2p_timeout_secs, 12, "超时越界回退默认");
        let _ = fs::remove_dir_all(&dir);

        let dir = temp_dir("invalid-server");
        let path = write_settings(
            &dir,
            r#"{
                "server_address": "not-a-host",
                "connect_mode": "relay_only",
                "p2p_timeout_secs": 121
            }"#,
        );
        let loaded = NetworkSettings::load(&path);
        assert_eq!(loaded.server_address, DEFAULT_SERVER_ADDRESS);
        assert_eq!(loaded.connect_mode, ConnectMode::RelayOnly);
        assert_eq!(loaded.p2p_timeout_secs, DEFAULT_P2P_TIMEOUT_SECS);
        let _ = fs::remove_dir_all(&dir);

        // 字段类型错误（不是字符串 / 不是整数）同样逐字段回退。
        let dir = temp_dir("wrong-types");
        let path = write_settings(
            &dir,
            r#"{"server_address": 42, "connect_mode": 1, "p2p_timeout_secs": "12"}"#,
        );
        assert_eq!(NetworkSettings::load(&path), NetworkSettings::default());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_address_reuses_the_link_endpoint_parser_and_normalizes() {
        assert_eq!(
            validate_server_address("  api.sglink.jdouzi.net:9585  ").as_deref(),
            Ok("api.sglink.jdouzi.net:9585")
        );
        assert_eq!(
            validate_server_address("ws://relay.example.com:9585").as_deref(),
            Ok("relay.example.com:9585")
        );
        assert_eq!(
            validate_server_address("http://relay.example.com:9585").as_deref(),
            Ok("relay.example.com:9585")
        );
        assert_eq!(
            validate_server_address("wss://relay.example.com:9585").as_deref(),
            Ok("wss://relay.example.com:9585")
        );
        assert_eq!(
            validate_server_address("https://relay.example.com:9585").as_deref(),
            Ok("wss://relay.example.com:9585")
        );
        // 与 SignalClient 一致：末尾 /ws 被接受并去掉。
        assert_eq!(
            validate_server_address("wss://relay.example.com:9585/ws").as_deref(),
            Ok("wss://relay.example.com:9585")
        );

        for invalid in [
            "",
            "   ",
            "relay.example.com",
            "ftp://relay.example.com:9585",
            "wss://relay.example.com",
            "wss://relay.example.com:9585/path",
            "relay example:9585",
        ] {
            assert!(
                validate_server_address(invalid).is_err(),
                "应拒绝非法服务器地址 {invalid:?}"
            );
        }
    }

    #[test]
    fn p2p_timeout_range_is_enforced() {
        assert_eq!(validate_p2p_timeout_secs(1), Ok(1));
        assert_eq!(validate_p2p_timeout_secs(12), Ok(12));
        assert_eq!(validate_p2p_timeout_secs(120), Ok(120));
        assert!(validate_p2p_timeout_secs(0).is_err());
        assert!(validate_p2p_timeout_secs(121).is_err());

        // UI 文本输入：trim 后必须是 1..=120 的十进制整数。
        assert_eq!(parse_p2p_timeout_input(" 12 "), Ok(12));
        assert_eq!(parse_p2p_timeout_input("120"), Ok(120));
        for invalid in ["", "  ", "abc", "-1", "12.5", "0", "121", "1e2"] {
            assert!(
                parse_p2p_timeout_input(invalid).is_err(),
                "应拒绝非法 P2P 超时输入 {invalid:?}"
            );
        }

        // save 先校验：非法值不写盘（原文件保持不变）。
        let dir = temp_dir("invalid-save");
        let path = write_settings(&dir, "{\"server_address\":\"127.0.0.1:9585\"}");
        let before = fs::read_to_string(&path).expect("read");
        let bad = NetworkSettings {
            p2p_timeout_secs: 0,
            ..NetworkSettings::default()
        };
        assert!(bad.save(&path).is_err());
        assert_eq!(fs::read_to_string(&path).expect("read"), before);

        let bad_server = NetworkSettings {
            server_address: "not-a-host".to_string(),
            ..NetworkSettings::default()
        };
        assert!(bad_server.save(&path).is_err());
        assert_eq!(fs::read_to_string(&path).expect("read"), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn connect_mode_index_roundtrips_all_four_options() {
        for (index, mode) in ConnectMode::ALL.into_iter().enumerate() {
            assert_eq!(mode.index(), index as i32);
            assert_eq!(ConnectMode::from_index(index as i32), Some(mode));
            assert_eq!(
                serde_json::to_string(&mode).expect("serialize mode"),
                format!("\"{}\"", mode.as_str())
            );
            assert!(!mode.label().is_empty());
        }
        assert_eq!(ConnectMode::from_index(-1), None);
        assert_eq!(ConnectMode::from_index(4), None);
    }

    #[test]
    fn old_settings_without_lan_fields_keep_backward_compatible_defaults() {
        let dir = temp_dir("old-format");
        let path = write_settings(
            &dir,
            r#"{
                "server_address": "127.0.0.1:9585",
                "connect_mode": "relay_only",
                "p2p_timeout_secs": 9
            }"#,
        );
        let loaded = NetworkSettings::load(&path);
        assert_eq!(loaded.server_address, "127.0.0.1:9585");
        assert_eq!(loaded.connect_mode, ConnectMode::RelayOnly);
        assert_eq!(loaded.p2p_timeout_secs, 9);
        assert_eq!(loaded.lan_port, DEFAULT_LAN_PORT);
        assert_eq!(loaded.lan_listen_ip, "");
        assert!(!loaded.only_view);
        assert!(loaded.recent_lan.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lan_port_and_listen_ip_are_validated() {
        assert_eq!(parse_lan_port_input(" 9587 "), Ok(9587));
        assert_eq!(parse_lan_port_input("1"), Ok(1));
        assert_eq!(parse_lan_port_input("65535"), Ok(65535));
        for invalid in ["", "  ", "0", "65536", "-1", "9x", "9.5"] {
            assert!(
                parse_lan_port_input(invalid).is_err(),
                "应拒绝非法端口 {invalid:?}"
            );
        }
        assert_eq!(validate_lan_listen_ip(""), Ok(String::new()));
        assert_eq!(
            validate_lan_listen_ip(" 192.168.1.20 "),
            Ok("192.168.1.20".to_string())
        );
        assert_eq!(validate_lan_listen_ip("0.0.0.0"), Ok("0.0.0.0".to_string()));
        for invalid in ["localhost", "192.168.1", "::1", "192.168.1.20:9587"] {
            assert!(
                validate_lan_listen_ip(invalid).is_err(),
                "应拒绝非 IPv4 监听地址 {invalid:?}"
            );
        }
    }

    #[test]
    fn recent_lan_dedupes_newest_first_and_caps_the_list() {
        let mut items = Vec::new();
        record_recent_lan(&mut items, "192.168.1.20:9587", 10);
        record_recent_lan(&mut items, "192.168.1.21:9587", 20);
        record_recent_lan(&mut items, "192.168.1.20:9587", 30);
        assert_eq!(items.len(), 2, "同一地址不应重复");
        assert_eq!(items[0].address, "192.168.1.20:9587");
        assert_eq!(items[0].last_connected_at, 30, "重复连接更新时间");
        assert_eq!(items[1].address, "192.168.1.21:9587");

        for octet in 30..40 {
            record_recent_lan(&mut items, &format!("10.0.0.{octet}:9587"), octet as u64);
        }
        assert_eq!(items.len(), MAX_RECENT_LAN);
        assert_eq!(items[0].address, "10.0.0.39:9587", "最新地址在最前");

        // 非法地址不写入。
        let before = items.clone();
        record_recent_lan(&mut items, "not-an-address", 99);
        record_recent_lan(&mut items, "host:0", 99);
        assert_eq!(items, before);
    }
}
