// SPDX-License-Identifier: AGPL-3.0-or-later
//! 回落执行器：可注入的 [`Probe`] trait、逐级超时尝试与报告生成。

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio::time::{Instant, timeout};

use crate::config::ConnectConfig;
use crate::level::Level;
use crate::report::{AttemptOutcome, AttemptRecord, ConnectReport};

/// 单级探针返回的错误（仅用于记录与展示，不影响是否降级）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ProbeError(String);

impl ProbeError {
    /// 用错误信息构造。
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// 错误信息。
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl From<String> for ProbeError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

impl From<&str> for ProbeError {
    fn from(message: &str) -> Self {
        Self(message.to_owned())
    }
}

/// 单级探针的结果：`Ok(())` 表示该级连接已建立。
pub type ProbeResult = Result<(), ProbeError>;

/// 探针返回的 future（装箱以便 trait 对象化，并保证可跨线程）。
pub type ProbeFuture<'a> = Pin<Box<dyn Future<Output = ProbeResult> + Send + 'a>>;

/// 单级连接探针：由调用方注入真实连接实现，测试注入假实现。
///
/// 引擎尝试某一级时调用 [`Probe::probe`]，并用该级超时包住返回的 future；
/// 超时后 future 被丢弃（取消）。返回 `Ok(())` 表示连接已建立，`Err(_)` 表示失败，
/// 两者都会记录到 [`ConnectReport`] 中。
///
/// 为方便测试与简单场景，所有
/// `Fn(Level) -> Future<Output = ProbeResult> + Send + 'static` 的闭包/函数都自动实现本 trait：
///
/// ```
/// use sglink_connect::{Level, Probe, ProbeError};
///
/// let probe = |level: Level| async move {
///     if level == Level::LanDirect {
///         Ok(())
///     } else {
///         Err(ProbeError::new("skip"))
///     }
/// };
/// let _: &dyn Probe = &probe;
/// ```
///
/// 本 trait 要求 `Sync`，因此 `connect` future 在 `P: Sync` 时也是 `Send` 的，
/// 可以放进 `tokio::spawn`。
pub trait Probe: Sync {
    /// 尝试在 `level` 建立连接。
    fn probe(&self, level: Level) -> ProbeFuture<'_>;
}

impl<F, Fut> Probe for F
where
    F: Fn(Level) -> Fut + Sync,
    Fut: Future<Output = ProbeResult> + Send + 'static,
{
    fn probe(&self, level: Level) -> ProbeFuture<'_> {
        Box::pin(self(level))
    }
}

/// 按配置依次尝试各层级，返回完整报告。
///
/// 从 [`ConnectConfig::plan`] 的第一级开始；任一级成功立即停止；失败或超时则继续下一级；
/// 全部失败时 `final_level` 为 `None`。每次调用都重新从计划首级开始（默认 L1），
/// 不保留上一次尝试位置，因此可直接用于断开后的重连。
///
/// 必须在 tokio 运行时内调用（内部使用 [`tokio::time::timeout`]）。
pub async fn connect_with<P>(probe: &P, config: &ConnectConfig) -> ConnectReport
where
    P: Probe + ?Sized,
{
    let started = Instant::now();
    let plan = config.plan();
    let mut attempts = Vec::with_capacity(plan.len());
    let mut final_level = None;

    for level in plan {
        let timeout_duration = config.timeout_for(level);
        let attempt_started = Instant::now();
        // 把探针 future 的创建也包进超时内：手动实现的 `Probe` 若在 `probe()` 里做同步准备，
        // 这段耗时同样受该级超时约束。
        let attempt = async { probe.probe(level).await };
        let (outcome, detail) = match timeout(timeout_duration, attempt).await {
            Ok(Ok(())) => (AttemptOutcome::Succeeded, None),
            Ok(Err(error)) => (AttemptOutcome::Failed, Some(error.to_string())),
            Err(_elapsed) => (
                AttemptOutcome::TimedOut,
                Some(format!("超时（{} ms）", millis(timeout_duration))),
            ),
        };
        let record = AttemptRecord {
            level,
            outcome,
            elapsed_ms: millis(attempt_started.elapsed()),
            detail,
        };
        let succeeded = record.is_success();
        attempts.push(record);
        if succeeded {
            final_level = Some(level);
            break;
        }
    }

    ConnectReport {
        attempts,
        final_level,
        elapsed_ms: millis(started.elapsed()),
    }
}

/// 把 `Duration` 转成毫秒（`u64`，溢出时饱和）。
fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
