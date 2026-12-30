// SPDX-License-Identifier: AGPL-3.0-or-later
//! L3 自研 TCP 中继客户端：token 签发与 WebSocket `/relay` 配对。
//!
//! Wire flow (see `docs/deploy/连接与端口方案-v7-四级回落.md`, L3):
//!
//! 1. 一侧在 sglink-server 9585 上调用 `POST /api/relay-token`
//!    （[`RelayClient::request_token`]），并把返回的
//!    [`RelayToken::token`] 与对端共享（例如经 `/ws`
//!    信令通道）。
//! 2. 双方打开 `ws://<host>:9585/relay?token=<token>`
//!    （[`RelayClient::connect_with_token`]，或想要同时请求新 token 的
//!    一侧用 [`RelayClient::connect`]）。
//! 3. 服务端把两条 WebSocket 配对，并原样转发帧。本
//!    客户端把每条 [`LinkMessage`] 作为一条二进制 WebSocket 帧，用
//!    [`LinkMessage::to_frame`] 编码发送；入站二进制帧用
//!    [`LinkMessage::from_frame`] 解码。
//!
//! 服务端不发送 "ready" 帧：第一个客户端的 WebSocket
//! 升级在第二个客户端到来之前就已成功，第二个客户端的
//! 升级在配对时完成。第一个客户端等待期间发送的帧
//! 由服务端缓冲，等对端出现后转发。

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use sglink_interconnect::channel::LinkMessage;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::error::LinkError;
use crate::tls;

/// `POST /api/relay-token` 的默认超时。
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(5);
/// `/relay` 的 TCP 连接 + WebSocket 升级默认超时。
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// `POST /api/relay-token` 的成功响应。
///
/// 字段名与 sglink-server 发出的 JSON 一致（`token`、`relay_path`、
/// `expires_in_secs`、`pair_timeout_secs`、`device_id`）。服务端的 `ok`
/// 标记由 HTTP 200 状态隐含。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayToken {
    /// 一次性配对 token（sglink-server 发出的 32 个十六进制字符）。
    pub token: String,
    /// 在中继监听器上使用的路径：`/relay?token=<token>`。
    pub relay_path: String,
    /// 第一个客户端连接时 token 保持有效的秒数。
    pub expires_in_secs: u64,
    /// 第一个客户端等待第二个客户端配对的秒数。
    pub pair_timeout_secs: u64,
    /// 从 token 请求回显的设备 ID（请求时提供才有）。
    #[serde(default)]
    pub device_id: Option<String>,
}

impl fmt::Debug for RelayToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 不要打印 token，也不要打印内嵌它的路径。
        formatter
            .debug_struct("RelayToken")
            .field("token", &"<redacted>")
            .field("relay_path", &"<redacted>")
            .field("expires_in_secs", &self.expires_in_secs)
            .field("pair_timeout_secs", &self.pair_timeout_secs)
            .field("device_id", &self.device_id)
            .finish()
    }
}

/// sglink-server 9585 监听上的 L3 自研 TCP 中继客户端。
///
/// 端点是一个普通的 `host:port` authority（端口必填），或
/// 同一个 authority 带 `http://` / `https://` / `ws://` / `wss://`
/// 前缀。`https://` 与 `wss://` 都选择 TLS：token 请求用
/// `https://`，`/relay` WebSocket 用 `wss://`。根证书来自
/// 系统证书库，外加可选的 `SGLINK_TLS_EXTRA_CA` PEM 文件（或
/// 显式的 [`RelayClient::with_tls_extra_ca`] 路径）。
#[derive(Debug, Clone)]
pub struct RelayClient {
    endpoint: String,
    authority: String,
    tls: bool,
    tls_extra_ca: Option<PathBuf>,
    device_id: Option<String>,
    http_timeout: Duration,
    connect_timeout: Duration,
}

impl RelayClient {
    /// 为 `endpoint` 创建客户端，例如 `127.0.0.1:9585`、
    /// `http://127.0.0.1:9585`、`ws://relay.example.com:9585`、
    /// `wss://relay.example.com:9585` 或 `https://relay.example.com:9585`。
    /// TLS scheme 会被规范化为 `wss://` 形式的 [`RelayClient::endpoint`]。
    ///
    /// # 错误
    ///
    /// 字符串没有可用的主机与端口、带路径/查询串，或使用了不支持的
    /// scheme 时返回 [`LinkError::Endpoint`]。
    pub fn new(endpoint: impl AsRef<str>) -> Result<Self, LinkError> {
        let parsed = parse_endpoint(endpoint.as_ref())?;
        Ok(Self {
            endpoint: parsed.normalized(),
            authority: parsed.authority,
            tls: parsed.tls,
            tls_extra_ca: None,
            device_id: None,
            http_timeout: DEFAULT_HTTP_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        })
    }

    /// 从已经解析好的 socket 地址创建客户端。
    pub fn from_addr(addr: SocketAddr) -> Self {
        let authority = addr.to_string();
        Self {
            endpoint: authority.clone(),
            authority,
            tls: false,
            tls_extra_ca: None,
            device_id: None,
            http_timeout: DEFAULT_HTTP_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        }
    }

    /// 为 TLS 连接使用指定的额外受信任根证书 PEM 文件（在
    /// 系统根证书之外）。优先于
    /// `SGLINK_TLS_EXTRA_CA`。
    pub fn with_tls_extra_ca(mut self, path: impl Into<PathBuf>) -> Self {
        self.tls_extra_ca = Some(path.into());
        self
    }

    /// 本端点是否选择 TLS（`wss://` / `https://`）。
    pub fn is_tls(&self) -> bool {
        self.tls
    }

    /// 在 `/api/relay-token` 请求体中携带 `device_id`。服务端
    /// 会校验并回显它；不会把 token 绑定到该设备。
    pub fn with_device_id(mut self, device_id: impl Into<String>) -> Self {
        self.device_id = Some(device_id.into());
        self
    }

    /// 覆盖 `POST /api/relay-token` 的超时（默认 5 秒）。
    pub fn with_http_timeout(mut self, timeout: Duration) -> Self {
        self.http_timeout = timeout;
        self
    }

    /// 覆盖 `/relay` 的 TCP 连接 + WebSocket 升级超时
    /// （默认 10 秒）。
    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// 规范化后的端点：明文为 `host:port`，选中 TLS 时为
    /// `wss://host:port`。
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// 用 `POST /api/relay-token` 请求一个全新的单次使用 relay token。
    ///
    /// 通过信令把返回的 token 与对端共享；之后双方都用同一个值
    /// 调用 [`RelayClient::connect_with_token`]。
    ///
    /// # 错误
    ///
    /// 传输失败时返回 [`LinkError::Http`] / [`LinkError::Timeout`]；
    /// 非 200 回复（例如被拒绝的 `device_id`）时返回 [`LinkError::TokenHttp`]；
    /// 正文格式错误时返回 [`LinkError::TokenResponse`]。
    pub async fn request_token(&self) -> Result<RelayToken, LinkError> {
        let body = match &self.device_id {
            Some(device_id) => serde_json::json!({ "device_id": device_id }).to_string(),
            None => "{}".to_string(),
        };
        let request = format!(
            "POST /api/relay-token HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            self.authority,
            body.len(),
            body
        );
        let exchange = async {
            let mut stream =
                tls::connect_stream(&self.authority, self.tls, self.tls_extra_ca.as_deref())
                    .await
                    .map_err(|error| {
                        if self.tls {
                            LinkError::Tls(error.to_string())
                        } else {
                            LinkError::Http(error.to_string())
                        }
                    })?;
            stream
                .write_all(request.as_bytes())
                .await
                .map_err(|error| LinkError::Http(format!("write token request: {error}")))?;
            stream
                .flush()
                .await
                .map_err(|error| LinkError::Http(format!("flush token request: {error}")))?;
            let mut response = Vec::new();
            stream
                .read_to_end(&mut response)
                .await
                .map_err(|error| LinkError::Http(format!("read token response: {error}")))?;
            Ok::<Vec<u8>, LinkError>(response)
        };
        let response = tokio::time::timeout(self.http_timeout, exchange)
            .await
            .map_err(|_| LinkError::Timeout {
                operation: "relay token request",
                elapsed: self.http_timeout,
            })??;
        parse_token_response(&response)
    }

    /// 请求一个新 token，并立即用它
    /// 打开 `/relay` WebSocket。
    ///
    /// 这是签发 token 那一侧的便捷路径；token 通过
    /// [`RelayConnection::token`] 保留下来，以便在对端调用
    /// [`RelayClient::connect_with_token`] 之前与对端
    /// 共享。
    ///
    /// # 错误
    ///
    /// [`RelayClient::request_token`] 可能返回的一切错误，再加上
    /// [`RelayClient::connect_with_token`] 的 WebSocket 错误。
    pub async fn connect(&self) -> Result<RelayConnection, LinkError> {
        let token = self.request_token().await?;
        let path = normalize_relay_path(&token.relay_path);
        let mut connection = self.open(&path).await?;
        connection.token = Some(token);
        Ok(connection)
    }

    /// 用从别处得到的 token（信令、共享 token 槽位、测试）打开
    /// `ws://<endpoint>/relay?token=<token>`。
    ///
    /// WebSocket 升级完成就返回。对第一个
    /// 客户端，这发生在对端到来之前；对第二个客户端，
    /// 发生在服务端把两条 socket 配对时。服务端拒绝
    /// （未知/过期/超时的 token）稍后作为文本错误帧到达，由
    /// [`RelayConnection::recv_message`] /
    /// [`RelayConnection::recv_raw`] 以 [`LinkError::Relay`] 暴露。
    ///
    /// # 错误
    ///
    /// TCP 连接 + 升级超过配置的连接超时时返回 [`LinkError::Timeout`]；
    /// 传输或握手失败（包括空 token 导致的 HTTP 400）时返回
    /// [`LinkError::WebSocket`]。
    pub async fn connect_with_token(&self, token: &str) -> Result<RelayConnection, LinkError> {
        let path = format!("/relay?token={}", encode_query_value(token));
        self.open(&path).await
    }

    async fn open(&self, relay_path: &str) -> Result<RelayConnection, LinkError> {
        let scheme = if self.tls { "wss" } else { "ws" };
        let url = format!("{scheme}://{}{relay_path}", self.authority);
        let upgrade = tls::connect_websocket(&url, self.tls, self.tls_extra_ca.as_deref());
        let stream = tokio::time::timeout(self.connect_timeout, upgrade)
            .await
            .map_err(|_| LinkError::Timeout {
                operation: "relay websocket connect",
                elapsed: self.connect_timeout,
            })??;
        Ok(RelayConnection {
            // 把 WebSocket 流装箱：`MaybeTlsStream` 的 TLS 变体很大，
            // 保持 `RelayConnection` 小巧，才能让 `sglink-flow` 的
            // `Connection` 这类下游枚举保持紧凑。
            stream: Box::new(stream),
            relay_path: relay_path.to_string(),
            token: None,
            closed: false,
        })
    }
}

/// 一条承载 [`LinkMessage`] 帧的已配对 `/relay` WebSocket。
///
/// 二进制 WebSocket 帧就是 `LinkMessage` 的线路格式
/// （`uleb128(len) || CBOR`，由 [`LinkMessage::to_frame`] 产生）；调用方
/// 想自行掌控分帧时，用 [`RelayConnection::send_raw`] /
/// [`RelayConnection::recv_raw`]。文本帧保留给来自 sglink-server 的中继
/// 错误帧。
pub struct RelayConnection {
    stream: Box<WebSocketStream<MaybeTlsStream<TcpStream>>>,
    relay_path: String,
    token: Option<RelayToken>,
    closed: bool,
}

impl fmt::Debug for RelayConnection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 绝不打印 relay 路径：它内嵌了一次性 token。
        formatter
            .debug_struct("RelayConnection")
            .field("closed", &self.closed)
            .field("has_token", &self.token.is_some())
            .finish_non_exhaustive()
    }
}

impl RelayConnection {
    /// 打开本连接时使用的 relay 路径（含 `?token=...`）。
    pub fn relay_path(&self) -> &str {
        &self.relay_path
    }

    /// 若本连接是由 [`RelayClient::connect`] 打开的，则为它取得的
    /// token。用 [`RelayClient::connect_with_token`] 打开的连接
    /// 不保留 token。
    pub fn token(&self) -> Option<&RelayToken> {
        self.token.as_ref()
    }

    /// 连接是否已被本地或对端关闭。
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// 用 [`LinkMessage::to_frame`] 编码 `message`，并作为一条
    /// 二进制 WebSocket 帧发送。
    ///
    /// # 错误
    ///
    /// 编码失败时返回 [`LinkError::Frame`]；[`RelayConnection::close`] 之后
    /// 或收到 Close 之后返回 [`LinkError::Closed`]；
    /// 传输失败时返回 [`LinkError::WebSocket`]。
    pub async fn send_message(&mut self, message: &LinkMessage) -> Result<(), LinkError> {
        let frame = message.to_frame()?;
        self.send_raw(&frame).await
    }

    /// 发送一条原始二进制 WebSocket 帧。中继服务端把
    /// payload 原样转发给已配对的对端。
    ///
    /// # 错误
    ///
    /// 连接已关闭时返回 [`LinkError::Closed`]，否则返回
    /// [`LinkError::WebSocket`]。
    pub async fn send_raw(&mut self, payload: &[u8]) -> Result<(), LinkError> {
        if self.closed {
            return Err(LinkError::Closed);
        }
        self.stream
            .send(WsMessage::Binary(payload.to_vec().into()))
            .await?;
        Ok(())
    }

    /// 接收下一条原始二进制 WebSocket 帧；对端关闭了中继会话时
    /// 返回 `Ok(None)`。
    ///
    /// Ping/Pong 控制帧由 WebSocket 栈处理并
    /// 跳过。文本帧被解释为中继错误 JSON 帧，
    /// 以 [`LinkError::Relay`] 返回；其它文本则返回
    /// [`LinkError::UnexpectedText`]。
    ///
    /// # 错误
    ///
    /// 服务端错误文本帧返回 [`LinkError::Relay`] / [`LinkError::UnexpectedText`]，
    /// 传输失败返回 [`LinkError::WebSocket`]。
    pub async fn recv_raw(&mut self) -> Result<Option<Vec<u8>>, LinkError> {
        match self.next_incoming().await? {
            Some(Incoming::Binary(payload)) => Ok(Some(payload)),
            Some(Incoming::Text(text)) => Err(relay_error_from_text(text)),
            None => Ok(None),
        }
    }

    /// 接收一条二进制帧，并用 [`LinkMessage::from_frame`] 解码。
    ///
    /// 干净关闭（Close 帧或流结束）时返回 `Ok(None)`，因此
    /// 调用方可以把中继会话结束当作正常事件处理。
    ///
    /// # 错误
    ///
    /// `LinkMessage` 字节格式错误时返回 [`LinkError::Frame`]；
    /// 服务端错误帧返回 [`LinkError::Relay`]；
    /// 传输失败返回 [`LinkError::WebSocket`]。
    pub async fn recv_message(&mut self) -> Result<Option<LinkMessage>, LinkError> {
        let Some(frame) = self.recv_raw().await? else {
            return Ok(None);
        };
        Ok(Some(LinkMessage::from_frame(&frame)?))
    }

    /// 发送一个 WebSocket Close 帧。多次调用，或在对端
    /// 已经关闭之后调用，都是空操作。
    ///
    /// # 错误
    ///
    /// Close 帧无法写出时返回 [`LinkError::WebSocket`]。
    pub async fn close(&mut self) -> Result<(), LinkError> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        WebSocketStream::close(&mut self.stream, None).await?;
        Ok(())
    }

    async fn next_incoming(&mut self) -> Result<Option<Incoming>, LinkError> {
        loop {
            let message = match self.stream.next().await {
                None => {
                    self.closed = true;
                    return Ok(None);
                }
                Some(Ok(message)) => message,
                Some(Err(error)) => {
                    self.closed = true;
                    return Err(error.into());
                }
            };
            match message {
                WsMessage::Binary(payload) => {
                    return Ok(Some(Incoming::Binary(payload.to_vec())));
                }
                WsMessage::Text(text) => {
                    return Ok(Some(Incoming::Text(text.as_str().to_owned())));
                }
                WsMessage::Close(_) => {
                    self.closed = true;
                    return Ok(None);
                }
                WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => {}
            }
        }
    }
}

/// 跳过 WebSocket 控制流量后的一条数据帧。
enum Incoming {
    Binary(Vec<u8>),
    Text(String),
}

/// 解析后的端点：规范化后的 `host:port` authority，以及是否请求了
/// TLS（`https://` / `wss://`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedEndpoint {
    pub(crate) authority: String,
    pub(crate) tls: bool,
}

impl ParsedEndpoint {
    /// 规范端点字符串：明文为 `host:port`，TLS 为
    /// `wss://host:port`。
    pub(crate) fn normalized(&self) -> String {
        if self.tls {
            format!("wss://{}", self.authority)
        } else {
            self.authority.clone()
        }
    }
}

/// 解析 `host:port` authority，可选带 `http://`、
/// `https://`、`ws://` 或 `wss://` 前缀。`https://` 与 `wss://` 都选择 TLS；
/// 明文 scheme 保持 `tls = false`。
///
/// 与 [`crate::signal`] 里的 `/ws` 信令客户端共用，保证两个
/// 端点的解析方式一致。
pub(crate) fn parse_endpoint(input: &str) -> Result<ParsedEndpoint, LinkError> {
    let trimmed = input.trim();
    let (endpoint, tls) = match trimmed.split_once("://") {
        Some((scheme, rest)) => match scheme.to_ascii_lowercase().as_str() {
            "http" | "ws" => (rest, false),
            "https" | "wss" => (rest, true),
            _ => {
                return Err(LinkError::Endpoint {
                    input: trimmed.to_string(),
                    reason: "unsupported scheme; expected http://, https://, ws://, wss:// or host:port",
                });
            }
        },
        None => (trimmed, false),
    };
    let authority = endpoint.trim_end_matches('/');
    if authority.is_empty()
        || authority.contains('/')
        || authority.contains('?')
        || authority.contains('#')
        || authority.chars().any(char::is_whitespace)
    {
        return Err(LinkError::Endpoint {
            input: trimmed.to_string(),
            reason: "expected `host:port` with no path, query or whitespace",
        });
    }
    let Some((host, port)) = authority.rsplit_once(':') else {
        return Err(LinkError::Endpoint {
            input: trimmed.to_string(),
            reason: "missing port; expected `host:port`",
        });
    };
    if host.is_empty() || port.parse::<u16>().is_err() {
        return Err(LinkError::Endpoint {
            input: trimmed.to_string(),
            reason: "invalid host or port; expected `host:port`",
        });
    }
    Ok(ParsedEndpoint {
        authority: authority.to_string(),
        tls,
    })
}

/// 在把服务端提供的 `relay_path` 拼到 `ws://<authority>` 基址之前，
/// 先确保它是绝对路径。
fn normalize_relay_path(relay_path: &str) -> String {
    if relay_path.starts_with('/') {
        relay_path.to_string()
    } else {
        format!("/{relay_path}")
    }
}

/// 对查询值做百分号编码（sglink-server 发出的 token 是十六进制，
/// 会原样通过）。
fn encode_query_value(value: &str) -> String {
    use std::fmt::Write as _;

    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(&mut encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// 解析 `POST /api/relay-token` 的原始 HTTP/1.1 回复。
fn parse_token_response(raw: &[u8]) -> Result<RelayToken, LinkError> {
    let text = std::str::from_utf8(raw)
        .map_err(|error| LinkError::TokenResponse(format!("response is not UTF-8: {error}")))?;
    let (head, body) = text.split_once("\r\n\r\n").ok_or_else(|| {
        LinkError::TokenResponse("malformed HTTP response (no header terminator)".to_string())
    })?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| LinkError::TokenResponse("malformed HTTP status line".to_string()))?;
    if status != 200 {
        return Err(LinkError::TokenHttp {
            status,
            body: body.to_string(),
        });
    }
    serde_json::from_str::<RelayToken>(body)
        .map_err(|error| LinkError::TokenResponse(format!("invalid JSON body ({error}): {body}")))
}

/// 把服务端文本帧转成类型化错误：中继错误 JSON 变成
/// [`LinkError::Relay`]，其余变成 [`LinkError::UnexpectedText`]。
fn relay_error_from_text(text: String) -> LinkError {
    #[derive(Deserialize)]
    struct ErrorFrame {
        #[serde(rename = "type")]
        kind: Option<String>,
        code: Option<String>,
        message: Option<String>,
    }

    if let Ok(frame) = serde_json::from_str::<ErrorFrame>(&text)
        && frame.kind.as_deref() == Some("error")
        && let (Some(code), Some(message)) = (frame.code, frame.message)
    {
        return LinkError::Relay { code, message };
    }
    LinkError::UnexpectedText(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_parsing_normalizes_supported_forms() {
        let parsed = parse_endpoint("127.0.0.1:9585").unwrap();
        assert_eq!(parsed.authority, "127.0.0.1:9585");
        assert!(!parsed.tls);
        assert_eq!(parsed.normalized(), "127.0.0.1:9585");
        assert_eq!(
            parse_endpoint("http://127.0.0.1:9585/").unwrap().authority,
            "127.0.0.1:9585"
        );
        assert_eq!(
            parse_endpoint(" ws://relay.example.com:9585 ")
                .unwrap()
                .authority,
            "relay.example.com:9585"
        );
        assert_eq!(
            parse_endpoint("[::1]:9585").unwrap().authority,
            "[::1]:9585"
        );

        // TLS scheme：https:// 与 wss:// 都设置 tls，并规范化为 wss://。
        for tls_input in [
            "wss://127.0.0.1:9585",
            "https://127.0.0.1:9585",
            "WSS://127.0.0.1:9585/",
            " https://127.0.0.1:9585 ",
        ] {
            let parsed = parse_endpoint(tls_input).unwrap_or_else(|e| panic!("{tls_input:?}: {e}"));
            assert_eq!(parsed.authority, "127.0.0.1:9585", "{tls_input:?}");
            assert!(parsed.tls, "{tls_input:?}");
            assert_eq!(parsed.normalized(), "wss://127.0.0.1:9585", "{tls_input:?}");
        }
        // 明文 scheme 从不选择 TLS。
        for plain_input in [
            "127.0.0.1:9585",
            "http://127.0.0.1:9585",
            "ws://127.0.0.1:9585",
        ] {
            let parsed = parse_endpoint(plain_input).unwrap();
            assert!(!parsed.tls, "{plain_input:?}");
            assert_eq!(parsed.normalized(), "127.0.0.1:9585", "{plain_input:?}");
        }
        for bad in [
            "",
            "127.0.0.1",
            "127.0.0.1:notaport",
            "127.0.0.1:9585/relay",
            "http://127.0.0.1:9585/path",
            "https://127.0.0.1:9585/path",
            "wss://127.0.0.1:9585/relay",
            "ftp://127.0.0.1:9585",
            "relay host:9585",
        ] {
            assert!(parse_endpoint(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn query_values_are_percent_encoded() {
        assert_eq!(encode_query_value("0123abcdef"), "0123abcdef");
        assert_eq!(encode_query_value("a b&c=d/e"), "a%20b%26c%3Dd%2Fe");
    }

    #[test]
    fn token_response_parser_handles_success_and_errors() {
        let ok = concat!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n",
            r#"{"ok":true,"token":"abc123","relay_path":"/relay?token=abc123","expires_in_secs":30,"pair_timeout_secs":15,"device_id":null}"#
        );
        let token = parse_token_response(ok.as_bytes()).unwrap();
        assert_eq!(token.token, "abc123");
        assert_eq!(token.relay_path, "/relay?token=abc123");
        assert_eq!(token.expires_in_secs, 30);
        assert_eq!(token.pair_timeout_secs, 15);
        assert_eq!(token.device_id, None);

        let bad_request = concat!(
            "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\n\r\n",
            r#"{"ok":false,"error":"invalid_request","message":"device_id must not be empty"}"#
        );
        match parse_token_response(bad_request.as_bytes()).unwrap_err() {
            LinkError::TokenHttp { status, body } => {
                assert_eq!(status, 400);
                assert!(body.contains("invalid_request"));
            }
            other => panic!("unexpected error: {other:?}"),
        }

        assert!(matches!(
            parse_token_response(b"HTTP/1.1 200 OK\r\n\r\nnot json").unwrap_err(),
            LinkError::TokenResponse(_)
        ));
        assert!(matches!(
            parse_token_response(b"garbage").unwrap_err(),
            LinkError::TokenResponse(_)
        ));
    }

    #[test]
    fn relay_error_frames_are_typed() {
        let error = relay_error_from_text(
            r#"{"type":"error","code":"relay_pair_timeout","message":"no second client"}"#
                .to_string(),
        );
        assert_eq!(error.relay_code(), Some("relay_pair_timeout"));
        assert!(matches!(
            relay_error_from_text("plain text".to_string()),
            LinkError::UnexpectedText(_)
        ));
        assert!(matches!(
            relay_error_from_text(r#"{"type":"other","code":"x","message":"y"}"#.to_string()),
            LinkError::UnexpectedText(_)
        ));
    }

    #[test]
    fn relay_paths_are_made_absolute() {
        assert_eq!(normalize_relay_path("/relay?token=a"), "/relay?token=a");
        assert_eq!(normalize_relay_path("relay?token=a"), "/relay?token=a");
    }
}
