// SPDX-License-Identifier: MPL-2.0
//! 线格式兼容性检查：信封、分帧与视频包读写出的字节，
//! 与旧版本发出的完全一致。
//!
//! [`legacy`] 是信封至 0.1.6 为止每个版本所编码与解码形式的冻结副本
//! （body 以 `ciborium::Value` 树保存）。这里的检查让当前代码
//! 与那份副本并排运行：
//!
//! - 本 crate 的每种消息类型随机构造后，两边都编码成同样的
//!   字节，并且双方读取对方的输出得到相同的值；
//! - 对合法、截断、变异以及恶意输入，两个解码器接受
//!   相同的信封（内容一致），拒绝的也一致；
//! - 帧与视频包在大小上限处可往返，超出
//!   一个字节则被拒绝。
//!
//! 只要旧手机和 PC 还能连接，它（仅测试用）就会保留。

use std::{
    collections::BTreeSet,
    fmt::Write as _,
    path::Path,
    pin::Pin,
    task::{Context, Poll},
};

use ciborium::Value;
use serde::{
    Serialize,
    de::{self, DeserializeOwned, DeserializeSeed, Visitor},
};
use tokio::io::{AsyncRead, ReadBuf};

use crate::{
    Envelope, ErrorCode, MAX_FRAME_LEN, MAX_VIDEO_PACKET, PacketKind, ProtocolError, decode_frame,
    encode_frame,
    messages::{
        ButtonAction, ClipSet, ErrorBody, FilesOffer, Hello, KeyMod, MirrorInput, MouseButton,
        Notification, PadState, PeerIdentity, PhoneToggleSet, PhoneToggleValue, Ping, RemoteInput,
        SlideAction, TouchAction, TouchGesture, mirror, mirror_input_envelope, toggle_ids, types,
    },
    read_frame, read_frame_buf, read_video_packet, video_packet_header, write_frame,
};

/// 信封恰为 0.1.6 及之前版本的编码与解码形式。已冻结：
/// 绝不要为了匹配新代码而修改它；它代表旧对端的行为。
mod legacy {
    use ciborium::Value;
    use serde::{Deserialize, Serialize, de::DeserializeOwned};

    use crate::{
        ProtocolError,
        messages::{ErrorBody, types},
    };

    /// `{ t: type, id?: request id, re?: reply-to id, b?: body }`
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub(super) struct Envelope {
        pub(super) t: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub(super) id: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub(super) re: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub(super) b: Option<Value>,
    }

    impl Envelope {
        pub(super) fn new<T: Serialize>(t: &str, body: &T) -> Result<Self, ProtocolError> {
            let b =
                Value::serialized(body).map_err(|e| ProtocolError::BadMessage(e.to_string()))?;
            Ok(Envelope {
                t: t.to_owned(),
                id: None,
                re: None,
                b: Some(b),
            })
        }

        pub(super) fn with_ids(mut self, id: Option<u64>, re: Option<u64>) -> Self {
            self.id = id;
            self.re = re;
            self
        }

        pub(super) fn body<T: DeserializeOwned>(&self) -> Result<T, ProtocolError> {
            let decoded = match &self.b {
                Some(value) => value.deserialized(),
                None => Value::Map(Vec::new()).deserialized(),
            };
            decoded.map_err(|e| ProtocolError::BadMessage(format!("{}: {e}", self.t)))
        }

        pub(super) fn expect(&self, expected: &'static str) -> Result<(), ProtocolError> {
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

        pub(super) fn to_cbor(&self) -> Vec<u8> {
            let mut out = Vec::new();
            let _ = ciborium::into_writer(self, &mut out);
            out
        }

        pub(super) fn from_cbor(bytes: &[u8]) -> Result<Self, ProtocolError> {
            ciborium::from_reader(bytes).map_err(|e| ProtocolError::BadMessage(e.to_string()))
        }
    }
}

// ---- 带种子的生成器 ----

/// xorshift64*：每次运行的输入相同，因此失败会指向一个可复现的
/// 用例。
#[derive(Debug, Clone)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }

    fn byte(&mut self) -> u8 {
        self.next_u64() as u8
    }

    /// 多数是 CBOR 长度边界处的值，有时是直到 `max` 的任意值。
    fn unsigned(&mut self, max: u64) -> u64 {
        const EDGES: [u64; 11] = [
            0,
            1,
            23,
            24,
            255,
            256,
            65_535,
            65_536,
            4_294_967_295,
            4_294_967_296,
            u64::MAX,
        ];
        if self.one_in(3) {
            let v = self.next_u64();
            if max == u64::MAX { v } else { v % (max + 1) }
        } else {
            self.pick(&EDGES).min(max)
        }
    }

    fn signed(&mut self, min: i64, max: i64) -> i64 {
        const EDGES: [i64; 13] = [
            0,
            1,
            -1,
            23,
            24,
            -24,
            -25,
            255,
            256,
            -256,
            -257,
            i64::MIN,
            i64::MAX,
        ];
        if self.one_in(3) {
            let span = (i128::from(max) - i128::from(min) + 1) as u128;
            (i128::from(min) + (u128::from(self.next_u64()) % span) as i128) as i64
        } else {
            self.pick(&EDGES).clamp(min, max)
        }
    }

    /// 仅限有限浮点数：NaN 永不等于自身，会掩盖真正的差异。
    fn f32(&mut self) -> f32 {
        const EDGES: [f32; 10] = [
            0.0,
            -0.0,
            0.5,
            1.0,
            -1.5,
            0.1,
            65_504.0,
            1.0e-7,
            3.4e38,
            f32::MIN_POSITIVE,
        ];
        if self.one_in(3) {
            let v = f32::from_bits(self.next_u64() as u32);
            if v.is_finite() { v } else { 0.25 }
        } else {
            self.pick(&EDGES)
        }
    }

    fn f64(&mut self) -> f64 {
        const EDGES: [f64; 10] = [
            0.0,
            -0.0,
            0.5,
            0.1,
            -2.5,
            65_504.0,
            3.4e38,
            1.0e300,
            1.0e-7,
            f64::MIN_POSITIVE,
        ];
        if self.one_in(3) {
            let v = f64::from_bits(self.next_u64());
            if v.is_finite() { v } else { 0.25 }
        } else {
            self.pick(&EDGES)
        }
    }

    fn text(&mut self) -> String {
        match self.below(8) {
            0 => String::new(),
            1 => "a".repeat(23),
            2 => "b".repeat(24),
            3 => "c".repeat(256),
            4 => "é中😀 mixed".to_owned(),
            _ => {
                let len = self.below(12);
                (0..len)
                    .map(|_| char::from(b'a' + self.below(26) as u8))
                    .collect()
            }
        }
    }

    /// 所有字节串中有一半是 32 字节长：设备 ID 和 nonce 需要。
    fn bytes(&mut self) -> Vec<u8> {
        let len = if self.one_in(2) {
            32
        } else {
            self.pick(&[0usize, 1, 3, 6, 23, 24, 255, 256])
        };
        (0..len).map(|_| self.byte()).collect()
    }
}

// ---- 任意消息类型的随机值 ----

type GenError = de::value::Error;

/// 通过用随机数据回答 serde 的提问，构造一个 `Deserialize` 类型的随机值。
/// 类型声明的每个结构体字段、枚举变体和 option 分支都会被访问，
/// 因此新增字段或变体无需任何人
/// 编写样本就被覆盖。在线上自描述的类型
/// （内部标记和未标记枚举）会调用 `deserialize_any`，它无法
/// 盲答：这些类型在下面有手写样本。
#[derive(Debug)]
struct Arb<'r> {
    rng: &'r mut Rng,
    /// 留给序列和 map 的剩余元素数，好让样本保持小巧。
    budget: usize,
}

impl Arb<'_> {
    fn take(&mut self, wanted: usize) -> usize {
        let n = wanted.min(self.budget);
        self.budget -= n;
        n
    }
}

fn arbitrary<T: DeserializeOwned>(rng: &mut Rng) -> Result<T, GenError> {
    T::deserialize(&mut Arb { rng, budget: 24 })
}

fn arb<T: DeserializeOwned>(rng: &mut Rng) -> Result<T, String> {
    arbitrary(rng).map_err(|e| e.to_string())
}

impl<'de> de::Deserializer<'de> for &mut Arb<'_> {
    type Error = GenError;

    fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, GenError> {
        Err(de::Error::custom(
            "a self-describing type: give it hand-written samples in wire_compat.rs",
        ))
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_bool(self.rng.one_in(2))
    }

    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_i8(self.rng.signed(i8::MIN.into(), i8::MAX.into()) as i8)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_i16(self.rng.signed(i16::MIN.into(), i16::MAX.into()) as i16)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_i32(self.rng.signed(i32::MIN.into(), i32::MAX.into()) as i32)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_i64(self.rng.signed(i64::MIN, i64::MAX))
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_u8(self.rng.unsigned(u8::MAX.into()) as u8)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_u16(self.rng.unsigned(u16::MAX.into()) as u16)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_u32(self.rng.unsigned(u32::MAX.into()) as u32)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_u64(self.rng.unsigned(u64::MAX))
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_f32(self.rng.f32())
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_f64(self.rng.f64())
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_char(self.rng.pick(&['a', 'é', '中', '😀']))
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_string(self.rng.text())
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_string(self.rng.text())
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_byte_buf(self.rng.bytes())
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_byte_buf(self.rng.bytes())
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        if self.rng.one_in(2) {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, GenError> {
        visitor.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, GenError> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        let wanted = self.rng.below(4);
        let left = self.take(wanted);
        visitor.visit_seq(Elements { arb: self, left })
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, GenError> {
        visitor.visit_seq(Elements {
            arb: self,
            left: len,
        })
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, GenError> {
        visitor.visit_seq(Elements {
            arb: self,
            left: len,
        })
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        let wanted = self.rng.below(3);
        let left = self.take(wanted);
        visitor.visit_map(Entries { arb: self, left })
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, GenError> {
        visitor.visit_map(Fields {
            arb: self,
            fields,
            next: 0,
        })
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, GenError> {
        let name = self.rng.pick(variants);
        visitor.visit_enum(Choice { arb: self, name })
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, GenError> {
        Err(de::Error::custom(
            "field and variant names come from the type, not the generator",
        ))
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_unit()
    }

    fn is_human_readable(&self) -> bool {
        false
    }
}

struct Elements<'a, 'r> {
    arb: &'a mut Arb<'r>,
    left: usize,
}

impl<'de> de::SeqAccess<'de> for Elements<'_, '_> {
    type Error = GenError;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, GenError> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        seed.deserialize(&mut *self.arb).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

struct Entries<'a, 'r> {
    arb: &'a mut Arb<'r>,
    left: usize,
}

impl<'de> de::MapAccess<'de> for Entries<'_, '_> {
    type Error = GenError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, GenError> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        seed.deserialize(&mut *self.arb).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, GenError> {
        seed.deserialize(&mut *self.arb)
    }
}

/// 结构体声明的每个字段，各配一个随机值。
struct Fields<'a, 'r> {
    arb: &'a mut Arb<'r>,
    fields: &'static [&'static str],
    next: usize,
}

impl<'de> de::MapAccess<'de> for Fields<'_, '_> {
    type Error = GenError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, GenError> {
        let Some(&name) = self.fields.get(self.next) else {
            return Ok(None);
        };
        self.next += 1;
        seed.deserialize(de::value::StrDeserializer::<GenError>::new(name))
            .map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, GenError> {
        seed.deserialize(&mut *self.arb)
    }
}

struct Choice<'a, 'r> {
    arb: &'a mut Arb<'r>,
    name: &'static str,
}

impl<'de, 'a, 'r> de::EnumAccess<'de> for Choice<'a, 'r> {
    type Error = GenError;
    type Variant = Choice<'a, 'r>;

    fn variant_seed<S: DeserializeSeed<'de>>(
        self,
        seed: S,
    ) -> Result<(S::Value, Self::Variant), GenError> {
        let value = seed.deserialize(de::value::StrDeserializer::<GenError>::new(self.name))?;
        Ok((value, self))
    }
}

impl<'de> de::VariantAccess<'de> for Choice<'_, '_> {
    type Error = GenError;

    fn unit_variant(self) -> Result<(), GenError> {
        Ok(())
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<S::Value, GenError> {
        seed.deserialize(self.arb)
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, GenError> {
        visitor.visit_seq(Elements {
            arb: self.arb,
            left: len,
        })
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, GenError> {
        visitor.visit_map(Fields {
            arb: self.arb,
            fields,
            next: 0,
        })
    }
}

const SAMPLES_PER_TYPE: usize = 12;

fn generated<T: DeserializeOwned>(rng: &mut Rng) -> Result<Vec<T>, String> {
    let mut samples = Vec::with_capacity(SAMPLES_PER_TYPE);
    let mut last_error = String::new();
    for _ in 0..SAMPLES_PER_TYPE * 40 {
        match arbitrary::<T>(rng) {
            Ok(sample) => {
                samples.push(sample);
                if samples.len() == SAMPLES_PER_TYPE {
                    break;
                }
            }
            Err(e) => last_error = e.to_string(),
        }
    }
    if samples.is_empty() {
        Err(format!("no sample could be built: {last_error}"))
    } else {
        Ok(samples)
    }
}

// ---- 自描述类型的手写样本 ----
//
// 每个都以穷尽式 match 结尾，因此新增变体若没有
// 对应样本就无法编译。

fn mirror_inputs(rng: &mut Rng) -> Result<Vec<MirrorInput>, String> {
    let mut out = Vec::new();
    for _ in 0..3 {
        // `pointer` 0 不写入线路（#739）；其它手指会写入。
        out.push(MirrorInput::Touch {
            action: arb::<TouchAction>(rng)?,
            x: rng.f32(),
            y: rng.f32(),
            pointer: 0,
        });
        out.push(MirrorInput::Touch {
            action: arb::<TouchAction>(rng)?,
            x: rng.f32(),
            y: rng.f32(),
            pointer: rng.unsigned(u8::MAX.into()) as u8,
        });
        out.push(MirrorInput::Scroll {
            x: rng.f32(),
            y: rng.f32(),
            dx: rng.f32(),
            dy: rng.f32(),
        });
        out.push(MirrorInput::Key { key: rng.text() });
        out.push(MirrorInput::Text { text: rng.text() });
        out.push(MirrorInput::Gamepad {
            buttons: rng.unsigned(u16::MAX.into()) as u16,
            lx: rng.signed(i16::MIN.into(), i16::MAX.into()) as i16,
            ly: rng.signed(i16::MIN.into(), i16::MAX.into()) as i16,
            rx: rng.signed(i16::MIN.into(), i16::MAX.into()) as i16,
            ry: rng.signed(i16::MIN.into(), i16::MAX.into()) as i16,
            lt: rng.unsigned(u8::MAX.into()) as u8,
            rt: rng.unsigned(u8::MAX.into()) as u8,
        });
    }
    let mut seen = [false; 5];
    for input in &out {
        seen[match input {
            MirrorInput::Touch { .. } => 0,
            MirrorInput::Scroll { .. } => 1,
            MirrorInput::Key { .. } => 2,
            MirrorInput::Text { .. } => 3,
            MirrorInput::Gamepad { .. } => 4,
        }] = true;
    }
    if seen.contains(&false) {
        return Err("a MirrorInput variant has no sample".into());
    }
    Ok(out)
}

fn remote_inputs(rng: &mut Rng) -> Result<Vec<RemoteInput>, String> {
    let mut out = Vec::new();
    for _ in 0..3 {
        out.push(RemoteInput::Move {
            dx: rng.f32(),
            dy: rng.f32(),
        });
        out.push(RemoteInput::Button {
            button: arb::<MouseButton>(rng)?,
            action: arb::<ButtonAction>(rng)?,
        });
        out.push(RemoteInput::Scroll {
            dx: rng.f32(),
            dy: rng.f32(),
        });
        out.push(RemoteInput::Text { text: rng.text() });
        let mods = (0..rng.below(3))
            .map(|_| arb::<KeyMod>(rng))
            .collect::<Result<Vec<_>, _>>()?;
        out.push(RemoteInput::Key {
            key: rng.text(),
            mods,
        });
        out.push(RemoteInput::Slide {
            action: arb::<SlideAction>(rng)?,
        });
        out.push(RemoteInput::Laser {
            on: rng.one_in(2),
            x: rng.f32(),
            y: rng.f32(),
        });
        out.push(RemoteInput::Pad {
            pad: arb::<PadState>(rng)?,
        });
        out.push(RemoteInput::PadOff);
        out.push(RemoteInput::Gesture {
            gesture: arb::<TouchGesture>(rng)?,
        });
    }
    let mut seen = [false; 10];
    for input in &out {
        seen[match input {
            RemoteInput::Move { .. } => 0,
            RemoteInput::Button { .. } => 1,
            RemoteInput::Scroll { .. } => 2,
            RemoteInput::Text { .. } => 3,
            RemoteInput::Key { .. } => 4,
            RemoteInput::Slide { .. } => 5,
            RemoteInput::Laser { .. } => 6,
            RemoteInput::Pad { .. } => 7,
            RemoteInput::PadOff => 8,
            RemoteInput::Gesture { .. } => 9,
        }] = true;
    }
    if seen.contains(&false) {
        return Err("a RemoteInput variant has no sample".into());
    }
    Ok(out)
}

fn toggle_values(rng: &mut Rng) -> Result<Vec<PhoneToggleValue>, String> {
    let mut out = vec![PhoneToggleValue::Bool(false), PhoneToggleValue::Bool(true)];
    for level in [0u8, 1, 23, 24, 100, 255] {
        out.push(PhoneToggleValue::Level(level));
    }
    for _ in 0..4 {
        out.push(PhoneToggleValue::Mode(rng.text()));
    }
    let mut seen = [false; 3];
    for value in &out {
        seen[match value {
            PhoneToggleValue::Bool(_) => 0,
            PhoneToggleValue::Level(_) => 1,
            PhoneToggleValue::Mode(_) => 2,
        }] = true;
    }
    if seen.contains(&false) {
        return Err("a PhoneToggleValue variant has no sample".into());
    }
    Ok(out)
}

/// 带与不带 `quiet` 的调用（#1058）：此前版本的手机都不发送
/// 它，较新的发送 `true` 或 `false`，两种 PC 都能读取。
fn call_states(rng: &mut Rng) -> Result<Vec<crate::messages::CallState>, String> {
    let mut out = generated::<crate::messages::CallState>(rng)?;
    for (i, call) in out.iter_mut().enumerate() {
        call.quiet = [None, Some(false), Some(true)][i % 3];
    }
    Ok(out)
}

fn toggle_sets(rng: &mut Rng) -> Result<Vec<PhoneToggleSet>, String> {
    let values = toggle_values(rng)?;
    Ok(values
        .into_iter()
        .map(|value| {
            let id = if rng.one_in(4) {
                rng.text()
            } else {
                rng.pick(toggle_ids::ALL).to_owned()
            };
            PhoneToggleSet { id, value }
        })
        .collect())
}

// ---- 所有消息类型 ----

/// 构造某个类型的样本、检查它们，并返回旧对端所编码的
/// body。
type Check = fn(&mut Rng, &mut Vec<String>) -> Vec<Vec<u8>>;
/// 通过两个解码器把 body 解码为某类型并比较。
type Typed = fn(&legacy::Envelope, &Envelope) -> Result<(), String>;

macro_rules! message_types {
    ($($ty:ident $(=> $samples:path)?),* $(,)?) => {
        vec![$(
            (
                stringify!($ty),
                (|rng: &mut Rng, failures: &mut Vec<String>| {
                    let samples: Result<Vec<$ty>, String> = message_types!(@samples rng $ty $(, $samples)?);
                    match samples {
                        Ok(samples) => check_type(stringify!($ty), &samples, failures),
                        Err(e) => {
                            failures.push(format!("{}: {e}", stringify!($ty)));
                            Vec::new()
                        }
                    }
                }) as Check,
                typed_agree::<$ty> as Typed,
            ),
        )*]
    };
    (@samples $rng:ident $ty:ident) => { generated::<$ty>($rng) };
    (@samples $rng:ident $ty:ident, $samples:path) => { $samples($rng) };
}

/// 本 crate 中所有上线传输的类型。
/// `every_wire_type_in_the_crate_is_listed` 测试会把该列表与
/// 源码比对，因此新类型不会被漏掉。
fn registry() -> Vec<(&'static str, Check, Typed)> {
    use crate::{DeviceId, messages::*};

    message_types![
        DeviceId, ErrorCode,
        DeviceKind, PowerLevel, ScreenRect, ScreenCorners, ScreenShape, DeviceInfo, Hello, HelloUpdate, Ping,
        Battery, Ring, RingStopped, PermAsk, ErrorBody, StreamHeader, Empty, PairRequest, PairAccept, PairCommit,
        PairNonce, PairReveal, LiveSegment, LivePoint, NotificationLive, NotificationChatMessage,
        NotificationConversation, NotificationAction, Notification, NotifySnapshot, ChatMessage, ChatEdit,
        ChatDelete, NotifyHide, NotifyHold, NotifyKey, NotifyAction, MediaPlayer, MediaState, MediaCommand,
        WatchFile, MediaFileRead, MediaFileMeta, MediaWatch, PcPower, PcWakeInfo, WakeRelay, AudioPcmFrame,
        MirrorStart, MirrorPower, MirrorRotate, MirrorSound, MirrorVolume, MirrorSession, MirrorStop,
        MirrorNotice, MirrorDisplay, MirrorDisplays, MirrorWindow, MirrorWindows, MirrorResize, PhoneApp,
        AppUninstall, AppManage, AppsQuery, PhoneApps,
        MirrorInput => mirror_inputs,
        TouchAction, PointerEdge, PointerEnter, PointerScreen, PointerMove, PointerAt, MirrorConfig,
        MirrorAudioConfig, ElevatedUsbStart, ElevatedUsbReady, WebcamStart, WebcamConfig, CameraCaptureMode,
        CameraCaptureRequest, CameraCaptureOk, CameraCaptureCancel, CameraCaptureResultMeta, SmsThread, SmsPart,
        SmsMessage, SmsThreadsGet, SmsThreads, SmsMessagesGet, SmsMessages, SmsAttachment, SmsSend, SmsPartGet,
        SmsPartData, SmsMarkRead, SmsMarkUnread, SmsDelete, SmsChanged, CallControls,
        CallState => call_states,
        CallAction, CallLogEntry, CallLogGet,
        CallLog, CallLogChanged, CallDial, CallAudioStart, CallSim, CallSims, ContactNumber, Contact,
        ContactsListGet, ContactsList, ContactsChanged, PhotoNew, PhotoAlbum, PhotoAlbumsGet, PhotoAlbumsList,
        PhotoListGet, PhotoItem, PhotoItems, PhotoThumbsGet, PhotoDelete, PhotosDeleted, PhotoThumb,
        PhotoThumbsList, PhotoGet, PhotoSending, PhotosChanged, UpdateHint, LinkOpen, TaskNotify,
        RecordingMarker, FileEntry, FilesOffer, FilesAccept, FilesControl, ClipSet, ClipImage, PeerIdentity,
        PadState, MouseButton, ButtonAction, KeyMod, SlideAction, TouchGesture,
        RemoteInput => remote_inputs,
        PhoneToggles,
        PhoneToggleValue => toggle_values,
        PhoneToggleSet => toggle_sets,
        DeckTile, DeckPage, DeckLayout, AudioOutputDevice, DeckState,
        DeckImageGet, DeckImage, DeckPress, PcAudioSet, PcRadioSet, StorageList, StorageEntry, StorageEntries,
        StorageRead, StorageReadMeta, StorageWriteOffer, StorageWriteAccept, StorageWriteDone, StorageMkdir,
        StorageRename, StorageDelete, StorageChanged, DiagAsk, DiagFacts, DiagDay, DiagCrash, DiagLogState,
        DiagPart, DiagLog, UnlockEnroll, UnlockWrapped, UnlockRequest, UnlockRelease, UnlockForget,
        LinuxUnlockEnroll, LinuxUnlockEnrolled, LinuxUnlockChallenge, LinuxUnlockSigned, LinuxUnlockForget,
        ProximityGates, ProximityState, ProximityWatch, PcBeaconState, LinkTestAsk, LinkTestDone,
    ]
}

/// 同一个 body 可搭配的头部：普通、作为请求、作为回复，以及
/// 位于 CBOR 长度边界的 id，以及很长或非 ASCII 的类型名。
const HEADERS: [(&str, Option<u64>, Option<u64>); 6] = [
    ("x", None, None),
    ("ping", Some(1), None),
    ("files.offer", None, Some(23)),
    ("mirror.input", Some(24), Some(255)),
    (
        "a.type.name.longer.than.23",
        Some(4_294_967_296),
        Some(65_536),
    ),
    ("é", Some(u64::MAX), Some(0)),
];

fn with_ids(env: Envelope, id: Option<u64>, re: Option<u64>) -> Envelope {
    let env = env.reply_to(re);
    match id {
        Some(id) => env.with_id(id),
        None => env,
    }
}

fn check_type<T: Serialize + DeserializeOwned>(
    name: &str,
    samples: &[T],
    failures: &mut Vec<String>,
) -> Vec<Vec<u8>> {
    let mut bodies = Vec::with_capacity(samples.len());
    for (i, sample) in samples.iter().enumerate() {
        let (t, id, re) = HEADERS[i % HEADERS.len()];
        let mut fail = |what: String| failures.push(format!("{name} sample {i} (t {t:?}): {what}"));
        let new = match Envelope::new(t, sample) {
            Ok(env) => with_ids(env, id, re),
            Err(e) => {
                fail(format!("the new encoder refused it: {e}"));
                continue;
            }
        };
        let old = match legacy::Envelope::new(t, sample) {
            Ok(env) => env.with_ids(id, re),
            Err(e) => {
                fail(format!("the old encoder refused it: {e}"));
                continue;
            }
        };
        let (new_bytes, old_bytes) = (new.to_cbor(), old.to_cbor());
        if new_bytes != old_bytes {
            fail(format!(
                "encoded differently\n  new {}\n  old {}",
                hex(&new_bytes),
                hex(&old_bytes)
            ));
            continue;
        }
        if let Err(e) = decoders_agree(&new_bytes, Some(typed_agree::<T>)) {
            fail(e);
        }
        if let Some(body) = &old.b {
            bodies.push(cbor(body));
        }
    }
    bodies
}

fn cbor<T: Serialize>(value: &T) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).expect("CBOR encodes into a Vec");
    out
}

fn typed_agree<T: Serialize + DeserializeOwned>(
    old: &legacy::Envelope,
    new: &Envelope,
) -> Result<(), String> {
    match (old.body::<T>(), new.body::<T>()) {
        (Err(_), Err(_)) => Ok(()),
        (Ok(o), Ok(n)) => {
            let (o, n) = (cbor(&o), cbor(&n));
            if o == n {
                Ok(())
            } else {
                Err(format!(
                    "{} body differs\n  old {}\n  new {}",
                    std::any::type_name::<T>(),
                    hex(&o),
                    hex(&n)
                ))
            }
        }
        (o, n) => Err(format!(
            "{} body: old decoder {}, new decoder {}",
            std::any::type_name::<T>(),
            if o.is_ok() {
                "accepted it"
            } else {
                "refused it"
            },
            if n.is_ok() {
                "accepted it"
            } else {
                "refused it"
            },
        )),
    }
}

fn expect_outcome(result: Result<(), ProtocolError>) -> String {
    match result {
        Ok(()) => "ok".into(),
        Err(ProtocolError::Remote { code, msg }) => format!("remote {code}: {msg}"),
        Err(ProtocolError::UnexpectedType { got, .. }) => format!("unexpected {got:?}"),
        Err(ProtocolError::BadMessage(_)) => "bad message".into(),
        Err(other) => other.to_string(),
    }
}

/// 两个解码器处理相同字节：得到相同的信封，或都拒绝。
fn decoders_agree(input: &[u8], typed: Option<Typed>) -> Result<(), String> {
    let (old, new) = match (
        legacy::Envelope::from_cbor(input),
        Envelope::from_cbor(input),
    ) {
        (Err(_), Err(_)) => return Ok(()),
        (Ok(old), Ok(new)) => (old, new),
        (Ok(_), Err(e)) => {
            return Err(format!(
                "the old decoder accepted it, the new one refused it: {e}"
            ));
        }
        (Err(e), Ok(_)) => {
            return Err(format!(
                "the old decoder refused it ({e}), the new one accepted it"
            ));
        }
    };
    if (old.t.as_str(), old.id, old.re) != (new.t.as_str(), new.id, new.re) {
        return Err(format!(
            "headers differ: old ({:?}, {:?}, {:?}), new ({:?}, {:?}, {:?})",
            old.t, old.id, old.re, new.t, new.id, new.re
        ));
    }
    // 再写出去，两者给出相同字节。这固定了 body：是否存在，
    // 以及其中的每个值。
    let (old_out, new_out) = (old.to_cbor(), new.to_cbor());
    if old_out != new_out {
        return Err(format!(
            "re-encoded differently\n  old {}\n  new {}",
            hex(&old_out),
            hex(&new_out)
        ));
    }
    let (old_expect, new_expect) = (
        expect_outcome(old.expect(types::OK)),
        expect_outcome(new.expect(types::OK)),
    );
    if old_expect != new_expect {
        return Err(format!(
            "expect(ok) differs: old {old_expect}, new {new_expect}"
        ));
    }
    typed_agree::<Value>(&old, &new)?;
    typed_agree::<Ping>(&old, &new)?;
    typed_agree::<ErrorBody>(&old, &new)?;
    typed_agree::<Hello>(&old, &new)?;
    typed_agree::<Notification>(&old, &new)?;
    typed_agree::<MirrorInput>(&old, &new)?;
    typed_agree::<RemoteInput>(&old, &new)?;
    typed_agree::<PhoneToggleSet>(&old, &new)?;
    typed_agree::<FilesOffer>(&old, &new)?;
    typed_agree::<ClipSet>(&old, &new)?;
    typed_agree::<PeerIdentity>(&old, &new)?;
    if let Some(typed) = typed {
        typed(&old, &new)?;
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    const SHOWN: usize = 96;
    let mut out = String::with_capacity(SHOWN * 2 + 16);
    for b in bytes.iter().take(SHOWN) {
        let _ = write!(out, "{b:02x}");
    }
    if bytes.len() > SHOWN {
        let _ = write!(out, "... ({} bytes)", bytes.len());
    }
    out
}

// ---- 恶意 CBOR ----

/// CBOR 头使用最短参数，正如我们发布的每个编码器所写。
fn head(out: &mut Vec<u8>, major: u8, arg: u64) {
    let m = major << 5;
    match arg {
        0..=23 => out.push(m | arg as u8),
        24..=0xff => out.extend_from_slice(&[m | 24, arg as u8]),
        0x100..=0xffff => {
            out.push(m | 25);
            out.extend_from_slice(&(arg as u16).to_be_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(m | 26);
            out.extend_from_slice(&(arg as u32).to_be_bytes());
        }
        _ => {
            out.push(m | 27);
            out.extend_from_slice(&arg.to_be_bytes());
        }
    }
}

/// 有时在参数上多花字节的头：合法 CBOR，
/// 但我们发布的任何代码都不会写。
fn any_head(rng: &mut Rng, out: &mut Vec<u8>, major: u8, arg: u64) {
    if !rng.one_in(5) {
        head(out, major, arg);
        return;
    }
    let m = major << 5;
    match rng.below(4) {
        0 if arg <= 0xff => out.extend_from_slice(&[m | 24, arg as u8]),
        1 if arg <= 0xffff => {
            out.push(m | 25);
            out.extend_from_slice(&(arg as u16).to_be_bytes());
        }
        2 if arg <= 0xffff_ffff => {
            out.push(m | 26);
            out.extend_from_slice(&(arg as u32).to_be_bytes());
        }
        _ => {
            out.push(m | 27);
            out.extend_from_slice(&arg.to_be_bytes());
        }
    }
}

fn text(out: &mut Vec<u8>, s: &str) {
    head(out, 3, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

fn edge_u64(rng: &mut Rng) -> u64 {
    if rng.one_in(3) {
        rng.next_u64() >> rng.below(64)
    } else {
        rng.pick(&[
            0,
            1,
            23,
            24,
            255,
            256,
            65_535,
            65_536,
            4_294_967_295,
            4_294_967_296,
            u64::MAX,
        ])
    }
}

const TEXTS: [&str; 10] = [
    "",
    "t",
    "id",
    "re",
    "b",
    "ts",
    "ping",
    "error",
    "é中😀",
    "future_field",
];
const BAD_UTF8: [&[u8]; 6] = [
    &[0xff],
    &[0xc3],
    &[0xc3, 0x28],
    &[0xed, 0xa0, 0x80],
    &[0xc0, 0xaf],
    &[0xf4, 0x90, 0x80, 0x80],
];
/// false、true、null、undefined、未分配的简单值、32 以下与以上的
/// 两字节简单值，以及保留的附加信息。
const SIMPLES: [&[u8]; 12] = [
    &[0xf4],
    &[0xf5],
    &[0xf6],
    &[0xf7],
    &[0xe0],
    &[0xf3],
    &[0xf8, 0x00],
    &[0xf8, 0x1f],
    &[0xf8, 0x20],
    &[0xf8, 0xff],
    &[0xfc],
    &[0xfe],
];
const INTERESTING: [u8; 16] = [
    0x00, 0x17, 0x18, 0x1b, 0x1c, 0x1f, 0x40, 0x5f, 0x60, 0x7f, 0x9f, 0xbf, 0xc2, 0xf6, 0xf7, 0xff,
];

/// 任意 CBOR 项，无论格式是否正确：每种 major 类型、非最短头、
/// 带坏块的定长字符串、非法 UTF-8、简单值、浮点数、
/// 游离的 break、保留的附加信息、远超输入的长度，
/// 以及标签（包括 bignum）。
fn hostile_item(rng: &mut Rng, out: &mut Vec<u8>, depth: usize) {
    let kinds = if depth >= 5 { 12 } else { 17 };
    match rng.below(kinds) {
        0 => {
            let v = edge_u64(rng);
            any_head(rng, out, 0, v);
        }
        1 => {
            let v = edge_u64(rng);
            any_head(rng, out, 1, v);
        }
        2 => {
            let len = rng.below(40);
            any_head(rng, out, 2, len as u64);
            for _ in 0..len {
                out.push(rng.byte());
            }
        }
        3 => {
            let s = rng.pick(&TEXTS);
            any_head(rng, out, 3, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        4 => {
            let s = rng.pick(&BAD_UTF8);
            head(out, 3, s.len() as u64);
            out.extend_from_slice(s);
        }
        5 => chunked(rng, out, 3),
        6 => chunked(rng, out, 2),
        7 => out.extend_from_slice(rng.pick(&SIMPLES)),
        8 => {
            let (lead, width) = rng.pick(&[(0xf9u8, 2usize), (0xfa, 4), (0xfb, 8)]);
            out.push(lead);
            for _ in 0..width {
                out.push(rng.byte());
            }
        }
        9 => out.push(0xff),
        10 => out.push(((rng.below(7) as u8) << 5) | (28 + rng.below(3) as u8)),
        11 => {
            let major = rng.pick(&[2u8, 3, 4, 5]);
            let arg = rng.pick(&[1u64 << 20, 1 << 31, 4_294_967_295, u64::MAX]);
            any_head(rng, out, major, arg);
            for _ in 0..rng.below(4) {
                out.push(rng.byte());
            }
        }
        12 => {
            let n = rng.below(4);
            any_head(rng, out, 4, n as u64);
            for _ in 0..n {
                hostile_item(rng, out, depth + 1);
            }
        }
        13 => {
            out.push(0x9f);
            for _ in 0..rng.below(4) {
                hostile_item(rng, out, depth + 1);
            }
            if !rng.one_in(8) {
                out.push(0xff);
            }
        }
        14 => {
            let n = rng.below(4);
            any_head(rng, out, 5, n as u64);
            for _ in 0..n {
                hostile_key(rng, out, depth + 1);
                hostile_item(rng, out, depth + 1);
            }
        }
        15 => {
            out.push(0xbf);
            for _ in 0..rng.below(4) {
                hostile_key(rng, out, depth + 1);
                hostile_item(rng, out, depth + 1);
            }
            if !rng.one_in(8) {
                out.push(0xff);
            }
        }
        _ => hostile_tag(rng, out, depth),
    }
}

/// 不定长字符串：正常分块、另一种字符串类型的分块、
/// 嵌套的不定长分块、跨两个分块拆开的字符，可能没有
/// 结束 break。
fn chunked(rng: &mut Rng, out: &mut Vec<u8>, major: u8) {
    out.push((major << 5) | 31);
    for _ in 0..rng.below(4) {
        match rng.below(8) {
            0 => {
                head(out, if major == 2 { 3 } else { 2 }, 1);
                out.push(b'x');
            }
            1 => out.push((major << 5) | 31),
            2 if major == 3 => {
                head(out, 3, 1);
                out.push(0xc3);
                head(out, 3, 1);
                out.push(0xa9);
            }
            _ => {
                let len = rng.below(6);
                head(out, major, len as u64);
                for _ in 0..len {
                    out.push(if major == 3 {
                        b'a' + rng.below(26) as u8
                    } else {
                        rng.byte()
                    });
                }
            }
        }
    }
    if !rng.one_in(8) {
        out.push(0xff);
    }
}

fn hostile_key(rng: &mut Rng, out: &mut Vec<u8>, depth: usize) {
    if rng.one_in(4) {
        hostile_item(rng, out, depth);
    } else {
        text(out, rng.pick(&TEXTS));
    }
}

fn hostile_tag(rng: &mut Rng, out: &mut Vec<u8>, depth: usize) {
    let tag = rng.pick(&[0u64, 1, 2, 3, 24, 32, 55_799, 4_294_967_296]);
    any_head(rng, out, 6, tag);
    if (tag == 2 || tag == 3) && !rng.one_in(4) {
        // bignum：字节串，可能比 u128 能容纳的 16 字节更长，
        // 可能分块，通常带前导零。
        if rng.one_in(4) {
            chunked(rng, out, 2);
        } else {
            let len = rng.pick(&[0usize, 1, 8, 9, 16, 17]);
            head(out, 2, len as u64);
            for _ in 0..len {
                out.push(if rng.one_in(3) { 0 } else { rng.byte() });
            }
        }
    } else {
        hostile_item(rng, out, depth + 1);
    }
}

/// 每层容器内部再套 `levels` 个容器（数组、map、标签、不定长
/// 数组），包围一个整数：用于递归深度限制。
fn nested(out: &mut Vec<u8>, levels: usize, mut kind: impl FnMut(usize) -> usize) {
    let mut breaks = 0usize;
    for level in 0..levels {
        match kind(level) % 4 {
            0 => out.push(0x81),
            1 => out.extend_from_slice(&[0xa1, 0x61, b'k']),
            2 => out.extend_from_slice(&[0xd8, 0x2a]),
            _ => {
                out.push(0x9f);
                breaks += 1;
            }
        }
    }
    out.push(0x00);
    out.extend(std::iter::repeat_n(0xff, breaks));
}

fn envelope_t(rng: &mut Rng, out: &mut Vec<u8>) {
    match rng.below(8) {
        0 => hostile_item(rng, out, 1),
        1 => {
            head(out, 6, 32);
            text(out, "ping");
        }
        2 => out.extend_from_slice(&[0x7f, 0x62, b'p', b'i', 0x62, b'n', b'g', 0xff]),
        _ => text(
            out,
            rng.pick(&["ping", "ok", "error", "hello", "files.offer", ""]),
        ),
    }
}

fn envelope_id(rng: &mut Rng, out: &mut Vec<u8>) {
    match rng.below(10) {
        0 => out.push(0xf6),
        1 => out.push(0xf7),
        2 => {
            let v = edge_u64(rng);
            head(out, 1, v);
        }
        3 => {
            head(out, 6, rng.pick(&[2, 3]));
            let len = rng.pick(&[0usize, 1, 8, 9, 17]);
            head(out, 2, len as u64);
            for _ in 0..len {
                out.push(rng.byte());
            }
        }
        4 => {
            head(out, 6, 42);
            let v = edge_u64(rng);
            head(out, 0, v);
        }
        5 => hostile_item(rng, out, 1),
        _ => {
            let v = edge_u64(rng);
            any_head(rng, out, 0, v);
        }
    }
}

fn envelope_body(rng: &mut Rng, out: &mut Vec<u8>, bodies: &[Vec<u8>]) {
    match rng.below(12) {
        0 => out.push(0xf6),
        1 => out.push(0xf7),
        2 => {
            let levels = rng.pick(&[250usize, 253, 254, 255, 256, 257, 300]);
            let seed = rng.next_u64();
            nested(out, levels, |level| (seed >> (level % 32)) as usize);
        }
        3..=6 if !bodies.is_empty() => out.extend_from_slice(&bodies[rng.below(bodies.len())]),
        _ => hostile_item(rng, out, 0),
    }
}

/// 形似信封且含恶意部分：前置标签、
/// map 长度错误、缺少 break、`t`/`id`/`re`/`b` 的怪异形式、
/// 未知与重复的键、尾随字节。
fn hostile_envelope(rng: &mut Rng, bodies: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    match rng.below(24) {
        0 => head(&mut out, 6, 55_799),
        1 => {
            hostile_item(rng, &mut out, 0);
            return out;
        }
        _ => {}
    }
    let count = rng.below(6);
    let indefinite = rng.one_in(4);
    if indefinite {
        out.push(0xbf);
    } else {
        let claimed = match rng.below(12) {
            0 => count + 1,
            1 => count.saturating_sub(1),
            _ => count,
        };
        any_head(rng, &mut out, 5, claimed as u64);
    }
    for _ in 0..count {
        match rng.below(10) {
            0..=2 => {
                text(&mut out, "t");
                envelope_t(rng, &mut out);
            }
            3 => {
                text(&mut out, "id");
                envelope_id(rng, &mut out);
            }
            4 => {
                text(&mut out, "re");
                envelope_id(rng, &mut out);
            }
            5..=7 => {
                text(&mut out, "b");
                envelope_body(rng, &mut out, bodies);
            }
            _ => {
                hostile_key(rng, &mut out, 1);
                hostile_item(rng, &mut out, 1);
            }
        }
    }
    if indefinite && !rng.one_in(10) {
        out.push(0xff);
    }
    if rng.one_in(8) {
        for _ in 0..=rng.below(4) {
            out.push(rng.byte());
        }
    }
    out
}

fn mutate(rng: &mut Rng, bytes: &mut Vec<u8>) {
    if bytes.is_empty() {
        bytes.push(rng.pick(&INTERESTING));
        return;
    }
    let at = rng.below(bytes.len());
    match rng.below(5) {
        0 => bytes.truncate(at),
        1 => bytes[at] ^= 1u8 << rng.below(8),
        2 => bytes[at] = rng.pick(&INTERESTING),
        3 => bytes.insert(at, rng.pick(&INTERESTING)),
        _ => {
            bytes.remove(at);
        }
    }
}

fn envelope_bytes(t: &str, id: Option<u64>, re: Option<u64>, body: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    let fields = 1 + u64::from(id.is_some()) + u64::from(re.is_some()) + u64::from(body.is_some());
    head(&mut out, 5, fields);
    text(&mut out, "t");
    text(&mut out, t);
    if let Some(id) = id {
        text(&mut out, "id");
        head(&mut out, 0, id);
    }
    if let Some(re) = re {
        text(&mut out, "re");
        head(&mut out, 0, re);
    }
    if let Some(body) = body {
        text(&mut out, "b");
        out.extend_from_slice(body);
    }
    out
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// 手工挑选的输入：信封可能出现的、两个解码器
/// 处理不一致的每种怪异情况。
fn fixed_cases() -> Vec<Vec<u8>> {
    const T_X: &[u8] = &[0x61, b't', 0x61, b'x'];
    let ff8: &[u8] = &[0xff; 8];
    let mut cases: Vec<Vec<u8>> = vec![
        vec![],
        vec![0xa0],
        vec![0x80],
        vec![0x00],
        vec![0xf6],
        vec![0xff, 0x00, 0x13],
        // 我们任何编码器都不会写出的 `t` 形式。
        vec![0xa1, 0x61, b't', 0x60],
        vec![
            0xa1, 0x61, b't', 0x7f, 0x62, b'p', b'i', 0x62, b'n', b'g', 0xff,
        ],
        vec![
            0xa1, 0x61, b't', 0x7f, 0x62, b'p', b'i', 0x42, b'n', b'g', 0xff,
        ],
        vec![0xa1, 0x61, b't', 0xd8, 0x20, 0x64, b'p', b'i', b'n', b'g'],
        vec![0xa1, 0x61, b't', 0x44, b'p', b'i', b'n', b'g'],
        vec![0xa1, 0x61, b't', 0x61, 0xff],
        vec![0xa1, 0x61, b't', 0x62, 0xc3, 0x28],
        vec![0xa1, 0x61, b't', 0xf6],
        vec![0xa1, 0x61, b't', 0xff],
        // 键：字节串、整数、标签、不定长字符串、非法 UTF-8、null。
        vec![0xa1, 0x41, b't', 0x64, b'p', b'i', b'n', b'g'],
        vec![0xa2, 0x61, b't', 0x61, b'x', 0x00, 0x00],
        vec![0xa1, 0xd8, 0x20, 0x61, b't', 0x61, b'x'],
        vec![0xa1, 0x7f, 0x61, b't', 0xff, 0x61, b'x'],
        vec![0xa2, 0x61, b't', 0x61, b'x', 0x61, 0xff, 0x00],
        vec![0xa2, 0x61, b't', 0x61, b'x', 0xf6, 0x00],
        vec![0xa2, 0x61, b't', 0x61, b'x', 0x42, b'i', b'd', 0x05],
        // 重复键。
        cat(&[&[0xa2], T_X, &[0x61, b't', 0x61, b'y']]),
        cat(&[
            &[0xa3],
            T_X,
            &[0x62, b'i', b'd', 0xf6, 0x62, b'i', b'd', 0x01],
        ]),
        cat(&[
            &[0xa3],
            T_X,
            &[0x62, b'r', b'e', 0x01, 0x62, b'r', b'e', 0x01],
        ]),
        cat(&[&[0xa3], T_X, &[0x61, b'b', 0xf6, 0x61, b'b', 0xa0]]),
        // map 长度与 break。
        cat(&[&[0xbf], T_X]),
        cat(&[&[0xbf], T_X, &[0xff]]),
        cat(&[&[0xa2], T_X]),
        cat(&[&[0xa1], T_X, &[0xff]]),
        cat(&[&[0xbb], ff8, T_X]),
        // 信封前面的标签。
        cat(&[&[0xd9, 0xd9, 0xf7, 0xa1], T_X]),
        cat(&[&[0xc2, 0xa1], T_X]),
        // 尾随字节。
        cat(&[&[0xa1], T_X, &[0x00]]),
        cat(&[&[0xa1], T_X, &[0xff]]),
        cat(&[&[0xa1], T_X, &[0xa1], T_X]),
        // 很长的 `t`。
        cat(&[&[0xa1, 0x61, b't', 0x79, 0x13, 0x88], &[b'a'; 5000]]),
        // 精心构造的 u32::MAX 与 u64::MAX 附近的长度。
        vec![0xa1, 0x7b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        vec![0xa1, 0x7a, 0xff, 0xff, 0xff, 0xff],
        vec![
            0xa1, 0x7f, 0x7b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        ],
        vec![
            0xa1, 0x61, b't', 0x7b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        ],
    ];
    // 每种怪异形式的 `id` 与 `re`。
    let numbers: [&[u8]; 18] = [
        &[0xf7],
        &[0xf6],
        &[0x18, 0x05],
        &[0x1b, 0, 0, 0, 0, 0, 0, 0, 0x05],
        &[0x1b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        &[0xc2, 0x41, 0x01],
        &[0xc2, 0x40],
        &[0xc2, 0x48, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        &[0xc2, 0x49, 0x01, 0, 0, 0, 0, 0, 0, 0, 0],
        &[
            0xc2, 0x49, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        ],
        &[0xc2, 0x5f, 0x41, 0x01, 0xff],
        &[0xc3, 0x41, 0x00],
        &[0xd8, 0x2a, 0x05],
        &[0x20],
        &[0xf9, 0x3c, 0x00],
        &[0x61, b'1'],
        &[0x1f],
        &[0x1c],
    ];
    for number in numbers {
        cases.push(cat(&[&[0xa2], T_X, &[0x62, b'i', b'd'], number]));
        cases.push(cat(&[&[0xa2], T_X, &[0x62, b'r', b'e'], number]));
    }
    // 每种怪异形式的 body。
    let mut bodies: Vec<Vec<u8>> = vec![
        vec![0xf7],
        vec![0xf6],
        vec![0xe0],
        vec![0xf3],
        vec![0xf8, 0x1f],
        vec![0xf8, 0x20],
        vec![0xfc],
        vec![0x1c],
        vec![0xff],
        vec![0x9f, 0x00],
        vec![0x5f, 0x7f, 0xff, 0xff],
        vec![0x7f, 0x61, 0xc3, 0x61, 0xa9, 0xff],
        vec![0x7f, 0x62, 0xc3, 0xa9, 0xff],
        vec![0x5f, 0x41, 0x00, 0xff],
        cat(&[&[0x5b], ff8]),
        cat(&[&[0x7b], ff8]),
        cat(&[&[0x9b], ff8]),
        cat(&[&[0xbb], ff8]),
        vec![0x9a, 0xff, 0xff, 0xff, 0xff],
        cat(&[&[0xc2, 0x50], &[0xff; 16]]),
        cat(&[&[0xc3, 0x50], &[0xff; 16]]),
        cat(&[&[0xc3, 0x50, 0x7f], &[0xff; 15]]),
        cat(&[&[0xc2, 0x51], &[0x01; 17]]),
        cat(&[&[0xc2, 0x51, 0x00], &[0x01; 16]]),
        vec![0xc2, 0x7f, 0xff],
        // 带类型解码时读的 body：怪异字段名、重复字段、字节串键。
        vec![0xa1, 0x62, b't', b's', 0x05],
        vec![0xa1, 0x7f, 0x62, b't', b's', 0xff, 0x05],
        vec![0xa1, 0x42, b't', b's', 0x05],
        vec![0xa1, 0xd8, 0x20, 0x62, b't', b's', 0x05],
        vec![0xa1, 0x62, b't', b's', 0xd8, 0x2a, 0x05],
        vec![0xa1, 0x62, b't', b's', 0xc2, 0x41, 0x05],
        vec![0xa2, 0x62, b't', b's', 0x01, 0x62, b't', b's', 0x02],
        vec![0xa1, 0x62, b't', b's', 0xf7],
        cat(&[
            &[0xa2, 0x79, 0x13, 0x88],
            &[b'k'; 5000],
            &[0x01, 0x62, b't', b's', 0x05],
        ]),
        // error body，带各种怪异形式的 code。
        vec![
            0xa1, 0x64, b'c', b'o', b'd', b'e', 0x66, b'D', b'E', b'N', b'I', b'E', b'D',
        ],
        vec![
            0xa1, 0x64, b'c', b'o', b'd', b'e', 0x46, b'D', b'E', b'N', b'I', b'E', b'D',
        ],
        vec![
            0xa2, 0x64, b'c', b'o', b'd', b'e', 0x61, b'X', 0x63, b'm', b's', b'g', 0xf7,
        ],
    ];
    // 递归深度限制，两侧都用每种容器验证。
    for levels in [126usize, 127, 128, 129, 254, 255, 256, 257] {
        for kind in 0..5usize {
            let mut body = Vec::new();
            nested(
                &mut body,
                levels,
                |level| if kind == 4 { level } else { kind },
            );
            bodies.push(body);
        }
    }
    for body in &bodies {
        cases.push(cat(&[&[0xa2], T_X, &[0x61, b'b'], body]));
        cases.push(cat(&[
            &[
                0xa2, 0x61, b't', 0x65, b'e', b'r', b'r', b'o', b'r', 0x61, b'b',
            ],
            body,
        ]));
        cases.push(cat(&[&[0xa2], T_X, &[0x61, b'z'], body]));
    }
    // 信封前面的标签，越过递归深度限制。
    let mut tagged = Vec::new();
    for _ in 0..300 {
        tagged.extend_from_slice(&[0xd8, 0x2a]);
    }
    cases.push(cat(&[&tagged, &[0xa1], T_X]));
    cases
}

// ---- 分片交付数据的读取器 ----

/// 每次读取最多交出 `step` 字节，模拟 QUIC 流
/// 分片交付数据。
struct Trickle<'a> {
    data: &'a [u8],
    step: usize,
}

impl AsyncRead for Trickle<'_> {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let n = this.data.len().min(this.step).min(buf.remaining());
        let (now, rest) = this.data.split_at(n);
        buf.put_slice(now);
        this.data = rest;
        Poll::Ready(Ok(()))
    }
}

/// 把 `len` 字节的流裁短的位置：不裁、在前缀或
/// 头部内、中间、只差一字节。
fn cut_points(len: usize, header: usize) -> Vec<usize> {
    let mut cuts: Vec<usize> = (0..=header)
        .chain([header + 1, len / 2, len.saturating_sub(1)])
        .collect();
    cuts.retain(|&cut| cut < len);
    cuts.sort_unstable();
    cuts.dedup();
    cuts
}

fn read_steps(len: usize) -> &'static [usize] {
    if len <= 16_384 {
        &[1, 3, 4096, usize::MAX]
    } else {
        &[1000, 65_537, usize::MAX]
    }
}

fn pattern(len: usize, salt: usize) -> Vec<u8> {
    (0..len)
        .map(|i| i.wrapping_mul(31).wrapping_add(salt) as u8)
        .collect()
}

fn leb128(mut len: usize) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (len & 0x7f) as u8;
        len >>= 7;
        if len == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// 找一个源文件中所有带派生或手写 `Serialize` 的类型名，
/// 排除它的测试模块。
fn serializable_types(src: &str) -> Vec<String> {
    let src = src.replace("\r\n", "\n");
    let src = src
        .find("\n#[cfg(test)]\nmod tests")
        .map_or(src.as_str(), |end| &src[..end]);
    let ident = |s: &str| -> String {
        s.chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect()
    };
    let derives_serialize = |attrs: &str| {
        attrs.split("derive(").skip(1).any(|list| {
            list.split(')')
                .next()
                .unwrap_or_default()
                .split(',')
                .any(|name| {
                    let name = name.trim();
                    name == "Serialize" || name.ends_with("::Serialize")
                })
        })
    };
    let mut names = Vec::new();
    let mut attrs = String::new();
    let mut lines = src.lines();
    while let Some(line) = lines.next() {
        let line = line.trim();
        if line.starts_with("#[") {
            let mut attr = line.to_owned();
            while attr.matches('[').count() > attr.matches(']').count() {
                let Some(more) = lines.next() else { break };
                attr.push_str(more.trim());
            }
            attrs.push_str(&attr);
            continue;
        }
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let decl = line
            .strip_prefix("pub(crate) ")
            .or_else(|| line.strip_prefix("pub "))
            .unwrap_or(line);
        if let Some(rest) = decl
            .strip_prefix("struct ")
            .or_else(|| decl.strip_prefix("enum "))
            && derives_serialize(&attrs)
        {
            names.push(ident(rest));
        }
        if let Some(rest) = line.strip_prefix("impl Serialize for ") {
            names.push(ident(rest));
        }
        attrs.clear();
    }
    names
}

fn rust_sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .expect("read the source dir")
        .map(|e| e.expect("dir entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

// ---- 检查项 ----

#[test]
fn every_wire_type_in_the_crate_is_listed() {
    let mut sources = Vec::new();
    rust_sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut sources,
    );
    let mut in_source = BTreeSet::new();
    for path in sources {
        let file = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        // 信封是所有类型共同承载的容器，而本文件
        // 只放测试类型。
        if file == "envelope.rs" || file == "wire_compat.rs" {
            continue;
        }
        let src = std::fs::read_to_string(&path).expect("read a source file");
        in_source.extend(serializable_types(&src));
    }
    let listed: BTreeSet<&str> = registry().iter().map(|(name, _, _)| *name).collect();
    let missing: Vec<&String> = in_source
        .iter()
        .filter(|name| !listed.contains(name.as_str()))
        .collect();
    let stale: Vec<&&str> = listed
        .iter()
        .filter(|name| !in_source.contains(**name))
        .collect();
    assert!(
        missing.is_empty(),
        "add these to `registry()` in wire_compat.rs: {missing:?}"
    );
    assert!(
        stale.is_empty(),
        "listed in `registry()` but no longer in the source: {stale:?}"
    );
    assert!(
        in_source.len() > 150,
        "the source scan found only {} types",
        in_source.len()
    );
}

#[test]
fn every_message_type_encodes_the_same_bytes_both_ways() {
    let mut rng = Rng::new(0x4E4C_5749_5245_0001);
    let mut failures = Vec::new();
    let mut checked = 0usize;
    for (_, check, _) in registry() {
        checked += check(&mut rng, &mut failures).len();
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(checked > 1500, "only {checked} samples were checked");
}

#[test]
fn bodiless_and_error_envelopes_encode_the_same_bytes_both_ways() {
    let codes = [
        ErrorCode::Unsupported,
        ErrorCode::Unpaired,
        ErrorCode::VersionTooOld,
        ErrorCode::FrameTooLarge,
        ErrorCode::BadMessage,
        ErrorCode::Denied,
        ErrorCode::Busy,
        ErrorCode::Internal,
        ErrorCode::NotFound,
        ErrorCode::Other("SOMETHING_NEW".into()),
    ];
    for (i, (t, id, re)) in HEADERS.into_iter().enumerate() {
        let new = with_ids(Envelope::empty(t), id, re).to_cbor();
        let old = legacy::Envelope {
            t: t.to_owned(),
            id,
            re,
            b: None,
        }
        .to_cbor();
        assert_eq!(new, old, "empty {t:?}");
        decoders_agree(&new, None).unwrap();

        let code = codes[i % codes.len()].clone();
        let new = with_ids(
            Envelope::error(code.clone(), "the answer is too large"),
            id,
            re,
        )
        .to_cbor();
        let old = legacy::Envelope::new(
            types::ERROR,
            &ErrorBody {
                code,
                msg: Some("the answer is too large".into()),
            },
        )
        .unwrap()
        .with_ids(id, re)
        .to_cbor();
        assert_eq!(new, old, "error {i}");
        decoders_agree(&new, Some(typed_agree::<ErrorBody>)).unwrap();
    }
}

#[test]
fn mirror_input_sessions_encode_the_same_bytes_both_ways() {
    let mut rng = Rng::new(0x4D49_5252_4F52_0001);
    for input in mirror_inputs(&mut rng).unwrap() {
        for session in [mirror::SCREEN, 1, 2, 23, 24, 255, 256, 65_536, u32::MAX] {
            let new = mirror_input_envelope(&input, session).unwrap().to_cbor();
            let mut body = Value::serialized(&input).unwrap();
            if session != mirror::SCREEN
                && let Value::Map(fields) = &mut body
            {
                fields.push((
                    Value::Text("session".into()),
                    Value::Integer(session.into()),
                ));
            }
            let old = legacy::Envelope {
                t: types::MIRROR_INPUT.to_owned(),
                id: None,
                re: None,
                b: Some(body),
            }
            .to_cbor();
            assert_eq!(new, old, "session {session}");
            decoders_agree(&new, Some(typed_agree::<MirrorInput>)).unwrap();
        }
    }
}

#[test]
fn old_and_new_decoders_agree_on_hostile_input() {
    let mut failures: Vec<String> = Vec::new();
    let mut checked = 0usize;
    let mut check = |input: &[u8], typed: Option<Typed>, what: String| {
        checked += 1;
        if let Err(e) = decoders_agree(input, typed)
            && failures.len() < 25
        {
            failures.push(format!("{what}: {e}\n  input {}", hex(input)));
        }
    };

    for (i, case) in fixed_cases().iter().enumerate() {
        check(case.as_slice(), None, format!("fixed case {i}"));
    }

    // 每种消息类型的真实 body（如旧对端发送的那样），配上
    // 各种头部，然后裁短并变异。
    let mut rng = Rng::new(0xD1FF_E2E2_7155_0001);
    let mut unused = Vec::new();
    let mut all_bodies = Vec::new();
    for (name, build, typed) in registry() {
        let bodies = build(&mut rng, &mut unused);
        for (i, body) in bodies.iter().enumerate() {
            let (t, id, re) = HEADERS[(i + 1) % HEADERS.len()];
            let env = envelope_bytes(t, id, re, Some(body.as_slice()));
            check(env.as_slice(), Some(typed), format!("{name} body {i}"));
            if i == 0 {
                for cut in 0..env.len() {
                    check(
                        &env[..cut],
                        Some(typed),
                        format!("{name} body {i} cut at {cut}"),
                    );
                }
            }
            for round in 0..6 {
                let mut mutated = env.clone();
                for _ in 0..=rng.below(3) {
                    mutate(&mut rng, &mut mutated);
                }
                check(
                    mutated.as_slice(),
                    Some(typed),
                    format!("{name} body {i} mutation {round}"),
                );
            }
        }
        all_bodies.extend(bodies);
    }

    // 构造为怪异的信封。
    for i in 0..12_000 {
        let mut env = hostile_envelope(&mut rng, &all_bodies);
        check(env.as_slice(), None, format!("hostile envelope {i}"));
        mutate(&mut rng, &mut env);
        check(
            env.as_slice(),
            None,
            format!("hostile envelope {i}, mutated"),
        );
    }

    // 噪声。
    for i in 0..4_000 {
        let len = rng.below(64);
        let noise: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
        check(noise.as_slice(), None, format!("random bytes {i}"));
    }

    assert!(
        failures.is_empty(),
        "the decoders disagree:\n{}",
        failures.join("\n")
    );
    assert!(checked > 40_000, "only {checked} inputs were checked");
}

#[tokio::test]
async fn frames_round_trip_at_the_size_limits() {
    let sizes = [
        0usize,
        1,
        127,
        128,
        16_383,
        16_384,
        65_535,
        65_536,
        MAX_FRAME_LEN - 1,
        MAX_FRAME_LEN,
    ];
    for (n, &len) in sizes.iter().enumerate() {
        let payload = pattern(len, n);
        let framed = encode_frame(&payload).unwrap();
        let mut written = Vec::new();
        write_frame(&mut written, &payload).await.unwrap();
        assert_eq!(framed, written, "len {len}");
        let prefix = framed.len() - len;
        assert_eq!(prefix, leb128(len).len(), "len {len}");
        assert_eq!(
            decode_frame(&framed).unwrap(),
            Some((payload.as_slice(), framed.len())),
            "len {len}"
        );

        let mut stream = framed.clone();
        stream.extend_from_slice(&encode_frame(b"next").unwrap());
        for &step in read_steps(len) {
            let mut reader = Trickle {
                data: &stream,
                step,
            };
            let first = read_frame(&mut reader).await.unwrap();
            assert!(
                first.as_deref() == Some(payload.as_slice()),
                "len {len} step {step}"
            );
            assert_eq!(
                read_frame(&mut reader).await.unwrap().as_deref(),
                Some(&b"next"[..]),
                "len {len}"
            );
            assert!(
                read_frame(&mut reader).await.unwrap().is_none(),
                "len {len}"
            );
        }

        // 任意位置裁短：总是错误，绝不会是帧。只有空流才是干净结束。
        for cut in cut_points(framed.len(), prefix) {
            let got = read_frame(&mut Trickle {
                data: &framed[..cut],
                step: 4096,
            })
            .await;
            if cut == 0 {
                assert!(matches!(got, Ok(None)), "len {len} cut {cut}: {got:?}");
            } else {
                assert!(
                    matches!(got, Err(ProtocolError::Closed)),
                    "len {len} cut {cut}: {got:?}"
                );
            }
        }
    }

    // 超过上限一个字节会被每个写入器和读取器拒绝。
    let over = vec![0u8; MAX_FRAME_LEN + 1];
    assert!(matches!(
        encode_frame(&over),
        Err(ProtocolError::FrameTooLarge(_))
    ));
    let mut sink = Vec::new();
    assert!(matches!(
        write_frame(&mut sink, &over).await,
        Err(ProtocolError::FrameTooLarge(_))
    ));
    assert!(
        sink.is_empty(),
        "nothing is written for a frame that is too large"
    );
    let announced = leb128(MAX_FRAME_LEN + 1);
    assert!(matches!(
        decode_frame(&announced),
        Err(ProtocolError::FrameTooLarge(_))
    ));
    let got = read_frame(&mut Trickle {
        data: &announced,
        step: 1,
    })
    .await;
    assert!(
        matches!(got, Err(ProtocolError::FrameTooLarge(len)) if len == MAX_FRAME_LEN + 1),
        "{got:?}"
    );
    // 最宽前缀（4 字节，2^28 - 1）宣告得太多；第五个前缀字节是非法格式。
    let widest = [0xff, 0xff, 0xff, 0x7f];
    assert!(matches!(
        decode_frame(&widest),
        Err(ProtocolError::FrameTooLarge(_))
    ));
    assert!(matches!(
        read_frame(&mut &widest[..]).await,
        Err(ProtocolError::FrameTooLarge(_))
    ));
    let five = [0x80, 0x80, 0x80, 0x80, 0x00];
    assert!(matches!(decode_frame(&five), Err(ProtocolError::BadLength)));
    assert!(matches!(
        read_frame(&mut &five[..]).await,
        Err(ProtocolError::BadLength)
    ));
}

#[tokio::test]
async fn buffered_frames_match_read_frame_at_the_size_limits() {
    let sizes = [
        0usize,
        1,
        127,
        128,
        16_383,
        16_384,
        65_535,
        65_536,
        65_537,
        MAX_FRAME_LEN - 1,
        MAX_FRAME_LEN,
    ];
    let payloads: Vec<Vec<u8>> = sizes
        .iter()
        .enumerate()
        .map(|(n, &len)| pattern(len, n))
        .collect();
    let mut stream = Vec::new();
    for payload in &payloads {
        stream.extend_from_slice(&encode_frame(payload).unwrap());
    }
    // 小于前缀的缓冲区，以及会话与流使用的尺寸，
    // 在一个每次交付 1,000 字节或一次交付全部的流上测试。
    for cap in [1usize, 2, 7, 16 * 1024, 64 * 1024] {
        for step in [1000usize, usize::MAX] {
            let mut reader = tokio::io::BufReader::with_capacity(
                cap,
                Trickle {
                    data: &stream,
                    step,
                },
            );
            let mut scratch = Vec::new();
            for payload in &payloads {
                assert!(
                    read_frame_buf(&mut reader, &mut scratch).await.unwrap(),
                    "cap {cap} step {step}"
                );
                assert!(
                    scratch == *payload,
                    "cap {cap} step {step} len {}",
                    payload.len()
                );
            }
            assert!(
                !read_frame_buf(&mut reader, &mut scratch).await.unwrap(),
                "cap {cap} step {step}"
            );
        }
    }

    // read_frame 拒绝的，read_frame_buf 用同样的方式拒绝。
    let mut cases = vec![
        leb128(MAX_FRAME_LEN + 1),
        vec![0xff, 0xff, 0xff, 0x7f],
        vec![0x80, 0x80, 0x80, 0x80, 0x00],
        vec![0x80, 0x80],
        [leb128(MAX_FRAME_LEN), b"short".to_vec()].concat(),
    ];
    for payload in &payloads {
        let framed = encode_frame(payload).unwrap();
        let prefix = framed.len() - payload.len();
        for cut in cut_points(framed.len(), prefix) {
            cases.push(framed[..cut].to_vec());
        }
    }
    for case in &cases {
        let plain = read_frame(&mut Trickle {
            data: case,
            step: 4096,
        })
        .await;
        for cap in [1usize, 16 * 1024] {
            let mut reader = tokio::io::BufReader::with_capacity(
                cap,
                Trickle {
                    data: case,
                    step: 4096,
                },
            );
            let buffered = read_frame_buf(&mut reader, &mut Vec::new()).await;
            let same = match (&plain, &buffered) {
                (Ok(None), Ok(false))
                | (Err(ProtocolError::Closed), Err(ProtocolError::Closed))
                | (Err(ProtocolError::BadLength), Err(ProtocolError::BadLength)) => true,
                (Err(ProtocolError::FrameTooLarge(a)), Err(ProtocolError::FrameTooLarge(b))) => {
                    a == b
                }
                _ => false,
            };
            assert!(
                same,
                "{} bytes, cap {cap}: read_frame {plain:?}, read_frame_buf {buffered:?}",
                case.len()
            );
        }
    }
}

#[tokio::test]
async fn video_packets_round_trip_at_the_size_limits() {
    let header = video_packet_header(PacketKind::Frame, 0, 0).unwrap().len();
    // 长度字段只计 kind 与 time，不含自身。
    let counted = header - 4;
    let max_data = MAX_VIDEO_PACKET - counted;
    for (n, &len) in [0usize, 1, 4096, 65_535, 65_536, 65_537, 1 << 20, max_data]
        .iter()
        .enumerate()
    {
        let data = pattern(len, n);
        let mut stream = video_packet_header(PacketKind::Keyframe, u64::MAX - 1, len)
            .unwrap()
            .to_vec();
        stream.extend_from_slice(&data);
        let one = stream.len();
        stream.extend_from_slice(&video_packet_header(PacketKind::Config, 0, 3).unwrap());
        stream.extend_from_slice(b"cfg");
        let steps: &[usize] = if len <= 65_537 {
            &[1, 7, 4096, usize::MAX]
        } else {
            &[65_537, usize::MAX]
        };
        for &step in steps {
            let mut reader = Trickle {
                data: &stream,
                step,
            };
            let first = read_video_packet(&mut reader).await.unwrap().unwrap();
            assert_eq!(
                (first.kind, first.time_us),
                (PacketKind::Keyframe, u64::MAX - 1),
                "len {len}"
            );
            assert!(first.data == data, "len {len} step {step}: data differs");
            let second = read_video_packet(&mut reader).await.unwrap().unwrap();
            assert_eq!(
                (second.kind, second.time_us, second.data.as_slice()),
                (PacketKind::Config, 0, &b"cfg"[..])
            );
            assert!(
                read_video_packet(&mut reader).await.unwrap().is_none(),
                "len {len}"
            );
        }
        for cut in cut_points(one, header) {
            let got = read_video_packet(&mut Trickle {
                data: &stream[..cut],
                step: 4096,
            })
            .await;
            if cut == 0 {
                assert!(matches!(got, Ok(None)), "len {len} cut {cut}: {got:?}");
            } else {
                assert!(got.is_err(), "len {len} cut {cut}: {got:?}");
            }
        }
    }

    // 超过上限一个字节，以及比 kind 与 time 还短的长度。
    assert!(matches!(
        video_packet_header(PacketKind::Frame, 0, max_data + 1),
        Err(ProtocolError::FrameTooLarge(_))
    ));
    let mut bad_lengths: Vec<u32> = (0..counted as u32).collect();
    bad_lengths.extend([MAX_VIDEO_PACKET as u32 + 1, u32::MAX]);
    for bad in bad_lengths {
        let mut bytes = bad.to_be_bytes().to_vec();
        bytes.extend_from_slice(&[2, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3]);
        let got = read_video_packet(&mut Trickle {
            data: &bytes,
            step: 1,
        })
        .await;
        assert!(
            matches!(got, Err(ProtocolError::FrameTooLarge(n)) if n == bad as usize),
            "length {bad}: {got:?}"
        );
    }
    // 未知的 kind。
    let mut bytes = video_packet_header(PacketKind::Frame, 0, 1)
        .unwrap()
        .to_vec();
    bytes[4] = 3;
    bytes.push(0);
    assert!(matches!(
        read_video_packet(&mut bytes.as_slice()).await,
        Err(ProtocolError::BadLength)
    ));
}
