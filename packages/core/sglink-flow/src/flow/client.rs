// SPDX-License-Identifier: AGPL-3.0-or-later
//! [`FlowClient`] 的基础方法：构造、只读访问器、信令收发与关闭。

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use sglink_connect::ConnectReport;
use sglink_link::{RelayClient, Signal, SignalAck, SignalClient};
use tokio::sync::Mutex;

use crate::config::{Endpoint, FlowConfig, ResolvedFlowConfig};
use crate::error::FlowError;
use crate::http::TurnCredentials;

use super::types::{FlowClient, Shared};

impl FlowClient {
    pub(crate) fn from_parts(
        signal: SignalClient,
        relay: RelayClient,
        config: ResolvedFlowConfig,
        device_id: String,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                device_id,
                signal: Mutex::new(signal),
                backlog: Mutex::new(VecDeque::new()),
                slot: Mutex::new(None),
                last_turn_credentials: Mutex::new(None),
                relay_fallback: Mutex::new(None),
            }),
            relay,
            config,
            last_report: None,
            last_relay_fallback: None,
        }
    }

    /// 等价于 [`Endpoint::connect`]。
    pub async fn connect(endpoint: Endpoint) -> Result<Self, FlowError> {
        endpoint.connect().await
    }

    /// 本机已注册的 `device_id`。
    pub fn device_id(&self) -> &str {
        &self.shared.device_id
    }

    /// 信令服务器地址（明文为规范化后的 `host:port`，TLS 为 `wss://host:port`）。
    pub fn server(&self) -> &str {
        &self.config.signal_endpoint
    }

    /// 当前回落配置。
    pub fn config(&self) -> &FlowConfig {
        &self.config.flow
    }

    /// 最近一次 `connect_peer` 的四级回落报告（成功或全部失败）；预检离线 /
    /// 协议错误时为 `None`。
    pub fn last_report(&self) -> Option<&ConnectReport> {
        self.last_report.as_ref()
    }

    /// 最近一次 L3 `auto` 回退时的记录：`Some(原因)` 表示先尝试了 mxpyrd 原生帧但失败，
    /// 随后回退旧 WS `/relay`（成功或失败）；`None` 表示没有发生回退（直接 mxpyrd 成功、
    /// 强制 legacy，或尚未尝试 L3）。成功连接后可用
    /// [`Connection::is_mxpyrd`](crate::connection::Connection::is_mxpyrd) 确认最终
    /// 走的是哪条路径。
    pub fn last_relay_fallback(&self) -> Option<&str> {
        self.last_relay_fallback.as_deref()
    }

    /// 最近一次 L4 尝试从 `/api/turn-credentials` 取到的凭据。
    pub async fn last_turn_credentials(&self) -> Option<TurnCredentials> {
        self.shared.last_turn_credentials.lock().await.clone()
    }

    /// 底层共享的 [`SignalClient`]（高级用法；持锁期间不要再调用本客户端的方法）。
    pub fn signal_client(&self) -> &Mutex<SignalClient> {
        &self.shared.signal
    }

    /// 发送一条自定义 `/ws` 信令（`signal.data` 任意 JSON）。
    pub async fn send_signal(
        &self,
        to: &str,
        data: impl Into<Value>,
    ) -> Result<SignalAck, FlowError> {
        Ok(self
            .shared
            .signal
            .lock()
            .await
            .send_signal(to, data)
            .await?)
    }

    /// 接收下一条 `/ws` 信令（先返回 flow backlog 中暂存的信令）。
    pub async fn recv_signal(&self) -> Result<Option<Signal>, FlowError> {
        Ok(self.shared.next_signal().await?)
    }

    /// 带超时地接收下一条 `/ws` 信令。
    pub async fn recv_signal_timeout(
        &self,
        timeout: Duration,
    ) -> Result<Option<Signal>, FlowError> {
        tokio::time::timeout(timeout, self.recv_signal())
            .await
            .map_err(|_| FlowError::Timeout {
                operation: "signal recv",
                elapsed: timeout,
            })?
    }

    /// 关闭 `/ws` 信令连接（幂等）；未取走的连接句柄也会被关闭。
    ///
    /// 已建立的 [`Connection`](crate::connection::Connection) 独立于信令连接，
    /// 需要单独 `close().await`。
    pub async fn close(&mut self) -> Result<(), FlowError> {
        let pending = self.shared.slot.lock().await.take();
        if let Some(mut connection) = pending {
            let _ = connection.close().await;
        }
        self.shared.signal.lock().await.close().await?;
        Ok(())
    }
}
