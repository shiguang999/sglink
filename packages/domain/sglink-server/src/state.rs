// SPDX-License-Identifier: AGPL-3.0-or-later
//! 进程内共享状态：在线信令目录、中继 token
//! 表、SQLite 存储、TURN 运行时以及处理器所需的设置。

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::admin_auth::AdminAuth;
use crate::config::{Role, ServerConfig, ServerOptions};
use crate::db::{Store, StoreError};
use crate::relay::{MxpyrdRuntime, RelayHub};
use crate::resources::ResourceSampler;
use crate::signal::SignalHub;
use crate::turn::TurnRuntime;

/// 信令、管理与 Web 路由共享的可克隆句柄。
///
/// 每个 `RunningServer` 创建一个实例，因此管理监听的
/// `online_devices` 计数能看到本进程处理的 WebSocket
/// 连接（即对 `--role all` 和单监听进程是准确的；
/// 拆分为 `--role signal` + `--role admin` 的进程不共享
/// 内存在线状态，管理进程会上报 0）。
#[derive(Clone)]
pub(crate) struct AppState {
    /// 内存中的在线设备目录（信令）。
    pub(crate) signal: Arc<SignalHub>,
    /// 内存中的中继 token 表。
    pub(crate) relay: Arc<RelayHub>,
    /// 原生 mxpyrd 中继（9586/TCP）：`None` 表示未启用。与 `relay` 共享负载计数。
    pub(crate) mxpyrd: Option<Arc<MxpyrdRuntime>>,
    /// SQLite 持久化。
    pub(crate) store: Arc<Store>,
    /// 进程启动时刻，用于 `/health` 与管理统计。
    pub(crate) started_at: Instant,
    /// 进程角色，由 `/health` 回显。
    pub(crate) role: Role,
    /// 管理 API bearer token；`None` 会以 503 禁用 `/api/admin/*`。
    pub(crate) admin_token: Option<String>,
    /// 管理台账号密码登录 + Cookie 会话 + 登录失败限速（仅内存）。
    pub(crate) admin: Arc<AdminAuth>,
    /// Linux `/proc` 采样器（CPU/内存/网络/fd）；其它平台返回「未采集」。
    pub(crate) resources: Arc<ResourceSampler>,
    /// TURN 凭据运行时（密钥、URL、TTL、限速器）。
    pub(crate) turn: Arc<TurnRuntime>,
    /// 登录会话有效期。
    pub(crate) session_ttl: Duration,
    /// 旧 WS `/relay` + `/api/relay-token` 是否启用（`--legacy-relay off` 关闭后 410）。
    pub(crate) legacy_relay: bool,
}

impl AppState {
    /// 打开 SQLite 数据库并为一个服务端构建共享状态。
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
