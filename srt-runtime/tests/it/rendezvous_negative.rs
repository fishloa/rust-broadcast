//! Rendezvous (`draft-sharabayko-srt-01` §4.3.2, `private/specs-verified/rules/srt-rendezvous.md`)
//! under duplicated, replayed, truncated and re-addressed packets.

use srt_runtime::handshake_sm::HandshakeOutput;
use srt_runtime::packet::{ControlPacket, HandshakePacket, HandshakeType};
use srt_runtime::rendezvous::{RendezvousHandshake, RendezvousHandshakeState as State};

const A_ID: u32 = 0x1111_1111;
const B_ID: u32 = 0x2222_2222;
const A_COOKIE: u32 = 0xAAAA_0002;
const B_COOKIE: u32 = 0x1111_0001;
const SOCKET_ID_OFFSET: usize = 40;
const COOKIE_OFFSET: usize = 44;

fn sent(outputs: Vec<HandshakeOutput>) -> Vec<Vec<u8>> {
    outputs
        .into_iter()
        .filter_map(|o| match o {
            HandshakeOutput::Send(b) => Some(b),
            _ => None,
        })
        .collect()
}

struct Flow {
    a: RendezvousHandshake,
    b: RendezvousHandshake,
    wave_a: Vec<u8>,
    wave_b: Vec<u8>,
    b_conclusion_hsreq: Vec<u8>,
    a_empty_conclusion: Vec<u8>,
    a_conclusion_hsrsp: Vec<u8>,
}

/// A is the Responder and B the Initiator (the cookie contest is signed). Both waved, each
/// answered the other's wave: A and B are in Attention; nothing else has been delivered.
fn waved() -> Flow {
    let mut a = RendezvousHandshake::new(
        A_ID,
        A_COOKIE,
        crate::handshake_config(),
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
    let mut b = RendezvousHandshake::new(
        B_ID,
        B_COOKIE,
        crate::handshake_config(),
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
    let wave_a = a.start().unwrap();
    let wave_b = b.start().unwrap();
    let b_conclusion_hsreq = sent(b.feed_bytes(&wave_a).unwrap()).remove(0);
    let a_empty_conclusion = sent(a.feed_bytes(&wave_b).unwrap()).remove(0);
    assert_eq!((a.state(), b.state()), (State::Attention, State::Attention));
    let a_conclusion_hsrsp = {
        let mut probe = RendezvousHandshake::new(
            A_ID,
            A_COOKIE,
            crate::handshake_config(),
            srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        probe.start().unwrap();
        probe.feed_bytes(&wave_b).unwrap();
        sent(probe.feed_bytes(&b_conclusion_hsreq).unwrap()).remove(0)
    };
    Flow {
        a,
        b,
        wave_a,
        wave_b,
        b_conclusion_hsreq,
        a_empty_conclusion,
        a_conclusion_hsrsp,
    }
}

fn initiated() -> Flow {
    let mut f = waved();
    f.a.feed_bytes(&f.b_conclusion_hsreq).unwrap();
    f.b.feed_bytes(&f.a_empty_conclusion).unwrap();
    assert_eq!(
        (f.a.state(), f.b.state()),
        (State::Initiated, State::Initiated)
    );
    f
}

fn patched(bytes: &[u8], offset: usize, value: u32) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    out
}

fn handshake_fields(bytes: &[u8]) -> (u32, u32, HandshakeType) {
    let ControlPacket::Handshake(HandshakePacket {
        srt_socket_id,
        syn_cookie,
        handshake_type,
        ..
    }) = ControlPacket::parse(bytes).unwrap()
    else {
        panic!("not a handshake");
    };
    (srt_socket_id, syn_cookie, handshake_type)
}

#[test]
fn the_patch_offsets_name_the_socket_id_and_the_cookie() {
    let f = waved();
    let tampered = patched(
        &patched(&f.a_empty_conclusion, SOCKET_ID_OFFSET, 7),
        COOKIE_OFFSET,
        9,
    );
    assert_eq!(handshake_fields(&tampered).0, 7);
    assert_eq!(handshake_fields(&tampered).1, 9);
}

#[test]
fn a_late_duplicate_wavehand_does_not_end_an_initiated_handshake() {
    let mut f = initiated();
    let replies =
        f.b.feed_bytes(&f.wave_a)
            .expect("the Initiator tolerates a late WAVEAHAND");
    assert_eq!(f.b.state(), State::Initiated);
    assert_eq!(sent(replies).len(), 1, "the last CONCLUSION is sent again");
    let replies =
        f.a.feed_bytes(&f.wave_b)
            .expect("the Responder tolerates a late WAVEAHAND");
    assert_eq!(f.a.state(), State::Initiated);
    assert_eq!(sent(replies).len(), 1);
}

#[test]
fn a_packet_from_another_socket_id_mid_handshake_is_not_the_peer() {
    for stage in [waved(), initiated()] {
        let mut f = stage;
        let genuine = if f.b.state() == State::Attention {
            f.a_empty_conclusion.clone()
        } else {
            f.a_conclusion_hsrsp.clone()
        };
        let before = f.b.state();
        let stranger = patched(&genuine, SOCKET_ID_OFFSET, 0x3333_3333);
        let replies = f.b.feed_bytes(&stranger).expect("ignored, not an error");
        assert!(sent(replies).is_empty());
        assert_eq!(
            f.b.state(),
            before,
            "a stranger does not move the handshake"
        );
    }
}

#[test]
fn a_packet_with_another_cookie_mid_handshake_is_not_the_peer() {
    let mut f = initiated();
    let stranger = patched(&f.a_conclusion_hsrsp, COOKIE_OFFSET, 0x4444_4444);
    let replies = f.b.feed_bytes(&stranger).expect("ignored, not an error");
    assert!(replies.is_empty());
    assert_eq!(f.b.state(), State::Initiated);
    let replies = f.b.feed_bytes(&f.a_conclusion_hsrsp).unwrap();
    assert_eq!(f.b.state(), State::Connected);
    assert!(!replies.is_empty());
    assert_eq!(f.b.negotiated().unwrap().peer_socket_id, A_ID);
}

#[test]
fn a_truncated_packet_never_advances_the_handshake() {
    let f = initiated();
    for len in 0..f.a_conclusion_hsrsp.len() {
        let mut b = initiated().b;
        let truncated = &f.a_conclusion_hsrsp[..len];
        match b.feed_bytes(truncated) {
            Err(_) => assert_eq!(b.state(), State::Initiated, "length {len}"),
            Ok(outputs) => {
                assert_ne!(b.state(), State::Connected, "length {len}");
                assert!(
                    !outputs
                        .iter()
                        .any(|o| matches!(o, HandshakeOutput::Connected(_))),
                    "length {len}"
                );
            }
        }
    }
}

#[test]
fn a_replayed_agreement_before_any_conclusion_never_connects() {
    let mut f = waved();
    let mut other = initiated();
    let agreement = sent(other.b.feed_bytes(&other.a_conclusion_hsrsp).unwrap()).remove(0);
    assert_eq!(handshake_fields(&agreement).2, HandshakeType::Agreement);
    let _ = f.b.feed_bytes(&agreement);
    assert_ne!(f.b.state(), State::Connected);
}

#[test]
fn a_connected_engine_answers_a_replayed_conclusion_and_stays_connected() {
    let mut f = initiated();
    f.b.feed_bytes(&f.a_conclusion_hsrsp).unwrap();
    assert_eq!(f.b.state(), State::Connected);
    for _ in 0..3 {
        let replies = sent(f.b.feed_bytes(&f.a_conclusion_hsrsp).unwrap());
        assert_eq!(replies.len(), 1);
        assert_eq!(handshake_fields(&replies[0]).2, HandshakeType::Agreement);
        assert_eq!(f.b.state(), State::Connected);
    }
}
