// SPDX-License-Identifier: MPL-2.0
//! 每个帧中携带的消息信封（协议 §3.1）。

use ciborium::Value;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};

use crate::{
    ErrorCode, ProtocolError,
    messages::{ErrorBody, types},
};

/// `{ t: type, id?: request id, re?: reply-to id, b?: body }`
///
/// 在这里构造的 body 会以它发送时的 CBOR 保存，因此发送一条消息
/// 不需要先构造 `ciborium::Value` 树、再遍历它写出去。
/// 这些字节就是至 0.1.6 为止每个版本发送同一消息所用的字节。
/// 从对端读到的信封，会按那些版本
/// 解码它的方式精确解码。
#[derive(Clone)]
pub struct Envelope {
    pub t: String,
    pub id: Option<u64>,
    pub re: Option<u64>,
    b: Option<Body>,
}

#[derive(Clone)]
enum Body {
    /// 在这里构造：发送出去的 CBOR。
    Encoded(Vec<u8>),
    /// 从对端读取。
    Decoded(Value),
}

/// serde 所见的信封，自第一个版本以来未变：来自对端的
/// 每个信封都经它读取，因此旧版与新版对端发送的内容
/// 仍按以前的方式被接受或拒绝。
#[derive(Serialize, Deserialize)]
#[serde(rename = "Envelope")]
struct Wire {
    t: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    re: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    b: Option<Value>,
}

impl From<Wire> for Envelope {
    fn from(wire: Wire) -> Self {
        Envelope {
            t: wire.t,
            id: wire.id,
            re: wire.re,
            b: wire.b.map(Body::Decoded),
        }
    }
}

impl Serialize for Envelope {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let b = self.body_value().map_err(serde::ser::Error::custom)?;
        Wire {
            t: self.t.clone(),
            id: self.id,
            re: self.re,
            b,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Envelope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Wire::deserialize(deserializer).map(Envelope::from)
    }
}

impl std::fmt::Debug for Envelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = f.debug_struct("Envelope");
        out.field("t", &self.t)
            .field("id", &self.id)
            .field("re", &self.re);
        match self.body_value() {
            Ok(b) => out.field("b", &b),
            Err(_) => out.field("b", &"unreadable"),
        };
        out.finish()
    }
}

/// 两个信封的头部与 body 相同时即相等，不论各自的 body
/// 如何保存。
impl PartialEq for Envelope {
    fn eq(&self, other: &Self) -> bool {
        (&self.t, self.id, self.re) == (&other.t, other.id, other.re)
            && matches!((self.body_value(), other.body_value()), (Ok(a), Ok(b)) if a == b)
    }
}

impl Envelope {
    /// 带类型 body 的消息。
    pub fn new<T: Serialize>(t: &str, body: &T) -> Result<Self, ProtocolError> {
        Ok(Envelope {
            t: t.to_owned(),
            id: None,
            re: None,
            b: Some(Body::Encoded(encode_body(body)?)),
        })
    }

    /// 不带 body 的消息。
    pub fn empty(t: &str) -> Self {
        Envelope {
            t: t.to_owned(),
            id: None,
            re: None,
            b: None,
        }
    }

    /// 一条 `error` 回复。
    pub fn error(code: ErrorCode, msg: impl Into<String>) -> Self {
        let body = ErrorBody {
            code,
            msg: Some(msg.into()),
        };
        Envelope::new(types::ERROR, &body).unwrap_or_else(|_| Envelope {
            t: types::ERROR.to_owned(),
            id: None,
            re: None,
            b: None,
        })
    }

    pub fn with_id(mut self, id: u64) -> Self {
        self.id = Some(id);
        self
    }

    pub fn reply_to(mut self, id: Option<u64>) -> Self {
        self.re = id;
        self
    }

    /// 是否有 body。对端发来的 `null` body 当作没有，
    /// 一直如此。
    pub fn has_body(&self) -> bool {
        self.b.is_some()
    }

    /// 以 [`ciborium::Value`] 形式给出 body，便于不带类型地查看。
    pub fn body_value(&self) -> Result<Option<Value>, ProtocolError> {
        match &self.b {
            None => Ok(None),
            Some(Body::Decoded(value)) => Ok(Some(value.clone())),
            Some(Body::Encoded(raw)) => self.parse(raw).map(Some),
        }
    }

    /// 解码 body。缺少 body 时解码为空 map，因此所有字段都可选的
    /// 消息无需 body 也能工作。
    /// 原地读取：较大的 body 不会先复制。
    pub fn body<T: DeserializeOwned>(&self) -> Result<T, ProtocolError> {
        let parsed;
        let value = match &self.b {
            Some(Body::Decoded(value)) => value,
            Some(Body::Encoded(raw)) => {
                parsed = self.parse(raw)?;
                &parsed
            }
            None => {
                parsed = Value::Map(Vec::new());
                &parsed
            }
        };
        value
            .deserialized()
            .map_err(|e| ProtocolError::BadMessage(format!("{}: {e}", self.t)))
    }

    /// 在这里构造的 body，按对端读取它的方式读回。
    fn parse(&self, raw: &[u8]) -> Result<Value, ProtocolError> {
        ciborium::from_reader(raw)
            .map_err(|e| ProtocolError::BadMessage(format!("{}: {e}", self.t)))
    }

    /// 向 map body 中添加 `key: value`，如同以前向它的 `Value::Map`
    /// 推送那样。不是 map 的 body 保持不变。
    pub(crate) fn push_map_entry(&mut self, key: &str, value: u32) {
        match &mut self.b {
            Some(Body::Encoded(raw)) => push_encoded_map_entry(raw, key, value),
            Some(Body::Decoded(Value::Map(fields))) => {
                fields.push((Value::Text(key.into()), Value::Integer(value.into())));
            }
            _ => {}
        }
    }

    /// 检查消息类型，把对端的 `error` 转成
    /// [`ProtocolError::Remote`]。
    pub fn expect(&self, expected: &'static str) -> Result<(), ProtocolError> {
        if self.t == expected {
            return Ok(());
        }
        if self.t == types::ERROR {
            let err: ErrorBody = self.body()?;
            return Err(ProtocolError::Remote {
                code: err.code,
                msg: err.msg.unwrap_or_default(),
            });
        }
        Err(ProtocolError::UnexpectedType {
            expected,
            got: self.t.clone(),
        })
    }

    /// 同 [`expect`](Self::expect)，然后解码 body。
    pub fn expect_body<T: DeserializeOwned>(
        &self,
        expected: &'static str,
    ) -> Result<T, ProtocolError> {
        self.expect(expected)?;
        self.body()
    }

    /// 把信封的 CBOR 追加到 `out`：serde 为 `Wire` 写出的内容，
    /// 即一个只含存在字段的 map，按此顺序。
    pub fn write_cbor(&self, out: &mut Vec<u8>) {
        let fields = 1
            + u64::from(self.id.is_some())
            + u64::from(self.re.is_some())
            + u64::from(self.b.is_some());
        put_head(out, MAP, fields);
        put_text(out, "t");
        put_text(out, &self.t);
        if let Some(id) = self.id {
            put_text(out, "id");
            put_head(out, UNSIGNED, id);
        }
        if let Some(re) = self.re {
            put_text(out, "re");
            put_head(out, UNSIGNED, re);
        }
        match &self.b {
            Some(Body::Encoded(raw)) => {
                put_text(out, "b");
                out.extend_from_slice(raw);
            }
            Some(Body::Decoded(value)) => {
                put_text(out, "b");
                // 向 `Vec` 写 `Value` 不会失败。
                let _ = ciborium::into_writer(value, &mut *out);
            }
            None => {}
        }
    }

    pub fn to_cbor(&self) -> Vec<u8> {
        let body = match &self.b {
            Some(Body::Encoded(raw)) => raw.len(),
            _ => 0,
        };
        let mut out = Vec::with_capacity(32 + self.t.len() + body);
        self.write_cbor(&mut out);
        out
    }

    pub fn from_cbor(bytes: &[u8]) -> Result<Self, ProtocolError> {
        ciborium::from_reader::<Wire, _>(bytes)
            .map(Envelope::from)
            .map_err(|e| ProtocolError::BadMessage(e.to_string()))
    }
}

const UNSIGNED: u8 = 0;
const TEXT: u8 = 3;
const MAP: u8 = 5;

/// CBOR 头使用最短参数，正如 ciborium 所写。
fn put_head(out: &mut Vec<u8>, major: u8, arg: u64) {
    let major = major << 5;
    if arg < 24 {
        out.push(major | arg as u8);
    } else if let Ok(arg) = u8::try_from(arg) {
        out.extend_from_slice(&[major | 24, arg]);
    } else if let Ok(arg) = u16::try_from(arg) {
        out.push(major | 25);
        out.extend_from_slice(&arg.to_be_bytes());
    } else if let Ok(arg) = u32::try_from(arg) {
        out.push(major | 26);
        out.extend_from_slice(&arg.to_be_bytes());
    } else {
        out.push(major | 27);
        out.extend_from_slice(&arg.to_be_bytes());
    }
}

fn put_text(out: &mut Vec<u8>, text: &str) {
    put_head(out, TEXT, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

/// 旧版本为 `body` 发送的 body。ciborium 直接从类型写它，
/// 除非该类型有 serde 无法预先确定长度的序列或 map：
/// ciborium 会用不定长写它，而旧版本经由 `Value` 时
/// 总是写定长。这样的 body（我们今天没有）仍会走
/// `Value`，因此字节保持不变。
fn encode_body<T: Serialize>(body: &T) -> Result<Vec<u8>, ProtocolError> {
    let mut raw = Vec::new();
    if ciborium::into_writer(body, &mut raw).is_ok() && has_definite_lengths(&raw) {
        return Ok(raw);
    }
    let value = Value::serialized(body).map_err(|e| ProtocolError::BadMessage(e.to_string()))?;
    raw.clear();
    // 向 `Vec` 写 `Value` 不会失败。
    let _ = ciborium::into_writer(&value, &mut raw);
    Ok(raw)
}

/// `raw`（这里由 ciborium 写的 CBOR）是否恰为一个条目，
/// 且其中不含不定长字符串、数组或 map。任何意外都算
/// 否，这只意味着走 `Value` 路径。
fn has_definite_lengths(raw: &[u8]) -> bool {
    let mut pos = 0usize;
    // 仍需读取的条目：body，然后是各容器的内容。
    let mut items = 1usize;
    while items > 0 {
        items -= 1;
        let Some(&first) = raw.get(pos) else {
            return false;
        };
        pos += 1;
        let info = first & 0x1f;
        let arg = match info {
            0..=23 => u64::from(info),
            24..=27 => {
                let width = 1usize << (info - 24);
                let Some(bytes) = raw.get(pos..pos + width) else {
                    return false;
                };
                pos += width;
                bytes.iter().fold(0u64, |acc, &b| (acc << 8) | u64::from(b))
            }
            // 不定长、break 与保留值。
            _ => return false,
        };
        let more = match first >> 5 {
            // 字符串：跳过其字节。
            2 | 3 => {
                match usize::try_from(arg)
                    .ok()
                    .and_then(|len| pos.checked_add(len))
                {
                    Some(end) if end <= raw.len() => pos = end,
                    _ => return false,
                }
                0
            }
            4 => match usize::try_from(arg) {
                Ok(n) => n,
                Err(_) => return false,
            },
            5 => match usize::try_from(arg).ok().and_then(|n| n.checked_mul(2)) {
                Some(n) => n,
                None => return false,
            },
            // 一个标签，然后是它标记的条目。
            6 => 1,
            // 整数、简单值与浮点数：头就是全部。
            _ => 0,
        };
        items = match items.checked_add(more) {
            // 每个条目至少占一个字节。
            Some(n) if n <= raw.len() - pos => n,
            _ => return false,
        };
    }
    pos == raw.len()
}

/// 向 `raw` 中的 CBOR map 添加 `key: value`，按 ciborium 的方式
/// 写入 map 的新长度。
fn push_encoded_map_entry(raw: &mut Vec<u8>, key: &str, value: u32) {
    let Some((count, head_len)) = definite_map_head(raw) else {
        // 在这里构造的 body 总是定长；其它情况走
        // 慢路径，结果相同。
        if let Ok(Value::Map(mut fields)) = ciborium::from_reader::<Value, _>(raw.as_slice()) {
            fields.push((Value::Text(key.into()), Value::Integer(value.into())));
            raw.clear();
            let _ = ciborium::into_writer(&Value::Map(fields), &mut *raw);
        }
        return;
    };
    let mut head = Vec::with_capacity(9);
    put_head(&mut head, MAP, count + 1);
    if head.len() == head_len {
        raw[..head_len].copy_from_slice(&head);
    } else {
        let entries = raw.split_off(head_len);
        raw.clear();
        raw.extend_from_slice(&head);
        raw.extend_from_slice(&entries);
    }
    put_text(raw, key);
    put_head(raw, UNSIGNED, u64::from(value));
}

/// 定长 CBOR map 的条目数和头部长度。
fn definite_map_head(raw: &[u8]) -> Option<(u64, usize)> {
    let (&first, rest) = raw.split_first()?;
    if first >> 5 != MAP {
        return None;
    }
    let info = first & 0x1f;
    let width = match info {
        0..=23 => return Some((u64::from(info), 1)),
        24..=27 => 1usize << (info - 24),
        _ => return None,
    };
    let bytes = rest.get(..width)?;
    let count = bytes.iter().fold(0u64, |acc, &b| (acc << 8) | u64::from(b));
    // map 的条目数不可能多于字节数。
    (count < raw.len() as u64).then_some((count, 1 + width))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::{Ping, types};

    #[test]
    fn round_trips_through_cbor() {
        let env = Envelope::new(types::PING, &Ping { ts: 42 })
            .unwrap()
            .with_id(7);
        let decoded = Envelope::from_cbor(&env.to_cbor()).unwrap();
        assert_eq!(decoded, env);
        assert_eq!(decoded.expect_body::<Ping>(types::PING).unwrap().ts, 42);
        assert_eq!(decoded.to_cbor(), env.to_cbor());
    }

    #[test]
    fn ignores_unknown_fields() {
        // 未来的对端新增一个信封键和一个 body 字段。
        let raw = Value::Map(vec![
            (Value::Text("t".into()), Value::Text("ping".into())),
            (Value::Text("future".into()), Value::Bool(true)),
            (
                Value::Text("b".into()),
                Value::Map(vec![
                    (Value::Text("ts".into()), Value::Integer(5.into())),
                    (Value::Text("extra".into()), Value::Text("ignored".into())),
                ]),
            ),
        ]);
        let mut bytes = Vec::new();
        ciborium::into_writer(&raw, &mut bytes).unwrap();
        let env = Envelope::from_cbor(&bytes).unwrap();
        assert_eq!(env.body::<Ping>().unwrap().ts, 5);
    }

    #[test]
    fn remote_errors_surface_through_expect() {
        let env = Envelope::error(ErrorCode::Denied, "nope").reply_to(Some(1));
        match env.expect(types::OK) {
            Err(ProtocolError::Remote { code, msg }) => {
                assert_eq!(code, ErrorCode::Denied);
                assert_eq!(msg, "nope");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn garbage_is_a_bad_message() {
        assert!(matches!(
            Envelope::from_cbor(&[0xff, 0x00, 0x13]),
            Err(ProtocolError::BadMessage(_))
        ));
    }

    #[test]
    fn a_null_body_is_no_body() {
        let null = [0xa2, 0x61, b't', 0x62, b'o', b'k', 0x61, b'b', 0xf6];
        let env = Envelope::from_cbor(&null).unwrap();
        assert!(!env.has_body());
        assert_eq!(env.body_value().unwrap(), None);
        assert!(
            Envelope::new(types::OK, &Ping { ts: 1 })
                .unwrap()
                .has_body()
        );
        assert!(!Envelope::empty(types::OK).has_body());
    }

    #[test]
    fn bodies_serde_cant_size_still_get_lengths() {
        /// 未知长度的序列，像一个没有 size 的迭代器。
        struct List;
        impl Serialize for List {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                use serde::ser::SerializeSeq;
                let mut seq = serializer.serialize_seq(None)?;
                seq.serialize_element(&1u8)?;
                seq.serialize_element("two")?;
                seq.end()
            }
        }
        /// 未知长度的 map，像 `#[serde(flatten)]` 写的那样。
        struct Unsized;
        impl Serialize for Unsized {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(None)?;
                map.serialize_entry("list", &List)?;
                map.end()
            }
        }
        let mut direct = Vec::new();
        ciborium::into_writer(&Unsized, &mut direct).unwrap();
        assert_eq!(
            direct[0], 0xbf,
            "ciborium alone writes an indefinite length"
        );
        let mut old = Vec::new();
        ciborium::into_writer(&Value::serialized(&Unsized).unwrap(), &mut old).unwrap();
        assert_eq!(old[0], 0xa1);
        let env = Envelope::new("x", &Unsized).unwrap();
        let Some(Body::Encoded(raw)) = &env.b else {
            panic!("a body built here is kept encoded")
        };
        assert_eq!(raw, &old);
    }

    #[test]
    fn indefinite_lengths_are_spotted() {
        let mut direct = Vec::new();
        ciborium::into_writer(&Ping { ts: 300 }, &mut direct).unwrap();
        assert!(has_definite_lengths(&direct));
        for indefinite in [
            &[0x9f, 0x01, 0xff][..],
            &[0xbf, 0x61, b'a', 0x01, 0xff],
            &[0x7f, 0x61, b'a', 0xff],
            &[0x5f, 0x41, 0x00, 0xff],
            &[0x81, 0x9f, 0xff],
            &[0xa1, 0x61, b'a', 0x9f, 0xff],
        ] {
            assert!(!has_definite_lengths(indefinite), "{indefinite:02x?}");
        }
        // 不是恰好一个条目，或被截短。
        for odd in [
            &[][..],
            &[0x01, 0x02],
            &[0x82, 0x01],
            &[0x62, b'a'],
            &[0x19, 0x01],
            &[0x1c],
        ] {
            assert!(!has_definite_lengths(odd), "{odd:02x?}");
        }
        for fine in [
            &[0x80][..],
            &[0xa0],
            &[0xf6],
            &[0xf9, 0x3c, 0x00],
            &[0xc2, 0x41, 0x01],
            &[
                0x83, 0x01, 0xa1, 0x61, b'k', 0x40, 0x1b, 0, 0, 0, 0, 0, 0, 0, 1,
            ],
        ] {
            assert!(has_definite_lengths(fine), "{fine:02x?}");
        }
    }

    #[test]
    fn map_entries_land_where_the_old_value_push_put_them() {
        // 每次头大小变化两侧的计数。
        for count in [0usize, 1, 22, 23, 24, 255, 256] {
            let fields: Vec<(String, u32)> =
                (0..count).map(|i| (format!("k{i}"), i as u32)).collect();
            let map: std::collections::BTreeMap<String, u32> = fields.iter().cloned().collect();
            for value in [0u32, 23, 24, 70_000, u32::MAX] {
                let mut env = Envelope::new("x", &map).unwrap();
                env.push_map_entry("session", value);
                let mut old = Value::serialized(&map).unwrap();
                if let Value::Map(entries) = &mut old {
                    entries.push((Value::Text("session".into()), Value::Integer(value.into())));
                }
                let mut old_bytes = Vec::new();
                ciborium::into_writer(&old, &mut old_bytes).unwrap();
                let mut new_bytes = Vec::new();
                ciborium::into_writer(&env.body_value().unwrap().unwrap(), &mut new_bytes).unwrap();
                assert_eq!(new_bytes, old_bytes, "{count} entries, value {value}");
                assert_eq!(
                    env.body_value().unwrap(),
                    Some(old.clone()),
                    "{count} entries, value {value}"
                );
            }
        }
        // 不是 map 的 body 保持不变。
        let mut not_a_map = Envelope::new("x", &5u8).unwrap();
        not_a_map.push_map_entry("session", 1);
        assert_eq!(
            not_a_map.body_value().unwrap(),
            Some(Value::Integer(5.into()))
        );
        // 解码后的 body 得到同一个条目。
        let mut decoded =
            Envelope::from_cbor(&Envelope::new("x", &Ping { ts: 1 }).unwrap().to_cbor()).unwrap();
        decoded.push_map_entry("session", 2);
        let mut built = Envelope::new("x", &Ping { ts: 1 }).unwrap();
        built.push_map_entry("session", 2);
        assert_eq!(decoded.to_cbor(), built.to_cbor());
    }

    #[test]
    fn debug_shows_the_body() {
        let built = Envelope::new(types::PING, &Ping { ts: 9 }).unwrap();
        let read = Envelope::from_cbor(&built.to_cbor()).unwrap();
        assert_eq!(format!("{built:?}"), format!("{read:?}"));
        assert!(format!("{built:?}").contains("Integer(9)"), "{built:?}");
    }

    #[test]
    fn fuzz_frame_decode_arbitrary_bytes_10k() {
        let mut seed = 0x243F_6A88_85A3_08D3u64;
        let mut next_u64 = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let mut buf = Vec::with_capacity(256);
        for _ in 0..10_000usize {
            let len = (next_u64() as usize) % 192;
            buf.clear();
            for _ in 0..len {
                buf.push((next_u64() & 0xFF) as u8);
            }
            if let Ok(Some((payload, _))) = crate::frame::decode_frame(&buf)
                && let Ok(env) = Envelope::from_cbor(payload)
            {
                let cbor = env.to_cbor();
                let round_tripped = Envelope::from_cbor(&cbor).unwrap();
                assert_eq!(round_tripped.t, env.t);
            }
            if let Ok(env) = Envelope::from_cbor(&buf) {
                let _ = env.expect(types::OK);
                let _ = env.expect_body::<Ping>(types::PING);
            }
        }
    }
}
