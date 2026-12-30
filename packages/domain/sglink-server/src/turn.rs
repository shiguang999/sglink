// SPDX-License-Identifier: AGPL-3.0-or-later
//! TURN REST 风格的临时凭据（`POST /api/turn-credentials`）。
//!
//! coturn 的 `use-auth-secret` / `static-auth-secret` 模式接受形如
//! `<expiry-unix>:<name>` 的用户名，密码为
//! `base64(HMAC-SHA1(secret, username))`。该端点是刻意公开的
//! （客户端可能尚未登录，而 TURN URL 只是最后的
//! 兜底手段），但会按对端 IP 限速，并且在未配置
//! `SGLINK_TURN_SECRET` 之前拒绝签发任何凭据。
//!
//! ICE 服务器侧（`SGLINK_TURN_URLS` → `ice_servers`）与 crossdesk 的
//! `ice_server_config_issuer.cpp` 保持一致：逐个 URL 校验 `stun:`/`turn:`，
//! 拒绝 `turns:`，URL 省略端口时默认使用 3478，
//! 对归一化后的 URL 去重，并设有 8 个 STUN / 8 个 TURN / 32 个 URL 的上限。
//! 与 crossdesk 的差异记录在
//! `docs/ai/调研-coturn-crossdesk对齐.md`.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::json;
use sha1::Sha1;

use crate::api;
use crate::config::{MAX_TURN_TTL_SECS, ServerOptions};
use crate::state::AppState;
use crate::unix_secs;

/// 默认限速额度：每个对端 IP 在 [`TURN_RATE_WINDOW`] 内最多发起这么多次
/// 凭据请求。
pub(crate) const TURN_RATE_LIMIT: usize = 30;
/// 执行 [`TURN_RATE_LIMIT`] 限速的时间窗口。
pub(crate) const TURN_RATE_WINDOW: Duration = Duration::from_secs(60);
/// 可接受的 `name` 最大长度（用户名中 `<expiry>:` 之后的部分）。
const MAX_TURN_NAME_LEN: usize = 64;

/// 省略端口的 `stun:` / `turn:` URL 使用的默认端口。crossdesk 的
/// `IceServerConfigIssuer` 使用 3478，即 STUN/TURN 默认端口。
pub const DEFAULT_ICE_PORT: u16 = 3478;
/// 可接受的 ICE URL 最大长度（字节，crossdesk：512）。
pub const MAX_ICE_URL_LEN: usize = 512;
/// 单个 ICE 列表可接受的 URL 数量上限（crossdesk：每个 issuer 32 个）。
pub const MAX_ICE_URLS: usize = 32;
/// 单个 ICE 列表可接受的 STUN 端点数量上限（crossdesk：8 个）。
pub const MAX_STUN_ENDPOINTS: usize = 8;
/// 单个 ICE 列表可接受的 TURN 端点数量上限（crossdesk：8 个）。
pub const MAX_TURN_ENDPOINTS: usize = 8;

const INVALID_ICE_URL: &str =
    "invalid ICE URL: use `stun:<host>[:<port>]` or `turn:<host>[:<port>][?transport=udp|tcp]`";
const INVALID_ICE_HOST: &str = "invalid or oversized ICE server address";
const INVALID_ICE_PORT: &str = "invalid ICE server port: expected 1–65535";

/// 单个 ICE URL 的 scheme。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IceScheme {
    /// `stun:` —— 仅 STUN（无凭据）。
    Stun,
    /// `turn:` —— TURN 中继（需凭据）。
    Turn,
}

/// 由 `turn:` URL 上的 `?transport=` 选择的传输方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IceTransport {
    /// `?transport=udp`（coturn 默认值）。
    Udp,
    /// `?transport=tcp` —— 基于 TCP 的 TURN；coturn 仍支持，不像
    /// `turns:`（TLS）那样被 crossdesk 拒绝，SgLink 同样拒绝。
    Tcp,
}

impl IceTransport {
    fn as_str(self) -> &'static str {
        match self {
            Self::Udp => "udp",
            Self::Tcp => "tcp",
        }
    }
}

impl IceScheme {
    fn as_str(self) -> &'static str {
        match self {
            Self::Stun => "stun",
            Self::Turn => "turn",
        }
    }
}

/// 一条已校验的 ICE URL。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceUrl {
    /// `stun:` 或 `turn:`。
    pub scheme: IceScheme,
    /// 小写化且去掉 IPv6 方括号的主机名。历史上 SgLink 的「只写端口」简写
    /// （`turn:9585`）为 `None`，此时由客户端补上
    /// 信令主机（见 `sglink-flow` 的 `turn_url_has_host`）。
    pub host: Option<String>,
    /// 端口；URL 省略时为 [`DEFAULT_ICE_PORT`]。
    pub port: u16,
    /// `?transport=` 的值，仅在 `turn:` 时设置。
    pub transport: Option<IceTransport>,
}

impl IceUrl {
    /// 生效的 `?transport=` 值：TURN 默认为 UDP（coturn 的默认值，
    /// 也是 crossdesk 归一化后的结果）；STUN 永远没有该值。
    fn effective_transport(&self) -> Option<IceTransport> {
        match self.scheme {
            IceScheme::Turn => Some(self.transport.unwrap_or(IceTransport::Udp)),
            IceScheme::Stun => None,
        }
    }

    /// 用于去重的归一化形式（主机名小写、显式端口、显式 TURN 传输方式），
    /// 对应 crossdesk 的 `canonical` 键。
    pub fn canonical(&self) -> String {
        let host = self
            .host
            .as_deref()
            .map(render_ice_host)
            .unwrap_or_default();
        match self.effective_transport() {
            Some(transport) => format!(
                "{}:{host}:{}?transport={}",
                self.scheme.as_str(),
                self.port,
                transport.as_str()
            ),
            None => format!("{}:{host}:{}", self.scheme.as_str(), self.port),
        }
    }

    /// 向客户端公布的 URL：保留原始形态，但补上显式端口，
    /// 并为 TURN 补上显式传输方式。
    pub fn to_url(&self) -> String {
        match (
            self.host.as_deref().map(render_ice_host),
            self.effective_transport(),
        ) {
            (Some(host), Some(transport)) => format!(
                "{}:{host}:{}?transport={}",
                self.scheme.as_str(),
                self.port,
                transport.as_str()
            ),
            (Some(host), None) => format!("{}:{host}:{}", self.scheme.as_str(), self.port),
            // 只写端口的简写：scheme 与端口之间没有主机名。
            (None, Some(transport)) => format!(
                "{}:{}?transport={}",
                self.scheme.as_str(),
                self.port,
                transport.as_str()
            ),
            (None, None) => format!("{}:{}", self.scheme.as_str(), self.port),
        }
    }
}

/// 解析并校验一条 `stun:` / `turn:` ICE URL。
///
/// 语法与 crossdesk 一致：
/// `^(stun|turn):(\[<ipv6>\]|<host>)(:<port>)?(\?transport=(udp|tcp))?$`,
/// 并加入 SgLink 扩展：纯数字的 authority（`turn:9585`）是历史上
/// 「只写端口，主机取自信令端点」的写法。
pub fn parse_ice_url(url: &str) -> Result<IceUrl, &'static str> {
    if url.len() > MAX_ICE_URL_LEN {
        return Err(INVALID_ICE_URL);
    }
    if url.starts_with("turns:") {
        return Err(
            "`turns:` (TURN over TLS) is not supported; use `turn:` (optionally `?transport=tcp`)",
        );
    }
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("turn:") {
        (IceScheme::Turn, rest)
    } else if let Some(rest) = url.strip_prefix("stun:") {
        (IceScheme::Stun, rest)
    } else {
        return Err(INVALID_ICE_URL);
    };
    let (authority, query) = match rest.split_once('?') {
        Some((authority, query)) => (authority, query),
        None => (rest, ""),
    };
    let transport = match query {
        "" => None,
        "transport=udp" => Some(IceTransport::Udp),
        "transport=tcp" => Some(IceTransport::Tcp),
        _ => return Err(INVALID_ICE_URL),
    };
    if transport.is_some() && scheme == IceScheme::Stun {
        return Err("`?transport=` is only valid on `turn:` URLs, not `stun:`");
    }
    let (host, port) = parse_ice_authority(authority)?;
    if let Some(host) = &host
        && (host.is_empty() || host.len() + 1 + port.to_string().len() > 255)
    {
        return Err(INVALID_ICE_HOST);
    }
    Ok(IceUrl {
        scheme,
        host,
        port,
        transport,
    })
}

/// 把 `authority` 拆成 `(host, port)`，并应用 [`DEFAULT_ICE_PORT`] 与
/// 只写端口的简写规则。
fn parse_ice_authority(authority: &str) -> Result<(Option<String>, u16), &'static str> {
    if authority.is_empty() {
        return Err(INVALID_ICE_HOST);
    }
    if let Some(inner) = authority.strip_prefix('[') {
        let Some(end) = inner.find(']') else {
            return Err(INVALID_ICE_HOST);
        };
        let address = &inner[..end];
        if !address.contains(':') || !is_valid_ice_host(address, true) {
            return Err(INVALID_ICE_HOST);
        }
        let tail = &inner[end + 1..];
        let port = match tail {
            "" => DEFAULT_ICE_PORT,
            _ => match tail.strip_prefix(':') {
                Some(text) => parse_ice_port(text)?,
                None => return Err(INVALID_ICE_HOST),
            },
        };
        return Ok((Some(normalize_ice_host(address)), port));
    }
    match authority.split_once(':') {
        Some((host, port)) => {
            if host.is_empty() || !is_valid_ice_host(host, false) {
                return Err(INVALID_ICE_HOST);
            }
            Ok((Some(normalize_ice_host(host)), parse_ice_port(port)?))
        }
        None if authority.chars().all(|c| c.is_ascii_digit()) => {
            // 只写端口的简写：`turn:9585` / `stun:9585`。
            Ok((None, parse_ice_port(authority)?))
        }
        None if is_valid_ice_host(authority, false) => {
            Ok((Some(normalize_ice_host(authority)), DEFAULT_ICE_PORT))
        }
        None => Err(INVALID_ICE_HOST),
    }
}

fn parse_ice_port(text: &str) -> Result<u16, &'static str> {
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        return Err(INVALID_ICE_PORT);
    }
    match text.parse::<u16>() {
        Ok(port) if port != 0 => Ok(port),
        _ => Err(INVALID_ICE_PORT),
    }
}

/// `host` 允许的字符：DNS 名 / IPv4 使用 crossdesk 的 `[A-Za-z0-9._-]+`，
/// IPv6 方括号内额外允许 `:` 与 `%`（zone id）。
fn is_valid_ice_host(host: &str, ipv6: bool) -> bool {
    host.chars().all(|character| {
        character.is_ascii_alphanumeric()
            || matches!(character, '.' | '-' | '_')
            || (ipv6 && matches!(character, ':' | '%'))
    })
}

/// 将 `host` 的 DNS 部分转为小写，IPv6 zone id（`%eth0`）保持原样。
fn normalize_ice_host(host: &str) -> String {
    match host.find('%') {
        Some(zone) => {
            let (name, zone) = host.split_at(zone);
            format!("{}{zone}", name.to_ascii_lowercase())
        }
        None => host.to_ascii_lowercase(),
    }
}

/// 渲染 ICE URL 中的主机名，补回解析器去掉的 IPv6 方括号。
fn render_ice_host(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// 校验完整的已配置 ICE 列表，返回解析后的端点或
/// 首个错误。这是 [`IceServerConfig::from_urls`] 的严格版本
/// （后者只记录日志并跳过而不是报错，避免一条错误的 `SGLINK_TURN_URLS` 条目
/// 导致信令监听无法启动）。
///
/// 作为面向嵌入方、`scripts/` 检查和测试的严格入口保留；
/// 二进制自身则刻意使用宽容版本。
#[allow(dead_code)]
pub fn validate_ice_urls(urls: &[String]) -> Result<Vec<IceUrl>, String> {
    if urls.len() > MAX_ICE_URLS {
        return Err(format!("at most {MAX_ICE_URLS} ICE URLs are supported"));
    }
    let mut endpoints = Vec::with_capacity(urls.len());
    let (mut stun_count, mut turn_count) = (0usize, 0usize);
    for url in urls {
        let parsed = parse_ice_url(url).map_err(|error| format!("{error} (in {url:?})"))?;
        match parsed.scheme {
            IceScheme::Stun => stun_count += 1,
            IceScheme::Turn => turn_count += 1,
        }
        endpoints.push(parsed);
    }
    if stun_count > MAX_STUN_ENDPOINTS || turn_count > MAX_TURN_ENDPOINTS {
        return Err(format!(
            "at most {MAX_STUN_ENDPOINTS} STUN and {MAX_TURN_ENDPOINTS} TURN endpoints are supported"
        ));
    }
    Ok(endpoints)
}

/// 已校验、已去重的 ICE 端点列表（与 crossdesk 对齐）。
///
/// 与 crossdesk（构造时直接抛错）不同，[`Self::from_urls`] 让服务继续运行：
/// 被拒绝的 URL 会记录到 [`Self::warnings`]，不会出现在对外公布的
/// `ice_servers` 中，而响应里旧的 `urls` 字段
/// 仍原样透传。
#[derive(Debug, Clone, Default)]
pub struct IceServerConfig {
    endpoints: Vec<IceUrl>,
    warnings: Vec<String>,
}

impl IceServerConfig {
    /// 校验、归一化并去重 `urls`。
    pub fn from_urls<'a>(urls: impl IntoIterator<Item = &'a str>) -> Self {
        let mut config = Self::default();
        let mut seen: Vec<String> = Vec::new();
        let (mut stun_count, mut turn_count) = (0usize, 0usize);
        let mut total = 0usize;
        for url in urls {
            total += 1;
            if total > MAX_ICE_URLS {
                config.warnings.push(format!(
                    "ICE URL list exceeds {MAX_ICE_URLS} entries; the rest are ignored"
                ));
                break;
            }
            let parsed = match parse_ice_url(url) {
                Ok(parsed) => parsed,
                Err(error) => {
                    config
                        .warnings
                        .push(format!("ignored ICE URL {url:?}: {error}"));
                    continue;
                }
            };
            if parsed.host.is_none() {
                // `turn:9585` 是 SgLink 的只写端口简写：浏览器需要主机名，
                // SgLink 客户端会从信令端点补上它。该写法只保留在旧的
                // `urls` 透传字段中。
                config.warnings.push(format!(
                    "ICE URL {url:?} has no host; SgLink clients resolve it from the signaling host, so it is not advertised in `ice_servers`"
                ));
                continue;
            }
            let canonical = parsed.canonical();
            if seen.contains(&canonical) {
                continue;
            }
            match parsed.scheme {
                IceScheme::Stun if stun_count >= MAX_STUN_ENDPOINTS => {
                    config.warnings.push(format!(
                        "ignored ICE URL {url:?}: at most {MAX_STUN_ENDPOINTS} STUN endpoints are supported"
                    ));
                    continue;
                }
                IceScheme::Turn if turn_count >= MAX_TURN_ENDPOINTS => {
                    config.warnings.push(format!(
                        "ignored ICE URL {url:?}: at most {MAX_TURN_ENDPOINTS} TURN endpoints are supported"
                    ));
                    continue;
                }
                IceScheme::Stun => stun_count += 1,
                IceScheme::Turn => turn_count += 1,
            }
            seen.push(canonical);
            config.endpoints.push(parsed);
        }
        config
    }

    /// 按配置顺序排列的已解析端点（供检查/测试用；HTTP
    /// 路径使用 [`Self::groups`] 与 [`Self::first_turn_host`]）。
    #[allow(dead_code)]
    pub fn endpoints(&self) -> &[IceUrl] {
        &self.endpoints
    }

    /// 被拒绝或忽略的 URL 及其原因。
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// 第一个带显式主机的 TURN 端点（如有）—— 用于生成
    /// 与 crossdesk 兼容的扁平 `turn` 对象。
    pub fn first_turn_host(&self) -> Option<(&str, u16)> {
        self.endpoints
            .iter()
            .find(|endpoint| endpoint.scheme == IceScheme::Turn && endpoint.host.is_some())
            .and_then(|endpoint| endpoint.host.as_deref().map(|host| (host, endpoint.port)))
    }

    /// `RTCIceServer` 形式的分组：无凭据的 STUN 端点共用
    /// 第一组；带凭据的 TURN 端点共用第二组。SgLink 只有
    /// 一个共享密钥，因此一份凭据覆盖所有 TURN URL
    /// （crossdesk 则为每个配置项各生成一组）。无主机的
    /// `turn:<port>` 简写永远不会进入此列表（见 [`Self::from_urls`]）。
    pub fn groups(&self, username: &str, credential: &str, expires_at: u64) -> Vec<IceServerGroup> {
        let mut stun = Vec::new();
        let mut turn = Vec::new();
        for endpoint in &self.endpoints {
            match endpoint.scheme {
                IceScheme::Turn => turn.push(endpoint.to_url()),
                IceScheme::Stun => stun.push(endpoint.to_url()),
            }
        }
        let mut groups = Vec::new();
        if !stun.is_empty() {
            groups.push(IceServerGroup {
                urls: stun,
                username: None,
                credential: None,
                expires_at: None,
            });
        }
        if !turn.is_empty() {
            groups.push(IceServerGroup {
                urls: turn,
                username: Some(username.to_string()),
                credential: Some(credential.to_string()),
                expires_at: Some(expires_at),
            });
        }
        groups
    }
}

/// `ice_servers` 响应字段中的一条 `RTCIceServer` 形式条目。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct IceServerGroup {
    /// 共用一份凭据的 `stun:` / `turn:` URL。
    pub urls: Vec<String>,
    /// coturn REST 用户名（`<expiry>:<name>`），仅 STUN 分组中不出现。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// coturn REST 密码，仅 STUN 分组中不出现。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// `credential` 过期的 Unix 秒时间戳。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

/// 新签发的 coturn REST 凭据。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TurnCredentials {
    /// `<expiry-unix>:<name>`，coturn 所要求的形式。
    pub username: String,
    /// `base64(HMAC-SHA1(secret, username))`.
    pub password: String,
    /// 客户端应使用此凭据的 TURN URL。
    pub urls: Vec<String>,
    /// 有效时长（秒，从传给 [`mint_credentials`] 的 `now_unix` 起算）。
    pub ttl: u64,
    /// 凭据过期的 Unix 秒时间戳（`ttl` 对应的部分）。
    pub expires_at: u64,
}

/// `username` 对应的 coturn REST 密码：`base64(HMAC-SHA1(secret, username))`。
///
/// 与需要验证已签发凭据的测试和客户端共享；
/// 生产环境中密钥绝不会离开服务端。
pub fn turn_password(secret: &str, username: &str) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret.as_bytes())
        .expect("HMAC-SHA1 accepts keys of any length");
    mac.update(username.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

/// 为 `name` 构造一份在 `now_unix` 之后 `ttl_secs` 秒过期的凭据。
///
/// 本函数不校验 `ttl_secs`；由 HTTP 处理器强制
/// `1..=MAX_TURN_TTL_SECS` 与名称规则。过期时间计算采用饱和运算。
pub fn mint_credentials(
    secret: &str,
    name: &str,
    urls: &[String],
    now_unix: u64,
    ttl_secs: u64,
) -> TurnCredentials {
    let expires_at = now_unix.saturating_add(ttl_secs);
    let username = format!("{expires_at}:{name}");
    let password = turn_password(secret, &username);
    TurnCredentials {
        username,
        password,
        urls: urls.to_vec(),
        ttl: ttl_secs,
        expires_at,
    }
}

/// [`try_mint_credentials`] 拒绝签发凭据的原因。
///
/// 对应 crossdesk 的 `TurnCredentialIssuer` 中会抛出
/// `std::invalid_argument` 的分支（密钥 / 用户 ID 为空、TTL 为零、签发
/// 时间非法）。HTTP 处理器会先做校验，这些错误只是给
/// 直接调用此辅助函数的嵌入方多一层防护。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TurnCredentialError {
    /// 共享密钥为空。
    #[error("TURN shared secret must not be empty")]
    EmptySecret,
    /// `<expiry>:<name>` 的 `name` 部分为空。
    #[error("TURN credential name must not be empty")]
    EmptyName,
    /// TTL 为零会生成一份已经过期的凭据。
    #[error("TURN credential TTL must not be zero")]
    ZeroTtl,
    /// `now_unix + ttl` 超出 crossdesk（以及 coturn 的
    /// `expiry` 解析器）期望的有符号 64 位范围。
    #[error("invalid TURN credential issue time")]
    InvalidIssueTime,
}

/// 先校验再签发，按 crossdesk 的错误分支处理，而不是静默饱和。
/// [`mint_credentials`] 仍是无失败的辅助函数，供测试
/// 以及已经校验过输入的调用方使用。
pub fn try_mint_credentials(
    secret: &str,
    name: &str,
    urls: &[String],
    now_unix: u64,
    ttl_secs: u64,
) -> Result<TurnCredentials, TurnCredentialError> {
    if secret.is_empty() {
        return Err(TurnCredentialError::EmptySecret);
    }
    if name.is_empty() {
        return Err(TurnCredentialError::EmptyName);
    }
    if ttl_secs == 0 {
        return Err(TurnCredentialError::ZeroTtl);
    }
    if now_unix
        .checked_add(ttl_secs)
        .is_none_or(|expires_at| expires_at > i64::MAX as u64)
    {
        return Err(TurnCredentialError::InvalidIssueTime);
    }
    Ok(mint_credentials(secret, name, urls, now_unix, ttl_secs))
}

/// 判断 `expires_at`（Unix 秒）所表示的凭据在 `now_unix` 时是否
/// 已过期。coturn 将 `expiry <= now` 视为过期；
/// 本辅助函数与此边界一致（`now_unix >= expires_at`）。
pub fn is_expired(expires_at: u64, now_unix: u64) -> bool {
    now_unix >= expires_at
}

/// 进程级 TURN 配置以及限速器。
#[derive(Debug)]
pub(crate) struct TurnRuntime {
    pub(crate) secret: Option<String>,
    pub(crate) urls: Vec<String>,
    pub(crate) ttl: Duration,
    /// 通过 `ice_servers` 对外公布的已校验 ICE 端点。
    pub(crate) ice: IceServerConfig,
    limiter: TurnRateLimiter,
}

impl TurnRuntime {
    pub(crate) fn from_options(options: &ServerOptions) -> Self {
        let ice = IceServerConfig::from_urls(options.turn_urls.iter().map(String::as_str));
        for warning in ice.warnings() {
            eprintln!("[sglink-server] turn: {warning}");
        }
        Self {
            secret: options
                .turn_secret
                .clone()
                .filter(|secret| !secret.is_empty()),
            urls: options.turn_urls.clone(),
            ttl: options.turn_ttl,
            ice,
            limiter: TurnRateLimiter::new(TURN_RATE_LIMIT, TURN_RATE_WINDOW),
        }
    }

    fn check_rate(&self, peer: IpAddr) -> Result<(), Duration> {
        self.limiter.check(peer, Instant::now())
    }
}

/// 以对端 IP 为键的滑动窗口请求计数器。
#[derive(Debug)]
pub(crate) struct TurnRateLimiter {
    hits: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
    limit: usize,
    window: Duration,
}

impl TurnRateLimiter {
    pub(crate) fn new(limit: usize, window: Duration) -> Self {
        Self {
            hits: Mutex::new(HashMap::new()),
            limit,
            window,
        }
    }

    /// 记录 `peer` 在 `now` 时的一次请求；若额度已用尽，则返回
    /// 距离下一个可用名额还需等待多久。
    pub(crate) fn check(&self, peer: IpAddr, now: Instant) -> Result<(), Duration> {
        let mut hits = self
            .hits
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for queue in hits.values_mut() {
            while let Some(front) = queue.front() {
                if now.saturating_duration_since(*front) >= self.window {
                    queue.pop_front();
                } else {
                    break;
                }
            }
        }
        hits.retain(|_, queue| !queue.is_empty());
        let queue = hits.entry(peer).or_default();
        if queue.len() >= self.limit {
            let retry_after = queue
                .front()
                .map(|front| {
                    self.window
                        .saturating_sub(now.saturating_duration_since(*front))
                })
                .unwrap_or(self.window);
            return Err(retry_after);
        }
        queue.push_back(now);
        Ok(())
    }
}

/// 构造 `POST /api/turn-credentials` 的路由片段。
pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/turn-credentials", post(issue_turn_credentials))
}

#[derive(Debug, Default, Deserialize)]
struct TurnRequest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default)]
    ttl_secs: Option<u64>,
}

async fn issue_turn_credentials(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    body: Bytes,
) -> Response {
    let Some(secret) = state
        .turn
        .secret
        .as_deref()
        .filter(|secret| !secret.is_empty())
    else {
        return api::error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "turn_disabled",
            "TURN credentials are disabled: set SGLINK_TURN_SECRET and restart the signaling listener",
        );
    };

    if let Err(retry_after) = state.turn.check_rate(peer.ip()) {
        let seconds = retry_after.as_secs().max(1);
        let mut response = api::error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            format!("too many TURN credential requests; retry after {seconds}s"),
        );
        if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        return response;
    }

    let request: TurnRequest = if body.is_empty() {
        TurnRequest::default()
    } else {
        match api::parse_json_body(&body) {
            Ok(request) => request,
            Err(response) => return response,
        }
    };

    let name = match request.name.or(request.device_id) {
        Some(raw) => match validate_turn_name(&raw) {
            Ok(name) => name,
            Err(message) => return api::bad_request("invalid_name", message),
        },
        None => format!("sglink-{}", api::random_hex(8)),
    };
    let default_ttl = state.turn.ttl.as_secs().clamp(1, MAX_TURN_TTL_SECS);
    let ttl = request.ttl_secs.unwrap_or(default_ttl);
    if !(1..=MAX_TURN_TTL_SECS).contains(&ttl) {
        return api::bad_request(
            "invalid_ttl",
            format!("ttl_secs must be between 1 and {MAX_TURN_TTL_SECS}"),
        );
    }

    // 纵深防御：处理器已经拒绝空名称以及不在 `1..=MAX_TURN_TTL_SECS`
    // 范围的 TTL，因此这里实际不会失败。
    let credentials = match try_mint_credentials(secret, &name, &state.turn.urls, unix_secs(), ttl)
    {
        Ok(credentials) => credentials,
        Err(error) => {
            eprintln!("[sglink-server] turn: cannot sign credential: {error}");
            return api::internal_error();
        }
    };
    // `ice_servers` 是与 crossdesk 对齐的视图：已校验、归一化并
    // 去重。`urls` 对现有客户端保持原样透传。
    let ice_servers = state.turn.ice.groups(
        &credentials.username,
        &credentials.password,
        credentials.expires_at,
    );
    let mut payload = json!({
        "ok": true,
        "username": credentials.username,
        "password": credentials.password,
        "urls": credentials.urls,
        "ttl": credentials.ttl,
        "expires_at": credentials.expires_at,
        "ice_servers": ice_servers,
    });
    // crossdesk 还会返回一个扁平的 `turn` 对象；当配置的 TURN URL
    // 带显式主机时保留它，以保持一致。
    if let Some((host, port)) = state.turn.ice.first_turn_host() {
        payload["turn"] = json!({
            "host": host,
            "port": port,
            "username": credentials.username,
            "password": credentials.password,
            "expires_at": credentials.expires_at,
        });
    }
    if !state.turn.ice.warnings().is_empty() {
        payload["warnings"] = json!(state.turn.ice.warnings());
    }
    api::ok_json(payload)
}

/// TURN 用户名为 `<expiry>:<name>`；`name` 中不能出现 `:` 等
/// 容易产生歧义的字符，确保拆分结果唯一。
fn validate_turn_name(raw: &str) -> Result<String, &'static str> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("name must not be empty");
    }
    if name.len() > MAX_TURN_NAME_LEN {
        return Err("name must be at most 64 bytes");
    }
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'))
    {
        return Err("name must contain only ASCII letters, digits, `.`, `_` or `-`");
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn known_hmac_sha1_vectors_match_coturn_rest() {
        // 用 Python 的 hmac/hashlib 独立计算出的参考值。
        let credentials = mint_credentials(
            "test-turn-secret",
            "alice",
            &["turn:9585?transport=udp".to_string()],
            1_700_000_000,
            600,
        );
        assert_eq!(credentials.username, "1700000600:alice");
        assert_eq!(credentials.password, "PCD++NhbVgx17+CEIAyy5f8jVb4=");
        assert_eq!(credentials.expires_at, 1_700_000_600);
        assert_eq!(credentials.ttl, 600);
        assert_eq!(credentials.urls, ["turn:9585?transport=udp"]);

        assert_eq!(
            turn_password("north", "1700000000:alice"),
            "Cd/49soE35ICqcJF/bCTn8Z4OyE="
        );
    }

    #[test]
    fn expiry_boundary_and_saturating_ttl() {
        let credentials = mint_credentials("secret", "alice", &[], 1_700_000_000, 1);
        assert_eq!(credentials.expires_at, 1_700_000_001);
        assert!(!is_expired(credentials.expires_at, 1_700_000_000));
        assert!(is_expired(credentials.expires_at, 1_700_000_001));
        assert!(is_expired(credentials.expires_at, 1_700_000_002));

        let zero_ttl = mint_credentials("secret", "alice", &[], 100, 0);
        assert!(is_expired(zero_ttl.expires_at, 100));

        let far_future = mint_credentials("secret", "alice", &[], u64::MAX - 1, 10);
        assert_eq!(far_future.expires_at, u64::MAX);
    }

    #[test]
    fn rate_limiter_enforces_a_per_ip_sliding_window() {
        let limiter = TurnRateLimiter::new(2, Duration::from_secs(60));
        let first = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let second = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
        let base = Instant::now();

        assert!(limiter.check(first, base).is_ok());
        assert!(limiter.check(first, base + Duration::from_secs(1)).is_ok());
        let retry_after = limiter
            .check(first, base + Duration::from_secs(2))
            .expect_err("third request within the window must be rejected");
        assert!(retry_after > Duration::from_secs(57));
        assert!(retry_after <= Duration::from_secs(58));

        // 另一个对端有自己的额度。
        assert!(limiter.check(second, base + Duration::from_secs(2)).is_ok());

        // 第一次命中移出窗口后，第一个对端可以再次签发。
        assert!(limiter.check(first, base + Duration::from_secs(60)).is_ok());
    }

    #[test]
    fn turn_names_are_restricted_to_safe_characters() {
        assert_eq!(validate_turn_name(" alice ").unwrap(), "alice");
        assert_eq!(
            validate_turn_name("dev-01_mac.example").unwrap(),
            "dev-01_mac.example"
        );
        assert!(validate_turn_name("").is_err());
        assert!(validate_turn_name("a:b").is_err());
        assert!(validate_turn_name("two words").is_err());
        assert!(validate_turn_name(&"x".repeat(65)).is_err());
    }

    // -----------------------------------------------------------------------
    // ICE URL 解析 / 校验（对应 crossdesk 的 `ice_server_config_issuer.cpp`）
    // -----------------------------------------------------------------------

    #[test]
    fn ice_urls_parse_with_crossdesk_defaults() {
        // 显式端口 + 传输方式。
        let turn = parse_ice_url("turn:relay.example.com:3478?transport=txp").unwrap_err();
        assert!(turn.contains("transport"), "unexpected error: {turn}");
        let turn = parse_ice_url("turn:relay.example.com:3478?transport=tcp").unwrap();
        assert_eq!(turn.scheme, IceScheme::Turn);
        assert_eq!(turn.host.as_deref(), Some("relay.example.com"));
        assert_eq!(turn.port, 3478);
        assert_eq!(turn.transport, Some(IceTransport::Tcp));
        assert_eq!(turn.to_url(), "turn:relay.example.com:3478?transport=tcp");

        // 省略端口 → 使用 crossdesk 的默认值 3478；scheme/主机名转为小写。
        let stun = parse_ice_url("stun:STUN.Example.COM").unwrap();
        assert_eq!(stun.scheme, IceScheme::Stun);
        assert_eq!(stun.host.as_deref(), Some("stun.example.com"));
        assert_eq!(stun.port, DEFAULT_ICE_PORT);
        assert_eq!(stun.transport, None);
        assert_eq!(stun.to_url(), "stun:stun.example.com:3478");

        // TURN URL 归一化为 coturn 的默认传输方式。
        let default_transport = parse_ice_url("turn:relay.example.com:9585").unwrap();
        assert_eq!(default_transport.transport, None);
        assert_eq!(
            default_transport.to_url(),
            "turn:relay.example.com:9585?transport=udp"
        );
        assert_eq!(
            parse_ice_url("turn:relay.example.com:9585?transport=udp")
                .unwrap()
                .canonical(),
            default_transport.canonical()
        );

        // 带方括号的 IPv6，无论是否指定端口，zone id 的大小写保持不变。
        let ipv6 = parse_ice_url("turn:[2001:DB8::1%eth0]").unwrap();
        assert_eq!(ipv6.host.as_deref(), Some("2001:db8::1%eth0"));
        assert_eq!(ipv6.port, DEFAULT_ICE_PORT);
        assert_eq!(
            parse_ice_url("turn:[::1]:9585?transport=udp")
                .unwrap()
                .to_url(),
            "turn:[::1]:9585?transport=udp"
        );

        // SgLink 历史上只写端口的简写（主机取自信令）。
        let shorthand = parse_ice_url("turn:9585?transport=udp").unwrap();
        assert_eq!(shorthand.host, None);
        assert_eq!(shorthand.port, 9585);
        assert_eq!(shorthand.to_url(), "turn:9585?transport=udp");
        assert_eq!(shorthand.canonical(), "turn::9585?transport=udp");
        // ……并且内置默认值必须保持可解析。
        assert!(parse_ice_url(crate::config::DEFAULT_TURN_URL).is_ok());
    }

    #[test]
    fn ice_urls_reject_unsupported_and_malformed_shapes() {
        // crossdesk 拒绝 TURN/TLS，因为当前后端无法使用它。
        assert!(parse_ice_url("turns:relay.example.com:5349").is_err());
        for bad in [
            "http://relay.example.com:3478",
            "turnt:relay.example.com:3478",
            "turn:",
            "turn:?transport=udp",
            "turn:relay.example.com:0",
            "turn:relay.example.com:65536",
            "turn:relay.example.com:",
            "turn:relay.example.com:abc",
            "turn:relay.example.com?transport=sctp",
            "turn:[::1",
            "turn:[not-an-ipv6]:3478",
            "turn:relay example.com:3478",
            "stun:stun.example.com:3478?transport=udp",
        ] {
            assert!(parse_ice_url(bad).is_err(), "{bad:?} must be rejected");
        }
        // 长度上限：每个 URL 512 字节（crossdesk），host+port 不超过 255 字节。
        let oversized_url = format!("turn:{}:3478", "a".repeat(MAX_ICE_URL_LEN));
        assert!(parse_ice_url(&oversized_url).is_err());
        let oversized_host = format!("turn:{}:3478", "a".repeat(256));
        assert!(parse_ice_url(&oversized_host).is_err());
    }

    #[test]
    fn ice_server_config_dedupes_groups_and_reports_rejections() {
        let urls = [
            "turn:relay.example.com:3478?transport=udp",
            "turn:RELAY.example.com:3478", // 归一化后重复
            "stun:stun.example.com:3478",
            "turns:relay.example.com:5349", // 被拒绝（TURN/TLS）
            "turn:9585?transport=udp",      // 无主机：保留，但不对外公布
            "turn:relay.example.com:3478?transport=udp", // 完全重复
            "not-an-ice-url",               // 被拒绝
        ];
        let config = IceServerConfig::from_urls(urls);

        // 只有归一化后的 STUN + TURN 端点会保留；`turns:` 与
        // 无主机的 `turn:9585` 简写只报告而不对外公布。
        assert_eq!(
            config.endpoints().len(),
            2,
            "endpoints: {:?}",
            config.endpoints()
        );
        assert_eq!(
            config.warnings().len(),
            3,
            "warnings: {:?}",
            config.warnings()
        );
        let warnings = config.warnings();
        assert!(warnings.iter().any(|warning| warning.contains("turns:")));
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("not-an-ice-url"))
        );
        assert!(warnings.iter().any(|warning| warning.contains("no host")));
        assert_eq!(config.first_turn_host(), Some(("relay.example.com", 3478)));

        let groups = config.groups("1700000600:alice", "cGFzcw==", 1_700_000_600);
        assert_eq!(groups.len(), 2);
        // 仅 STUN：浏览器无法使用无主机的 `turn:` URL。
        assert_eq!(groups[0].urls, ["stun:stun.example.com:3478"]);
        assert_eq!(groups[0].username, None);
        assert_eq!(groups[0].credential, None);
        // 带凭据的 TURN 组。
        assert_eq!(
            groups[1].urls,
            ["turn:relay.example.com:3478?transport=udp"]
        );
        assert_eq!(groups[1].username.as_deref(), Some("1700000600:alice"));
        assert_eq!(groups[1].credential.as_deref(), Some("cGFzcw=="));
        assert_eq!(groups[1].expires_at, Some(1_700_000_600));
    }

    #[test]
    fn ice_endpoint_and_url_caps_are_enforced() {
        let many_turn: Vec<String> = (1..=MAX_TURN_ENDPOINTS + 1)
            .map(|index| format!("turn:relay{index}.example.com:3478"))
            .collect();
        let config = IceServerConfig::from_urls(many_turn.iter().map(String::as_str));
        assert_eq!(config.endpoints().len(), MAX_TURN_ENDPOINTS);
        assert_eq!(config.warnings().len(), 1);
        assert!(config.warnings()[0].contains("TURN endpoints"));

        let many_stun: Vec<String> = (1..=MAX_STUN_ENDPOINTS + 1)
            .map(|index| format!("stun:stun{index}.example.com:3478"))
            .collect();
        let config = IceServerConfig::from_urls(many_stun.iter().map(String::as_str));
        assert_eq!(config.endpoints().len(), MAX_STUN_ENDPOINTS);
        assert_eq!(config.warnings().len(), 1);

        let too_many: Vec<String> = (1..=MAX_ICE_URLS + 1)
            .map(|index| format!("stun:host{index}.example.com:3478"))
            .collect();
        let config = IceServerConfig::from_urls(too_many.iter().map(String::as_str));
        assert!(config.warnings().iter().any(|w| w.contains("exceeds")));
    }

    #[test]
    fn validate_ice_urls_is_the_strict_form() {
        let good = vec![
            "stun:stun.example.com:3478".to_string(),
            "turn:relay.example.com:3478?transport=udp".to_string(),
        ];
        assert_eq!(validate_ice_urls(&good).unwrap().len(), 2);
        for bad in [
            vec!["turns:relay.example.com:5349".to_string()],
            vec!["turn:relay.example.com:0".to_string()],
            vec!["nope".to_string()],
        ] {
            assert!(validate_ice_urls(&bad).is_err(), "{bad:?} must be rejected");
        }
        let too_many: Vec<String> = (0..=MAX_ICE_URLS)
            .map(|index| format!("stun:host{index}.example.com:3478"))
            .collect();
        assert!(validate_ice_urls(&too_many).is_err());
    }

    #[test]
    fn try_mint_credentials_mirrors_crossdesk_error_branches() {
        assert_eq!(
            try_mint_credentials("", "alice", &[], 1_700_000_000, 600),
            Err(TurnCredentialError::EmptySecret)
        );
        assert_eq!(
            try_mint_credentials("secret", "", &[], 1_700_000_000, 600),
            Err(TurnCredentialError::EmptyName)
        );
        assert_eq!(
            try_mint_credentials("secret", "alice", &[], 1_700_000_000, 0),
            Err(TurnCredentialError::ZeroTtl)
        );
        assert_eq!(
            try_mint_credentials("secret", "alice", &[], u64::MAX, 600),
            Err(TurnCredentialError::InvalidIssueTime)
        );

        let minted = try_mint_credentials(
            "test-turn-secret",
            "alice",
            &["turn:9585?transport=udp".to_string()],
            1_700_000_000,
            600,
        )
        .expect("valid credential");
        assert_eq!(minted.username, "1700000600:alice");
        assert_eq!(minted.password, "PCD++NhbVgx17+CEIAyy5f8jVb4=");
        assert_eq!(minted.expires_at, 1_700_000_600);
    }
}
