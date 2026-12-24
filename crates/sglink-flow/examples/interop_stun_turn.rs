// SPDX-License-Identifier: AGPL-3.0-or-later
//! `interop_stun_turn` — real-coturn interop for the SgLink WebRTC stack.
//!
//! Runs two `RtcPeer`s (offerer A / answerer B) through real UDP sockets and a
//! **real coturn** (not the mock TURN in `tests/support/mock_turn.rs`):
//!
//! * `stun` — L2: both peers use `RtcConfig::l2_url("stun:<host>:<port>")`
//!   (`RTCIceTransportPolicy::All`, no TURN credentials). Asserts the offer and
//!   answer SDP carry `typ srflx` candidates (STUN actually answered by coturn),
//!   then waits for `ChannelOpen` and round-trips text + binary on the
//!   DataChannel.
//! * `turn` — L4: both peers use `RtcConfig::l4_url("turn:<host>:<port>?transport=udp", user, pass)`
//!   (`RTCIceTransportPolicy::Relay`). Asserts the SDP contains **only**
//!   `typ relay` candidates, then waits for `ChannelOpen` and round-trips text +
//!   binary. `--turn-b` lets A and B use two TURN servers (needed with
//!   multiplex-peer when both peers are relay-only on the same host — see
//!   `docs/调研-真实STUN-TURN-联调.md`).
//!
//! Usage (coturn test ports 19585 control / 19586 relay):
//!
//! ```text
//! cargo run -p sglink-flow --example interop_stun_turn -- \
//!     stun --stun 127.0.0.1:19585 --sdp-out /tmp/coturn-interop/sdp
//!
//! cargo run -p sglink-flow --example interop_stun_turn -- \
//!     turn --turn-a 'turn:127.0.0.1:19585?transport=udp' \
//!          --turn-b 'turn:127.0.0.1:19595?transport=udp' \
//!          --user '1799999999:interop' --pass '<base64 hmac-sha1>'
//! ```
//!
//! The script `scripts/interop-stun-turn/run.sh` starts coturn, mints REST
//! credentials and invokes this example. `interop_flow` is the matching
//! `FlowClient` + `RunningServer` end-to-end example.

use std::time::Duration;

use sglink_rtc::{PeerEvent, RtcConfig, RtcPeer};

const USAGE: &str = "\
interop_stun_turn — real coturn interop for sglink-rtc (two RtcPeers)

USAGE:
    interop_stun_turn stun --stun <HOST:PORT> [OPTIONS]
    interop_stun_turn turn --turn-a <URL> [--turn-b <URL>] --user <USER> --pass <PASS> [OPTIONS]

COMMON OPTIONS:
    --udp-bind <ADDR:PORT>   Local RTC UDP bind address (default: 127.0.0.1:0)
    --timeout <SECS>         Per-step timeout in seconds (default: 30)
    --sdp-out <DIR>          Write offer/answer SDP files for evidence
    -h, --help               Print this help

stun:
    --stun <HOST:PORT>       STUN server address; built as stun:<HOST:PORT>
                             (RtcConfig::l2_url; RtcConfig::l2 hardcodes :9585)

turn:
    --turn-a <URL>           TURN URL for peer A, e.g. turn:127.0.0.1:19585?transport=udp
    --turn-b <URL>           TURN URL for peer B (default: same as --turn-a)
    --user <USER>            TURN username for both peers (REST: <expires>:<name>)
    --pass <PASS>            TURN password for both peers (base64 HMAC-SHA1)
    --user-b <USER>          TURN username for peer B only (default: --user)
    --pass-b <PASS>          TURN password for peer B only (default: --pass)
    --b-mode <turn|stun|host>  Peer B ICE mode in `turn` (default: turn).
                             stun = RtcConfig::l2_url(--stun); host = RtcConfig::lan().
                             Use stun/host for the single-sided TURN experiment
                             (A relay-only, B host/srflx; B gets no TURN credentials).
    --b-udp-bind <ADDR:PORT> Peer B local UDP bind (default: --udp-bind; use 0.0.0.0:0
                             so B's host/srflx candidates are reachable from coturn)

Both subcommands: exchange non-trickle SDP, assert the expected candidate types,
wait for ChannelOpen, then round-trip text and binary on the DataChannel.
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Stun,
    Turn,
}

#[derive(Debug, Clone)]
struct Args {
    mode: Mode,
    stun: String,
    turn_a: String,
    turn_b: String,
    user_a: String,
    pass_a: String,
    user_b: String,
    pass_b: String,
    udp_bind: String,
    b_mode: String,
    b_udp_bind: Option<String>,
    timeout: Duration,
    sdp_out: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() || argv.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        std::process::exit(0);
    }
    let mode = match argv[0].as_str() {
        "stun" => Mode::Stun,
        "turn" => Mode::Turn,
        other => return Err(format!("unknown subcommand {other:?} (expected stun|turn)")),
    };
    let mut args = Args {
        mode,
        stun: String::new(),
        turn_a: String::new(),
        turn_b: String::new(),
        user_a: String::new(),
        pass_a: String::new(),
        user_b: String::new(),
        pass_b: String::new(),
        udp_bind: "127.0.0.1:0".to_owned(),
        b_mode: "turn".to_owned(),
        b_udp_bind: None,
        timeout: Duration::from_secs(30),
        sdp_out: None,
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
            "--turn-a" => args.turn_a = value,
            "--turn-b" => args.turn_b = value,
            "--user" => args.user_a = value,
            "--pass" => args.pass_a = value,
            "--user-b" => args.user_b = value,
            "--pass-b" => args.pass_b = value,
            "--udp-bind" => args.udp_bind = value,
            "--b-mode" => args.b_mode = value,
            "--b-udp-bind" => args.b_udp_bind = Some(value),
            "--timeout" => {
                args.timeout = Duration::from_secs(
                    value
                        .parse::<u64>()
                        .map_err(|e| format!("bad --timeout {value:?}: {e}"))?,
                )
            }
            "--sdp-out" => args.sdp_out = Some(value),
            other => return Err(format!("unknown option {other:?}")),
        }
        i += 2;
    }
    if args.user_b.is_empty() {
        args.user_b = args.user_a.clone();
    }
    if args.pass_b.is_empty() {
        args.pass_b = args.pass_a.clone();
    }
    match args.mode {
        Mode::Stun => {
            if args.stun.is_empty() {
                return Err("stun: --stun <HOST:PORT> is required".to_owned());
            }
        }
        Mode::Turn => {
            if args.turn_a.is_empty() {
                return Err("turn: --turn-a <URL> is required".to_owned());
            }
            if args.turn_b.is_empty() {
                args.turn_b = args.turn_a.clone();
            }
            if args.user_a.is_empty() || args.pass_a.is_empty() {
                return Err("turn: --user and --pass are required".to_owned());
            }
            match args.b_mode.as_str() {
                "turn" | "stun" | "host" => {}
                other => {
                    return Err(format!(
                        "turn: --b-mode must be turn|stun|host (got {other:?})"
                    ));
                }
            }
            if args.b_mode == "stun" && args.stun.is_empty() {
                return Err("turn --b-mode stun: --stun <HOST:PORT> is required".to_owned());
            }
        }
    }
    Ok(args)
}

/// Wait for the next event matching `pred` (draining and logging the others)
/// until `timeout` elapses.
async fn wait_event(
    peer: &RtcPeer,
    who: &str,
    timeout: Duration,
    what: &str,
    pred: impl Fn(&PeerEvent) -> bool,
) -> Result<PeerEvent, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "{who}: timed out after {timeout:?} waiting for {what}"
            ));
        }
        match tokio::time::timeout(remaining, peer.recv()).await {
            Ok(Some(event)) => {
                let matched = pred(&event);
                println!("[event] {who}: {event:?}");
                if matched {
                    return Ok(event);
                }
            }
            Ok(None) => {
                return Err(format!(
                    "{who}: event stream ended while waiting for {what}"
                ));
            }
            Err(_) => {
                return Err(format!(
                    "{who}: timed out after {timeout:?} waiting for {what}"
                ));
            }
        }
    }
}

/// Lines of an SDP that carry an ICE candidate.
fn candidate_lines(sdp: &str) -> Vec<&str> {
    sdp.lines()
        .filter(|line| line.starts_with("a=candidate:"))
        .collect()
}

fn count_typ(candidates: &[&str], typ: &str) -> usize {
    let needle = format!(" typ {typ} ");
    candidates
        .iter()
        .filter(|line| {
            // Candidate lines may end right after the type token (no trailing space).
            line.contains(&needle) || line.ends_with(&format!(" typ {typ}"))
        })
        .count()
}

fn print_candidates<'a>(who: &str, sdp: &'a str) -> Vec<&'a str> {
    let lines = candidate_lines(sdp);
    println!("[interop] {who}: {} ICE candidate(s):", lines.len());
    for line in &lines {
        println!("  {line}");
    }
    lines
}

fn write_sdp(dir: &Option<String>, name: &str, sdp: &str) -> Result<(), String> {
    let Some(dir) = dir else {
        return Ok(());
    };
    std::fs::create_dir_all(dir).map_err(|e| format!("create {dir}: {e}"))?;
    let path = std::path::Path::new(dir).join(name);
    std::fs::write(&path, sdp).map_err(|e| format!("write {}: {e}", path.display()))?;
    println!("[interop] wrote {}", path.display());
    Ok(())
}

fn build_config(args: &Args, who: &str) -> RtcConfig {
    let config = match args.mode {
        Mode::Stun => RtcConfig::l2_url(format!("stun:{}", args.stun)),
        Mode::Turn if who == "B" && args.b_mode != "turn" => match args.b_mode.as_str() {
            "stun" => RtcConfig::l2_url(format!("stun:{}", args.stun)),
            _ => RtcConfig::lan(),
        },
        Mode::Turn => {
            let (url, user, pass) = if who == "A" {
                (&args.turn_a, &args.user_a, &args.pass_a)
            } else {
                (&args.turn_b, &args.user_b, &args.pass_b)
            };
            RtcConfig::l4_url(url.clone(), user.clone(), pass.clone())
        }
    };
    let udp_bind = if who == "B" {
        args.b_udp_bind
            .clone()
            .unwrap_or_else(|| args.udp_bind.clone())
    } else {
        args.udp_bind.clone()
    };
    config
        .with_udp_addrs([udp_bind])
        .with_gather_timeout(args.timeout)
}

async fn run(args: &Args) -> Result<(), String> {
    let mode_label = match args.mode {
        Mode::Stun => "L2-STUN",
        Mode::Turn => "L4-TURN",
    };
    println!(
        "[interop] mode={mode_label} udp_bind={} timeout={:?}",
        args.udp_bind, args.timeout
    );
    match args.mode {
        Mode::Stun => println!(
            "[interop] A/B ice_servers=[stun:{}] policy=All (no TURN credentials)",
            args.stun
        ),
        Mode::Turn => {
            println!(
                "[interop] A ice_servers=[{}] policy=Relay user={}",
                args.turn_a, args.user_a
            );
            match args.b_mode.as_str() {
                "turn" => println!(
                    "[interop] B ice_servers=[{}] policy=Relay user={}",
                    args.turn_b, args.user_b
                ),
                "stun" => println!(
                    "[interop] B ice_servers=[stun:{}] policy=All (single-sided TURN: B has no TURN credentials)",
                    args.stun
                ),
                _ => println!(
                    "[interop] B ice_servers=[] policy=All (single-sided TURN: B host candidates only)"
                ),
            }
        }
    }

    let config_a = build_config(args, "A");
    let config_b = build_config(args, "B");
    let a = RtcPeer::new(config_a)
        .await
        .map_err(|e| format!("create peer A: {e}"))?;
    let b = RtcPeer::new(config_b)
        .await
        .map_err(|e| format!("create peer B: {e}"))?;

    // 1) A offer (non-trickle: waits for ICE gathering, so candidates are in the SDP).
    let offer = a
        .create_offer()
        .await
        .map_err(|e| format!("A create_offer: {e}"))?;
    write_sdp(&args.sdp_out, "offer-a.sdp", &offer)?;
    let offer_candidates = print_candidates("offer(A)", &offer);

    // 2) B answer.
    let answer = b
        .accept_offer(&offer)
        .await
        .map_err(|e| format!("B accept_offer: {e}"))?;
    write_sdp(&args.sdp_out, "answer-b.sdp", &answer)?;
    let answer_candidates = print_candidates("answer(B)", &answer);

    // Candidate assertions: STUN must actually have produced srflx candidates;
    // relay-only must have produced relay candidates and nothing else.
    let (offer_srflx, answer_srflx) = (
        count_typ(&offer_candidates, "srflx"),
        count_typ(&answer_candidates, "srflx"),
    );
    let (offer_relay, answer_relay) = (
        count_typ(&offer_candidates, "relay"),
        count_typ(&answer_candidates, "relay"),
    );
    let (offer_host, answer_host) = (
        count_typ(&offer_candidates, "host"),
        count_typ(&answer_candidates, "host"),
    );
    println!(
        "[interop] candidates: offer host={offer_host} srflx={offer_srflx} relay={offer_relay}; \
         answer host={answer_host} srflx={answer_srflx} relay={answer_relay}"
    );
    match args.mode {
        Mode::Stun => {
            if offer_srflx == 0 || answer_srflx == 0 {
                return Err(format!(
                    "STUN did not yield srflx candidates (offer srflx={offer_srflx}, answer srflx={answer_srflx})"
                ));
            }
        }
        Mode::Turn => {
            if offer_relay == 0 || offer_host != 0 || offer_srflx != 0 {
                return Err(format!(
                    "offer(A) must be relay-only: relay={offer_relay} host={offer_host} srflx={offer_srflx}"
                ));
            }
            if args.b_mode == "turn" {
                if answer_relay == 0 {
                    return Err(format!(
                        "TURN relay-only SDP has no relay candidates (offer relay={offer_relay}, answer relay={answer_relay})"
                    ));
                }
                if answer_host != 0 || answer_srflx != 0 {
                    return Err(format!(
                        "relay-only SDP leaked non-relay candidates: answer host={answer_host} srflx={answer_srflx}"
                    ));
                }
            } else if answer_relay != 0 || (answer_host == 0 && answer_srflx == 0) {
                return Err(format!(
                    "single-sided TURN: answer(B) should have host/srflx and no relay: host={answer_host} srflx={answer_srflx} relay={answer_relay}"
                ));
            }
        }
    }

    // 3) A applies the answer; both drivers start ICE/DTLS/SCTP.
    a.accept_answer(&answer)
        .await
        .map_err(|e| format!("A accept_answer: {e}"))?;

    // 4) Both DataChannels open.
    let (a_open, b_open) = tokio::join!(
        wait_event(&a, "A", args.timeout, "ChannelOpen", |e| matches!(
            e,
            PeerEvent::ChannelOpen { .. }
        )),
        wait_event(&b, "B", args.timeout, "ChannelOpen", |e| matches!(
            e,
            PeerEvent::ChannelOpen { .. }
        )),
    );
    let a_open = a_open?;
    let b_open = b_open?;
    match (&a_open, &b_open) {
        (PeerEvent::ChannelOpen { label: la }, PeerEvent::ChannelOpen { label: lb }) => {
            println!("[interop] channels open: A label={la:?}, B label={lb:?}");
        }
        _ => return Err("unexpected ChannelOpen payload".to_owned()),
    }
    if !a.is_connected() || !b.is_connected() || !a.is_channel_open() || !b.is_channel_open() {
        return Err(format!(
            "connected/channel state mismatch: A connected={} channel={}, B connected={} channel={}",
            a.is_connected(),
            a.is_channel_open(),
            b.is_connected(),
            b.is_channel_open()
        ));
    }

    // 5) Text both ways.
    a.send_text("hello-from-A")
        .await
        .map_err(|e| format!("A send_text: {e}"))?;
    wait_event(
        &b,
        "B",
        args.timeout,
        "Data(hello-from-A)",
        |e| matches!(e, PeerEvent::Data { binary: false, data } if data == b"hello-from-A"),
    )
    .await?;
    println!("[interop] A->B text ok");

    b.send_text("hello-from-B")
        .await
        .map_err(|e| format!("B send_text: {e}"))?;
    wait_event(
        &a,
        "A",
        args.timeout,
        "Data(hello-from-B)",
        |e| matches!(e, PeerEvent::Data { binary: false, data } if data == b"hello-from-B"),
    )
    .await?;
    println!("[interop] B->A text ok");

    // 6) Binary both ways.
    a.send_bytes(&[0, 1, 2, 255])
        .await
        .map_err(|e| format!("A send_bytes: {e}"))?;
    wait_event(
        &b,
        "B",
        args.timeout,
        "Data(binary A->B)",
        |e| matches!(e, PeerEvent::Data { binary: true, data } if data == &[0, 1, 2, 255]),
    )
    .await?;
    println!("[interop] A->B binary ok");

    b.send_bytes(&[9, 8, 7])
        .await
        .map_err(|e| format!("B send_bytes: {e}"))?;
    wait_event(
        &a,
        "A",
        args.timeout,
        "Data(binary B->A)",
        |e| matches!(e, PeerEvent::Data { binary: true, data } if data == &[9, 8, 7]),
    )
    .await?;
    println!("[interop] B->A binary ok");

    // 7) Close both peers.
    let _ = a.close().await;
    let _ = b.close().await;

    println!(
        "[interop] RESULT mode={mode_label} b_mode={} ok=true offer_srflx={offer_srflx} answer_srflx={answer_srflx} \
         offer_relay={offer_relay} answer_relay={answer_relay} text_roundtrip=true binary_roundtrip=true",
        args.b_mode
    );
    Ok(())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("[interop] FAIL: {err}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(err) = run(&args).await {
        eprintln!("[interop] FAIL: {err}");
        std::process::exit(1);
    }
}
