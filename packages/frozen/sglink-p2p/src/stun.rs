// SPDX-License-Identifier: AGPL-3.0-or-later
//! 最小 STUN（RFC 5389）客户端：只做 Binding 请求与响应解析。
//!
//! 目的：拿到本机在 NAT 后的公网映射地址（`srflx` 候选），供 P2P 打洞使用。
//! 只实现 Binding（无鉴权、无 TURN），够用且无第三方依赖，便于离线单测。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// STUN 魔术字（RFC 5389）。
pub const MAGIC_COOKIE: u32 = 0x2112_A442;
/// Binding 请求消息类型。
pub const BINDING_REQUEST: u16 = 0x0001;
/// Binding 成功响应消息类型。
pub const BINDING_SUCCESS: u16 = 0x0101;
/// XOR-MAPPED-ADDRESS 属性类型。
pub const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
/// MAPPED-ADDRESS 属性类型（兼容旧实现）。
pub const ATTR_MAPPED_ADDRESS: u16 = 0x0001;

/// STUN 错误。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StunError {
    /// 消息太短。
    #[error("STUN 消息长度不足：{0}")]
    TooShort(usize),
    /// 类型不是 Binding 成功响应。
    #[error("不是 Binding 成功响应：0x{0:04X}")]
    NotSuccess(u16),
    /// 缺少地址属性。
    #[error("响应中缺少 XOR-MAPPED-ADDRESS / MAPPED-ADDRESS")]
    NoAddress,
    /// 地址族不支持。
    #[error("不支持的地址族：{0}")]
    BadFamily(u8),
    /// 属性长度非法。
    #[error("属性长度非法")]
    BadAttribute,
}

/// 生成 12 字节事务 ID（用时间与地址做源，避免额外依赖）。
pub fn transaction_id() -> [u8; 12] {
    let mut id = [0u8; 12];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    id[..8].copy_from_slice(&(now as u64).to_be_bytes());
    id[8..12].copy_from_slice(&(now as u32).rotate_left(7).to_be_bytes());
    id
}

/// 构造 Binding 请求（20 字节头，无属性）。
pub fn build_binding_request(transaction: &[u8; 12]) -> Vec<u8> {
    let mut message = Vec::with_capacity(20);
    message.extend_from_slice(&BINDING_REQUEST.to_be_bytes());
    message.extend_from_slice(&0u16.to_be_bytes()); // 属性长度 = 0
    message.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
    message.extend_from_slice(transaction);
    message
}

/// 解析 Binding 成功响应，返回映射到的公网地址。
pub fn parse_binding_response(message: &[u8]) -> Result<SocketAddr, StunError> {
    if message.len() < 20 {
        return Err(StunError::TooShort(message.len()));
    }
    let kind = u16::from_be_bytes([message[0], message[1]]);
    if kind != BINDING_SUCCESS {
        return Err(StunError::NotSuccess(kind));
    }
    let cookie = u32::from_be_bytes([message[4], message[5], message[6], message[7]]);
    if cookie != MAGIC_COOKIE {
        return Err(StunError::BadAttribute);
    }
    let length = u16::from_be_bytes([message[2], message[3]]) as usize;
    let end = (20 + length).min(message.len());

    let mut offset = 20;
    let mut fallback: Option<SocketAddr> = None;
    while offset + 4 <= end {
        let attr_type = u16::from_be_bytes([message[offset], message[offset + 1]]);
        let attr_len = u16::from_be_bytes([message[offset + 2], message[offset + 3]]) as usize;
        let value_start = offset + 4;
        let value_end = value_start + attr_len;
        if value_end > end {
            return Err(StunError::BadAttribute);
        }
        let value = &message[value_start..value_end];
        match attr_type {
            ATTR_XOR_MAPPED_ADDRESS => {
                return decode_address(value, Some(&message[4..8]));
            }
            ATTR_MAPPED_ADDRESS => {
                fallback = Some(decode_address(value, None)?);
            }
            _ => {}
        }
        // 属性按 4 字节对齐
        offset = value_end + ((4 - attr_len % 4) % 4);
    }
    fallback.ok_or(StunError::NoAddress)
}

fn decode_address(value: &[u8], xor_key: Option<&[u8]>) -> Result<SocketAddr, StunError> {
    if value.len() < 4 {
        return Err(StunError::BadAttribute);
    }
    let family = value[1];
    let mut port = u16::from_be_bytes([value[2], value[3]]);
    if let Some(key) = xor_key
        && key.len() == 4
    {
        port ^= u16::from_be_bytes([key[0], key[1]]);
    }
    match family {
        0x01 => {
            if value.len() < 8 {
                return Err(StunError::BadAttribute);
            }
            let mut octets = [value[4], value[5], value[6], value[7]];
            if let Some(key) = xor_key
                && key.len() == 4
            {
                for (index, byte) in octets.iter_mut().enumerate() {
                    *byte ^= key[index];
                }
            }
            Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(octets)), port))
        }
        0x02 => {
            if value.len() < 20 {
                return Err(StunError::BadAttribute);
            }
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&value[4..20]);
            if let Some(key) = xor_key
                && key.len() == 4
            {
                for (index, byte) in octets.iter_mut().enumerate() {
                    *byte ^= key[index % 4];
                }
            }
            Ok(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        other => Err(StunError::BadFamily(other)),
    }
}

/// 向 STUN 服务器发起一次 Binding 请求（阻塞，带超时）。
pub fn query(server: &SocketAddr, timeout: std::time::Duration) -> Result<SocketAddr, String> {
    use std::net::UdpSocket;
    let bind_addr = if server.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = UdpSocket::bind(bind_addr).map_err(|error| format!("bind: {error}"))?;
    socket
        .set_read_timeout(Some(timeout))
        .map_err(|error| format!("timeout: {error}"))?;
    let transaction = transaction_id();
    let request = build_binding_request(&transaction);
    socket
        .send_to(&request, server)
        .map_err(|error| format!("send: {error}"))?;
    let mut buffer = [0u8; 512];
    let (size, _) = socket
        .recv_from(&mut buffer)
        .map_err(|error| format!("recv: {error}"))?;
    let response = &buffer[..size];
    if response.len() >= 20 && response[8..20] != transaction {
        return Err("事务 ID 不匹配".to_string());
    }
    parse_binding_response(response).map_err(|error| error.to_string())
}

/// 自建 STUN（coturn：9585/UDP = STUN + TURN 控制，v7 定稿）。
pub const SELF_HOSTED_STUN: &str = "api.sglink.jdouzi.net:9585";

/// 常用公共 STUN 服务器（自建不可用时的兜底）。
pub fn default_servers() -> Vec<&'static str> {
    vec![
        SELF_HOSTED_STUN,
        "stun.l.google.com:19302",
        "stun1.l.google.com:19302",
        "stun.cloudflare.com:3478",
    ]
}

/// 从环境变量读取 STUN 列表（`SGLINK_STUN_SERVERS=a:3478,b:19302`），缺省用 [`default_servers`]。
pub fn servers_from_env() -> Vec<String> {
    match std::env::var("SGLINK_STUN_SERVERS") {
        Ok(value) if !value.trim().is_empty() => value
            .split(',')
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect(),
        _ => default_servers()
            .into_iter()
            .map(|item| item.to_string())
            .collect(),
    }
}

/// 依次尝试各 STUN 服务器，返回第一个可用的公网映射。
pub fn discover_public_address(timeout: std::time::Duration) -> Option<SocketAddr> {
    use std::net::ToSocketAddrs;
    for server in servers_from_env() {
        let Ok(mut addresses) = server.to_socket_addrs() else {
            continue;
        };
        let Some(address) = addresses.next() else {
            continue;
        };
        if let Ok(mapped) = query(&address, timeout) {
            return Some(mapped);
        }
    }
    None
}
