//! `rtsps://` transport security: this crate's own TLS configuration and stream types.
//!
//! No TLS library type appears in the public API: a caller names the trust roots, an optional
//! client identity and the ALPN protocols here, and the crate builds the TLS library's
//! configuration from them. Certificates and the private key are opaque DER blobs the crate
//! hands to the library without reading; the private key is PKCS#8, PKCS#1 (RSA) or SEC1 (EC).

use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::error::{Error, Result};

fn config_error(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Error {
    Error::TlsConfig {
        source: source.into(),
    }
}

/// A certificate chain and its private key, as DER: the chain leaf first, the key PKCS#8, PKCS#1
/// (`RSA PRIVATE KEY` in PEM) or SEC1 (`EC PRIVATE KEY`).
#[derive(Clone, PartialEq, Eq)]
pub struct TlsIdentity {
    certificate_chain: Vec<Vec<u8>>,
    private_key: Vec<u8>,
}

impl TlsIdentity {
    /// An identity from DER certificates (leaf first) and a DER private key.
    #[must_use]
    pub fn new(certificate_chain: Vec<Vec<u8>>, private_key: Vec<u8>) -> Self {
        Self {
            certificate_chain,
            private_key,
        }
    }

    fn parts(
        &self,
    ) -> (
        Vec<rustls::pki_types::CertificateDer<'static>>,
        rustls::pki_types::PrivateKeyDer<'static>,
    ) {
        (
            self.certificate_chain
                .iter()
                .cloned()
                .map(rustls::pki_types::CertificateDer::from)
                .collect(),
            rustls::pki_types::PrivateKeyDer::try_from(self.private_key.as_slice()).map_or_else(
                |_| rustls::pki_types::PrivateKeyDer::Pkcs8(self.private_key.clone().into()),
                |key| key.clone_key(),
            ),
        )
    }
}

impl fmt::Debug for TlsIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsIdentity")
            .field("certificates", &self.certificate_chain.len())
            .finish_non_exhaustive()
    }
}

/// The certificates a client trusts the server's chain to end in.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TlsRoots {
    /// The operating system's trust store (a private CA installed in the OS is trusted).
    Platform,
    /// Exactly these DER certificates: a self-signed camera certificate, or a private CA.
    Certificates(Vec<Vec<u8>>),
}

impl TlsRoots {
    /// Stable label for this choice.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Platform => "platform",
            Self::Certificates(_) => "certificates",
        }
    }
}

broadcast_core::impl_spec_display!(TlsRoots);

/// How an `rtsps://` client verifies the server and presents itself.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TlsClientConfig {
    /// The trust roots the server's chain is verified against.
    pub roots: TlsRoots,
    /// The certificate the client presents when the server asks for one.
    pub identity: Option<TlsIdentity>,
    /// ALPN protocol names offered, most preferred first; none offers no ALPN extension.
    pub alpn: Vec<Vec<u8>>,
}

impl TlsClientConfig {
    /// A client verifying against `roots`, presenting no certificate and offering no ALPN.
    #[must_use]
    pub fn new(roots: TlsRoots) -> Self {
        Self {
            roots,
            identity: None,
            alpn: Vec::new(),
        }
    }

    /// The operating system's trust store, the default for `rtsps://` to a well-known server.
    #[must_use]
    pub fn platform_roots() -> Self {
        Self::new(TlsRoots::Platform)
    }

    /// The same configuration presenting `identity`.
    #[must_use]
    pub fn with_client_identity(mut self, identity: TlsIdentity) -> Self {
        self.identity = Some(identity);
        self
    }

    /// The same configuration offering `alpn`.
    #[must_use]
    pub fn with_alpn(mut self, alpn: Vec<Vec<u8>>) -> Self {
        self.alpn = alpn;
        self
    }

    fn build(&self) -> Result<rustls::ClientConfig> {
        let builder =
            rustls::ClientConfig::builder_with_provider(crate::tls_provider::crypto_provider())
                .with_safe_default_protocol_versions()
                .map_err(config_error)?;
        let with_roots = match &self.roots {
            TlsRoots::Platform => builder.dangerous().with_custom_certificate_verifier(
                crate::tls_provider::platform_verifier().map_err(config_error)?,
            ),
            TlsRoots::Certificates(certificates) => {
                let mut store = rustls::RootCertStore::empty();
                for certificate in certificates {
                    store
                        .add(rustls::pki_types::CertificateDer::from(certificate.clone()))
                        .map_err(config_error)?;
                }
                builder.with_root_certificates(store)
            }
        };
        let mut config = match &self.identity {
            Some(identity) => {
                let (chain, key) = identity.parts();
                with_roots
                    .with_client_auth_cert(chain, key)
                    .map_err(config_error)?
            }
            None => with_roots.with_no_client_auth(),
        };
        config.alpn_protocols = self.alpn.clone();
        Ok(config)
    }
}

/// How an `rtsps://` server presents itself.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TlsServerConfig {
    /// The certificate chain and key the server presents.
    pub identity: TlsIdentity,
    /// ALPN protocol names accepted, most preferred first; none accepts no ALPN extension.
    pub alpn: Vec<Vec<u8>>,
}

impl TlsServerConfig {
    /// A server presenting `identity`, accepting no ALPN.
    #[must_use]
    pub fn new(identity: TlsIdentity) -> Self {
        Self {
            identity,
            alpn: Vec::new(),
        }
    }

    /// The same configuration accepting `alpn`.
    #[must_use]
    pub fn with_alpn(mut self, alpn: Vec<Vec<u8>>) -> Self {
        self.alpn = alpn;
        self
    }

    fn build(&self) -> Result<rustls::ServerConfig> {
        let (chain, key) = self.identity.parts();
        let mut config =
            rustls::ServerConfig::builder_with_provider(crate::tls_provider::crypto_provider())
                .with_safe_default_protocol_versions()
                .map_err(config_error)?
                .with_no_client_auth()
                .with_single_cert(chain, key)
                .map_err(config_error)?;
        config.alpn_protocols = self.alpn.clone();
        Ok(config)
    }
}

macro_rules! tls_stream {
    ($(#[$meta:meta])* $name:ident, $inner:ty) => {
        $(#[$meta])*
        pub struct $name<T>($inner);

        impl<T> fmt::Debug for $name<T> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }

        impl<T: AsyncRead + AsyncWrite + Unpin> AsyncRead for $name<T> {
            fn poll_read(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_read(cx, buf)
            }
        }

        impl<T: AsyncRead + AsyncWrite + Unpin> AsyncWrite for $name<T> {
            fn poll_write(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                Pin::new(&mut self.0).poll_write(cx, buf)
            }

            fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_flush(cx)
            }

            fn poll_shutdown(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_shutdown(cx)
            }
        }
    };
}

tls_stream!(
    /// A client-side TLS stream over `T`, as `AsyncRead + AsyncWrite`.
    TlsClientStream,
    tokio_rustls::client::TlsStream<T>
);
tls_stream!(
    /// A server-side TLS stream over `T`, as `AsyncRead + AsyncWrite`.
    TlsServerStream,
    tokio_rustls::server::TlsStream<T>
);

/// Runs the client TLS handshake over `transport` for `server_name` (SNI and certificate
/// validation), unbounded in time: the caller bounds it.
///
/// # Errors
///
/// [`Error::TlsConfig`] when `config` cannot be built, [`Error::Tls`] when `server_name` is not
/// a valid TLS server name, and an I/O error when the handshake fails.
pub async fn connect<T>(
    transport: T,
    server_name: &str,
    config: &TlsClientConfig,
) -> Result<TlsClientStream<T>>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config.build()?));
    let name = rustls::pki_types::ServerName::try_from(server_name.to_string()).map_err(|e| {
        Error::Tls {
            server_name: server_name.to_string(),
            source: Box::new(e),
        }
    })?;
    connector
        .connect(name, transport)
        .await
        .map(TlsClientStream)
        .map_err(|e| crate::io::io_err(crate::error::IoContext::TlsHandshake, e))
}

/// Runs the server TLS handshake over `transport`, unbounded in time: the caller bounds it.
///
/// # Errors
///
/// [`Error::TlsConfig`] when `config` cannot be built, and an I/O error when the handshake
/// fails.
pub async fn accept<T>(transport: T, config: &TlsServerConfig) -> Result<TlsServerStream<T>>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config.build()?));
    acceptor
        .accept(transport)
        .await
        .map(TlsServerStream)
        .map_err(|e| crate::io::io_err(crate::error::IoContext::TlsHandshake, e))
}
