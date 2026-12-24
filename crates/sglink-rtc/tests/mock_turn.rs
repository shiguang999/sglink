// SPDX-License-Identifier: AGPL-3.0-or-later
//! **mock TURN 强制 relay** 测试（L4 兜底路径）。
//!
//! 仓库内自带一个最小的 RFC 5766/8656 TURN UDP relay 测试夹具（只实现本测试需要的
//! Allocate / Refresh / CreatePermission / ChannelBind / Send / Data + ChannelData 转发；
//! 不校验权限与凭据签名，仅用于验证 webrtc-rs 的 TURN 客户端路径）。测试流程：
//!
//! 1. 起 mock TURN（`127.0.0.1:<临时端口>`，UDP）；
//! 2. A 用 `RtcConfig::l4_url("turn:127.0.0.1:<port>?transport=udp", user, pass)`：
//!    `RTCIceTransportPolicy::Relay` → offer SDP 只应包含 `typ relay` 候选；
//! 3. B 用普通 host 候选（`RtcConfig::loopback()`）接 offer/answer；
//! 4. 断言 DataChannel 打开、双向文本/二进制消息到达（流量经 mock TURN relay 转发）。
//!
//! 该夹具只证明 webrtc-rs 的 TURN 客户端与 Relay 策略可用；**真实 coturn（9586/UDP、
//! multiplex-peer 补丁）未验证**，见 `docs/调研-WebRTC-spike.md`。
//!
//! 归属说明：协议交互思路参考了 webrtc-rs 0.21.5 自带的
//! `tests/data_channel_opens_without_keepalive_tick.rs`（MIT/Apache-2.0，
//! Copyright webrtc-rs contributors）；此处是按本仓库测试需要重写的最小独立夹具
//! （tokio + 手写状态机，仅单客户端），并非原样复制。若需在
//! `third_party/ATTRIBUTION.md` 登记，请由仓库维护者补充（本任务写入范围不含该文件）。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use rtc::crypto::default_provider;
use rtc::stun::attributes::{ATTR_NONCE, ATTR_REALM, ATTR_USERNAME};
use rtc::stun::error_code::CODE_UNAUTHORIZED;
use rtc::stun::integrity::MessageIntegrity;
use rtc::stun::message::{
    CLASS_ERROR_RESPONSE, CLASS_INDICATION, CLASS_SUCCESS_RESPONSE, Getter, METHOD_ALLOCATE,
    METHOD_CHANNEL_BIND, METHOD_CREATE_PERMISSION, METHOD_DATA, METHOD_REFRESH, METHOD_SEND,
    Message as StunMessage, MessageType, Setter, TransactionId,
};
use rtc::stun::textattrs::{Nonce, Realm, Username};
use rtc::turn::proto::chandata::ChannelData;
use rtc::turn::proto::channum::ChannelNumber;
use rtc::turn::proto::data::Data;
use rtc::turn::proto::lifetime::Lifetime;
use rtc::turn::proto::peeraddr::PeerAddress;
use rtc::turn::proto::relayaddr::RelayedAddress;
use sglink_rtc::{PeerEvent, RtcConfig, RtcPeer};
use tokio::net::UdpSocket;
use tokio::sync::oneshot;

mod common;
use common::recv_until;

const TURN_USER: &str = "sglink";
const TURN_PASS: &str = "sglink-test-secret";
const TURN_REALM: &str = "sglink.test";

/// 给需要长期凭据的 TURN 响应加上 MESSAGE-INTEGRITY（mock 用固定 realm/password）。
fn sign_turn_response(response: &mut StunMessage, request: &StunMessage) {
    let mut username = Username::new(ATTR_USERNAME, String::new());
    username.get_from(request).expect("authenticated request");
    let provider = default_provider().expect("built-in crypto provider");
    MessageIntegrity::new_long_term_integrity_with_provider(
        username.text,
        TURN_REALM.to_owned(),
        TURN_PASS.to_owned(),
        provider.crypto(),
    )
    .expect("derive TURN key")
    .add_to(response)
    .expect("sign TURN response");
}

/// 最小 TURN UDP relay 测试夹具：一个客户端 socket + 一个 relay socket。
struct MockTurn {
    /// 客户端应连接的 TURN 地址（`turn:<addr>?transport=udp`）。
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl MockTurn {
    async fn start() -> std::io::Result<Self> {
        let client_sock = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = client_sock.local_addr()?;
        let relay_sock = UdpSocket::bind("127.0.0.1:0").await?;
        let relay_addr = relay_sock.local_addr()?;

        let (shutdown, mut stop_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let mut client_buf = vec![0u8; 4096];
            let mut relay_buf = vec![0u8; 4096];
            let mut client_addr: Option<SocketAddr> = None;
            let mut peer_to_chan: HashMap<SocketAddr, ChannelNumber> = HashMap::new();
            let mut chan_to_peer: HashMap<ChannelNumber, SocketAddr> = HashMap::new();

            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    res = client_sock.recv_from(&mut client_buf) => {
                        let Ok((n, from)) = res else { break; };
                        client_addr = Some(from);
                        let pkt = client_buf[..n].to_vec();

                        // ChannelData：直接按 channel 号转发给 peer。
                        if ChannelData::is_channel_data(&pkt) {
                            let mut channel_data = ChannelData { raw: pkt, ..Default::default() };
                            if channel_data.decode().is_ok()
                                && let Some(&peer) = chan_to_peer.get(&channel_data.number)
                            {
                                let _ = relay_sock.send_to(&channel_data.data, peer).await;
                            }
                            continue;
                        }

                        let mut msg = StunMessage::new();
                        msg.raw = pkt;
                        if msg.decode().is_err() {
                            continue;
                        }

                        // Send indication：把 DATA 转发给 peer。
                        if msg.typ.method == METHOD_SEND && msg.typ.class == CLASS_INDICATION {
                            let mut peer = PeerAddress::default();
                            let mut data = Data::default();
                            if peer.get_from(&msg).is_ok() && data.get_from(&msg).is_ok() {
                                let _ = relay_sock
                                    .send_to(&data.0, SocketAddr::new(peer.ip, peer.port))
                                    .await;
                            }
                            continue;
                        }

                        let mut response = StunMessage::new();
                        let ok = match msg.typ.method {
                            // 首次 Allocate 无 NONCE → 401，要求长期凭据认证。
                            METHOD_ALLOCATE if msg.get(ATTR_NONCE).is_err() => response
                                .build(&[
                                    Box::new(msg.transaction_id),
                                    Box::new(MessageType::new(METHOD_ALLOCATE, CLASS_ERROR_RESPONSE)),
                                    Box::new(CODE_UNAUTHORIZED),
                                    Box::new(Realm::new(ATTR_REALM, TURN_REALM.to_owned())),
                                    Box::new(Nonce::new(ATTR_NONCE, "sglink-nonce".to_owned())),
                                ])
                                .is_ok(),
                            METHOD_ALLOCATE => response
                                .build(&[
                                    Box::new(msg.transaction_id),
                                    Box::new(MessageType::new(METHOD_ALLOCATE, CLASS_SUCCESS_RESPONSE)),
                                    Box::new(RelayedAddress {
                                        ip: relay_addr.ip(),
                                        port: relay_addr.port(),
                                    }),
                                    Box::new(Lifetime(Duration::from_secs(600))),
                                ])
                                .is_ok(),
                            METHOD_CREATE_PERMISSION => response
                                .build(&[
                                    Box::new(msg.transaction_id),
                                    Box::new(MessageType::new(
                                        METHOD_CREATE_PERMISSION,
                                        CLASS_SUCCESS_RESPONSE,
                                    )),
                                ])
                                .is_ok(),
                            METHOD_CHANNEL_BIND => {
                                let mut number = ChannelNumber::default();
                                let mut peer = PeerAddress::default();
                                if number.get_from(&msg).is_ok() && peer.get_from(&msg).is_ok() {
                                    let addr = SocketAddr::new(peer.ip, peer.port);
                                    chan_to_peer.insert(number, addr);
                                    peer_to_chan.insert(addr, number);
                                }
                                response
                                    .build(&[
                                        Box::new(msg.transaction_id),
                                        Box::new(MessageType::new(
                                            METHOD_CHANNEL_BIND,
                                            CLASS_SUCCESS_RESPONSE,
                                        )),
                                    ])
                                    .is_ok()
                            }
                            METHOD_REFRESH => response
                                .build(&[
                                    Box::new(msg.transaction_id),
                                    Box::new(MessageType::new(METHOD_REFRESH, CLASS_SUCCESS_RESPONSE)),
                                    Box::new(Lifetime(Duration::from_secs(600))),
                                ])
                                .is_ok(),
                            _ => false,
                        };

                        if ok {
                            if msg.get(ATTR_USERNAME).is_ok() {
                                sign_turn_response(&mut response, &msg);
                            }
                            let _ = client_sock.send_to(&response.raw, from).await;
                        }
                    }
                    res = relay_sock.recv_from(&mut relay_buf) => {
                        let Ok((n, peer)) = res else { break; };
                        let Some(c_addr) = client_addr else { continue; };
                        let payload = relay_buf[..n].to_vec();

                        if let Some(&number) = peer_to_chan.get(&peer) {
                            // 已 ChannelBind：用 ChannelData 回给客户端。
                            let mut channel_data = ChannelData {
                                number,
                                data: payload,
                                ..Default::default()
                            };
                            channel_data.encode();
                            let _ = client_sock.send_to(&channel_data.raw, c_addr).await;
                        } else {
                            // 尚未 ChannelBind：用 Data indication 回给客户端。
                            let mut indication = StunMessage::new();
                            if indication
                                .build(&[
                                    Box::new(TransactionId::new()),
                                    Box::new(MessageType::new(METHOD_DATA, CLASS_INDICATION)),
                                    Box::new(PeerAddress {
                                        ip: peer.ip(),
                                        port: peer.port(),
                                    }),
                                    Box::new(Data(payload)),
                                ])
                                .is_ok()
                            {
                                let _ = client_sock.send_to(&indication.raw, c_addr).await;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            addr,
            shutdown: Some(shutdown),
            task: Some(task),
        })
    }

    async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_channel_forced_relay_through_mock_turn() {
    let turn = MockTurn::start().await.expect("start mock TURN relay");

    // A：只配置 TURN + Relay 策略（L4 强制中继）。
    let a_config = RtcConfig::l4_url(
        format!("turn:{}?transport=udp", turn.addr),
        TURN_USER,
        TURN_PASS,
    )
    // 回环测试显式绑定 127.0.0.1:0（与 WP7a 探针一致）：避免 0.0.0.0:0 按全部网卡展开。
    .with_udp_addrs(["127.0.0.1:0".to_owned()]);
    assert_eq!(
        a_config.ice_transport_policy,
        sglink_rtc::RTCIceTransportPolicy::Relay
    );
    let a = RtcPeer::new(a_config).await.expect("A: create peer");

    // B：只用 host 候选（没有 STUN/TURN），接 A 的 relay 候选。
    let b = RtcPeer::new(RtcConfig::loopback())
        .await
        .expect("B: create peer");

    let offer = a.create_offer().await.expect("A: create offer");
    assert!(
        offer.contains("typ relay"),
        "Relay policy offer should carry a TURN relay candidate:\n{offer}"
    );
    assert!(
        !offer.contains("typ host"),
        "Relay policy must not gather host candidates:\n{offer}"
    );
    assert!(
        !offer.contains("typ srflx"),
        "Relay policy must not gather srflx candidates:\n{offer}"
    );

    let answer = b.accept_offer(&offer).await.expect("B: accept offer");
    assert!(
        answer.contains("typ host"),
        "answer should carry B's host candidate:\n{answer}"
    );
    a.accept_answer(&answer).await.expect("A: accept answer");

    let mut a_events = Vec::new();
    let mut b_events = Vec::new();

    recv_until(&a, "A ChannelOpen", &mut a_events, |event| {
        matches!(event, PeerEvent::ChannelOpen { .. })
    })
    .await;
    recv_until(&b, "B ChannelOpen", &mut b_events, |event| {
        matches!(event, PeerEvent::ChannelOpen { .. })
    })
    .await;

    assert!(a.is_connected(), "A should report connected via TURN relay");
    assert!(b.is_connected(), "B should report connected");
    assert!(
        a_events
            .iter()
            .any(|event| matches!(event, PeerEvent::Connected)),
        "A: Connected event missing: {a_events:?}"
    );

    // 一条文本 + 一条二进制往返，证明 DataChannel 数据确实经 TURN relay 转发。
    a.send_text("via-turn").await.expect("A: send text");
    recv_until(
        &b,
        "B Data via-turn",
        &mut b_events,
        |event| matches!(event, PeerEvent::Data { binary: false, data } if data == b"via-turn"),
    )
    .await;

    b.send_bytes(&[1, 2, 3]).await.expect("B: send bytes");
    recv_until(
        &a,
        "A Data binary reply",
        &mut a_events,
        |event| matches!(event, PeerEvent::Data { binary: true, data } if data == &[1, 2, 3]),
    )
    .await;

    a.close().await.expect("A: close");
    b.close().await.expect("B: close");
    turn.shutdown().await;
}
