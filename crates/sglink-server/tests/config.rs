// SPDX-License-Identifier: AGPL-3.0-or-later
//! Pure configuration tests: defaults, env < CLI precedence, role aliases and
//! validation. No sockets are opened here.

use std::net::SocketAddr;
use std::time::Duration;

use sglink_server::{Role, ServerConfig};

fn no_env(_key: &str) -> Option<String> {
    None
}

fn addr(value: &str) -> SocketAddr {
    value.parse().expect("valid test socket address")
}

#[test]
fn defaults_match_the_v7_port_plan() {
    let config = ServerConfig::default();
    assert_eq!(config.role, Role::All);
    assert_eq!(config.bind_signal, addr("0.0.0.0:9585"));
    assert_eq!(config.bind_admin, addr("0.0.0.0:9588"));
    assert_eq!(config.bind_web, addr("0.0.0.0:9589"));
    assert_eq!(config.relay_token_ttl, Duration::from_secs(30));
    assert_eq!(config.relay_pair_timeout, Duration::from_secs(15));

    let parsed = ServerConfig::from_sources(Vec::<String>::new(), no_env).expect("default config");
    assert_eq!(parsed, ServerConfig::default());
}

#[test]
fn env_overrides_defaults_and_cli_overrides_env() {
    let env = |key: &str| match key {
        "SGLINK_ROLE" => Some("web".to_string()),
        "SGLINK_BIND_SIGNAL" => Some("127.0.0.1:1111".to_string()),
        "SGLINK_BIND_ADMIN" => Some("127.0.0.1:2222".to_string()),
        "SGLINK_BIND_WEB" => Some("127.0.0.1:3333".to_string()),
        "SGLINK_RELAY_TOKEN_TTL_SECS" => Some("7".to_string()),
        "SGLINK_RELAY_PAIR_TIMEOUT_SECS" => Some("3".to_string()),
        _ => None,
    };
    let args = [
        "--role",
        "admin",
        "--bind-admin=127.0.0.1:4444",
        "--relay-token-ttl-secs",
        "9",
    ]
    .map(String::from);
    let config = ServerConfig::from_sources(args, env).expect("valid config");

    // CLI wins where both are present...
    assert_eq!(config.role, Role::Admin);
    assert_eq!(config.bind_admin, addr("127.0.0.1:4444"));
    assert_eq!(config.relay_token_ttl, Duration::from_secs(9));
    // ...the environment fills in the rest...
    assert_eq!(config.bind_signal, addr("127.0.0.1:1111"));
    assert_eq!(config.bind_web, addr("127.0.0.1:3333"));
    assert_eq!(config.relay_pair_timeout, Duration::from_secs(3));
}

#[test]
fn all_cli_flags_are_accepted_in_both_forms() {
    let args = [
        "--role=signal",
        "--bind-signal=127.0.0.1:1001",
        "--bind-admin",
        "127.0.0.1:1002",
        "--bind-web=127.0.0.1:1003",
        "--relay-pair-timeout-secs=4",
        "--relay-token-ttl-secs=6",
    ]
    .map(String::from);
    let config = ServerConfig::from_sources(args, no_env).expect("valid config");
    assert_eq!(config.role, Role::Signal);
    assert_eq!(config.bind_signal, addr("127.0.0.1:1001"));
    assert_eq!(config.bind_admin, addr("127.0.0.1:1002"));
    assert_eq!(config.bind_web, addr("127.0.0.1:1003"));
    assert_eq!(config.relay_pair_timeout, Duration::from_secs(4));
    assert_eq!(config.relay_token_ttl, Duration::from_secs(6));
}

#[test]
fn role_parsing_and_listener_mapping() {
    assert_eq!(Role::parse("all").unwrap(), Role::All);
    assert_eq!(Role::parse("signal").unwrap(), Role::Signal);
    assert_eq!(
        Role::parse("relay").unwrap(),
        Role::Signal,
        "relay is an alias of signal: both live on 9585/TCP in v7"
    );
    assert_eq!(Role::parse("admin").unwrap(), Role::Admin);
    assert_eq!(Role::parse("web").unwrap(), Role::Web);
    assert_eq!(Role::parse("  SIGNAL  ").unwrap(), Role::Signal);
    assert!(Role::parse("unknown").is_err());
    assert!(Role::parse("").is_err());

    assert_eq!(Role::All.listeners(), (true, true, true));
    assert_eq!(Role::Signal.listeners(), (true, false, false));
    assert_eq!(Role::Admin.listeners(), (false, true, false));
    assert_eq!(Role::Web.listeners(), (false, false, true));
    assert_eq!(Role::All.as_str(), "all");
    assert_eq!(Role::Signal.as_str(), "signal");
    assert_eq!(Role::Admin.as_str(), "admin");
    assert_eq!(Role::Web.as_str(), "web");
}

#[test]
fn empty_env_values_are_ignored() {
    let env = |key: &str| match key {
        "SGLINK_ROLE" | "SGLINK_BIND_SIGNAL" | "SGLINK_RELAY_TOKEN_TTL_SECS" => {
            Some("   ".to_string())
        }
        _ => None,
    };
    let config = ServerConfig::from_sources(Vec::<String>::new(), env).expect("valid config");
    assert_eq!(config, ServerConfig::default());
}

#[test]
fn invalid_arguments_and_env_values_are_rejected() {
    let cases: &[&[&str]] = &[
        &["--role", "nope"],
        &["--role"],
        &["--bind-signal", "not-an-address"],
        &["--bind-web", "127.0.0.1"],
        &["--bind-admin", "localhost:9588"],
        &["--relay-token-ttl-secs", "0"],
        &["--relay-token-ttl-secs", "abc"],
        &["--relay-pair-timeout-secs", "0"],
        &["--unknown"],
        &["stray-positional"],
    ];
    for case in cases {
        let args: Vec<String> = case.iter().map(|value| (*value).to_string()).collect();
        assert!(
            ServerConfig::from_sources(args, no_env).is_err(),
            "expected an error for {case:?}"
        );
    }

    for key in [
        "SGLINK_ROLE",
        "SGLINK_BIND_SIGNAL",
        "SGLINK_BIND_ADMIN",
        "SGLINK_BIND_WEB",
        "SGLINK_RELAY_TOKEN_TTL_SECS",
        "SGLINK_RELAY_PAIR_TIMEOUT_SECS",
    ] {
        let env = |lookup: &str| (lookup == key).then(|| "nope".to_string());
        assert!(
            ServerConfig::from_sources(Vec::<String>::new(), env).is_err(),
            "expected an error for {key}=nope"
        );
    }
}
