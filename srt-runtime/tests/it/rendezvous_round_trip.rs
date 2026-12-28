//! Full in-memory Rendezvous handshake — `draft-sharabayko-srt-01` §4.3.2,
//! curated at `private/specs-verified/rules/srt-rendezvous.md`. Wires two
//! [`RendezvousHandshake`] peers together with no sockets and no bytes ever
//! touching a real network: every emitted [`HandshakeOutput::Send`] from one
//! side is parsed with the existing [`ControlPacket`] codec and fed straight
//! to the other side, round by round, until both reach `Connected`.
//!
//! This is the "must bite" test for issue #609, mirroring the Caller-Listener
//! `tests/it/handshake_round_trip.rs`: it proves the two (identical, symmetric)
//! engines actually agree on a real cookie contest outcome — one becomes
//! Initiator, the other Responder — and land on cross-matching negotiated
//! parameters, not just that each one runs without erroring in isolation.

use core::time::Duration;

use srt_runtime::handshake_sm::HandshakeOutput;
use srt_runtime::packet::{
    ControlPacket, EncryptionField, HandshakeExtensionFlags, HandshakePacket, HandshakeType,
    SocketId, SrtTimestamp,
};
use srt_runtime::rendezvous::{RendezvousHandshake, RendezvousHandshakeState};
use srt_runtime::{HandshakeConfig, RendezvousRole};

const PEER_A_SOCKET_ID: u32 = 0x1111_1111;
const PEER_B_SOCKET_ID: u32 = 0x2222_2222;
/// `PEER_A_COOKIE` has its top bit set (`0xAAAA_0002`), `PEER_B_COOKIE`
/// doesn't (`0x1111_0001`) — a real libsrt peer's cookie contest
/// (`CUDT::backwardCompatibleCookieContest`) reinterprets each cookie as
/// *signed*, so A's is the negative one here and B wins (issue #1064): B
/// becomes Initiator, A becomes Responder — the opposite of what a plain
/// unsigned `A > B` compare would give (A is numerically larger as an
/// unsigned `u32`). This pair is deliberately a sign-boundary case, not
/// picked to make A win — see `rendezvous::tests::cookie_contest_*` in
/// `src/rendezvous.rs` for the full sign-boundary table.
const PEER_A_COOKIE: u32 = 0xAAAA_0002;
const PEER_B_COOKIE: u32 = 0x1111_0001;

/// Drives `a` and `b` to completion by delivering every `HandshakeOutput::Send`
/// each side emits to the other, one synchronous round at a time (both
/// sides' round-N outputs are delivered before round N+1 is processed).
/// Panics (failing the test) if both sides never reach
/// [`RendezvousHandshakeState::Connected`] within a small number of rounds.
fn run_rendezvous(a: &mut RendezvousHandshake, b: &mut RendezvousHandshake) {
    let mut to_a: Vec<Vec<u8>> = vec![b.start().expect("b start")];
    let mut to_b: Vec<Vec<u8>> = vec![a.start().expect("a start")];

    for _ in 0..20 {
        if a.state() == RendezvousHandshakeState::Connected
            && b.state() == RendezvousHandshakeState::Connected
        {
            return;
        }

        let mut next_to_a = Vec::new();
        let mut next_to_b = Vec::new();

        for msg in to_a.drain(..) {
            let pkt = ControlPacket::parse(&msg).expect("valid wire bytes fed to a");
            for out in a.feed(&pkt).expect("a.feed") {
                if let HandshakeOutput::Send(bytes) = out {
                    next_to_b.push(bytes);
                }
            }
        }
        for msg in to_b.drain(..) {
            let pkt = ControlPacket::parse(&msg).expect("valid wire bytes fed to b");
            for out in b.feed(&pkt).expect("b.feed") {
                if let HandshakeOutput::Send(bytes) = out {
                    next_to_a.push(bytes);
                }
            }
        }

        to_a = next_to_a;
        to_b = next_to_b;

        if to_a.is_empty() && to_b.is_empty() {
            break;
        }
    }
}

#[test]
fn two_rendezvous_peers_converge_on_connected_with_matching_params() {
    let config_a = crate::handshake_config()
        .with_latency(Duration::from_millis(180))
        .with_stream_id(Some("of the responder".into()));
    let config_b = crate::handshake_config()
        .with_latency(Duration::from_millis(250))
        .with_stream_id(Some("live/camera-1".into()));

    let mut a = RendezvousHandshake::new(
        PEER_A_SOCKET_ID,
        PEER_A_COOKIE,
        config_a,
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
    let mut b = RendezvousHandshake::new(
        PEER_B_SOCKET_ID,
        PEER_B_COOKIE,
        config_b,
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );

    run_rendezvous(&mut a, &mut b);

    assert_eq!(a.state(), RendezvousHandshakeState::Connected);
    assert_eq!(b.state(), RendezvousHandshakeState::Connected);

    // The cookie contest resolved deterministically and oppositely on both
    // sides (`draft-sharabayko-srt-01` §4.3.2, L2133-2135, per libsrt's real
    // signed-cookie semantics — issue #1064, see `PEER_A_COOKIE`'s doc): B
    // wins, so B is Initiator and A is Responder.
    assert_eq!(a.role(), Some(RendezvousRole::Responder));
    assert_eq!(b.role(), Some(RendezvousRole::Initiator));

    let a_params = a.negotiated().expect("a negotiated params");
    let b_params = b.negotiated().expect("b negotiated params");

    assert_eq!(a_params.version, 5);
    assert_eq!(b_params.version, 5);

    // Socket IDs cross-match: each side's peer is the other's own id.
    assert_eq!(a_params.own_socket_id, PEER_A_SOCKET_ID);
    assert_eq!(a_params.peer_socket_id, PEER_B_SOCKET_ID);
    assert_eq!(b_params.own_socket_id, PEER_B_SOCKET_ID);
    assert_eq!(b_params.peer_socket_id, PEER_A_SOCKET_ID);

    // The greater-of-both-parties latency rule (reused from §4.3.1.2 — see
    // rendezvous.rs module docs "Resolved ambiguities") lands on the same
    // number regardless of which side computes it.
    assert_eq!(a_params.latency, Duration::from_millis(250));
    assert_eq!(b_params.latency, Duration::from_millis(250));
    assert_eq!(a_params.latency, b_params.latency);

    assert_eq!(a_params.stream_id.as_deref(), Some("live/camera-1"));
    assert_eq!(b_params.stream_id.as_deref(), Some("live/camera-1"));
}

#[test]
fn cookie_contest_resolves_per_libsrt_signed_semantics() {
    let mut a = RendezvousHandshake::new(
        1,
        PEER_A_COOKIE,
        crate::handshake_config(),
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
    let mut b = RendezvousHandshake::new(
        2,
        PEER_B_COOKIE,
        crate::handshake_config(),
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );

    let wave_a = a.start().unwrap();
    let wave_b = b.start().unwrap();

    let pkt_a = ControlPacket::parse(&wave_a).unwrap();
    let pkt_b = ControlPacket::parse(&wave_b).unwrap();

    a.feed(&pkt_b).unwrap();
    b.feed(&pkt_a).unwrap();

    // See `PEER_A_COOKIE`'s doc comment: B wins this sign-boundary pair
    // under libsrt's real signed-cookie contest (issue #1064).
    assert_eq!(a.role(), Some(RendezvousRole::Responder));
    assert_eq!(b.role(), Some(RendezvousRole::Initiator));
}

#[test]
fn malformed_packet_fed_mid_flow_yields_structured_error_not_panic() {
    let mut a = RendezvousHandshake::new(
        1,
        PEER_A_COOKIE,
        crate::handshake_config(),
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
    a.start().unwrap();

    // Get `a` into Attention (Initiator) first.
    let peer_wave = ControlPacket::Handshake(HandshakePacket {
        timestamp: SrtTimestamp::ZERO,
        dest_socket_id: SocketId::CONNECTION_REQUEST,
        version: 5,
        encryption_field: EncryptionField::NoEncryption,
        extension_field: HandshakeExtensionFlags::new(0),
        initial_seq_number: 0,
        mtu: 1500,
        max_flow_window_size: 8192,
        handshake_type: HandshakeType::Wavehand,
        srt_socket_id: 2,
        syn_cookie: PEER_B_COOKIE,
        peer_ip: [0; 4],
        extensions: srt_runtime::packet::HandshakeExtensions(Vec::new()),
    });
    a.feed(&peer_wave).unwrap();
    assert_eq!(a.state(), RendezvousHandshakeState::Attention);

    // A CONCLUSION carrying an extension section that overruns the bytes
    // actually present — must be rejected cleanly, never panic.
    let bad = ControlPacket::Handshake(HandshakePacket {
        timestamp: SrtTimestamp::ZERO,
        dest_socket_id: SocketId::from_wire(1),
        version: 5,
        encryption_field: EncryptionField::NoEncryption,
        extension_field: HandshakeExtensionFlags::new(1),
        initial_seq_number: 0,
        mtu: 1500,
        max_flow_window_size: 8192,
        handshake_type: HandshakeType::Conclusion,
        srt_socket_id: 2,
        syn_cookie: PEER_B_COOKIE,
        peer_ip: [0; 4],
        extensions: srt_runtime::packet::HandshakeExtensions(Vec::new()),
    });
    let mut bad_bytes = vec![0u8; bad.serialized_len()];
    bad.serialize_into(&mut bad_bytes).unwrap();
    bad_bytes.extend_from_slice(&[0x00, 0x01, 0xFF, 0xFF]);

    let err = a.feed_bytes(&bad_bytes);
    assert!(matches!(
        err,
        Err(srt_runtime::error::Error::ExtensionOverrun { .. })
    ));
    assert_eq!(a.state(), RendezvousHandshakeState::Attention);
}

/// Runs the Rendezvous exchange between a default peer and one built from
/// `peer_config`, returning `(connected, rejected)` as seen by the default one.
fn rendezvous_with_peer(peer_config: HandshakeConfig) -> (bool, bool) {
    let mut a = RendezvousHandshake::new(
        0x1111,
        PEER_A_COOKIE,
        crate::handshake_config(),
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
    let mut b = RendezvousHandshake::new(
        0x2222,
        PEER_B_COOKIE,
        peer_config,
        srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
    let _ = a.start().unwrap();
    let wave = b.start().unwrap();
    let mut pending = a.feed(&ControlPacket::parse(&wave).unwrap()).unwrap();
    let mut connected = false;
    let mut rejected = false;
    for _ in 0..6 {
        let mut next = Vec::new();
        for o in pending.drain(..) {
            match o {
                HandshakeOutput::Send(bytes) => {
                    for r in b.feed(&ControlPacket::parse(&bytes).unwrap()).unwrap() {
                        if let HandshakeOutput::Send(back) = r {
                            next.extend(a.feed(&ControlPacket::parse(&back).unwrap()).unwrap());
                        }
                    }
                }
                HandshakeOutput::Connected(_) => connected = true,
                HandshakeOutput::Rejected(_) => rejected = true,
                _ => {}
            }
        }
        pending = next;
    }
    (connected, rejected)
}

#[test]
fn rendezvous_rejects_a_peer_isn_wider_than_31_bits() {
    let (connected, rejected) =
        rendezvous_with_peer(crate::handshake_config().with_initial_seq_number(0xFFFF_FFFF));
    assert!(
        rejected && !connected,
        "peer ISN 0xFFFF_FFFF accepted: connected={connected} rejected={rejected}"
    );
}

#[test]
fn rendezvous_rejects_a_peer_advertising_zero_mtu_or_flow_window() {
    for bad in [
        crate::handshake_config().with_mtu(0),
        crate::handshake_config().with_max_flow_window_size(0),
    ] {
        let (connected, rejected) = rendezvous_with_peer(bad);
        assert!(rejected && !connected, "connected={connected}");
    }
}

/// Only the Initiator's requests carry a Stream ID; the Responder's answer does not.
#[test]
fn the_responder_does_not_send_its_stream_id() {
    use srt_runtime::packet::ExtensionType;
    let peer = |id, cookie| {
        RendezvousHandshake::new(
            id,
            cookie,
            crate::handshake_config().with_stream_id(Some(format!("{id:x}"))),
            srt_runtime::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        )
    };
    let mut sides = [
        peer(PEER_A_SOCKET_ID, PEER_A_COOKIE),
        peer(PEER_B_SOCKET_ID, PEER_B_COOKIE),
    ];
    let mut inbox = [Vec::new(), Vec::new()];
    let mut with_stream_id = [0, 0];
    for from in 0..2 {
        let sent = sides[from].start().expect("start");
        inbox[1 - from].push(sent);
    }
    for _ in 0..10 {
        for to in 0..2 {
            for bytes in core::mem::take(&mut inbox[to]) {
                let packet = ControlPacket::parse(&bytes).expect("a control packet");
                if let ControlPacket::Handshake(hp) = &packet {
                    let has = hp
                        .extensions
                        .iter()
                        .any(|b| b.ext_type == ExtensionType::Sid);
                    with_stream_id[1 - to] += usize::from(has);
                }
                for out in sides[to].feed(&packet).expect("feed") {
                    if let HandshakeOutput::Send(bytes) = out {
                        inbox[1 - to].push(bytes);
                    }
                }
            }
        }
    }
    assert_eq!(sides[0].role(), Some(RendezvousRole::Responder));
    assert_eq!(sides[0].state(), RendezvousHandshakeState::Connected);
    assert_eq!(with_stream_id[0], 0);
    assert!(with_stream_id[1] > 0);
}
