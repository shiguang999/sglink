// SPDX-License-Identifier: AGPL-3.0-or-later
//! Roles, bind addresses and timeouts for `sglink-server`.
//!
//! Settings come from three sources, in increasing order of precedence:
//! built-in defaults → environment variables → CLI flags. See `README.md` for
//! the full table.

use std::net::SocketAddr;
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
    /// Admin placeholder listener only (9588/TCP).
    Admin,
    /// Web client placeholder listener only (9589/TCP).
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

/// Resolved configuration for one `sglink-server` process.
///
/// The bind addresses are always present, even when [`Role`] does not start
/// that listener; `127.0.0.1:0` asks the OS for an ephemeral port (the actual
/// address is printed at startup and available through [`RunningServer`]).
///
/// [`RunningServer`]: crate::RunningServer
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Which listeners to start.
    pub role: Role,
    /// Signaling + relay listener address (default `0.0.0.0:9585`).
    pub bind_signal: SocketAddr,
    /// Admin placeholder listener address (default `0.0.0.0:9588`).
    pub bind_admin: SocketAddr,
    /// Web placeholder listener address (default `0.0.0.0:9589`).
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

impl ServerConfig {
    /// Resolve configuration from an argument iterator (without `argv[0]`) and
    /// an environment lookup function. CLI flags override environment
    /// variables, which override the built-in defaults.
    ///
    /// `--help` / `--version` are handled by the binary before this function is
    /// called; they are treated as unknown arguments here.
    pub fn from_sources<I, F>(args: I, env: F) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = String>,
        F: Fn(&str) -> Option<String>,
    {
        let mut config = Self::default();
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
                other => {
                    return Err(ConfigError(format!(
                        "unexpected argument {other:?}: expected --role, --bind-signal, --bind-admin, --bind-web, --relay-token-ttl-secs or --relay-pair-timeout-secs"
                    )));
                }
            }
            index += 1;
        }
        Ok(config)
    }

    /// Resolve configuration from the current process (`argv[1..]` and the
    /// `SGLINK_*` environment variables).
    pub fn from_process() -> Result<Self, ConfigError> {
        Self::from_sources(std::env::args().skip(1), |key| std::env::var(key).ok())
    }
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
