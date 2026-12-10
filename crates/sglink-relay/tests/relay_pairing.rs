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
fn signal_mailboxes_exchange_between_peers() {
    use std::io::{BufRead, BufReader, Write};

    let relay = Arc::new(Relay::bind("127.0.0.1:0").expect("bind"));
    let address = relay.local_addr().expect("addr").to_string();
    let _paired = relay.spawn();

    // 单次命令：连 → 发一行 → 读一行回复
    let command = |line: &str| -> String {
        let mut stream = std::net::TcpStream::connect(&address).expect("connect");
        stream
            .write_all(format!("{line}\n").as_bytes())
            .expect("write");
        let mut reader = BufReader::new(stream);
        let mut reply = String::new();
        reader.read_line(&mut reply).expect("read");
        reply.trim().to_string()
    };

    // A 把自己的候选放进 a 信箱
    assert_eq!(
        command("SGLINK-SIGNAL PUT room-9 a 10.0.0.1:5000"),
        "SGLINK-NONE"
    );
    // B 把候选放进 b 信箱，并取走 A 的
    assert_eq!(
        command("SGLINK-SIGNAL PUT room-9 b 10.0.0.2:6000"),
        "SGLINK-NONE"
    );
    assert_eq!(command("SGLINK-SIGNAL TAKE room-9 a"), "10.0.0.1:5000");
    // A 取走 B 的
    assert_eq!(command("SGLINK-SIGNAL TAKE room-9 b"), "10.0.0.2:6000");
    // 取过之后为空
    assert_eq!(command("SGLINK-SIGNAL TAKE room-9 a"), "SGLINK-NONE");
    // 房间隔离
    assert_eq!(command("SGLINK-SIGNAL TAKE room-other a"), "SGLINK-NONE");
}
