// SPDX-License-Identifier: AGPL-3.0-or-later
//! [`RunningServer`]: bind the listeners selected by [`Role`] and serve them
//! with graceful shutdown.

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

/// How long [`RunningServer::shutdown`] waits for the listener tasks to stop
/// before aborting them.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// Failure while binding the configured listeners.
#[derive(Debug, Error)]
pub enum ServerError {
    /// The OS refused to bind a listener (port in use, bad address, ...).
    #[error("failed to bind the {service} listener on {addr}: {source}")]
    Bind {
        /// Listener name: `signal`, `admin` or `web`.
        service: &'static str,
        /// Address that was being bound.
        addr: SocketAddr,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
    /// The bound listener did not report its local address.
    #[error("failed to read the local address of the {service} listener: {source}")]
    LocalAddr {
        /// Listener name: `signal`, `admin` or `web`.
        service: &'static str,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
    /// The SQLite database could not be opened or initialized.
    #[error("failed to open the SQLite database at {path}: {source}")]
    Database {
        /// Database path from the configuration.
        path: PathBuf,
        /// Underlying SQLite / filesystem error.
        #[source]
        source: StoreError,
    },
    /// v2 settings from the environment (used by the [`RunningServer::start`]
    /// convenience constructor) are invalid.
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

/// A running server: one listener per role, each on its own tokio task.
///
/// Dropping a `RunningServer` without calling [`RunningServer::shutdown`]
/// aborts the listener tasks.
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
    /// Bind the listeners selected by `config.role` and start serving.
    ///
    /// All listeners are bound before any task is spawned, so a bind error
    /// leaves no partially started server behind. `127.0.0.1:0` (or any
    /// `:0` address) binds an ephemeral port; the actual addresses are
    /// available through the accessors on the returned value.
    pub async fn start(config: ServerConfig) -> Result<Self, ServerError> {
        let options = ServerOptions::from_env()?;
        Self::start_with(config, options).await
    }

    /// Like [`RunningServer::start`], but takes explicit v2 [`ServerOptions`]
    /// (database path, admin token, TURN secret/URLs/TTL, session TTL) instead
    /// of reading them from the environment. This is what the binary uses and
    /// what tests should use to stay independent of process-wide variables.
    pub async fn start_with(
        config: ServerConfig,
        options: ServerOptions,
    ) -> Result<Self, ServerError> {
        Self::start_with_relay_tcp(config, options, None).await
    }

    /// Like [`RunningServer::start_with`], but also starts the **native mxpyrd
    /// relay listener** (bare TCP, mxpyrd's JSON frame protocol) when
    /// `relay_tcp` is `Some(addr)`.
    ///
    /// `None` keeps the pre-WP19a behaviour (no bare-TCP listener), so library
    /// callers and tests are unaffected; the `sglink-server` binary passes the
    /// configured address (default `0.0.0.0:9586`, `off` disables).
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

    /// Like [`RunningServer::start_with_relay_tcp`], but takes an explicit
    /// [`RelayTcp`] mode (default in the binary: [`RelayTcp::SamePort`] — mxpyrd
    /// frames multiplexed onto the 9585/TCP signaling listener).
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

    /// The role this server was started with.
    pub fn role(&self) -> Role {
        self.role
    }

    /// Actual signaling + relay listener address, if this role started it.
    pub fn signal_addr(&self) -> Option<SocketAddr> {
        self.signal_addr
    }

    /// Actual admin listener address, if this role started it.
    pub fn admin_addr(&self) -> Option<SocketAddr> {
        self.admin_addr
    }

    /// Actual web client listener address, if this role started it.
    pub fn web_addr(&self) -> Option<SocketAddr> {
        self.web_addr
    }

    /// Native mxpyrd relay (bare TCP) address, if the listener was started.
    pub fn relay_tcp_addr(&self) -> Option<SocketAddr> {
        self.relay_tcp_addr
    }

    /// SQLite database file this server opened (may be `:memory:`).
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Stop accepting connections and wait up to two seconds for the listener
    /// tasks to finish; tasks still running after that are aborted.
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
        // `into_make_service_with_connect_info` lets the TURN handler key its
        // per-IP rate limiter on the real TCP peer address.
        let make_service = router.into_make_service_with_connect_info::<SocketAddr>();
        let server = axum::serve(listener, make_service).with_graceful_shutdown(async move {
            let _ = shutdown.wait_for(|stopped| *stopped).await;
        });
        if let Err(error) = server.await {
            eprintln!("[sglink-server] {service} listener stopped with an error: {error}");
        }
    })
}
