// SPDX-License-Identifier: AGPL-3.0-or-later
//! P2P 隧道：在打洞成功的 socket 上建 QUIC，并把**双向流**交给上层协议使用。
//!
//! 上层（`sglink-interconnect`）需要一条 `Read + Write` 的同步流；
//! [`P2pTunnel`] 负责：
//! 1. 在打洞 socket 上建 QUIC 端点
//! 2. 主叫方 `open_bi()` / 被叫方 `accept_bi()` 拿到双向流
//! 3. 拆成阻塞读写两半，拼成一个 `DuplexStream`

use std::net::SocketAddr;

use crate::duplex::{BlockingRecv, BlockingSend, QuicDuplex};
use crate::quic::{self, QuicError};

/// P2P 隧道角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// 主叫方（主动 `open_bi`）。
    Caller,
    /// 被叫方（等待 `accept_bi`）。
    Listener,
}

/// 已建立的 P2P 隧道。
pub struct P2pTunnel {
    endpoint: quinn::Endpoint,
    connection: quinn::Connection,
    duplex: QuicDuplex,
}

impl P2pTunnel {
    /// 主叫方：在打洞 socket 上连接对端地址并开一条双向流。
    pub fn connect(socket: std::net::UdpSocket, peer: SocketAddr) -> Result<Self, QuicError> {
        let endpoint = quic::endpoint_over_socket(socket, false)?;
        let connection = quic::connect(&endpoint, peer)?;
        let (send, recv) = quic::open_bidirectional(&connection)?;
        Ok(Self {
            endpoint,
            connection,
            duplex: QuicDuplex::split(recv, send),
        })
    }

    /// 被叫方：在打洞 socket 上等待主叫方连入并接受一条双向流。
    pub fn accept(socket: std::net::UdpSocket) -> Result<Self, QuicError> {
        let endpoint = quic::endpoint_over_socket(socket, true)?;
        let connection = quic::accept(&endpoint)?;
        let (send, recv) = quic::accept_bidirectional(&connection)?;
        Ok(Self {
            endpoint,
            connection,
            duplex: QuicDuplex::split(recv, send),
        })
    }

    /// 拆出阻塞读写两半（交给握手/接收线程）。
    ///
    /// 注意：QUIC 端点在流生命周期内必须保活，这里在后台保留一份引用，
    /// 由 QUIC 连接的关闭流程统一回收。
    pub fn into_parts(self) -> (BlockingRecv, BlockingSend) {
        let Self {
            endpoint,
            connection,
            duplex,
        } = self;
        std::mem::forget(endpoint);
        std::mem::forget(connection);
        duplex.into_parts()
    }

    /// 取出一条 `Read + Write` 的同步流（业务协议直接使用）。
    pub fn into_stream(self) -> DuplexStream {
        let (reader, writer) = self.into_parts();
        DuplexStream { reader, writer }
    }

    /// 连接的远端地址。
    pub fn remote_address(&self) -> SocketAddr {
        self.connection.remote_address()
    }
}

impl std::fmt::Debug for P2pTunnel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("P2pTunnel")
            .field("remote", &self.connection.remote_address())
            .finish()
    }
}

/// 把隧道两半拼成一条 `std::io::Read + Write` 的流。
pub struct DuplexStream {
    /// 读半边。
    pub reader: BlockingRecv,
    /// 写半边。
    pub writer: BlockingSend,
}

impl std::io::Read for DuplexStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buf)
    }
}

impl std::io::Write for DuplexStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.writer.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.writer.flush()
    }
}

impl std::fmt::Debug for DuplexStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DuplexStream").finish_non_exhaustive()
    }
}
