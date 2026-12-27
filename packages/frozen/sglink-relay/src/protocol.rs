// SPDX-License-Identifier: AGPL-3.0-or-later
//! mxpyrd 中继协议的 1:1 复刻（帧定义与编解码）。
//!
//! 唯一事实来源：`desk-gitea-demo/mxpyrd/mxpyrd_server/internal/transport/frame.go`
//! （mxpyrd 墨雪飘影远程，见 `third_party/ATTRIBUTION.md` 第 10 行）。**不要**在本文件里
//! 发明新帧或改字段名/JSON key：字段名、`omitempty` 语义、4 字节大端长度前缀、
//! `maxFrame = 64 << 10` 上限都与 Go 版逐字对应。
//!
//! ```text
//! +--------+--------+--------+--------+----------------------------+
//! |            length (uint32, BE)    |  JSON body (length bytes)  |
//! +--------+--------+--------+--------+----------------------------+
//! ```
//!
//! 帧类型与方向（与 Go 版注释一一对应）：
//!
//! | `t` | 方向 | 含义 |
//! |---|---|---|
//! | `register` | host → server | 以 `key` 保持在线 |
//! | `registered` | server → host | 注册成功 |
//! | `incoming` | server → host | 有 viewer 想连 `sid` |
//! | `accept` | host → server（新连接） | 我接单 `sid` |
//! | `connect` | viewer → server | 把我接到 `key` |
//! | `paired` | server → 双方 | 信令通道已通 |
//! | `error` | server → 任意 | 错误（`msg`） |
//! | `ping` / `pong` | 双方 | 心跳 |
//! | `offer` / `answer` / `cand` | 双方互转 | ICE 信令 |
//! | `p2p-ok` | viewer | 直连验证完成 |
//! | `relay` | viewer | 把本连接切成中继 |
//! | `relay-ack` | host | 已切，裸字节随之而来 |
//! | `no-p2p` | host | 拒绝直连 |
//! | `request-id` | device → ID server | 申请/确认 ID |
//! | `id` | ID server → device | `room` 就是你的 ID |
//! | `relay-to` | ID server → 双方 | 到 `addr` 用 `tok` 继续 |
//! | `join` | 两端 → relay | 我是 `tok` 的 `mode`（`v`/`h`）侧 |
//! | `status` | 任意 → relay | 负载 `n` / 上限 `max` |

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// 单帧上限，对应 Go 版 `const maxFrame = 64 << 10`（64 KiB）。
pub const MAX_FRAME: usize = 64 << 10;

/// 协议版本，对应 Go 版 `const protoVersion = 2`（理解 `relay-to` 与设备密钥）。
pub const PROTO_VERSION: i32 = 2;

/// `t` 字段的全部取值（顺序与 Go 版常量块一致）。
pub mod frame_type {
    /// host → server：以 `key` 保持在线。
    pub const REGISTER: &str = "register";
    /// server → host：注册成功。
    pub const REGISTERED: &str = "registered";
    /// server → host：有 viewer 想连 `sid`。
    pub const INCOMING: &str = "incoming";
    /// host → server（新连接）：我接单 `sid`。
    pub const ACCEPT: &str = "accept";
    /// viewer → server：把我接到 `key`。
    pub const CONNECT: &str = "connect";
    /// server → 双方：信令通道已通。
    pub const PAIRED: &str = "paired";
    /// server → 任意：错误。
    pub const ERROR: &str = "error";
    /// 心跳请求。
    pub const PING: &str = "ping";
    /// 心跳应答。
    pub const PONG: &str = "pong";
    /// 转发帧：ICE `ufrag`/`pwd` + 期望模式。
    pub const OFFER: &str = "offer";
    /// 转发帧：ICE `ufrag`/`pwd`。
    pub const ANSWER: &str = "answer";
    /// 转发帧：一条 ICE 候选。
    pub const CAND: &str = "cand";
    /// viewer：直连已验证，信令结束。
    pub const P2P_OK: &str = "p2p-ok";
    /// viewer：把本连接切成中继。
    pub const RELAY: &str = "relay";
    /// host：已切成中继，裸字节随之而来。
    pub const RELAY_ACK: &str = "relay-ack";
    /// host：拒绝直连。
    pub const NO_P2P: &str = "no-p2p";
    /// device → ID server：申请/确认 ID。
    pub const REQUEST_ID: &str = "request-id";
    /// ID server → device：`room` 就是你的 ID。
    pub const ASSIGNED: &str = "id";
    /// ID server → 双方：到 `addr` 用 `tok` 继续。
    pub const RELAY_TO: &str = "relay-to";
    /// 两端 → relay：我是 `tok` 的 `mode`（`v`/`h`）侧。
    pub const JOIN: &str = "join";
    /// 任意 → relay：负载通报。
    pub const STATUS: &str = "status";
}

/// `t` 的全部取值，供测试与文档枚举（与 [`frame_type`] 同步）。
pub const ALL_FRAME_TYPES: &[&str] = &[
    frame_type::REGISTER,
    frame_type::REGISTERED,
    frame_type::INCOMING,
    frame_type::ACCEPT,
    frame_type::CONNECT,
    frame_type::PAIRED,
    frame_type::ERROR,
    frame_type::PING,
    frame_type::PONG,
    frame_type::OFFER,
    frame_type::ANSWER,
    frame_type::CAND,
    frame_type::P2P_OK,
    frame_type::RELAY,
    frame_type::RELAY_ACK,
    frame_type::NO_P2P,
    frame_type::REQUEST_ID,
    frame_type::ASSIGNED,
    frame_type::RELAY_TO,
    frame_type::JOIN,
    frame_type::STATUS,
];

/// `omitempty` 语义：`None` 或空串都不序列化（与 Go 一致）。
fn is_empty_option(value: &Option<String>) -> bool {
    value.as_deref().is_none_or(str::is_empty)
}

/// `omitempty` 语义：`None` 或 `0` 都不序列化。
fn is_zero_option(value: &Option<i32>) -> bool {
    value.is_none_or(|number| number == 0)
}

/// `omitempty` 语义：`None` 或 `0` 都不序列化。
fn is_zero_i64(value: &Option<i64>) -> bool {
    value.is_none_or(|number| number == 0)
}

/// 一帧 mxpyrd 消息。
///
/// 字段顺序、JSON key 与 `omitempty` 语义都照抄 Go 的 `type frame struct`：值为
/// `None`/`0` 的字段不参与序列化，因此与 Go 端产出的 JSON 逐字节一致。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    /// 帧类型，见 [`frame_type`]。缺省为空串（Go 的零值，服务端会回 `unknown request`）。
    #[serde(default)]
    pub t: String,
    /// host 注册/连接时用的房间键（sha256(room, token) 的十六进制，64 字符）。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub key: Option<String>,
    /// 会话 id。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub sid: Option<String>,
    /// 连接模式（`lan`/`auto`/`p2p`/`relay`；`join` 里是 `v`/`h`）。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub mode: Option<String>,
    /// ICE ufrag。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub ufrag: Option<String>,
    /// ICE pwd。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub pwd: Option<String>,
    /// 一条 ICE 候选（marshal 后的字符串）。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub cand: Option<String>,
    /// 错误文案（`error`）/ 说明（`no-p2p`）。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub msg: Option<String>,
    /// 协议版本；`0` 不序列化。
    #[serde(default, skip_serializing_if = "is_zero_option")]
    pub ver: Option<i32>,
    /// `register`：被控端监听实例 id（跨重连识别同一实例）。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub id: Option<String>,

    // ---- v2 字段 ----
    /// `request-id`：期望的 ID；`id`/`register`：分配/使用的 ID。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub room: Option<String>,
    /// 设备公钥（Ed25519，hex）。JSON key 是 `pub`，这里改名以避开 Rust 关键字。
    #[serde(default, rename = "pub", skip_serializing_if = "is_empty_option")]
    pub pub_key: Option<String>,
    /// 签名时间（Unix 秒）。
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub ts: Option<i64>,
    /// 设备签名（hex）。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub sig: Option<String>,
    /// `relay-to`：中继地址。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub addr: Option<String>,
    /// `relay-to` / `join`：中继工单。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub tok: Option<String>,
    /// `status`：当前中继中的会话数。
    #[serde(default, skip_serializing_if = "is_zero_option")]
    pub n: Option<i32>,
    /// `status`：会话上限，`0` 表示不限。
    #[serde(default, skip_serializing_if = "is_zero_option")]
    pub max: Option<i32>,

    // ---- v3 准入密钥 ----
    /// `acc`：知道服务器准入密钥的 HMAC 证明（见 mxpyrd `access.go`）。
    #[serde(default, skip_serializing_if = "is_empty_option")]
    pub acc: Option<String>,
}

impl Frame {
    /// 以帧类型构造空帧。
    pub fn new(kind: &str) -> Self {
        Self {
            t: kind.to_string(),
            ..Self::default()
        }
    }

    /// 便捷设置 `key`。
    #[must_use]
    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// 便捷设置 `sid`。
    #[must_use]
    pub fn with_sid(mut self, sid: impl Into<String>) -> Self {
        self.sid = Some(sid.into());
        self
    }

    /// 便捷设置 `msg`。
    #[must_use]
    pub fn with_msg(mut self, msg: impl Into<String>) -> Self {
        self.msg = Some(msg.into());
        self
    }

    /// 便捷设置 `mode`。
    #[must_use]
    pub fn with_mode(mut self, mode: impl Into<String>) -> Self {
        self.mode = Some(mode.into());
        self
    }

    /// 便捷设置 `room`。
    #[must_use]
    pub fn with_room(mut self, room: impl Into<String>) -> Self {
        self.room = Some(room.into());
        self
    }

    /// 便捷设置 `addr`。
    #[must_use]
    pub fn with_addr(mut self, addr: impl Into<String>) -> Self {
        self.addr = Some(addr.into());
        self
    }

    /// 便捷设置 `tok`。
    #[must_use]
    pub fn with_tok(mut self, tok: impl Into<String>) -> Self {
        self.tok = Some(tok.into());
        self
    }

    /// 便捷设置 `ver`。
    #[must_use]
    pub fn with_ver(mut self, ver: i32) -> Self {
        self.ver = Some(ver);
        self
    }

    /// 便捷设置 `status` 的 `n` / `max`。
    #[must_use]
    pub fn with_status(mut self, n: i32, max: i32) -> Self {
        self.n = Some(n);
        self.max = Some(max);
        self
    }

    /// `key` 或空串。
    pub fn key(&self) -> &str {
        self.key.as_deref().unwrap_or("")
    }

    /// `sid` 或空串。
    pub fn sid(&self) -> &str {
        self.sid.as_deref().unwrap_or("")
    }

    /// `mode` 或空串。
    pub fn mode(&self) -> &str {
        self.mode.as_deref().unwrap_or("")
    }

    /// `room` 或空串。
    pub fn room(&self) -> &str {
        self.room.as_deref().unwrap_or("")
    }

    /// `msg` 或空串。
    pub fn msg(&self) -> &str {
        self.msg.as_deref().unwrap_or("")
    }

    /// `ver`，缺省按 0（Go 的零值）处理。
    pub fn ver(&self) -> i32 {
        self.ver.unwrap_or(0)
    }

    /// `ts`，缺省按 0 处理。
    pub fn ts(&self) -> i64 {
        self.ts.unwrap_or(0)
    }

    /// `n`，缺省按 0 处理。
    pub fn n(&self) -> i32 {
        self.n.unwrap_or(0)
    }

    /// `max`，缺省按 0 处理。
    pub fn max(&self) -> i32 {
        self.max.unwrap_or(0)
    }

    /// JSON 正文（不含长度前缀），等价于 Go 的 `json.Marshal(f)`。
    pub fn to_json(&self) -> Result<Vec<u8>, ProtocolError> {
        serde_json::to_vec(self).map_err(ProtocolError::Json)
    }

    /// 从 JSON 正文解析（不含长度前缀）。
    pub fn from_json(body: &[u8]) -> Result<Self, ProtocolError> {
        serde_json::from_slice(body).map_err(ProtocolError::Json)
    }
}

/// 帧编解码错误。
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    /// 底层 IO 失败。
    #[error("io: {0}")]
    Io(#[from] io::Error),
    /// 一帧超过 [`MAX_FRAME`]，对应 Go 的 `frame too large`。
    #[error("frame too large: {len} bytes (max {MAX_FRAME})")]
    TooLarge {
        /// 实际长度。
        len: usize,
    },
    /// 读到的长度前缀为 0 或超限，对应 Go 的 `bad frame length %d`。
    #[error("bad frame length {0}")]
    BadLength(u32),
    /// JSON 解析失败，对应 Go 的 `bad frame: %w`。
    #[error("bad frame: {0}")]
    Json(serde_json::Error),
}

/// 写出一帧：4 字节大端长度 + JSON 正文，对应 Go 的 `writeFrame`。
pub fn write_frame(writer: &mut impl Write, frame: &Frame) -> Result<(), ProtocolError> {
    let body = frame.to_json()?;
    if body.len() > MAX_FRAME {
        return Err(ProtocolError::TooLarge { len: body.len() });
    }
    let mut buffer = Vec::with_capacity(4 + body.len());
    buffer.extend_from_slice(&(body.len() as u32).to_be_bytes());
    buffer.extend_from_slice(&body);
    writer.write_all(&buffer)?;
    Ok(())
}

/// 读出一帧，对应 Go 的 `readFrame`。
pub fn read_frame(reader: &mut impl Read) -> Result<Frame, ProtocolError> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header);
    if length == 0 || length as usize > MAX_FRAME {
        return Err(ProtocolError::BadLength(length));
    }
    let mut body = vec![0u8; length as usize];
    reader.read_exact(&mut body)?;
    Frame::from_json(&body)
}

/// 把一帧编码成带长度前缀的字节串（测试与 WS 适配用）。
pub fn encode(frame: &Frame) -> Result<Vec<u8>, ProtocolError> {
    let mut buffer = Vec::new();
    write_frame(&mut buffer, frame)?;
    Ok(buffer)
}

/// 从带长度前缀的字节串解出一帧（测试用）。
pub fn decode(bytes: &[u8]) -> Result<Frame, ProtocolError> {
    let mut cursor = bytes;
    read_frame(&mut cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_frame_type_round_trips() {
        for kind in ALL_FRAME_TYPES {
            let frame = Frame::new(kind);
            let encoded = encode(&frame).expect("encode");
            let decoded = decode(&encoded).expect("decode");
            assert_eq!(decoded, frame, "frame type {kind} must round-trip");
            assert_eq!(decoded.t, *kind);
        }
    }

    #[test]
    fn full_frame_round_trips_with_every_field() {
        let frame = Frame {
            t: frame_type::REGISTER.to_string(),
            key: Some("a".repeat(64)),
            sid: Some("sid-1".to_string()),
            mode: Some("auto".to_string()),
            ufrag: Some("ufrag".to_string()),
            pwd: Some("pwd".to_string()),
            cand: Some("candidate:1 1 udp 1 1.2.3.4 5000 typ host".to_string()),
            msg: Some("消息".to_string()),
            ver: Some(PROTO_VERSION),
            id: Some("inst-1".to_string()),
            room: Some("621359144".to_string()),
            pub_key: Some("ab".repeat(32)),
            ts: Some(1_700_000_000),
            sig: Some("cd".repeat(64)),
            addr: Some("relay.example:9528".to_string()),
            tok: Some("tok".to_string()),
            n: Some(3),
            max: Some(100),
            acc: Some("ef".repeat(32)),
        };
        let bytes = encode(&frame).expect("encode");
        assert_eq!(decode(&bytes).expect("decode"), frame);
        // JSON key 与 Go 版逐字一致（含 `pub`，本结构里叫 pub_key 以避开关键字）。
        let body = frame.to_json().expect("json");
        let value: serde_json::Value = serde_json::from_slice(&body).expect("value");
        for key in [
            "t", "key", "sid", "mode", "ufrag", "pwd", "cand", "msg", "ver", "id", "room", "pub",
            "ts", "sig", "addr", "tok", "n", "max", "acc",
        ] {
            assert!(value.get(key).is_some(), "missing JSON field {key}");
        }
    }

    #[test]
    fn empty_fields_are_omitted_like_go_omitempty() {
        let frame = Frame::new(frame_type::PING);
        let body = frame.to_json().expect("json");
        assert_eq!(body, br#"{"t":"ping"}"#);

        // `ver: 0` 与空字符串同样不序列化（Go 的 omitempty）。
        let mut zeroed = Frame::new(frame_type::REGISTERED);
        zeroed.ver = Some(0);
        zeroed.msg = Some(String::new());
        assert_eq!(zeroed.to_json().expect("json"), br#"{"t":"registered"}"#);
    }

    #[test]
    fn go_style_wire_bytes_are_accepted() {
        // 直接来自 Go 端 json.Marshal 的形状。
        let body = br#"{"t":"incoming","sid":"abc","mode":"relay"}"#;
        let mut wire = Vec::new();
        wire.extend_from_slice(&(body.len() as u32).to_be_bytes());
        wire.extend_from_slice(body);
        let frame = decode(&wire).expect("decode");
        assert_eq!(frame.t, frame_type::INCOMING);
        assert_eq!(frame.sid(), "abc");
        assert_eq!(frame.mode(), "relay");
        assert_eq!(frame.ver(), 0);
    }

    #[test]
    fn frame_size_limit_is_64_kib() {
        assert_eq!(MAX_FRAME, 65_536);

        // 64 KiB 正文可以过（用 room 撑满）。
        let head = br#"{"t":"error","msg":""#.len();
        let tail = br#""}"#.len();
        let text = "x".repeat(MAX_FRAME - head - tail);
        let frame = Frame::new(frame_type::ERROR).with_msg(text);
        let body = frame.to_json().expect("json");
        assert_eq!(body.len(), MAX_FRAME);
        assert!(encode(&frame).is_ok(), "exactly 64 KiB must be accepted");

        // 多 1 字节必须被拒绝。
        let frame = Frame::new(frame_type::ERROR).with_msg("y".repeat(MAX_FRAME));
        assert!(matches!(
            encode(&frame),
            Err(ProtocolError::TooLarge { .. })
        ));

        // 长度前缀声明超过 64 KiB 时读取侧同样拒绝。
        for bad in [0u32, (MAX_FRAME as u32) + 1, u32::MAX] {
            let mut wire = bad.to_be_bytes().to_vec();
            wire.extend_from_slice(b"{}");
            assert!(
                matches!(decode(&wire), Err(ProtocolError::BadLength(_))),
                "length {bad} must be rejected"
            );
        }
    }

    #[test]
    fn truncated_and_malformed_frames_fail() {
        let frame = Frame::new(frame_type::PAIRED);
        let wire = encode(&frame).expect("encode");

        // 截断的长度前缀。
        assert!(matches!(decode(&wire[..2]), Err(ProtocolError::Io(_))));
        // 截断的正文。
        assert!(matches!(
            decode(&wire[..wire.len() - 1]),
            Err(ProtocolError::Io(_))
        ));
        // 正文不是 JSON。
        let mut bad = Vec::new();
        bad.extend_from_slice(&2u32.to_be_bytes());
        bad.extend_from_slice(b"{]");
        assert!(matches!(decode(&bad), Err(ProtocolError::Json(_))));
        // 缺少 `t` 时得到空 t（Go 的零值），由服务端回 `unknown request`。
        let mut missing = Vec::new();
        missing.extend_from_slice(&2u32.to_be_bytes());
        missing.extend_from_slice(b"{}");
        assert_eq!(decode(&missing).expect("empty object is a frame").t, "");
    }
}
