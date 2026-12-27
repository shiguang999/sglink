// SPDX-License-Identifier: AGPL-3.0-or-later
//! `web_host_stream` — a Rust **HostSession** peer for the 9589 web client
//! (`apps/web-v7/`) end-to-end video + input demo (WP9b).
//!
//! The browser page is the controller: it registers with `/ws`, clicks
//! 「连接」 (it is the offerer when its device id sorts before `--device-id`),
//! receives `LinkMessage::Media` H.264 Annex-B frames over the `sglink`
//! DataChannel, decodes them with WebCodecs `VideoDecoder` into `<canvas>`, and
//! sends `LinkMessage::Input` frames back. This example:
//!
//! 1. registers `--device-id` and waits passively (`accept_incoming`) for the
//!    browser's L2 `rtc_offer`, or (with `--l3` / `--l3-only`) for an L3
//!    `relay_token` offer; L4 TURN stays disabled (local demos have no TURN);
//! 2. runs `HostSession` with `TestPatternSource` (default 320×240, 15 fps,
//!    30 frames) + OpenH264 (`StreamSender`) and `MockInjector`;
//! 3. prints every mapped `DesktopInput` as `[web_host_stream] INPUT <json>`
//!    plus a `SUMMARY` line (`input_events`, `desktop_events`, frames sent);
//! 4. closes after the frame source is exhausted and the input grace window
//!    has passed.
//!
//! Protocol: `uleb128(len) || CBOR(LinkMessage)` on the DataChannel; with L3
//! the same frames travel inside `/relay` WebSocket frames prefixed with
//! `0x02` (binary; `0x01` = UTF-8 text, mirroring `Connection::Relay`). Media =
//! `{"t":"Media","b":{codec:1,flags,width,height,pts_ms,payload:<Annex-B>}}`,
//! Input = `{"t":"Input","b":{"k":"Tap","x":..,"y":..}}` (also `Swipe`/`Key`/
//! `Text`). See `apps/web-v7/README.md` §7 for the browser side.
//!
//! ```text
//! # 1) sglink-server on 19585/19589 (see apps/web-v7/README.md §2)
//! # 2) start this example (it prints READY)
//! cargo run -p sglink-flow --example web_host_stream -- \
//!     --server 127.0.0.1:19585 --device-id RUSTHOST1
//! # 3) in the page: set device id to something sorting BEFORE RUSTHOST1
//! #    (e.g. CTRLWEB01), fill RUSTHOST1, click 连接
//! #    (add `--l3` to also accept the browser's L3 relay_token fallback, or
//! #     use `--l3-only` together with the page's `?l3=1` / 强制走 TCP 中继)
//! ```
//!
//! The browser must be the offerer here because this example is a passive
//! host (`accept_incoming`); `own_id < peer_id` is the page's own offerer rule.
//! Use a browser device id that sorts before `--device-id` (e.g. `CTRLWEB01`
//! vs `RUSTHOST1`), or run the page against a different `--device-id`.

use std::time::Duration;

use sglink_connect::{ConnectConfig, Level};
use sglink_flow::{Endpoint, FlowConfig, FlowError, IncomingConnection};
use sglink_input::MockInjector;
use sglink_media::{H264Profile, VideoEncoder, VideoEncoderConfig};
use sglink_rtc::RtcConfig;
use sglink_stream::{HostSession, HostSessionConfig, StreamSender, TestPatternSource};

const USAGE: &str = "\
web_host_stream — Rust HostSession (H.264 video + InputEvent) for the 9589 web client

USAGE:
    cargo run -p sglink-flow --example web_host_stream -- [OPTIONS]

The browser page must be the offerer: its device id has to sort BEFORE
--device-id (plain string order, e.g. CTRLWEB01 < RUSTHOST1). The example
registers, prints READY, then passively accepts the browser's rtc_offer.

OPTIONS:
    --server <HOST:PORT>          Signaling/API endpoint (default: 127.0.0.1:9585)
    --device-id <ID>              Local device id to register (default: RUSTHOST1)
    --rtc <lan|loopback|stun>     Local ICE configuration (default: lan)
                                    lan       host candidates on all interfaces (no STUN)
                                    loopback  bind 127.0.0.1 only (no STUN)
                                    stun      RtcConfig::l2(<server host>) — real STUN on UDP 9585
    --width <N>                   Video width, positive even (default: 320)
    --height <N>                  Video height, positive even (default: 240)
    --fps <N>                     Video frame rate 1-60 (default: 15)
    --frames <N>                  Test pattern frames to send (default: 30)
    --bitrate-bps <N>             OpenH264 target bitrate (default: 1000000)
    --profile <high|main|baseline> H.264 profile (default: high)
    --input-grace-ms <N>          Wait N ms for late InputEvents after the last
                                  frame (default: 5000; 0 disables)
    --accept-timeout-secs <N>     Max wait for the browser offer (default: 120)
    --linger-ms <N>               Keep the connection open N ms after SUMMARY
                                  before closing (default: 300)
    --l2-timeout-secs <N>         L2 connect budget in seconds (default: 30)
    --l3                          Also accept L3 relay_token offers (self-hosted
                                  TCP relay over WebSocket /relay); default: off
    --l3-only                     Accept only L3 relay_token offers (implies
                                  --l3, disables L2); pair with page ?l3=1
    --connections <N>             How many sequential incoming connections to
                                  serve before exiting (default: 1)
    -h, --help                    Print this help

L4 TURN is disabled (no TURN server in the local demo). By default only L2
(P2P, plain rtc_offer/rtc_answer, DataChannel \"sglink\") is accepted; `--l3`
enables L3 (relay_token → WebSocket /relay, frames tagged 0x02/0x01) and
`--l3-only` disables L2 so the host waits for the browser's forced L3 path.
Input is only observed (MockInjector) — nothing is injected into the real
desktop. Every mapped DesktopInput is printed as `INPUT <json>`; `SUMMARY`
reports input_events / desktop_events / frames.
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RtcMode {
    Lan,
    Loopback,
    Stun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProfileMode {
    High,
    Main,
    Baseline,
}

impl From<ProfileMode> for H264Profile {
    fn from(mode: ProfileMode) -> Self {
        match mode {
            ProfileMode::High => Self::High,
            ProfileMode::Main => Self::Main,
            ProfileMode::Baseline => Self::Baseline,
        }
    }
}

#[derive(Debug, Clone)]
struct Args {
    server: String,
    device_id: String,
    rtc: RtcMode,
    width: u32,
    height: u32,
    fps: u32,
    frames: u32,
    bitrate_bps: u32,
    profile: ProfileMode,
    input_grace_ms: u64,
    accept_timeout_secs: u64,
    linger_ms: u64,
    l2_timeout_secs: u64,
    l3_enabled: bool,
    l2_enabled: bool,
    connections: u32,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            server: "127.0.0.1:9585".to_string(),
            device_id: "RUSTHOST1".to_string(),
            rtc: RtcMode::Lan,
            width: 320,
            height: 240,
            fps: 15,
            frames: 30,
            bitrate_bps: 1_000_000,
            profile: ProfileMode::High,
            input_grace_ms: 5_000,
            accept_timeout_secs: 120,
            linger_ms: 300,
            l2_timeout_secs: 30,
            l3_enabled: false,
            l2_enabled: true,
            connections: 1,
        }
    }
}

fn next_value(
    flag: &str,
    inline: Option<String>,
    rest: &mut impl Iterator<Item = String>,
) -> Result<String, String> {
    match inline {
        Some(value) => Ok(value),
        None => rest
            .next()
            .ok_or_else(|| format!("missing value for {flag}")),
    }
}

fn parse_number(flag: &str, raw: &str) -> Result<u64, String> {
    raw.parse::<u64>()
        .map_err(|_| format!("{flag} expects a non-negative integer, got {raw:?}"))
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Args, String> {
    let mut parsed = Args::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag.to_string(), Some(value.to_string())),
            None => (arg, None),
        };
        match flag.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--server" => parsed.server = next_value(&flag, inline, &mut iter)?,
            "--device-id" => parsed.device_id = next_value(&flag, inline, &mut iter)?,
            "--rtc" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.rtc = match value.as_str() {
                    "lan" => RtcMode::Lan,
                    "loopback" => RtcMode::Loopback,
                    "stun" => RtcMode::Stun,
                    other => {
                        return Err(format!(
                            "--rtc expects lan | loopback | stun, got {other:?}"
                        ));
                    }
                };
            }
            "--width" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.width = u32::try_from(parse_number(&flag, &value)?)
                    .map_err(|_| format!("{flag} is too large"))?;
            }
            "--height" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.height = u32::try_from(parse_number(&flag, &value)?)
                    .map_err(|_| format!("{flag} is too large"))?;
            }
            "--fps" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.fps = u32::try_from(parse_number(&flag, &value)?)
                    .map_err(|_| format!("{flag} is too large"))?;
            }
            "--frames" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.frames = u32::try_from(parse_number(&flag, &value)?)
                    .map_err(|_| format!("{flag} is too large"))?;
            }
            "--bitrate-bps" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.bitrate_bps = u32::try_from(parse_number(&flag, &value)?)
                    .map_err(|_| format!("{flag} is too large"))?;
            }
            "--profile" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.profile = match value.as_str() {
                    "high" => ProfileMode::High,
                    "main" => ProfileMode::Main,
                    "baseline" => ProfileMode::Baseline,
                    other => {
                        return Err(format!(
                            "--profile expects high | main | baseline, got {other:?}"
                        ));
                    }
                };
            }
            "--input-grace-ms" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.input_grace_ms = parse_number(&flag, &value)?;
            }
            "--accept-timeout-secs" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.accept_timeout_secs = parse_number(&flag, &value)?.clamp(1, 3600);
            }
            "--linger-ms" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.linger_ms = parse_number(&flag, &value)?;
            }
            "--l2-timeout-secs" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.l2_timeout_secs = parse_number(&flag, &value)?.clamp(1, 300);
            }
            "--l3" => {
                if inline.is_some() {
                    return Err("--l3 does not take a value".to_string());
                }
                parsed.l3_enabled = true;
            }
            "--l3-only" => {
                if inline.is_some() {
                    return Err("--l3-only does not take a value".to_string());
                }
                parsed.l3_enabled = true;
                parsed.l2_enabled = false;
            }
            "--connections" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.connections = u32::try_from(parse_number(&flag, &value)?)
                    .map_err(|_| format!("{flag} is too large"))?
                    .clamp(1, 100);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }

    if parsed.device_id.is_empty() || parsed.device_id.len() > 128 {
        return Err("--device-id must be 1-128 bytes".to_string());
    }
    if parsed
        .device_id
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("--device-id must not contain whitespace or control characters".to_string());
    }
    if parsed.width == 0
        || parsed.height == 0
        || !parsed.width.is_multiple_of(2)
        || !parsed.height.is_multiple_of(2)
    {
        return Err("--width/--height must be positive even numbers".to_string());
    }
    if !(1..=60).contains(&parsed.fps) {
        return Err("--fps must be in 1-60".to_string());
    }
    if parsed.frames == 0 {
        return Err("--frames must be >= 1 (otherwise nothing is sent)".to_string());
    }
    Ok(parsed)
}

/// Extract the host part of `host:port` / `http://host:port` for `RtcConfig::l2`.
fn host_of(server: &str) -> &str {
    let rest = server
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(server);
    match rest.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => rest,
    }
}

/// Serve one accepted browser connection: `HostSession` → SUMMARY + INPUT lines.
async fn serve_connection(args: &Args, incoming: IncomingConnection) -> Result<(), FlowError> {
    let IncomingConnection {
        peer_id,
        mut connection,
    } = incoming;
    println!(
        "[web_host_stream] ACCEPTED peer_id={peer_id} level={:?} transport={}",
        connection.level(),
        connection.transport_label()
    );

    let encoder_config =
        VideoEncoderConfig::new(args.width, args.height, args.fps, args.bitrate_bps)
            .with_skip_frames(false)
            .with_profile(args.profile.into());

    let sender = match VideoEncoder::new(encoder_config) {
        Ok(encoder) => StreamSender::new(encoder),
        Err(error) => {
            println!("[web_host_stream] SESSION_ERROR encoder: {error}");
            let _ = connection.close().await;
            return Ok(());
        }
    };
    let source = match TestPatternSource::new(args.width, args.height, args.frames) {
        Ok(source) => source,
        Err(error) => {
            println!("[web_host_stream] SESSION_ERROR source: {error}");
            let _ = connection.close().await;
            return Ok(());
        }
    };

    let session = HostSession::new(
        connection,
        sender,
        source,
        MockInjector::new(),
        (args.width, args.height),
    );
    let mut session = match session {
        Ok(session) => session.with_config(
            HostSessionConfig::default()
                .with_max_frames(u64::from(args.frames))
                .with_input_grace(Duration::from_millis(args.input_grace_ms)),
        ),
        Err(error) => {
            println!("[web_host_stream] SESSION_ERROR host session: {error}");
            return Ok(());
        }
    };

    println!(
        "[web_host_stream] SESSION_START peer_id={peer_id} {}x{}@{}fps frames={} bitrate_bps={} profile={:?} input_grace_ms={}",
        args.width,
        args.height,
        args.fps,
        args.frames,
        args.bitrate_bps,
        args.profile,
        args.input_grace_ms
    );

    let summary = match session.run().await {
        Ok(summary) => summary,
        Err(error) => {
            println!("[web_host_stream] SESSION_ERROR run: {error}");
            let _ = session.close().await;
            return Ok(());
        }
    };

    println!(
        "[web_host_stream] SUMMARY stop_reason={:?} frames_taken={} frames_sent={} frames_skipped={} keyframes_sent={} payload_bytes_sent={} input_events={} desktop_events={} connection_closed={}",
        summary.stop_reason,
        summary.frames_taken,
        summary.frames_sent,
        summary.frames_skipped,
        summary.media.keyframes_sent,
        summary.media.payload_bytes_sent,
        summary.input_events,
        summary.desktop_events,
        summary.connection_closed
    );

    // `MockInjector` records the mapped DesktopInput sequence in arrival order.
    // A Tap at (0.5, 0.5) on a 320×240 screen maps to MouseMove(160, 120) +
    // MouseButton(Left, down) + MouseButton(Left, up); Key/Text map to one
    // DesktopInput each; a Swipe maps to 11 (Move + down + 8 steps + up).
    for event in session.injector().events() {
        match serde_json::to_string(event) {
            Ok(json) => println!("[web_host_stream] INPUT {json}"),
            Err(error) => println!("[web_host_stream] INPUT_ENCODE_ERROR {error}"),
        }
    }
    println!("[web_host_stream] INPUT_COUNT {}", session.injector().len());

    if args.linger_ms > 0 {
        tokio::time::sleep(Duration::from_millis(args.linger_ms)).await;
    }
    let _ = session.close().await;
    println!("[web_host_stream] CLOSED peer_id={peer_id}");
    Ok(())
}

async fn run(args: Args) -> Result<(), FlowError> {
    let rtc_config = match args.rtc {
        RtcMode::Lan => RtcConfig::lan(),
        RtcMode::Loopback => RtcConfig::loopback(),
        RtcMode::Stun => RtcConfig::l2(host_of(&args.server)),
    };
    let mut connect_config = ConnectConfig::new()
        .disable(Level::Turn)
        .with_timeout(Level::P2p, Duration::from_secs(args.l2_timeout_secs));
    if !args.l3_enabled {
        connect_config = connect_config.disable(Level::TcpRelay);
    }
    if !args.l2_enabled {
        connect_config = connect_config.disable(Level::P2p);
    }
    let config = FlowConfig::default()
        .with_l2_rtc(rtc_config)
        .with_connect_config(connect_config);

    println!(
        "[web_host_stream] server={} local_device_id={} rtc={:?} l2={} l3={} video={}x{}@{}fps frames={} input_grace_ms={}",
        args.server,
        args.device_id,
        args.rtc,
        args.l2_enabled,
        args.l3_enabled,
        args.width,
        args.height,
        args.fps,
        args.frames,
        args.input_grace_ms
    );
    let mut client = Endpoint::new(&args.server, &args.device_id)
        .with_config(config)
        .connect()
        .await?;
    println!(
        "[web_host_stream] REGISTERED local_device_id={}",
        args.device_id
    );
    println!(
        "[web_host_stream] READY peer_id=<browser> role=answerer l2={} l3={}",
        args.l2_enabled, args.l3_enabled
    );

    let mut served = 0u32;
    for _ in 0..args.connections {
        match client
            .accept_incoming(Duration::from_secs(args.accept_timeout_secs))
            .await
        {
            Ok(Some(incoming)) => {
                served += 1;
                if let Err(error) = serve_connection(&args, incoming).await {
                    println!("[web_host_stream] SERVE_FAILED: {error}");
                    break;
                }
            }
            Ok(None) => {
                println!(
                    "[web_host_stream] ACCEPT_TIMEOUT after {}s",
                    args.accept_timeout_secs
                );
                break;
            }
            Err(error) => {
                println!("[web_host_stream] ACCEPT_FAILED: {error}");
                break;
            }
        }
    }

    let _ = client.close().await;
    println!("[web_host_stream] DONE connections={served}");
    Ok(())
}

#[tokio::main]
async fn main() {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("error: {error}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(error) = run(args).await {
        eprintln!("[web_host_stream] error: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_of_handles_plain_and_url_endpoints() {
        assert_eq!(host_of("127.0.0.1:9585"), "127.0.0.1");
        assert_eq!(host_of("http://example.com:9585"), "example.com");
        assert_eq!(host_of("ws://[::1]:9585"), "[::1]");
        assert_eq!(host_of("localhost"), "localhost");
    }

    #[test]
    fn defaults_match_the_web_demo() {
        let args = parse_args(Vec::<String>::new()).expect("defaults are valid");
        assert_eq!(args.device_id, "RUSTHOST1");
        assert_eq!(
            (args.width, args.height, args.fps, args.frames),
            (320, 240, 15, 30)
        );
        assert_eq!(args.input_grace_ms, 5_000);
        assert_eq!(args.profile, ProfileMode::High);
        assert_eq!(args.connections, 1);
        assert!(!args.l3_enabled);
        assert!(args.l2_enabled);
    }

    #[test]
    fn parse_args_supports_inline_values() {
        let args = parse_args([
            "--device-id=CTRLRUST".to_string(),
            "--server".to_string(),
            "127.0.0.1:19585".to_string(),
            "--rtc=loopback".to_string(),
            "--width=640".to_string(),
            "--height=360".to_string(),
            "--fps=10".to_string(),
            "--frames=8".to_string(),
            "--profile=baseline".to_string(),
            "--input-grace-ms=2500".to_string(),
            "--connections=2".to_string(),
        ])
        .expect("valid args");
        assert_eq!(args.device_id, "CTRLRUST");
        assert_eq!(args.server, "127.0.0.1:19585");
        assert_eq!(args.rtc, RtcMode::Loopback);
        assert_eq!(
            (args.width, args.height, args.fps, args.frames),
            (640, 360, 10, 8)
        );
        assert_eq!(args.profile, ProfileMode::Baseline);
        assert_eq!(args.input_grace_ms, 2500);
        assert_eq!(args.connections, 2);
    }

    #[test]
    fn parse_args_rejects_bad_values() {
        for bad in [
            vec!["--width=321".to_string()],
            vec!["--height=0".to_string()],
            vec!["--fps=0".to_string()],
            vec!["--frames=0".to_string()],
            vec!["--rtc=quic".to_string()],
            vec!["--profile=ultra".to_string()],
            vec!["--device-id=has space".to_string()],
            vec!["--unknown".to_string()],
            vec!["--frames".to_string()],
            vec!["--l3=1".to_string()],
            vec!["--l3-only=yes".to_string()],
        ] {
            assert!(parse_args(bad.clone()).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn l3_flags_enable_the_self_tcp_relay_level() {
        let l2_only = parse_args(Vec::<String>::new()).expect("defaults");
        assert!(!l2_only.l3_enabled && l2_only.l2_enabled);

        let l2_then_l3 = parse_args(["--l3".to_string()]).expect("--l3");
        assert!(l2_then_l3.l3_enabled && l2_then_l3.l2_enabled);

        let l3_only = parse_args(["--l3-only".to_string()]).expect("--l3-only");
        assert!(l3_only.l3_enabled && !l3_only.l2_enabled);
    }

    fn hex_bytes(hex: &str) -> Vec<u8> {
        let clean: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(clean.len().is_multiple_of(2), "hex length must be even");
        (0..clean.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&clean[index..index + 2], 16).expect("valid hex byte"))
            .collect()
    }

    #[test]
    fn js_encoded_input_frames_deserialize_like_controller_session() {
        // Frames produced by `encodeLinkFrame` in apps/web-v7/app.js:
        // uleb128(len) || CBOR({"t":"Input","b":<InputEvent>}); f32 coordinates
        // are encoded as CBOR float64, u32 as uint, Text as UTF-8 tstr. They
        // must decode to the same `LinkMessage::Input` that
        // `ControllerSession::send_input` sends (ciborium, internally tagged
        // `InputEvent` by "k").
        use sglink_interconnect::channel::{InputEvent, LinkMessage};

        let cases: [(&str, InputEvent); 5] = [
            (
                "28a2617465496e7075746162a3616b635461706178fb3fe00000000000006179fb3fe0000000000000",
                InputEvent::Tap { x: 0.5, y: 0.5 },
            ),
            (
                "5ea2617465496e7075746162a6616b6553776970656666726f6d5f78fb3fd33333333333336666726f6d5f79fb3fe000000000000064746f5f78fb3fe666666666666664746f5f79fb3fe00000000000006b6475726174696f6e5f6d73187b",
                InputEvent::Swipe {
                    from_x: 0.3,
                    from_y: 0.5,
                    to_x: 0.7,
                    to_y: 0.5,
                    duration_ms: 123,
                },
            ),
            (
                "1fa2617465496e7075746162a3616b634b657964636f6465184264646f776ef5",
                InputEvent::Key {
                    code: 66,
                    down: true,
                },
            ),
            (
                "1fa2617465496e7075746162a3616b634b657964636f6465184264646f776ef4",
                InputEvent::Key {
                    code: 66,
                    down: false,
                },
            ),
            (
                "25a2617465496e7075746162a2616b645465787464746578746c68656c6c6f20e4b896e7958c",
                InputEvent::Text {
                    text: "hello 世界".to_string(),
                },
            ),
        ];

        for (hex, expected) in cases {
            let bytes = hex_bytes(hex);
            let message = LinkMessage::from_frame(&bytes)
                .unwrap_or_else(|error| panic!("from_frame({hex}) failed: {error}"));
            assert_eq!(message, LinkMessage::Input(expected.clone()));
            // The frame prefix length must match the CBOR body length.
            let decoded = LinkMessage::from_frame(&bytes).expect("second decode");
            assert_eq!(decoded, message);
            // Round-trip through Rust's encoder as well (format equivalence).
            let rust_frame = message.to_frame().expect("to_frame");
            assert_eq!(
                LinkMessage::from_frame(&rust_frame).expect("from_frame(rust)"),
                message
            );
        }
    }

    #[test]
    fn profile_mode_maps_to_encoder_profile() {
        assert_eq!(H264Profile::from(ProfileMode::High), H264Profile::High);
        assert_eq!(H264Profile::from(ProfileMode::Main), H264Profile::Main);
        assert_eq!(
            H264Profile::from(ProfileMode::Baseline),
            H264Profile::Baseline
        );
    }
}
