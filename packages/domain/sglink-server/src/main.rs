// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-server` binary: 9585/TCP signaling + relay + account/device/TURN
//! APIs, 9588 admin API + console, 9589 web client. TLS is terminated by
//! a reverse proxy (nginx); this process listens plaintext HTTP/WS.

use std::process::ExitCode;

use sglink_server::{RelayTcp, RunningServer, ServerOptions};

const USAGE: &str = "\
SgLink server v2 — 9585 signaling + relay + APIs, 9588 admin, 9589 web

USAGE:
    sglink-server [OPTIONS]

OPTIONS:
    --role <all|signal|relay|admin|web>  Listeners to start (default: all;
                                         `relay` is an alias of `signal`)
    --bind-signal <IP:PORT>              Signaling + relay listener (default: 0.0.0.0:9585)
    --bind-admin <IP:PORT>               Admin console + API listener (default: 0.0.0.0:9588)
    --bind-web <IP:PORT>                 Web client listener (default: 0.0.0.0:9589)
    --relay-token-ttl-secs <SECS>        Relay token lifetime (default: 30)
    --relay-pair-timeout-secs <SECS>     First relay client's wait for the second (default: 15)
    --bind-relay-tcp <same|IP:PORT|off>  Native mxpyrd relay: `same` = multiplex on the signal port
                                         9585/TCP (default; mxpyrd frames by first byte 0x00),
                                         `IP:PORT` = separate bare-TCP listener, `off` = disabled
    --db <PATH>                          SQLite database file (default: sglink.db; `:memory:` supported)
    --legacy-relay <on|off>              Old WebSocket /relay + /api/relay-token (default: on; off => 410 Gone)
    --turn-urls <CSV>                    Comma-separated TURN URLs (default: turn:9585?transport=udp)
    --turn-ttl-secs <SECS>               Default TURN credential TTL, 1-3600 (default: 600)
    --session-ttl-secs <SECS>            Login session lifetime (default: 2592000 = 30 days)
    -h, --help                           Print this help
    -V, --version                        Print version

ENVIRONMENT (CLI flags take precedence over these; defaults apply when neither is set):
    SGLINK_ROLE                          all | signal | relay | admin | web
    SGLINK_BIND_SIGNAL                   default 0.0.0.0:9585
    SGLINK_BIND_ADMIN                    default 0.0.0.0:9588
    SGLINK_BIND_WEB                      default 0.0.0.0:9589
    SGLINK_RELAY_TOKEN_TTL_SECS          default 30
    SGLINK_RELAY_PAIR_TIMEOUT_SECS       default 15
    SGLINK_BIND_RELAY_TCP                default `same` (multiplex on 9585/TCP); `off` disables; or IP:PORT
    SGLINK_DB_PATH                       default sglink.db (parent directories are created)
    SGLINK_LEGACY_RELAY                  on | off (default on; off disables the old WS /relay path)
    SGLINK_TURN_URLS                     comma-separated stun:/turn:/turns: URLs, default turn:9585?transport=udp
    SGLINK_TURN_TTL_SECS                 default 600 (1-3600)
    SGLINK_SESSION_TTL_SECS              default 2592000 (30 days)
    SGLINK_ADMIN_TOKEN                   bearer token for /api/admin/* on 9588 (scripts/CI)
    SGLINK_ADMIN_USERNAME                console login username (needs SGLINK_ADMIN_PASSWORD too)
    SGLINK_ADMIN_PASSWORD                console login password (memory only; not trimmed)
    SGLINK_ADMIN_SESSION_TTL_SECS        console cookie session TTL, 1-604800 (default 28800 = 8h)
    SGLINK_TURN_SECRET                   coturn REST shared secret; unset => 503 turn_disabled

Secrets are read from the environment only (never from argv) so they do not
show up in the process list.

TLS is terminated by nginx; this process serves plaintext HTTP/WS (GET /ws and
GET /relay?token=... on 9585/TCP; /api/auth/*, /api/devices*, /api/turn-credentials
and /api/relay-token on 9585; /, /admin and /api/admin/* on 9588). Use port 0
(e.g. 127.0.0.1:0) for an ephemeral port; the bound addresses are printed on
startup.
";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("sglink-server {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    let relay_tcp = match relay_tcp_mode(&args) {
        Ok(addr) => addr,
        Err(message) => {
            eprintln!("error: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let (config, options) = match ServerOptions::from_sources(args, |key| std::env::var(key).ok()) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("error: {error}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let db_path = options.db_path.display().to_string();
    let admin_enabled = options.admin_token.is_some();
    let admin_password_login = options
        .admin_username
        .as_deref()
        .is_some_and(|username| !username.trim().is_empty())
        && options
            .admin_password
            .as_deref()
            .is_some_and(|password| !password.is_empty());
    if !admin_password_login
        && (options.admin_username.is_some() || options.admin_password.is_some())
    {
        println!(
            "[sglink-server] admin console password login disabled: set both SGLINK_ADMIN_USERNAME and SGLINK_ADMIN_PASSWORD"
        );
    }
    let turn_enabled = options.turn_secret.is_some();

    let server = match RunningServer::start_with_relay_tcp_mode(config, options, relay_tcp).await {
        Ok(server) => server,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(1);
        }
    };

    println!("[sglink-server] role {}", server.role().as_str());
    println!("[sglink-server] sqlite database: {db_path}");
    if let Some(addr) = server.signal_addr() {
        println!(
            "[sglink-server] signal + relay listening on {addr} (ws: /ws, relay: /relay?token=..., auth: /api/auth/*, devices: /api/devices*, turn: /api/turn-credentials [{}], health: /health)",
            if turn_enabled {
                "enabled"
            } else {
                "disabled: set SGLINK_TURN_SECRET"
            }
        );
    }
    if let Some(addr) = server.admin_addr() {
        println!(
            "[sglink-server] admin console + API listening on {addr} (/, /admin, /admin/assets/*, /api/admin/*, /health) — console password login: {}, bearer token: {}",
            if admin_password_login {
                "enabled"
            } else {
                "disabled (set SGLINK_ADMIN_USERNAME + SGLINK_ADMIN_PASSWORD)"
            },
            if admin_enabled {
                "enabled"
            } else {
                "disabled (set SGLINK_ADMIN_TOKEN)"
            }
        );
        if !admin_enabled && !admin_password_login {
            println!(
                "[sglink-server] admin API disabled: set SGLINK_ADMIN_TOKEN or SGLINK_ADMIN_USERNAME + SGLINK_ADMIN_PASSWORD"
            );
        }
    }
    if let Some(addr) = server.relay_tcp_addr() {
        println!(
            "[sglink-server] native mxpyrd relay on {addr} (same port as signaling; first byte 0x00 = mxpyrd frame, else HTTP/WS)"
        );
    }
    if let Some(addr) = server.web_addr() {
        println!(
            "[sglink-server] web client listening on {addr} (/, /app, /app.js, /app.css, /favicon.svg, /health)"
        );
    }

    if let Err(error) = tokio::signal::ctrl_c().await {
        eprintln!("[sglink-server] failed to wait for Ctrl+C: {error}");
    }
    println!("[sglink-server] shutting down");
    server.shutdown().await;
    ExitCode::SUCCESS
}

/// 解析 `--bind-relay-tcp` / `SGLINK_BIND_RELAY_TCP`：
/// `same`（默认）= 复用信令监听 9585/TCP；`off`/空 = 关闭；`IP:PORT` = 独立裸 TCP 监听。
fn relay_tcp_mode(args: &[String]) -> Result<RelayTcp, String> {
    const DEFAULT: &str = "same";
    let mut value: Option<String> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(rest) = arg.strip_prefix("--bind-relay-tcp=") {
            value = Some(rest.to_string());
        } else if arg == "--bind-relay-tcp" {
            match iter.next() {
                Some(next) => value = Some(next.clone()),
                None => {
                    return Err("--bind-relay-tcp needs a value (same | IP:PORT | off)".to_string());
                }
            }
        }
    }
    let raw = value
        .or_else(|| std::env::var("SGLINK_BIND_RELAY_TCP").ok())
        .unwrap_or_else(|| DEFAULT.to_string());
    let raw = raw.trim();
    if raw.eq_ignore_ascii_case("off") || raw.eq_ignore_ascii_case("none") {
        return Ok(RelayTcp::Off);
    }
    if raw.is_empty() || raw.eq_ignore_ascii_case("same") || raw.eq_ignore_ascii_case("signal") {
        return Ok(RelayTcp::SamePort);
    }
    raw.parse::<std::net::SocketAddr>()
        .map(RelayTcp::Separate)
        .map_err(|error| format!("invalid --bind-relay-tcp {raw:?}: {error}"))
}
