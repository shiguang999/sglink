// SPDX-License-Identifier: AGPL-3.0-or-later
//! `SGLINK_TLS_EXTRA_CA` environment-variable test.
//!
//! This file contains a single test so mutating the process environment cannot
//! race with another test in the same binary. Other TLS tests pass an explicit
//! `with_tls_extra_ca` path and never read the environment.

mod support;

use std::path::Path;
use std::time::Duration;

use sglink_link::{ChatMessage, LinkMessage, RelayClient, SignalClient};
use sglink_server::{Role, RunningServer, ServerConfig, ServerOptions};
use support::{TlsProxy, test_pki};

/// Sets `SGLINK_TLS_EXTRA_CA` and removes it again on drop.
struct ExtraCaEnv;

impl ExtraCaEnv {
    #[allow(unsafe_code)]
    fn set(path: &Path) -> Self {
        // SAFETY: this test binary has exactly one test; no other thread reads
        // or writes the environment while the guard is alive.
        unsafe { std::env::set_var(sglink_link::tls::EXTRA_CA_ENV, path) };
        Self
    }
}

impl Drop for ExtraCaEnv {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: see `ExtraCaEnv::set`.
        unsafe { std::env::remove_var(sglink_link::tls::EXTRA_CA_ENV) };
    }
}

#[tokio::test]
async fn wss_and_https_trust_extra_ca_from_environment() {
    let server = RunningServer::start_with(
        ServerConfig {
            role: Role::Signal,
            bind_signal: "127.0.0.1:0".parse().expect("bind signal"),
            bind_admin: "127.0.0.1:0".parse().expect("bind admin"),
            bind_web: "127.0.0.1:0".parse().expect("bind web"),
            relay_token_ttl: Duration::from_secs(10),
            relay_pair_timeout: Duration::from_secs(5),
        },
        ServerOptions {
            db_path: ":memory:".into(),
            ..ServerOptions::default()
        },
    )
    .await
    .expect("start sglink-server");

    let pki = test_pki();
    let proxy = TlsProxy::start(server.signal_addr().expect("signal listener bound"), &pki).await;
    let endpoint = format!("wss://{}", proxy.addr());

    let _env = ExtraCaEnv::set(&pki.ca_path);

    // No explicit `with_tls_extra_ca`: the CA must come from the env var.
    let mut signal = SignalClient::connect(&endpoint)
        .await
        .expect("wss signaling trusts SGLINK_TLS_EXTRA_CA");
    signal.register("env-alice").await.expect("register");
    assert!(
        signal
            .lookup("env-alice")
            .await
            .expect("lookup")
            .is_online()
    );
    signal.close().await.expect("close signaling");

    // RelayClient::connect() requests the token over https and opens /relay over
    // wss, both with the environment-provided CA.
    let mut a = RelayClient::new(&endpoint)
        .expect("parse relay endpoint")
        .connect()
        .await
        .expect("https token + wss relay via env CA");
    let token = a.token().expect("connect() keeps token").token.clone();
    let mut b = RelayClient::new(&endpoint)
        .expect("parse relay endpoint")
        .connect_with_token(&token)
        .await
        .expect("wss relay connect_with_token via env CA");
    let message = LinkMessage::Chat(ChatMessage::new(
        "env-alice",
        "hello over TLS env CA",
        1_767_000_000_000,
    ));
    a.send_message(&message).await.expect("send chat");
    let received = tokio::time::timeout(Duration::from_secs(5), b.recv_message())
        .await
        .expect("recv timeout")
        .expect("recv message")
        .expect("message present");
    assert_eq!(received, message);
    a.close().await.expect("close A");
    b.close().await.expect("close B");

    drop(_env);
    proxy.shutdown().await;
    server.shutdown().await;
}
