// SPDX-License-Identifier: AGPL-3.0-or-later
//! QuicLink: QUIC transport for the SgLink interconnect channel.
//!
//! The interconnect channel only needs `Read + Write`, so a QUIC bidirectional
//! stream carries exactly the same frames as TCP (`uleb128(len) || CBOR`).
//! This crate provides:
//! - `server_endpoint` / `client_endpoint` (self-signed certs for LAN use)
//! - `QuicStream` adapting a QUIC bidi stream to `std::io::Read + Write`
//! - `handshake_over_quic` helper using the same `InterconnectHello` as TCP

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

/// ALPN protocol identifier for SgLink interconnect over QUIC.
pub const ALPN: &[u8] = b"sglink-interconnect/1";

/// Errors of the QUIC transport.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    /// QUIC/TLS setup or connection failure.
    #[error("quic error: {0}")]
    Quic(#[from] quinn::ConnectionError),
    /// Read/write failure on a stream.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Certificate generation failed.
    #[error("certificate error: {0}")]
    Cert(String),
    /// Connecting to the peer failed (bad address/config).
    #[error("connect error: {0}")]
    Connect(String),
    /// Channel-level failure (framing/handshake/capability).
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

/// Transport tuning: keep connections alive and allow large stream windows.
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

/// Block on a future using the shared multithread runtime (used by the sync API).
pub fn run<F: std::future::Future>(future: F) -> F::Output {
    runtime().block_on(future)
}

/// Server endpoint listening on `addr` with a self-signed certificate.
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

/// Client endpoint that trusts any SgLink certificate (LAN pairing model).
///
/// Production builds must pin the peer's certificate fingerprint obtained during
/// pairing; this helper exists for the local/LAN validation flow.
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
        Endpoint::client("127.0.0.1:0".parse().expect("addr")).map_err(TransportError::Io)?;
    endpoint.set_default_client_config(client_config);
    Ok(endpoint)
}

/// Connect to a QUIC peer and open the interconnect bidi stream.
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

/// Accept one QUIC connection and its first bidi stream.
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

/// Minimal certificate verifier used for the LAN pairing flow.
///
/// TODO(security): replace with certificate pinning against the fingerprint
/// obtained during pairing (`sglink-authz` ticket carries the device key).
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

/// Run a future to completion on a dedicated current-thread runtime.
///
/// The interconnect channel API is synchronous (`Read + Write`); quinn is async.
/// Each call builds a small runtime, which is fine for LAN event volumes.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    run(future)
}

/// Adapts a QUIC bidirectional stream to `std::io::Read + Write` so the same
/// interconnect framing/handshake code runs unchanged.
#[derive(Debug)]
pub struct QuicStream {
    // Holding a handle on the connection keeps the QUIC state alive for the
    // lifetime of the adapted stream (dropping the owner must not kill it).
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
        // quinn's stream API is async; the interconnect channel is sync. Bridge
        // by driving the future to completion on a current-thread runtime.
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

/// Initiator handshake over QUIC using the shared interconnect hello.
pub fn handshake_initiator(
    stream: &mut QuicStream,
    hello: &InterconnectHello,
) -> Result<Link, TransportError> {
    Ok(Link::handshake(stream, hello)?)
}

/// Responder handshake over QUIC using the shared interconnect hello.
pub fn handshake_responder(
    stream: &mut QuicStream,
    hello: &InterconnectHello,
) -> Result<Link, TransportError> {
    Ok(Link::handshake_responder(stream, hello)?)
}

/// Write a plain link message (used by tests and shells).
pub fn write_link_message(
    stream: &mut QuicStream,
    message: &LinkMessage,
) -> Result<(), TransportError> {
    write_message(stream, message)?;
    Ok(())
}

/// Read a plain link message.
pub fn read_link_message(stream: &mut QuicStream) -> Result<Option<LinkMessage>, TransportError> {
    Ok(read_message(stream)?)
}
