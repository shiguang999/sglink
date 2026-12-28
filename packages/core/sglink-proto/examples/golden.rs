// SPDX-License-Identifier: MPL-2.0
//! Generate deterministic wire vectors for cross-implementation tests.
//!
//! Run: `cargo run -p sglink-proto --example golden > docs/dev/protocol/golden/v0.json`

use sglink_proto::{Envelope, ProtocolError, encode_frame, video_packet_header};

fn hex(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(bytes)
}

fn envelope_cbor<T: serde::Serialize>(t: &str, body: &T) -> Result<Vec<u8>, ProtocolError> {
    let envelope = Envelope::new(t, body)?;
    let mut out = Vec::new();
    ciborium::into_writer(&envelope, &mut out).expect("cbor encode");
    Ok(out)
}

fn main() {
    let frame = encode_frame(b"hello").expect("frame");
    let hello = envelope_cbor(
        "hello",
        &serde_json::json!({
            "protocol": 0,
            "min_protocol": 0,
            "device_key": vec![0u8; 32],
            "capabilities": ["host", "screen"],
            "device_name": "golden",
        }),
    )
    .expect("hello envelope");
    let ping =
        envelope_cbor("ping", &serde_json::json!({ "nonce": 42u64 })).expect("ping envelope");
    let video = video_packet_header(sglink_proto::PacketKind::Keyframe, 123_456_789, 0)
        .expect("video header");

    let vectors = serde_json::json!({
        "version": 0,
        "note": "SgLink wire vectors v0: frame = uleb128(len)||payload; envelope = CBOR map; video = u32be(len)||u8 kind||u64be time_us||data",
        "frame": {
            "payload_hex": hex(b"hello"),
            "wire_hex": hex(&frame),
        },
        "envelope_hello": {
            "cbor_hex": hex(&hello),
        },
        "envelope_ping": {
            "cbor_hex": hex(&ping),
        },
        "video_keyframe_header": {
            "kind": 2,
            "time_us": 123_456_789u64,
            "header_hex": hex(&video),
        },
    });
    println!("{}", serde_json::to_string_pretty(&vectors).expect("json"));
}
