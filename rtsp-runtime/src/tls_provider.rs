//! The workspace's one `rustls` crypto provider: ring, in one place. Moving to aws-lc-rs replaces
//! the body of [`crypto_provider`] and nothing else.

use std::sync::Arc;

use rustls::DigitallySignedStruct;
use rustls::SignatureScheme;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::task::block_in_place;

/// The crypto provider every TLS configuration of the workspace is built with.
#[must_use]
#[expect(
    deprecated,
    reason = "ring until aws-lc-rs is tried on all platforms (#5317)"
)]
pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The operating system's certificate check, for a client configuration that trusts the platform
/// roots.
///
/// The check is a synchronous call into the operating system (Security framework, CryptoAPI with
/// revocation lookups, the Android verifier over JNI) made in the middle of the handshake; on a
/// multi-thread runtime it runs where the runtime may move the other tasks away, so one slow
/// check does not stall them. A current-thread runtime stays unprotected: its one thread waits.
///
/// # Errors
///
/// The platform verifier cannot be set up.
pub fn platform_verifier()
-> Result<Arc<dyn rustls::client::danger::ServerCertVerifier>, rustls::Error> {
    let platform = rustls_platform_verifier::Verifier::new(crypto_provider())?;
    Ok(Arc::new(OffRuntime(platform)))
}

#[derive(Debug)]
struct OffRuntime<V>(V);

impl<V: ServerCertVerifier> ServerCertVerifier for OffRuntime<V> {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let verify = || {
            self.0
                .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
        };
        match Handle::try_current().map(|handle| handle.runtime_flavor()) {
            Ok(RuntimeFlavor::MultiThread) => block_in_place(verify),
            _ => verify(),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const CHECK_TAKES: Duration = Duration::from_millis(400);

    #[derive(Debug)]
    struct Slow(Result<(), rustls::Error>);

    impl ServerCertVerifier for Slow {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            std::thread::sleep(CHECK_TAKES);
            self.0.clone().map(|()| ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }

        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            vec![SignatureScheme::ED25519]
        }
    }

    fn check(verifier: &dyn ServerCertVerifier) -> Result<ServerCertVerified, rustls::Error> {
        let name = ServerName::try_from("example.test").expect("a valid name");
        verifier.verify_server_cert(
            &CertificateDer::from(&[][..]),
            &[],
            &name,
            &[],
            UnixTime::now(),
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_slow_check_does_not_hold_up_other_tasks() {
        let verifier = Arc::new(OffRuntime(Slow(Ok(()))));
        let checking = tokio::spawn(async move { check(verifier.as_ref()).map(|_| ()) });
        std::thread::sleep(Duration::from_millis(50));
        let asked = Instant::now();
        tokio::spawn(async {}).await.expect("the probe task ran");
        assert!(asked.elapsed() < CHECK_TAKES / 2, "{:?}", asked.elapsed());
        assert_eq!(checking.await.expect("the check ran"), Ok(()));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_current_thread_runtime_checks_in_place() {
        assert!(check(&OffRuntime(Slow(Ok(())))).is_ok());
    }

    #[test]
    fn a_check_outside_a_runtime_runs() {
        assert!(check(&OffRuntime(Slow(Ok(())))).is_ok());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_certificate_stays_refused_with_its_error() {
        let refusal = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        let wrapped = check(&OffRuntime(Slow(Err(refusal.clone())))).expect_err("refused");
        let direct = check(&Slow(Err(refusal))).expect_err("refused");
        assert_eq!(wrapped, direct);
        assert_eq!(wrapped.to_string(), direct.to_string());
    }
}
