//! A passphrase is a promise of encryption: it advertises a cipher and derives real key material,
//! never a zero Salt and an empty SEK (issue #4956).

#![cfg(all(feature = "crypto", feature = "link"))]

use broadcast_core::stage::Instant;
use srt_runtime::crypto::SALT_LEN;
use srt_runtime::handshake_sm::{CryptoConfig, HandshakeConfig, HandshakeOutput};
use srt_runtime::link::{
    CallerLink, CallerParams, KEY_LEN, LinkCadence, LinkTimers, MIN_KEY_REFRESH_SEED_LEN,
};
use srt_runtime::listener::ListenerHandshake;
use srt_runtime::packet::handshake::{EncryptionField, ExtensionType};
use srt_runtime::packet::{ControlPacket, HandshakePacket, KeyMaterial, SrtPacket};
use std::time::Duration;

const TIMERS: LinkTimers = LinkTimers {
    cadence: LinkCadence {
        handshake_retransmit: Duration::from_millis(250),
        keepalive: Duration::from_secs(1),
        km_resend: Duration::from_millis(500),
        kmreq_min_interval: Duration::from_millis(100),
    },
    handshake_timeout: Duration::from_secs(5),
    read_idle: Duration::from_secs(5),
};

fn passphrase_params() -> CallerParams {
    let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server);
    assert_eq!(config.encryption_field, EncryptionField::NoEncryption);
    CallerParams::new(
        config,
        0,
        0,
        TIMERS,
        crate::ARQ_BOUNDS,
        vec![0; KEY_LEN],
        crate::DRIFT_WINDOW,
    )
    .with_passphrase(
        b"correct horse battery staple".to_vec(),
        EncryptionField::Aes128,
    )
    .expect("non-empty passphrase")
}

fn params_with_config(config: HandshakeConfig) -> CallerParams {
    CallerParams::new(
        config,
        0,
        0,
        TIMERS,
        crate::ARQ_BOUNDS,
        vec![0; KEY_LEN],
        crate::DRIFT_WINDOW,
    )
}

fn key_material(datagram: &[u8]) -> KeyMaterial<'_> {
    let Ok(SrtPacket::Control(ControlPacket::Handshake(HandshakePacket { extensions, .. }))) =
        SrtPacket::parse(datagram)
    else {
        panic!("a handshake datagram");
    };
    extensions
        .iter()
        .find(|block| block.ext_type == ExtensionType::KmReq)
        .expect("a KMREQ extension")
        .as_key_material()
        .expect("parseable key material")
}

#[test]
fn configured_key_material_without_a_cipher_is_refused() {
    let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server).with_crypto(Some(
        CryptoConfig::new(
            b"correct horse battery staple".to_vec(),
            [0x11; SALT_LEN],
            vec![0x22; 16],
        ),
    ));
    let error = CallerLink::new(
        &params_with_config(config),
        vec![0xA5; MIN_KEY_REFRESH_SEED_LEN - 1],
        0,
    )
    .expect_err("key material without a cipher refused");
    assert!(matches!(
        error,
        srt_runtime::Error::InvalidConfig { field, .. }
            if field == "handshake.encryption_field"
    ));
}

#[test]
fn cleared_cipher_after_with_passphrase_is_refused() {
    let mut params = passphrase_params();
    params.handshake = params
        .handshake
        .with_encryption_field(EncryptionField::NoEncryption);
    let error = CallerLink::new(&params, vec![0xA5; KEY_LEN], 0)
        .expect_err("a passphrase with the cipher cleared is refused");
    assert!(matches!(
        error,
        srt_runtime::Error::InvalidConfig { field, .. }
            if field == "handshake.encryption_field"
    ));
}

#[test]
fn advertised_cipher_without_a_passphrase_is_refused() {
    let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        .with_encryption_field(EncryptionField::Aes128);
    let error = CallerLink::new(
        &params_with_config(config),
        vec![0xA5; MIN_KEY_REFRESH_SEED_LEN - 1],
        0,
    )
    .expect_err("a cipher without a passphrase refused");
    assert!(matches!(
        error,
        srt_runtime::Error::InvalidConfig { field, .. }
            if field == "handshake.crypto.passphrase"
    ));
}

#[test]
fn empty_passphrase_is_refused() {
    let error = params_with_config(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .with_passphrase(Vec::new(), EncryptionField::Aes128)
    .expect_err("an empty passphrase refused");
    assert!(matches!(
        error,
        srt_runtime::Error::InvalidConfig { field, .. }
            if field == "handshake.crypto.passphrase"
    ));
}

#[test]
fn passphrase_only_caller_refuses_short_seed_and_sends_real_key_material() {
    let short = vec![0xA5; MIN_KEY_REFRESH_SEED_LEN - 1];
    let error = CallerLink::new(&passphrase_params(), short, 0).expect_err("short seed refused");
    match error {
        srt_runtime::Error::SeedTooShort { len, min, .. } => {
            assert_eq!(len, MIN_KEY_REFRESH_SEED_LEN - 1);
            assert_eq!(min, MIN_KEY_REFRESH_SEED_LEN);
        }
        other => panic!("a typed seed error, got {other:?}"),
    }

    let mut caller = CallerLink::new(&passphrase_params(), vec![0xA5; KEY_LEN], 0)
        .expect("passphrase-only caller with a sufficient seed");
    caller.connect(Instant::ZERO).expect("connect");
    let induction = caller.take_sent().remove(0);
    let Ok(SrtPacket::Control(ControlPacket::Handshake(_))) = SrtPacket::parse(&induction) else {
        panic!("the induction handshake");
    };

    let mut listener = ListenerHandshake::new(0x1234_5678, 0xC0FF_EE00, crate::handshake_config());
    let response = listener
        .feed_bytes(&induction)
        .expect("listener answers the induction");
    let response = response
        .iter()
        .find_map(|output| match output {
            HandshakeOutput::Send(bytes) => Some(bytes.clone()),
            _ => None,
        })
        .expect("a listener response");
    let _ = caller.on_datagram(&response, Instant::ZERO);
    let conclusion = caller
        .take_sent()
        .into_iter()
        .find(|datagram| {
            matches!(SrtPacket::parse(datagram), Ok(SrtPacket::Control(ControlPacket::Handshake(HandshakePacket { extensions, .. }))) if extensions.iter().any(|block| block.ext_type == ExtensionType::KmReq))
        })
        .expect("a conclusion with key material");
    let Ok(SrtPacket::Control(ControlPacket::Handshake(conclusion_hs))) =
        SrtPacket::parse(&conclusion)
    else {
        panic!("the conclusion handshake");
    };
    assert_ne!(
        conclusion_hs.encryption_field,
        EncryptionField::NoEncryption
    );
    let km = key_material(&conclusion);
    assert!(
        km.salt.iter().any(|byte| *byte != 0),
        "passphrase-only caller sent a zero salt"
    );
    assert!(
        !km.x_sek.is_empty(),
        "passphrase-only caller sent an empty SEK"
    );
    assert!(km.x_sek.iter().any(|byte| *byte != 0));
}
