use rustls::crypto::ring::{DEFAULT_CIPHER_SUITES, DEFAULT_KX_GROUPS};
use rustls::{CipherSuite, NamedGroup, SignatureScheme};

use rtsp_runtime::tls_provider::crypto_provider;

#[test]
fn suites_and_groups_are_rustls_own_defaults_in_its_order() {
    let provider = crypto_provider();
    let suites: Vec<_> = provider.cipher_suites.iter().map(|s| s.suite()).collect();
    let rustls_suites: Vec<_> = DEFAULT_CIPHER_SUITES.iter().map(|s| s.suite()).collect();
    assert_eq!(suites, rustls_suites);
    let groups: Vec<_> = provider.kx_groups.iter().map(|g| g.name()).collect();
    let rustls_groups: Vec<_> = DEFAULT_KX_GROUPS.iter().map(|g| g.name()).collect();
    assert_eq!(groups, rustls_groups);
}

#[test]
fn the_preferred_group_is_p384_then_x25519_then_p256() {
    let groups: Vec<_> = crypto_provider()
        .kx_groups
        .iter()
        .map(|g| g.name())
        .collect();
    assert_eq!(
        groups,
        [
            NamedGroup::secp384r1,
            NamedGroup::X25519,
            NamedGroup::secp256r1
        ]
    );
}

#[test]
fn both_protocol_versions_have_suites() {
    let suites: Vec<_> = crypto_provider()
        .cipher_suites
        .iter()
        .map(|s| s.suite())
        .collect();
    assert!(suites.contains(&CipherSuite::TLS13_AES_256_GCM_SHA384));
    assert!(suites.contains(&CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256));
}

#[test]
fn signature_schemes_lead_with_ecdsa_p384() {
    let provider = crypto_provider();
    let schemes: Vec<_> = provider
        .signature_verification_algorithms
        .mapping
        .iter()
        .map(|(scheme, _)| *scheme)
        .collect();
    assert_eq!(schemes[0], SignatureScheme::ECDSA_NISTP384_SHA384);
    assert!(schemes.contains(&SignatureScheme::ED25519));
}

#[test]
fn the_random_source_fills_distinct_buffers() {
    let provider = crypto_provider();
    let (mut a, mut b) = ([0_u8; 32], [0_u8; 32]);
    provider.secure_random.fill(&mut a).expect("random");
    provider.secure_random.fill(&mut b).expect("random");
    assert_ne!(a, b);
    assert_ne!(a, [0_u8; 32]);
}

#[test]
fn the_provider_is_not_fips() {
    assert!(!crypto_provider().fips());
}
