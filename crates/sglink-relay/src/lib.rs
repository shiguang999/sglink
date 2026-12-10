// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 中继服务核心：两个设备加入同一「房间」后，中继把两侧字节流双向转发。
//!
//! 用于「不在同一局域网」的场景：双方都主动连到中继服务器（出站连接，无需公网端口映射），
//! 由中继完成配对与串流转发。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// 房间头最大长度。
pub const MAX_JOIN_HEADER: usize = 256;

/// 中继错误。
#[derive(Debug, thiserror::Error)]
pub enum RelayError {
    /// 网络/IO 错误。
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// 房间头格式错误。
    #[error("bad join header: {0}")]
    BadHeader(String),
}

#[derive(Debug, Default)]
struct Room {
    waiting: Option<TcpStream>,
}

/// 中继服务器。
#[derive(Debug)]
pub struct Relay {
    listener: TcpListener,
    rooms: Arc<Mutex<std::collections::HashMap<String, Room>>>,
}

impl Relay {
    /// 绑定监听地址。
    pub fn bind(address: &str) -> Result<Self, RelayError> {
        Ok(Self {
            listener: TcpListener::bind(address)?,
            rooms: Arc::new(Mutex::new(std::collections::HashMap::new())),
        })
    }

    /// 实际监听地址（`:0` 时用于测试）。
    pub fn local_addr(&self) -> Result<std::net::SocketAddr, RelayError> {
        Ok(self.listener.local_addr()?)
    }

    /// 接受连接并在后台线程里处理配对与转发。
    pub fn spawn(self: &Arc<Self>) -> Arc<Mutex<Vec<std::net::SocketAddr>>> {
        let paired = Arc::new(Mutex::new(Vec::new()));
        let rooms = self.rooms.clone();
        let listener = self.listener.try_clone().expect("clone listener");
        let paired_for_thread = paired.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let rooms = rooms.clone();
                let paired = paired_for_thread.clone();
                std::thread::spawn(move || {
                    if let Err(error) = handle_join(stream, &rooms, &paired) {
                        eprintln!("[relay] 连接处理失败: {error}");
                    }
                });
            }
        });
        paired
    }
}

fn handle_join(
    mut stream: TcpStream,
    rooms: &Arc<Mutex<std::collections::HashMap<String, Room>>>,
    paired: &Arc<Mutex<Vec<std::net::SocketAddr>>>,
) -> Result<(), RelayError> {
    let room = read_join_header(&mut stream)?;
    let peer = stream.peer_addr().ok();
    // 关键：不要把流 clone 后丢弃原件（clone 与原 fd 共享底层 socket，任一方释放都会影响读取），
    // 直接把流 move 进房间等待位，配对成功后 move 进转发线程。
    let waiting = {
        let mut guard = rooms.lock().expect("rooms");
        match guard.get_mut(&room) {
            Some(existing) if existing.waiting.is_some() => existing.waiting.take(),
            _ => {
                eprintln!(
                    "[relay] 房间 {room} 存入等待位 peer={:?}",
                    stream.peer_addr()
                );
                guard.entry(room.clone()).or_default().waiting = Some(stream);
                return Ok(());
            }
        }
    };
    let Some(first) = waiting else {
        return Ok(());
    };
    {
        let mut guard = rooms.lock().expect("rooms");
        guard.remove(&room);
    }
    println!(
        "[relay] 房间 {room} 配对成功 first_peer={:?} second_peer={:?}",
        first.peer_addr(),
        stream.peer_addr()
    );
    if let Some(addr) = peer
        && let Ok(mut list) = paired.lock()
    {
        list.push(addr);
    }
    pipe(first, stream, &room);
    Ok(())
}

fn read_join_header(stream: &mut TcpStream) -> Result<String, RelayError> {
    let mut buffer = Vec::with_capacity(MAX_JOIN_HEADER);
    let mut byte = [0u8; 1];
    while buffer.len() < MAX_JOIN_HEADER {
        let read = stream.read(&mut byte)?;
        if read == 0 {
            return Err(RelayError::BadHeader("connection closed".into()));
        }
        if byte[0] == b'\n' {
            break;
        }
        buffer.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&buffer);
    let trimmed = text.trim();
    let Some(room) = trimmed.strip_prefix("SGLINK-JOIN ") else {
        return Err(RelayError::BadHeader(trimmed.to_string()));
    };
    let room = room.trim();
    if room.is_empty() || room.len() > 64 {
        return Err(RelayError::BadHeader(room.to_string()));
    }
    Ok(room.to_string())
}

fn pipe(first: TcpStream, second: TcpStream, room: &str) {
    first.set_read_timeout(None).ok();
    second.set_read_timeout(None).ok();
    let room_in = room.to_string();
    let room_out = room.to_string();
    // 双向转发：每个方向一个线程，读原始流、写对端克隆，两条流在每个线程里都保持存活
    let (first_read, first_write) = match (first.try_clone(), first) {
        (Ok(clone), original) => (original, clone),
        (Err(error), _) => {
            eprintln!("[relay] 房间 {room} 克隆失败: {error}");
            return;
        }
    };
    let (second_read, second_write) = match (second.try_clone(), second) {
        (Ok(clone), original) => (original, clone),
        (Err(error), _) => {
            eprintln!("[relay] 房间 {room} 克隆失败: {error}");
            return;
        }
    };

    std::thread::spawn(move || {
        let mut from = first_read;
        let mut to = second_write;
        match std::io::copy(&mut from, &mut to) {
            Ok(bytes) => println!("[relay] 房间 {room_in} 上行转发 {bytes} 字节结束"),
            Err(error) => println!("[relay] 房间 {room_in} 上行转发错误: {error}"),
        }
    });
    std::thread::spawn(move || {
        let mut from = second_read;
        let mut to = first_write;
        match std::io::copy(&mut from, &mut to) {
            Ok(bytes) => println!("[relay] 房间 {room_out} 下行转发 {bytes} 字节结束"),
            Err(error) => println!("[relay] 房间 {room_out} 下行转发错误: {error}"),
        }
    });
}

/// 客户端：连接中继并声明房间号，返回可直接用于互联握手的流。
pub fn join_relay(address: &str, room: &str) -> std::io::Result<TcpStream> {
    let mut stream = TcpStream::connect(address)?;
    stream.set_nodelay(true).ok();
    stream.write_all(format!("SGLINK-JOIN {room}\n").as_bytes())?;
    stream.flush()?;
    Ok(stream)
}
