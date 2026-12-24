// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-server` binary: 9585/TCP signaling + relay, 9588 admin placeholder,
//! 9589 web placeholder. TLS is terminated by a reverse proxy (nginx); this
//! process listens plaintext HTTP/WS.

use std::process::ExitCode;

use sglink_server::{RunningServer, ServerConfig};

const USAGE: &str = "\
SgLink server — 9585 signaling + relay, 9588 admin, 9589 web (WP4 skeleton)

USAGE:
    sglink-server [OPTIONS]

OPTIONS:
    --role <all|signal|relay|admin|web>  Listeners to start (default: all;
                                         `relay` is an alias of `signal`)
    --bind-signal <IP:PORT>              Signaling + relay listener (default: 0.0.0.0:9585)
    --bind-admin <IP:PORT>               Admin placeholder listener (default: 0.0.0.0:9588)
    --bind-web <IP:PORT>                 Web placeholder listener (default: 0.0.0.0:9589)
    --relay-token-ttl-secs <SECS>        Relay token lifetime (default: 30)
    --relay-pair-timeout-secs <SECS>     First relay client's wait for the second (default: 15)
    -h, --help                           Print this help
    -V, --version                        Print version

ENVIRONMENT (CLI flags take precedence over these; defaults apply when neither is set):
    SGLINK_ROLE                          all | signal | relay | admin | web
    SGLINK_BIND_SIGNAL                   default 0.0.0.0:9585
    SGLINK_BIND_ADMIN                    default 0.0.0.0:9588
    SGLINK_BIND_WEB                      default 0.0.0.0:9589
    SGLINK_RELAY_TOKEN_TTL_SECS          default 30
    SGLINK_RELAY_PAIR_TIMEOUT_SECS       default 15

TLS is terminated by nginx; this process serves plaintext HTTP/WS (GET /ws and
GET /relay?token=... on 9585/TCP). Use port 0 (e.g. 127.0.0.1:0) for an
ephemeral port; the bound addresses are printed on startup.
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

    let config = match ServerConfig::from_sources(args, |key| std::env::var(key).ok()) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("error: {error}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let server = match RunningServer::start(config).await {
        Ok(server) => server,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(1);
        }
    };

    println!("[sglink-server] role {}", server.role().as_str());
    if let Some(addr) = server.signal_addr() {
        println!(
            "[sglink-server] signal + relay listening on {addr} (ws: /ws, relay: /relay?token=..., health: /health)"
        );
    }
    if let Some(addr) = server.admin_addr() {
        println!("[sglink-server] admin placeholder listening on {addr} (/, /admin, /health)");
    }
    if let Some(addr) = server.web_addr() {
        println!("[sglink-server] web placeholder listening on {addr} (/, /app, /health)");
    }

    if let Err(error) = tokio::signal::ctrl_c().await {
        eprintln!("[sglink-server] failed to wait for Ctrl+C: {error}");
    }
    println!("[sglink-server] shutting down");
    server.shutdown().await;
    ExitCode::SUCCESS
}
