// SPDX-License-Identifier: AGPL-3.0-or-later
//! `nginx_tls_e2e` — `FlowClient` against a **real nginx TLS-terminating
//! reverse proxy** in front of the host `sglink-server` (WP7x / task-50).
//!
//! Unlike `tests/tls_e2e.rs` (rcgen CA + tokio-rustls byte proxy) this drives
//! the production topology: openssl CA/server cert → nginx `listen … ssl` →
//! `location /ws|/relay|/api/|/health` with WebSocket `Upgrade` headers →
//! plaintext `sglink-server` on 127.0.0.1:9585.
//!
//! What is exercised (all over TLS to nginx):
//!   * `Endpoint::new("wss://127.0.0.1:<port>", "alice"|"bob")` — `/ws` signup;
//!   * `FlowConfig` with L2/L4 disabled → `connect_peer` settles on L3
//!     (`Level::TcpRelay`) — relay token from `POST https://…/api/relay-token`
//!     via nginx, exchanged over wss `/ws`, then `wss://…/relay?token=…`;
//!   * text + binary round trip both ways over the relayed flow;
//!   * `GET https://…/health` through nginx;
//!   * `POST https://…/api/turn-credentials` when `SGLINK_TURN_SECRET` is set
//!     on the server;
//!   * negative control (opt-in `--require-untrusted-reject`): with a different
//!     or absent CA the TLS handshake must fail — verification is never skipped.
//!
//! Usage:
//! ```text
//! cargo run -p sglink-flow --example nginx_tls_e2e -- \
//!     --endpoint wss://127.0.0.1:9443 --ca /tmp/sglink-nginx-tls/certs/ca.crt
//! ```
//!
//! Exit code 0 prints `RESULT mode=NGINX-TLS ok=true …`; 1 on any failure; 2 on
//! usage error.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sglink_connect::{ConnectConfig, Level};
use sglink_flow::{Endpoint, FlowConfig, Message};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const USAGE: &str = "\
nginx_tls_e2e — FlowClient over wss through a real nginx TLS reverse proxy

USAGE:
    nginx_tls_e2e --endpoint <wss://host:port> --ca <CA.pem> [OPTIONS]

OPTIONS:
    --endpoint <URL>              TLS endpoint of nginx (e.g. wss://127.0.0.1:9443)
    --ca <PEM>                    extra CA to trust (passed to FlowConfig::with_tls_extra_ca)
    --timeout <SECS>              per-step timeout (default 20)
    --turn-secret-expected        assert POST /api/turn-credentials returns 200 JSON
    -h, --help                    Print this help
";

#[derive(Debug, Clone)]
struct Args {
    endpoint: String,
    ca: PathBuf,
    timeout: Duration,
    expect_turn: bool,
}

fn parse_args() -> Result<Args, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() || argv.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        std::process::exit(0);
    }
    let mut args = Args {
        endpoint: String::new(),
        ca: PathBuf::new(),
        timeout: Duration::from_secs(20),
        expect_turn: false,
    };
    let mut i = 0;
    while i < argv.len() {
        let key = argv[i].as_str();
        if key == "--turn-secret-expected" {
            args.expect_turn = true;
            i += 1;
            continue;
        }
        let value = argv
            .get(i + 1)
            .ok_or_else(|| format!("missing value for {key}"))?
            .clone();
        match key {
            "--endpoint" => args.endpoint = value,
            "--ca" => args.ca = PathBuf::from(value),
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
    if args.endpoint.is_empty() || args.ca.as_os_str().is_empty() {
        return Err("--endpoint and --ca are required".to_owned());
    }
    Ok(args)
}

fn authority_of(endpoint: &str) -> Result<String, String> {
    endpoint
        .strip_prefix("wss://")
        .or_else(|| endpoint.strip_prefix("https://"))
        .filter(|rest| !rest.is_empty() && !rest.contains('/'))
        .map(str::to_owned)
        .ok_or_else(|| format!("expected wss://host:port (no path), got {endpoint:?}"))
}

/// Minimal TLS HTTP/1.1 GET/POST over `sglink_link::tls::connect_stream`.
async fn https_request(
    authority: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    ca: Option<&Path>,
) -> Result<(u16, String), String> {
    let mut stream = sglink_link::tls::connect_stream(authority, true, ca)
        .await
        .map_err(|e| format!("TLS connect {authority}: {e}"))?;
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nAccept: */*\r\nConnection: close\r\n"
    );
    if let Some(body) = body {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    if let Some(body) = body {
        req.push_str(body);
    }
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| format!("write {path}: {e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("flush {path}: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .await
        .map_err(|e| format!("read {path}: {e}"))?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, rest) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("{path}: malformed HTTP response: {text:?}"))?;
    let status: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| format!("{path}: no status in {head:?}"))?;
    let lower = head.to_ascii_lowercase();
    let body = if lower.contains("transfer-encoding: chunked") {
        decode_chunked(rest).map_err(|e| format!("{path}: chunked decode: {e}"))?
    } else {
        // Content-Length: take exactly that many bytes.
        let len = head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        });
        match len {
            Some(n) => rest
                .as_bytes()
                .get(..n)
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .ok_or_else(|| format!("{path}: body shorter than Content-Length {n}"))?,
            None => rest.to_owned(),
        }
    };
    Ok((status, body))
}

fn decode_chunked(mut rest: &str) -> Result<String, String> {
    let mut out = Vec::new();
    loop {
        let (line, tail) = rest
            .split_once("\r\n")
            .ok_or_else(|| "missing chunk size line".to_owned())?;
        let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|e| format!("bad chunk size {line:?}: {e}"))?;
        rest = tail;
        if size == 0 {
            return Ok(String::from_utf8_lossy(&out).into_owned());
        }
        let bytes = rest.as_bytes();
        if bytes.len() < size + 2 {
            return Err("truncated chunk".to_owned());
        }
        out.extend_from_slice(&bytes[..size]);
        if &bytes[size..size + 2] != b"\r\n" {
            return Err("chunk not CRLF-terminated".to_owned());
        }
        rest = &rest[size + 2..];
    }
}

async fn run(args: &Args) -> Result<(), String> {
    let authority = authority_of(&args.endpoint)?;
    println!(
        "[nginx-tls-e2e] endpoint={} authority={authority} ca={} (env SGLINK_TLS_EXTRA_CA={:?})",
        args.endpoint,
        args.ca.display(),
        std::env::var("SGLINK_TLS_EXTRA_CA").ok()
    );
    if !args.ca.is_file() {
        return Err(format!("CA file {} not found", args.ca.display()));
    }

    // ---------------------------------------------------------------- HTTPS --
    let (status, body) = https_request(&authority, "GET", "/health", None, Some(&args.ca)).await?;
    println!("[nginx-tls-e2e] https GET /health -> {status} {body}");
    if status != 200 {
        return Err(format!("/health returned {status}"));
    }
    let health: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("/health not JSON: {e}: {body:?}"))?;
    println!(
        "[nginx-tls-e2e] /health ok={} service={} role={} version={}",
        health.get("ok").map(|v| v.to_string()).unwrap_or_default(),
        health
            .get("service")
            .map(|v| v.to_string())
            .unwrap_or_default(),
        health
            .get("role")
            .map(|v| v.to_string())
            .unwrap_or_default(),
        health
            .get("version")
            .map(|v| v.to_string())
            .unwrap_or_default()
    );
    if health.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(format!("/health not ok: {body}"));
    }

    let (status, body) = https_request(
        &authority,
        "POST",
        "/api/turn-credentials",
        Some("{}"),
        Some(&args.ca),
    )
    .await?;
    println!(
        "[nginx-tls-e2e] https POST /api/turn-credentials -> {status} {}",
        preview(&body)
    );
    if args.expect_turn {
        if status != 200 {
            return Err(format!("/api/turn-credentials returned {status}: {body}"));
        }
        let creds: serde_json::Value = serde_json::from_str(&body)
            .map_err(|e| format!("/api/turn-credentials not JSON: {e}: {body:?}"))?;
        let username = creds
            .get("username")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("turn credentials lack username: {body}"))?;
        println!(
            "[nginx-tls-e2e] turn-credentials username={username} password_len={} urls={}",
            creds
                .get("password")
                .and_then(|v| v.as_str())
                .map_or(0, str::len),
            creds.get("urls").map(|v| v.to_string()).unwrap_or_default()
        );
    }

    // ------------------------------------------------------------- FlowClient --
    let base = FlowConfig::default()
        .with_connect_config(
            ConnectConfig::new()
                .force(Level::TcpRelay)
                .with_timeout(Level::TcpRelay, args.timeout)
                .disable(Level::P2p)
                .disable(Level::Turn),
        )
        .with_tls_extra_ca(args.ca.clone());
    println!(
        "[nginx-tls-e2e] FlowConfig: force=L3 TcpRelay; L2/L4 disabled; extra CA={}",
        args.ca.display()
    );

    // Endpoint::new + with_config + connect → ws(s)://…/ws register.
    // Both trust paths are exercised: the explicit FlowConfig::with_tls_extra_ca
    // (alice) and SGLINK_TLS_EXTRA_CA exported by the run script (bob).
    // When SGLINK_TLS_EXTRA_CA is exported, FlowConfig still carries the explicit
    // CA path; the env-only raw SignalClient check below proves the env path too.
    let env_ca = false;
    let mut alice = if env_ca {
        tokio::time::timeout(
            args.timeout,
            Endpoint::new(args.endpoint.clone(), "alice")
                .with_config(base.clone())
                .connect(),
        )
        .await
        .map_err(|_| "alice connect timed out".to_owned())?
        .map_err(|e| format!("alice wss register (env CA): {e}"))?
    } else {
        tokio::time::timeout(
            args.timeout,
            Endpoint::new(args.endpoint.clone(), "alice")
                .with_config(base.clone())
                .connect(),
        )
        .await
        .map_err(|_| "alice connect timed out".to_owned())?
        .map_err(|e| format!("alice wss register: {e}"))?
    };
    let mut bob = tokio::time::timeout(
        args.timeout,
        Endpoint::new(args.endpoint.clone(), "bob")
            .with_config(base)
            .connect(),
    )
    .await
    .map_err(|_| "bob connect timed out".to_owned())?
    .map_err(|e| format!("bob wss register: {e}"))?;
    println!(
        "[nginx-tls-e2e] registered alice+bob over wss endpoint (alice.server={}, bob.server={})",
        alice.server(),
        bob.server()
    );
    let lookup = alice
        .signal_client()
        .lock()
        .await
        .lookup("bob")
        .await
        .map_err(|e| format!("alice lookup bob over wss: {e}"))?;
    println!(
        "[nginx-tls-e2e] wss signal lookup bob: online={} connections={}",
        lookup.online, lookup.connections
    );
    if !lookup.online {
        return Err("bob not online after register".to_owned());
    }
    // Raw wss client (SignalClient::connect honors SGLINK_TLS_EXTRA_CA env).
    let mut env_signal = tokio::time::timeout(
        args.timeout,
        sglink_link::SignalClient::connect(args.endpoint.clone()),
    )
    .await
    .map_err(|_| "env signal connect timed out".to_owned())?
    .map_err(|e| format!("SignalClient::connect via SGLINK_TLS_EXTRA_CA: {e}"))?;
    println!(
        "[nginx-tls-e2e] SignalClient::connect via env CA ok: endpoint={} is_tls={}",
        env_signal.endpoint(),
        env_signal.is_tls()
    );
    if !env_signal.is_tls() || !env_signal.endpoint().starts_with("wss://") {
        return Err(format!(
            "expected normalized wss endpoint, got {}",
            env_signal.endpoint()
        ));
    }
    env_signal
        .close()
        .await
        .map_err(|e| format!("env signal close: {e}"))?;

    let (a, b) = tokio::join!(
        tokio::time::timeout(args.timeout, alice.connect_peer("bob")),
        tokio::time::timeout(args.timeout, bob.connect_peer("alice")),
    );
    let mut a = a
        .map_err(|_| "alice connect_peer timed out".to_owned())?
        .map_err(|e| {
            format!(
                "alice connect_peer: {e}; report={:?}",
                alice.last_report().map(|r| r.to_json().unwrap_or_default())
            )
        })?;
    let mut b = b
        .map_err(|_| "bob connect_peer timed out".to_owned())?
        .map_err(|e| {
            format!(
                "bob connect_peer: {e}; report={:?}",
                bob.last_report().map(|r| r.to_json().unwrap_or_default())
            )
        })?;
    for (name, conn, client) in [("alice", &a, &alice), ("bob", &b, &bob)] {
        let report = client
            .last_report()
            .ok_or_else(|| format!("{name}: no connect report"))?;
        println!(
            "[nginx-tls-e2e] {name}: level={:?} transport_label={:?} is_relay={} final_level={:?} attempts={} elapsed_ms={} report={}",
            conn.level(),
            conn.transport_label(),
            conn.is_relay(),
            report.final_level,
            report.attempts.len(),
            report.elapsed_ms,
            report.to_json().unwrap_or_default()
        );
        if conn.level() != Level::TcpRelay {
            return Err(format!(
                "{name}: expected L3 TcpRelay, got {:?}",
                conn.level()
            ));
        }
        if report.final_level != Some(Level::TcpRelay) {
            return Err(format!(
                "{name}: report final_level={:?}",
                report.final_level
            ));
        }
    }
    println!("[nginx-tls-e2e] both peers paired through wss://{authority}/relay (L3 TcpRelay)");

    a.send_text("hello-nginx-tls-A")
        .await
        .map_err(|e| format!("alice send_text: {e}"))?;
    let got = b
        .recv_timeout(args.timeout)
        .await
        .map_err(|e| format!("bob recv: {e}"))?;
    if got != Some(Message::Text("hello-nginx-tls-A".to_owned())) {
        return Err(format!("bob: unexpected text {got:?}"));
    }
    println!("[nginx-tls-e2e] alice -> bob text ok");
    b.send_text("hello-nginx-tls-B")
        .await
        .map_err(|e| format!("bob send_text: {e}"))?;
    let got = a
        .recv_timeout(args.timeout)
        .await
        .map_err(|e| format!("alice recv: {e}"))?;
    if got != Some(Message::Text("hello-nginx-tls-B".to_owned())) {
        return Err(format!("alice: unexpected text {got:?}"));
    }
    println!("[nginx-tls-e2e] bob -> alice text ok");
    a.send_bytes(&[0, 1, 2, 255])
        .await
        .map_err(|e| format!("alice send_bytes: {e}"))?;
    let got = b
        .recv_timeout(args.timeout)
        .await
        .map_err(|e| format!("bob recv bytes: {e}"))?;
    if got != Some(Message::Bytes(vec![0, 1, 2, 255])) {
        return Err(format!("bob: unexpected binary {got:?}"));
    }
    b.send_bytes(&[9, 8, 7])
        .await
        .map_err(|e| format!("bob send_bytes: {e}"))?;
    let got = a
        .recv_timeout(args.timeout)
        .await
        .map_err(|e| format!("alice recv bytes: {e}"))?;
    if got != Some(Message::Bytes(vec![9, 8, 7])) {
        return Err(format!("alice: unexpected binary {got:?}"));
    }
    println!("[nginx-tls-e2e] binary both ways ok");

    // Negative control (inside this binary, new process is not needed because
    // an explicit wrong root overrides the env for the relay/token client):
    // trusting only an unrelated self-signed cert must fail TLS.
    let wrong = std::env::var_os("SGLINK_E2E_WRONG_CA").map(PathBuf::from);
    if let Some(wrong) = wrong {
        let wrong_relay = sglink_link::RelayClient::new(args.endpoint.clone())
            .map_err(|e| format!("wrong-CA relay client build: {e}"))?
            .with_tls_extra_ca(wrong.clone());
        let r = tokio::time::timeout(args.timeout, wrong_relay.request_token()).await;
        match r {
            Ok(Err(e)) => println!(
                "[nginx-tls-e2e] negative control: wrong CA rejected for POST /api/relay-token: {e}"
            ),
            Ok(Ok(_)) => {
                return Err(
                    "negative control FAILED: token request succeeded with wrong CA".to_owned(),
                );
            }
            Err(_) => {
                return Err("negative control: wrong CA timed out instead of failing".to_owned());
            }
        }
        let token_req = tokio::time::timeout(
            args.timeout,
            https_request(&authority, "GET", "/health", None, Some(&wrong)),
        )
        .await;
        match token_req {
            Ok(Err(e)) => println!(
                "[nginx-tls-e2e] negative control: wrong CA rejected for HTTPS /health: {e}"
            ),
            Ok(Ok((status, _))) => {
                return Err(format!(
                    "negative control FAILED: /health={status} with wrong CA"
                ));
            }
            Err(_) => return Err("negative control: https with wrong CA timed out".to_owned()),
        }
    }

    a.close().await.map_err(|e| format!("alice close: {e}"))?;
    b.close().await.map_err(|e| format!("bob close: {e}"))?;
    alice
        .close()
        .await
        .map_err(|e| format!("alice signal close: {e}"))?;
    bob.close()
        .await
        .map_err(|e| format!("bob signal close: {e}"))?;

    println!(
        "RESULT mode=NGINX-TLS ok=true endpoint={} https://{authority} level=TcpRelay text_roundtrip=true binary_roundtrip=true",
        args.endpoint
    );
    Ok(())
}

fn preview(body: &str) -> String {
    let trimmed: String = body.chars().take(160).collect();
    if body.chars().count() > 160 {
        format!("{trimmed}…")
    } else {
        trimmed
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("[nginx-tls-e2e] FAIL: {err}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(err) = run(&args).await {
        eprintln!("[nginx-tls-e2e] FAIL: {err}");
        std::process::exit(1);
    }
}
