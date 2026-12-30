// SPDX-License-Identifier: AGPL-3.0-or-later
//! `web_peer` — 供 9589 Web 客户端互通演示使用的最小 `sglink-flow` 对端。
//!
//! 浏览器页面（`apps/web-v7/`）与本示例遵循同一套 L2 协议：
//! 按 `device_id` 字典序选举角色、在 `signal.data` 内交换非 trickle 的
//! `rtc_offer`/`rtc_answer`、DataChannel 标签为 `sglink`。
//! 先向信令端点注册，等浏览器点击
//! "连接", then exchange text and binary frames; text is echoed as
//! `echo: <text>`，二进制帧原样回显。
//!
//! 故意禁用 L3（自研 TCP 中继）与 L4（TURN）：浏览器无法使用自研 TCP
//! 中继，而本示例演示两端共有的 L2 路径。本地演示没有 STUN/UDP 监听器，
//! 因此默认 `--rtc lan` 只使用 host 候选（与 `sglink-flow` 测试的
//! loopback 覆盖一致）；`--rtc stun` 则改用
//! `RtcConfig::l2(<server host>)`，对接 UDP 9585 上的
//! 真实 STUN 服务器。
//!
//! ```text
//! cargo run -p sglink-flow --example web_peer -- \
//!     --server 127.0.0.1:9585 --device-id RUSTWEB01 --peer-id <browser id> --delay-ms 3000
//! ```

use std::time::Duration;

use sglink_connect::{ConnectConfig, Level};
use sglink_flow::{Endpoint, FlowClient, FlowConfig, FlowError, Message};
use sglink_rtc::RtcConfig;

const USAGE: &str = "\
web_peer — minimal sglink-flow peer for the 9589 web client interop demo

USAGE:
    cargo run -p sglink-flow --example web_peer -- --peer-id <WEB_DEVICE_ID> [OPTIONS]

OPTIONS:
    --server <HOST:PORT>       Signaling/API endpoint (default: 127.0.0.1:9585)
    --device-id <ID>           Local device id to register (default: RUSTWEB01)
    --peer-id <ID>             Browser device id to connect to (required)
    --rtc <lan|loopback|stun>  Local ICE configuration (default: lan)
                                 lan       host candidates on all interfaces (no STUN)
                                 loopback  bind 127.0.0.1 only (no STUN)
                                 stun      RtcConfig::l2(<server host>) — real STUN on UDP 9585
    --l2-timeout-secs <N>      L2 connect budget in seconds (default: 30)
    --delay-ms <N>             Sleep N ms after REGISTERED before connect_peer
                               (default: 0; use it so the browser can click 连接 first)
    --duration-secs <N>        Echo messages for N seconds, then exit (default: 60)
    -h, --help                 Print this help

The peer only attempts L2 (P2P; plain rtc_offer/rtc_answer, DataChannel
\"sglink\"); L3 and L4 are disabled on purpose. After CONNECTED it sends one
greeting text and one binary sample, then echoes text as `echo: <text>` and
binary frames verbatim. Re-run the example for another connection.
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RtcMode {
    Lan,
    Loopback,
    Stun,
}

#[derive(Debug, Clone)]
struct Args {
    server: String,
    device_id: String,
    peer_id: String,
    rtc: RtcMode,
    l2_timeout_secs: u64,
    delay_ms: u64,
    duration_secs: u64,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            server: "127.0.0.1:9585".to_string(),
            device_id: "RUSTWEB01".to_string(),
            peer_id: String::new(),
            rtc: RtcMode::Lan,
            l2_timeout_secs: 30,
            delay_ms: 0,
            duration_secs: 60,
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
            "--peer-id" => parsed.peer_id = next_value(&flag, inline, &mut iter)?,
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
            "--l2-timeout-secs" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.l2_timeout_secs = parse_number(&flag, &value)?.clamp(1, 300);
            }
            "--delay-ms" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.delay_ms = parse_number(&flag, &value)?;
            }
            "--duration-secs" => {
                let value = next_value(&flag, inline, &mut iter)?;
                parsed.duration_secs = parse_number(&flag, &value)?.clamp(1, 3600);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }

    if parsed.peer_id.is_empty() {
        return Err("--peer-id <WEB_DEVICE_ID> is required".to_string());
    }
    for (name, value) in [
        ("--device-id", parsed.device_id.as_str()),
        ("--peer-id", parsed.peer_id.as_str()),
    ] {
        if value.is_empty() || value.len() > 128 {
            return Err(format!("{name} must be 1-128 bytes"));
        }
        if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(format!(
                "{name} must not contain whitespace or control characters"
            ));
        }
    }
    if parsed.device_id == parsed.peer_id {
        return Err("--device-id and --peer-id must differ".to_string());
    }
    Ok(parsed)
}

/// 从 `host:port` / `http://host:port` 中取出主机部分，供 `RtcConfig::l2` 使用。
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

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn print_report(client: &FlowClient) {
    if let Some(report) = client.last_report() {
        match report.to_json() {
            Ok(json) => println!("[web_peer] REPORT {json}"),
            Err(error) => println!("[web_peer] REPORT_ERROR {error}"),
        }
    }
}

fn print_message(direction: &str, message: &Message) {
    match message {
        Message::Text(text) => {
            println!("[web_peer] {direction} text: {}", text.replace('\n', "\\n"))
        }
        Message::Bytes(bytes) => {
            println!(
                "[web_peer] {direction} bytes ({}): {}",
                bytes.len(),
                hex(bytes)
            );
        }
    }
}

async fn run(args: Args) -> Result<(), FlowError> {
    let rtc_config = match args.rtc {
        RtcMode::Lan => RtcConfig::lan(),
        RtcMode::Loopback => RtcConfig::loopback(),
        RtcMode::Stun => RtcConfig::l2(host_of(&args.server)),
    };
    let connect_config = ConnectConfig::new()
        .disable(Level::TcpRelay)
        .disable(Level::Turn)
        .with_timeout(Level::P2p, Duration::from_secs(args.l2_timeout_secs));
    let config = FlowConfig::default()
        .with_l2_rtc(rtc_config)
        .with_connect_config(connect_config);

    println!(
        "[web_peer] server={} local_device_id={} peer_id={} rtc={:?} l2_timeout_secs={}",
        args.server, args.device_id, args.peer_id, args.rtc, args.l2_timeout_secs
    );
    let mut client = Endpoint::new(&args.server, &args.device_id)
        .with_config(config)
        .connect()
        .await?;
    println!("[web_peer] REGISTERED local_device_id={}", args.device_id);
    println!(
        "[web_peer] READY peer_id={} delay_ms={}",
        args.peer_id, args.delay_ms
    );

    if args.delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(args.delay_ms)).await;
    }

    let mut connection = match client.connect_peer(&args.peer_id).await {
        Ok(connection) => connection,
        Err(error) => {
            print_report(&client);
            println!("[web_peer] CONNECT_FAILED: {error}");
            return Err(error);
        }
    };
    println!(
        "[web_peer] CONNECTED level={} ({:?}) peer_id={}",
        connection.transport_label(),
        connection.level(),
        args.peer_id
    );
    print_report(&client);

    // 问候：DataChannel 一打开就先发一帧文本和一帧二进制。
    let greeting = "hello from rust web_peer";
    connection.send_text(greeting).await?;
    println!("[web_peer] TX text: {greeting}");
    let sample = [0x00u8, 0x01, 0x02, 0x03, 0xfe, 0xff];
    connection.send_bytes(&sample).await?;
    println!("[web_peer] TX bytes ({}): {}", sample.len(), hex(&sample));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(args.duration_secs);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            println!("[web_peer] DURATION_ELAPSED");
            break;
        }
        let wait = remaining.min(Duration::from_millis(500));
        match connection.recv_timeout(wait).await {
            Ok(Some(message)) => {
                print_message("RX", &message);
                match &message {
                    Message::Text(text) => {
                        let reply = format!("echo: {text}");
                        connection.send_text(&reply).await?;
                        println!("[web_peer] TX text: {}", reply.replace('\n', "\\n"));
                    }
                    Message::Bytes(bytes) => {
                        connection.send_bytes(bytes).await?;
                        println!("[web_peer] TX bytes ({}): {}", bytes.len(), hex(bytes));
                    }
                }
            }
            Ok(None) => {
                println!("[web_peer] PEER_CLOSED");
                break;
            }
            Err(FlowError::Timeout { .. }) => continue,
            Err(error) => {
                println!("[web_peer] RECV_ERROR: {error}");
                break;
            }
        }
    }

    println!("[web_peer] CLOSING");
    let _ = connection.close().await;
    let _ = client.close().await;
    println!("[web_peer] DONE");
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
        eprintln!("[web_peer] error: {error}");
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
    fn parse_args_requires_peer_and_supports_inline_values() {
        let args = parse_args([
            "--peer-id=ABC123XYZ".to_string(),
            "--device-id".to_string(),
            "RUSTWEB01".to_string(),
            "--delay-ms=3000".to_string(),
            "--rtc=loopback".to_string(),
        ])
        .expect("valid args");
        assert_eq!(args.peer_id, "ABC123XYZ");
        assert_eq!(args.device_id, "RUSTWEB01");
        assert_eq!(args.delay_ms, 3000);
        assert_eq!(args.rtc, RtcMode::Loopback);
        assert!(parse_args(Vec::<String>::new()).is_err());
        assert!(
            parse_args(["--peer-id".to_string()]).is_err(),
            "missing --peer-id value must be rejected"
        );
        assert!(parse_args(["--peer-id".to_string(), "X".to_string()]).is_ok());
        assert!(
            parse_args([
                "--peer-id".to_string(),
                "SAME".to_string(),
                "--device-id".to_string(),
                "SAME".to_string(),
            ])
            .is_err()
        );
    }
}
