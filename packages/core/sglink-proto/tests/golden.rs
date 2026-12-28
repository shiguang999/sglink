// SPDX-License-Identifier: MPL-2.0
//! Golden wire vectors: the encoders must reproduce `docs/dev/protocol/golden/v0.json`.
//! Other implementations (Dart/TS/ArkTS) test against the same file.

use std::fs;

use serde_json::Value;
use sglink_proto::{Envelope, PacketKind, encode_frame, video_packet_header};

fn hex(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(bytes)
}

fn vectors() -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../docs/dev/protocol/golden/v0.json");
    let text = fs::read_to_string(&path).expect("read golden vectors");
    serde_json::from_str(&text).expect("parse golden vectors")
}

fn envelope_hex<T: serde::Serialize>(t: &str, body: &T) -> String {
    let envelope = Envelope::new(t, body).expect("envelope");
    let mut out = Vec::new();
    ciborium::into_writer(&envelope, &mut out).expect("cbor");
    hex(&out)
}

#[test]
fn frame_vector() {
    let doc = vectors();
    let wire = encode_frame(b"hello").expect("frame");
    assert_eq!(hex(&wire), doc["frame"]["wire_hex"].as_str().unwrap());
}

#[test]
fn envelope_vectors() {
    let doc = vectors();
    let hello = serde_json::json!({
        "protocol": 0,
        "min_protocol": 0,
        "device_key": vec![0u8; 32],
        "capabilities": ["host", "screen"],
        "device_name": "golden",
    });
    assert_eq!(
        envelope_hex("hello", &hello),
        doc["envelope_hello"]["cbor_hex"].as_str().unwrap()
    );
    let ping = serde_json::json!({ "nonce": 42u64 });
    assert_eq!(
        envelope_hex("ping", &ping),
        doc["envelope_ping"]["cbor_hex"].as_str().unwrap()
    );
}

#[test]
fn video_header_vector() {
    let doc = vectors();
    let header = video_packet_header(PacketKind::Keyframe, 123_456_789, 0).expect("header");
    assert_eq!(
        hex(&header),
        doc["video_keyframe_header"]["header_hex"].as_str().unwrap()
    );
}
