// SPDX-License-Identifier: AGPL-3.0-or-later
//! L3 中继客户端与 `sglink-connect` 回落引擎之间的适配器。
//!
//! [`TcpRelayProbe`] 实现 [`sglink_connect::Probe`]：引擎会对计划中的每个
//! 层级调用它，非 L3 层级立即失败，
//! 对 [`Level::TcpRelay`] 则打开中继 WebSocket。建立好的
//! [`RelayConnection`] 存放于一个共享槽位，调用方在引擎报告
//! [`Level::TcpRelay`] 为最终层级后把它取走。

use std::fmt;
use std::sync::Arc;

use sglink_connect::{Level, Probe, ProbeError, ProbeFuture};
use tokio::sync::Mutex;

use crate::relay::{RelayClient, RelayConnection};

/// 建立 L3 自研 TCP 中继连接的 [`Probe`]。
///
/// 双方需要同一个一次性 token：用 [`RelayClient::request_token`] 请求一次，
/// 并把它传给两个 probe（生产中它经 `/ws`
/// 信令通道共享）。
pub struct TcpRelayProbe {
    client: RelayClient,
    token: String,
    connection: Arc<Mutex<Option<RelayConnection>>>,
}

impl fmt::Debug for TcpRelayProbe {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 不要打印 token。
        formatter
            .debug_struct("TcpRelayProbe")
            .field("client", &self.client)
            .field(
                "has_connection",
                &self
                    .connection
                    .try_lock()
                    .map(|guard| guard.is_some())
                    .unwrap_or(false),
            )
            .finish_non_exhaustive()
    }
}

impl TcpRelayProbe {
    /// 构造一个在请求 [`Level::TcpRelay`] 时用 `token`
    /// 进行连接的 probe。
    pub fn new(client: RelayClient, token: impl Into<String>) -> Self {
        Self {
            client,
            token: token.into(),
            connection: Arc::new(Mutex::new(None)),
        }
    }

    /// 用于接收已建立连接的共享槽位。
    pub fn connection_slot(&self) -> Arc<Mutex<Option<RelayConnection>>> {
        Arc::clone(&self.connection)
    }

    /// 取出最近一次成功 probe 建立的连接（若有）。
    pub async fn take_connection(&self) -> Option<RelayConnection> {
        self.connection.lock().await.take()
    }
}

impl Probe for TcpRelayProbe {
    fn probe(&self, level: Level) -> ProbeFuture<'_> {
        Box::pin(async move {
            if level != Level::TcpRelay {
                return Err(ProbeError::new(format!(
                    "TcpRelayProbe only handles the TCP relay level (got {level})"
                )));
            }
            let connection = self
                .client
                .connect_with_token(&self.token)
                .await
                .map_err(|error| ProbeError::new(error.to_string()))?;
            *self.connection.lock().await = Some(connection);
            Ok(())
        })
    }
}
