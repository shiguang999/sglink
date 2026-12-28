// SPDX-License-Identifier: AGPL-3.0-or-later
//! Roles, bind addresses and timeouts for `sglink-server`.
//!
//! Settings come from three sources, in increasing order of precedence:
//! built-in defaults → environment variables → CLI flags. See `README.md` for
//! the full table.
//!
//! [`ServerConfig`] is the original server surface (roles, bind addresses and
//! relay timings) and keeps its exact field set for compatibility. The v2
//! settings (SQLite path, admin token, TURN secret/URLs/TTL and session TTL)
//! live in the separate [`ServerOptions`] struct so existing struct literals
//! keep compiling. `sglink-server`'s binary resolves both with
//! [`ServerOptions::from_sources`]; embedders can use
//! [`RunningServer::start_with`](crate::RunningServer::start_with).

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use thiserror::Error;

/// Default `--bind-signal` / `SGLINK_BIND_SIGNAL` value (v7: 9585/TCP).
pub const DEFAULT_SIGNAL_BIND: &str = "0.0.0.0:9585";
/// Default `--bind-admin` / `SGLINK_BIND_ADMIN` value (v7: 9588/TCP).
pub const DEFAULT_ADMIN_BIND: &str = "0.0.0.0:9588";
/// Default `--bind-web` / `SGLINK_BIND_WEB` value (v7: 9589/TCP).
pub const DEFAULT_WEB_BIND: &str = "0.0.0.0:9589";
/// Default lifetime of a relay token, counted from issuance.
pub const DEFAULT_RELAY_TOKEN_TTL: Duration = Duration::from_secs(30);
/// Default time the first relay client waits for the second, counted from the
/// first client connecting.
pub const DEFAULT_RELAY_PAIR_TIMEOUT: Duration = Duration::from_secs(15);
/// Default SQLite database file, relative to the process working directory.
pub const DEFAULT_DB_PATH: &str = "sglink.db";
/// Default TURN credential lifetime, in seconds (coturn REST convention: 600).
pub const DEFAULT_TURN_TTL_SECS: u64 = 600;
/// Largest TURN credential lifetime accepted by the API, in seconds.
pub const MAX_TURN_TTL_SECS: u64 = 3600;
/// Default session lifetime: 30 days.
pub const DEFAULT_SESSION_TTL_SECS: u64 = 30 * 24 * 60 * 60;
/// Default admin console cookie-session lifetime: 8 hours.
pub const DEFAULT_ADMIN_SESSION_TTL_SECS: u64 = 8 * 60 * 60;
/// Longest accepted admin console cookie-session lifetime: 168 hours (7 days).
pub const MAX_ADMIN_SESSION_TTL_SECS: u64 = 168 * 60 * 60;
/// Default TURN URL advertised when `SGLINK_TURN_URLS` is not set.
pub const DEFAULT_TURN_URL: &str = "turn:9585?transport=udp";

/// Invalid configuration value or unknown CLI argument.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct ConfigError(pub String);

/// Which listeners this process starts.
///
/// `Relay` is not a separate role in v7 (the relay shares 9585/TCP with
/// signaling), so `--role relay` is accepted as an alias of [`Role::Signal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Signal + relay (9585), admin (9588) and web (9589) listeners.
    All,
    /// Signal + relay listener only (9585/TCP). `relay` is an alias of this role.
    Signal,
    /// Admin API + console listener only (9588/TCP).
    Admin,
    /// Web client listener only (9589/TCP).
    Web,
}

impl Role {
    /// Parse `all | signal | relay | admin | web` (case-insensitive, trimmed).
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

    /// Canonical name: `all`, `signal`, `admin` or `web`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Signal => "signal",
            Self::Admin => "admin",
            Self::Web => "web",
        }
    }

    /// Which listeners this role binds, as `(signal, admin, web)`.
    pub const fn listeners(self) -> (bool, bool, bool) {
        match self {
            Self::All => (true, true, true),
            Self::Signal => (true, false, false),
            Self::Admin => (false, true, false),
            Self::Web => (false, false, true),
        }
    }
}

/// Resolved v1 configuration for one `sglink-server` process.
///
/// The bind addresses are always present, even when [`Role`] does not start
/// that listener; `127.0.0.1:0` asks the OS for an ephemeral port (the actual
/// address is printed at startup and available through [`RunningServer`]).
///
/// v2 settings (SQLite path, admin token, TURN configuration, session TTL) are
/// in [`ServerOptions`]; this struct's fields intentionally stay unchanged so
/// existing callers that build it with a struct literal keep compiling.
///
/// [`RunningServer`]: crate::RunningServer
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Which listeners to start.
    pub role: Role,
    /// Signaling + relay listener address (default `0.0.0.0:9585`).
    pub bind_signal: SocketAddr,
    /// Admin listener address (default `0.0.0.0:9588`).
    pub bind_admin: SocketAddr,
    /// Web client listener address (default `0.0.0.0:9589`).
    pub bind_web: SocketAddr,
    /// How long a relay token stays valid for its first connect (default 30s).
    pub relay_token_ttl: Duration,
    /// How long the first relay client waits for the second (default 15s).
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

/// Resolved v2 settings, kept separate from [`ServerConfig`] for API
/// compatibility.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerOptions {
    /// SQLite database file (default `sglink.db`; `:memory:` is accepted for
    /// ephemeral runs and tests). Parent directories are created on startup.
    pub db_path: PathBuf,
    /// Admin API token from `SGLINK_ADMIN_TOKEN`. `None` (the default) disables
    /// `/api/admin/*` on the 9588 listener with `503 admin_disabled`; the HTML
    /// console itself stays available because it carries no data.
    pub admin_token: Option<String>,
    /// Admin console login username from `SGLINK_ADMIN_USERNAME`. Password
    /// login is enabled only when both this and [`Self::admin_password`] are
    /// set; the bearer token keeps working independently for scripts.
    pub admin_username: Option<String>,
    /// Admin console login password from `SGLINK_ADMIN_PASSWORD`. Kept in
    /// memory only (never written to SQLite, returned by an API or printed);
    /// the value is not trimmed because spaces may be significant.
    pub admin_password: Option<String>,
    /// Lifetime of an admin console cookie session (default 8 hours; the
    /// `SGLINK_ADMIN_SESSION_TTL_SECS` environment variable accepts 1 second to
    /// 168 hours).
    pub admin_session_ttl: Duration,
    /// Shared coturn REST secret from `SGLINK_TURN_SECRET`. `None` (the
    /// default) makes `POST /api/turn-credentials` answer `503 turn_disabled`.
    pub turn_secret: Option<String>,
    /// TURN URLs returned by `POST /api/turn-credentials` (default
    /// `turn:9585?transport=udp`; `SGLINK_TURN_URLS` is a comma-separated list).
    pub turn_urls: Vec<String>,
    /// Default TURN credential lifetime (default 600s; 1–3600s).
    pub turn_ttl: Duration,
    /// Login session lifetime (default 30 days).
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

/// Redact credentials from `Debug` output: `ServerOptions` is logged in
/// configuration debugging, and the admin token/password and TURN secret must
/// never show up there.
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
    /// Resolve both the v1 [`ServerConfig`] and the v2 [`ServerOptions`] from a
    /// CLI argument iterator (without `argv[0]`) and an environment lookup
    /// function. CLI flags override environment variables, which override the
    /// built-in defaults. This is what the `sglink-server` binary uses.
    pub fn from_sources<I, F>(args: I, env: F) -> Result<(ServerConfig, ServerOptions), ConfigError>
    where
        I: IntoIterator<Item = String>,
        F: Fn(&str) -> Option<String>,
    {
        parse_sources(args, env)
    }

    /// Read v2 settings from the current process environment for the
    /// library convenience constructor [`RunningServer::start`].
    ///
    /// When `SGLINK_DB_PATH` is not set, the database defaults to `:memory:`
    /// here (so calling `start(config)` from tests or embedders does not drop
    /// `sglink.db` into the working directory); the shipped binary and
    /// [`ServerOptions::from_sources`] default to `sglink.db` instead.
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
    /// Resolve v1 configuration from an argument iterator (without `argv[0]`)
    /// and an environment lookup function. CLI flags override environment
    /// variables, which override the built-in defaults.
    ///
    /// This is the v1-compatible entry point: it accepts the v2 flags too, but
    /// discards the v2 values (use [`ServerOptions::from_sources`] to keep
    /// them). `--help` / `--version` are handled by the binary before this
    /// function is called; they are treated as unknown arguments here.
    pub fn from_sources<I, F>(args: I, env: F) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = String>,
        F: Fn(&str) -> Option<String>,
    {
        parse_sources(args, env).map(|(config, _options)| config)
    }

    /// Resolve v1 configuration from the current process (`argv[1..]` and the
    /// `SGLINK_*` environment variables).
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

/// Apply the v2 environment variables to `options`; returns whether
/// `SGLINK_DB_PATH` was explicitly configured.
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
    // Passwords are not trimmed: leading/trailing spaces can be intentional.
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
