// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-server` 的角色、监听地址与超时设置。
//!
//! 配置有三个来源，优先级依次递增：
//! 内置默认值 → 环境变量 → CLI 参数。完整对照表见
//! `README.md`。
//!
//! [`ServerConfig`] 是原有的服务端接口（角色、监听地址与
//! 中继时序），为保证兼容性保持字段集合不变。v2
//! 配置（SQLite 路径、管理 token、TURN 密钥/URL/TTL 以及会话 TTL）
//! 放在独立的 [`ServerOptions`] 结构体中，使已有的结构体字面量
//! 仍能编译。`sglink-server` 的二进制通过
//! [`ServerOptions::from_sources`] 同时解析两者；嵌入方可使用
//! [`RunningServer::start_with`](crate::RunningServer::start_with)。

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use thiserror::Error;

/// `--bind-signal` / `SGLINK_BIND_SIGNAL` 的默认值（v7：9585/TCP）。
pub const DEFAULT_SIGNAL_BIND: &str = "0.0.0.0:9585";
/// `--bind-admin` / `SGLINK_BIND_ADMIN` 的默认值（v7：9588/TCP）。
pub const DEFAULT_ADMIN_BIND: &str = "0.0.0.0:9588";
/// `--bind-web` / `SGLINK_BIND_WEB` 的默认值（v7：9589/TCP）。
pub const DEFAULT_WEB_BIND: &str = "0.0.0.0:9589";
/// 中继 token 的默认有效期，从签发时开始计算。
pub const DEFAULT_RELAY_TOKEN_TTL: Duration = Duration::from_secs(30);
/// 第一个中继客户端等待第二个的默认时长，从第一个
/// 客户端连接时开始计算。
pub const DEFAULT_RELAY_PAIR_TIMEOUT: Duration = Duration::from_secs(15);
/// 默认 SQLite 数据库文件，相对于进程工作目录。
pub const DEFAULT_DB_PATH: &str = "sglink.db";
/// 默认 TURN 凭据有效期（秒，按 coturn REST 约定为 600）。
pub const DEFAULT_TURN_TTL_SECS: u64 = 600;
/// API 可接受的最大 TURN 凭据有效期（秒）。
pub const MAX_TURN_TTL_SECS: u64 = 3600;
/// 默认会话有效期：30 天。
pub const DEFAULT_SESSION_TTL_SECS: u64 = 30 * 24 * 60 * 60;
/// 默认管理台 Cookie 会话有效期：8 小时。
pub const DEFAULT_ADMIN_SESSION_TTL_SECS: u64 = 8 * 60 * 60;
/// 可接受的最长管理台 Cookie 会话有效期：168 小时（7 天）。
pub const MAX_ADMIN_SESSION_TTL_SECS: u64 = 168 * 60 * 60;
/// 未设置 `SGLINK_TURN_URLS` 时对外公布的默认 TURN URL。
pub const DEFAULT_TURN_URL: &str = "turn:9585?transport=udp";

/// 配置值无效或 CLI 参数未知。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct ConfigError(pub String);

/// 本进程启动哪些监听。
///
/// v7 中 `Relay` 不是独立角色（中继与信令共用 9585/TCP），
/// 因此 `--role relay` 作为 [`Role::Signal`] 的别名接受。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// 信令 + 中继（9585）、管理（9588）与 Web（9589）监听。
    All,
    /// 仅信令 + 中继监听（9585/TCP）。`relay` 是本角色的别名。
    Signal,
    /// 仅管理 API + 控制台监听（9588/TCP）。
    Admin,
    /// 仅 Web 客户端监听（9589/TCP）。
    Web,
}

impl Role {
    /// 解析 `all | signal | relay | admin | web`（大小写不敏感，忽略首尾空白）。
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "signal" | "relay" => Ok(Self::Signal),
            "admin" => Ok(Self::Admin),
            "web" => Ok(Self::Web),
            other => Err(ConfigError(format!(
                "invalid role {other:?}: expected all | signal | relay | admin | web"
            ))),
        }
    }

    /// 规范名称：`all`、`signal`、`admin` 或 `web`。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Signal => "signal",
            Self::Admin => "admin",
            Self::Web => "web",
        }
    }

    /// 本角色绑定的监听，按 `(signal, admin, web)` 返回。
    pub const fn listeners(self) -> (bool, bool, bool) {
        match self {
            Self::All => (true, true, true),
            Self::Signal => (true, false, false),
            Self::Admin => (false, true, false),
            Self::Web => (false, false, true),
        }
    }
}

/// 一个 `sglink-server` 进程解析后的 v1 配置。
///
/// 监听地址始终存在，即使 [`Role`] 不启动该监听；
/// `127.0.0.1:0` 会向操作系统申请临时端口（实际
/// 地址在启动时打印，并可通过 [`RunningServer`] 获取）。
///
/// v2 配置（SQLite 路径、管理 token、TURN 配置、会话 TTL）位于
/// [`ServerOptions`]；本结构体的字段有意保持不变，
/// 使以结构体字面量构造它的现有调用方继续编译。
///
/// [`RunningServer`]: crate::RunningServer
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// 要启动哪些监听。
    pub role: Role,
    /// 信令 + 中继监听地址（默认 `0.0.0.0:9585`）。
    pub bind_signal: SocketAddr,
    /// 管理监听地址（默认 `0.0.0.0:9588`）。
    pub bind_admin: SocketAddr,
    /// Web 客户端监听地址（默认 `0.0.0.0:9589`）。
    pub bind_web: SocketAddr,
    /// 中继 token 首次连接的有效时长（默认 30 秒）。
    pub relay_token_ttl: Duration,
    /// 第一个中继客户端等待第二个的时长（默认 15 秒）。
    pub relay_pair_timeout: Duration,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            role: Role::All,
            bind_signal: default_bind(DEFAULT_SIGNAL_BIND),
            bind_admin: default_bind(DEFAULT_ADMIN_BIND),
            bind_web: default_bind(DEFAULT_WEB_BIND),
            relay_token_ttl: DEFAULT_RELAY_TOKEN_TTL,
            relay_pair_timeout: DEFAULT_RELAY_PAIR_TIMEOUT,
        }
    }
}

/// 解析后的 v2 配置，为保持 API 兼容性而
/// 与 [`ServerConfig`] 分开存放。
#[derive(Clone, PartialEq, Eq)]
pub struct ServerOptions {
    /// SQLite 数据库文件（默认 `sglink.db`；`:memory:` 可用于
    /// 临时运行和测试）。启动时会创建父目录。
    pub db_path: PathBuf,
    /// 来自 `SGLINK_ADMIN_TOKEN` 的管理 API token。`None`（默认值）会
    /// 在 9588 监听上以 `503 admin_disabled` 禁用 `/api/admin/*`；HTML
    /// 控制台本身仍可用，因为它不携带数据。
    pub admin_token: Option<String>,
    /// 来自 `SGLINK_ADMIN_USERNAME` 的管理台登录用户名。只有同时设置了
    /// 本项与 [`Self::admin_password`] 时才启用密码登录；
    /// bearer token 对脚本仍独立可用。
    pub admin_username: Option<String>,
    /// 来自 `SGLINK_ADMIN_PASSWORD` 的管理台登录密码。只保存在
    /// 内存中（绝不写入 SQLite、由 API 返回或打印）；
    /// 不做 trim，因为空格可能有意义。
    pub admin_password: Option<String>,
    /// 管理台 Cookie 会话的有效期（默认 8 小时；
    /// `SGLINK_ADMIN_SESSION_TTL_SECS` 环境变量可接受 1 秒到
    /// 168 小时）。
    pub admin_session_ttl: Duration,
    /// 来自 `SGLINK_TURN_SECRET` 的共享 coturn REST 密钥。`None`
    /// （默认值）会让 `POST /api/turn-credentials` 返回 `503 turn_disabled`。
    pub turn_secret: Option<String>,
    /// `POST /api/turn-credentials` 返回的 TURN URL（默认
    /// `turn:9585?transport=udp`；`SGLINK_TURN_URLS` 为逗号分隔列表）。
    pub turn_urls: Vec<String>,
    /// 默认 TURN 凭据有效期（默认 600 秒；范围 1–3600 秒）。
    pub turn_ttl: Duration,
    /// 登录会话有效期（默认 30 天）。
    pub session_ttl: Duration,
    /// 兼容：旧 SDK 的 WS `/relay`（`?token=`）与 `POST /api/relay-token` 是否启用。
    /// 默认 `true`；客户端都迁到 mxpyrd 原生帧后可用 `--legacy-relay off` 关闭
    /// （届时 `/relay`、`/api/relay-token` 返回 410）。
    pub legacy_relay: bool,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            db_path: PathBuf::from(DEFAULT_DB_PATH),
            admin_token: None,
            admin_username: None,
            admin_password: None,
            admin_session_ttl: Duration::from_secs(DEFAULT_ADMIN_SESSION_TTL_SECS),
            turn_secret: None,
            turn_urls: vec![DEFAULT_TURN_URL.to_string()],
            turn_ttl: Duration::from_secs(DEFAULT_TURN_TTL_SECS),
            session_ttl: Duration::from_secs(DEFAULT_SESSION_TTL_SECS),
            legacy_relay: true,
        }
    }
}

/// 在 `Debug` 输出中隐去凭据：配置调试时会打印 `ServerOptions`，
/// 管理 token/密码与 TURN 密钥绝不能出现在
/// 其中。
impl fmt::Debug for ServerOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted = |value: &Option<String>| value.as_ref().map(|_| "<redacted>");
        formatter
            .debug_struct("ServerOptions")
            .field("db_path", &self.db_path)
            .field("admin_token", &redacted(&self.admin_token))
            .field("admin_username", &self.admin_username)
            .field("admin_password", &redacted(&self.admin_password))
            .field("admin_session_ttl", &self.admin_session_ttl)
            .field("turn_secret", &redacted(&self.turn_secret))
            .field("turn_urls", &self.turn_urls)
            .field("turn_ttl", &self.turn_ttl)
            .field("session_ttl", &self.session_ttl)
            .field("legacy_relay", &self.legacy_relay)
            .finish()
    }
}

impl ServerOptions {
    /// 从 CLI 参数迭代器（不含 `argv[0]`）与环境查找函数中同时解析
    /// v1 [`ServerConfig`] 与 v2 [`ServerOptions`]。
    /// CLI 参数覆盖环境变量，环境变量覆盖
    /// 内置默认值。`sglink-server` 二进制即使用此入口。
    pub fn from_sources<I, F>(args: I, env: F) -> Result<(ServerConfig, ServerOptions), ConfigError>
    where
        I: IntoIterator<Item = String>,
        F: Fn(&str) -> Option<String>,
    {
        parse_sources(args, env)
    }

    /// 从当前进程环境读取 v2 配置，供
    /// 库的便捷构造函数 [`RunningServer::start`] 使用。
    ///
    /// 未设置 `SGLINK_DB_PATH` 时，这里的数据库默认是 `:memory:`，
    /// （这样从测试或嵌入方调用 `start(config)` 不会把
    /// `sglink.db` 丢进工作目录）；随附的二进制与
    /// [`ServerOptions::from_sources`] 则默认使用 `sglink.db`。
    ///
    /// [`RunningServer::start`]: crate::RunningServer::start
    pub fn from_env() -> Result<Self, ConfigError> {
        let env = |key: &str| std::env::var(key).ok();
        let mut options = Self::default();
        if !apply_env_options(&mut options, &env)? {
            options.db_path = PathBuf::from(":memory:");
        }
        Ok(options)
    }
}

impl ServerConfig {
    /// 从参数迭代器（不含 `argv[0]`）与环境查找函数中解析 v1 配置。
    /// CLI 参数覆盖环境变量，环境变量覆盖
    /// 内置默认值。
    ///
    /// 这是兼容 v1 的入口：它也接受 v2 参数，但会
    /// 丢弃 v2 的值（要保留请用 [`ServerOptions::from_sources`]）。
    /// `--help` / `--version` 在调用此函数之前由二进制处理；
    /// 在这里它们会被当作未知参数。
    pub fn from_sources<I, F>(args: I, env: F) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = String>,
        F: Fn(&str) -> Option<String>,
    {
        parse_sources(args, env).map(|(config, _options)| config)
    }

    /// 从当前进程解析 v1 配置（`argv[1..]` 以及
    /// `SGLINK_*` 环境变量）。
    pub fn from_process() -> Result<Self, ConfigError> {
        Self::from_sources(std::env::args().skip(1), |key| std::env::var(key).ok())
    }
}

fn parse_sources<I, F>(args: I, env: F) -> Result<(ServerConfig, ServerOptions), ConfigError>
where
    I: IntoIterator<Item = String>,
    F: Fn(&str) -> Option<String>,
{
    let mut config = ServerConfig::default();
    let mut options = ServerOptions::default();
    let env_value = |key: &str| {
        env(key)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };

    if let Some(value) = env_value("SGLINK_ROLE") {
        config.role = Role::parse(&value)?;
    }
    if let Some(value) = env_value("SGLINK_BIND_SIGNAL") {
        config.bind_signal = parse_bind("SGLINK_BIND_SIGNAL", &value)?;
    }
    if let Some(value) = env_value("SGLINK_BIND_ADMIN") {
        config.bind_admin = parse_bind("SGLINK_BIND_ADMIN", &value)?;
    }
    if let Some(value) = env_value("SGLINK_BIND_WEB") {
        config.bind_web = parse_bind("SGLINK_BIND_WEB", &value)?;
    }
    if let Some(value) = env_value("SGLINK_RELAY_TOKEN_TTL_SECS") {
        config.relay_token_ttl = parse_secs("SGLINK_RELAY_TOKEN_TTL_SECS", &value)?;
    }
    if let Some(value) = env_value("SGLINK_RELAY_PAIR_TIMEOUT_SECS") {
        config.relay_pair_timeout = parse_secs("SGLINK_RELAY_PAIR_TIMEOUT_SECS", &value)?;
    }
    apply_env_options(&mut options, &env)?;

    let args: Vec<String> = args.into_iter().collect();
    let mut index = 0;
    while index < args.len() {
        let raw = &args[index];
        let (flag, inline) = match raw.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_string(), Some(value.to_string()))
            }
            _ => (raw.clone(), None),
        };
        match flag.as_str() {
            "--role" => {
                let value = flag_value(&flag, inline, &args, &mut index)?;
                config.role = Role::parse(&value)?;
            }
            "--bind-signal" => {
                let value = flag_value(&flag, inline, &args, &mut index)?;
                config.bind_signal = parse_bind(&flag, &value)?;
            }
            "--bind-admin" => {
                let value = flag_value(&flag, inline, &args, &mut index)?;
                config.bind_admin = parse_bind(&flag, &value)?;
            }
            "--bind-web" => {
                let value = flag_value(&flag, inline, &args, &mut index)?;
                config.bind_web = parse_bind(&flag, &value)?;
            }
            "--relay-token-ttl-secs" => {
                let value = flag_value(&flag, inline, &args, &mut index)?;
                config.relay_token_ttl = parse_secs(&flag, &value)?;
            }
            "--relay-pair-timeout-secs" => {
                let value = flag_value(&flag, inline, &args, &mut index)?;
                config.relay_pair_timeout = parse_secs(&flag, &value)?;
            }
            "--db" => {
                let value = flag_value(&flag, inline, &args, &mut index)?;
                options.db_path = parse_db_path(&flag, &value)?;
            }
            "--turn-urls" => {
                let value = flag_value(&flag, inline, &args, &mut index)?;
                options.turn_urls = parse_turn_urls(&flag, &value)?;
            }
            "--turn-ttl-secs" => {
                let value = flag_value(&flag, inline, &args, &mut index)?;
                options.turn_ttl = parse_turn_ttl(&flag, &value)?;
            }
            "--session-ttl-secs" => {
                let value = flag_value(&flag, inline, &args, &mut index)?;
                options.session_ttl = parse_secs(&flag, &value)?;
            }
            "--legacy-relay" => {
                let value = flag_value(&flag, inline, &args, &mut index)?;
                options.legacy_relay = parse_on_off(&flag, &value)?;
            }
            // 原生 mxpyrd 中继（裸 TCP）。值由 binary 自己解析（`off` 也合法，
            // 而 `SocketAddr` 解析不接受 `off`），这里只消费参数值、避免报未知参数。
            "--bind-relay-tcp" => {
                let _ = flag_value(&flag, inline, &args, &mut index)?;
            }
            other => {
                return Err(ConfigError(format!(
                    "unexpected argument {other:?}: expected --role, --bind-signal, --bind-admin, --bind-web, --bind-relay-tcp, --relay-token-ttl-secs, --relay-pair-timeout-secs, --db, --turn-urls, --turn-ttl-secs or --session-ttl-secs"
                )));
            }
        }
        index += 1;
    }
    Ok((config, options))
}

/// 把 v2 环境变量应用到 `options`；返回
/// `SGLINK_DB_PATH` 是否被显式配置。
fn apply_env_options<F>(options: &mut ServerOptions, env: &F) -> Result<bool, ConfigError>
where
    F: Fn(&str) -> Option<String>,
{
    let env_value = |key: &str| {
        env(key)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let mut db_configured = false;
    if let Some(value) = env_value("SGLINK_DB_PATH") {
        options.db_path = parse_db_path("SGLINK_DB_PATH", &value)?;
        db_configured = true;
    }
    if let Some(value) = env_value("SGLINK_ADMIN_TOKEN") {
        options.admin_token = Some(value);
    }
    if let Some(value) = env_value("SGLINK_ADMIN_USERNAME") {
        options.admin_username = Some(value);
    }
    // 密码不做 trim：首尾空格可能是有意为之。
    if let Some(value) = env("SGLINK_ADMIN_PASSWORD").filter(|value| !value.is_empty()) {
        options.admin_password = Some(value);
    }
    if let Some(value) = env_value("SGLINK_ADMIN_SESSION_TTL_SECS") {
        let ttl = parse_secs("SGLINK_ADMIN_SESSION_TTL_SECS", &value)?;
        if ttl.as_secs() > MAX_ADMIN_SESSION_TTL_SECS {
            return Err(ConfigError(format!(
                "invalid SGLINK_ADMIN_SESSION_TTL_SECS value {value:?}: must be at most {MAX_ADMIN_SESSION_TTL_SECS} seconds (168 hours)"
            )));
        }
        options.admin_session_ttl = ttl;
    }
    if let Some(value) = env_value("SGLINK_TURN_SECRET") {
        options.turn_secret = Some(value);
    }
    if let Some(value) = env_value("SGLINK_TURN_URLS") {
        options.turn_urls = parse_turn_urls("SGLINK_TURN_URLS", &value)?;
    }
    if let Some(value) = env_value("SGLINK_TURN_TTL_SECS") {
        options.turn_ttl = parse_turn_ttl("SGLINK_TURN_TTL_SECS", &value)?;
    }
    if let Some(value) = env_value("SGLINK_SESSION_TTL_SECS") {
        options.session_ttl = parse_secs("SGLINK_SESSION_TTL_SECS", &value)?;
    }
    if let Some(value) = env_value("SGLINK_LEGACY_RELAY") {
        options.legacy_relay = parse_on_off("SGLINK_LEGACY_RELAY", &value)?;
    }
    Ok(db_configured)
}

fn default_bind(value: &str) -> SocketAddr {
    value
        .parse()
        .expect("built-in bind address must be a valid IP:port")
}

fn flag_value(
    flag: &str,
    inline: Option<String>,
    args: &[String],
    index: &mut usize,
) -> Result<String, ConfigError> {
    match inline {
        Some(value) => Ok(value),
        None => {
            *index += 1;
            args.get(*index)
                .cloned()
                .ok_or_else(|| ConfigError(format!("missing value for {flag}")))
        }
    }
}

fn parse_bind(key: &str, value: &str) -> Result<SocketAddr, ConfigError> {
    value.trim().parse::<SocketAddr>().map_err(|_| {
        ConfigError(format!(
            "invalid {key} value {value:?}: expected an IP:port such as 0.0.0.0:9585 or 127.0.0.1:0"
        ))
    })
}

fn parse_secs(key: &str, value: &str) -> Result<Duration, ConfigError> {
    let seconds: u64 = value.trim().parse().map_err(|_| {
        ConfigError(format!(
            "invalid {key} value {value:?}: expected a positive integer number of seconds"
        ))
    })?;
    if seconds == 0 {
        return Err(ConfigError(format!(
            "invalid {key} value {value:?}: must be at least 1 second"
        )));
    }
    Ok(Duration::from_secs(seconds))
}

fn parse_on_off(key: &str, value: &str) -> Result<bool, ConfigError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => Ok(true),
        "off" | "false" | "0" | "no" => Ok(false),
        other => Err(ConfigError(format!(
            "invalid {key} value {other:?}: expected on or off"
        ))),
    }
}

fn parse_db_path(key: &str, value: &str) -> Result<PathBuf, ConfigError> {
    if value.trim().is_empty() {
        return Err(ConfigError(format!(
            "invalid {key} value {value:?}: path must not be empty"
        )));
    }
    Ok(PathBuf::from(value))
}

fn parse_turn_urls(key: &str, value: &str) -> Result<Vec<String>, ConfigError> {
    let urls: Vec<String> = value
        .split(',')
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_string)
        .collect();
    if urls.is_empty() {
        return Err(ConfigError(format!(
            "invalid {key} value {value:?}: at least one TURN URL is required"
        )));
    }
    for url in &urls {
        // crossdesk 的 ICE 配置允许 `stun:` 与 `turn:` 混排；只放行 turn/turns 会让
        // `SGLINK_TURN_URLS=stun:…,turn:…` 启动报错。
        if !(url.starts_with("turn:") || url.starts_with("turns:") || url.starts_with("stun:")) {
            return Err(ConfigError(format!(
                "invalid {key} value {value:?}: URL {url:?} must start with `stun:`, `turn:` or `turns:`"
            )));
        }
        if url.len() > 512 {
            return Err(ConfigError(format!(
                "invalid {key} value {value:?}: URL {url:?} must be at most 512 bytes"
            )));
        }
    }
    Ok(urls)
}

fn parse_turn_ttl(key: &str, value: &str) -> Result<Duration, ConfigError> {
    let seconds = parse_secs(key, value)?;
    if seconds.as_secs() > MAX_TURN_TTL_SECS {
        return Err(ConfigError(format!(
            "invalid {key} value {value:?}: must be at most {MAX_TURN_TTL_SECS} seconds"
        )));
    }
    Ok(seconds)
}
