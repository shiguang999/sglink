// SPDX-License-Identifier: AGPL-3.0-or-later
//! 分帧层：直接复用 `nectarlink-protocol` 的 LEB128 实现。
//!
//! 这里不重复实现，只做两件事：
//! 1. 把上游 API 以 SgLink 的类型别名与常量重新导出，让上层不必直接依赖上游 crate；
//! 2. 补充媒体面（8 MiB）的帧编解码——上游只有 1 MiB 控制面上限。
//!
//! 为什么媒体面需要独立上限：一帧 1080p H.264 IDR 关键帧可达数 MiB，用 1 MiB
//! 会强制分片，反而增加重组复杂度与延迟。媒体帧走独立 QUIC 流，其长度上限
//! 由 ALPN 协商后的流类型决定，与 RPC 帧互不影响。

use crate::ProtoError;

// 上游的 `frame` 模块是私有的，只从 crate 根重导出了部分符号。
pub use nectarlink_protocol::{
    MAX_FRAME_LEN, decode_frame, encode_frame, read_frame, write_frame,
};

/// 媒体面帧编解码器：与上游同一 LEB128 格式，但允许到 [`crate::MAX_MEDIA_FRAME_LEN`]。
///
/// 格式故意与上游完全一致——同一套解析器可处理两种上限，只是校验阈值不同。
/// 这让媒体通道也能复用上游经过 fuzz 的解析逻辑。
#[derive(Debug, Clone, Copy)]
pub struct MediaFrames;

impl MediaFrames {
    /// 把媒体负载编码为 `LEB128 长度 || 负载`。
    pub fn encode(payload: &[u8]) -> Result<Vec<u8>, ProtoError> {
        if payload.len() > crate::MAX_MEDIA_FRAME_LEN {
            return Err(ProtoError::FrameTooLarge {
                len: payload.len(),
                max: crate::MAX_MEDIA_FRAME_LEN,
            });
        }
        let mut out = Vec::with_capacity(payload.len() + 4);
        encode_leb128(payload.len(), &mut out);
        out.extend_from_slice(payload);
        Ok(out)
    }

    /// 从缓冲区头部解出一帧媒体负载，返回 `(负载, 消耗字节数)`。
    ///
    /// 数据不足返回 `Ok(None)`；长度超限或前缀非法返回 `Err`。
    pub fn decode(buf: &[u8]) -> Result<Option<(&[u8], usize)>, ProtoError> {
        let mut len = 0usize;
        for (i, &byte) in buf.iter().enumerate().take(4) {
            len |= ((byte & 0x7f) as usize) << (7 * i);
            if byte & 0x80 == 0 {
                // 规范化检查：拒绝补零的非最短编码，避免同一长度有多种表示。
                if i > 0 && byte == 0 {
                    return Err(ProtoError::BadLength);
                }
                if len > crate::MAX_MEDIA_FRAME_LEN {
                    return Err(ProtoError::FrameTooLarge { len, max: crate::MAX_MEDIA_FRAME_LEN });
                }
                let start = i + 1;
                let end = start + len;
                return Ok((buf.len() >= end).then(|| (&buf[start..end], end)));
            }
        }
        if buf.len() >= 4 { Err(ProtoError::BadLength) } else { Ok(None) }
    }
}

/// 无符号 LEB128 编码。
fn encode_leb128(mut len: usize, out: &mut Vec<u8>) {
    loop {
        let byte = (len & 0x7f) as u8;
        len >>= 7;
        if len == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_frame_round_trips() {
        for len in [0usize, 1, 127, 128, 16_383, 16_384, 1 << 20, 3 << 20] {
            let payload = vec![0xA5u8; len];
            let frame = MediaFrames::encode(&payload).unwrap();
            let (decoded, used) = MediaFrames::decode(&frame).unwrap().unwrap();
            assert_eq!(decoded.len(), len);
            assert_eq!(used, frame.len());
        }
    }

    #[test]
    fn media_frame_rejects_oversize() {
        let payload = vec![0u8; crate::MAX_MEDIA_FRAME_LEN + 1];
        assert!(matches!(
            MediaFrames::encode(&payload),
            Err(ProtoError::FrameTooLarge { .. })
        ));
    }

    #[test]
    fn media_frame_rejects_non_canonical_prefix() {
        // 0x80 0x00 = 长度 0，但用两字节编码，非最短形式。
        assert!(matches!(MediaFrames::decode(&[0x80, 0x00]), Err(ProtoError::BadLength)));
    }

    #[test]
    fn media_frame_needs_more_data() {
        assert!(MediaFrames::decode(&[]).unwrap().is_none());
        assert!(MediaFrames::decode(&[0x05, 1, 2]).unwrap().is_none());
        assert!(MediaFrames::decode(&[0x80, 0x80, 0x80, 0x80]).is_err());
    }

    #[test]
    fn media_limit_is_larger_than_control_limit() {
        assert!(crate::MAX_MEDIA_FRAME_LEN > crate::MAX_FRAME_LEN);
    }
}
