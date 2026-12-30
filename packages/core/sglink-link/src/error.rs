// SPDX-License-Identifier: AGPL-3.0-or-later
//! 中继客户端、它的连接、信令客户端与认证辅助函数共用的
//! 错误类型。

use std::time::Duration;

use thiserror::Error;

/// 请求中继 token、打开 `/relay` WebSocket 并在其上交换帧，
/// 或使用 `/ws` 信令客户端时可能出现的
/// 任何错误。
#[derive(Debug, Error)]
pub enum LinkError {
    /// 中继端点字符串不是可用的 `host:port` / `http://` /
    /// `https://` / `ws://` / `wss://` 基址。
    #[error("invalid relay endpoint {input:?}: {reason}")]
    Endpoint {
        /// 调用方提供的端点字符串。
        input: String,
        /// 它被拒绝的原因。
        reason: &'static str,
    },
    /// 与 `POST /api/relay-token` 通信时的传输层失败。
    #[error("relay token request failed: {0}")]
    Http(String),
    /// 与 `https://` / `wss://` 端点通信时的 TLS 建立或握手失败
    /// （例如不受信任的证书，或缺少
    /// `SGLINK_TLS_EXTRA_CA` 文件）。
    #[error("TLS error: {0}")]
    Tls(String),
    /// `POST /api/relay-token` 返回了非 200 状态。
    #[error("relay token request returned HTTP {status}: {body}")]
    TokenHttp {
        /// HTTP 状态码。
        status: u16,
        /// 原始响应正文（sglink-server 返回的 JSON 错误载荷）。
        body: String,
    },
    /// `POST /api/relay-token` 返回的不是预期的 JSON。
    #[error("invalid relay token response: {0}")]
    TokenResponse(String),
    /// 某个 HTTP / WebSocket 步骤超过了配置的超时时间。
    #[error("relay {operation} timed out after {elapsed:?}")]
    Timeout {
        /// 是哪个步骤超时。
        operation: &'static str,
        /// 经过的超时时间。
        elapsed: Duration,
    },
    /// WebSocket 传输或握手错误（包括非 101 的 HTTP 响应，
    /// 例如 `400 missing_token` 响应）。
    #[error("websocket error: {0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),
    /// 中继服务器用 JSON 错误文本帧拒绝了会话
    /// （`relay_token_invalid`、`relay_token_expired`、`relay_pair_timeout`）。
    #[error("relay error `{code}`: {message}")]
    Relay {
        /// 服务端返回的机器可读错误码。
        code: String,
        /// 服务端返回的人类可读说明。
        message: String,
    },
    /// 收到了不是中继错误 JSON 对象的文本帧。已配对的中继
    /// 流量是二进制；文本仅保留给服务端错误帧。
    #[error("unexpected text frame on relay: {0}")]
    UnexpectedText(String),
    /// `LinkMessage::to_frame` / `LinkMessage::from_frame` 失败。
    #[error("link frame error: {0}")]
    Frame(#[from] sglink_interconnect::channel::ChannelError),
    /// 对端没有遵循预期的握手消息顺序，或在握手完成
    /// 之前就关闭了连接。
    #[error("protocol error: {0}")]
    Protocol(String),
    /// 连接码挑战-响应认证失败。
    #[error("authentication failed: {0}")]
    Auth(#[from] sglink_identity::AuthError),
    /// 连接已被本地（或对端）关闭，不能再
    /// 发送帧。
    #[error("relay connection is closed")]
    Closed,
    /// sglink-server 用错误帧（`type: "error"`）回应了 `/ws` 信令请求，
    /// 例如 `device_not_found`（lookup）、
    /// `device_offline`（signal）、`not_registered` 或 `invalid_request`。
    #[error("signaling error `{code}`: {message}")]
    Signal {
        /// 服务端返回的机器可读错误码。
        code: String,
        /// 服务端返回的人类可读说明。
        message: String,
    },
    /// 信令 WebSocket 已被本地关闭（或被服务端关闭，
    /// 或分发器任务已结束），不能再承载请求。
    #[error("signaling connection is closed")]
    SignalClosed,
    /// 服务端发送了客户端无法解析的 `/ws` 帧，或发送了
    /// 与待处理请求不匹配的回复（例如 `ack`
    /// 对应的是另一个 `op`）。
    #[error("signaling protocol error: {0}")]
    SignalProtocol(String),
}

impl From<crate::tls::TlsError> for LinkError {
    fn from(error: crate::tls::TlsError) -> Self {
        Self::Tls(error.to_string())
    }
}

impl LinkError {
    /// 当失败是 `Relay` 错误帧时，中继服务器的错误码
    /// （`relay_token_invalid`、`relay_token_expired`、
    /// `relay_pair_timeout`）。
    pub fn relay_code(&self) -> Option<&str> {
        match self {
            Self::Relay { code, .. } => Some(code),
            _ => None,
        }
    }

    /// 当失败是 `Signal` 错误帧时，sglink-server `/ws` 的信令错误码
    /// （`device_not_found`、`device_offline`、
    /// `not_registered`、`invalid_request`、`invalid_json`、`unknown_type`、
    /// `unsupported_binary`）。
    pub fn signal_code(&self) -> Option<&str> {
        match self {
            Self::Signal { code, .. } => Some(code),
            _ => None,
        }
    }
}
