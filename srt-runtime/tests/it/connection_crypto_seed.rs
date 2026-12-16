//! Per-connection stream-key derivation on the listener/rendezvous paths
//! (issue #4973): the library derives fresh Salt/SEK from one caller-supplied
//! seed per connection, so two connections never reuse an AES-CTR keystream
//! (`private/specs-verified/rules/srt-crypto.md`, §6.2.1).

#![cfg(feature = "crypto")]

use srt_runtime::caller::CallerHandshake;
use srt_runtime::handshake_sm::{CryptoConfig, HandshakeConfig, HandshakeOutput};
use srt_runtime::listener::ListenerHandshake;
use srt_runtime::packet::EncryptionField;
use srt_runtime::rendezvous::RendezvousHandshake;

fn seeded_config(seed: &[u8], connection: u64) -> srt_runtime::Result<HandshakeConfig> {
    crate::handshake_config()
        .with_encryption_field(EncryptionField::Aes128)
        .with_crypto_seed(b"shared passphrase".to_vec(), seed.to_vec(), connection)
}

fn derived_keys(config: &HandshakeConfig) -> (Vec<u8>, [u8; srt_runtime::crypto::SALT_LEN]) {
    let crypto = config.crypto.as_ref().expect("derived crypto config");
    (crypto.sek.clone(), crypto.salt)
}

fn handshake_send(outputs: &[HandshakeOutput]) -> Vec<u8> {
    outputs
        .iter()
        .find_map(|out| match out {
            HandshakeOutput::Send(bytes) => Some(bytes.clone()),
            _ => None,
        })
        .expect("send output")
}

/// Drive a full caller/listener exchange, returning the keys the listener negotiated.
fn listener_keys(config: &HandshakeConfig) -> (Vec<u8>, [u8; srt_runtime::crypto::SALT_LEN]) {
    let caller_cfg = crate::handshake_config()
        .with_encryption_field(EncryptionField::Aes128)
        .with_crypto(Some(CryptoConfig::new(
            b"shared passphrase".to_vec(),
            [0x33; srt_runtime::crypto::SALT_LEN],
            vec![0x44; 16],
        )));
    let mut caller = CallerHandshake::new(0x1111_1111, caller_cfg);
    let mut listener = ListenerHandshake::new(0x2222_2222, 0xC0FF_EE00, config.clone());
    let induction = caller.start().expect("induction");
    let response = handshake_send(&listener.feed_bytes(&induction).expect("induction"));
    let conclusion = handshake_send(&caller.feed_bytes(&response).expect("response"));
    let final_response = handshake_send(&listener.feed_bytes(&conclusion).expect("conclusion"));
    let _ = caller.feed_bytes(&final_response).expect("final response");
    let params = listener.negotiated().expect("listener connected");
    (
        params.sek.as_ref().expect("SEK").to_vec(),
        params.salt.expect("Salt"),
    )
}

#[test]
fn listener_connections_never_reuse_stream_key_or_salt() {
    let seed = [0xA5u8; srt_runtime::handshake_sm::KEY_SEED_DERIVATION_LEN];
    let mut observed = Vec::new();
    for connection in 0..3u64 {
        let config = seeded_config(&seed, connection).expect("seeded config");
        let derived = derived_keys(&config);
        let (sek, salt) = listener_keys(&config);
        assert_eq!(sek, vec![0x44; 16], "responder recovers the caller's SEK");
        assert_eq!(salt, [0x33; srt_runtime::crypto::SALT_LEN]);
        assert_ne!(
            derived.0, sek,
            "the listener's own config must not carry the caller's raw SEK"
        );
        observed.push(derived);
    }
    for first in 0..observed.len() {
        for second in first + 1..observed.len() {
            assert_ne!(
                observed[first], observed[second],
                "connections {first} and {second} reused key material"
            );
        }
    }
}

#[test]
fn rendezvous_connections_never_share_sek_and_salt() {
    let seed = [0x5Au8; srt_runtime::handshake_sm::KEY_SEED_DERIVATION_LEN];
    let mut observed = Vec::new();
    for connection in 0..3u64 {
        let config = seeded_config(&seed, connection).expect("seeded config");
        let mut handshake = RendezvousHandshake::new(0x1111_1111, 0xC0FF_EE00, config.clone());
        handshake.start().expect("wavehand");
        observed.push(derived_keys(&config));
    }
    for first in 0..observed.len() {
        for second in first + 1..observed.len() {
            assert_ne!(
                observed[first], observed[second],
                "connections {first} and {second} sent identical key material"
            );
        }
    }
}

#[test]
fn short_entropy_seed_is_refused() {
    for seed in [
        &[][..],
        &[0x77; srt_runtime::handshake_sm::MIN_KEY_SEED_LEN - 1][..],
    ] {
        assert!(
            matches!(
                seeded_config(seed, 0),
                Err(srt_runtime::Error::SeedTooShort { .. })
            ),
            "seed of {} bytes must be refused",
            seed.len()
        );
    }
}
