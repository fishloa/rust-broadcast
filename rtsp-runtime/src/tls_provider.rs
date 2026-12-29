//! The workspace's one `rustls` crypto provider: ring, in one place. Moving to aws-lc-rs replaces
//! the body of [`crypto_provider`] and nothing else.

use std::sync::Arc;

/// The crypto provider every TLS configuration of the workspace is built with.
#[must_use]
#[expect(
    deprecated,
    reason = "ring until aws-lc-rs is tried on all platforms (#5317)"
)]
pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}
