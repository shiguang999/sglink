// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 中继服务核心：两个设备加入同一「房间」后，中继把两侧字节流双向转发。
//!
//! 用于「不在同一局域网」的场景：双方都主动连到中继服务器（出站连接，无需公网端口映射），
//! 由中继完成配对与串流转发。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// 设备目录条目默认有效期（秒）。
pub const DEFAULT_DIRECTORY_TTL_SECONDS: u64 = 180;

/// 目录条目：地址 + 登记时间。
#[derive(Debug, Clone)]
pub struct DirectoryEntry {
    /// 局域网地址（IP:端口）。
    pub address: String,
    /// 登记时间。
    pub registered_at: std::time::Instant,
}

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
    /// ICE 信令信箱：`房间号/角色` → 最近一条消息（另一侧来取）。
    signal_mailbox: Arc<Mutex<std::collections::HashMap<String, String>>>,
    rooms: Arc<Mutex<std::collections::HashMap<String, Room>>>,
    /// 设备目录：设备 ID → (局域网地址, 登记时间)（用于「ID 连接」自动寻址）。
    directory: Arc<Mutex<std::collections::HashMap<String, DirectoryEntry>>>,
    /// 目录条目有效期（秒）；超时后按未登记处理。
    directory_ttl: Arc<Mutex<u64>>,
}

impl Relay {
    /// 绑定监听地址。
    pub fn bind(address: &str) -> Result<Self, RelayError> {
        Ok(Self {
            listener: TcpListener::bind(address)?,
            rooms: Arc::new(Mutex::new(std::collections::HashMap::new())),
            signal_mailbox: Arc::new(Mutex::new(std::collections::HashMap::new())),
            directory: Arc::new(Mutex::new(std::collections::HashMap::new())),
            directory_ttl: Arc::new(Mutex::new(DEFAULT_DIRECTORY_TTL_SECONDS)),
        })
    }

    /// 设置目录条目有效期（秒）。
    pub fn set_directory_ttl(&self, seconds: u64) {
        if let Ok(mut value) = self.directory_ttl.lock() {
            *value = seconds;
        }
    }

    /// 实际监听地址（`:0` 时用于测试）。
    pub fn local_addr(&self) -> Result<std::net::SocketAddr, RelayError> {
        Ok(self.listener.local_addr()?)
    }

    /// 接受连接并在后台线程里处理配对与转发。
    pub fn spawn(self: &Arc<Self>) -> Arc<Mutex<Vec<std::net::SocketAddr>>> {
        let paired = Arc::new(Mutex::new(Vec::new()));
        let rooms = self.rooms.clone();
        let directory = self.directory.clone();
        let directory_ttl = self.directory_ttl.clone();
        let signal_mailbox = self.signal_mailbox.clone();
        let listener = self.listener.try_clone().expect("clone listener");
        let paired_for_thread = paired.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let rooms = rooms.clone();
                let directory = directory.clone();
                let directory_ttl = directory_ttl.clone();
                let signal_mailbox = signal_mailbox.clone();
                let paired = paired_for_thread.clone();
                std::thread::spawn(move || {
                    if let Err(error) = handle_command(
                        stream,
                        &rooms,
                        &directory,
                        &directory_ttl,
                        &signal_mailbox,
                        &paired,
                    ) {
                        eprintln!("[relay] 连接处理失败: {error}");
                    }
                });
            }
        });
        paired
    }
}

/// 读取第一行命令并分发：JOIN（配对转发）/ REGISTER（登记地址）/ LOOKUP（查询地址）。
fn handle_command(
    mut stream: TcpStream,
    rooms: &Arc<Mutex<std::collections::HashMap<String, Room>>>,
    directory: &Arc<Mutex<std::collections::HashMap<String, DirectoryEntry>>>,
    directory_ttl: &Arc<Mutex<u64>>,
    signal_mailbox: &Arc<Mutex<std::collections::HashMap<String, String>>>,
    paired: &Arc<Mutex<Vec<std::net::SocketAddr>>>,
) -> Result<(), RelayError> {
    let first_line = read_first_line(&mut stream)?;
    if let Some(rest) = first_line.strip_prefix("SGLINK-REGISTER ") {
        let mut parts = rest.split_whitespace();
        let device = parts.next().unwrap_or("").to_string();
        let address = parts.next().unwrap_or("").to_string();
        if device.is_empty() || address.is_empty() {
            return Err(RelayError::BadHeader(first_line));
        }
        if let Ok(mut map) = directory.lock() {
            map.insert(
                device.clone(),
                DirectoryEntry {
                    address: address.clone(),
                    registered_at: std::time::Instant::now(),
                },
            );
        }
        println!("[relay] 登记设备 {device} → {address}");
        return Ok(());
    }
    if let Some(rest) = first_line.strip_prefix("SGLINK-LOOKUP ") {
        let device = rest.trim();
        let ttl = directory_ttl
            .lock()
            .map(|value| *value)
            .unwrap_or(DEFAULT_DIRECTORY_TTL_SECONDS);
        let found = directory.lock().ok().and_then(|map| {
            map.get(device).and_then(|entry| {
                if entry.registered_at.elapsed() <= std::time::Duration::from_secs(ttl) {
                    Some(entry.address.clone())
                } else {
                    None
                }
            })
        });
        let reply = match found {
            Some(address) => format!("SGLINK-ADDR {address}\n"),
            None => "SGLINK-NONE\n".to_string(),
        };
        stream.write_all(reply.as_bytes())?;
        stream.flush()?;
        println!("[relay] 查询设备 {device} → {}", reply.trim());
        return Ok(());
    }
    // ICE 信令信箱：SGLINK-SIGNAL <PUT|TAKE> <房间号> <信箱名> [JSON]
    if let Some(rest) = first_line.strip_prefix("SGLINK-SIGNAL ") {
        let mut parts = rest.splitn(4, ' ');
        let action = parts.next().unwrap_or("").to_ascii_uppercase();
        let room = parts.next().unwrap_or("");
        let mailbox_name = parts.next().unwrap_or("");
        let payload = parts.next().unwrap_or("");
        if room.is_empty() || mailbox_name.is_empty() {
            return Err(RelayError::BadHeader(first_line));
        }
        let key = format!("{room}/{mailbox_name}");
        let reply = {
            let mut mailbox = signal_mailbox.lock().expect("signal");
            match action.as_str() {
                "PUT" => {
                    if payload.is_empty() {
                        return Err(RelayError::BadHeader(first_line));
                    }
                    mailbox.insert(key, payload.to_string());
                    None
                }
                "TAKE" => mailbox.remove(&key),
                _ => return Err(RelayError::BadHeader(first_line)),
            }
        };
        stream.write_all(format!("{}\n", reply.as_deref().unwrap_or("SGLINK-NONE")).as_bytes())?;
        stream.flush()?;
        println!(
            "[relay] 信令 {room}/{mailbox_name} {action} → {}",
            if reply.is_some() {
                "已取出"
            } else {
                "空/已暂存"
            }
        );
        return Ok(());
    }
    let Some(room) = first_line.strip_prefix("SGLINK-JOIN ") else {
        return Err(RelayError::BadHeader(first_line));
    };
    handle_join(stream, room.trim(), rooms, paired)
}

fn read_first_line(stream: &mut TcpStream) -> Result<String, RelayError> {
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
    Ok(String::from_utf8_lossy(&buffer).trim().to_string())
}

/// 加入房间：先到者等待，第二方到达后开始双向转发。
fn handle_join(
    stream: TcpStream,
    room: &str,
    rooms: &Arc<Mutex<std::collections::HashMap<String, Room>>>,
    paired: &Arc<Mutex<Vec<std::net::SocketAddr>>>,
) -> Result<(), RelayError> {
    let room = room.to_string();
    let peer = stream.peer_addr().ok();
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
        peer
    );
    if let Some(addr) = peer
        && let Ok(mut list) = paired.lock()
    {
        list.push(addr);
    }
    pipe(first, stream, &room);
    Ok(())
}

/// 客户端：向中继登记本机地址（用于「ID 连接」自动寻址）。
pub fn register_device(address: &str, device_id: &str, lan_address: &str) -> std::io::Result<()> {
    let mut stream = TcpStream::connect(address)?;
    stream.set_nodelay(true).ok();
    stream.write_all(format!("SGLINK-REGISTER {device_id} {lan_address}\n").as_bytes())?;
    stream.flush()
}

/// 客户端：查询设备地址。
pub fn lookup_device(address: &str, device_id: &str) -> std::io::Result<Option<String>> {
    let mut stream = TcpStream::connect(address)?;
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .ok();
    stream.write_all(format!("SGLINK-LOOKUP {device_id}\n").as_bytes())?;
    stream.flush()?;
    let mut line = String::new();
    stream.read_to_string(&mut line)?;
    let line = line.trim();
    Ok(line
        .strip_prefix("SGLINK-ADDR ")
        .map(|value| value.trim().to_string()))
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
