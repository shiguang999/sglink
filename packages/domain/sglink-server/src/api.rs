// SPDX-License-Identifier: AGPL-3.0-or-later
//! Small shared helpers for the JSON APIs: error envelopes, bearer-token
//! parsing, input validation and random identifiers.

use axum::Json;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// JSON error envelope: `{"ok":false,"error":"<code>","message":"..."}`.
pub(crate) fn error_response(
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
) -> Response {
    (
        status,
        Json(json!({
            "ok": false,
            "error": code,
            "message": message.into(),
        })),
    )
        .into_response()
}

/// `400 Bad Request` JSON error.
pub(crate) fn bad_request(code: &str, message: impl Into<String>) -> Response {
    error_response(StatusCode::BAD_REQUEST, code, message)
}

/// `410 Gone`：端点已停用（如 `--legacy-relay off` 后的旧 `/relay`）。
pub(crate) fn gone(code: &str, message: impl Into<String>) -> Response {
    error_response(StatusCode::GONE, code, message)
}

/// `401 Unauthorized` response for a missing/invalid/expired user session.
pub(crate) fn unauthorized(message: impl Into<String>) -> Response {
    let mut response = error_response(StatusCode::UNAUTHORIZED, "unauthorized", message);
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"sglink\""),
    );
    response
}

/// `500 Internal Server Error` with a generic message (details go to stderr).
pub(crate) fn internal_error() -> Response {
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "internal server error",
    )
}

/// `200 OK` JSON response with `Cache-Control: no-store`.
pub(crate) fn ok_json(payload: Value) -> Response {
    json_response(StatusCode::OK, payload)
}

/// `201 Created` JSON response with `Cache-Control: no-store`.
pub(crate) fn created_json(payload: Value) -> Response {
    json_response(StatusCode::CREATED, payload)
}

pub(crate) fn json_response(status: StatusCode, payload: Value) -> Response {
    let mut response = (status, Json(payload)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Parse a JSON request body. Empty bodies and syntax errors are reported as
/// `invalid_json`; structurally invalid payloads as `invalid_request`.
pub(crate) fn parse_json_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    if body.is_empty() {
        return Err(bad_request(
            "invalid_json",
            "request body must be a JSON object",
        ));
    }
    serde_json::from_slice::<T>(body).map_err(|error| {
        let code = match error.classify() {
            serde_json::error::Category::Data => "invalid_request",
            _ => "invalid_json",
        };
        bad_request(code, format!("invalid JSON body: {error}"))
    })
}

/// Extract the token from an `Authorization: Bearer <token>` header. The
/// scheme name is matched case-insensitively; an empty token is `None`.
pub(crate) fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

/// Compare two byte strings without short-circuiting on the first differing
/// byte. (The length check itself is not secret: admin tokens have a known
/// length class and this is not a keyed primitive.)
pub(crate) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left_byte, right_byte) in left.iter().zip(right) {
        difference |= left_byte ^ right_byte;
    }
    difference == 0
}

/// Validate a signaling/device identifier: non-empty, at most 128 bytes and
/// free of whitespace or control characters.
pub(crate) fn validate_device_id(device_id: &str) -> Result<(), &'static str> {
    if device_id.is_empty() {
        return Err("device_id must not be empty");
    }
    if device_id.len() > 128 {
        return Err("device_id must be at most 128 bytes");
    }
    if device_id
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err("device_id must not contain whitespace or control characters");
    }
    Ok(())
}

/// `bytes_len` cryptographically random bytes, lower-case hex encoded.
pub(crate) fn random_hex(bytes_len: usize) -> String {
    use rand::RngCore;

    let mut bytes = vec![0u8; bytes_len];
    rand::rng().fill_bytes(&mut bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}
