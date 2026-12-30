// SPDX-License-Identifier: AGPL-3.0-or-later
//! QuicLink：SgLink interconnect 通道的 QUIC 传输。
//!
//! interconnect 通道只需要 `Read + Write`，因此一条 QUIC 双向
//! 流承载的帧与 TCP 完全相同（`uleb128(len) || CBOR`）。
//! 本 crate 提供：
//! - `server_endpoint` / `client_endpoint`（局域网用的自签名证书）
//! - `QuicStream`：把 QUIC 双向流适配为 `std::io::Read + Write`
//! - `handshake_over_quic`：使用与 TCP 相同的 `InterconnectHello` 的辅助函数

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::sync::Arc;

use quinn::crypto::rustls::QuicClientConfig;
use quinn::{
    ClientConfig, Connection, Endpoint, RecvStream, SendStream, ServerConfig, TransportConfig,
    VarInt,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sglink_interconnect::InterconnectHello;
use sglink_interconnect::channel::{ChannelError, Link, LinkMessage, read_message, write_message};

/// QUIC 上 SgLink interconnect 的 ALPN 协议标识符。
pub const ALPN: &[u8] = b"sglink-interconnect/1";

/// QUIC 传输的错误。
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    /// QUIC/TLS 建立或连接失败。
    #[error("quic error: {0}")]
    Quic(#[from] quinn::ConnectionError),
    /// 流上读写失败。
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// 证书生成失败。
    #[error("certificate error: {0}")]
    Cert(String),
    /// 连接对端失败（地址/配置有误）。
    #[error("connect error: {0}")]
    Connect(String),
    /// 通道层失败（分帧/握手/能力）。
    #[error("channel error: {0}")]
    Channel(#[from] ChannelError),
}

fn self_signed() -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), TransportError> {
    let cert = rcgen::generate_simple_self_signed(vec!["sglink.local".to_string()])
        .map_err(|e| TransportError::Cert(e.to_string()))?;
    let cert_der = CertificateDer::from(cert.cert.der().to_vec());
    let key_der = PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
    Ok((cert_der, PrivateKeyDer::Pkcs8(key_der)))
}

/// 传输调优：保持连接存活，并允许较大的流窗口。
fn transport_config() -> TransportConfig {
    let mut config = TransportConfig::default();
    config.max_idle_timeout(Some(VarInt::from_u32(30_000).into()));
    config.keep_alive_interval(Some(std::time::Duration::from_secs(5)));
    config
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| {
        // ring 提供程序被标记 deprecated（新版本推荐 aws-lc-rs/PQ），但 ring 在
        // Android/OHOS 交叉编译时不引入额外本地依赖，因此这里显式沿用。
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .expect("tokio runtime")
    })
}

/// 使用共享的多线程 runtime 阻塞等待 future（供同步 API 使用）。
pub fn run<F: std::future::Future>(future: F) -> F::Output {
    runtime().block_on(future)
}

/// 监听 `addr` 的服务端端点，使用自签名证书。
pub fn server_endpoint(addr: SocketAddr) -> Result<Endpoint, TransportError> {
    let _guard = runtime().enter();
    server_endpoint_inner(addr)
}

fn server_endpoint_inner(addr: SocketAddr) -> Result<Endpoint, TransportError> {
    let (cert, key) = self_signed()?;
    let mut tls = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .map_err(|e| TransportError::Cert(e.to_string()))?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(tls)
            .map_err(|e| TransportError::Cert(e.to_string()))?,
    ));
    config.transport = Arc::new(transport_config());
    Endpoint::server(config, addr).map_err(TransportError::Io)
}

/// 信任任意 SgLink 证书的客户端端点（局域网配对模型）。
///
/// 生产构建必须固定（pin）在配对期间获得的对端证书指纹；
/// 此辅助函数仅用于本地/局域网验证流程。
pub fn client_endpoint() -> Result<Endpoint, TransportError> {
    let _guard = runtime().enter();
    let mut roots = rustls::RootCertStore::empty();
    let (cert, _) = self_signed()?;
    roots.add(cert).ok();
    let mut tls = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.dangerous()
        .set_certificate_verifier(Arc::new(SkipVerify::new()));
    let client_config = ClientConfig::new(Arc::new(
        QuicClientConfig::try_from(tls).map_err(|e| TransportError::Cert(e.to_string()))?,
    ));
    let mut endpoint =
        Endpoint::client("0.0.0.0:0".parse().expect("addr")).map_err(TransportError::Io)?;
    endpoint.set_default_client_config(client_config);
    Ok(endpoint)
}

/// 连接一个 QUIC 对端并打开 interconnect 双向流。
pub fn connect(
    endpoint: &Endpoint,
    remote: SocketAddr,
) -> Result<(Connection, QuicStream), TransportError> {
    run(async {
        let connection = endpoint
            .connect(remote, "sglink.local")
            .map_err(|e| TransportError::Connect(e.to_string()))?
            .await?;
        let (send, recv) = connection.open_bi().await?;
        let stream = QuicStream::new(connection.clone(), send, recv);
        Ok::<_, TransportError>((connection, stream))
    })
}

/// 接受一条 QUIC 连接及其第一条双向流。
pub fn accept(endpoint: &Endpoint) -> Result<(Connection, QuicStream), TransportError> {
    run(async {
        let incoming = endpoint
            .accept()
            .await
            .ok_or(TransportError::Cert("endpoint closed".into()))?;
        let connection = incoming.await?;
        let (send, recv) = connection.accept_bi().await?;
        let stream = QuicStream::new(connection.clone(), send, recv);
        Ok::<_, TransportError>((connection, stream))
    })
}

/// 局域网配对流程使用的最小证书校验器。
///
/// TODO(security): 应改为针对配对时获得的指纹做证书固定
/// （`sglink-authz` 票据携带设备密钥）。
#[derive(Debug)]
struct SkipVerify {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl SkipVerify {
    fn new() -> Self {
        Self {
            #[allow(deprecated)]
            provider: rustls::crypto::CryptoProvider::get_default()
                .cloned()
                .unwrap_or_else(|| Arc::new(rustls::crypto::ring::default_provider())),
        }
    }
}

impl rustls::client::danger::ServerCertVerifier for SkipVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 在专用的当前线程 runtime 上把 future 运行到完成。
///
/// interconnect 通道 API 是同步的（`Read + Write`），而 quinn 是异步的。
/// 每次调用都会建一个小 runtime，对局域网的事件量来说足够。
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    run(future)
}

/// 把 QUIC 双向流适配为 `std::io::Read + Write`，这样同一套
/// interconnect 分帧/握手代码可以原样运行。
#[derive(Debug)]
pub struct QuicStream {
    // 持有连接句柄可以在适配流的整个生命周期内保持 QUIC 状态存活
    // （丢弃拥有者不能把它杀掉）。
    _connection: Connection,
    send: SendStream,
    recv: RecvStream,
    pending: Vec<u8>,
    eof: bool,
}

impl QuicStream {
    fn new(connection: Connection, send: SendStream, recv: RecvStream) -> Self {
        Self {
            _connection: connection,
            send,
            recv,
            pending: Vec::new(),
            eof: false,
        }
    }
}

impl Read for QuicStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.pending.is_empty() {
            let n = self.pending.len().min(buf.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            return Ok(n);
        }
        if self.eof {
            return Ok(0);
        }
        // quinn 的流 API 是异步的，而 interconnect 通道是同步的。桥接方式
        // 是在当前线程 runtime 上把 future 驱动到完成。
        let chunk = block_on(self.recv.read_chunk(usize::MAX, true))
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        match chunk {
            Some(chunk) => {
                self.pending.extend_from_slice(&chunk.bytes);
                let n = self.pending.len().min(buf.len());
                buf[..n].copy_from_slice(&self.pending[..n]);
                self.pending.drain(..n);
                Ok(n)
            }
            None => {
                self.eof = true;
                Ok(0)
            }
        }
    }
}

impl Write for QuicStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        block_on(self.send.write_all(buf)).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 使用共享的 interconnect hello 在 QUIC 上发起握手。
pub fn handshake_initiator(
    stream: &mut QuicStream,
    hello: &InterconnectHello,
) -> Result<Link, TransportError> {
    Ok(Link::handshake(stream, hello)?)
}

/// 使用共享的 interconnect hello 在 QUIC 上应答握手。
pub fn handshake_responder(
    stream: &mut QuicStream,
    hello: &InterconnectHello,
) -> Result<Link, TransportError> {
    Ok(Link::handshake_responder(stream, hello)?)
}

/// 写一条普通链路消息（供测试与外壳使用）。
pub fn write_link_message(
    stream: &mut QuicStream,
    message: &LinkMessage,
) -> Result<(), TransportError> {
    write_message(stream, message)?;
    Ok(())
}

/// 读一条普通链路消息。
pub fn read_link_message(stream: &mut QuicStream) -> Result<Option<LinkMessage>, TransportError> {
    Ok(read_message(stream)?)
}
