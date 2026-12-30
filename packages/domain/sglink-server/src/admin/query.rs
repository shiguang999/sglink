// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理 API 查询串解析与分页辅助函数。

use std::collections::HashMap;

use axum::response::Response;

use crate::api;

// ---------------------------------------------------------------------------
// 查询串辅助函数
// ---------------------------------------------------------------------------

pub(super) fn param<'a>(params: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub(super) fn parse_offset(params: &HashMap<String, String>, key: &str) -> Result<usize, Response> {
    match param(params, key) {
        None => Ok(0),
        Some(raw) => raw.parse::<usize>().map_err(|_| {
            api::bad_request(
                "invalid_request",
                format!("`{key}` must be a non-negative integer"),
            )
        }),
    }
}

/// 解析可选的 `limit`：缺省表示「不限」（`None`），存在时必须
/// 在 `1..=max` 范围内。
pub(super) fn parse_optional_limit(
    params: &HashMap<String, String>,
    key: &str,
    max: usize,
) -> Result<Option<usize>, Response> {
    match param(params, key) {
        None => Ok(None),
        Some(raw) => {
            let value: usize = raw.parse().map_err(|_| {
                api::bad_request("invalid_request", format!("`{key}` must be an integer"))
            })?;
            if value == 0 || value > max {
                return Err(api::bad_request(
                    "invalid_request",
                    format!("`{key}` must be between 1 and {max}"),
                ));
            }
            Ok(Some(value))
        }
    }
}

/// 解析必有值的 `limit`（用于概览设备表）。
pub(super) fn parse_limit(
    params: &HashMap<String, String>,
    key: &str,
    default: usize,
    max: usize,
) -> Result<usize, Response> {
    match parse_optional_limit(params, key, max)? {
        Some(value) => Ok(value),
        None => Ok(default),
    }
}

pub(super) fn parse_order(
    params: &HashMap<String, String>,
    key: &str,
    default: &str,
) -> Result<String, Response> {
    match param(params, key) {
        None => Ok(default.to_string()),
        Some("asc") => Ok("asc".to_string()),
        Some("desc") => Ok("desc".to_string()),
        Some(other) => Err(api::bad_request(
            "invalid_request",
            format!("`{key}` must be `asc` or `desc`, got {other:?}"),
        )),
    }
}

pub(super) fn paginate<T>(items: Vec<T>, offset: usize, limit: Option<usize>) -> Vec<T> {
    match limit {
        Some(limit) => items.into_iter().skip(offset).take(limit).collect(),
        None => items.into_iter().skip(offset).collect(),
    }
}
