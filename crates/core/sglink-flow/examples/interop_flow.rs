// SPDX-License-Identifier: AGPL-3.0-or-later
//! `interop_flow` — end-to-end `FlowClient` + `RunningServer` interop against a
//! **real coturn** (L2 STUN and L4 TURN), exercising the same path as
//! production: `/ws` signaling → `POST /api/turn-credentials` (REST HMAC-SHA1
//! credentials from `SGLINK_TURN_SECRET`) → `RtcConfig::l4_url` (`Relay`
//! policy) → real TURN allocation/channel → DataChannel.
//!
//! The in-process `RunningServer` binds an ephemeral 127.0.0.1 TCP port
//! (`Role::Signal`, `:memory:` DB) and is configured with the same shared
//! secret as coturn's `static-auth-secret`. Nothing is written to disk.
//!
//! Usage:
//!
//! ```text
//! # L2: force P2P, real STUN on 19585/UDP
//! cargo run -p sglink-flow --example interop_flow -- \
//!     l2 --stun 127.0.0.1:19585
//!
//! # L4: disable P2P/L3, TURN credentials from the server; A uses the URL
//! # returned by /api/turn-credentials, B overrides with a second coturn
//! # instance (required for relay-only ↔ relay-only with multiplex-peer).
//! cargo run -p sglink-flow --example interop_flow -- \
//!     l4 --turn-url-a 'turn:127.0.0.1:19585?transport=udp' \
//!        --turn-url-b 'turn:127.0.0.1:19595?transport=udp' \
//!        --turn-secret "$(cat /tmp/coturn-interop/turn-secret.txt)"
//! ```
//!
//! `scripts/interop-stun-turn/run.sh` starts coturn and runs both examples.

use std::path::PathBuf;
use std::time::Duration;

use sglink_connect::{ConnectConfig, Level};
use sglink_flow::{Connection, Endpoint, FlowConfig, Message};
use sglink_rtc::RtcConfig;
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};

const USAGE: &str = "\
interop_flow — FlowClient end-to-end interop against a real coturn (in-process RunningServer)

USAGE:
    interop_flow l2 --stun <HOST:PORT> [OPTIONS]
    interop_flow l4 --turn-url-a <URL> --turn-secret <SECRET> [--turn-url-b <URL>] [OPTIONS]

OPTIONS:
    --timeout <SECS>       Per-attempt/recv timeout in seconds (default: 25)
    --turn-url-b <URL>     TURN URL for bob only (default: same as --turn-url-a)
    -h, --help             Print this help

l2:  force Level::P2p; both peers use RtcConfig::l2_url(stun:<HOST:PORT>)
l4:  disable P2p + TcpRelay; alice uses the URL returned by
     POST /api/turn-credentials, bob overrides FlowConfig::turn_url (--turn-url-b)
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    L2,
    L4,
}

#[derive(Debug, Clone)]
struct Args {
    mode: Mode,
    stun: String,
    turn_url_a: String,
    turn_url_b: String,
    turn_secret: String,
    timeout: Duration,
}

fn parse_args() -> Result<Args, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() || argv.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        std::process::exit(0);
    }
    let mode = match argv[0].as_str() {
        "l2" => Mode::L2,
        "l4" => Mode::L4,
        other => return Err(format!("unknown subcommand {other:?} (expected l2|l4)")),
    };
    let mut args = Args {
        mode,
        stun: String::new(),
        turn_url_a: String::new(),
        turn_url_b: String::new(),
        turn_secret: String::new(),
        timeout: Duration::from_secs(25),
    };
    let mut i = 1;
    while i < argv.len() {
        let key = argv[i].as_str();
        let value = argv
            .get(i + 1)
            .ok_or_else(|| format!("missing value for {key}"))?
            .clone();
        match key {
            "--stun" => args.stun = value,
            "--turn-url-a" => args.turn_url_a = value,
            "--turn-url-b" => args.turn_url_b = value,
            "--turn-secret" => args.turn_secret = value,
            "--timeout" => {
                args.timeout = Duration::from_secs(
                    value
                        .parse::<u64>()
                        .map_err(|e| format!("bad --timeout {value:?}: {e}"))?,
                )
            }
            other => return Err(format!("unknown option {other:?}")),
        }
        i += 2;
    }
    match args.mode {
        Mode::L2 => {
            if args.stun.is_empty() {
                return Err("l2: --stun <HOST:PORT> is required".to_owned());
            }
        }
        Mode::L4 => {
            if args.turn_url_a.is_empty() || args.turn_secret.is_empty() {
                return Err("l4: --turn-url-a and --turn-secret are required".to_owned());
            }
            if args.turn_url_b.is_empty() {
                args.turn_url_b = args.turn_url_a.clone();
            }
        }
    }
    Ok(args)
}

async fn run(args: &Args) -> Result<(), String> {
    let mode_label = match args.mode {
        Mode::L2 => "FLOW-L2-STUN",
        Mode::L4 => "FLOW-L4-TURN",
    };
    println!(
        "[interop-flow] mode={mode_label} timeout={:?}",
        args.timeout
    );

    // In-process signaling server on an ephemeral loopback TCP port.
    let config = ServerConfig {
        role: Role::Signal,
        bind_signal: "127.0.0.1:0".parse().expect("valid bind address"),
        ..Default::default()
    };
    let options = match args.mode {
        Mode::L2 => ServerOptions {
            db_path: PathBuf::from(":memory:"),
            ..Default::default()
        },
        Mode::L4 => ServerOptions {
            db_path: PathBuf::from(":memory:"),
            turn_secret: Some(args.turn_secret.clone()),
            turn_urls: vec![args.turn_url_a.clone()],
            ..Default::default()
        },
    };
    let server = RunningServer::start_with(config, options)
        .await
        .map_err(|e| format!("start in-process sglink-server: {e}"))?;
    let addr = server.signal_addr().expect("signal listener bound");
    println!("[interop-flow] in-process RunningServer on {addr}");

    let (alice_config, bob_config) = match args.mode {
        Mode::L2 => {
            let rtc = RtcConfig::l2_url(format!("stun:{}", args.stun))
                .with_udp_addrs(["127.0.0.1:0".to_owned()]);
            let base = FlowConfig::default()
                .with_connect_config(
                    ConnectConfig::new()
                        .force(Level::P2p)
                        .with_timeout(Level::P2p, args.timeout),
                )
                .with_udp_addrs(["127.0.0.1:0"])
                .with_l2_rtc(rtc);
            (base.clone(), base)
        }
        Mode::L4 => {
            let base = FlowConfig::default()
                .with_connect_config(
                    ConnectConfig::new()
                        .disable(Level::P2p)
                        .disable(Level::TcpRelay)
                        .with_timeout(Level::Turn, args.timeout),
                )
                .with_udp_addrs(["127.0.0.1:0"]);
            // alice: no turn_url override -> uses urls from /api/turn-credentials
            // (server configured with --turn-url-a).
            let alice = base.clone();
            let bob = base.with_turn_url(args.turn_url_b.clone());
            (alice, bob)
        }
    };

    let mut alice = Endpoint::new(addr.to_string(), "alice")
        .with_config(alice_config)
        .connect()
        .await
        .map_err(|e| format!("alice register: {e}"))?;
    let mut bob = Endpoint::new(addr.to_string(), "bob")
        .with_config(bob_config)
        .connect()
        .await
        .map_err(|e| format!("bob register: {e}"))?;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let mut a: Connection = match a {
        Ok(conn) => conn,
        Err(err) => {
            if let Some(report) = err.connect_report() {
                println!(
                    "[interop-flow] alice report: {}",
                    report.to_json().unwrap_or_default()
                );
            }
            return Err(format!("alice connect_peer: {err}"));
        }
    };
    let mut b: Connection = match b {
        Ok(conn) => conn,
        Err(err) => {
            if let Some(report) = err.connect_report() {
                println!(
                    "[interop-flow] bob report: {}",
                    report.to_json().unwrap_or_default()
                );
            }
            return Err(format!("bob connect_peer: {err}"));
        }
    };

    let want = match args.mode {
        Mode::L2 => Level::P2p,
        Mode::L4 => Level::Turn,
    };
    for (name, conn) in [("alice", &a), ("bob", &b)] {
        if conn.level() != want {
            return Err(format!(
                "{name}: expected level {want:?}, got {:?} ({})",
                conn.level(),
                conn.transport_label()
            ));
        }
        println!(
            "[interop-flow] {name}: level={:?} transport_label={:?} is_rtc={} is_relay={}",
            conn.level(),
            conn.transport_label(),
            conn.is_rtc(),
            conn.is_relay()
        );
    }

    for (name, client) in [("alice", &alice), ("bob", &bob)] {
        let report = client
            .last_report()
            .ok_or_else(|| format!("{name}: no connect report"))?;
        println!(
            "[interop-flow] {name}: final_level={:?} attempts={} elapsed_ms={} report={}",
            report.final_level,
            report.attempts.len(),
            report.elapsed_ms,
            report.to_json().unwrap_or_default()
        );
        if report.final_level != Some(want) {
            return Err(format!(
                "{name}: report final_level={:?}",
                report.final_level
            ));
        }
    }

    if args.mode == Mode::L4 {
        for (name, client) in [("alice", &alice), ("bob", &bob)] {
            let creds = client
                .last_turn_credentials()
                .await
                .ok_or_else(|| format!("{name}: no TURN credentials observed"))?;
            if !creds.username.ends_with(&format!(":{name}")) || creds.password.is_empty() {
                return Err(format!(
                    "{name}: unexpected TURN credentials username={:?} (password empty={})",
                    creds.username,
                    creds.password.is_empty()
                ));
            }
            println!(
                "[interop-flow] {name}: /api/turn-credentials username={} password_len={} urls={:?} ttl={:?}",
                creds.username,
                creds.password.len(),
                creds.urls,
                creds.ttl
            );
        }
    }

    // DataChannel over the negotiated path: text + binary both ways.
    a.send_text("hello-flow-A")
        .await
        .map_err(|e| format!("alice send_text: {e}"))?;
    let got = b
        .recv_timeout(args.timeout)
        .await
        .map_err(|e| format!("bob recv text: {e}"))?;
    if got != Some(Message::Text("hello-flow-A".to_owned())) {
        return Err(format!("bob: unexpected text message {got:?}"));
    }
    println!("[interop-flow] alice -> bob text ok");

    b.send_text("hello-flow-B")
        .await
        .map_err(|e| format!("bob send_text: {e}"))?;
    let got = a
        .recv_timeout(args.timeout)
        .await
        .map_err(|e| format!("alice recv text: {e}"))?;
    if got != Some(Message::Text("hello-flow-B".to_owned())) {
        return Err(format!("alice: unexpected text message {got:?}"));
    }
    println!("[interop-flow] bob -> alice text ok");

    a.send_bytes(&[0, 1, 2, 255])
        .await
        .map_err(|e| format!("alice send_bytes: {e}"))?;
    let got = b
        .recv_timeout(args.timeout)
        .await
        .map_err(|e| format!("bob recv bytes: {e}"))?;
    if got != Some(Message::Bytes(vec![0, 1, 2, 255])) {
        return Err(format!("bob: unexpected binary message {got:?}"));
    }
    b.send_bytes(&[9, 8, 7])
        .await
        .map_err(|e| format!("bob send_bytes: {e}"))?;
    let got = a
        .recv_timeout(args.timeout)
        .await
        .map_err(|e| format!("alice recv bytes: {e}"))?;
    if got != Some(Message::Bytes(vec![9, 8, 7])) {
        return Err(format!("alice: unexpected binary message {got:?}"));
    }
    println!("[interop-flow] binary both ways ok");

    a.close().await.map_err(|e| format!("alice close: {e}"))?;
    b.close().await.map_err(|e| format!("bob close: {e}"))?;
    alice
        .close()
        .await
        .map_err(|e| format!("alice signal close: {e}"))?;
    bob.close()
        .await
        .map_err(|e| format!("bob signal close: {e}"))?;
    server.shutdown().await;

    println!(
        "[interop-flow] RESULT mode={mode_label} ok=true level={want:?} text_roundtrip=true binary_roundtrip=true"
    );
    Ok(())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("[interop-flow] FAIL: {err}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(err) = run(&args).await {
        eprintln!("[interop-flow] FAIL: {err}");
        std::process::exit(1);
    }
}
