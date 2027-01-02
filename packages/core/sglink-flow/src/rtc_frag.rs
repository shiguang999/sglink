// SPDX-License-Identifier: AGPL-3.0-or-later
//! RTC DataChannel 大消息分片（L2 P2P / L4 TURN 共用）。
//!
//! SCTP 的默认 `max_message_size` 是 64 KiB（webrtc-rs `rtc-sctp`，DataChannel 的
//! W3C `maxMessageSize` 也是它）—— 1080p 的 H.264 关键帧经常超过 → 发送报
//! `outbound packet larger than maximum message size`，整个会话异常结束。
//!
//! 这里把二进制消息（`Connection::send_bytes`，`sglink-stream` 的 `LinkMessage` 帧）分片：
//!
//! - 整条（≤ [`RTC_CHUNK_SIZE`]）：`0x00 || payload`
//! - 分片：`0x01 || total_len(u32 BE) || offset(u32 BE) || payload[offset..offset+CHUNK]`
//!
//! 接收端按 offset 顺序重组，收满 `total_len` 才交付整条 `Message::Bytes`。
//! 文本消息（`Connection::send_text`）通常很小，不分片。
//!
//! 参考 RustDesk / mxpyrd 的做法：TCP/DataChannel 这种有单条消息上限的链路都在上层自己
//! 分片 + 重组，而不是让单条应用消息超过底层上限。

use crate::error::FlowError;

/// 每个分片的负载大小（字节）。SCTP 单条消息上限 64 KiB，这里留一半余量。
pub const RTC_CHUNK_SIZE: usize = 32 * 1024;
/// 整条消息的标签。
const RTC_WHOLE: u8 = 0x00;
/// 分片消息的标签。
const RTC_CHUNK: u8 = 0x01;
/// 分片头长度：tag(1) + total_len(4) + offset(4)。
const RTC_CHUNK_HEADER: usize = 9;

/// 把一条二进制消息编码成要通过 DataChannel 发送的若干帧。
///
/// 每帧长度 ≤ [`RTC_CHUNK_SIZE`] + [`RTC_CHUNK_HEADER`]（≤ 32 KiB + 9 ≪ 64 KiB 上限）。
pub fn encode_rtc_binary(data: &[u8]) -> Vec<Vec<u8>> {
    if data.len() <= RTC_CHUNK_SIZE {
        let mut frame = Vec::with_capacity(data.len() + 1);
        frame.push(RTC_WHOLE);
        frame.extend_from_slice(data);
        return vec![frame];
    }
    let total = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let mut frames = Vec::with_capacity(data.len().div_ceil(RTC_CHUNK_SIZE));
    let mut offset = 0usize;
    while offset < data.len() {
        let end = (offset + RTC_CHUNK_SIZE).min(data.len());
        let mut frame = Vec::with_capacity(RTC_CHUNK_HEADER + (end - offset));
        frame.push(RTC_CHUNK);
        frame.extend_from_slice(&total.to_be_bytes());
        frame.extend_from_slice(&(offset as u32).to_be_bytes());
        frame.extend_from_slice(&data[offset..end]);
        frames.push(frame);
        offset = end;
    }
    frames
}

/// 接收端重组器：逐帧 `push`，收满一条消息时返回 `Some(整条字节)`。
#[derive(Debug, Default)]
pub struct RtcReassembler {
    buf: Vec<u8>,
    /// 正在重组的分片消息总长度（`None` = 当前没有半条消息）。
    total: Option<usize>,
}

impl RtcReassembler {
    /// 新建一个空的重组器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂入一帧 DataChannel 二进制消息；返回 `Some(整条)` 表示一条应用消息已收齐。
    ///
    /// # 错误
    ///
    /// 分片头非法 / offset 不连续 / 超出 total_len → [`FlowError::Protocol`]。
    pub fn push(&mut self, frame: &[u8]) -> Result<Option<Vec<u8>>, FlowError> {
        let Some((&tag, rest)) = frame.split_first() else {
            // 空帧（旧端或探针）→ 当作空消息。
            return Ok(Some(Vec::new()));
        };
        match tag {
            RTC_WHOLE => {
                if self.total.is_some() {
                    return Err(FlowError::Protocol(
                        "RTC 整条消息夹在半条分片消息中间（流顺序异常）".to_string(),
                    ));
                }
                Ok(Some(rest.to_vec()))
            }
            RTC_CHUNK => {
                if rest.len() < RTC_CHUNK_HEADER - 1 {
                    return Err(FlowError::Protocol(format!(
                        "RTC 分片头太短：{} 字节",
                        rest.len()
                    )));
                }
                let total = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
                let offset = u32::from_be_bytes([rest[4], rest[5], rest[6], rest[7]]) as usize;
                let payload = &rest[8..];
                if offset != self.buf.len() {
                    return Err(FlowError::Protocol(format!(
                        "RTC 分片 offset 不连续：期望 {}，收到 {offset}",
                        self.buf.len()
                    )));
                }
                match self.total {
                    None => self.total = Some(total),
                    Some(known) if known != total => {
                        return Err(FlowError::Protocol(format!(
                            "RTC 分片 total_len 不一致：{known} vs {total}"
                        )));
                    }
                    _ => {}
                }
                if self.buf.len() + payload.len() > total {
                    return Err(FlowError::Protocol(format!(
                        "RTC 分片超出 total_len：{} + {} > {total}",
                        self.buf.len(),
                        payload.len()
                    )));
                }
                self.buf.extend_from_slice(payload);
                if self.buf.len() == total {
                    self.total = None;
                    Ok(Some(std::mem::take(&mut self.buf)))
                } else {
                    Ok(None)
                }
            }
            // 不认识的首字节：按旧端的裸二进制消息透传（不丢数据）。
            _ => Ok(Some(frame.to_vec())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_message_round_trips_as_whole_frame() {
        let data = b"hello rtc";
        let frames = encode_rtc_binary(data);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0][0], RTC_WHOLE);
        let mut r = RtcReassembler::new();
        assert_eq!(r.push(&frames[0]).unwrap(), Some(data.to_vec()));
    }

    #[test]
    fn large_message_is_chunked_and_reassembled() {
        // 200 KiB：远超 SCTP 64 KiB 上限 → 必须 7 片（32 KiB/片）。
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let frames = encode_rtc_binary(&data);
        assert_eq!(frames.len(), 200_000usize.div_ceil(RTC_CHUNK_SIZE));
        for frame in &frames {
            assert!(
                frame.len() <= RTC_CHUNK_SIZE + RTC_CHUNK_HEADER,
                "每个分片必须小于 SCTP 的 64 KiB 上限"
            );
        }
        let mut r = RtcReassembler::new();
        let mut got = None;
        for frame in &frames {
            if let Some(message) = r.push(frame).unwrap() {
                got = Some(message);
            }
        }
        assert_eq!(got, Some(data));
    }

    #[test]
    fn out_of_order_chunk_is_a_protocol_error() {
        let data = vec![7u8; RTC_CHUNK_SIZE * 2 + 10];
        let frames = encode_rtc_binary(&data);
        let mut r = RtcReassembler::new();
        assert!(r.push(&frames[0]).unwrap().is_none());
        let err = r.push(&frames[2]).unwrap_err();
        assert!(matches!(err, FlowError::Protocol(_)), "{err:?}");
    }
}
