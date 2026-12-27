// SPDX-License-Identifier: AGPL-3.0-or-later
//! HTTP-layer tests: routes, status codes and JSON shape of the control plane.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sglink_control::{AppState, router};
use sglink_identity::DeviceKey;
use tower::ServiceExt;

fn state() -> AppState {
    let path = std::env::temp_dir().join(format!(
        "sglink-control-http-test-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    AppState::new(Some(path)).expect("state")
}

async fn call(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(
            body.map(|b| Body::from(b.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

#[tokio::test]
async fn health_and_device_registration() {
    let app = router(state());
    let (status, body) = call(app.clone(), "GET", "/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["service"], "sglink-control");

    let key = DeviceKey::from_seed([81u8; 32]);
    let payload = json!({
        "device_id": key.device_id().to_hex(),
        "public_key": data_encoding::HEXLOWER.encode(&key.public_key_bytes()),
        "name": "http-host",
        "kind": "host",
    });
    let (status, record) = call(app.clone(), "POST", "/v1/devices", Some(payload)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(record["name"], "http-host");
    assert_eq!(record["revoked"], false);

    let (status, devices) = call(app.clone(), "GET", "/v1/devices", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(devices.as_array().unwrap().len(), 1);

    let (status, online) = call(app.clone(), "GET", "/v1/devices/online", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(online.as_array().unwrap().len(), 1);

    // Wrong device id for the key is rejected.
    let bad = json!({
        "device_id": "deadbeefdeadbeefdeadbeefdeadbeef",
        "public_key": data_encoding::HEXLOWER.encode(&key.public_key_bytes()),
    });
    let (status, _) = call(app, "POST", "/v1/devices", Some(bad)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn audit_roundtrip() {
    let app = router(state());
    let (status, _) = call(
        app.clone(),
        "POST",
        "/v1/audit",
        Some(json!({
            "kind": "session_start", "subject": "peer", "detail": "controller connected"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, entries) = call(app.clone(), "GET", "/v1/audit?limit=5", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(entries[0]["kind"], "session_start");
}

#[tokio::test]
async fn unknown_ticket_is_404() {
    let app = router(state());
    let (status, _) = call(
        app,
        "GET",
        "/v1/tickets/00112233445566778899aabbccddeeff",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
