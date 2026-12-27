// SPDX-License-Identifier: AGPL-3.0-or-later
//! 把 QUIC 双向流包装成阻塞式 `Read + Write`，让现有基于同步 IO 的协议
//! （`sglink-interconnect` 的握手/帧通道）能直接跑在 P2P 直连上。
//!
//! 设计：每条 QUIC 双向流拆成「读半边」和「写半边」，各自在共享 tokio runtime 上
//! 阻塞执行；上层拿到的就是一个普通 `Read + Write`，无需改协议代码。

use std::io::{Read, Write};

use quinn::{RecvStream, SendStream};

use crate::quic::QuicError;

/// 阻塞式 QUIC 双向流。
pub struct QuicDuplex {
    /// 读半边。
    pub recv: BlockingRecv,
    /// 写半边。
    pub send: BlockingSend,
}

impl QuicDuplex {
    /// 拆分读写两半。
    pub fn split(recv: RecvStream, send: SendStream) -> Self {
        Self {
            recv: BlockingRecv { inner: recv },
            send: BlockingSend { inner: send },
        }
    }

    /// 拆成独立的读/写对象（可分别移动到不同线程）。
    pub fn into_parts(self) -> (BlockingRecv, BlockingSend) {
        (self.recv, self.send)
    }
}

impl std::fmt::Debug for QuicDuplex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuicDuplex").finish_non_exhaustive()
    }
}

/// 阻塞读（实现 `std::io::Read`）。
pub struct BlockingRecv {
    inner: RecvStream,
}

impl Read for BlockingRecv {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let stream = &mut self.inner;
        let result = crate::quic::block_on(async move { stream.read(buf).await });
        match result {
            Ok(Some(size)) => Ok(size),
            Ok(None) => Ok(0),
            Err(error) => Err(std::io::Error::other(QuicError::Stream(error.to_string()))),
        }
    }
}

impl std::fmt::Debug for BlockingRecv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockingRecv").finish_non_exhaustive()
    }
}

/// 阻塞写（实现 `std::io::Write`）。
pub struct BlockingSend {
    inner: SendStream,
}

impl Write for BlockingSend {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let stream = &mut self.inner;
        let data = buf.to_vec();
        let length = data.len();
        crate::quic::block_on(async move { stream.write_all(&data).await })
            .map_err(|error| std::io::Error::other(QuicError::Stream(error.to_string())))?;
        Ok(length)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl std::fmt::Debug for BlockingSend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockingSend").finish_non_exhaustive()
    }
}
