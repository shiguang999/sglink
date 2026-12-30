// SPDX-License-Identifier: AGPL-3.0-or-later
//! `interop_stun_turn` — SgLink WebRTC 栈对接真实 coturn 的互通示例。
//!
//! 让两个 `RtcPeer`（发起方 A / 应答方 B）通过真实 UDP socket 与
//! **真实 coturn**（而非 `tests/support/mock_turn.rs` 里的 mock TURN）互通：
//!
//! * `stun` — L2：两端都用 `RtcConfig::l2_url("stun:<host>:<port>")`
//!   （`RTCIceTransportPolicy::All`，不带 TURN 凭据）。断言 offer 与
//!   answer SDP 带有 `typ srflx` 候选（STUN 确实由 coturn 应答），
//!   然后等待 `ChannelOpen`，并在 DataChannel 上往返
//!   文本与二进制。
//! * `turn` — L4：两端都用 `RtcConfig::l4_url("turn:<host>:<port>?transport=udp", user, pass)`
//!   （`RTCIceTransportPolicy::Relay`）。断言 SDP 中**只有**
//!   `typ relay` 候选，然后等待 `ChannelOpen` 并往返文本与二进制。
//!   `--turn-b` 让 A 和 B 使用两个 TURN 服务器（两端在同一主机上都走
//!   relay-only 且启用 multiplex-peer 时需要，见
//!   `docs/ai/调研-真实STUN-TURN-联调.md`).
//!
//! 用法（coturn 测试端口：19585 控制 / 19586 中继）：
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
//! 脚本 `scripts/interop-stun-turn/run.sh` 会启动 coturn、签发 REST
//! 凭据并调用本示例。`interop_flow` 是对应的
//! `FlowClient` + `RunningServer` 端到端示例。

use std::time::Duration;

use sglink_rtc::{PeerEvent, RtcConfig, RtcPeer};

const USAGE: &str = "\
interop_stun_turn — real coturn interop for sglink-rtc (two RtcPeers)

USAGE:
    interop_stun_turn stun --stun <HOST:PORT> [OPTIONS]
    interop_stun_turn turn --turn-a <URL> [--turn-b <URL>] --user <USER> --pass <PASS> [OPTIONS]
    interop_stun_turn turn3 --turn-a <URL> --user <USER> --pass <PASS> [OPTIONS]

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
    --turn3-answer <a|b>     turn3 only: which offer C answers (default: a)

Both subcommands: exchange non-trickle SDP, assert the expected candidate types,
wait for ChannelOpen, then round-trip text and binary on the DataChannel.

turn3 (optional, F2 follow-up): create three relay-only peers A, B, C against one
multiplex-peer coturn (relay-threads=2). A and B allocate (offers), then C
accepts A's offer; prints all three relay ports and tries to connect A<->C.
With round-robin thread assignment the 3rd client lands on the same relay thread
as the 1st -> same relay port -> A<->C is expected to fail with coturn 400
Peer address already used by another multiplex-peer allocation.
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Stun,
    Turn,
    Turn3,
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
    turn3_answer: String,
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
        "turn3" => Mode::Turn3,
        other => {
            return Err(format!(
                "unknown subcommand {other:?} (expected stun|turn|turn3)"
            ));
        }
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
        turn3_answer: "a".to_owned(),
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
            "--turn3-answer" => args.turn3_answer = value,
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
        Mode::Turn | Mode::Turn3 => {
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

/// 等待下一个匹配 `pred` 的事件（其它事件会被取出并记录日志），
/// 直到 `timeout` 到期。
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

/// SDP 中携带 ICE 候选的行。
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
            // 候选行可能在类型标记后立刻结束（没有尾随空格）。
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
        Mode::Turn | Mode::Turn3 if who == "B" && args.b_mode != "turn" => {
            match args.b_mode.as_str() {
                "stun" => RtcConfig::l2_url(format!("stun:{}", args.stun)),
                _ => RtcConfig::lan(),
            }
        }
        Mode::Turn | Mode::Turn3 => {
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

/// 从 SDP 候选行中取第一个 relay 端口（如 `... 127.0.0.1 19587 typ relay ...`）。
fn first_relay_port(cands: &[&str]) -> Option<u16> {
    cands
        .iter()
        .filter(|line| line.contains(" typ relay "))
        .find_map(|line| line.split_whitespace().nth(5)?.parse::<u16>().ok())
}

/// F2 后续实验（可选）：三个 relay-only 对端对接单个启用 `relay-threads=2`
/// 的 multiplex-peer coturn。A 和 B 先分配，然后 C（第三个客户端）接受
/// A 的 offer。轮询的线程分配应把 C 放到与 A 相同的 relay 线程/端口上，
/// 因此 A<->C 预计会失败并报 coturn 的
/// `400 Peer address already used by another multiplex-peer allocation`。
async fn run_turn3(args: &Args) -> Result<(), String> {
    println!(
        "[interop] mode=TURN3 udp_bind={} timeout={:?} turn={} (relay-only x3)",
        args.udp_bind, args.timeout, args.turn_a
    );
    let config = RtcConfig::l4_url(
        args.turn_a.clone(),
        args.user_a.clone(),
        args.pass_a.clone(),
    )
    .with_udp_addrs([args.udp_bind.clone()])
    .with_gather_timeout(args.timeout);

    let a = RtcPeer::new(config.clone())
        .await
        .map_err(|e| format!("create peer A: {e}"))?;
    let b = RtcPeer::new(config.clone())
        .await
        .map_err(|e| format!("create peer B: {e}"))?;
    let c = RtcPeer::new(config)
        .await
        .map_err(|e| format!("create peer C: {e}"))?;

    // A 和 B 各自分配（offer）；B 的 offer 仅用于分配它的 relay 端口，
    // 并观察轮询的线程分配结果。
    let offer_a = a
        .create_offer()
        .await
        .map_err(|e| format!("A create_offer: {e}"))?;
    write_sdp(&args.sdp_out, "turn3-offer-a.sdp", &offer_a)?;
    let cand_a = print_candidates("turn3 offer(A)", &offer_a);
    let offer_b = b
        .create_offer()
        .await
        .map_err(|e| format!("B create_offer: {e}"))?;
    write_sdp(&args.sdp_out, "turn3-offer-b.sdp", &offer_b)?;
    let cand_b = print_candidates("turn3 offer(B)", &offer_b);
    // C 是第三个 TURN 客户端：它应答 A 或 B 的 offer（分配自己的 relay
    // 端口）。`--turn3-answer` 让调用方挑选目标 offer，以便在线程分配
    // 不固定时仍能测试同线程的那一对。
    let (target, target_name, target_offer): (&RtcPeer, &str, &str) = if args.turn3_answer == "b" {
        (&b, "B", &offer_b)
    } else {
        (&a, "A", &offer_a)
    };
    let answer_c = c
        .accept_offer(target_offer)
        .await
        .map_err(|e| format!("C accept_offer: {e}"))?;
    write_sdp(&args.sdp_out, "turn3-answer-c.sdp", &answer_c)?;
    let cand_c = print_candidates("turn3 answer(C)", &answer_c);

    let port_a = first_relay_port(&cand_a);
    let port_b = first_relay_port(&cand_b);
    let port_c = first_relay_port(&cand_c);
    let target_port = if args.turn3_answer == "b" {
        port_b
    } else {
        port_a
    };
    println!("[interop] turn3 relay ports: A={port_a:?} B={port_b:?} C={port_c:?}");
    let same_port = target_port.is_some() && target_port == port_c;
    println!(
        "[interop] turn3 pair={target_name}<->C same_relay_port={same_port} (C is the 3rd client)"
    );

    target
        .accept_answer(&answer_c)
        .await
        .map_err(|e| format!("{target_name} accept_answer: {e}"))?;
    let open = wait_event(target, target_name, args.timeout, "ChannelOpen", |e| {
        matches!(e, PeerEvent::ChannelOpen { .. })
    })
    .await;
    match (same_port, open) {
        (true, Err(err)) => {
            println!(
                "[interop] turn3 EXPECTED FAILURE for same-relay-port pair {target_name}<->C: {err}"
            );
            println!(
                "[interop] RESULT mode=TURN3 same_relay_port=true ok=true ({target_name}<->C failed as expected) port_a={port_a:?} port_b={port_b:?} port_c={port_c:?}"
            );
        }
        (true, Ok(_)) => {
            return Err(format!(
                "{target_name}<->C unexpectedly connected even though they share the same relay port"
            ));
        }
        (false, Ok(_)) => {
            target
                .send_text("turn3-ok")
                .await
                .map_err(|e| format!("{target_name} send_text: {e}"))?;
            wait_event(
                &c,
                "C",
                args.timeout,
                "Data(turn3-ok)",
                |e| matches!(e, PeerEvent::Data { binary: false, data } if data == b"turn3-ok"),
            )
            .await?;
            println!(
                "[interop] turn3 {target_name}<->C connected (different relay ports); text ok"
            );
            println!(
                "[interop] RESULT mode=TURN3 same_relay_port=false ok=true port_a={port_a:?} port_b={port_b:?} port_c={port_c:?}"
            );
        }
        (false, Err(err)) => {
            return Err(format!(
                "{target_name}<->C failed even though relay ports differ ({target_name}={target_port:?}, C={port_c:?}): {err}"
            ));
        }
    }
    let _ = a.close().await;
    let _ = b.close().await;
    let _ = c.close().await;
    Ok(())
}

async fn run(args: &Args) -> Result<(), String> {
    if args.mode == Mode::Turn3 {
        return run_turn3(args).await;
    }
    let mode_label = match args.mode {
        Mode::Stun => "L2-STUN",
        Mode::Turn => "L4-TURN",
        Mode::Turn3 => unreachable!(),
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
        Mode::Turn | Mode::Turn3 => {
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

    // 1) A 的 offer（非 trickle：等 ICE 收集完成，因此候选都在 SDP 里）。
    let offer = a
        .create_offer()
        .await
        .map_err(|e| format!("A create_offer: {e}"))?;
    write_sdp(&args.sdp_out, "offer-a.sdp", &offer)?;
    let offer_candidates = print_candidates("offer(A)", &offer);

    // 2) B 的 answer。
    let answer = b
        .accept_offer(&offer)
        .await
        .map_err(|e| format!("B accept_offer: {e}"))?;
    write_sdp(&args.sdp_out, "answer-b.sdp", &answer)?;
    let answer_candidates = print_candidates("answer(B)", &answer);

    // 候选断言：STUN 必须确实产出 srflx 候选；
    // relay-only 必须只产出 relay 候选，别无其它。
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
        Mode::Turn | Mode::Turn3 => {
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

    // 3) A 应用 answer；两端驱动开始 ICE/DTLS/SCTP。
    a.accept_answer(&answer)
        .await
        .map_err(|e| format!("A accept_answer: {e}"))?;

    // 4) 两端的 DataChannel 都打开。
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

    // 5) 文本双向收发。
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

    // 6) 二进制双向收发。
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

    // 7) 双方各自关闭。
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
