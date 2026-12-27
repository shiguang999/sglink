// SPDX-License-Identifier: AGPL-3.0-or-later
//! TLS 测试夹具：`rcgen` 生成测试 CA + 服务器证书，`tokio-rustls` 起一个
//! TLS 终结代理，把解密后的字节转发到明文 `RunningServer` 端口。
//!
//! 这样 `wss://127.0.0.1:<proxy>` 的 `/ws`、`/relay` 与 `https://` 的
//! `/api/relay-token` 都会走到真实的 `sglink-server`，无需给服务端加 TLS 分支。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

/// 测试 PKI：CA 证书 PEM 文件路径 + 由该 CA 签发的 `127.0.0.1`/`localhost`
/// 服务器证书（rustls `ServerConfig`）。
pub struct TestPki {
    /// CA 证书 PEM 路径（传给 `with_tls_extra_ca` 或 `SGLINK_TLS_EXTRA_CA`）。
    pub ca_path: PathBuf,
    server_config: Arc<rustls::ServerConfig>,
    _dir: tempfile::TempDir,
}

/// 生成一套新的测试 CA + 服务器证书。
pub fn test_pki() -> TestPki {
    let mut ca_params = CertificateParams::new(Vec::new()).expect("CA params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "SgLink Test CA");
    let ca_key = KeyPair::generate().expect("CA key");
    let ca_cert = ca_params.self_signed(&ca_key).expect("CA cert");
    let issuer = Issuer::from_params(&ca_params, &ca_key);

    let mut server_params =
        CertificateParams::new(vec!["127.0.0.1".to_string(), "localhost".to_string()])
            .expect("server params");
    server_params
        .distinguished_name
        .push(DnType::CommonName, "127.0.0.1");
    let server_key = KeyPair::generate().expect("server key");
    let server_cert = server_params
        .signed_by(&server_key, &issuer)
        .expect("server cert signed by CA");

    let dir = tempfile::tempdir().expect("tempdir");
    let ca_path = dir.path().join("ca.pem");
    std::fs::write(&ca_path, ca_cert.pem()).expect("write CA PEM");

    let certs = vec![CertificateDer::from(server_cert.der().to_vec())];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(server_key.serialize_der()));
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .expect("TLS server config");
    TestPki {
        ca_path,
        server_config: Arc::new(server_config),
        _dir: dir,
    }
}

/// TLS 终结代理：接受 TLS 连接，把明文字节双向转发到 `upstream`。
pub struct TlsProxy {
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl TlsProxy {
    /// 在 `127.0.0.1:0` 起一个 TLS 代理，转发到 `upstream`（通常是
    /// `RunningServer::signal_addr()`）。
    pub async fn start(upstream: SocketAddr, pki: &TestPki) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind TLS proxy");
        let addr = listener.local_addr().expect("proxy local addr");
        let acceptor = TlsAcceptor::from(Arc::clone(&pki.server_config));
        let (shutdown, mut shutdown_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => {
                        let Ok((tcp, _peer)) = accepted else { break };
                        let acceptor = acceptor.clone();
                        tokio::spawn(async move {
                            let Ok(mut tls) = acceptor.accept(tcp).await else {
                                return;
                            };
                            let Ok(mut upstream) = TcpStream::connect(upstream).await else {
                                return;
                            };
                            let _ = copy_bidirectional(&mut tls, &mut upstream).await;
                        });
                    }
                }
            }
        });
        Self {
            addr,
            shutdown: Some(shutdown),
            task,
        }
    }

    /// 代理监听地址（`wss://127.0.0.1:<port>`）。
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// 停止接受新连接并等待 accept 循环退出（已建立的连接随客户端关闭结束）。
    pub async fn shutdown(mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        let _ = self.task.await;
    }
}
