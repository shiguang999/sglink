// SPDX-License-Identifier: AGPL-3.0-or-later
//! L1 局域网直连（9587/TCP）端到端测试：
//! 连接码握手 → `Connection::Lan` 文本/二进制 → 四级回落里的 L1 → L1 失败回落 L2；
//! 以及**信令候选交换**（`lan_candidate_request` → `lan_candidate` → 并行 `lan_connect`，
//! 见 `lan_candidate_exchange_*` 测试）。
//!
//! 全部用 `127.0.0.1:0` 随机端口，不依赖真实 9587 或外网。

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sglink_connect::{AttemptOutcome, Level};
use sglink_flow::{
    Connection, Endpoint, FlowClient, FlowConfig, FlowError, IncomingConnection, LanListener,
    Message, RelayProto, lan_connect,
};
use sglink_rtc::RtcConfig;
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};

const CODE: &str = "ABC234";

async fn start_server() -> (RunningServer, SocketAddr) {
    let config = ServerConfig {
        role: Role::Signal,
        bind_signal: "127.0.0.1:0".parse().expect("valid bind address"),
        ..Default::default()
    };
    let options = ServerOptions {
        db_path: PathBuf::from(":memory:"),
        ..Default::default()
    };
    let server = RunningServer::start_with(config, options)
        .await
        .expect("start signal server");
    let addr = server.signal_addr().expect("signal addr");
    (server, addr)
}

async fn register_with(addr: SocketAddr, device_id: &str, config: FlowConfig) -> FlowClient {
    Endpoint::new(addr.to_string(), device_id)
        .with_config(config)
        .connect()
        .await
        .unwrap_or_else(|error| panic!("register `{device_id}`: {error}"))
}

fn lan_config(config: FlowConfig) -> FlowConfig {
    config
        .with_l2_rtc(RtcConfig::loopback())
        .with_connect_config(
            sglink_connect::ConnectConfig::new().with_timeout(Level::P2p, Duration::from_secs(10)),
        )
}

/// 1) LanListener + lan_connect：错码被拒（client 侧或握手失败），listener 继续
///    accept；随后正确码成功并双向 text/bytes。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lan_connect_and_listener_exchange_text_and_bytes() {
    let listener = LanListener::bind("127.0.0.1:0", CODE, "bob", "Bob")
        .await
        .expect("bind LAN listener");
    let addr = listener.local_addr().expect("lan local addr");

    // 错误连接码：握手必须失败（客户端可能在 ClientAuthState 就失败，也可能在首读
    // 发现服务器关闭）。
    let wrong = lan_connect(&addr.to_string(), "ZZZZZZ", "alice", "Alice").await;
    if let Ok(mut wrong_conn) = wrong {
        // 若协议允许 client 先返回 Ok，则首读必须失败/EOF（不能当成已认证连接）。
        let result = tokio::time::timeout(Duration::from_secs(3), wrong_conn.recv()).await;
        assert!(
            matches!(result, Ok(Ok(None)) | Ok(Err(_)) | Err(_)),
            "wrong connection code must not yield a usable LAN connection: {result:?}"
        );
        let _ = wrong_conn.close().await;
    }

    // listener 的 accept 不能被刚才的错码握手弄死：继续等下一个。
    let accept_task = tokio::spawn(async move { listener.accept().await });
    let mut client = tokio::time::timeout(
        Duration::from_secs(5),
        lan_connect(&addr.to_string(), CODE, "alice", "Alice"),
    )
    .await
    .expect("lan_connect timeout")
    .expect("lan_connect with correct code");
    assert_eq!(client.level(), Level::LanDirect);
    assert_eq!(client.transport_label(), "局域网直连");
    assert!(client.is_lan());

    let accepted = tokio::time::timeout(Duration::from_secs(5), accept_task)
        .await
        .expect("accept timeout")
        .expect("accept join")
        .expect("listener should accept after a failed handshake");
    assert_eq!(accepted.peer_id, "alice");
    assert_eq!(accepted.peer_name, "Alice");
    let mut server_side = accepted.connection;
    assert_eq!(server_side.level(), Level::LanDirect);

    // 双向 text + bytes。
    client
        .send_text("hello LAN — 你好")
        .await
        .expect("client send text");
    assert_eq!(
        server_side.recv().await.expect("server recv"),
        Some(Message::Text("hello LAN — 你好".to_string()))
    );
    server_side
        .send_text("reply from bob")
        .await
        .expect("server send text");
    assert_eq!(
        client.recv().await.expect("client recv"),
        Some(Message::Text("reply from bob".to_string()))
    );

    let bytes: Vec<u8> = (0u8..=255).collect();
    client.send_bytes(&bytes).await.expect("client send bytes");
    assert_eq!(
        server_side.recv().await.expect("server recv bytes"),
        Some(Message::Bytes(bytes.clone()))
    );
    server_side
        .send_bytes(&[0, 1, 2, 255])
        .await
        .expect("server send bytes");
    assert_eq!(
        client.recv().await.expect("client recv bytes"),
        Some(Message::Bytes(vec![0, 1, 2, 255]))
    );

    // 空文本 / 空 bytes 也是合法帧。
    client.send_text("").await.expect("empty text");
    assert_eq!(
        server_side.recv().await.expect("recv"),
        Some(Message::Text(String::new()))
    );
    client.send_bytes(&[]).await.expect("empty bytes");
    assert_eq!(
        server_side.recv().await.expect("recv"),
        Some(Message::Bytes(Vec::new()))
    );

    // 关闭后对端读端得到 Ok(None)。
    client.close().await.expect("close client");
    assert!(client.is_closed());
    assert_eq!(server_side.recv().await.expect("server recv EOF"), None);
    let _ = server_side.close().await;
}

/// 2) 连续 accept：同一 listener 顺序接受两条连接。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lan_listener_accepts_sequentially() {
    let listener = LanListener::bind("127.0.0.1:0", CODE, "bob", "Bob")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");

    let mut accepted = Vec::new();
    for round in 0..2 {
        let accept = listener.accept();
        let addr_string = addr.to_string();
        let device_id = format!("d{round}");
        let client = lan_connect(&addr_string, CODE, &device_id, "C");
        let (result, client) = tokio::join!(accept, client);
        let accepted_conn = result.expect("accept").connection;
        let mut client = client.expect("connect");
        // 每轮都确认能通一条消息。
        client.send_text("ping").await.expect("send");
        let mut server_side = accepted_conn;
        assert_eq!(
            server_side.recv().await.expect("recv"),
            Some(Message::Text("ping".to_string()))
        );
        accepted.push(server_side);
        client.close().await.expect("close");
    }
    assert_eq!(accepted.len(), 2);
}

/// 3) FlowClient::connect_peer 配 `with_lan_target` + `with_lan_code` → 走 L1：
///    报告 final_level=LanDirect，attempts 只有 L1 成功；不需要对端注册信令。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_peer_with_lan_target_uses_l1() {
    let (server, addr) = start_server().await;
    let listener = LanListener::bind("127.0.0.1:0", CODE, "bob", "Bob")
        .await
        .expect("bind");
    let lan_addr = listener.local_addr().expect("addr");
    let accept_task = tokio::spawn(async move { listener.accept().await });

    let alice_config = lan_config(FlowConfig::default().with_relay_proto(RelayProto::Auto))
        .with_lan_target(lan_addr.to_string())
        .with_lan_code(CODE);
    let mut alice = register_with(addr, "alice", alice_config).await;

    let connection = tokio::time::timeout(Duration::from_secs(10), alice.connect_peer("bob"))
        .await
        .expect("connect_peer timeout")
        .expect("connect_peer via LAN");
    assert_eq!(connection.level(), Level::LanDirect);
    assert!(connection.is_lan());
    let report = alice.last_report().expect("report");
    assert_eq!(report.final_level, Some(Level::LanDirect));
    assert_eq!(
        report.attempts.len(),
        1,
        "L1 success stops the fallback: {report:?}"
    );
    assert_eq!(report.attempts[0].level, Level::LanDirect);
    assert_eq!(report.attempts[0].outcome, AttemptOutcome::Succeeded);

    let mut server_side = tokio::time::timeout(Duration::from_secs(5), accept_task)
        .await
        .expect("accept timeout")
        .expect("accept join")
        .expect("accept")
        .connection;
    let mut connection = connection;
    connection.send_text("hi via L1").await.expect("send");
    assert_eq!(
        server_side.recv().await.expect("recv"),
        Some(Message::Text("hi via L1".to_string()))
    );
    server_side
        .send_bytes(&[1, 2, 3])
        .await
        .expect("send bytes");
    assert_eq!(
        connection.recv().await.expect("recv bytes"),
        Some(Message::Bytes(vec![1, 2, 3]))
    );

    let _ = connection.close().await;
    server.shutdown().await;
}

/// 4) L1 失败（连接码错 / 端口不通）→ 回落 L2 WebRTC（loopback）；报告含 L1 Failed。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_peer_falls_back_to_l2_when_l1_fails() {
    let (server, addr) = start_server().await;

    // 一个已关闭的端口：bind 后立刻 drop。
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind dead");
    let dead_addr = dead.local_addr().expect("dead addr");
    drop(dead);

    let alice_config = lan_config(FlowConfig::default().with_relay_proto(RelayProto::Auto))
        .with_lan_target(dead_addr.to_string())
        .with_lan_code(CODE);
    let bob_config = lan_config(FlowConfig::default().with_relay_proto(RelayProto::Auto));
    let mut alice = register_with(addr, "alice", alice_config).await;
    let mut bob = register_with(addr, "bob", bob_config).await;

    let (a, b) = tokio::join!(alice.connect_peer("bob"), bob.connect_peer("alice"));
    let (a, b) = (a.expect("alice L2 fallback"), b.expect("bob L2"));
    assert_eq!(a.level(), Level::P2p);
    assert_eq!(b.level(), Level::P2p);

    let report = alice.last_report().expect("report").clone();
    assert_eq!(report.final_level, Some(Level::P2p));
    let l1 = report
        .attempts
        .iter()
        .find(|attempt| attempt.level == Level::LanDirect)
        .expect("L1 attempt recorded");
    assert_ne!(
        l1.outcome,
        AttemptOutcome::Succeeded,
        "L1 must fail: {report:?}"
    );
    let l2 = report
        .attempts
        .iter()
        .find(|attempt| attempt.level == Level::P2p)
        .expect("L2 attempt recorded");
    assert_eq!(l2.outcome, AttemptOutcome::Succeeded);

    // 回落后连接本身仍可用（L2 DataChannel）。
    let mut a = a;
    let mut b = b;
    a.send_text("fallback ok").await.expect("send");
    assert_eq!(
        b.recv_timeout(Duration::from_secs(5)).await.expect("recv"),
        Some(Message::Text("fallback ok".to_string()))
    );
    let _ = a.close().await;
    let _ = b.close().await;
    server.shutdown().await;
}

/// 模拟 UI 被控端 presence：循环 `accept_incoming(200ms)`（内部会应答
/// `lan_candidate_request`），直到 `stop` 置位或收到非 L1 的入站连接（L2/L3/L4）。
///
/// L1 的数据连接由 `LanListener` 接受、不经过 `accept_incoming`，所以正常 L1 场景
/// 这个循环只会返回 `Ok(None)` —— 与 UI `run_presence` 的形态一致。
async fn run_host_presence(
    mut client: FlowClient,
    stop: Arc<AtomicBool>,
) -> Result<Option<IncomingConnection>, FlowError> {
    loop {
        if stop.load(Ordering::SeqCst) {
            client.close().await?;
            return Ok(None);
        }
        match client.accept_incoming(Duration::from_millis(200)).await {
            Ok(Some(incoming)) => {
                client.close().await?;
                return Ok(Some(incoming));
            }
            Ok(None) => {}
            Err(error @ FlowError::Link(_)) => return Err(error),
            Err(_) => {}
        }
    }
}

/// 跑一轮「信令候选交换 → L1」：被控端 `LanListener` 监听 `127.0.0.1:0` 并在
/// `lan_candidate` 里通告该端口 + `127.0.0.1`；控制端只用连接码，不配置 `lan_target`。
///
/// `as_offerer = true` 用 `connect_peer_as_offerer`（UI 控制端形态）；
/// `false` 用 `connect_peer`（对等双端形态；与两端 device_id 大小无关，L1 探针始终拨号）。
async fn l1_candidate_round(
    addr: SocketAddr,
    controller_id: &str,
    host_id: &str,
    as_offerer: bool,
) -> (Connection, Connection, sglink_connect::ConnectReport) {
    let listener = LanListener::bind("127.0.0.1:0", CODE, host_id, "Host")
        .await
        .expect("bind LAN listener");
    let lan_port = listener.local_addr().expect("lan local addr").port();

    let host_config = lan_config(FlowConfig::default())
        .with_connection_code(CODE)
        .with_lan_candidate_ips([IpAddr::V4(Ipv4Addr::LOCALHOST)])
        .with_lan_listen_port(lan_port);
    let host = register_with(addr, host_id, host_config).await;
    let controller_config = lan_config(FlowConfig::default()).with_connection_code(CODE);
    let mut controller = register_with(addr, controller_id, controller_config).await;

    let stop = Arc::new(AtomicBool::new(false));
    let presence = tokio::spawn(run_host_presence(host, Arc::clone(&stop)));
    let accept = tokio::spawn(async move { listener.accept().await });

    let connect = async {
        if as_offerer {
            controller.connect_peer_as_offerer(host_id).await
        } else {
            controller.connect_peer(host_id).await
        }
    };
    let connection = tokio::time::timeout(Duration::from_secs(10), connect)
        .await
        .expect("connect_peer timeout")
        .expect("connect via LAN candidate");
    assert_eq!(connection.level(), Level::LanDirect);
    assert_eq!(connection.transport_label(), "局域网直连");
    assert!(connection.is_lan());

    let report = controller.last_report().cloned().expect("report");
    assert_eq!(report.final_level, Some(Level::LanDirect));
    assert_eq!(
        report.attempts.len(),
        1,
        "L1 success stops the fallback: {report:?}"
    );
    assert_eq!(report.attempts[0].level, Level::LanDirect);
    assert_eq!(report.attempts[0].outcome, AttemptOutcome::Succeeded);

    let accepted = tokio::time::timeout(Duration::from_secs(5), accept)
        .await
        .expect("accept timeout")
        .expect("accept join")
        .expect("accept LAN connection");
    assert_eq!(accepted.peer_id, controller_id);
    let host_side = accepted.connection;
    assert_eq!(host_side.level(), Level::LanDirect);

    stop.store(true, Ordering::SeqCst);
    let presence_result = tokio::time::timeout(Duration::from_secs(5), presence)
        .await
        .expect("presence task timeout")
        .expect("presence task join")
        .expect("host presence");
    assert!(
        presence_result.is_none(),
        "the L1 data connection must be accepted by LanListener, not accept_incoming"
    );

    controller.close().await.expect("controller signal close");
    (connection, host_side, report)
}

/// 5) 信令候选交换（UI 形态）：被控端 `LanListener` 随机端口 + `accept_incoming` 循环
///    应答候选请求；控制端 `connect_peer_as_offerer` 只凭连接码 → L1 成功，不落 L2。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lan_candidate_exchange_connects_via_l1_as_offerer() {
    let (server, addr) = start_server().await;
    let (mut connection, mut host_side, _report) =
        l1_candidate_round(addr, "alice", "bob", true).await;

    connection
        .send_text("hello from controller via L1 candidate")
        .await
        .expect("controller send text");
    assert_eq!(
        host_side
            .recv_timeout(Duration::from_secs(5))
            .await
            .expect("host recv"),
        Some(Message::Text(
            "hello from controller via L1 candidate".to_string()
        ))
    );
    host_side
        .send_bytes(&[9, 8, 7])
        .await
        .expect("host send bytes");
    assert_eq!(
        connection
            .recv_timeout(Duration::from_secs(5))
            .await
            .expect("controller recv"),
        Some(Message::Bytes(vec![9, 8, 7]))
    );

    let _ = connection.close().await;
    let _ = host_side.close().await;
    server.shutdown().await;
}

/// 6) `connect_peer`（对等双端形态）也做候选交换，且与 device_id 大小无关：
///    控制端 `zoe` > 被控端 `bob`（Auto 下 `zoe` 本应是 answerer）仍由 L1 探针拨号成功。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lan_candidate_exchange_connects_via_l1_with_connect_peer() {
    let (server, addr) = start_server().await;
    let (mut connection, mut host_side, report) =
        l1_candidate_round(addr, "zoe", "bob", false).await;
    assert_eq!(report.final_level, Some(Level::LanDirect));

    connection
        .send_text("auto connect_peer via L1")
        .await
        .expect("controller send text");
    assert_eq!(
        host_side
            .recv_timeout(Duration::from_secs(5))
            .await
            .expect("host recv"),
        Some(Message::Text("auto connect_peer via L1".to_string()))
    );

    let _ = connection.close().await;
    let _ = host_side.close().await;
    server.shutdown().await;
}

/// 7) 候选不可用（端口有监听但从不完成握手，模拟非 SgLink 服务 / 不可用端口）→
///    L1 失败/超时，照常回落 L2 WebRTC（loopback）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lan_candidate_unreachable_falls_back_to_l2() {
    let (server, addr) = start_server().await;

    // 保留监听但从不 `accept`：TCP 建连成功、连接码握手永远等不到响应，2s L1 预算
    // 超时后回落；同时避免「bind 后 drop」的端口被并发测试复用造成偶然成功。
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind silent port");
    let silent_port = silent.local_addr().expect("silent addr").port();

    let host_config = lan_config(FlowConfig::default())
        .with_connection_code(CODE)
        .with_lan_candidate_ips([IpAddr::V4(Ipv4Addr::LOCALHOST)])
        .with_lan_listen_port(silent_port);
    let mut host = register_with(addr, "bob", host_config).await;
    let controller_config = lan_config(FlowConfig::default()).with_connection_code(CODE);
    let mut controller = register_with(addr, "alice", controller_config).await;

    // 被控端只有信令循环（无 LanListener）：它仍会应答 lan_candidate_request，
    // 但控制端拨号 127.0.0.1:silent_port 完不成握手 → 回落 L2，由同一个
    // accept_incoming 承接。
    let host_task =
        tokio::spawn(async move { host.accept_incoming(Duration::from_secs(10)).await });
    let mut connection = tokio::time::timeout(
        Duration::from_secs(15),
        controller.connect_peer_as_offerer("bob"),
    )
    .await
    .expect("connect_peer timeout")
    .expect("fallback to L2");
    assert_eq!(connection.level(), Level::P2p);

    let report = controller.last_report().cloned().expect("report");
    assert_eq!(report.final_level, Some(Level::P2p));
    let l1 = report
        .attempts
        .iter()
        .find(|attempt| attempt.level == Level::LanDirect)
        .expect("L1 attempt recorded");
    assert!(
        matches!(
            l1.outcome,
            AttemptOutcome::Failed | AttemptOutcome::TimedOut
        ),
        "L1 must not succeed with an unreachable candidate: {report:?}"
    );
    let l2 = report
        .attempts
        .iter()
        .find(|attempt| attempt.level == Level::P2p)
        .expect("L2 attempt recorded");
    assert_eq!(l2.outcome, AttemptOutcome::Succeeded);

    let incoming = tokio::time::timeout(Duration::from_secs(5), host_task)
        .await
        .expect("host timeout")
        .expect("host join")
        .expect("host accept_incoming")
        .expect("host should accept the L2 fallback");
    assert_eq!(incoming.peer_id, "alice");
    assert_eq!(incoming.connection.level(), Level::P2p);
    let mut host_side = incoming.connection;

    connection
        .send_text("fallback after unreachable LAN candidate")
        .await
        .expect("send");
    assert_eq!(
        host_side
            .recv_timeout(Duration::from_secs(5))
            .await
            .expect("recv"),
        Some(Message::Text(
            "fallback after unreachable LAN candidate".to_string()
        ))
    );

    let _ = connection.close().await;
    let _ = host_side.close().await;
    controller.close().await.expect("controller close");
    drop(silent);
    server.shutdown().await;
}

/// L1 的 `recv_timeout` 必须取消安全：短超时反复轮询不能丢掉半帧 / 让流错位。
///
/// 回归：旧实现 `read_exact` 逐字段读，被 `tokio::time::timeout` 打断时会丢掉
/// 已读的帧头字节 → 后续把 payload 当长度解析 → `LAN frame length … exceeds max`
/// （被控端读输入 / 控制端 500ms 轮询都走 `recv_timeout`，实机日志里出现过 27 MB 假长度）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lan_recv_timeout_is_cancel_safe() {
    let listener = LanListener::bind("127.0.0.1:0", CODE, "bob", "Bob")
        .await
        .expect("bind LAN listener");
    let addr = listener.local_addr().expect("lan local addr");
    let accept_task = tokio::spawn(async move { listener.accept().await });
    let mut client = tokio::time::timeout(
        Duration::from_secs(5),
        lan_connect(&addr.to_string(), CODE, "alice", "Alice"),
    )
    .await
    .expect("lan_connect timeout")
    .expect("lan_connect");
    let accepted = tokio::time::timeout(Duration::from_secs(5), accept_task)
        .await
        .expect("accept timeout")
        .expect("accept join")
        .expect("accept");
    let mut server = accepted.connection;

    // 大帧（200 KB，> LAN_READ_CHUNK）+ 后续小帧；延迟发送制造「超时时字节已在缓冲里」。
    let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let big_for_send = big.clone();
    let sender = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        client.send_bytes(&big_for_send).await.expect("send big");
        client.send_text("after big").await.expect("send text");
        tokio::time::sleep(Duration::from_millis(200)).await;
        client.close().await.expect("close");
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut received_big: Option<Vec<u8>> = None;
    while tokio::time::Instant::now() < deadline {
        match server.recv_timeout(Duration::from_millis(5)).await {
            Ok(Some(Message::Bytes(bytes))) => {
                received_big = Some(bytes);
                break;
            }
            Ok(Some(other)) => panic!("unexpected message before big frame: {other:?}"),
            Ok(None) => panic!("unexpected EOF before big frame"),
            Err(FlowError::Timeout { .. }) => continue,
            Err(error) => panic!("recv_timeout must not desync the LAN stream: {error}"),
        }
    }
    assert_eq!(
        received_big.as_deref(),
        Some(big.as_slice()),
        "200 KB 帧必须完整收到"
    );

    let mut next_text: Option<String> = None;
    while tokio::time::Instant::now() < deadline {
        match server.recv_timeout(Duration::from_millis(5)).await {
            Ok(Some(Message::Text(text))) => {
                next_text = Some(text);
                break;
            }
            Ok(Some(other)) => panic!("unexpected message after big frame: {other:?}"),
            Ok(None) => break,
            Err(FlowError::Timeout { .. }) => continue,
            Err(error) => panic!("stream desynced after big frame: {error}"),
        }
    }
    assert_eq!(next_text.as_deref(), Some("after big"));
    sender.await.expect("sender task");
    let _ = server.close().await;
}
