// SPDX-License-Identifier: AGPL-3.0-or-later
//! **mock TURN** 测试夹具（L4 端到端验证用）。
//!
//! 最小 RFC 5766/8656 TURN UDP relay：只实现本测试需要的 Allocate / Refresh /
//! CreatePermission / ChannelBind / Send / Data + ChannelData 转发；不校验权限与
//! 请求签名，仅用于验证 webrtc-rs 的 TURN 客户端 + `Relay` 策略 + `sglink-flow`
//! 的 L4 编排。
//!
//! 与 `packages/core/sglink-rtc/tests/mock_turn.rs` 的夹具同源（同一仓库、AGPL-3.0-or-later；
//! 协议交互思路参考 webrtc-rs 0.21.5 自带的
//! `tests/data_channel_opens_without_keepalive_tick.rs`，MIT/Apache-2.0，
//! Copyright webrtc-rs contributors）。此处按 flow 测试需要改为**按请求里的
//! username 动态派生密码**（`sglink_server::turn_password(secret, username)`），
//! 以便直接使用 `/api/turn-credentials` 签发的临时凭据；一个夹具只服务一个
//! TURN 客户端，L4 测试起两个夹具（offerer / answerer 各一个）。
//!
//! 该夹具只证明 webrtc-rs 的 TURN 客户端与 Relay 策略可用；**真实 coturn
//! （9586/UDP、multiplex-peer 补丁）仍未验证**。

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
use tokio::net::UdpSocket;
use tokio::sync::oneshot;

const TURN_REALM: &str = "sglink.test";

/// 给需要长期凭据的 TURN 响应加 `MESSAGE-INTEGRITY`：密码由服务端同一
/// `secret` + 请求里的 username 派生（与 coturn `use-auth-secret` 一致）。
fn sign_turn_response(response: &mut StunMessage, request: &StunMessage, secret: &str) {
    let mut username = Username::new(ATTR_USERNAME, String::new());
    username.get_from(request).expect("authenticated request");
    let password = sglink_server::turn_password(secret, &username.text);
    let provider = default_provider().expect("built-in crypto provider");
    MessageIntegrity::new_long_term_integrity_with_provider(
        username.text,
        TURN_REALM.to_owned(),
        password,
        provider.crypto(),
    )
    .expect("derive TURN key")
    .add_to(response)
    .expect("sign TURN response");
}

/// 最小 TURN UDP relay 测试夹具：一个客户端 socket + 一个 relay socket。
pub struct MockTurn {
    /// 客户端应连接的 TURN 地址（`turn:<addr>?transport=udp`）。
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl MockTurn {
    /// 启动 mock TURN；`secret` 与 sglink-server 的 `SGLINK_TURN_SECRET` 相同。
    pub async fn start(secret: impl Into<String>) -> std::io::Result<Self> {
        let secret = secret.into();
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
                                sign_turn_response(&mut response, &msg, &secret);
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

    /// 客户端应连接的 TURN 地址。
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// 停止夹具（等待后台 task 退出）。
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}
