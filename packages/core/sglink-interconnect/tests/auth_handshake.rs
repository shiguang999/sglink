// SPDX-License-Identifier: AGPL-3.0-or-later
//! 经真实 TCP socket 的连接码认证 interconnect 握手。
//!
//! 这些测试覆盖完整的线上交换：Hello、AuthChallenge、AuthResponse。
//! 证明层面的边界情况（篡改、重放、常量时间比较）在
//! `sglink-identity::auth` 中测试；这里验证通道集成在真实流上
//! 正确使用了它们。

use std::net::{TcpListener, TcpStream};
use std::thread;

use sglink_identity::{
    AUTH_PROTOCOL_VERSION, AuthChallenge, AuthError, AuthResponse, ClientAuthState, ServerAuthState,
};
use sglink_interconnect::channel::{
    AUTH_CONTEXT, ChannelError, Link, LinkMessage, read_message, write_message,
};
use sglink_interconnect::{InterconnectHello, LinkRole, PhoneCapabilities};

const CODE: &str = "ABCDEF";
const WRONG_CODE: &str = "GHJKLM";
const PC_ID: &str = "ffeeddccbbaa99887766554433221100";
const PHONE_ID: &str = "00112233445566778899aabbccddeeff";

fn phone_hello() -> InterconnectHello {
    let mut hello = InterconnectHello::new(LinkRole::Phone, PHONE_ID, "pixel");
    hello.phone = PhoneCapabilities::android();
    hello
}

fn pc_hello() -> InterconnectHello {
    InterconnectHello::new(LinkRole::Pc, PC_ID, "desk")
}

fn bind_loopback() -> (TcpListener, std::net::SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    (listener, addr)
}

#[test]
fn tcp_authenticated_handshake_accepts_the_right_code() {
    let (listener, addr) = bind_loopback();
    let responder = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let link = Link::handshake_responder_with_code(&mut stream, &phone_hello(), CODE)
            .expect("responder accepts the right code");
        // 认证之后，普通消息在流上仍必须保持对齐。
        write_message(&mut stream, &LinkMessage::Pong("authed".into())).expect("pong");
        link
    });

    let mut stream = TcpStream::connect(addr).expect("connect");
    let link = Link::handshake_with_code(&mut stream, &pc_hello(), CODE)
        .expect("initiator accepts the right code");
    assert_eq!(link.peer_role, LinkRole::Phone);
    assert_eq!(link.peer.name, "pixel");
    assert_eq!(
        read_message(&mut stream).expect("read pong").expect("pong"),
        LinkMessage::Pong("authed".into())
    );

    let responder_link = responder.join().expect("responder thread");
    assert_eq!(responder_link.peer_role, LinkRole::Pc);
    assert_eq!(responder_link.peer.name, "desk");
}

#[test]
fn tcp_authenticated_handshake_rejects_the_wrong_code() {
    let (listener, addr) = bind_loopback();
    let responder = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        Link::handshake_responder_with_code(&mut stream, &phone_hello(), CODE)
    });

    let mut stream = TcpStream::connect(addr).expect("connect");
    let initiator = Link::handshake_with_code(&mut stream, &pc_hello(), WRONG_CODE);
    assert!(
        matches!(&initiator, Err(ChannelError::Auth(_))),
        "wrong code must fail initiator auth: {initiator:?}"
    );
    drop(stream);

    let responder = responder.join().expect("responder thread");
    assert!(
        responder.is_err(),
        "responder must not authenticate a peer that could not answer its challenge"
    );
}

#[test]
fn tcp_tampered_response_is_rejected() {
    let (listener, addr) = bind_loopback();
    let responder = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        Link::handshake_responder_with_code(&mut stream, &phone_hello(), CODE)
    });

    let mut stream = TcpStream::connect(addr).expect("connect");
    // 手工驱动发起方一侧，以便翻转证明中的一个字节。
    write_message(&mut stream, &LinkMessage::Hello(pc_hello())).expect("hello");
    let hello = read_message(&mut stream)
        .expect("read hello")
        .expect("hello message");
    assert!(matches!(hello, LinkMessage::Hello(_)));
    let challenge = match read_message(&mut stream)
        .expect("read challenge")
        .expect("challenge message")
    {
        LinkMessage::AuthChallenge(challenge) => challenge,
        other => panic!("expected auth challenge, got {other:?}"),
    };
    let client = ClientAuthState::new(CODE, challenge).expect("client accepts challenge");
    let mut response = client.respond();
    response.proof[0] ^= 0x01;
    write_message(&mut stream, &LinkMessage::AuthResponse(response)).expect("response");

    let responder = responder.join().expect("responder thread");
    assert!(
        matches!(
            &responder,
            Err(ChannelError::Auth(AuthError::InvalidResponseProof))
        ),
        "tampered response must fail with InvalidResponseProof: {responder:?}"
    );
}

#[test]
fn tcp_replayed_old_response_is_rejected() {
    // 记录一次早先同码同 ID 握手产生的有效响应。
    let mut earlier = ServerAuthState::new(CODE, PC_ID, PHONE_ID, AUTH_CONTEXT).expect("state");
    let earlier_challenge = earlier.challenge().clone();
    let old_response = ClientAuthState::new(CODE, earlier_challenge.clone())
        .expect("client")
        .respond();
    earlier
        .verify_response(&old_response)
        .expect("earlier handshake succeeds");

    let (listener, addr) = bind_loopback();
    let responder = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        Link::handshake_responder_with_code(&mut stream, &phone_hello(), CODE)
    });

    let mut stream = TcpStream::connect(addr).expect("connect");
    write_message(&mut stream, &LinkMessage::Hello(pc_hello())).expect("hello");
    let _ = read_message(&mut stream).expect("read hello");
    let fresh_challenge = match read_message(&mut stream)
        .expect("read challenge")
        .expect("challenge message")
    {
        LinkMessage::AuthChallenge(challenge) => challenge,
        other => panic!("expected auth challenge, got {other:?}"),
    };
    assert_ne!(
        fresh_challenge.nonce, earlier_challenge.nonce,
        "a new handshake must use a fresh nonce"
    );
    // 重放从早先握手中捕获的响应。
    write_message(
        &mut stream,
        &LinkMessage::AuthResponse(old_response.clone()),
    )
    .expect("replay");

    let responder = responder.join().expect("responder thread");
    assert!(
        matches!(
            &responder,
            Err(ChannelError::Auth(AuthError::NonceMismatch))
        ),
        "replayed response must fail with NonceMismatch: {responder:?}"
    );
}

#[test]
fn tcp_challenge_bound_to_another_handshake_is_rejected() {
    let (listener, addr) = bind_loopback();
    let responder = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let hello = read_message(&mut stream)
            .expect("read hello")
            .expect("hello");
        assert!(matches!(hello, LinkMessage::Hello(_)));
        write_message(&mut stream, &LinkMessage::Hello(phone_hello())).expect("our hello");
        // 对码而言是有效证明，但绑定的是另一个发起方设备 ID。
        let wrong_server =
            ServerAuthState::new(CODE, PHONE_ID, PHONE_ID, AUTH_CONTEXT).expect("server state");
        write_message(
            &mut stream,
            &LinkMessage::AuthChallenge(wrong_server.challenge().clone()),
        )
        .expect("challenge");
    });

    let mut stream = TcpStream::connect(addr).expect("connect");
    let initiator = Link::handshake_with_code(&mut stream, &pc_hello(), CODE);
    assert!(
        matches!(&initiator, Err(ChannelError::Protocol(_))),
        "a challenge bound to another device id must be rejected before proof check: {initiator:?}"
    );
    responder.join().expect("responder thread");
}

#[test]
fn auth_messages_roundtrip_over_frames() {
    let mut server = ServerAuthState::new(CODE, PC_ID, PHONE_ID, AUTH_CONTEXT).expect("state");
    let challenge = server.challenge().clone();
    assert_eq!(challenge.version, AUTH_PROTOCOL_VERSION);
    let response = ClientAuthState::new(CODE, challenge.clone())
        .expect("client")
        .respond();

    for message in [
        LinkMessage::AuthChallenge(challenge.clone()),
        LinkMessage::AuthResponse(response.clone()),
    ] {
        let frame = message.to_frame().expect("frame");
        assert_eq!(LinkMessage::from_frame(&frame).expect("decode"), message);
    }

    // 从线上解码出的响应仍能通过校验（且仍然绑定该 nonce，
    // 所以新的挑战会拒绝它）。
    server.verify_response(&response).expect("verified");
    assert_eq!(
        server.verify_response(&response),
        Err(AuthError::ChallengeUsed)
    );

    // 基本检查：线上类型正是 identity 的认证类型。
    let challenge: AuthChallenge = challenge;
    let response: AuthResponse = response;
    assert_eq!(challenge.nonce, response.nonce);
}
