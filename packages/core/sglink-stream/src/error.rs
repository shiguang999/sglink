// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sglink-stream` 的错误类型。

use std::time::Duration;

use sglink_audio::AudioError;
use sglink_flow::FlowError;
use sglink_input::InputError;
use sglink_interconnect::channel::ChannelError;
use sglink_media::{CaptureError, MediaError};

/// 屏幕流（媒体帧 + 输入事件）在 flow 连接上传输时的错误。
#[derive(Debug, thiserror::Error)]
pub enum StreamError {
    /// 底层 flow 连接错误（连接关闭、RTC 失败、发送失败等）。
    ///
    /// 接收超时会被映射为 [`StreamError::Timeout`]（见 [`From<FlowError>`]）。
    #[error("flow error: {0}")]
    Flow(FlowError),
    /// `LinkMessage` 帧编解码错误：ULEB128 长度/CBOR 非法，或整帧超过
    /// `sglink-interconnect` 的 256 KiB 上限（`frame too large`）。
    #[error("link frame error: {0}")]
    Frame(#[from] ChannelError),
    /// H.264 编解码错误（`sglink-media`）。
    #[error("media error: {0}")]
    Media(#[from] MediaError),
    /// Opus 编解码错误（`sglink-audio`；会话音频的编码 / 解码、Opus 参数非法等）。
    #[error("audio error: {0}")]
    Audio(#[from] AudioError),
    /// 屏幕采集错误（[`crate::XcapFrameSource`]，`sglink-media::capture`）。
    #[error("capture error: {0}")]
    Capture(#[from] CaptureError),
    /// 输入注入错误（[`sglink_input::InputInjector`]）。
    #[error("input error: {0}")]
    Input(#[from] InputError),
    /// 本地帧源 / 音频源 / 会话配置错误（例如 `TestPatternSource` 的宽高不是正偶数、
    /// `SineToneSource` 的频率越界、`HostSessionConfig.audio` 已启用但未设置音频源）。
    #[error("frame source error: {0}")]
    Source(String),
    /// 收到的内容不符合本 crate 的流协议（非二进制帧、未知 codec 等）。
    #[error("stream protocol error: {0}")]
    Protocol(String),
    /// 等待入站消息超时（`recv_*_timeout` / `next_message_timeout`）。
    #[error("{operation} timed out after {elapsed:?}")]
    Timeout {
        /// 超时的操作（来自 flow 的 `recv_timeout` 或本 crate）。
        operation: &'static str,
        /// 实际等待时长。
        elapsed: Duration,
    },
}

impl From<FlowError> for StreamError {
    fn from(error: FlowError) -> Self {
        match error {
            FlowError::Timeout { operation, elapsed } => Self::Timeout { operation, elapsed },
            other => Self::Flow(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow_timeout_maps_to_stream_timeout() {
        let error = StreamError::from(FlowError::Timeout {
            operation: "connection recv",
            elapsed: Duration::from_millis(250),
        });
        match error {
            StreamError::Timeout { operation, elapsed } => {
                assert_eq!(operation, "connection recv");
                assert_eq!(elapsed, Duration::from_millis(250));
            }
            other => panic!("expected Timeout, got {other:?}"),
        }
    }

    #[test]
    fn protocol_error_display_mentions_stream_protocol() {
        let error = StreamError::Protocol("bad codec".into());
        assert_eq!(error.to_string(), "stream protocol error: bad codec");
    }
}
