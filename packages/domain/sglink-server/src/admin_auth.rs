// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理控制台认证：来自环境的账号/密码登录、
//! 绑定 CSRF token 的内存 Cookie 会话，以及登录失败
//! 限速器。这里的一切都保存在进程内存中；重启会丢弃会话
//! 和失败计数（与永不过期的 bearer token 采用同一模型）。
//!
//! 凭据绝不写入 SQLite、不通过 API 返回，也不记录到日志。
//! 密码以 SHA-256 摘要保存，每次比较都使用
//! [`crate::api::constant_time_eq`]；用户名也按同样方式哈希，
//! 因此其长度也不会泄露。这里 SHA-256 仅作为定长
//! 比较键使用，而不是用于静态存储的密码 KDF。

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::api;
use crate::config::{DEFAULT_ADMIN_SESSION_TTL_SECS, ServerOptions};

/// 管理会话 Cookie 的名称（`HttpOnly; SameSite=Strict; Path=/`）。
pub(crate) const ADMIN_SESSION_COOKIE: &str = "sglink_admin_session";
/// [`LOGIN_FAILURE_WINDOW`] 内每个来源 IP 允许的失败登录次数。
pub(crate) const LOGIN_FAILURE_LIMIT_PER_IP: usize = 5;
/// [`LOGIN_FAILURE_WINDOW`] 内所有来源允许的失败登录总次数。
pub(crate) const LOGIN_FAILURE_LIMIT_GLOBAL: usize = 20;
/// 登录失败的滑动窗口（因此也是使窗口超过上限的
/// 最新一次失败之后的锁定持续时间）。
pub(crate) const LOGIN_FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);
/// 同时存储的 Cookie 会话数上限（最早过期的会被淘汰）。
const MAX_ADMIN_SESSIONS: usize = 128;

/// 一个已认证的控制台会话（不包含 Cookie token）。
#[derive(Debug, Clone)]
pub(crate) struct AdminSession {
    /// 控制台中显示的登录名。
    pub username: String,
    /// 会话失效时的 Unix 秒时间戳。
    pub expires_at: u64,
    /// 每个会话的 CSRF token（Cookie 认证的写请求必须携带）。
    pub csrf: String,
}

#[derive(Debug, Clone)]
struct StoredSession {
    username: String,
    expires_at: u64,
    csrf: String,
}

/// 管理控制台的登录失败计数器。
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

    /// 直到给定队列降到 `limit` 以下所需的秒数。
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
        // 限制内存：只需保留足够多的条目来判断何时降到
        // 上限以下，但为并发尝试留一点余量。
        while queue.len() > LOGIN_FAILURE_LIMIT_PER_IP * 2 {
            queue.pop_front();
        }
        self.global.push_back(now);
        while self.global.len() > LOGIN_FAILURE_LIMIT_GLOBAL * 2 {
            self.global.pop_front();
        }
    }
}

/// 供风控页面使用的登录保护计数器快照。
#[derive(Debug, Clone)]
pub(crate) struct LoginProtection {
    /// 窗口内所有来源记录的失败次数。
    pub failures_in_window: usize,
    /// 当前超过单 IP 上限的来源 IP。
    pub locked_ips: usize,
}

/// 一个服务端进程的管理登录/会话状态。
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
    /// 根据解析后的服务端配置构建登录状态。仅当用户名和密码
    /// 都非空时才启用密码登录。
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

    /// 是否配置了账号/密码登录（以及 Cookie 会话）。
    pub(crate) fn password_login_enabled(&self) -> bool {
        self.username.is_some() && self.password_hash.is_some()
    }

    /// 控制台 Cookie 会话的有效期。
    pub(crate) fn session_ttl(&self) -> Duration {
        self.session_ttl
    }

    /// 校验用户名/密码对。两次比较总会全部执行。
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

    /// 仅重新校验密码，用于敏感操作（导出/清理）。
    /// 未配置密码登录时返回 `false`。
    pub(crate) fn verify_password(&self, password: &str) -> bool {
        let Some(expected_hash) = &self.password_hash else {
            return false;
        };
        api::constant_time_eq(&sha256(password.as_bytes()), expected_hash)
    }

    /// `ip` 当前的登录尝试是否被允许；若不允许，
    /// 还要返回会被阻止多久。
    pub(crate) fn login_retry_after(&self, ip: IpAddr, now: Instant) -> Option<Duration> {
        self.limiter().retry_after(ip, now)
    }

    /// 记录一次来自 `ip` 的失败登录尝试。
    pub(crate) fn record_login_failure(&self, ip: IpAddr, now: Instant) {
        self.limiter().record_failure(ip, now);
    }

    /// 登录保护计数器的快照。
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

    /// 为 `username` 创建会话，返回（不透明的 Cookie token，
    /// 会话视图）。CSRF token 按会话生成。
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

    /// 把 Cookie token 解析为未过期的会话。过期的会话会被
    /// 顺带清理。
    pub(crate) fn session(&self, token: &str, now_unix: u64) -> Option<AdminSession> {
        let mut sessions = self.sessions();
        sessions.retain(|_, session| session.expires_at > now_unix);
        sessions.get(token).map(|session| AdminSession {
            username: session.username.clone(),
            expires_at: session.expires_at,
            csrf: session.csrf.clone(),
        })
    }

    /// 移除一个会话（登出）。返回其此前是否存在。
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
