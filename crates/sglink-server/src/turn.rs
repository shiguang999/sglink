// SPDX-License-Identifier: AGPL-3.0-or-later
//! TURN REST-style ephemeral credentials (`POST /api/turn-credentials`).
//!
//! coturn's `use-auth-secret` / `static-auth-secret` mode accepts a username of
//! the form `<expiry-unix>:<name>` and the password
//! `base64(HMAC-SHA1(secret, username))`. The endpoint is intentionally public
//! (clients may not have signed in yet, and the TURN URL is a last-resort
//! fallback), but it is rate-limited per peer IP and refuses to mint anything
//! until `SGLINK_TURN_SECRET` is configured.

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
    limiter: TurnRateLimiter,
}

impl TurnRuntime {
    pub(crate) fn from_options(options: &ServerOptions) -> Self {
        Self {
            secret: options
                .turn_secret
                .clone()
                .filter(|secret| !secret.is_empty()),
            urls: options.turn_urls.clone(),
            ttl: options.turn_ttl,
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

    let credentials = mint_credentials(secret, &name, &state.turn.urls, unix_secs(), ttl);
    api::ok_json(json!({
        "ok": true,
        "username": credentials.username,
        "password": credentials.password,
        "urls": credentials.urls,
        "ttl": credentials.ttl,
        "expires_at": credentials.expires_at,
    }))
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
            &["turn:9586?transport=udp".to_string()],
            1_700_000_000,
            600,
        );
        assert_eq!(credentials.username, "1700000600:alice");
        assert_eq!(credentials.password, "PCD++NhbVgx17+CEIAyy5f8jVb4=");
        assert_eq!(credentials.expires_at, 1_700_000_600);
        assert_eq!(credentials.ttl, 600);
        assert_eq!(credentials.urls, ["turn:9586?transport=udp"]);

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
}
