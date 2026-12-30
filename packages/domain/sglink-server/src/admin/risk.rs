// SPDX-License-Identifier: AGPL-3.0-or-later
//! 管理端风控规则（device 范围）读写，以及登录保护 / TURN 限额总览。

use std::time::Instant;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::admin_auth::{
    LOGIN_FAILURE_LIMIT_GLOBAL, LOGIN_FAILURE_LIMIT_PER_IP, LOGIN_FAILURE_WINDOW,
};
use crate::api;
use crate::state::AppState;
use crate::turn::TURN_RATE_LIMIT;
use crate::unix_secs;

use super::auth::{authorize, authorize_write, store_error};
use super::constants::{
    DEFAULT_RISK_DURATION_SECS, MAX_RISK_DURATION_SECS, MAX_RISK_REASON_BYTES,
    MIN_RISK_DURATION_SECS, RISK_SCOPE_DEVICE,
};

// ---------------------------------------------------------------------------
// 风控规则（device 范围）+ 登录保护 / TURN 限额总览
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RiskRequest {
    action: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    duration_seconds: Option<u64>,
    #[serde(default)]
    reason: Option<String>,
}

fn risk_scope(scope: Option<&str>) -> Result<String, Response> {
    let scope = scope.unwrap_or(RISK_SCOPE_DEVICE).trim();
    if scope != RISK_SCOPE_DEVICE {
        return Err(api::bad_request(
            "unsupported_scope",
            "this version only enforces `device` risk rules",
        ));
    }
    Ok(scope.to_string())
}

fn risk_target(target: Option<&str>) -> Result<String, Response> {
    let target = target.unwrap_or("").trim();
    if let Err(reason) = api::validate_device_id(target) {
        return Err(api::bad_request(
            "invalid_request",
            format!("`target` is not a valid device id: {reason}"),
        ));
    }
    Ok(target.to_string())
}

fn login_protection_json(state: &AppState) -> Value {
    let protection = state.admin.login_protection(Instant::now());
    json!({
        "failures_in_window": protection.failures_in_window,
        "locked_ips": protection.locked_ips,
        "per_ip_limit": LOGIN_FAILURE_LIMIT_PER_IP,
        "global_limit": LOGIN_FAILURE_LIMIT_GLOBAL,
        "window_secs": LOGIN_FAILURE_WINDOW.as_secs(),
    })
}

pub(super) async fn risk_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authorize(&state, &headers) {
        return response;
    }
    let rules = match state.store.admin_list_risk_rules() {
        Ok(rules) => rules,
        Err(error) => return store_error("risk list", error),
    };
    api::ok_json(json!({
        "ok": true,
        "now": unix_secs(),
        "rules": rules,
        "login_protection": login_protection_json(&state),
        "turn_rate_limit_per_min": TURN_RATE_LIMIT,
        "enforced_scope": RISK_SCOPE_DEVICE,
    }))
}

pub(super) async fn risk_write(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let principal = match authorize_write(&state, &headers) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let request: RiskRequest = match api::parse_json_body(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let scope = match risk_scope(request.scope.as_deref()) {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let target = match risk_target(request.target.as_deref()) {
        Ok(target) => target,
        Err(response) => return response,
    };
    let now = unix_secs();
    let admin = principal.label();
    match request.action.as_str() {
        "restrict" => {
            let duration = request
                .duration_seconds
                .unwrap_or(DEFAULT_RISK_DURATION_SECS);
            if !(MIN_RISK_DURATION_SECS..=MAX_RISK_DURATION_SECS).contains(&duration) {
                return api::bad_request(
                    "invalid_request",
                    format!(
                        "`duration_seconds` must be between {MIN_RISK_DURATION_SECS} and {MAX_RISK_DURATION_SECS}"
                    ),
                );
            }
            let reason = request.reason.unwrap_or_default().trim().to_string();
            if reason.len() > MAX_RISK_REASON_BYTES {
                return api::bad_request(
                    "invalid_request",
                    format!("`reason` must be at most {MAX_RISK_REASON_BYTES} bytes"),
                );
            }
            let expires_at = now.saturating_add(duration);
            match state.store.admin_upsert_risk_rule(
                &scope,
                &target,
                &reason,
                Some(expires_at),
                admin,
                now,
            ) {
                Ok(rule) => {
                    if let Err(error) = state.store.admin_audit(
                        now,
                        admin,
                        "risk.restrict",
                        &target,
                        &format!(
                            "scope={scope} expires_at={expires_at} reason_len={}",
                            reason.len()
                        ),
                        None,
                    ) {
                        eprintln!("[sglink-server] admin audit (risk.restrict) failed: {error}");
                    }
                    api::ok_json(json!({"ok": true, "rule": rule}))
                }
                Err(error) => store_error("risk upsert", error),
            }
        }
        "clear" => match state.store.admin_delete_risk_rule(&scope, &target) {
            Ok(removed) => {
                if removed
                    && let Err(error) = state.store.admin_audit(
                        now,
                        admin,
                        "risk.clear",
                        &target,
                        &format!("scope={scope}"),
                        None,
                    )
                {
                    eprintln!("[sglink-server] admin audit (risk.clear) failed: {error}");
                }
                api::ok_json(json!({"ok": true, "removed": removed}))
            }
            Err(error) => store_error("risk delete", error),
        },
        other => api::bad_request(
            "invalid_action",
            format!("unknown risk action {other:?}; expected restrict | clear"),
        ),
    }
}
