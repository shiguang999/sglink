// SPDX-License-Identifier: AGPL-3.0-or-later
//! 最小 HTTP/1.1 POST 客户端：只用于 `POST /api/turn-credentials`。
//!
//! `sglink-link` 的 token HTTP 辅助函数是私有的，本 crate 按需自带一份更小的实现，
//! 不引入 `reqwest` / `hyper`。支持 `http://` 与 `https://`：明文直接用
//! `tokio::net::TcpStream`，TLS 复用 `sglink_link::tls::connect_stream`
//! （rustls 系统 roots + 可选 `SGLINK_TLS_EXTRA_CA` / `FlowConfig::with_tls_extra_ca`）。
//! 响应支持 `Content-Length`、`Transfer-Encoding: chunked` 与连接关闭三种结束方式。

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::error::FlowError;

/// `POST /api/turn-credentials` 的成功响应（coturn REST 临时凭据）。
///
/// 与 sglink-server README §6 的 JSON 对齐：`username` / `password` / `urls` /
/// `ttl` / `expires_at`；`ok` 等额外字段被忽略。
///
/// `Debug` 对 `password` 打码（与 `sglink-link` 对 relay token 的处理一致）；
/// 字段本身是公开的（要交给 `RtcConfig`），请勿写进日志。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnCredentials {
    /// TURN 长期凭据用户名（`<expires_at>:<name>`）。
    pub username: String,
    /// TURN 长期凭据密码（`base64(HMAC-SHA1(secret, username))`）。
    pub password: String,
    /// 服务端配置的 TURN URL 列表（可能不含主机，例如 `turn:9585?transport=udp`）。
    #[serde(default)]
    pub urls: Vec<String>,
    /// 凭据有效期（秒）。
    #[serde(default)]
    pub ttl: Option<u64>,
    /// 过期时间（Unix 秒）。
    #[serde(default)]
    pub expires_at: Option<u64>,
}

impl std::fmt::Debug for TurnCredentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TurnCredentials")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("urls", &self.urls)
            .field("ttl", &self.ttl)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// 解析后的 TURN 凭据 HTTP URL。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedHttpUrl {
    pub(crate) authority: String,
    pub(crate) path: String,
    pub(crate) tls: bool,
}

/// 把 `http(s)://host:port/path` 拆成 authority / path / tls；拒绝其它 scheme 与缺主机。
pub(crate) fn parse_http_url(url: &str) -> Result<ParsedHttpUrl, FlowError> {
    let trimmed = url.trim();
    let (scheme, rest) = trimmed.split_once("://").ok_or_else(|| {
        FlowError::Protocol(format!(
            "unsupported URL `{url}`: expected http:// or https:// for TURN credentials"
        ))
    })?;
    let tls = match scheme.to_ascii_lowercase().as_str() {
        "http" => false,
        "https" => true,
        _ => {
            return Err(FlowError::Protocol(format!(
                "unsupported URL `{url}`: expected http:// or https:// for TURN credentials"
            )));
        }
    };
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() || authority.chars().any(char::is_whitespace) {
        return Err(FlowError::Protocol(format!(
            "invalid HTTP URL `{url}`: missing host:port"
        )));
    }
    Ok(ParsedHttpUrl {
        authority: authority.to_string(),
        path,
        tls,
    })
}

/// 发送一个 JSON POST 并返回 `(status, body)`。
pub(crate) async fn post_json(
    url: &str,
    body: &serde_json::Value,
    timeout: Duration,
    tls_extra_ca: Option<&Path>,
) -> Result<(u16, String), FlowError> {
    let parsed = parse_http_url(url)?;
    let payload = serde_json::to_vec(body)
        .map_err(|error| FlowError::Protocol(format!("encode request body: {error}")))?;
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        parsed.path,
        parsed.authority,
        payload.len()
    );

    let exchange = async {
        let mut stream: Box<dyn sglink_link::tls::AsyncStream> = if parsed.tls {
            sglink_link::tls::connect_stream(&parsed.authority, true, tls_extra_ca)
                .await
                .map_err(|error| FlowError::Tls(error.to_string()))?
        } else {
            Box::new(TcpStream::connect(&parsed.authority).await?)
        };
        stream.write_all(request.as_bytes()).await?;
        stream.write_all(&payload).await?;
        stream.flush().await?;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;
        Ok::<Vec<u8>, FlowError>(raw)
    };
    let raw = tokio::time::timeout(timeout, exchange)
        .await
        .map_err(|_| FlowError::Timeout {
            operation: "turn credentials http",
            elapsed: timeout,
        })??;
    parse_http_response(&raw)
}

/// 解析原始 HTTP/1.1 响应，返回 `(status, body)`。
///
/// 只按 `Content-Length` / chunked / 连接关闭读取正文；不做重定向与压缩。
pub(crate) fn parse_http_response(raw: &[u8]) -> Result<(u16, String), FlowError> {
    let header_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| {
            FlowError::TurnResponse("malformed HTTP response (no header terminator)".into())
        })?;
    let head = std::str::from_utf8(&raw[..header_end])
        .map_err(|error| FlowError::TurnResponse(format!("HTTP headers are not UTF-8: {error}")))?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| FlowError::TurnResponse("malformed HTTP status line".into()))?;

    let mut chunked = false;
    let mut content_length: Option<usize> = None;
    for line in head.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        } else if name == "content-length" {
            content_length = value.parse::<usize>().ok();
        }
    }

    let body_bytes = &raw[header_end + 4..];
    let body = if chunked {
        decode_chunked(body_bytes)?
    } else if let Some(length) = content_length {
        if body_bytes.len() < length {
            return Err(FlowError::TurnResponse(format!(
                "truncated HTTP body: expected {length} bytes, got {}",
                body_bytes.len()
            )));
        }
        body_bytes[..length].to_vec()
    } else {
        body_bytes.to_vec()
    };
    let body = String::from_utf8(body)
        .map_err(|error| FlowError::TurnResponse(format!("HTTP body is not UTF-8: {error}")))?;
    Ok((status, body))
}

/// 解 `Transfer-Encoding: chunked` 的正文（忽略 chunk extension 与 trailer）。
fn decode_chunked(mut input: &[u8]) -> Result<Vec<u8>, FlowError> {
    let mut out = Vec::new();
    loop {
        let line_end = input
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| {
                FlowError::TurnResponse("malformed chunked body: missing size line".into())
            })?;
        let size_line = std::str::from_utf8(&input[..line_end]).map_err(|error| {
            FlowError::TurnResponse(format!("chunk size is not UTF-8: {error}"))
        })?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| FlowError::TurnResponse(format!("invalid chunk size `{size_hex}`")))?;
        input = &input[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if input.len() < size + 2 {
            return Err(FlowError::TurnResponse(
                "truncated chunked body: chunk shorter than declared".into(),
            ));
        }
        out.extend_from_slice(&input[..size]);
        if &input[size..size + 2] != b"\r\n" {
            return Err(FlowError::TurnResponse(
                "malformed chunked body: missing CRLF after chunk".into(),
            ));
        }
        input = &input[size + 2..];
    }
}

/// 取 TURN 临时凭据并解析；非 200 返回 [`FlowError::TurnCredentials`]。
pub(crate) async fn fetch_turn_credentials(
    url: &str,
    body: &serde_json::Value,
    timeout: Duration,
    tls_extra_ca: Option<&Path>,
) -> Result<TurnCredentials, FlowError> {
    let (status, body) = post_json(url, body, timeout, tls_extra_ca).await?;
    if status != 200 {
        return Err(FlowError::TurnCredentials { status, body });
    }
    serde_json::from_str::<TurnCredentials>(&body)
        .map_err(|error| FlowError::TurnResponse(format!("invalid JSON body ({error}): {body}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    #[test]
    fn http_url_parser_accepts_http_and_rejects_other_schemes() {
        assert_eq!(
            parse_http_url("http://127.0.0.1:9585/api/turn-credentials").unwrap(),
            ParsedHttpUrl {
                authority: "127.0.0.1:9585".to_string(),
                path: "/api/turn-credentials".to_string(),
                tls: false,
            }
        );
        assert_eq!(
            parse_http_url("http://example.com:9585").unwrap(),
            ParsedHttpUrl {
                authority: "example.com:9585".to_string(),
                path: "/".to_string(),
                tls: false,
            }
        );
        assert_eq!(
            parse_http_url("https://example.com:9585/api/turn-credentials").unwrap(),
            ParsedHttpUrl {
                authority: "example.com:9585".to_string(),
                path: "/api/turn-credentials".to_string(),
                tls: true,
            }
        );
        assert_eq!(
            parse_http_url("HTTPS://example.com:9585").unwrap(),
            ParsedHttpUrl {
                authority: "example.com:9585".to_string(),
                path: "/".to_string(),
                tls: true,
            }
        );
        for bad in [
            "ftp://example.com:9585/api/turn-credentials",
            "example.com:9585/api/turn-credentials",
            "http:///api/turn-credentials",
            "https:///api/turn-credentials",
        ] {
            assert!(
                matches!(parse_http_url(bad), Err(FlowError::Protocol(_))),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn response_parser_handles_content_length_and_status() {
        let body =
            r#"{"ok":true,"username":"u","password":"p","urls":["turn:9585?transport=udp"]}"#;
        let raw = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        let (status, parsed) = parse_http_response(raw.as_bytes()).unwrap();
        assert_eq!(status, 200);
        assert_eq!(parsed, body);

        let error = concat!(
            "HTTP/1.1 503 Service Unavailable\r\ncontent-type: application/json\r\n\r\n",
            r#"{"ok":false,"error":"turn_disabled","message":"TURN secret is not configured"}"#
        );
        let (status, body) = parse_http_response(error.as_bytes()).unwrap();
        assert_eq!(status, 503);
        assert!(body.contains("turn_disabled"));
    }

    #[test]
    fn response_parser_decodes_chunked_bodies() {
        let raw = concat!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
            "5\r\nhello\r\n",
            "6\r\n world\r\n",
            "0\r\n\r\n"
        );
        let (status, body) = parse_http_response(raw.as_bytes()).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, "hello world");
    }

    #[test]
    fn response_parser_rejects_malformed_input() {
        assert!(matches!(
            parse_http_response(b"garbage"),
            Err(FlowError::TurnResponse(_))
        ));
        assert!(matches!(
            parse_http_response(b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nshort"),
            Err(FlowError::TurnResponse(_))
        ));
        assert!(matches!(
            parse_http_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"),
            Err(FlowError::TurnResponse(_))
        ));
    }

    #[test]
    fn turn_credentials_debug_redacts_password() {
        let credentials = credentials_for_test();
        let text = format!("{credentials:?}");
        assert!(text.contains("<redacted>"), "{text}");
        assert!(!text.contains("PCD++NhbVgx17+CEIAyy5f8jVb4="), "{text}");
        assert!(text.contains("1766574600:alice"), "{text}");
    }

    fn credentials_for_test() -> TurnCredentials {
        TurnCredentials {
            username: "1766574600:alice".to_string(),
            password: "PCD++NhbVgx17+CEIAyy5f8jVb4=".to_string(),
            urls: vec!["turn:9585?transport=udp".to_string()],
            ttl: Some(300),
            expires_at: Some(1766574600),
        }
    }

    #[test]
    fn turn_credentials_deserialize_server_shape() {
        let body = r#"{
            "ok": true,
            "username": "1766574600:alice",
            "password": "PCD++NhbVgx17+CEIAyy5f8jVb4=",
            "urls": ["turn:9585?transport=udp"],
            "ttl": 300,
            "expires_at": 1766574600
        }"#;
        let credentials: TurnCredentials = serde_json::from_str(body).unwrap();
        assert_eq!(credentials.username, "1766574600:alice");
        assert_eq!(credentials.password, "PCD++NhbVgx17+CEIAyy5f8jVb4=");
        assert_eq!(credentials.urls, vec!["turn:9585?transport=udp"]);
        assert_eq!(credentials.ttl, Some(300));
        assert_eq!(credentials.expires_at, Some(1766574600));
    }

    // -----------------------------------------------------------------------
    // https:// TURN credentials with a self-signed CA (rcgen + tokio-rustls)
    // -----------------------------------------------------------------------

    struct TestPki {
        _dir: tempfile::TempDir,
        ca_path: std::path::PathBuf,
        server_config: rustls::ServerConfig,
    }

    fn test_pki() -> TestPki {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

        let mut ca_params = CertificateParams::new(Vec::new()).expect("CA params");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "SgLink Flow Test CA");
        let ca_key = KeyPair::generate().expect("CA key");
        let ca_cert = ca_params.self_signed(&ca_key).expect("CA cert");
        let issuer = Issuer::from_params(&ca_params, &ca_key);

        let mut server_params =
            CertificateParams::new(vec!["127.0.0.1".to_string(), "localhost".to_string()])
                .expect("server params");
        server_params
            .distinguished_name
            .push(DnType::CommonName, "127.0.0.1");
        let server_key = KeyPair::generate().expect("server key");
        let server_cert = server_params
            .signed_by(&server_key, &issuer)
            .expect("server cert signed by CA");

        let dir = tempfile::tempdir().expect("tempdir");
        let ca_path = dir.path().join("ca.pem");
        std::fs::write(&ca_path, ca_cert.pem()).expect("write CA PEM");

        let certs = vec![CertificateDer::from(server_cert.der().to_vec())];
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(server_key.serialize_der()));
        #[allow(deprecated)]
        let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
        let server_config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .expect("TLS server config");
        TestPki {
            _dir: dir,
            ca_path,
            server_config,
        }
    }

    /// Start a one-shot HTTPS server that answers `POST /api/turn-credentials`.
    async fn serve_turn_credentials_once(server_config: rustls::ServerConfig) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind TLS HTTP listener");
        let addr = listener.local_addr().expect("local addr");
        let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(server_config));
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept TLS connection");
            let mut tls = acceptor.accept(tcp).await.expect("TLS handshake");
            let mut request = vec![0u8; 8192];
            let read = tls.read(&mut request).await.expect("read request");
            let request = String::from_utf8_lossy(&request[..read]);
            assert!(
                request.starts_with("POST /api/turn-credentials HTTP/1.1\r\n"),
                "unexpected request: {request}"
            );
            assert!(request.contains("\"name\":\"alice\""), "request: {request}");
            let body = r#"{"ok":true,"username":"1766574600:alice","password":"PCD++NhbVgx17+CEIAyy5f8jVb4=","urls":["turn:127.0.0.1:9585?transport=udp"],"ttl":300,"expires_at":1766574600}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            tls.write_all(response.as_bytes())
                .await
                .expect("write response");
            tls.flush().await.expect("flush response");
            let _ = tls.shutdown().await;
        });
        addr
    }

    #[tokio::test]
    async fn https_turn_credentials_succeed_with_extra_ca() {
        let pki = test_pki();
        let addr = serve_turn_credentials_once(pki.server_config).await;
        let url = format!("https://{addr}/api/turn-credentials");
        let credentials = fetch_turn_credentials(
            &url,
            &serde_json::json!({"name": "alice"}),
            Duration::from_secs(5),
            Some(&pki.ca_path),
        )
        .await
        .expect("fetch TURN credentials over https");
        assert_eq!(credentials.username, "1766574600:alice");
        assert_eq!(credentials.password, "PCD++NhbVgx17+CEIAyy5f8jVb4=");
        assert_eq!(credentials.urls, vec!["turn:127.0.0.1:9585?transport=udp"]);
        assert_eq!(credentials.ttl, Some(300));
        assert_eq!(credentials.expires_at, Some(1766574600));
    }

    #[tokio::test]
    async fn https_turn_credentials_reject_an_untrusted_ca() {
        let pki = test_pki();
        let wrong = test_pki();
        let addr = serve_turn_credentials_once(pki.server_config).await;
        let url = format!("https://{addr}/api/turn-credentials");
        let error = fetch_turn_credentials(
            &url,
            &serde_json::json!({"name": "alice"}),
            Duration::from_secs(5),
            Some(&wrong.ca_path),
        )
        .await
        .expect_err("a different CA must not be trusted");
        assert!(
            matches!(error, FlowError::Tls(_)),
            "unexpected error: {error:?}"
        );
    }
}
