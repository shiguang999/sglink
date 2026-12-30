// SPDX-License-Identifier: MPL-2.0
//! 长度前缀分帧：`unsigned LEB128 length || payload`（协议 §3）。

use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
};

use crate::ProtocolError;

/// 控制流与 RPC 流上单帧的最大 payload 长度（1 MiB）。
pub const MAX_FRAME_LEN: usize = 1 << 20;

/// 我们接受的最长 LEB128 前缀：4 字节可编码至 2^28 - 1。
pub const MAX_FRAME_PREFIX_LEN: usize = 4;

/// 帧 payload 在任何数据到达前预先留出的空间。等这么多
/// 到达后再为其余部分预留，这样没有后续内容的长度前缀
/// 无法让我们为整帧预留空间。
const INITIAL_READ_CAP: usize = 64 * 1024;

/// 不超过此大小（含前缀）的帧一次写出。
const INLINE_WRITE_BUF: usize = 512;

/// 把 `len` 以无符号 LEB128 写入 `out`，返回用掉的字节数。
/// `len` 必须小于 2^28，每个调用方都会先与
/// [`MAX_FRAME_LEN`] 比较。
fn put_len(mut len: usize, out: &mut [u8; MAX_FRAME_PREFIX_LEN]) -> usize {
    let mut n = 0;
    loop {
        let byte = (len & 0x7f) as u8;
        len >>= 7;
        if len == 0 {
            out[n] = byte;
            return n + 1;
        }
        out[n] = byte | 0x80;
        n += 1;
    }
}

/// 把一帧的长度前缀编码到 `out`，返回用掉多少字节，
/// 供自己构建帧的写入方使用。
pub fn encode_frame_prefix(
    len: usize,
    out: &mut [u8; MAX_FRAME_PREFIX_LEN],
) -> Result<usize, ProtocolError> {
    if len > MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge(len));
    }
    Ok(put_len(len, out))
}

/// 把一帧编码到新缓冲区。
pub fn encode_frame(payload: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    let mut prefix = [0u8; MAX_FRAME_PREFIX_LEN];
    let prefix_len = encode_frame_prefix(payload.len(), &mut prefix)?;
    let mut out = Vec::with_capacity(prefix_len + payload.len());
    out.extend_from_slice(&prefix[..prefix_len]);
    out.extend_from_slice(payload);
    Ok(out)
}

/// 从 `buf` 开头解码一帧。
///
/// 若 `buf` 中还没有完整的一帧，返回 `Ok(None)`；否则返回
/// `Ok(Some((payload, consumed)))`，consumed 为用掉的字节数。
pub fn decode_frame(buf: &[u8]) -> Result<Option<(&[u8], usize)>, ProtocolError> {
    let mut len = 0usize;
    for (i, &byte) in buf.iter().enumerate().take(MAX_FRAME_PREFIX_LEN) {
        len |= ((byte & 0x7f) as usize) << (7 * i);
        if byte & 0x80 == 0 {
            if len > MAX_FRAME_LEN {
                return Err(ProtocolError::FrameTooLarge(len));
            }
            let start = i + 1;
            let end = start + len;
            return Ok((buf.len() >= end).then(|| (&buf[start..end], end)));
        }
    }
    if buf.len() >= MAX_FRAME_PREFIX_LEN {
        Err(ProtocolError::BadLength)
    } else {
        Ok(None)
    }
}

/// 向异步写入器写一帧。小帧一次写出，
/// 而不是两次。
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    payload: &[u8],
) -> Result<(), ProtocolError> {
    let mut prefix = [0u8; MAX_FRAME_PREFIX_LEN];
    let prefix_len = encode_frame_prefix(payload.len(), &mut prefix)?;
    let total = prefix_len + payload.len();
    if total <= INLINE_WRITE_BUF {
        let mut frame = [0u8; INLINE_WRITE_BUF];
        frame[..prefix_len].copy_from_slice(&prefix[..prefix_len]);
        frame[prefix_len..total].copy_from_slice(payload);
        writer.write_all(&frame[..total]).await?;
        return Ok(());
    }
    writer.write_all(&prefix[..prefix_len]).await?;
    writer.write_all(payload).await?;
    Ok(())
}

/// 读满 `out` 的 `len` 字节，如同 `read_exact`，但缓冲区会
/// 随数据到达而增长：先为前 `initial` 字节预留空间，
/// 等它们到达后再为其余部分预留。没有后续内容的长度
/// 无法让我们一次性留出全部空间，而真正的大 payload 只增长一次，
/// 而不是逐级增长。若在新帧开始前就遇到流结束，报 `UnexpectedEof`
/// 错误，与 `read_exact` 一致。
pub(crate) async fn read_growing<R: AsyncRead + Unpin>(
    reader: &mut R,
    len: usize,
    initial: usize,
    out: &mut Vec<u8>,
) -> std::io::Result<()> {
    while out.len() < len {
        let wanted = len - out.len();
        let room = if out.len() < initial {
            wanted.min(initial - out.len())
        } else {
            wanted
        };
        out.reserve_exact(room);
        // `take` 把读取限制在本 payload 内；`read_buf` 填充剩余
        // 容量而不先清零。
        if (&mut *reader).take(wanted as u64).read_buf(out).await? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
    }
    Ok(())
}

/// 帧内遇到流结束是 [`ProtocolError::Closed`]。
fn closed_on_eof(e: std::io::Error) -> ProtocolError {
    if e.kind() == std::io::ErrorKind::UnexpectedEof {
        ProtocolError::Closed
    } else {
        e.into()
    }
}

/// 从异步读取器读一帧。
///
/// 在帧开始前干净地遇到流结束时返回 `Ok(None)`。
pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<Vec<u8>>, ProtocolError> {
    let mut len = 0usize;
    for i in 0..MAX_FRAME_PREFIX_LEN {
        let byte = match reader.read_u8().await {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return if i == 0 {
                    Ok(None)
                } else {
                    Err(ProtocolError::Closed)
                };
            }
            Err(e) => return Err(e.into()),
        };
        len |= ((byte & 0x7f) as usize) << (7 * i);
        if byte & 0x80 == 0 {
            if len > MAX_FRAME_LEN {
                return Err(ProtocolError::FrameTooLarge(len));
            }
            let mut payload = Vec::new();
            read_growing(reader, len, INITIAL_READ_CAP, &mut payload)
                .await
                .map_err(closed_on_eof)?;
            return Ok(Some(payload));
        }
    }
    Err(ProtocolError::BadLength)
}

/// 从缓冲读取器读一帧到 `out`，复用其分配，结果与 [`read_frame`] 相同：
/// 在帧开始前干净地遇到流结束时 `Ok(false)`，
/// `out` 装好 payload 后 `Ok(true)`。
///
/// 前缀以及读取器缓冲区中已有的 payload 直接从中取用，
/// 不用逐字节读取。
pub async fn read_frame_buf<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
) -> Result<bool, ProtocolError> {
    let mut len = 0usize;
    let mut i = 0usize;
    loop {
        let available = match reader.fill_buf().await {
            Ok(available) => available,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => &[][..],
            Err(e) => return Err(e.into()),
        };
        if available.is_empty() {
            return if i == 0 {
                Ok(false)
            } else {
                Err(ProtocolError::Closed)
            };
        }
        let mut used = 0usize;
        let mut done = false;
        while used < available.len() && i < MAX_FRAME_PREFIX_LEN {
            let byte = available[used];
            used += 1;
            len |= ((byte & 0x7f) as usize) << (7 * i);
            i += 1;
            if byte & 0x80 == 0 {
                done = true;
                break;
            }
        }
        reader.consume(used);
        if done {
            break;
        }
        if i == MAX_FRAME_PREFIX_LEN {
            return Err(ProtocolError::BadLength);
        }
    }
    if len > MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge(len));
    }
    out.clear();
    if len == 0 {
        return Ok(true);
    }
    let buffered = reader.fill_buf().await.map_err(closed_on_eof)?;
    if buffered.len() >= len {
        out.extend_from_slice(&buffered[..len]);
        reader.consume(len);
        return Ok(true);
    }
    read_growing(reader, len, INITIAL_READ_CAP, out)
        .await
        .map_err(closed_on_eof)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 任意长度的 LEB128 长度前缀，包括超过帧上限的。
    fn prefix_for(len: usize) -> Vec<u8> {
        let mut prefix = [0u8; MAX_FRAME_PREFIX_LEN];
        let n = put_len(len, &mut prefix);
        prefix[..n].to_vec()
    }

    #[test]
    fn length_prefix_boundaries() {
        for (len, prefix) in [
            (0usize, 1usize),
            (127, 1),
            (128, 2),
            (16_383, 2),
            (16_384, 3),
        ] {
            let frame = encode_frame(&vec![0xAB; len]).unwrap();
            assert_eq!(frame.len(), len + prefix, "len {len}");
            let (payload, used) = decode_frame(&frame).unwrap().unwrap();
            assert_eq!(payload.len(), len);
            assert_eq!(used, frame.len());
        }
    }

    #[test]
    fn rejects_oversized_frames() {
        assert!(matches!(
            encode_frame(&vec![0; MAX_FRAME_LEN + 1]),
            Err(ProtocolError::FrameTooLarge(_))
        ));
        // 宣告 MAX_FRAME_LEN + 1 字节的前缀。
        assert!(matches!(
            decode_frame(&prefix_for(MAX_FRAME_LEN + 1)),
            Err(ProtocolError::FrameTooLarge(_))
        ));
        let mut prefix = [0u8; MAX_FRAME_PREFIX_LEN];
        assert!(matches!(
            encode_frame_prefix(MAX_FRAME_LEN + 1, &mut prefix),
            Err(ProtocolError::FrameTooLarge(n)) if n == MAX_FRAME_LEN + 1
        ));
        assert!(matches!(
            encode_frame_prefix(usize::MAX, &mut prefix),
            Err(ProtocolError::FrameTooLarge(_))
        ));
        assert_eq!(encode_frame_prefix(MAX_FRAME_LEN, &mut prefix).unwrap(), 3);
    }

    #[test]
    fn partial_and_malformed_input() {
        let frame = encode_frame(b"hello").unwrap();
        assert!(decode_frame(&frame[..3]).unwrap().is_none());
        assert!(decode_frame(&[]).unwrap().is_none());
        assert!(matches!(
            decode_frame(&[0x80, 0x80, 0x80, 0x80]),
            Err(ProtocolError::BadLength)
        ));
    }

    #[tokio::test]
    async fn async_round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"one").await.unwrap();
        write_frame(&mut buf, b"").await.unwrap();
        write_frame(&mut buf, &[9u8; 300]).await.unwrap();
        write_frame(&mut buf, &[5u8; 1024]).await.unwrap();

        let mut reader = buf.as_slice();
        assert_eq!(read_frame(&mut reader).await.unwrap().unwrap(), b"one");
        assert_eq!(read_frame(&mut reader).await.unwrap().unwrap(), b"");
        assert_eq!(
            read_frame(&mut reader).await.unwrap().unwrap(),
            vec![9u8; 300]
        );
        assert_eq!(
            read_frame(&mut reader).await.unwrap().unwrap(),
            vec![5u8; 1024]
        );
        assert!(read_frame(&mut reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn small_frames_go_out_in_one_write() {
        /// 统计写入次数。
        struct Writes(Vec<Vec<u8>>);
        impl AsyncWrite for Writes {
            fn poll_write(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                buf: &[u8],
            ) -> std::task::Poll<std::io::Result<usize>> {
                self.get_mut().0.push(buf.to_vec());
                std::task::Poll::Ready(Ok(buf.len()))
            }
            fn poll_flush(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
            fn poll_shutdown(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
        }
        for (len, writes) in [
            (0usize, 1usize),
            (1, 1),
            (INLINE_WRITE_BUF - 2, 1),
            (INLINE_WRITE_BUF - 1, 2),
            (4096, 2),
        ] {
            let payload = vec![0x5a; len];
            let mut out = Writes(Vec::new());
            write_frame(&mut out, &payload).await.unwrap();
            assert_eq!(out.0.len(), writes, "len {len}");
            assert_eq!(out.0.concat(), encode_frame(&payload).unwrap(), "len {len}");
        }
    }

    #[tokio::test]
    async fn buffered_reads_match_read_frame() {
        let mut wire = Vec::new();
        let payloads: Vec<Vec<u8>> = vec![
            b"alpha".to_vec(),
            Vec::new(),
            vec![0x42; 127],
            vec![0x43; 128],
            vec![0x7f; 70_000],
            vec![0x11; INITIAL_READ_CAP],
            vec![0x22; INITIAL_READ_CAP + 1],
            vec![0x33; MAX_FRAME_LEN],
        ];
        for p in &payloads {
            write_frame(&mut wire, p).await.unwrap();
        }
        // 很小的缓冲区会在多次补充之间拆开前缀与 payload；较大的
        // 缓冲区则能从缓冲区整帧供应。
        for cap in [1usize, 3, 16, 16 * 1024, 64 * 1024] {
            let mut reader = tokio::io::BufReader::with_capacity(cap, wire.as_slice());
            let mut scratch = Vec::new();
            for expected in &payloads {
                assert!(
                    read_frame_buf(&mut reader, &mut scratch).await.unwrap(),
                    "cap {cap}"
                );
                assert!(scratch == *expected, "cap {cap}, len {}", expected.len());
            }
            assert!(
                !read_frame_buf(&mut reader, &mut scratch).await.unwrap(),
                "cap {cap}"
            );
        }
    }

    #[tokio::test]
    async fn buffered_reads_refuse_what_read_frame_refuses() {
        let cases: Vec<Vec<u8>> = vec![
            vec![0x80],
            vec![0x80, 0x80, 0x80, 0x80],
            vec![0x80, 0x80, 0x80, 0x80, 0x00],
            vec![0xff, 0xff, 0xff, 0x7f],
            prefix_for(MAX_FRAME_LEN + 1),
            vec![0x05, b'a', b'b'],
            [prefix_for(MAX_FRAME_LEN), b"short".to_vec()].concat(),
        ];
        for case in &cases {
            let plain = read_frame(&mut case.as_slice()).await;
            for cap in [1usize, 2, 4096] {
                let mut reader = tokio::io::BufReader::with_capacity(cap, case.as_slice());
                let buffered = read_frame_buf(&mut reader, &mut Vec::new()).await;
                let same = match (&plain, &buffered) {
                    (Err(ProtocolError::Closed), Err(ProtocolError::Closed))
                    | (Err(ProtocolError::BadLength), Err(ProtocolError::BadLength)) => true,
                    (
                        Err(ProtocolError::FrameTooLarge(a)),
                        Err(ProtocolError::FrameTooLarge(b)),
                    ) => a == b,
                    _ => false,
                };
                assert!(
                    same,
                    "{case:02x?} cap {cap}: read_frame {plain:?}, read_frame_buf {buffered:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_length_with_nothing_behind_it_sets_little_aside() {
        let wire = [prefix_for(MAX_FRAME_LEN), b"short".to_vec()].concat();
        assert!(matches!(
            read_frame(&mut wire.as_slice()).await,
            Err(ProtocolError::Closed)
        ));
        let mut reader = tokio::io::BufReader::new(wire.as_slice());
        let mut scratch = Vec::new();
        assert!(matches!(
            read_frame_buf(&mut reader, &mut scratch).await,
            Err(ProtocolError::Closed)
        ));
        assert!(
            scratch.capacity() <= INITIAL_READ_CAP * 2,
            "set aside {} bytes",
            scratch.capacity()
        );
    }

    #[tokio::test]
    async fn truncated_stream_is_an_error() {
        let frame = encode_frame(b"truncated").unwrap();
        let mut reader = &frame[..5];
        assert!(matches!(
            read_frame(&mut reader).await,
            Err(ProtocolError::Closed)
        ));
    }

    #[tokio::test]
    async fn fuzz_frame_decode_arbitrary_bytes_10k() {
        let mut seed = 0x517C_C1B7_2722_0A95u64;
        let mut next_u64 = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let mut buf = Vec::with_capacity(512);
        for i in 0..10_000usize {
            let len = (next_u64() as usize) % 256;
            buf.clear();
            for _ in 0..len {
                buf.push((next_u64() & 0xFF) as u8);
            }
            // 覆盖边界 LEB128 前缀（0、127、128、16383、MAX_FRAME_LEN、MAX_FRAME_LEN + 1、5 字节变长整数）
            match i % 7 {
                0 if !buf.is_empty() => buf[0] = (buf.len().saturating_sub(1).min(127)) as u8,
                1 if buf.len() >= 4 => {
                    buf[0] = 0x80;
                    buf[1] = 0x80;
                    buf[2] = 0x80;
                    buf[3] = 0x80;
                }
                2 => {
                    buf.clear();
                    buf.extend_from_slice(&prefix_for(MAX_FRAME_LEN + (i % 16)));
                }
                _ => {}
            }

            if let Ok(Some((payload, consumed))) = decode_frame(&buf) {
                assert!(payload.len() <= MAX_FRAME_LEN);
                assert!(consumed <= buf.len());
                assert!(consumed > payload.len());
                let reencoded = encode_frame(payload).unwrap();
                let (decoded_again, re_consumed) = decode_frame(&reencoded).unwrap().unwrap();
                assert_eq!(decoded_again, payload);
                assert_eq!(re_consumed, reencoded.len());
            }

            // 也对小前缀 / 任意切片 fuzz read_frame 与 read_frame_buf，
            // 条件是声明长度 <= buf.len()，这样就不会 10,000 次分配 1 MiB。
            if buf.first().is_none_or(|&b| b < 0x80) {
                let plain = read_frame(&mut buf.as_slice()).await;
                let mut buffered = tokio::io::BufReader::with_capacity(8, buf.as_slice());
                let mut scratch = Vec::new();
                match (plain, read_frame_buf(&mut buffered, &mut scratch).await) {
                    (Ok(Some(payload)), Ok(true)) => {
                        assert!(payload.len() < 128);
                        assert_eq!(payload, scratch);
                    }
                    (Ok(None), Ok(false)) | (Err(_), Err(_)) => {}
                    (a, b) => panic!("read_frame gave {a:?}, read_frame_buf gave {b:?}"),
                }
            }
        }
    }
}
