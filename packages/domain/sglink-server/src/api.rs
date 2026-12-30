// SPDX-License-Identifier: AGPL-3.0-or-later
//! JSON API 的小型共享辅助函数：错误信封、bearer token
//! 解析、输入校验与随机标识符。

use axum::Json;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// JSON 错误信封：`{"ok":false,"error":"<code>","message":"..."}`。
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

/// `400 Bad Request` JSON 错误。
pub(crate) fn bad_request(code: &str, message: impl Into<String>) -> Response {
    error_response(StatusCode::BAD_REQUEST, code, message)
}

/// `410 Gone`：端点已停用（如 `--legacy-relay off` 后的旧 `/relay`）。
pub(crate) fn gone(code: &str, message: impl Into<String>) -> Response {
    error_response(StatusCode::GONE, code, message)
}

/// 用户会话缺失/无效/过期时返回的 `401 Unauthorized` 响应。
pub(crate) fn unauthorized(message: impl Into<String>) -> Response {
    let mut response = error_response(StatusCode::UNAUTHORIZED, "unauthorized", message);
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"sglink\""),
    );
    response
}

/// `500 Internal Server Error`，使用通用消息（详情写入 stderr）。
pub(crate) fn internal_error() -> Response {
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "internal server error",
    )
}

/// 带 `Cache-Control: no-store` 的 `200 OK` JSON 响应。
pub(crate) fn ok_json(payload: Value) -> Response {
    json_response(StatusCode::OK, payload)
}

/// 带 `Cache-Control: no-store` 的 `201 Created` JSON 响应。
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

/// 解析 JSON 请求体。空请求体与语法错误报告为
/// `invalid_json`；结构不合法的 payload 报告为 `invalid_request`。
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

/// 从 `Authorization: Bearer <token>` 头中提取 token。
/// scheme 名称大小写不敏感匹配；空 token 为 `None`。
pub(crate) fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

/// 比较两个字节串，不在首个不同字节处提前返回。
/// （长度检查本身不是机密：管理 token 的长度类别是已知的，
/// 而且这不是带密钥的原语。）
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

/// 校验信令/设备标识符：非空、最多 128 字节，且
/// 不含空白或控制字符。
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

/// `bytes_len` 个密码学随机字节，以小写十六进制编码。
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
