// SPDX-License-Identifier: AGPL-3.0-or-later
//! Admin console authentication: account/password login from the environment,
//! in-memory cookie sessions bound to a CSRF token, and the login-failure rate
//! limiter. Everything here lives in process memory; a restart drops sessions
//! and failure counters (same model as the bearer token, which never expires).
//!
//! Credentials are never written to SQLite, returned by an API or logged. The
//! password is kept as a SHA-256 digest and every comparison uses
//! [`crate::api::constant_time_eq`]; the username is hashed the same way so
//! its length is not leaked either. SHA-256 is used here only as a fixed-size
//! comparison key, not as a password KDF for at-rest storage.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::api;
use crate::config::{DEFAULT_ADMIN_SESSION_TTL_SECS, ServerOptions};

/// Name of the admin session cookie (`HttpOnly; SameSite=Strict; Path=/`).
pub(crate) const ADMIN_SESSION_COOKIE: &str = "sglink_admin_session";
/// Failed logins allowed per source IP inside [`LOGIN_FAILURE_WINDOW`].
pub(crate) const LOGIN_FAILURE_LIMIT_PER_IP: usize = 5;
/// Failed logins allowed across all sources inside [`LOGIN_FAILURE_WINDOW`].
pub(crate) const LOGIN_FAILURE_LIMIT_GLOBAL: usize = 20;
/// Sliding window for login failures (and therefore the lockout duration
/// after the newest failure that keeps the window over its limit).
pub(crate) const LOGIN_FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);
/// Upper bound on concurrently stored cookie sessions (oldest-expiring evicted).
const MAX_ADMIN_SESSIONS: usize = 128;

/// One authenticated console session (never includes the cookie token).
#[derive(Debug, Clone)]
pub(crate) struct AdminSession {
    /// Login name shown in the console.
    pub username: String,
    /// Unix seconds when the session stops being valid.
    pub expires_at: u64,
    /// Per-session CSRF token (required on cookie-authenticated writes).
    pub csrf: String,
}

#[derive(Debug, Clone)]
struct StoredSession {
    username: String,
    expires_at: u64,
    csrf: String,
}

/// Login-failure counters for the admin console.
#[derive(Debug, Default)]
struct LoginLimiter {
    per_ip: HashMap<IpAddr, VecDeque<Instant>>,
    global: VecDeque<Instant>,
}

impl LoginLimiter {
    fn prune(queue: &mut VecDeque<Instant>, now: Instant) {
        while let Some(front) = queue.front() {
            if now.saturating_duration_since(*front) >= LOGIN_FAILURE_WINDOW {
                queue.pop_front();
            } else {
                break;
            }
        }
    }

    fn prune_all(&mut self, now: Instant) {
        Self::prune(&mut self.global, now);
        let window = LOGIN_FAILURE_WINDOW;
        self.per_ip.retain(|_, queue| {
            while let Some(front) = queue.front() {
                if now.saturating_duration_since(*front) >= window {
                    queue.pop_front();
                } else {
                    break;
                }
            }
            !queue.is_empty()
        });
    }

    /// Seconds until the given queue drops below `limit`.
    fn retry_for_queue(queue: &VecDeque<Instant>, limit: usize, now: Instant) -> Duration {
        let Some(index) = queue.len().checked_sub(limit) else {
            return Duration::ZERO;
        };
        let Some(entry) = queue.get(index) else {
            return Duration::ZERO;
        };
        LOGIN_FAILURE_WINDOW.saturating_sub(now.saturating_duration_since(*entry))
    }

    fn retry_after(&mut self, ip: IpAddr, now: Instant) -> Option<Duration> {
        self.prune_all(now);
        let per_ip = self
            .per_ip
            .get(&ip)
            .map(|queue| Self::retry_for_queue(queue, LOGIN_FAILURE_LIMIT_PER_IP, now))
            .filter(|retry| !retry.is_zero());
        let global = Self::retry_for_queue(&self.global, LOGIN_FAILURE_LIMIT_GLOBAL, now);
        match (per_ip, !global.is_zero()) {
            (Some(ip_retry), true) => Some(ip_retry.max(global)),
            (Some(ip_retry), false) => Some(ip_retry),
            (None, true) => Some(global),
            (None, false) => None,
        }
    }

    fn record_failure(&mut self, ip: IpAddr, now: Instant) {
        self.prune_all(now);
        let queue = self.per_ip.entry(ip).or_default();
        queue.push_back(now);
        // Bound memory: only enough entries to know when we drop below the
        // limit are useful, but keep a small margin for concurrent attempts.
        while queue.len() > LOGIN_FAILURE_LIMIT_PER_IP * 2 {
            queue.pop_front();
        }
        self.global.push_back(now);
        while self.global.len() > LOGIN_FAILURE_LIMIT_GLOBAL * 2 {
            self.global.pop_front();
        }
    }
}

/// Snapshot of the login-protection counters for the risk page.
#[derive(Debug, Clone)]
pub(crate) struct LoginProtection {
    /// Failures recorded across all sources inside the window.
    pub failures_in_window: usize,
    /// Source IPs currently over the per-IP limit.
    pub locked_ips: usize,
}

/// Admin login/session state for one server process.
pub(crate) struct AdminAuth {
    username: Option<String>,
    password_hash: Option<[u8; 32]>,
    session_ttl: Duration,
    sessions: Mutex<HashMap<String, StoredSession>>,
    limiter: Mutex<LoginLimiter>,
}

impl fmt::Debug for AdminAuth {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AdminAuth")
            .field("password_login_enabled", &self.password_login_enabled())
            .field("session_ttl", &self.session_ttl)
            .finish_non_exhaustive()
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&Sha256::digest(bytes));
    digest
}

impl AdminAuth {
    /// Build the login state from the resolved server options. Password login
    /// is enabled only when both the username and the password are non-empty.
    pub(crate) fn from_options(options: &ServerOptions) -> Self {
        let username = options
            .admin_username
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let password = options
            .admin_password
            .as_deref()
            .filter(|value| !value.is_empty());
        let (username, password_hash) = match (username, password) {
            (Some(username), Some(password)) => (Some(username), Some(sha256(password.as_bytes()))),
            _ => (None, None),
        };
        let session_ttl = if options.admin_session_ttl.is_zero() {
            Duration::from_secs(DEFAULT_ADMIN_SESSION_TTL_SECS)
        } else {
            options.admin_session_ttl
        };
        Self {
            username,
            password_hash,
            session_ttl,
            sessions: Mutex::new(HashMap::new()),
            limiter: Mutex::new(LoginLimiter::default()),
        }
    }

    /// Whether account/password login (and cookie sessions) is configured.
    pub(crate) fn password_login_enabled(&self) -> bool {
        self.username.is_some() && self.password_hash.is_some()
    }

    /// Lifetime of a console cookie session.
    pub(crate) fn session_ttl(&self) -> Duration {
        self.session_ttl
    }

    /// Check a username/password pair. Both comparisons always run.
    pub(crate) fn authenticate(&self, username: &str, password: &str) -> bool {
        let (Some(expected_username), Some(expected_hash)) = (&self.username, &self.password_hash)
        else {
            return false;
        };
        let username_matches = api::constant_time_eq(
            &sha256(username.trim().as_bytes()),
            &sha256(expected_username.as_bytes()),
        );
        let password_matches = api::constant_time_eq(&sha256(password.as_bytes()), expected_hash);
        username_matches & password_matches
    }

    /// Re-check only the password, for elevated actions (export/cleanup).
    /// Returns `false` when password login is not configured.
    pub(crate) fn verify_password(&self, password: &str) -> bool {
        let Some(expected_hash) = &self.password_hash else {
            return false;
        };
        api::constant_time_eq(&sha256(password.as_bytes()), expected_hash)
    }

    /// Whether another login attempt from `ip` is allowed right now, and for
    /// how long it stays blocked when it is not.
    pub(crate) fn login_retry_after(&self, ip: IpAddr, now: Instant) -> Option<Duration> {
        self.limiter().retry_after(ip, now)
    }

    /// Record a failed login attempt from `ip`.
    pub(crate) fn record_login_failure(&self, ip: IpAddr, now: Instant) {
        self.limiter().record_failure(ip, now);
    }

    /// Snapshot of the login-protection counters.
    pub(crate) fn login_protection(&self, now: Instant) -> LoginProtection {
        let mut limiter = self.limiter();
        limiter.prune_all(now);
        let locked_ips = limiter
            .per_ip
            .values()
            .filter(|queue| queue.len() >= LOGIN_FAILURE_LIMIT_PER_IP)
            .count();
        LoginProtection {
            failures_in_window: limiter.global.len(),
            locked_ips,
        }
    }

    /// Create a session for `username` and return the (opaque cookie token,
    /// session view). The CSRF token is generated per session.
    pub(crate) fn create_session(&self, username: &str, now_unix: u64) -> (String, AdminSession) {
        let token = api::random_hex(32);
        let csrf = api::random_hex(32);
        let expires_at = now_unix.saturating_add(self.session_ttl.as_secs());
        let mut sessions = self.sessions();
        sessions.retain(|_, session| session.expires_at > now_unix);
        while sessions.len() >= MAX_ADMIN_SESSIONS {
            if let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, session)| session.expires_at)
                .map(|(token, _)| token.clone())
            {
                sessions.remove(&oldest);
            } else {
                break;
            }
        }
        sessions.insert(
            token.clone(),
            StoredSession {
                username: username.to_string(),
                expires_at,
                csrf: csrf.clone(),
            },
        );
        (
            token,
            AdminSession {
                username: username.to_string(),
                expires_at,
                csrf,
            },
        )
    }

    /// Resolve a cookie token to an unexpired session. Expired sessions are
    /// pruned opportunistically.
    pub(crate) fn session(&self, token: &str, now_unix: u64) -> Option<AdminSession> {
        let mut sessions = self.sessions();
        sessions.retain(|_, session| session.expires_at > now_unix);
        sessions.get(token).map(|session| AdminSession {
            username: session.username.clone(),
            expires_at: session.expires_at,
            csrf: session.csrf.clone(),
        })
    }

    /// Remove one session (logout). Returns whether it existed.
    pub(crate) fn remove_session(&self, token: &str) -> bool {
        self.sessions().remove(token).is_some()
    }

    fn sessions(&self) -> MutexGuard<'_, HashMap<String, StoredSession>> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn limiter(&self) -> MutexGuard<'_, LoginLimiter> {
        self.limiter
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
