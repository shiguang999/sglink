// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared per-process state: the online signaling directory, relay token
//! table, SQLite store, TURN runtime and the settings needed by handlers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::admin_auth::AdminAuth;
use crate::config::{Role, ServerConfig, ServerOptions};
use crate::db::{Store, StoreError};
use crate::relay::{MxpyrdRuntime, RelayHub};
use crate::resources::ResourceSampler;
use crate::signal::SignalHub;
use crate::turn::TurnRuntime;

/// Cloneable handle shared by the signal, admin and web routers.
///
/// A single instance is created per `RunningServer`, so the admin listener's
/// `online_devices` counter sees the WebSocket connections handled by this
/// same process (i.e. it is accurate for `--role all` and for single-listener
/// processes; split `--role signal` + `--role admin` processes do not share
/// in-memory presence and the admin process reports 0).
#[derive(Clone)]
pub(crate) struct AppState {
    /// In-memory online-device directory (signaling).
    pub(crate) signal: Arc<SignalHub>,
    /// In-memory relay token table.
    pub(crate) relay: Arc<RelayHub>,
    /// 原生 mxpyrd 中继（9586/TCP）：`None` 表示未启用。与 `relay` 共享负载计数。
    pub(crate) mxpyrd: Option<Arc<MxpyrdRuntime>>,
    /// SQLite persistence.
    pub(crate) store: Arc<Store>,
    /// Process start instant, for `/health` and admin stats.
    pub(crate) started_at: Instant,
    /// Process role, echoed by `/health`.
    pub(crate) role: Role,
    /// Admin API bearer token; `None` disables `/api/admin/*` with 503.
    pub(crate) admin_token: Option<String>,
    /// 管理台账号密码登录 + Cookie 会话 + 登录失败限速（仅内存）。
    pub(crate) admin: Arc<AdminAuth>,
    /// Linux `/proc` 采样器（CPU/内存/网络/fd）；其它平台返回「未采集」。
    pub(crate) resources: Arc<ResourceSampler>,
    /// TURN credentials runtime (secret, URLs, TTL, rate limiter).
    pub(crate) turn: Arc<TurnRuntime>,
    /// Login session lifetime.
    pub(crate) session_ttl: Duration,
    /// 旧 WS `/relay` + `/api/relay-token` 是否启用（`--legacy-relay off` 关闭后 410）。
    pub(crate) legacy_relay: bool,
}

impl AppState {
    /// Open the SQLite database and build the shared state for one server.
    pub(crate) fn new(
        config: &ServerConfig,
        options: &ServerOptions,
        started_at: Instant,
    ) -> Result<Self, StoreError> {
        let store = Store::open(&options.db_path)?;
        Ok(Self {
            signal: Arc::new(SignalHub::default()),
            relay: Arc::new(RelayHub::new(
                config.relay_token_ttl,
                config.relay_pair_timeout,
            )),
            mxpyrd: None,
            store: Arc::new(store),
            started_at,
            role: config.role,
            admin_token: options
                .admin_token
                .clone()
                .filter(|token| !token.is_empty()),
            admin: Arc::new(AdminAuth::from_options(options)),
            resources: Arc::new(ResourceSampler::new()),
            turn: Arc::new(TurnRuntime::from_options(options)),
            session_ttl: options.session_ttl,
            legacy_relay: options.legacy_relay,
        })
    }
    /// 挂上原生 mxpyrd 中继（9586/TCP）。必须在把 state 克隆进各个 router 之前调用。
    pub(crate) fn attach_mxpyrd(&mut self, runtime: Arc<MxpyrdRuntime>) {
        self.mxpyrd = Some(runtime);
    }

    /// 共享的中继负载计数（9586 的会话与 9585 的 WS 会话都计入）。
    pub(crate) fn relay_load(&self) -> Option<Arc<sglink_relay::mxpyrd::RelayLoad>> {
        self.mxpyrd
            .as_ref()
            .map(|runtime| Arc::clone(runtime.load()))
    }
}
