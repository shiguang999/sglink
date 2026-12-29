// SPDX-License-Identifier: AGPL-3.0-or-later
//! 账号登录客户端（sglink-server v0.7.0 HTTP API）+ 本地会话存储。
//!
//! 端点（Bearer token 保护 `/api/auth/me`、`/api/auth/logout`、`/api/devices`）：
//! - `POST /api/auth/register` `{email, username, password}`
//! - `POST /api/auth/login` `{email_or_username, password}`
//! - `GET /api/auth/me`
//! - `POST /api/auth/logout`
//! - `GET /api/devices`
//!
//! token 存在 `<config_dir>/account.json`（权限 0600，原子写）；文件里**不保存
//! 密码**。API 地址由「设置 → 网络」的信令服务器地址派生（`wss://` → `https://`，
//! 其余 → `http://`），这样用设置页改到测试服务器时账号 API 也跟着走；环境变量
//! `SGLINK_API_BASE` 可显式覆盖（自动化验证用）。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// 账号会话文件名（与 `identity.key` / `settings.json` 同目录）。
pub const ACCOUNT_FILE: &str = "account.json";
/// HTTP 连接超时。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// 单次 HTTP 请求总超时（登录要做 Argon2 校验，给足 15 秒）。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// 已登录的本地会话（`account.json`）。**不包含密码**。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAccount {
    /// 账号 API 基地址，例如 `http://api.sglink.jdouzi.net:9585`。
    pub api_base: String,
    /// Bearer token（64 位十六进制）。
    pub token: String,
    /// 用户数字 ID。
    pub user_id: i64,
    /// 注册邮箱（服务端规范化后的值）。
    pub email: String,
    /// 用户名。
    pub username: String,
    /// token 过期时间（Unix 秒；服务端下发）。
    #[serde(default)]
    pub expires_at: u64,
}

impl StoredAccount {
    /// 给 UI 显示的账号名（用户名，缺失则回退邮箱）。
    pub fn display_name(&self) -> &str {
        if self.username.trim().is_empty() {
            &self.email
        } else {
            &self.username
        }
    }

    /// 是否已过期（`expires_at == 0` 表示服务端未下发，视为未知 / 不过期）。
    pub fn is_expired(&self, now: u64) -> bool {
        self.expires_at != 0 && now >= self.expires_at
    }
}

/// 账号设备（`GET /api/devices` 的 `devices[]`，带服务端实时在线标记）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountDevice {
    /// 设备 ID（连接用）。
    pub device_id: String,
    /// 展示名（可能为空）。
    pub name: String,
    /// 平台标签（`macos` / `android` …）。
    pub platform: String,
    /// 应用版本（可能为空）。
    pub app_version: String,
    /// 服务端信令目录里的实时在线标记。
    pub online: bool,
    /// 最近一次上报（Unix 秒）。
    pub last_seen_at: u64,
}

/// 账号 API 的失败分类：UI 据此给出可操作的提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountError {
    /// 401：token 失效 / 账号或密码不正确。
    Unauthorized(String),
    /// 服务端返回的其他 HTTP 错误（4xx/5xx）。
    Api {
        /// HTTP 状态码。
        status: u16,
        /// 服务端错误码（如 `invalid_password`）。
        code: String,
        /// 服务端错误消息（可能为空）。
        message: String,
    },
    /// 网络层失败（DNS / 连接被拒 / 超时 / TLS）。
    Network(String),
    /// 响应不是预期 JSON。
    Protocol(String),
}

impl std::fmt::Display for AccountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unauthorized(message) => {
                if message.is_empty() {
                    write!(f, "登录已失效，请重新登录")
                } else {
                    write!(f, "{message}")
                }
            }
            Self::Api {
                status,
                code,
                message,
            } => {
                let detail = if message.is_empty() { code } else { message };
                write!(f, "账号服务器返回 {status}：{detail}")
            }
            Self::Network(message) => write!(f, "无法连接账号服务器：{message}"),
            Self::Protocol(message) => write!(f, "账号服务器响应异常：{message}"),
        }
    }
}

impl std::error::Error for AccountError {}

/// 由信令服务器地址派生账号 API 基地址（`http://host:port` / `https://host:port`）。
pub fn api_base_from_server(server_address: &str) -> String {
    let trimmed = server_address.trim().trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("wss://") {
        return format!("https://{rest}");
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        return format!("https://{rest}");
    }
    if let Some(rest) = trimmed.strip_prefix("ws://") {
        return format!("http://{rest}");
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        return format!("http://{rest}");
    }
    format!("http://{trimmed}")
}

/// `SGLINK_API_BASE` 覆盖值（非空时生效），否则由信令服务器地址派生。
pub fn effective_api_base(server_address: &str) -> String {
    std::env::var("SGLINK_API_BASE")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| api_base_from_server(server_address))
}

/// 账号会话文件路径：`<config_dir>/account.json`。
pub fn account_path(config_dir: impl AsRef<Path>) -> PathBuf {
    config_dir.as_ref().join(ACCOUNT_FILE)
}

/// 读取本地账号会话；文件不存在 / 损坏 → `None`（不 panic，不覆盖原文件）。
pub fn load_account(path: &Path) -> Option<StoredAccount> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            crate::log_warn!("[账号] 读取 {} 失败：{error}", path.display());
            return None;
        }
    };
    match serde_json::from_str::<StoredAccount>(&text) {
        Ok(account) if !account.token.trim().is_empty() => Some(account),
        Ok(_) => None,
        Err(error) => {
            crate::log_warn!("[账号] 解析 {} 失败：{error}（忽略该文件）", path.display());
            None
        }
    }
}

/// 原子保存账号会话（同目录临时文件 → 0600 → rename），不残留临时文件。
pub fn save_account(path: &Path, account: &StoredAccount) -> Result<(), String> {
    let mut text = serde_json::to_string_pretty(account)
        .map_err(|error| format!("序列化账号会话失败：{error}"))?;
    text.push('\n');
    if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|error| format!("创建配置目录失败：{error}"))?;
    }
    let file_name = path
        .file_name()
        .ok_or_else(|| "账号会话路径没有文件名".to_string())?;
    let temp = path.with_file_name(format!(
        ".{}.{}.tmp",
        file_name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&temp, path)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(format!("保存账号会话失败：{error}"));
    }
    Ok(())
}

/// 删除本地账号会话（文件不存在视为成功）。
pub fn clear_account(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("清除账号会话失败：{error}")),
    }
}

#[derive(Debug, Deserialize)]
struct UserJson {
    id: i64,
    #[serde(default)]
    email: String,
    #[serde(default)]
    username: String,
}

#[derive(Debug, Deserialize)]
struct SessionJson {
    #[serde(default)]
    ok: bool,
    token: String,
    #[serde(default)]
    expires_at: u64,
    user: UserJson,
}

#[derive(Debug, Deserialize)]
struct MeJson {
    #[serde(default)]
    #[allow(dead_code)]
    ok: bool,
    user: UserJson,
}

#[derive(Debug, Deserialize)]
struct DeviceJson {
    device_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    app_version: String,
    #[serde(default)]
    online: bool,
    #[serde(default)]
    last_seen_at: u64,
}

#[derive(Debug, Deserialize)]
struct DevicesJson {
    #[serde(default)]
    #[allow(dead_code)]
    ok: bool,
    #[serde(default)]
    devices: Vec<DeviceJson>,
}

#[derive(Debug, Deserialize)]
struct DeviceUpsertJson {
    #[serde(default)]
    ok: bool,
    device: DeviceJson,
}

#[derive(Debug, Deserialize)]
struct ErrorJson {
    #[serde(default)]
    error: String,
    #[serde(default)]
    message: String,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent("sglink-ui")
        .build()
}

fn api_url(api_base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        api_base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// 把 `ureq` 的错误映射成 [`AccountError`]（HTTP 错误体里的 `message` 优先）。
fn map_ureq_error(error: ureq::Error) -> AccountError {
    match error {
        ureq::Error::Status(status, response) => {
            let body = response.into_string().unwrap_or_default();
            let parsed: Option<ErrorJson> = serde_json::from_str(&body).ok();
            let (code, message) = parsed
                .map(|value| (value.error, value.message))
                .unwrap_or_else(|| (String::new(), body.trim().to_string()));
            if status == 401 {
                AccountError::Unauthorized(message)
            } else {
                AccountError::Api {
                    status,
                    code,
                    message,
                }
            }
        }
        ureq::Error::Transport(transport) => AccountError::Network(transport.to_string()),
    }
}

fn read_json<T: serde::de::DeserializeOwned>(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    token: Option<&str>,
    body: Option<&serde_json::Value>,
) -> Result<T, AccountError> {
    let mut request = agent.request(method, url);
    if let Some(token) = token {
        request = request.set("Authorization", &format!("Bearer {token}"));
    }
    let response = match body {
        Some(body) => {
            let encoded = serde_json::to_string(body)
                .map_err(|error| AccountError::Protocol(format!("请求序列化失败：{error}")))?;
            request
                .set("Content-Type", "application/json")
                .send_string(&encoded)
        }
        None => request.call(),
    };
    let response = response.map_err(map_ureq_error)?;
    let text = response
        .into_string()
        .map_err(|error| AccountError::Protocol(format!("读取响应失败：{error}")))?;
    serde_json::from_str(&text)
        .map_err(|error| AccountError::Protocol(format!("响应不是合法 JSON：{error}")))
}

fn session_from_json(api_base: &str, session: SessionJson) -> Result<StoredAccount, AccountError> {
    if !session.ok || session.token.trim().is_empty() {
        return Err(AccountError::Protocol(
            "服务器没有返回有效的登录令牌".to_string(),
        ));
    }
    Ok(StoredAccount {
        api_base: api_base.trim_end_matches('/').to_string(),
        token: session.token,
        user_id: session.user.id,
        email: session.user.email,
        username: session.user.username,
        expires_at: session.expires_at,
    })
}

fn user_from_json(user: UserJson) -> AccountUser {
    AccountUser {
        id: user.id,
        email: user.email,
        username: user.username,
    }
}

/// `/api/auth/me` 返回的账号公开信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountUser {
    /// 用户数字 ID。
    pub id: i64,
    /// 邮箱。
    pub email: String,
    /// 用户名。
    pub username: String,
}

impl AccountUser {
    /// UI 显示的账号名（用户名优先）。
    pub fn display_name(&self) -> &str {
        if self.username.trim().is_empty() {
            &self.email
        } else {
            &self.username
        }
    }
}

/// 登录：`email_or_username` 可以是邮箱或用户名。
pub fn login(
    api_base: &str,
    identifier: &str,
    password: &str,
) -> Result<StoredAccount, AccountError> {
    let agent = agent();
    let body = serde_json::json!({
        "email_or_username": identifier.trim(),
        "password": password,
    });
    let session: SessionJson = read_json(
        &agent,
        "POST",
        &api_url(api_base, "/api/auth/login"),
        None,
        Some(&body),
    )?;
    session_from_json(api_base, session)
}

/// 注册新账号（服务端要求密码至少 8 位）。成功即返回已登录会话。
pub fn register(
    api_base: &str,
    email: &str,
    username: &str,
    password: &str,
) -> Result<StoredAccount, AccountError> {
    let agent = agent();
    let body = serde_json::json!({
        "email": email.trim(),
        "username": username.trim(),
        "password": password,
    });
    let session: SessionJson = read_json(
        &agent,
        "POST",
        &api_url(api_base, "/api/auth/register"),
        None,
        Some(&body),
    )?;
    session_from_json(api_base, session)
}

/// 校验 token 并取当前用户（`GET /api/auth/me`）。
pub fn fetch_me(api_base: &str, token: &str) -> Result<AccountUser, AccountError> {
    let agent = agent();
    let me: MeJson = read_json(
        &agent,
        "GET",
        &api_url(api_base, "/api/auth/me"),
        Some(token),
        None,
    )?;
    Ok(user_from_json(me.user))
}

/// 退出登录（`POST /api/auth/logout`）。网络失败时调用方仍应清除本地 token。
pub fn logout(api_base: &str, token: &str) -> Result<(), AccountError> {
    let agent = agent();
    let response = agent
        .request("POST", &api_url(api_base, "/api/auth/logout"))
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(map_ureq_error)?;
    let text = response.into_string().unwrap_or_default();
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| AccountError::Protocol(format!("响应不是合法 JSON：{error}")))?;
    if value.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(AccountError::Protocol("服务器未确认退出登录".to_string()))
    }
}

/// 当前账号的设备列表（`GET /api/devices`）。
pub fn fetch_devices(api_base: &str, token: &str) -> Result<Vec<AccountDevice>, AccountError> {
    let agent = agent();
    let list: DevicesJson = read_json(
        &agent,
        "GET",
        &api_url(api_base, "/api/devices"),
        Some(token),
        None,
    )?;
    Ok(list
        .devices
        .into_iter()
        .map(|device| AccountDevice {
            device_id: device.device_id,
            name: device.name,
            platform: device.platform,
            app_version: device.app_version,
            online: device.online,
            last_seen_at: device.last_seen_at,
        })
        .collect())
}

/// 注册 / 更新本机设备（`POST /api/devices`）：服务端不会在信令注册时自动建行，
/// 登录后必须由客户端上报本机 ID，否则 `/api/devices` 列表里看不到这台电脑。
///
/// 同一 `device_id` 再次调用是 upsert（未提供的可选字段保留旧值，并刷新
/// `last_seen_at` / `updated_at`）。调用方建议在启动、登录成功后与每约 60 秒各调一次。
pub fn upsert_device(
    api_base: &str,
    token: &str,
    device_id: &str,
    name: &str,
    platform: &str,
    app_version: &str,
) -> Result<AccountDevice, AccountError> {
    let agent = agent();
    let body = serde_json::json!({
        "device_id": device_id.trim(),
        "name": name,
        "platform": platform,
        "app_version": app_version,
    });
    let response: DeviceUpsertJson = read_json(
        &agent,
        "POST",
        &api_url(api_base, "/api/devices"),
        Some(token),
        Some(&body),
    )?;
    if !response.ok {
        return Err(AccountError::Protocol("服务器未确认设备注册".to_string()));
    }
    Ok(AccountDevice {
        device_id: response.device.device_id,
        name: response.device.name,
        platform: response.device.platform,
        app_version: response.device.app_version,
        online: response.device.online,
        last_seen_at: response.device.last_seen_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "sglink-ui-account-{}-{tag}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// 一次性 HTTP mock，额外返回收到的原始请求（用于断言 Bearer / 请求体）。
    /// 读完整条 HTTP 请求（头 + Content-Length 指定的 body）。
    /// 不读完 body 就回响应并关连接会让客户端偶发 `Invalid argument (os error 22)`。
    fn read_full_request(stream: &mut std::net::TcpStream) -> Vec<u8> {
        let mut request = Vec::new();
        let mut buffer = [0u8; 4096];
        let mut header_end: Option<usize> = None;
        loop {
            match stream.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    request.extend_from_slice(&buffer[..count]);
                    if header_end.is_none() {
                        header_end = request
                            .windows(4)
                            .position(|window| window == b"\r\n\r\n")
                            .map(|position| position + 4);
                    }
                    if let Some(end) = header_end {
                        let headers = String::from_utf8_lossy(&request[..end]);
                        let content_length = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.trim()
                                    .eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if request.len() >= end + content_length {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        request
    }

    fn serve_once_with_request(
        status: u16,
        body: &'static str,
    ) -> (String, std::sync::Arc<std::sync::Mutex<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let request_slot = captured.clone();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let request = read_full_request(&mut stream);
                *request_slot.lock().expect("request lock") =
                    String::from_utf8_lossy(&request).to_string();
                let reason = if status == 200 { "OK" } else { "Error" };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://127.0.0.1:{port}"), captured)
    }

    /// 一次性 HTTP mock：收一个请求 → 回一条固定响应 → 关闭。
    fn serve_once(status: u16, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _request = read_full_request(&mut stream);
                let reason = match status {
                    200 => "OK",
                    201 => "Created",
                    401 => "Unauthorized",
                    _ => "Error",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    #[test]
    fn api_base_is_derived_from_the_signaling_server_address() {
        assert_eq!(
            api_base_from_server("api.sglink.jdouzi.net:9585"),
            "http://api.sglink.jdouzi.net:9585"
        );
        assert_eq!(
            api_base_from_server("ws://relay.example.com:9585"),
            "http://relay.example.com:9585"
        );
        assert_eq!(
            api_base_from_server("wss://relay.example.com:9585"),
            "https://relay.example.com:9585"
        );
        assert_eq!(
            api_base_from_server(" https://relay.example.com:9585/ "),
            "https://relay.example.com:9585"
        );
    }

    #[test]
    fn account_store_roundtrips_with_private_permissions_and_clears() {
        let dir = temp_dir("store");
        let path = account_path(&dir);
        assert!(load_account(&path).is_none(), "缺失文件 = 未登录");

        let account = StoredAccount {
            api_base: "http://127.0.0.1:9585".to_string(),
            token: "a".repeat(64),
            user_id: 7,
            email: "alice@example.com".to_string(),
            username: "alice".to_string(),
            expires_at: 1_800_000_000,
        };
        save_account(&path, &account).expect("save");
        assert_eq!(load_account(&path).as_ref(), Some(&account));
        let text = fs::read_to_string(&path).expect("read");
        assert!(!text.contains("password"), "会话文件不应含密码字段");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "token 文件权限应为 0600");
        }
        // 原子写不残留临时文件。
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .expect("dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");

        clear_account(&path).expect("clear");
        assert!(load_account(&path).is_none());
        clear_account(&path).expect("idempotent clear");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_account_file_is_ignored_not_fatal() {
        let dir = temp_dir("corrupt");
        let path = account_path(&dir);
        fs::write(&path, "{ not json").expect("write");
        assert!(load_account(&path).is_none());
        assert_eq!(fs::read_to_string(&path).expect("kept"), "{ not json");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn login_calls_the_server_and_parses_the_session() {
        let body = r#"{"ok":true,"token":"t0ken","token_type":"Bearer","expires_in_secs":3600,"expires_at":1900000000,"user":{"id":7,"email":"alice@example.com","username":"alice","created_at":1800000000}}"#;
        let base = serve_once(200, body);
        let account = login(&base, "alice", "correct horse").expect("login");
        assert_eq!(account.api_base, base);
        assert_eq!(account.token, "t0ken");
        assert_eq!(account.user_id, 7);
        assert_eq!(account.username, "alice");
        assert_eq!(account.email, "alice@example.com");
        assert_eq!(account.expires_at, 1_900_000_000);
        assert_eq!(account.display_name(), "alice");
        assert!(!account.is_expired(1_899_999_999));
        assert!(account.is_expired(1_900_000_000));
    }

    #[test]
    fn login_401_is_reported_as_unauthorized_with_the_server_message() {
        let base = serve_once(
            401,
            r#"{"ok":false,"error":"invalid_credentials","message":"invalid email/username or password"}"#,
        );
        let error = login(&base, "alice", "wrong").expect_err("must fail");
        assert!(matches!(error, AccountError::Unauthorized(_)), "{error:?}");
        assert!(
            error
                .to_string()
                .contains("invalid email/username or password")
        );
    }

    #[test]
    fn register_400_is_reported_with_status_and_message() {
        let base = serve_once(
            400,
            r#"{"ok":false,"error":"invalid_password","message":"password must be 8-128 bytes"}"#,
        );
        let error = register(&base, "a@b.c", "alice", "short").expect_err("must fail");
        match &error {
            AccountError::Api { status, code, .. } => {
                assert_eq!(*status, 400);
                assert_eq!(code, "invalid_password");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(error.to_string().contains("password must be 8-128 bytes"));
    }

    #[test]
    fn network_failure_is_reported_as_network_error() {
        // 绑定后立刻释放端口：连接应被拒绝（不依赖外网）。
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        let error =
            login(&format!("http://127.0.0.1:{port}"), "alice", "pw").expect_err("must fail");
        assert!(matches!(error, AccountError::Network(_)), "{error:?}");
    }

    #[test]
    fn me_and_devices_use_the_bearer_token_and_parse_real_fields() {
        let base = serve_once(
            200,
            r#"{"ok":true,"devices":[{"user_id":7,"device_id":"BD93603B6","name":"Alice 的 Mac","platform":"macos","app_version":"0.7.0","created_at":1,"updated_at":2,"last_seen_at":1800000000,"online":true},{"device_id":"621359144","name":"","platform":"","app_version":"","last_seen_at":0,"online":false}]}"#,
        );
        let devices = fetch_devices(&base, "token").expect("devices");
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].device_id, "BD93603B6");
        assert_eq!(devices[0].name, "Alice 的 Mac");
        assert_eq!(devices[0].platform, "macos");
        assert_eq!(devices[0].app_version, "0.7.0");
        assert!(devices[0].online);
        assert_eq!(devices[0].last_seen_at, 1_800_000_000);
        assert!(!devices[1].online);
        assert_eq!(devices[1].name, "");

        let base = serve_once(
            200,
            r#"{"ok":true,"user":{"id":7,"email":"alice@example.com","username":"alice","created_at":1}}"#,
        );
        let user = fetch_me(&base, "token").expect("me");
        assert_eq!(user.id, 7);
        assert_eq!(user.username, "alice");
        assert_eq!(user.display_name(), "alice");
    }

    #[test]
    fn upsert_device_registers_the_local_device_with_bearer_and_json_body() {
        let (base, request) = serve_once_with_request(
            200,
            r#"{"ok":true,"created":false,"device":{"user_id":7,"device_id":"BD93603B6","name":"weixueyang 的 Mac","platform":"macos","app_version":"0.1.0","created_at":1,"updated_at":2,"last_seen_at":1800000100,"online":true}}"#,
        );
        let device = upsert_device(
            &base,
            "secret-token",
            "BD93603B6",
            "weixueyang 的 Mac",
            "macos",
            "0.1.0",
        )
        .expect("upsert");
        assert_eq!(device.device_id, "BD93603B6");
        assert_eq!(device.name, "weixueyang 的 Mac");
        assert!(device.online);
        assert_eq!(device.last_seen_at, 1_800_000_100);

        let captured = request.lock().expect("request lock").clone();
        assert!(captured.starts_with("POST /api/devices "), "{captured}");
        assert!(
            captured
                .to_ascii_lowercase()
                .contains("authorization: bearer secret-token"),
            "{captured}"
        );
        assert!(
            captured.contains("\"device_id\":\"BD93603B6\""),
            "{captured}"
        );
        assert!(captured.contains("\"platform\":\"macos\""), "{captured}");
    }
}
