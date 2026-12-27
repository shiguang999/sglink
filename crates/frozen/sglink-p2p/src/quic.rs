// SPDX-License-Identifier: AGPL-3.0-or-later
//! 在**打洞成功的 UDP socket** 上承载 QUIC。
//!
//! 参考实现（PiuLink）在 ICE 打出路径后即用 QUIC 承载业务数据：
//! ```ignore
//! let path = ice::rendezvous(...).await?;        // 打洞
//! let socket = quic::Socket::new(path.local, path.peer, ...);
//! ```
//! 这里用 `quinn::Endpoint::new(config, server_config, udp_socket, runtime)`
//! 直接复用打洞用的 socket，避免重新绑定端口（重新绑定会换 NAT 映射，打洞就白做了）。

use std::net::SocketAddr;
use std::sync::Arc;

use quinn::{ClientConfig, Endpoint, EndpointConfig, ServerConfig};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

/// P2P 直连使用的 ALPN。
pub const ALPN: &[u8] = b"sglink-p2p/1";

/// 错误类型。
#[derive(Debug, thiserror::Error)]
pub enum QuicError {
    /// IO 错误。
    #[error("io: {0}")]
    Io(String),
    /// 证书/配置错误。
    #[error("tls: {0}")]
    Tls(String),
    /// 连接失败。
    #[error("connect: {0}")]
    Connect(String),
    /// 接收连接失败。
    #[error("accept: {0}")]
    Accept(String),
    /// 流读写失败。
    #[error("stream: {0}")]
    Stream(String),
}

/// 共享的多线程 tokio 运行时（QUIC 需要 reactor 一直存活）。
fn tokio_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME.get_or_init(|| {
        // rustls 需要显式安装 crypto provider（与 sglink-transport 保持一致）。
        // rustls 0.23.48 起把 ring provider 标记为 deprecated（缺后量子算法），
        // 但项目当前只用 ring；后续可切 aws-lc-rs。
        #[allow(deprecated)]
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .thread_name("sglink-p2p")
            .build()
            .expect("sglink-p2p runtime")
    })
}

/// quinn 运行时句柄（与上面同一个 tokio runtime）。
fn runtime() -> Arc<dyn quinn::Runtime> {
    static HANDLE: std::sync::OnceLock<Arc<dyn quinn::Runtime>> = std::sync::OnceLock::new();
    HANDLE
        .get_or_init(|| {
            let _ = tokio_runtime();
            Arc::new(quinn::TokioRuntime)
        })
        .clone()
}

/// 在共享 runtime 上阻塞执行。
pub(crate) fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio_runtime().block_on(future)
}

/// 生成自签证书（P2P 直连场景，指纹在信令阶段已交换/校验）。
fn self_signed() -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), QuicError> {
    let cert = rcgen::generate_simple_self_signed(vec!["sglink-p2p".to_string()])
        .map_err(|error| QuicError::Tls(error.to_string()))?;
    let key = PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
    Ok((cert.cert.der().clone(), PrivateKeyDer::Pkcs8(key)))
}

fn transport_config() -> quinn::TransportConfig {
    let mut config = quinn::TransportConfig::default();
    config.max_idle_timeout(Some(
        std::time::Duration::from_secs(30)
            .try_into()
            .expect("idle timeout"),
    ));
    config.keep_alive_interval(Some(std::time::Duration::from_secs(10)));
    config
}

/// 在已打洞的 socket 上创建 QUIC 端点。
///
/// - `server`: 是否同时作为服务端（被叫方需要，主叫方传 `false`）
pub fn endpoint_over_socket(
    socket: std::net::UdpSocket,
    server: bool,
) -> Result<Endpoint, QuicError> {
    let _guard = tokio_runtime().enter();
    let (cert, key) = self_signed()?;

    let server_config = if server {
        let mut tls = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key.clone_key())
            .map_err(|error| QuicError::Tls(error.to_string()))?;
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls)
            .map_err(|error| QuicError::Tls(error.to_string()))?;
        let mut config = ServerConfig::with_crypto(Arc::new(crypto));
        config.transport = Arc::new(transport_config());
        Some(config)
    } else {
        None
    };

    let mut endpoint = Endpoint::new(EndpointConfig::default(), server_config, socket, runtime())
        .map_err(|error| QuicError::Io(error.to_string()))?;

    if !server {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert).ok();
        let mut tls = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![ALPN.to_vec()];
        // P2P 直连：对端证书在信令阶段以指纹校验，这里跳过链验证
        tls.dangerous()
            .set_certificate_verifier(Arc::new(SkipVerify::new()));
        let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls)
            .map_err(|error| QuicError::Tls(error.to_string()))?;
        endpoint.set_default_client_config(ClientConfig::new(Arc::new(crypto)));
    }
    Ok(endpoint)
}

/// 主叫方：连到打洞得到的对端地址。
pub fn connect(endpoint: &Endpoint, peer: SocketAddr) -> Result<quinn::Connection, QuicError> {
    let _guard = tokio_runtime().enter();
    let connecting = endpoint
        .connect(peer, "sglink-p2p")
        .map_err(|error| QuicError::Connect(error.to_string()))?;
    block_on(async {
        connecting
            .await
            .map_err(|error| QuicError::Connect(error.to_string()))
    })
}

/// 被叫方：等待主叫方连入。
pub fn accept(endpoint: &Endpoint) -> Result<quinn::Connection, QuicError> {
    let _guard = tokio_runtime().enter();
    block_on(async {
        let incoming = endpoint
            .accept()
            .await
            .ok_or_else(|| QuicError::Accept("endpoint closed".to_string()))?;
        incoming
            .await
            .map_err(|error| QuicError::Accept(error.to_string()))
    })
}

/// 打开一条双向流（主叫方）。
pub fn open_bidirectional(
    connection: &quinn::Connection,
) -> Result<(quinn::SendStream, quinn::RecvStream), QuicError> {
    let _guard = tokio_runtime().enter();
    block_on(async {
        connection
            .open_bi()
            .await
            .map_err(|error| QuicError::Stream(error.to_string()))
    })
}

/// 接受一条双向流（被叫方）。
pub fn accept_bidirectional(
    connection: &quinn::Connection,
) -> Result<(quinn::SendStream, quinn::RecvStream), QuicError> {
    let _guard = tokio_runtime().enter();
    block_on(async {
        connection
            .accept_bi()
            .await
            .map_err(|error| QuicError::Stream(error.to_string()))
    })
}

/// 在连接上发送一段数据（单向流）。
pub fn send(connection: &quinn::Connection, payload: &[u8]) -> Result<(), QuicError> {
    let _guard = tokio_runtime().enter();
    block_on(async {
        let mut stream = connection
            .open_uni()
            .await
            .map_err(|error| QuicError::Stream(error.to_string()))?;
        stream
            .write_all(payload)
            .await
            .map_err(|error| QuicError::Stream(error.to_string()))?;
        stream
            .finish()
            .map_err(|error| QuicError::Stream(error.to_string()))?;
        Ok(())
    })
}

/// 接收一段数据（单向流）。
pub fn receive(connection: &quinn::Connection) -> Result<Vec<u8>, QuicError> {
    let _guard = tokio_runtime().enter();
    block_on(async {
        let mut stream = connection
            .accept_uni()
            .await
            .map_err(|error| QuicError::Stream(error.to_string()))?;
        let data = stream
            .read_to_end(64 * 1024)
            .await
            .map_err(|error| QuicError::Stream(error.to_string()))?;
        Ok(data)
    })
}

/// 关闭连接（必须在 runtime 上下文中释放 quinn 对象）。
pub fn close_connection(connection: quinn::Connection) {
    let _guard = tokio_runtime().enter();
    connection.close(0u32.into(), b"bye");
    // 等待 close 帧发出，避免接收方直接看到连接中断
    std::thread::sleep(std::time::Duration::from_millis(150));
    drop(connection);
}

/// 关闭端点（必须在 runtime 上下文中释放 quinn 对象）。
pub fn close_endpoint(endpoint: Endpoint) {
    let _guard = tokio_runtime().enter();
    endpoint.close(0u32.into(), b"bye");
    drop(endpoint);
}

/// P2P 场景的证书校验：跳过链验证（指纹在信令阶段校验）。
#[derive(Debug)]
struct SkipVerify {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl SkipVerify {
    fn new() -> Self {
        Self {
            // 已在 tokio_runtime() 初始化时安装默认 provider
            provider: rustls::crypto::CryptoProvider::get_default()
                .cloned()
                .expect("rustls crypto provider 未安装"),
        }
    }
}

impl rustls::client::danger::ServerCertVerifier for SkipVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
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
        cert: &rustls::pki_types::CertificateDer<'_>,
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
