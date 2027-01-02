// SPDX-License-Identifier: AGPL-3.0-or-later
//! 统一连接句柄：[`Connection`]（WebRTC DataChannel 的 L2/L4、TCP 中继的 L3 与
//! 局域网直连的 L1）。
//!
//! 各类传输都提供相同的 `send_text` / `send_bytes` / `recv` / `close`：
//!
//! - **RTC（L2 / L4）**：直接映射 DataChannel 的文本/二进制消息；`Message::Text`
//!   对应 `binary == false`，`Message::Bytes` 对应 `binary == true`。
//! - **Relay（L3）**：在 `/relay` 的裸二进制帧上包一个 1 字节标记
//!   （[`RELAY_TEXT_TAG`] = `0x01` / [`RELAY_BYTES_TAG`] = `0x02`），以便统一句柄
//!   仍能区分文本与二进制。首字节不是这两个标记的帧按原始 `Message::Bytes`
//!   交付（方便与直接 `send_raw` 的对端做最小互通）。
//! - **Mxpyrd（L3，9585/TCP 原生帧）**：裸字节管道上包 `tag(1) || u32 BE len || payload`
//!   帧（[`crate::mxpyrd::MXPYRD_TEXT_TAG`] / [`crate::mxpyrd::MXPYRD_BYTES_TAG`]，与 L1 相同）；
//!   见 [`crate::mxpyrd`]。

use std::time::Duration;

use sglink_connect::Level;
use sglink_link::RelayConnection;
use sglink_rtc::{PeerEvent, RtcPeer};

use crate::error::FlowError;
use crate::lan::LanConnection;
use crate::mxpyrd::MxpyrdConnection;

/// 中继帧的文本标记：`0x01 || UTF-8`。
pub const RELAY_TEXT_TAG: u8 = 0x01;
/// 中继帧的二进制标记：`0x02 || bytes`。
pub const RELAY_BYTES_TAG: u8 = 0x02;

/// 统一句柄上收到的一条应用消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// 文本消息（RTC 的 `binary == false`，或中继帧带 [`RELAY_TEXT_TAG`]）。
    Text(String),
    /// 二进制消息（RTC 的 `binary == true`，或中继帧带 [`RELAY_BYTES_TAG`] / 原始帧）。
    Bytes(Vec<u8>),
}

/// WebRTC DataChannel 连接（L2 P2P 或 L4 TURN）+ 实际层级。
///
/// `RtcPeer` 本身是 `Send + Sync`，`send_*` 可在 `&self` 上并发调用；`recv()` 是
/// 单消费者（事件只交付一次）。
///
/// `RtcConnection` 在 `Drop` 时若底层尚未关闭，会 spawn 一个任务调用
/// `RtcPeer::close()`（webrtc-rs 的 driver task 只有 `close()` 才可靠退出），
/// 因此即使调用方忘了 `close().await` 也不会长期泄漏 driver；需要确定性关闭
/// 时仍应显式 `close().await`。
#[derive(Debug)]
pub struct RtcConnection {
    /// `Some` 直到 `Drop`；用 `Option` 是为了在 `Drop` 里把 `RtcPeer` move 给
    /// 异步关闭任务（`RtcPeer` 不是 `Clone`）。
    peer: Option<RtcPeer>,
    level: Level,
    /// 大消息分片重组（SCTP 单条消息上限 64 KiB；见 [`crate::rtc_frag`]）。
    reassembly: std::sync::Mutex<crate::rtc_frag::RtcReassembler>,
}

impl RtcConnection {
    pub(crate) fn new(peer: RtcPeer, level: Level) -> Self {
        Self {
            peer: Some(peer),
            level,
            reassembly: std::sync::Mutex::new(crate::rtc_frag::RtcReassembler::new()),
        }
    }

    /// 底层 [`RtcPeer`]（高级用法：事件流、媒体轨、SDP 调试等）。
    pub fn peer(&self) -> &RtcPeer {
        // `peer` 只在 `Drop` 里被取走，所有 `&self` 方法都在 drop 之前调用。
        self.peer
            .as_ref()
            .expect("RtcConnection peer is only taken during drop")
    }

    /// 实际建立层级：[`Level::P2p`]（L2）或 [`Level::Turn`]（L4）。
    pub fn level(&self) -> Level {
        self.level
    }

    /// 是否已关闭（本地 `close()` 或底层关闭）。
    pub fn is_closed(&self) -> bool {
        self.peer().is_closed()
    }

    /// 经 DataChannel 发送文本。
    pub async fn send_text(&self, text: &str) -> Result<(), FlowError> {
        Ok(self.peer().send_text(text).await?)
    }

    /// 经 DataChannel 发送二进制。
    ///
    /// 超过 [`crate::rtc_frag::RTC_CHUNK_SIZE`] 的消息按片发送（SCTP 单条消息上限 64 KiB，
    /// 1080p 关键帧经常超过 → `outbound packet larger than maximum message size`）。
    pub async fn send_bytes(&self, data: &[u8]) -> Result<(), FlowError> {
        for frame in crate::rtc_frag::encode_rtc_binary(data) {
            self.peer().send_bytes(&frame).await?;
        }
        Ok(())
    }

    /// 读取下一条应用消息；`Ok(None)` 表示通道/连接已关闭。
    ///
    /// 会跳过 `Connected` / `ConnectionState` / `ChannelOpen` 等非数据事件；
    /// `Failed` 返回 [`FlowError::ConnectionFailed`]。
    pub async fn recv(&self) -> Result<Option<Message>, FlowError> {
        loop {
            match self.peer().recv().await {
                Some(PeerEvent::Data {
                    binary: false,
                    data,
                }) => {
                    let text = String::from_utf8(data).map_err(|error| {
                        FlowError::Protocol(format!("RTC text message is not valid UTF-8: {error}"))
                    })?;
                    return Ok(Some(Message::Text(text)));
                }
                Some(PeerEvent::Data { binary: true, data }) => {
                    // 分片重组：收满一整条才交付（小消息整条到位直接返回）。
                    let mut reassembler = self
                        .reassembly
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(message) = reassembler.push(&data)? {
                        return Ok(Some(Message::Bytes(message)));
                    }
                    continue;
                }
                Some(PeerEvent::ChannelClose { .. }) | Some(PeerEvent::Closed) | None => {
                    return Ok(None);
                }
                Some(PeerEvent::Failed) => {
                    return Err(FlowError::ConnectionFailed(
                        "RTC peer reported Failed".to_string(),
                    ));
                }
                Some(_) => continue,
            }
        }
    }

    /// 关闭 DataChannel 与 PeerConnection（幂等）。
    pub async fn close(&self) -> Result<(), FlowError> {
        Ok(self.peer().close().await?)
    }
}

impl Drop for RtcConnection {
    fn drop(&mut self) {
        if let Some(peer) = self.peer.take()
            && !peer.is_closed()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            // `RtcPeer::close` 是异步的；把它放到后台执行完，这样即使不调用 `close().await`
            // 直接丢弃连接，也能停掉 webrtc-rs 的驱动。
            handle.spawn(async move {
                let _ = peer.close().await;
            });
        }
    }
}

/// 一条已建立的连接：RTC DataChannel（L2/L4）或自研 TCP 中继（L3）。
///
/// `Connection::level()` 区分最终层级（L4 也走 `Connection::Rtc`，但
/// `level()` 为 [`Level::Turn`]）。
#[derive(Debug)]
pub enum Connection {
    /// WebRTC DataChannel：L2 P2P 或 L4 TURN。
    Rtc(RtcConnection),
    /// L3 自研 TCP 中继（旧 WS `/relay?token=`，legacy 回退用）。
    Relay(RelayConnection),
    /// L3 自研 TCP 中继（9585/TCP 同端口的 mxpyrd 原生帧管道）。
    Mxpyrd(MxpyrdConnection),
    /// L1 局域网直连（9587/TCP，连接码握手；见 [`crate::lan`]）。
    Lan(LanConnection),
}

impl Connection {
    /// 最终建立层级（`P2p` / `TcpRelay` / `Turn`）。
    pub fn level(&self) -> Level {
        match self {
            Self::Rtc(rtc) => rtc.level(),
            Self::Relay(_) | Self::Mxpyrd(_) => Level::TcpRelay,
            Self::Lan(_) => Level::LanDirect,
        }
    }

    /// 层级的中文文案（`P2P 直连` / `TCP 中继` / `TURN 中继`）。
    pub fn transport_label(&self) -> &'static str {
        self.level().label()
    }

    /// 是否为 WebRTC 连接（L2 或 L4）。
    pub fn is_rtc(&self) -> bool {
        matches!(self, Self::Rtc(_))
    }

    /// 是否为 L3 TCP 中继连接。
    pub fn is_relay(&self) -> bool {
        matches!(self, Self::Relay(_) | Self::Mxpyrd(_))
    }

    /// 是否为 mxpyrd 原生帧中继（L3 的默认/首选传输）。
    pub fn is_mxpyrd(&self) -> bool {
        matches!(self, Self::Mxpyrd(_))
    }

    /// 是否为 L1 局域网直连。
    pub fn is_lan(&self) -> bool {
        matches!(self, Self::Lan(_))
    }

    /// 连接是否已关闭。
    pub fn is_closed(&self) -> bool {
        match self {
            Self::Rtc(rtc) => rtc.is_closed(),
            Self::Relay(relay) => relay.is_closed(),
            Self::Mxpyrd(mxpyrd) => mxpyrd.is_closed(),
            Self::Lan(lan) => lan.is_closed(),
        }
    }

    /// 借用底层 RTC 连接（非 RTC 返回 `None`）。
    pub fn as_rtc(&self) -> Option<&RtcConnection> {
        match self {
            Self::Rtc(rtc) => Some(rtc),
            Self::Relay(_) | Self::Mxpyrd(_) | Self::Lan(_) => None,
        }
    }

    /// 可变借用底层 RTC 连接（非 RTC 返回 `None`）。
    pub fn as_rtc_mut(&mut self) -> Option<&mut RtcConnection> {
        match self {
            Self::Rtc(rtc) => Some(rtc),
            Self::Relay(_) | Self::Mxpyrd(_) | Self::Lan(_) => None,
        }
    }

    /// 借用底层**旧 WS** 中继连接（legacy / mxpyrd 连接都返回 `None`）；可直接收发
    /// `LinkMessage`。mxpyrd 连接用 [`Connection::as_mxpyrd`]。
    pub fn as_relay(&self) -> Option<&RelayConnection> {
        match self {
            Self::Relay(relay) => Some(relay),
            Self::Rtc(_) | Self::Mxpyrd(_) | Self::Lan(_) => None,
        }
    }

    /// 可变借用底层中继连接（非中继返回 `None`）。
    pub fn as_relay_mut(&mut self) -> Option<&mut RelayConnection> {
        match self {
            Self::Relay(relay) => Some(relay),
            Self::Rtc(_) | Self::Mxpyrd(_) | Self::Lan(_) => None,
        }
    }

    /// 借用底层 mxpyrd 中继连接（非 mxpyrd 返回 `None`）。
    pub fn as_mxpyrd(&self) -> Option<&MxpyrdConnection> {
        match self {
            Self::Mxpyrd(mxpyrd) => Some(mxpyrd),
            Self::Rtc(_) | Self::Relay(_) | Self::Lan(_) => None,
        }
    }

    /// 可变借用底层 mxpyrd 中继连接（非 mxpyrd 返回 `None`）。
    pub fn as_mxpyrd_mut(&mut self) -> Option<&mut MxpyrdConnection> {
        match self {
            Self::Mxpyrd(mxpyrd) => Some(mxpyrd),
            Self::Rtc(_) | Self::Relay(_) | Self::Lan(_) => None,
        }
    }

    /// 借用底层 L1 局域网连接（非 LAN 返回 `None`）。
    pub fn as_lan(&self) -> Option<&LanConnection> {
        match self {
            Self::Lan(lan) => Some(lan),
            Self::Rtc(_) | Self::Relay(_) | Self::Mxpyrd(_) => None,
        }
    }

    /// 发送文本消息（RTC：DataChannel 文本；中继：`0x01 || UTF-8` 原始帧）。
    pub async fn send_text(&mut self, text: &str) -> Result<(), FlowError> {
        match self {
            Self::Rtc(rtc) => rtc.send_text(text).await,
            Self::Relay(relay) => {
                relay
                    .send_raw(&encode_relay_message(&Message::Text(text.to_string())))
                    .await?;
                Ok(())
            }
            Self::Mxpyrd(mxpyrd) => mxpyrd.send_text(text).await,
            Self::Lan(lan) => lan.send_text(text).await,
        }
    }

    /// 发送二进制消息（RTC：DataChannel 二进制；中继：`0x02 || bytes` 原始帧）。
    pub async fn send_bytes(&mut self, data: &[u8]) -> Result<(), FlowError> {
        match self {
            Self::Rtc(rtc) => rtc.send_bytes(data).await,
            Self::Relay(relay) => {
                relay
                    .send_raw(&encode_relay_message(&Message::Bytes(data.to_vec())))
                    .await?;
                Ok(())
            }
            Self::Mxpyrd(mxpyrd) => mxpyrd.send_bytes(data).await,
            Self::Lan(lan) => lan.send_bytes(data).await,
        }
    }

    /// 读取下一条消息；`Ok(None)` 表示对端关闭 / 连接结束。
    pub async fn recv(&mut self) -> Result<Option<Message>, FlowError> {
        match self {
            Self::Rtc(rtc) => rtc.recv().await,
            Self::Relay(relay) => match relay.recv_raw().await? {
                None => Ok(None),
                Some(payload) => Ok(Some(decode_relay_payload(payload)?)),
            },
            Self::Mxpyrd(mxpyrd) => mxpyrd.recv().await,
            Self::Lan(lan) => lan.recv().await,
        }
    }

    /// 带超时的 [`Connection::recv`]；超时返回 [`FlowError::Timeout`]。
    ///
    /// 对 RTC 的 `mpsc`、中继的 WebSocket 与 LAN 连接都是取消安全的：超时不会丢掉
    /// 已到达但尚未返回的消息（LAN 用内部缓冲 + 取消安全的 `read`，不会丢半帧）。
    pub async fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<Message>, FlowError> {
        tokio::time::timeout(timeout, self.recv())
            .await
            .map_err(|_| FlowError::Timeout {
                operation: "connection recv",
                elapsed: timeout,
            })?
    }

    /// 关闭连接（幂等）。
    pub async fn close(&mut self) -> Result<(), FlowError> {
        match self {
            Self::Rtc(rtc) => rtc.close().await,
            Self::Relay(relay) => {
                relay.close().await?;
                Ok(())
            }
            Self::Mxpyrd(mxpyrd) => mxpyrd.close().await,
            Self::Lan(lan) => lan.close().await,
        }
    }
}

/// 把一条 [`Message`] 编码为中继帧（`tag || payload`）。
pub(crate) fn encode_relay_message(message: &Message) -> Vec<u8> {
    match message {
        Message::Text(text) => {
            let mut frame = Vec::with_capacity(1 + text.len());
            frame.push(RELAY_TEXT_TAG);
            frame.extend_from_slice(text.as_bytes());
            frame
        }
        Message::Bytes(bytes) => {
            let mut frame = Vec::with_capacity(1 + bytes.len());
            frame.push(RELAY_BYTES_TAG);
            frame.extend_from_slice(bytes);
            frame
        }
    }
}

/// 把中继帧解码为 [`Message`]。
///
/// - `0x01`：UTF-8 文本（非法 UTF-8 → [`FlowError::Protocol`]）；
/// - `0x02`：二进制；
/// - 其它首字节 / 空帧：原样作为 [`Message::Bytes`]（与裸 `send_raw` 对端的最小互通）。
pub(crate) fn decode_relay_payload(payload: Vec<u8>) -> Result<Message, FlowError> {
    match payload.split_first() {
        Some((tag, rest)) if *tag == RELAY_TEXT_TAG => {
            let text = String::from_utf8(rest.to_vec()).map_err(|error| {
                FlowError::Protocol(format!("relay text frame is not valid UTF-8: {error}"))
            })?;
            Ok(Message::Text(text))
        }
        Some((tag, rest)) if *tag == RELAY_BYTES_TAG => Ok(Message::Bytes(rest.to_vec())),
        _ => Ok(Message::Bytes(payload)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_envelope_roundtrips_text_and_bytes() {
        let text = Message::Text("hello 世界".to_string());
        let frame = encode_relay_message(&text);
        assert_eq!(frame[0], RELAY_TEXT_TAG);
        assert_eq!(decode_relay_payload(frame).unwrap(), text);

        let bytes = Message::Bytes(vec![0, 1, 2, 255, RELAY_TEXT_TAG]);
        let frame = encode_relay_message(&bytes);
        assert_eq!(frame[0], RELAY_BYTES_TAG);
        assert_eq!(decode_relay_payload(frame).unwrap(), bytes);

        // 空载荷也能完整往返。
        assert_eq!(
            decode_relay_payload(encode_relay_message(&Message::Text(String::new()))).unwrap(),
            Message::Text(String::new())
        );
        assert_eq!(
            decode_relay_payload(encode_relay_message(&Message::Bytes(Vec::new()))).unwrap(),
            Message::Bytes(Vec::new())
        );
    }

    #[test]
    fn relay_envelope_falls_back_to_raw_bytes_for_foreign_frames() {
        // 原始 LinkMessage 帧（或任何未知 tag）原样投递。
        assert_eq!(
            decode_relay_payload(vec![0x42, 0x01, 0x02]).unwrap(),
            Message::Bytes(vec![0x42, 0x01, 0x02])
        );
        assert_eq!(
            decode_relay_payload(Vec::new()).unwrap(),
            Message::Bytes(Vec::new())
        );
    }

    #[test]
    fn relay_text_tag_with_invalid_utf8_is_a_protocol_error() {
        let error = decode_relay_payload(vec![RELAY_TEXT_TAG, 0xff, 0xfe]).unwrap_err();
        assert!(matches!(error, FlowError::Protocol(_)));
    }

    #[test]
    fn level_labels_are_the_v7_transport_names() {
        assert_eq!(Level::P2p.label(), "P2P 直连");
        assert_eq!(Level::TcpRelay.label(), "TCP 中继");
        assert_eq!(Level::Turn.label(), "TURN 中继");
    }
}
