// SPDX-License-Identifier: AGPL-3.0-or-later
//! TURN REST-style ephemeral credentials (`POST /api/turn-credentials`).
//!
//! coturn's `use-auth-secret` / `static-auth-secret` mode accepts a username of
//! the form `<expiry-unix>:<name>` and the password
//! `base64(HMAC-SHA1(secret, username))`. The endpoint is intentionally public
//! (clients may not have signed in yet, and the TURN URL is a last-resort
//! fallback), but it is rate-limited per peer IP and refuses to mint anything
//! until `SGLINK_TURN_SECRET` is configured.
//!
//! The ICE-server side (`SGLINK_TURN_URLS` → `ice_servers`) follows
//! crossdesk's `ice_server_config_issuer.cpp`: per-URL `stun:`/`turn:`
//! validation, `turns:` rejected, default port 3478 when a URL omits it,
//! de-duplication of normalized URLs and the 8 STUN / 8 TURN / 32 URL caps.
//! Differences from crossdesk are documented in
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

/// Default rate-limit budget: at most this many credential requests per peer
/// IP within [`TURN_RATE_WINDOW`].
pub(crate) const TURN_RATE_LIMIT: usize = 30;
/// Window over which [`TURN_RATE_LIMIT`] is enforced.
pub(crate) const TURN_RATE_WINDOW: Duration = Duration::from_secs(60);
/// Longest accepted `name` (the part of the username after `<expiry>:`).
const MAX_TURN_NAME_LEN: usize = 64;

/// Default port for a `stun:` / `turn:` URL that omits one. crossdesk's
/// `IceServerConfigIssuer` uses 3478, the STUN/TURN default port.
pub const DEFAULT_ICE_PORT: u16 = 3478;
/// Longest accepted ICE URL, in bytes (crossdesk: 512).
pub const MAX_ICE_URL_LEN: usize = 512;
/// Most URLs accepted in one ICE list (crossdesk: 32 per issuer).
pub const MAX_ICE_URLS: usize = 32;
/// Most STUN endpoints accepted in one ICE list (crossdesk: 8).
pub const MAX_STUN_ENDPOINTS: usize = 8;
/// Most TURN endpoints accepted in one ICE list (crossdesk: 8).
pub const MAX_TURN_ENDPOINTS: usize = 8;

const INVALID_ICE_URL: &str =
    "invalid ICE URL: use `stun:<host>[:<port>]` or `turn:<host>[:<port>][?transport=udp|tcp]`";
const INVALID_ICE_HOST: &str = "invalid or oversized ICE server address";
const INVALID_ICE_PORT: &str = "invalid ICE server port: expected 1–65535";

/// Scheme of one ICE URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IceScheme {
    /// `stun:` — STUN only (no credentials).
    Stun,
    /// `turn:` — TURN relay (credentialed).
    Turn,
}

/// Transport selected by `?transport=` on a `turn:` URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IceTransport {
    /// `?transport=udp` (the coturn default).
    Udp,
    /// `?transport=tcp` — TURN over TCP; still supported by coturn, unlike
    /// `turns:` (TLS), which crossdesk rejects and so does SgLink.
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

/// One validated ICE URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceUrl {
    /// `stun:` or `turn:`.
    pub scheme: IceScheme,
    /// Lower-cased host without IPv6 brackets. `None` for the historical
    /// SgLink "port-only" shorthand (`turn:9585`), where the client fills in
    /// the signaling host (see `sglink-flow`'s `turn_url_has_host`).
    pub host: Option<String>,
    /// Port; [`DEFAULT_ICE_PORT`] when the URL omits it.
    pub port: u16,
    /// `?transport=` value, only ever set for `turn:`.
    pub transport: Option<IceTransport>,
}

impl IceUrl {
    /// Effective `?transport=` value: TURN defaults to UDP (coturn's default,
    /// and what crossdesk canonicalizes to); STUN never has one.
    fn effective_transport(&self) -> Option<IceTransport> {
        match self.scheme {
            IceScheme::Turn => Some(self.transport.unwrap_or(IceTransport::Udp)),
            IceScheme::Stun => None,
        }
    }

    /// Normalized form used for de-duplication (host lower-cased, explicit
    /// port, explicit TURN transport), mirroring crossdesk's `canonical` key.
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

    /// URL as advertised to clients: the original shape, with an explicit
    /// port and (for TURN) an explicit transport.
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
            // Port-only shorthand: no host between the scheme and the port.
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

/// Parse and validate one `stun:` / `turn:` ICE URL.
///
/// The grammar is crossdesk's:
/// `^(stun|turn):(\[<ipv6>\]|<host>)(:<port>)?(\?transport=(udp|tcp))?$`,
/// with the SgLink extension that a digits-only authority (`turn:9585`) is the
/// historical "port only, host comes from the signaling endpoint" spelling.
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

/// Split `authority` into `(host, port)`, applying [`DEFAULT_ICE_PORT`] and
/// the port-only shorthand.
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
            // Port-only shorthand: `turn:9585` / `stun:9585`.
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

/// `host` allowed characters: crossdesk's `[A-Za-z0-9._-]+` for DNS names /
/// IPv4, plus `:` and `%` (zone id) inside IPv6 brackets.
fn is_valid_ice_host(host: &str, ipv6: bool) -> bool {
    host.chars().all(|character| {
        character.is_ascii_alphanumeric()
            || matches!(character, '.' | '-' | '_')
            || (ipv6 && matches!(character, ':' | '%'))
    })
}

/// Lower-case the DNS part of `host`, leaving an IPv6 zone id (`%eth0`) as-is.
fn normalize_ice_host(host: &str) -> String {
    match host.find('%') {
        Some(zone) => {
            let (name, zone) = host.split_at(zone);
            format!("{}{zone}", name.to_ascii_lowercase())
        }
        None => host.to_ascii_lowercase(),
    }
}

/// Render a host for an ICE URL, re-adding the IPv6 brackets the parser strips.
fn render_ice_host(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// Validate a complete configured ICE list, returning the parsed endpoints or
/// the first error. This is the strict form of [`IceServerConfig::from_urls`]
/// (which logs and skips instead of failing, so a bad `SGLINK_TURN_URLS` entry
/// cannot take the signaling listener down).
///
/// Kept as the strict entry point for embedders, `scripts/` checks and tests;
/// the binary itself deliberately uses the lenient form.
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

/// A validated, de-duplicated ICE endpoint list (crossdesk parity).
///
/// Unlike crossdesk (which throws at construction), [`Self::from_urls`] keeps
/// the service running: rejected URLs land in [`Self::warnings`] and are left
/// out of the advertised `ice_servers`, while the legacy `urls` field of the
/// response remains a verbatim passthrough.
#[derive(Debug, Clone, Default)]
pub struct IceServerConfig {
    endpoints: Vec<IceUrl>,
    warnings: Vec<String>,
}

impl IceServerConfig {
    /// Validate, normalize and de-duplicate `urls`.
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
                // `turn:9585` is SgLink's port-only shorthand: browsers need a
                // host, and SgLink clients fill it in from the signaling
                // endpoint. It stays in the legacy `urls` passthrough only.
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

    /// Parsed endpoints, in configuration order (inspection/tests; the HTTP
    /// path uses [`Self::groups`] and [`Self::first_turn_host`]).
    #[allow(dead_code)]
    pub fn endpoints(&self) -> &[IceUrl] {
        &self.endpoints
    }

    /// URLs that were rejected or ignored, with the reason.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// First TURN endpoint that names an explicit host, if any — used for the
    /// crossdesk-compatible flat `turn` object.
    pub fn first_turn_host(&self) -> Option<(&str, u16)> {
        self.endpoints
            .iter()
            .find(|endpoint| endpoint.scheme == IceScheme::Turn && endpoint.host.is_some())
            .and_then(|endpoint| endpoint.host.as_deref().map(|host| (host, endpoint.port)))
    }

    /// `RTCIceServer`-shaped groups: uncredentialed STUN endpoints share the
    /// first group; credentialed TURN endpoints share the second. SgLink has a
    /// single shared secret, so one credential covers every TURN URL
    /// (crossdesk instead emits one group per configured entry). Host-less
    /// `turn:<port>` shorthands never reach this list (see [`Self::from_urls`]).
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

/// One `RTCIceServer`-shaped entry in the `ice_servers` response field.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct IceServerGroup {
    /// `stun:` / `turn:` URLs sharing one credential.
    pub urls: Vec<String>,
    /// coturn REST username (`<expiry>:<name>`), absent for STUN-only groups.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// coturn REST password, absent for STUN-only groups.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Unix second at which `credential` expires.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

/// A freshly minted coturn REST credential.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TurnCredentials {
    /// `<expiry-unix>:<name>`, as expected by coturn.
    pub username: String,
    /// `base64(HMAC-SHA1(secret, username))`.
    pub password: String,
    /// TURN URLs the client should use with this credential.
    pub urls: Vec<String>,
    /// Lifetime in seconds (from the `now_unix` passed to [`mint_credentials`]).
    pub ttl: u64,
    /// Unix second at which the credential expires (the `ttl` component).
    pub expires_at: u64,
}

/// The coturn REST password for `username`: `base64(HMAC-SHA1(secret, username))`.
///
/// Shared with tests and clients that need to verify an issued credential;
/// the secret never leaves the server in production use.
pub fn turn_password(secret: &str, username: &str) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret.as_bytes())
        .expect("HMAC-SHA1 accepts keys of any length");
    mac.update(username.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

/// Build a credential for `name` that expires `ttl_secs` after `now_unix`.
///
/// This function does not validate `ttl_secs`; the HTTP handler enforces
/// `1..=MAX_TURN_TTL_SECS` and name rules. Expiry arithmetic saturates.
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

/// Why [`try_mint_credentials`] refused to sign a credential.
///
/// Mirrors the `std::invalid_argument` branches of crossdesk's
/// `TurnCredentialIssuer` (empty secret / user id, zero TTL, invalid issue
/// time). The HTTP handler validates first, so these are defence in depth for
/// embedders calling the helper directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TurnCredentialError {
    /// The shared secret is empty.
    #[error("TURN shared secret must not be empty")]
    EmptySecret,
    /// The `name` part of `<expiry>:<name>` is empty.
    #[error("TURN credential name must not be empty")]
    EmptyName,
    /// A TTL of zero would produce an already-expired credential.
    #[error("TURN credential TTL must not be zero")]
    ZeroTtl,
    /// `now_unix + ttl` does not fit the signed 64-bit window crossdesk (and
    /// coturn's `expiry` parser) expect.
    #[error("invalid TURN credential issue time")]
    InvalidIssueTime,
}

/// Validate then mint, with crossdesk's error branches instead of saturating
/// silently. [`mint_credentials`] remains the infallible helper used by tests
/// and by callers that already validated their inputs.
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

/// Whether a credential whose `expires_at` (Unix seconds) is `expires_at` has
/// reached its expiry at `now_unix`. coturn treats `expiry <= now` as expired;
/// this helper mirrors that boundary (`now_unix >= expires_at`).
pub fn is_expired(expires_at: u64, now_unix: u64) -> bool {
    now_unix >= expires_at
}

/// Per-process TURN configuration plus the rate limiter.
#[derive(Debug)]
pub(crate) struct TurnRuntime {
    pub(crate) secret: Option<String>,
    pub(crate) urls: Vec<String>,
    pub(crate) ttl: Duration,
    /// Validated ICE endpoints advertised through `ice_servers`.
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

/// Sliding-window request counter keyed by peer IP.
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

    /// Record one request from `peer` at `now`, or return how long until a
    /// slot frees up when the budget is exhausted.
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

/// Build the router fragment for `POST /api/turn-credentials`.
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

    // Defence in depth: the handler already rejected an empty name and a TTL
    // outside `1..=MAX_TURN_TTL_SECS`, so this cannot fail in practice.
    let credentials = match try_mint_credentials(secret, &name, &state.turn.urls, unix_secs(), ttl)
    {
        Ok(credentials) => credentials,
        Err(error) => {
            eprintln!("[sglink-server] turn: cannot sign credential: {error}");
            return api::internal_error();
        }
    };
    // `ice_servers` is the crossdesk-aligned view: validated, normalized and
    // de-duplicated. `urls` stays a verbatim passthrough for existing clients.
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
    // crossdesk also returns a flat `turn` object; keep it for parity when a
    // configured TURN URL names an explicit host.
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

/// TURN usernames are `<expiry>:<name>`; keep `name` free of `:` and other
/// awkward characters so the split stays unambiguous.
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
        // Reference values computed independently with Python's hmac/hashlib.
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

        // Another peer has its own budget.
        assert!(limiter.check(second, base + Duration::from_secs(2)).is_ok());

        // Once the first hit leaves the window, the first peer may mint again.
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
    // ICE URL parsing / validation (crossdesk `ice_server_config_issuer.cpp`)
    // -----------------------------------------------------------------------

    #[test]
    fn ice_urls_parse_with_crossdesk_defaults() {
        // Explicit port + transport.
        let turn = parse_ice_url("turn:relay.example.com:3478?transport=txp").unwrap_err();
        assert!(turn.contains("transport"), "unexpected error: {turn}");
        let turn = parse_ice_url("turn:relay.example.com:3478?transport=tcp").unwrap();
        assert_eq!(turn.scheme, IceScheme::Turn);
        assert_eq!(turn.host.as_deref(), Some("relay.example.com"));
        assert_eq!(turn.port, 3478);
        assert_eq!(turn.transport, Some(IceTransport::Tcp));
        assert_eq!(turn.to_url(), "turn:relay.example.com:3478?transport=tcp");

        // Omitted port → crossdesk's 3478 default; scheme/host are lower-cased.
        let stun = parse_ice_url("stun:STUN.Example.COM").unwrap();
        assert_eq!(stun.scheme, IceScheme::Stun);
        assert_eq!(stun.host.as_deref(), Some("stun.example.com"));
        assert_eq!(stun.port, DEFAULT_ICE_PORT);
        assert_eq!(stun.transport, None);
        assert_eq!(stun.to_url(), "stun:stun.example.com:3478");

        // TURN URLs normalize to the coturn default transport.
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

        // Bracketed IPv6, with and without a port, keeps the zone id's case.
        let ipv6 = parse_ice_url("turn:[2001:DB8::1%eth0]").unwrap();
        assert_eq!(ipv6.host.as_deref(), Some("2001:db8::1%eth0"));
        assert_eq!(ipv6.port, DEFAULT_ICE_PORT);
        assert_eq!(
            parse_ice_url("turn:[::1]:9585?transport=udp")
                .unwrap()
                .to_url(),
            "turn:[::1]:9585?transport=udp"
        );

        // SgLink's historical port-only shorthand (host comes from signaling).
        let shorthand = parse_ice_url("turn:9585?transport=udp").unwrap();
        assert_eq!(shorthand.host, None);
        assert_eq!(shorthand.port, 9585);
        assert_eq!(shorthand.to_url(), "turn:9585?transport=udp");
        assert_eq!(shorthand.canonical(), "turn::9585?transport=udp");
        // ...and the built-in default must stay parseable.
        assert!(parse_ice_url(crate::config::DEFAULT_TURN_URL).is_ok());
    }

    #[test]
    fn ice_urls_reject_unsupported_and_malformed_shapes() {
        // crossdesk rejects TURN/TLS because the current backend cannot use it.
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
        // Length caps: 512 bytes per URL (crossdesk) and <= 255 bytes host+port.
        let oversized_url = format!("turn:{}:3478", "a".repeat(MAX_ICE_URL_LEN));
        assert!(parse_ice_url(&oversized_url).is_err());
        let oversized_host = format!("turn:{}:3478", "a".repeat(256));
        assert!(parse_ice_url(&oversized_host).is_err());
    }

    #[test]
    fn ice_server_config_dedupes_groups_and_reports_rejections() {
        let urls = [
            "turn:relay.example.com:3478?transport=udp",
            "turn:RELAY.example.com:3478", // duplicate after normalization
            "stun:stun.example.com:3478",
            "turns:relay.example.com:5349", // rejected (TURN/TLS)
            "turn:9585?transport=udp",      // host-less: kept, but not advertised
            "turn:relay.example.com:3478?transport=udp", // exact duplicate
            "not-an-ice-url",               // rejected
        ];
        let config = IceServerConfig::from_urls(urls);

        // Only the normalized STUN + TURN endpoints survive; `turns:` and the
        // host-less `turn:9585` shorthand are reported instead of advertised.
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
        // STUN only: a browser cannot use a host-less `turn:` URL.
        assert_eq!(groups[0].urls, ["stun:stun.example.com:3478"]);
        assert_eq!(groups[0].username, None);
        assert_eq!(groups[0].credential, None);
        // Credentialed TURN group.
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
