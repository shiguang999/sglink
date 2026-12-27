// SPDX-License-Identifier: AGPL-3.0-or-later
//! TLS（`wss://` / `https://`）客户端支持。
//!
//! `sglink-link` 的 WebSocket（`/ws`、`/relay`）与手写 HTTP/1.1（`/api/relay-token`）
//! 都可以走 TLS：
//!
//! - 根证书：系统信任库（`rustls-native-certs`，macOS Keychain / Linux CA bundle），
//!   另可追加额外 PEM（[`EXTRA_CA_ENV`] = `SGLINK_TLS_EXTRA_CA`，指向 PEM 文件，
//!   其中的证书追加为受信任 root）。自签 / 私有 CA 的测试与内网部署用这个机制。
//! - WebSocket：`tokio-tungstenite` 0.29 的 `rustls-tls-native-roots` 路径；
//!   需要额外 CA 时用 `Connector::Rustls` 传入自建 `ClientConfig`。
//! - 手写 HTTP/1.1：先用 [`connect_stream`] 建立 `tokio-rustls` 流，再按原有明文逻辑
//!   读写请求/响应（不引入 `reqwest` / `hyper`）。
//!
//! 未做：客户端证书（mTLS）、证书固定（pinning）、自定义 SNI 覆盖。TLS 的
//! `SGLINK_TLS_EXTRA_CA` 只在建立连接时读取，不做进程级缓存（测试里改环境变量 /
//! 显式传 `with_tls_extra_ca` 都会立即生效）。
//!
//! # 示例
//!
//! ```no_run
//! use sglink_link::tls;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // 默认：系统 roots；若设置了 SGLINK_TLS_EXTRA_CA 则追加该 PEM 中的 CA。
//! let config = tls::client_config(None)?;
//! # let _ = config;
//! // 显式额外 CA（优先于环境变量）：
//! let config = tls::client_config(Some(std::path::Path::new("/etc/sglink/private-ca.pem")))?;
//! # let _ = config;
//! # Ok(())
//! # }
//! ```

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async, connect_async_tls_with_config,
};

use crate::error::LinkError;

/// 额外受信任 CA 的环境变量名：指向 PEM 文件（可包含多个 `CERTIFICATE` 块）。
///
/// 设置后其中的证书会追加到系统 roots；未设置（或为空）时只用系统 roots。
pub const EXTRA_CA_ENV: &str = "SGLINK_TLS_EXTRA_CA";

/// 已建立的明文 TCP 或 TLS 字节流，供手写 HTTP/1.1 客户端使用。
pub trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncStream for T {}

/// TLS 配置 / 连接错误。
///
/// `sglink-link` 的公开错误类型是 [`LinkError`]；本类型用于 [`tls`] 模块的
/// 配置与建连辅助函数，并由 `sglink-flow` 复用以映射到自己的错误类型。
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// `host:port` / `[::1]:port` 无法解析。
    #[error("invalid authority {input:?}: {reason}")]
    Authority {
        /// 原始 authority 字符串。
        input: String,
        /// 拒绝原因。
        reason: &'static str,
    },
    /// TCP 建连失败。
    #[error("connect to {authority}: {source}")]
    Connect {
        /// 目标 `host:port`。
        authority: String,
        /// 底层 I/O 错误。
        source: io::Error,
    },
    /// 无法读取额外 CA 文件。
    #[error("read TLS extra CA file {path}: {source}")]
    ExtraCaIo {
        /// CA 文件路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        source: io::Error,
    },
    /// 额外 CA 文件里没有证书。
    #[error("no certificates found in TLS extra CA file {path}")]
    ExtraCaEmpty {
        /// CA 文件路径。
        path: PathBuf,
    },
    /// 额外 CA 文件里的证书无法解析或加入 root store。
    #[error("invalid certificate in TLS extra CA file {path}: {reason}")]
    ExtraCaInvalid {
        /// CA 文件路径。
        path: PathBuf,
        /// 解析错误。
        reason: String,
    },
    /// 服务端名字（DNS 名或 IP）不能用于 TLS SNI / 证书校验。
    #[error("invalid TLS server name {name:?}: {reason}")]
    ServerName {
        /// 主机名。
        name: String,
        /// 解析错误。
        reason: String,
    },
    /// TLS 握手失败（证书不受信任、域名不匹配等）。
    #[error("TLS handshake with {authority} failed: {source}")]
    Handshake {
        /// 目标 `host:port`。
        authority: String,
        /// 底层 I/O 错误（通常包装 rustls 的证书校验错误）。
        source: io::Error,
    },
    /// rustls `ClientConfig` 构建失败。
    #[error("TLS client configuration failed: {0}")]
    Config(String),
    /// 既没有系统 root，也没有可用的额外 CA。
    #[error("no trusted root certificates (system store is empty and {EXTRA_CA_ENV} is not set)")]
    NoRoots,
}

/// 读取 `SGLINK_TLS_EXTRA_CA`；未设置或为空时返回 `None`。
pub fn extra_ca_path() -> Option<PathBuf> {
    std::env::var_os(EXTRA_CA_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// 构造 rustls 客户端配置：系统 roots + 可选额外 CA PEM。
///
/// `extra_ca` 为 `Some(path)` 时使用该 PEM 文件（仍保留系统 roots）；为 `None` 时
/// 读取 [`EXTRA_CA_ENV`]。额外 CA 文件必须存在、可读，且至少包含一个可解析的
/// `CERTIFICATE` PEM 块，否则返回 [`TlsError`]。
///
/// # Errors
///
/// 额外 CA 读取/解析失败，或系统 roots 与额外 CA 都为空时返回 [`TlsError`]。
pub fn client_config(extra_ca: Option<&Path>) -> Result<Arc<ClientConfig>, TlsError> {
    let mut roots = RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    let _ = roots.add_parsable_certificates(native.certs);
    let extra_ca = match extra_ca {
        Some(path) => Some(path.to_path_buf()),
        None => extra_ca_path(),
    };
    if let Some(path) = extra_ca.as_deref() {
        add_extra_ca(&mut roots, path)?;
    }
    if roots.is_empty() {
        return Err(TlsError::NoRoots);
    }
    // ring 提供程序被标记 deprecated（新版本推荐 aws-lc-rs/PQ），但 ring 在
    // Android/OHOS 交叉编译时不引入额外本地依赖，因此这里显式沿用。
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| TlsError::Config(error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// 把 PEM 文件中的证书追加到 `roots`。
fn add_extra_ca(roots: &mut RootCertStore, path: &Path) -> Result<(), TlsError> {
    let file = std::fs::File::open(path).map_err(|source| TlsError::ExtraCaIo {
        path: path.to_path_buf(),
        source,
    })?;
    let mut reader = std::io::BufReader::new(file);
    let certs = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| TlsError::ExtraCaInvalid {
            path: path.to_path_buf(),
            reason: error.to_string(),
        })?;
    if certs.is_empty() {
        return Err(TlsError::ExtraCaEmpty {
            path: path.to_path_buf(),
        });
    }
    for cert in certs {
        roots.add(cert).map_err(|error| TlsError::ExtraCaInvalid {
            path: path.to_path_buf(),
            reason: error.to_string(),
        })?;
    }
    Ok(())
}

/// 把 `host:port` / `[::1]:port` 拆成 `(host, port)`（IPv6 去掉方括号）。
///
/// # Errors
///
/// authority 缺端口、端口不是 `u16` 或主机为空时返回 [`TlsError::Authority`]。
pub fn split_authority(authority: &str) -> Result<(&str, u16), TlsError> {
    let trimmed = authority.trim();
    let invalid = |reason| TlsError::Authority {
        input: authority.to_string(),
        reason,
    };
    let (host, port) = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split_once("]:")
            .ok_or_else(|| invalid("expected `[ipv6]:port`"))?
    } else {
        trimmed
            .rsplit_once(':')
            .ok_or_else(|| invalid("missing port; expected `host:port`"))?
    };
    if host.is_empty() {
        return Err(invalid("empty host; expected `host:port`"));
    }
    let port = port
        .parse::<u16>()
        .map_err(|_| invalid("invalid port; expected `host:port`"))?;
    Ok((host, port))
}

/// 建立到 `authority` 的字节流：`tls == false` 时是明文 TCP，`true` 时做 TLS 握手。
///
/// TLS 的根证书来自 [`client_config`]（系统 roots + 可选额外 CA）。
///
/// # Errors
///
/// authority 非法、TCP 建连失败、额外 CA 不可用或 TLS 握手失败时返回 [`TlsError`]。
pub async fn connect_stream(
    authority: &str,
    tls: bool,
    extra_ca: Option<&Path>,
) -> Result<Box<dyn AsyncStream>, TlsError> {
    let (host, port) = split_authority(authority)?;
    let tcp = TcpStream::connect((host, port))
        .await
        .map_err(|source| TlsError::Connect {
            authority: authority.to_string(),
            source,
        })?;
    if !tls {
        return Ok(Box::new(tcp));
    }
    let config = client_config(extra_ca)?;
    let server_name =
        ServerName::try_from(host.to_string()).map_err(|error| TlsError::ServerName {
            name: host.to_string(),
            reason: error.to_string(),
        })?;
    let stream = TlsConnector::from(config)
        .connect(server_name, tcp)
        .await
        .map_err(|source| TlsError::Handshake {
            authority: authority.to_string(),
            source,
        })?;
    Ok(Box::new(stream))
}

/// 打开一个 WebSocket：`tls == false` 用 `connect_async`（明文 `ws://`），
/// `tls == true` 用 `connect_async_tls_with_config` + `Connector::Rustls`（`wss://`）。
pub(crate) async fn connect_websocket(
    url: &str,
    tls: bool,
    extra_ca: Option<&Path>,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, LinkError> {
    if !tls {
        let (stream, _response) = connect_async(url).await?;
        return Ok(stream);
    }
    let config = client_config(extra_ca)?;
    let connector = Connector::Rustls(config);
    let (stream, _response) =
        connect_async_tls_with_config(url, None, false, Some(connector)).await?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_authority_handles_hosts_ipv6_and_errors() {
        assert_eq!(
            split_authority("127.0.0.1:9585").expect("ipv4"),
            ("127.0.0.1", 9585)
        );
        assert_eq!(
            split_authority("relay.example.com:9585").expect("dns"),
            ("relay.example.com", 9585)
        );
        assert_eq!(split_authority("[::1]:9585").expect("ipv6"), ("::1", 9585));
        for bad in [
            "",
            "127.0.0.1",
            ":9585",
            "127.0.0.1:x",
            "[::1]",
            "host:70000",
        ] {
            assert!(
                matches!(split_authority(bad), Err(TlsError::Authority { .. })),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn missing_extra_ca_is_reported() {
        let error = client_config(Some(Path::new("/definitely/not/a/ca.pem"))).unwrap_err();
        assert!(matches!(error, TlsError::ExtraCaIo { .. }), "{error:?}");
    }

    #[test]
    fn non_pem_extra_ca_is_reported() {
        let file = tempfile::NamedTempFile::new().expect("temp file");
        std::fs::write(file.path(), b"not a pem file").expect("write");
        let error = client_config(Some(file.path())).unwrap_err();
        assert!(matches!(error, TlsError::ExtraCaEmpty { .. }), "{error:?}");
    }

    #[test]
    fn client_config_accepts_an_extra_ca() {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
            .expect("self-signed cert");
        let file = tempfile::NamedTempFile::new().expect("temp file");
        std::fs::write(file.path(), cert.cert.pem()).expect("write pem");
        let config = client_config(Some(file.path())).expect("config with extra CA");
        assert!(config.alpn_protocols.is_empty());
    }
}
