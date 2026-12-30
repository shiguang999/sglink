// SPDX-License-Identifier: MPL-2.0
//! 镜像流上的视频包（docs/dev/protocol/mirror.md §3）：
//! `u32 length (big-endian) || u8 kind || u64 time (µs, big-endian) || data`，
//! 其中 `length` 计入 kind、time 与 data。

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::{ProtocolError, frame::read_growing};

/// 接受的最大包（高码率的关键帧也轻松放得下）。
pub const MAX_VIDEO_PACKET: usize = 8 << 20;
const HEADER: usize = 1 + 8;
/// 长度字段与头部，一起读取。
const PREFIX: usize = 4 + HEADER;
/// 包数据在任何数据到达前预留的空间。等这么多到达
/// 后再预留其余部分，这样没有后续内容的长度字段
/// 无法让我们预留 8 MiB；关键帧在最初的 64 KiB 之后
/// 也只分配一次，而不是每步翻倍。
const INITIAL_DATA_ALLOC: usize = 64 * 1024;

/// 视频包所承载的内容。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PacketKind {
    /// 流的格式（CBOR 的 `MirrorConfig`）；最先出现，之后每当
    /// 变化时（手机旋转）再次出现。
    Config = 0,
    /// 依赖先前包的编码视频。
    Frame = 1,
    /// 从头开始的编码视频（带其参数集）。
    Keyframe = 2,
}

impl PacketKind {
    fn from_u8(kind: u8) -> Option<PacketKind> {
        match kind {
            0 => Some(PacketKind::Config),
            1 => Some(PacketKind::Frame),
            2 => Some(PacketKind::Keyframe),
            _ => None,
        }
    }
}

/// 从流中读到的包。
#[derive(Clone, PartialEq, Eq)]
pub struct VideoPacket {
    pub kind: PacketKind,
    /// 发送方的采集时间，微秒（只有差值
    /// 有意义）。
    pub time_us: u64,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for VideoPacket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoPacket")
            .field("kind", &self.kind)
            .field("time_us", &self.time_us)
            .field("bytes", &self.data.len())
            .finish()
    }
}

/// 编码包的头部；数据随后在流上跟随。
pub fn video_packet_header(
    kind: PacketKind,
    time_us: u64,
    data_len: usize,
) -> Result<[u8; 4 + HEADER], ProtocolError> {
    let len = HEADER.saturating_add(data_len);
    if len > MAX_VIDEO_PACKET {
        return Err(ProtocolError::FrameTooLarge(len));
    }
    let mut header = [0u8; 4 + HEADER];
    header[..4].copy_from_slice(&(len as u32).to_be_bytes());
    header[4] = kind as u8;
    header[5..].copy_from_slice(&time_us.to_be_bytes());
    Ok(header)
}

/// 读一个包；只有在包开始前干净地遇到流结束才返回 `None`。
pub async fn read_video_packet<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<VideoPacket>, ProtocolError> {
    let mut prefix = [0u8; PREFIX];
    let mut filled = 0usize;
    while filled < PREFIX {
        let n = match reader.read(&mut prefix[filled..]).await {
            Ok(n) => n,
            Err(e) if filled == 0 && e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        };
        if n == 0 {
            return if filled == 0 {
                Ok(None)
            } else {
                Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into())
            };
        }
        let checked = filled >= 4;
        filled += n;
        // 一读到四个字节就立刻校验长度。
        if !checked && filled >= 4 {
            let len = u32::from_be_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]) as usize;
            if !(HEADER..=MAX_VIDEO_PACKET).contains(&len) {
                return Err(ProtocolError::FrameTooLarge(len));
            }
        }
    }
    let len = u32::from_be_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]) as usize;
    let kind = PacketKind::from_u8(prefix[4]).ok_or(ProtocolError::BadLength)?;
    let time_us = u64::from_be_bytes([
        prefix[5], prefix[6], prefix[7], prefix[8], prefix[9], prefix[10], prefix[11], prefix[12],
    ]);
    let mut data = Vec::new();
    read_growing(reader, len - HEADER, INITIAL_DATA_ALLOC, &mut data).await?;
    Ok(Some(VideoPacket {
        kind,
        time_us,
        data,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn packets_round_trip() {
        let mut stream = Vec::new();
        for (kind, time, data) in [
            (PacketKind::Config, 0, b"cfg".to_vec()),
            (PacketKind::Keyframe, 16_667, vec![7; 70_000]),
        ] {
            stream.extend_from_slice(&video_packet_header(kind, time, data.len()).unwrap());
            stream.extend_from_slice(&data);
        }
        let mut reader = stream.as_slice();
        let first = read_video_packet(&mut reader).await.unwrap().unwrap();
        assert_eq!(
            (first.kind, first.time_us, first.data.as_slice()),
            (PacketKind::Config, 0, b"cfg".as_slice())
        );
        let second = read_video_packet(&mut reader).await.unwrap().unwrap();
        assert_eq!(
            (second.kind, second.time_us, second.data.len()),
            (PacketKind::Keyframe, 16_667, 70_000)
        );
        assert!(read_video_packet(&mut reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn truncated_packets_are_rejected() {
        let mut bytes = video_packet_header(PacketKind::Frame, 0, 1)
            .unwrap()
            .to_vec();
        bytes.push(7);
        // 只有空流才是干净的 EOF。任何不完整的包都是错误。
        assert!(
            read_video_packet(&mut [].as_slice())
                .await
                .unwrap()
                .is_none()
        );
        for end in 1..bytes.len() {
            let mut reader = &bytes[..end];
            assert!(
                read_video_packet(&mut reader).await.is_err(),
                "truncated at {end}"
            );
        }
    }

    #[test]
    fn packet_length_boundaries() {
        assert!(video_packet_header(PacketKind::Frame, 0, MAX_VIDEO_PACKET - HEADER).is_ok());
        assert!(matches!(
            video_packet_header(PacketKind::Frame, 0, MAX_VIDEO_PACKET - HEADER + 1),
            Err(ProtocolError::FrameTooLarge(_))
        ));
        assert!(matches!(
            video_packet_header(PacketKind::Frame, 0, usize::MAX),
            Err(ProtocolError::FrameTooLarge(_))
        ));
    }

    #[tokio::test]
    async fn bad_packets_are_rejected() {
        assert!(video_packet_header(PacketKind::Frame, 0, MAX_VIDEO_PACKET).is_err());
        // 未知的 kind。
        let mut bytes = video_packet_header(PacketKind::Frame, 0, 1)
            .unwrap()
            .to_vec();
        bytes[4] = 9;
        bytes.push(0);
        assert!(read_video_packet(&mut bytes.as_slice()).await.is_err());
        // 比头部还短的长度。
        assert!(
            read_video_packet(&mut [0u8, 0, 0, 3, 1, 2, 3].as_slice())
                .await
                .is_err()
        );
        // 声称 8 MiB 却只发 5 字节的包会失败，且不会预留那 8 MiB。
        let mut huge = video_packet_header(PacketKind::Keyframe, 42, MAX_VIDEO_PACKET - HEADER)
            .unwrap()
            .to_vec();
        huge.extend_from_slice(&[1, 2, 3, 4, 5]);
        assert!(read_video_packet(&mut huge.as_slice()).await.is_err());
    }

    #[tokio::test]
    async fn packets_read_the_same_through_a_buffer() {
        let mut stream = Vec::new();
        let packets = [
            (PacketKind::Config, 1, vec![9u8; 3]),
            (PacketKind::Keyframe, 2, vec![7u8; INITIAL_DATA_ALLOC + 1]),
            (PacketKind::Frame, 3, Vec::new()),
            (PacketKind::Frame, 4, vec![1u8; 300]),
        ];
        for (kind, time, data) in &packets {
            stream.extend_from_slice(&video_packet_header(*kind, *time, data.len()).unwrap());
            stream.extend_from_slice(data);
        }
        for cap in [1usize, 5, 13, 16 * 1024, 64 * 1024] {
            let mut reader = tokio::io::BufReader::with_capacity(cap, stream.as_slice());
            for (kind, time, data) in &packets {
                let packet = read_video_packet(&mut reader).await.unwrap().unwrap();
                assert_eq!((packet.kind, packet.time_us), (*kind, *time), "cap {cap}");
                assert!(packet.data == *data, "cap {cap}");
            }
            assert!(
                read_video_packet(&mut reader).await.unwrap().is_none(),
                "cap {cap}"
            );
        }
    }
}
