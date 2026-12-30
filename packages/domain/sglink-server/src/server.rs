// SPDX-License-Identifier: AGPL-3.0-or-later
//! [`RunningServer`]：绑定 [`Role`] 选中的监听并为其提供服务，
//! 支持优雅关闭。

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use axum::Router;
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tower_service::Service as _;

use crate::config::{ConfigError, Role, ServerConfig, ServerOptions};
use crate::db::StoreError;
use crate::pages;
use crate::relay::MxpyrdRuntime;
use crate::signal;
use crate::state::AppState;

/// [`RunningServer::shutdown`] 在强制中止监听任务之前
/// 等待它们停止的时长。
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// 绑定已配置监听时失败。
#[derive(Debug, Error)]
pub enum ServerError {
    /// 操作系统拒绝绑定监听（端口被占用、地址无效等）。
    #[error("failed to bind the {service} listener on {addr}: {source}")]
    Bind {
        /// 监听名称：`signal`、`admin` 或 `web`。
        service: &'static str,
        /// 当时正在绑定的地址。
        addr: SocketAddr,
        /// 底层操作系统错误。
        #[source]
        source: std::io::Error,
    },
    /// 已绑定的监听未报告其本地地址。
    #[error("failed to read the local address of the {service} listener: {source}")]
    LocalAddr {
        /// 监听名称：`signal`、`admin` 或 `web`。
        service: &'static str,
        /// 底层操作系统错误。
        #[source]
        source: std::io::Error,
    },
    /// 无法打开或初始化 SQLite 数据库。
    #[error("failed to open the SQLite database at {path}: {source}")]
    Database {
        /// 配置中的数据库路径。
        path: PathBuf,
        /// 底层 SQLite / 文件系统错误。
        #[source]
        source: StoreError,
    },
    /// 从环境读取的 v2 配置（供 [`RunningServer::start`]
    /// 便捷构造函数使用）无效。
    #[error("invalid configuration: {0}")]
    Config(#[from] ConfigError),
}

/// Where（以及是否）启动原生 mxpyrd 中继（裸 TCP 帧协议）。
///
/// - [`RelayTcp::Off`]：不启动（库调用者/测试默认）。
/// - [`RelayTcp::SamePort`]：**与信令 9585/TCP 同端口复用** —— 首字节 `0x00`（mxpyrd 的
///   4 字节长度前缀高字节）分派给 mxpyrd 状态机，其余按 HTTP/WS 交给 axum（推荐；
///   对应 mxpyrd 的「9585/TCP = ID 注册 + 信令 + 自研中继」）。
/// - [`RelayTcp::Separate(addr)`]：另起一个裸 TCP 监听（旧 `--bind-relay-tcp <IP:PORT>`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayTcp {
    /// 不启动原生 mxpyrd 监听。
    Off,
    /// 复用信令监听（9585/TCP）：按首字节在 HTTP 与 mxpyrd 帧之间分流。
    SamePort,
    /// 独立的裸 TCP 监听地址。
    Separate(SocketAddr),
}

/// 正在运行的服务端：每个角色一个监听，各自运行在独立的 tokio 任务中。
///
/// 未调用 [`RunningServer::shutdown`] 就丢弃 `RunningServer`
/// 会中止监听任务。
pub struct RunningServer {
    role: Role,
    signal_addr: Option<SocketAddr>,
    admin_addr: Option<SocketAddr>,
    web_addr: Option<SocketAddr>,
    /// 原生 mxpyrd 中继（9586/TCP）监听地址；`None` 表示未启用。
    relay_tcp_addr: Option<SocketAddr>,
    db_path: PathBuf,
    shutdown_tx: Option<watch::Sender<bool>>,
    handles: Vec<JoinHandle<()>>,
}

impl fmt::Debug for RunningServer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RunningServer")
            .field("role", &self.role)
            .field("signal_addr", &self.signal_addr)
            .field("admin_addr", &self.admin_addr)
            .field("web_addr", &self.web_addr)
            .field("relay_tcp_addr", &self.relay_tcp_addr)
            .field("db_path", &self.db_path)
            .finish_non_exhaustive()
    }
}

impl RunningServer {
    /// 绑定 `config.role` 选中的监听并开始提供服务。
    ///
    /// 所有监听都在派生任务之前完成绑定，因此绑定出错时
    /// 不会留下半启动的服务端。`127.0.0.1:0`（或任何
    /// `:0` 地址）会绑定临时端口；实际地址
    /// 可通过返回值上的访问方法获取。
    pub async fn start(config: ServerConfig) -> Result<Self, ServerError> {
        let options = ServerOptions::from_env()?;
        Self::start_with(config, options).await
    }

    /// 类似 [`RunningServer::start`]，但显式接收 v2 [`ServerOptions`]
    /// （数据库路径、管理 token、TURN 密钥/URL/TTL、会话 TTL），而不是
    /// 从环境读取。二进制使用此入口，测试也应用它来
    /// 避免受进程级变量影响。
    pub async fn start_with(
        config: ServerConfig,
        options: ServerOptions,
    ) -> Result<Self, ServerError> {
        Self::start_with_relay_tcp(config, options, None).await
    }

    /// 类似 [`RunningServer::start_with`]，但还会启动 **原生 mxpyrd
    /// 中继监听**（裸 TCP，mxpyrd 的 JSON 帧协议），前提是
    /// `relay_tcp` 为 `Some(addr)`。
    ///
    /// `None` 不启动裸 TCP 监听（库调用方与测试不受影响）；`sglink-server`
    /// 二进制传入配置地址（默认 `0.0.0.0:9586`，`off` 关闭）。
    pub async fn start_with_relay_tcp(
        config: ServerConfig,
        options: ServerOptions,
        relay_tcp: Option<SocketAddr>,
    ) -> Result<Self, ServerError> {
        let mode = match relay_tcp {
            Some(addr) => RelayTcp::Separate(addr),
            None => RelayTcp::Off,
        };
        Self::start_with_relay_tcp_mode(config, options, mode).await
    }

    /// 类似 [`RunningServer::start_with_relay_tcp`]，但显式接收
    /// [`RelayTcp`] 模式（二进制默认：[`RelayTcp::SamePort`] ——
    /// mxpyrd 帧复用到 9585/TCP 信令监听上）。
    pub async fn start_with_relay_tcp_mode(
        config: ServerConfig,
        options: ServerOptions,
        relay_tcp: RelayTcp,
    ) -> Result<Self, ServerError> {
        let started_at = Instant::now();
        let state = AppState::new(&config, &options, started_at).map_err(|source| {
            ServerError::Database {
                path: options.db_path.clone(),
                source,
            }
        })?;
        let (signal_on, admin_on, web_on) = config.role.listeners();

        // 先绑监听（全部 bind 成功才 spawn 任务，避免半启动）。
        let signal_listener = if signal_on {
            Some(bind("signal", config.bind_signal).await?)
        } else {
            None
        };
        let admin_listener = if admin_on {
            Some(bind("admin", config.bind_admin).await?)
        } else {
            None
        };
        let web_listener = if web_on {
            Some(bind("web", config.bind_web).await?)
        } else {
            None
        };

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut handles = Vec::new();
        let mut signal_addr = None;
        let mut admin_addr = None;
        let mut web_addr = None;

        let mut state = state;
        let mut relay_tcp_addr = None;
        let mut mxpyrd_same_port: Option<std::sync::Arc<MxpyrdRuntime>> = None;
        let max_sessions = std::env::var("SGLINK_RELAY_MAX_SESSIONS")
            .ok()
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if signal_on {
            match relay_tcp {
                RelayTcp::SamePort => {
                    let addr = signal_listener
                        .as_ref()
                        .map(|(_, addr)| *addr)
                        .expect("signal listener was bound because signal_on");
                    let runtime =
                        std::sync::Arc::new(MxpyrdRuntime::without_listener(max_sessions, addr));
                    relay_tcp_addr = Some(addr);
                    state.attach_mxpyrd(std::sync::Arc::clone(&runtime));
                    mxpyrd_same_port = Some(runtime);
                }
                RelayTcp::Separate(addr) => {
                    let runtime = MxpyrdRuntime::spawn(addr, max_sessions).map_err(|source| {
                        ServerError::Bind {
                            service: "relay-tcp",
                            addr,
                            source,
                        }
                    })?;
                    relay_tcp_addr = Some(runtime.addr());
                    state.attach_mxpyrd(std::sync::Arc::new(runtime));
                }
                RelayTcp::Off => {}
            }
        }

        if let Some((listener, addr)) = signal_listener {
            let router = signal::router(state.clone());
            match mxpyrd_same_port {
                Some(runtime) => handles.push(spawn_signal_multiplex_listener(
                    listener,
                    router,
                    runtime,
                    shutdown_rx.clone(),
                )),
                None => handles.push(spawn_listener(
                    "signal",
                    listener,
                    router,
                    shutdown_rx.clone(),
                )),
            }
            signal_addr = Some(addr);
        }
        if let Some((listener, addr)) = admin_listener {
            let router = pages::admin_router(state.clone());
            handles.push(spawn_listener(
                "admin",
                listener,
                router,
                shutdown_rx.clone(),
            ));
            admin_addr = Some(addr);
        }
        if let Some((listener, addr)) = web_listener {
            let router = pages::web_router(state.clone());
            handles.push(spawn_listener("web", listener, router, shutdown_rx.clone()));
            web_addr = Some(addr);
        }

        Ok(Self {
            role: config.role,
            signal_addr,
            admin_addr,
            web_addr,
            relay_tcp_addr,
            db_path: options.db_path,
            shutdown_tx: Some(shutdown_tx),
            handles,
        })
    }

    /// 启动本服务端时使用的角色。
    pub fn role(&self) -> Role {
        self.role
    }

    /// 实际的信令 + 中继监听地址（若本角色启动了它）。
    pub fn signal_addr(&self) -> Option<SocketAddr> {
        self.signal_addr
    }

    /// 实际的管理监听地址（若本角色启动了它）。
    pub fn admin_addr(&self) -> Option<SocketAddr> {
        self.admin_addr
    }

    /// 实际的 Web 客户端监听地址（若本角色启动了它）。
    pub fn web_addr(&self) -> Option<SocketAddr> {
        self.web_addr
    }

    /// 原生 mxpyrd 中继（裸 TCP）地址（若该监听已启动）。
    pub fn relay_tcp_addr(&self) -> Option<SocketAddr> {
        self.relay_tcp_addr
    }

    /// 本服务端打开的 SQLite 数据库文件（可能是 `:memory:`）。
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// 停止接受连接，并最多等待两秒让监听任务结束；
    /// 超时仍未结束的任务会被中止。
    pub async fn shutdown(mut self) {
        if let Some(shutdown_tx) = self.shutdown_tx.take() {
            let _ = shutdown_tx.send(true);
        }
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        for mut handle in self.handles.drain(..) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if tokio::time::timeout(remaining, &mut handle).await.is_err() {
                handle.abort();
            }
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if let Some(shutdown_tx) = self.shutdown_tx.take() {
            let _ = shutdown_tx.send(true);
        }
        for handle in &self.handles {
            handle.abort();
        }
    }
}

async fn bind(
    service: &'static str,
    addr: SocketAddr,
) -> Result<(TcpListener, SocketAddr), ServerError> {
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|source| ServerError::Bind {
            service,
            addr,
            source,
        })?;
    let local_addr = listener
        .local_addr()
        .map_err(|source| ServerError::LocalAddr { service, source })?;
    Ok((listener, local_addr))
}

/// 9585/TCP 同端口复用：接受连接 → 首字节 `0x00` 交给 mxpyrd，其余交 axum（HTTP/WS）。
///
/// mxpyrd 帧是「4 字节大端长度前缀 + JSON」，长度 ≤ 64 KiB → 首字节恒为 `0x00`；
/// HTTP 请求方法首字母是 ASCII 字母，两者不会混淆。
fn spawn_signal_multiplex_listener(
    listener: TcpListener,
    router: Router,
    runtime: std::sync::Arc<MxpyrdRuntime>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = async { let _ = shutdown.wait_for(|stopped| *stopped).await; } => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, addr)) => {
                            let router = router.clone();
                            let runtime = std::sync::Arc::clone(&runtime);
                            tokio::spawn(dispatch_signal_connection(stream, addr, router, runtime));
                        }
                        Err(error) => {
                            eprintln!("[sglink-server] signal accept failed: {error}");
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    }
                }
            }
        }
    })
}

async fn dispatch_signal_connection(
    stream: tokio::net::TcpStream,
    addr: SocketAddr,
    router: Router,
    runtime: std::sync::Arc<MxpyrdRuntime>,
) {
    let mut first = [0u8; 1];
    let is_mxpyrd =
        match tokio::time::timeout(Duration::from_secs(10), stream.peek(&mut first)).await {
            Ok(Ok(1)) => first[0] == 0x00,
            _ => false,
        };
    if is_mxpyrd {
        // mxpyrd 状态机是阻塞 std::net API：转成 std 流交给 blocking 线程。
        let Ok(std_stream) = stream.into_std() else {
            return;
        };
        let _ = std_stream.set_nonblocking(false);
        let _ = std_stream.set_read_timeout(Some(Duration::from_secs(20)));
        let _ = std_stream.set_nodelay(true);
        let relay = std::sync::Arc::clone(runtime.relay());
        let _ = tokio::task::spawn_blocking(move || relay.handle(std_stream)).await;
        return;
    }

    // HTTP / WebSocket：用 hyper 逐连接服务（与 axum::serve 相同的 auto builder +
    // upgrades；axum 的 ConnectInfo 由我们手工塞进 request extensions）。
    let io = hyper_util::rt::TokioIo::new(stream);
    let service =
        hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
            let mut router = router.clone();
            req.extensions_mut()
                .insert(axum::extract::ConnectInfo(addr));
            async move { router.call(req).await }
        });
    let _ = hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new())
        .serve_connection_with_upgrades(io, service)
        .await;
}

fn spawn_listener(
    service: &'static str,
    listener: TcpListener,
    router: Router,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        // `into_make_service_with_connect_info` 让 TURN 处理器能以真实 TCP
        // 对端地址作为按 IP 限速器的键。
        let make_service = router.into_make_service_with_connect_info::<SocketAddr>();
        let server = axum::serve(listener, make_service).with_graceful_shutdown(async move {
            let _ = shutdown.wait_for(|stopped| *stopped).await;
        });
        if let Err(error) = server.await {
            eprintln!("[sglink-server] {service} listener stopped with an error: {error}");
        }
    })
}
