//! Integration test: §6.1.5 Key Material Exchange piggybacked on the
//! Caller-Listener handshake (`draft-sharabayko-srt-01` §4.3.1 exchange +
//! §6.1.5, curated at `private/specs-verified/rules/srt-crypto.md`), issue #621.
//!
//! Drives [`srt_runtime::caller::CallerHandshake`] and
//! [`srt_runtime::listener::ListenerHandshake`] to a full byte-level
//! induction → conclusion exchange (parsing each side's `Send` output the
//! same way a real peer would) with [`srt_runtime::handshake_sm::CryptoConfig`]
//! configured on both sides, and checks the *security property*, not just
//! that the handshake completes:
//!
//! - Same passphrase on both sides: both peers land on
//!   [`srt_runtime::handshake_sm::NegotiatedParams::sek`]/`salt` that are
//!   byte-identical (§6.1.5: "the responder echoes the same KM message back
//!   to prove it derived the same SEK") — verified by having *both* sides
//!   independently AES-CTR encrypt the same known plaintext with their own
//!   negotiated `sek`/`salt` and the same packet sequence number
//!   ([`srt_runtime::crypto::aes_ctr_apply`]) and asserting the ciphertexts
//!   match byte-for-byte, not merely that `sek == sek`.
//! - Different passphrases: the Listener's RFC 3394 unwrap fails (wrong
//!   KEK), the handshake is rejected
//!   ([`srt_runtime::handshake_sm::RejectionReason::BadSecret`]) on *both*
//!   sides (the Listener detects it directly; the Caller learns it from the
//!   Listener's rejection packet), and — independently of the handshake
//!   outcome — the two passphrases are shown to derive different KEKs
//!   from the same Salt, so there is no path by which they could coincide
//!   on the same SEK.

#![cfg(feature = "crypto")]

use srt_runtime::caller::{CallerHandshake, CallerHandshakeState};
use srt_runtime::handshake_sm::{
    ConnectionNonce, CryptoConfig, HandshakeConfig, HandshakeOutput, KeySeed, RejectionReason,
};
use srt_runtime::listener::{ListenerHandshake, ListenerHandshakeState};
use srt_runtime::packet::{ControlPacket, EncryptionField};

const PKT_SEQ_NO: u32 = 0x0000_2A2A;

fn crypto(passphrase: &[u8], seed: u8) -> CryptoConfig {
    CryptoConfig::new(passphrase.to_vec(), KeySeed::new(vec![seed; 32]).unwrap()).unwrap()
}

fn config_with_crypto(crypto: CryptoConfig) -> HandshakeConfig {
    crate::handshake_config()
        .with_encryption_field(EncryptionField::Aes128)
        .with_crypto(Some(crypto))
}

/// Drives one full induction → conclusion exchange between a fresh
/// [`CallerHandshake`] and [`ListenerHandshake`], returning every
/// [`HandshakeOutput`] each side ever produced (in call order: caller
/// induction is not an "output" of `feed`, so it is prepended manually by
/// the caller of this helper if needed). Stops as soon as either side
/// reaches a terminal state (`Connected`/`Rejected`/`TimedOut`).
struct ExchangeResult {
    caller_outputs: Vec<HandshakeOutput>,
    listener_outputs: Vec<HandshakeOutput>,
}

fn run_exchange(caller: &mut CallerHandshake, listener: &mut ListenerHandshake) -> ExchangeResult {
    let mut caller_outputs = Vec::new();
    let mut listener_outputs = Vec::new();

    // 1. Caller -> INDUCTION
    let induction = caller.start().unwrap();

    // 2. Listener sees INDUCTION -> INDUCTION response
    let pkt = ControlPacket::parse(&induction).unwrap();
    let outs = listener.feed(&pkt).unwrap();
    listener_outputs.extend(outs.clone());
    let listener_induction_resp = match &outs[0] {
        HandshakeOutput::Send(b) => b.clone(),
        other => panic!("expected Send, got {other:?}"),
    };

    // 3. Caller sees INDUCTION response -> CONCLUSION (offers Key Material).
    let pkt = ControlPacket::parse(&listener_induction_resp).unwrap();
    let outs = caller.feed(&pkt).unwrap();
    caller_outputs.extend(outs.clone());
    let conclusion = match &outs[0] {
        HandshakeOutput::Send(b) => b.clone(),
        other => panic!("expected Send, got {other:?}"),
    };
    if matches!(caller.state(), CallerHandshakeState::Rejected) {
        return ExchangeResult {
            caller_outputs,
            listener_outputs,
        };
    }

    // 4. Listener sees CONCLUSION -> either its own CONCLUSION response +
    //    Connected (echoing Key Material back), or a rejection.
    let pkt = ControlPacket::parse(&conclusion).unwrap();
    let outs = listener.feed(&pkt).unwrap();
    listener_outputs.extend(outs.clone());
    let listener_conclusion_resp = match &outs[0] {
        HandshakeOutput::Send(b) => b.clone(),
        other => panic!("expected Send, got {other:?}"),
    };
    if matches!(listener.state(), ListenerHandshakeState::Rejected) {
        // 5. Feed the Listener's rejection packet back to the Caller so it
        //    also observes the failure.
        let pkt = ControlPacket::parse(&listener_conclusion_resp).unwrap();
        let outs = caller.feed(&pkt).unwrap();
        caller_outputs.extend(outs);
        return ExchangeResult {
            caller_outputs,
            listener_outputs,
        };
    }

    // 6. Caller sees the Listener's CONCLUSION response -> Connected.
    let pkt = ControlPacket::parse(&listener_conclusion_resp).unwrap();
    let outs = caller.feed(&pkt).unwrap();
    caller_outputs.extend(outs);

    ExchangeResult {
        caller_outputs,
        listener_outputs,
    }
}

#[test]
fn same_passphrase_negotiates_identical_sek_verified_by_matching_ciphertext() {
    let passphrase = b"correct horse battery staple";
    let caller_cfg = config_with_crypto(crypto(passphrase, 0x11));
    let listener_cfg = config_with_crypto(crypto(passphrase, 0x99));

    let mut caller = CallerHandshake::new(
        0x1111_1111,
        caller_cfg,
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
    let mut listener = ListenerHandshake::new(0x2222_2222, 0xC0FF_EE00, listener_cfg);

    run_exchange(&mut caller, &mut listener);

    assert_eq!(caller.state(), CallerHandshakeState::Connected);
    assert_eq!(listener.state(), ListenerHandshakeState::Connected);

    let caller_negotiated = caller.negotiated().unwrap();
    let listener_negotiated = listener.negotiated().unwrap();

    let caller_sek = caller_negotiated
        .sek
        .clone()
        .expect("caller negotiated a SEK");
    let listener_sek = listener_negotiated
        .sek
        .clone()
        .expect("listener negotiated a SEK");
    let caller_salt = caller_negotiated.salt.expect("caller negotiated a Salt");
    let listener_salt = listener_negotiated
        .salt
        .expect("listener negotiated a Salt");

    // The wiring's whole point: not merely "handshake completed", but
    // "completed carrying the SAME SEK/Salt".
    assert_eq!(
        caller_sek, listener_sek,
        "negotiated SEKs must be identical"
    );
    assert_eq!(caller_sek.len(), 16, "AES-128 negotiates a 16-byte SEK");
    assert_eq!(
        caller_salt, listener_salt,
        "negotiated Salts must be identical"
    );

    // Prove it the way the exit gate demands: independently AES-CTR
    // encrypt the same plaintext with each side's own negotiated
    // SEK+Salt+seqno and require byte-identical ciphertext.
    let plaintext = b"SRT payload encryption handshake wiring test.".to_vec();

    let mut caller_ciphertext = plaintext.clone();
    srt_runtime::crypto::aes_ctr_apply(
        &caller_sek,
        &caller_salt,
        PKT_SEQ_NO,
        &mut caller_ciphertext,
    )
    .unwrap();

    let mut listener_ciphertext = plaintext.clone();
    srt_runtime::crypto::aes_ctr_apply(
        &listener_sek,
        &listener_salt,
        PKT_SEQ_NO,
        &mut listener_ciphertext,
    )
    .unwrap();

    assert_eq!(
        caller_ciphertext, listener_ciphertext,
        "both peers' independently-derived SEK+Salt must produce identical ciphertext"
    );
    assert_ne!(
        caller_ciphertext, plaintext,
        "encryption must change the bytes"
    );
}

#[test]
fn different_passphrases_are_rejected_and_never_share_a_sek() {
    let salt = [0x22u8; srt_runtime::crypto::SALT_LEN];
    let caller_cfg = config_with_crypto(crypto(b"passphrase A", 0x22));
    let listener_cfg = config_with_crypto(crypto(b"passphrase B (different)", 0x22));

    let mut caller = CallerHandshake::new(
        0x3333_3333,
        caller_cfg,
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
    let mut listener = ListenerHandshake::new(0x4444_4444, 0xDEAD_BEEF, listener_cfg);

    let result = run_exchange(&mut caller, &mut listener);

    // The Listener detects the RFC 3394 wrap-integrity failure directly
    // (wrong KEK derived from the wrong passphrase) and rejects with
    // `BadSecret`, per `draft-sharabayko-srt-01` §6.1.5's "it does not have
    // the SEK" case.
    assert_eq!(listener.state(), ListenerHandshakeState::Rejected);
    assert!(
        result
            .listener_outputs
            .contains(&HandshakeOutput::Rejected(RejectionReason::BadSecret)),
        "listener must reject with BadSecret, got {:?}",
        result.listener_outputs
    );

    // The Caller learns of the failure from the Listener's rejection packet
    // and never reaches `Connected` — so it never believes it shares a SEK
    // with a peer that could not actually derive one.
    assert_eq!(caller.state(), CallerHandshakeState::Rejected);
    assert!(
        result
            .caller_outputs
            .contains(&HandshakeOutput::Rejected(RejectionReason::BadSecret)),
        "caller must observe the rejection, got {:?}",
        result.caller_outputs
    );
    assert!(caller.negotiated().is_none());
    assert!(listener.negotiated().is_none());

    // Independently of the handshake outcome: assert *inequality*, not just
    // "no panic" — the two passphrases must derive different KEKs from the
    // same Salt, so unwrapping the Caller's wrapped SEK under the Listener's
    // (wrong) KEK cannot coincidentally recover the same key.
    let kek_a = srt_runtime::crypto::derive_kek(b"passphrase A", &salt, 16).unwrap();
    let kek_b = srt_runtime::crypto::derive_kek(b"passphrase B (different)", &salt, 16).unwrap();
    assert_ne!(
        kek_a, kek_b,
        "different passphrases must derive different KEKs"
    );
}

/// The Key Material a caller built from `config` and `nonce` puts in its CONCLUSION: the
/// `(Salt, wrapped SEK)` pair a passive observer sees.
fn kmreq_on_the_wire(config: HandshakeConfig, nonce: ConnectionNonce) -> (Vec<u8>, Vec<u8>) {
    let mut caller = CallerHandshake::new(0x5555_5555, config, nonce);
    let mut listener = ListenerHandshake::new(
        0x6666_6666,
        0xC0FF_EE01,
        config_with_crypto(crypto(b"shared", 0x01)),
    );
    let induction = caller.start().unwrap();
    let reply = listener
        .feed(&ControlPacket::parse(&induction).unwrap())
        .unwrap();
    let HandshakeOutput::Send(reply) = &reply[0] else {
        panic!("no induction response: {reply:?}");
    };
    let conclusion = caller.feed(&ControlPacket::parse(reply).unwrap()).unwrap();
    let HandshakeOutput::Send(conclusion) = &conclusion[0] else {
        panic!("no conclusion: {conclusion:?}");
    };
    let ControlPacket::Handshake(hp) = ControlPacket::parse(conclusion).unwrap() else {
        panic!("not a handshake");
    };
    let block = hp
        .extensions
        .iter()
        .find(|b| b.ext_type == srt_runtime::packet::ExtensionType::KmReq)
        .expect("a KMREQ");
    let km = block.as_key_material().unwrap();
    (km.salt.to_vec(), km.x_sek.to_vec())
}

/// One reusable configuration, two connections: each nonce derives its own Salt and SEK, so the
/// wire never repeats a `(Salt, wrapped SEK)` pair (issue #4973). The same nonce reproduces the
/// same pair: the key material is a function of (seed, nonce) and nothing the caller hands in.
#[test]
fn one_config_never_repeats_key_material_across_nonces() {
    let config = config_with_crypto(crypto(b"shared", 0x33));
    let first = kmreq_on_the_wire(config.clone(), ConnectionNonce::new([1; 16]));
    let second = kmreq_on_the_wire(config.clone(), ConnectionNonce::new([2; 16]));
    assert_ne!(first.0, second.0, "two connections share a Salt");
    assert_ne!(first.1, second.1, "two connections share a wrapped SEK");
    let again = kmreq_on_the_wire(config, ConnectionNonce::new([1; 16]));
    assert_eq!(first, again, "the key material is the derivation's output");
}

/// Two configurations with the same passphrase but different seeds never send the same key
/// material for the same nonce: the seed is mixed in.
#[test]
fn the_seed_is_part_of_the_derivation() {
    let a = kmreq_on_the_wire(
        config_with_crypto(crypto(b"shared", 0x44)),
        ConnectionNonce::new([1; 16]),
    );
    let b = kmreq_on_the_wire(
        config_with_crypto(crypto(b"shared", 0x45)),
        ConnectionNonce::new([1; 16]),
    );
    assert_ne!(a.0, b.0);
    assert_ne!(a.1, b.1);
}
