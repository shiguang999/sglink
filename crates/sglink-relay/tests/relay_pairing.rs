// SPDX-License-Identifier: AGPL-3.0-or-later
//! 中继配对与转发测试：两个客户端加入同一房间后，双向数据必须原样转发。

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use sglink_relay::{Relay, join_relay};

#[test]
fn relay_pairs_and_pipes_both_directions() {
    let relay = Arc::new(Relay::bind("127.0.0.1:0").expect("bind"));
    let address = relay.local_addr().expect("addr").to_string();
    let _paired = relay.spawn();

    let mut first = join_relay(&address, "room-42").expect("join first");
    // 让第一个连接的 accept 线程完成注册后再加入第二个，避免配对时抢到空位
    std::thread::sleep(Duration::from_millis(400));
    let mut second = join_relay(&address, "room-42").expect("join second");
    std::thread::sleep(Duration::from_millis(200));

    first.set_read_timeout(Some(Duration::from_secs(2))).ok();
    second.set_read_timeout(Some(Duration::from_secs(2))).ok();

    first.write_all(b"hello-from-first").expect("write first");
    let mut buffer = [0u8; 32];
    let read = second.read(&mut buffer).expect("read second");
    assert_eq!(&buffer[..read], b"hello-from-first");

    second
        .write_all(b"reply-from-second")
        .expect("write second");
    let read = first.read(&mut buffer).expect("read first");
    assert_eq!(&buffer[..read], b"reply-from-second");
}

#[test]
fn different_rooms_do_not_pair() {
    let relay = Arc::new(Relay::bind("127.0.0.1:0").expect("bind"));
    let address = relay.local_addr().expect("addr").to_string();
    let _paired = relay.spawn();

    let mut a = join_relay(&address, "room-a").expect("join a");
    let mut b = join_relay(&address, "room-b").expect("join b");
    a.set_read_timeout(Some(Duration::from_millis(400))).ok();
    b.set_read_timeout(Some(Duration::from_millis(400))).ok();

    a.write_all(b"only-a").expect("write a");
    let mut buffer = [0u8; 16];
    assert!(b.read(&mut buffer).is_err(), "不同房间不应收到数据");
}

#[test]
fn directory_register_and_lookup() {
    let relay = Arc::new(Relay::bind("127.0.0.1:0").expect("bind"));
    let address = relay.local_addr().expect("addr").to_string();
    let _paired = relay.spawn();

    // 未登记时查询为空
    let none = sglink_relay::lookup_device(&address, "621359144").expect("lookup");
    assert!(none.is_none());

    // 登记后能查到
    sglink_relay::register_device(&address, "621359144", "192.168.1.238:19222").expect("register");
    std::thread::sleep(Duration::from_millis(150));
    let found = sglink_relay::lookup_device(&address, "621359144").expect("lookup");
    assert_eq!(found.as_deref(), Some("192.168.1.238:19222"));
}

#[test]
fn directory_entries_expire_after_ttl() {
    let relay = Arc::new(Relay::bind("127.0.0.1:0").expect("bind"));
    relay.set_directory_ttl(1);
    let address = relay.local_addr().expect("addr").to_string();
    let _paired = relay.spawn();

    sglink_relay::register_device(&address, "123456789", "10.0.0.5:19222").expect("register");
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        sglink_relay::lookup_device(&address, "123456789")
            .expect("lookup")
            .as_deref(),
        Some("10.0.0.5:19222")
    );

    // 超过 TTL 后应视为未登记
    std::thread::sleep(Duration::from_millis(1600));
    assert!(
        sglink_relay::lookup_device(&address, "123456789")
            .expect("lookup after ttl")
            .is_none(),
        "过期条目不应再返回地址"
    );
}

#[test]
fn signal_messages_are_relayed_between_peers() {
    use std::io::{BufRead, BufReader, Write};

    let relay = Arc::new(Relay::bind("127.0.0.1:0").expect("bind"));
    let address = relay.local_addr().expect("addr").to_string();
    let _paired = relay.spawn();

    // A（发起方）put 自己的 Offer：暂存进 A 信箱，等对端来取
    let mut a = std::net::TcpStream::connect(&address).expect("connect a");
    a.write_all(b"SGLINK-SIGNAL room-9 put {\"t\":\"Offer\"}\n")
        .expect("a put");
    let mut reader_a = BufReader::new(a.try_clone().expect("clone a"));
    let mut line = String::new();
    reader_a.read_line(&mut line).expect("read a");
    assert_eq!(line.trim(), "SGLINK-NONE", "A 先投递时无人取走");

    // B（应答方）put 自己的 Answer，同时取走 A 的 Offer
    let mut b = std::net::TcpStream::connect(&address).expect("connect b");
    b.write_all(b"SGLINK-SIGNAL room-9 take {\"t\":\"Answer\"}\n")
        .expect("b take");
    let mut reader_b = BufReader::new(b.try_clone().expect("clone b"));
    let mut line_b = String::new();
    reader_b.read_line(&mut line_b).expect("read b");
    assert_eq!(line_b.trim(), "{\"t\":\"Offer\"}", "B 应取到 A 的 Offer");

    // A 再次投递：同一连接上复用，需新开一条连接（中继每条连接处理一条命令）
    let mut a2 = std::net::TcpStream::connect(&address).expect("connect a2");
    a2.write_all(b"SGLINK-SIGNAL room-9 put {\"t\":\"Candidate\"}\n")
        .expect("a put 2");
    let mut reader_a2 = BufReader::new(a2.try_clone().expect("clone a2"));
    let mut line2 = String::new();
    reader_a2.read_line(&mut line2).expect("read a2");
    assert_eq!(line2.trim(), "{\"t\":\"Answer\"}", "A 应取到 B 的 Answer");

    // 不同房间不串消息
    let mut c = std::net::TcpStream::connect(&address).expect("connect c");
    c.write_all(b"SGLINK-SIGNAL room-other put {\"t\":\"X\"}\n")
        .expect("c put");
    let mut reader_c = BufReader::new(c.try_clone().expect("clone c"));
    let mut line_c = String::new();
    reader_c.read_line(&mut line_c).expect("read c");
    assert_eq!(line_c.trim(), "SGLINK-NONE", "其他房间不应拿到消息");
}
