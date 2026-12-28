//! What a peer that finished ICE can make a session hold and compute (#5226).

#![cfg(all(feature = "media", feature = "test-seams"))]

use std::net::SocketAddr;
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use broadcast_core::stage;
use broadcast_core::{Parse, Profile, Serialize};
use rtc_dtls::crypto::Certificate;
use rtc_dtls::crypto_provider::default_provider;
use rtp_packet::rtcp::CompoundPacket;
use rtp_packet::{RtpPacket, SeqNo, Ssrc};
use webrtc_runtime::media::{
    MediaEvent, MediaTransport, MediaTransportBounds, MediaTransportConfig, SetupRole,
    certificate_fingerprint,
};

#[global_allocator]
static ALLOC: test_alloc::ProcessProfile = test_alloc::ProcessProfile::new();

const PEER: &str = "127.0.0.1:40001";
const VICTIM: &str = "127.0.0.1:40002";
const MTU: usize = 1480;
const RECORD_HEADER: usize = 13;
const FIRST_DTLS_BYTE: u8 = 20;
const LAST_DTLS_BYTE: u8 = 63;
const STEP: Duration = Duration::from_millis(20);
const ROUNDS: usize = 20_000;

const CLIENT_HELLO: u8 = 1;
const CERTIFICATE: u8 = 11;
const CLIENT_KEY_EXCHANGE: u8 = 16;
const LONGEST_DECLARED: u32 = 0xff_ffff;
/// A length every profile reads: what is stored here is bounded by the library, not by the length.
const DECLARED: u32 = 8 << 10;

/// The allocator counts the whole process, so one test runs at a time.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Session {
    victim: MediaTransport,
    peer: MediaTransport,
    now: stage::Instant,
    record_seq: u64,
}

fn addr(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

fn is_dtls(datagram: &[u8]) -> bool {
    (FIRST_DTLS_BYTE..=LAST_DTLS_BYTE).contains(&datagram[0])
}

/// The peer here stands for a hostile peer with its own stack: it encrypts
/// for as many SSRCs as an attack sends. The victim keeps the bound under
/// test.
const PEER_MAX_SSRCS: usize = 1 << 24;

fn bounds(profile: Profile) -> MediaTransportBounds {
    MediaTransportBounds::for_profile(profile, Instant::now())
}

fn transport(
    role: SetupRole,
    cert: Certificate,
    fingerprint: &str,
    bounds: MediaTransportBounds,
) -> MediaTransport {
    let (local, ours, theirs) = match role {
        SetupRole::Passive => (VICTIM, "victim0", "peer000"),
        _ => (PEER, "peer000", "victim0"),
    };
    let pwd = |of: &str| format!("{of}-ice-password-0000000");
    let config = MediaTransportConfig::new(
        addr(local),
        ours.into(),
        pwd(ours),
        theirs.into(),
        pwd(theirs),
        role,
        format!("sha-256 {fingerprint}"),
    )
    .with_is_controlling(role != SetupRole::Passive);
    MediaTransport::with_certificate_for_test(config, cert, stage::Instant::ZERO, bounds).unwrap()
}

impl Session {
    /// A passive session, as a WHIP or WHEP answerer has, and its peer, after ICE.
    fn after_ice(bounds: MediaTransportBounds) -> Self {
        let provider = default_provider().unwrap();
        let [ours, theirs] = [(); 2].map(|()| {
            Certificate::generate_self_signed(vec!["localhost".into()], provider.crypto()).unwrap()
        });
        let (fp_ours, fp_theirs) = (
            certificate_fingerprint(&ours),
            certificate_fingerprint(&theirs),
        );
        let mut session = Session {
            victim: transport(SetupRole::Passive, ours, &fp_theirs, bounds),
            peer: transport(
                SetupRole::Active,
                theirs,
                &fp_ours,
                bounds.with_max_ssrcs(PEER_MAX_SSRCS),
            ),
            now: stage::Instant::ZERO,
            record_seq: 1000,
        };
        let candidates = [&session.peer, &session.victim].map(|t| t.local_candidates().remove(0));
        session.victim.add_remote_candidate(&candidates[0]).unwrap();
        session.peer.add_remote_candidate(&candidates[1]).unwrap();
        session.run(|_| false, |s, _| s.victim.selected_remote_addr().is_some());
        session
    }

    fn connected(bounds: MediaTransportBounds) -> Self {
        let mut session = Self::after_ice(bounds);
        session.connect(|_| true);
        session
    }

    /// Finishes the DTLS handshake; the peer's datagrams arrive where `arrives` says so.
    fn connect(&mut self, arrives: impl FnMut(usize) -> bool) {
        let (mut ours, mut theirs) = (false, false);
        self.run(arrives, |_, [victim, peer]| {
            let complete = |events: &[MediaEvent]| {
                events
                    .iter()
                    .any(|e| matches!(e, MediaEvent::DtlsHandshakeComplete))
            };
            ours |= complete(victim);
            theirs |= complete(peer);
            ours && theirs
        });
    }

    /// Exchanges datagrams until `done`. The peer's DTLS datagram number `n` reaches the victim if
    /// `arrives(n)`; the events are the victim's and the peer's of one round.
    fn run(
        &mut self,
        mut arrives: impl FnMut(usize) -> bool,
        mut done: impl FnMut(&Self, [&[MediaEvent]; 2]) -> bool,
    ) {
        let mut sent = 0;
        for _ in 0..ROUNDS {
            let (mut victim, mut peer) = (Vec::new(), Vec::new());
            self.now = self.now.saturating_add(STEP);
            self.peer.on_deadline(self.now);
            self.victim.on_deadline(self.now);
            while let Some(out) = self.peer.poll_transmit() {
                if is_dtls(&out.bytes) {
                    sent += 1;
                    if !arrives(sent) {
                        continue;
                    }
                }
                victim.extend(self.feed(&out.bytes));
            }
            while let Some(out) = self.victim.poll_transmit() {
                let from = addr(VICTIM);
                peer.extend(
                    self.peer
                        .handle_datagram(from, &out.bytes, self.now)
                        .unwrap(),
                );
            }
            if done(self, [&victim, &peer]) {
                return;
            }
        }
        panic!("not done after {ROUNDS} rounds");
    }

    fn feed(&mut self, datagram: &[u8]) -> Vec<MediaEvent> {
        self.victim
            .handle_datagram(addr(PEER), datagram, self.now)
            .unwrap_or_default()
    }

    /// [`Self::feed`], and the victim's answers go nowhere.
    fn attack(&mut self, datagram: &[u8]) -> Vec<MediaEvent> {
        let events = self.feed(datagram);
        while self.victim.poll_transmit().is_some() {}
        events
    }

    /// `bodies`, one handshake record each, in datagrams of an Ethernet frame.
    fn datagrams(&mut self, epoch: u16, bodies: impl IntoIterator<Item = Vec<u8>>) -> Vec<Vec<u8>> {
        let mut out = vec![Vec::new()];
        for body in bodies {
            if out.last().unwrap().len() + RECORD_HEADER + body.len() > MTU {
                out.push(Vec::new());
            }
            let record = out.last_mut().unwrap();
            record.extend_from_slice(&[22, 0xfe, 0xfd]);
            record.extend_from_slice(&epoch.to_be_bytes());
            record.extend_from_slice(&self.record_seq.to_be_bytes()[2..]);
            record.extend_from_slice(&u16::try_from(body.len()).unwrap().to_be_bytes());
            record.extend_from_slice(&body);
            self.record_seq += 1;
        }
        out
    }

    /// One whole handshake message.
    fn message(&mut self, kind: u8, number: u16, body: &[u8]) {
        const PART: usize = 1200;
        let declared = u32::try_from(body.len()).unwrap();
        let parts: Vec<_> = body
            .chunks(PART)
            .zip((0u32..).step_by(PART))
            .map(|(part, offset)| fragment(kind, number, declared, offset, part))
            .collect();
        for datagram in self.datagrams(0, parts) {
            self.attack(&datagram);
        }
    }

    fn rtp(&mut self, ssrc: u32, sequence_number: u16) -> Vec<MediaEvent> {
        let sealed = self.peer.encrypt_rtp(&rtp(ssrc, sequence_number)).unwrap();
        self.attack(&sealed)
    }

    fn rtcp(&mut self, ssrc: u32) -> Vec<MediaEvent> {
        let sealed = self.peer.encrypt_rtcp(&receiver_report(ssrc)).unwrap();
        self.attack(&sealed)
    }

    fn wait(&mut self, time: Duration) {
        self.now = self.now.saturating_add(time);
    }
}

fn rtp(ssrc: u32, sequence_number: u16) -> RtpPacket<'static> {
    RtpPacket {
        marker: false,
        payload_type: 96,
        sequence_number: SeqNo::new(sequence_number),
        timestamp: 0,
        ssrc: Ssrc::new(ssrc),
        csrc: Vec::new(),
        extension: None,
        padding: None,
        payload: &[0xAA; 32],
    }
}

fn receiver_report(ssrc: u32) -> CompoundPacket {
    let mut wire = vec![0x80, 201, 0, 1];
    wire.extend_from_slice(&ssrc.to_be_bytes());
    CompoundPacket::parse(&wire).unwrap()
}

fn is_rtp(events: &[MediaEvent]) -> bool {
    matches!(events, [MediaEvent::Rtp(_)])
}

fn fragment(kind: u8, message: u16, declared: u32, offset: u32, data: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend_from_slice(&declared.to_be_bytes()[1..]);
    out.extend_from_slice(&message.to_be_bytes());
    out.extend_from_slice(&offset.to_be_bytes()[1..]);
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes()[1..]);
    out.extend_from_slice(data);
    out
}

/// A way to fill the reassembly buffer: how many records, their epoch and the body of number `i`.
type Shape = (&'static str, u32, u16, fn(u32) -> Vec<u8>);

const SHAPES: &[Shape] = &[
    ("one byte each", 8_000, 0, |i| {
        fragment(CLIENT_HELLO, 0, DECLARED, i % (DECLARED - 1) + 1, &[0])
    }),
    ("one byte each, 16 MB declared", 20_000, 0, |i| {
        fragment(CLIENT_HELLO, 0, LONGEST_DECLARED, i + 1, &[0])
    }),
    ("backwards", 8_000, 0, |i| {
        fragment(
            CLIENT_HELLO,
            0,
            DECLARED,
            DECLARED - 1 - i % (DECLARED - 1),
            &[0],
        )
    }),
    ("overlapping", 8_000, 0, |i| {
        fragment(
            CLIENT_HELLO,
            0,
            DECLARED,
            i % (DECLARED - 200) + 1,
            &[0; 200],
        )
    }),
    ("each around the last", 1_300, 0, |i| {
        let around = usize::try_from(2 * i).unwrap() % 1400;
        fragment(
            CLIENT_HELLO,
            0,
            DECLARED,
            4096 - i % 700,
            &vec![0; around + 1],
        )
    }),
    ("a message number each", 20_000, 0, |i| {
        fragment(CLIENT_HELLO, u16::try_from(i).unwrap(), DECLARED, 1, &[0])
    }),
    ("256 holes in each of 32 messages", 20_000, 0, |i| {
        let message = u16::try_from(i / 256 % 32).unwrap();
        fragment(CLIENT_HELLO, message, DECLARED, 1 + 2 * (i % 256), &[0])
    }),
    ("no data, a message number each", 20_000, 0, |i| {
        fragment(CLIENT_HELLO, u16::try_from(i).unwrap(), 0, 0, &[])
    }),
    ("100 empty fragments", 1_500, 0, |_| {
        fragment(CLIENT_HELLO, 60_000, 0, 0, &[]).repeat(100)
    }),
    ("a type and a length each", 20_000, 0, |i| {
        let kind = u8::try_from(i % 256).unwrap();
        fragment(kind, 0, i % DECLARED + 2, 1, &[0])
    }),
    ("epoch 1", 20_000, 1, |i| {
        fragment(CLIENT_HELLO, 0, DECLARED, i, &[0])
    }),
    ("epoch 2", 20_000, 2, |i| {
        fragment(CLIENT_HELLO, 0, DECLARED, i, &[0])
    }),
    ("epoch 65535", 20_000, 65_535, |i| {
        fragment(CLIENT_HELLO, 0, DECLARED, i, &[0])
    }),
];

/// More than any shape leaves behind, and less than each leaves without a bound.
const HELD: usize = 400 << 10;

/// This is also the test for the cost of a record: `rtc-dtls` 0.21.1 read every fragment held of
/// the next message again for each one (10 datagrams took 1.8 s with 4000 held). That scan
/// allocates nothing and shows nowhere but in time, so no test counts it; what it goes over is
/// counted here, and "one byte each" fails on 0.21.1.
#[test]
fn fragments_held_are_bounded_whatever_their_shape() {
    let _alone = alone();
    let mut over = Vec::new();
    for connected in [false, true] {
        for (name, records, epoch, body) in SHAPES {
            let mut session = if connected {
                Session::connected(bounds(Profile::Server))
            } else {
                Session::after_ice(bounds(Profile::Server))
            };
            let datagrams = session.datagrams(*epoch, (0..*records).map(body));
            let before = ALLOC.live();
            for datagram in &datagrams {
                session.attack(datagram);
            }
            let held = ALLOC.live().saturating_sub(before);
            println!("{name}, connected {connected}: {held} B held");
            if held > HELD {
                over.push((*name, connected, held));
            }
        }
    }
    assert!(over.is_empty(), "{over:#?}");
}

const CHAIN_CHILD: &str = "PEER_COST_CHAIN_CHILD";
/// Less than a tokio worker has, so a shorter chain shows a recursion.
const CHAIN_STACK: usize = 512 << 10;

#[test]
fn a_chain_of_fragments_does_not_overflow_the_stack_in_child() {
    if std::env::var_os(CHAIN_CHILD).is_none() {
        return;
    }
    for connected in [false, true] {
        let mut session = if connected {
            Session::connected(bounds(Profile::Server))
        } else {
            Session::after_ice(bounds(Profile::Server))
        };
        let next_message = if connected { 6 } else { 0 };
        let chain = (1..DECLARED)
            .chain([0])
            .map(|offset| fragment(CLIENT_HELLO, next_message, DECLARED, offset, &[0]));
        let datagrams = session.datagrams(0, chain);
        std::thread::Builder::new()
            .stack_size(CHAIN_STACK)
            .spawn(move || {
                for datagram in &datagrams {
                    session.attack(datagram);
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

/// The failure is an abort, so it happens in a child.
#[test]
fn a_chain_of_fragments_does_not_overflow_the_stack() {
    let _alone = alone();
    let out = test_fixtures::process::output_bounded(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_chain_of_fragments_does_not_overflow_the_stack_in_child",
            ])
            .env(CHAIN_CHILD, "1"),
        Duration::from_secs(60),
    )
    .unwrap();
    assert!(
        out.status.success(),
        "{:?}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A certificate message of about `size` bytes with certificates of no bytes.
fn empty_certificates(size: u32) -> Vec<u8> {
    let list = vec![0; usize::try_from(size / 3 * 3).unwrap()];
    let mut out = u32::try_from(list.len()).unwrap().to_be_bytes()[1..].to_vec();
    out.extend(list);
    out
}

/// `rtc-dtls` reads the messages it holds again for each datagram of an unfinished handshake.
#[test]
fn a_small_datagram_of_an_unfinished_handshake_is_cheap() {
    let _alone = alone();
    const COST: usize = 512 << 10;
    const COST_PAST_THE_BUDGET: usize = 4 << 10;
    let limits = bounds(Profile::Server);
    for size in [120 << 10, 16_000] {
        let mut session = Session::after_ice(limits);
        // The peer's two hellos arrive, the rest of its handshake does not.
        session.run(|n| n <= 2, |s, _| s.now > stage::Instant::from_millis(500));
        session.message(CERTIFICATE, 2, &empty_certificates(size));
        session.message(CLIENT_KEY_EXCHANGE, 3, &[1, 9]);
        let small = fragment(CLIENT_HELLO, 31, 9, 0, &[]);
        let datagrams: Vec<_> = (0..limits.max_dtls_handshake_datagrams + 100)
            .flat_map(|_| session.datagrams(0, [small.clone()]))
            .collect();
        let costs: Vec<_> = datagrams
            .iter()
            .map(|datagram| ALLOC.measure(|| session.attack(datagram)).0.bytes)
            .collect();
        println!(
            "{size} B certificate message: {:?} B per datagram, then {:?}",
            costs[1],
            costs.last()
        );
        assert!(
            costs.iter().all(|cost| *cost <= COST),
            "{:?}",
            costs.iter().max()
        );
        assert!(
            costs[limits.max_dtls_handshake_datagrams..]
                .iter()
                .all(|cost| *cost <= COST_PAST_THE_BUDGET),
            "{:?}",
            costs.last()
        );
    }
}

#[test]
fn a_handshake_over_a_path_that_loses_most_datagrams_completes() {
    let _alone = alone();
    for profile in Profile::ALL {
        let mut session = Session::after_ice(bounds(profile));
        session.connect(|n| n % 4 == 0);
        assert!(is_rtp(&session.rtp(1, 1)));
    }
}

fn unsealed(ssrc: u32, sequence_number: u16) -> Vec<u8> {
    let mut packet = rtp(ssrc, sequence_number).try_to_bytes().unwrap();
    packet.extend_from_slice(&[0; 10]);
    packet
}

#[test]
fn forged_packets_leave_nothing_behind() {
    let _alone = alone();
    const HELD: usize = 16 << 10;
    const PACKETS: u32 = 1_000;
    let mut session = Session::connected(bounds(Profile::Server));
    let before = ALLOC.live();
    for ssrc in 0..PACKETS {
        let events = session.attack(&unsealed(ssrc, 1));
        assert!(matches!(&events[..], [MediaEvent::AuthFailure { .. }]));
        let mut rtcp = vec![0x80, 201, 0, 1];
        rtcp.extend_from_slice(&ssrc.to_be_bytes());
        rtcp.extend_from_slice(&[0x80, 0, 0, 1]);
        rtcp.extend_from_slice(&[0; 10]);
        let events = session.attack(&rtcp);
        assert!(matches!(&events[..], [MediaEvent::AuthFailure { .. }]));
    }
    let held = ALLOC.live().saturating_sub(before);
    assert!(held <= HELD, "{held} B held after {PACKETS} forged SSRCs");
}

#[test]
fn a_forged_first_packet_does_not_move_the_replay_window() {
    let _alone = alone();
    let mut session = Session::connected(bounds(Profile::Server));
    session.attack(&unsealed(77, 30_000));
    for sequence_number in 100..110 {
        assert!(
            is_rtp(&session.rtp(77, sequence_number)),
            "{sequence_number}"
        );
    }
}

#[test]
fn a_peer_that_names_ssrcs_without_end_holds_a_bounded_number() {
    let _alone = alone();
    const HELD: usize = 256 << 10;
    const FLOOD: u32 = 5_000;
    let limits = bounds(Profile::Server);
    let mut session = Session::connected(limits);
    assert!(is_rtp(&session.rtp(7, 1)));
    let flood: Vec<_> = (0..FLOOD)
        .map(|i| {
            let ssrc = 1_000 + i;
            if i % 2 == 0 {
                session.peer.encrypt_rtp(&rtp(ssrc, 1)).unwrap()
            } else {
                session.peer.encrypt_rtcp(&receiver_report(ssrc)).unwrap()
            }
        })
        .collect();
    let before = ALLOC.live();
    let (mut accepted, mut refused) = (0, 0);
    for packet in &flood {
        for event in session.attack(packet) {
            match event {
                MediaEvent::SsrcRefused { ssrc } => {
                    refused += 1;
                    assert_eq!(ssrc, 999 + u32::try_from(limits.max_ssrcs).unwrap());
                }
                MediaEvent::Rtp(_) | MediaEvent::Rtcp(_) => accepted += 1,
                other => panic!("{other:?}"),
            }
        }
    }
    let held = ALLOC.live().saturating_sub(before);
    println!("{held} B held for {} SSRCs", limits.max_ssrcs);
    assert!(held <= HELD, "{held} B held after {FLOOD} SSRCs");
    assert_eq!((accepted, refused), (limits.max_ssrcs - 1, 1));
    assert!(is_rtp(&session.rtp(7, 2)), "the established source goes on");
}

/// Three simulcast layers with a retransmission stream each, FEC, audio and receiver reports.
const SOURCES: u32 = 9;

#[test]
fn a_peer_that_changes_its_ssrcs_now_and_then_never_meets_the_bound() {
    let _alone = alone();
    for profile in [Profile::Device, Profile::Server, Profile::Headend] {
        let mut session = Session::connected(bounds(profile));
        for change in 0..100 {
            for source in 0..SOURCES {
                let ssrc = change * SOURCES + source;
                assert!(is_rtp(&session.rtp(ssrc, 65_535)), "{profile:?}: {ssrc}");
                assert!(is_rtp(&session.rtp(ssrc, 0)), "{profile:?}: {ssrc}");
                assert!(matches!(&session.rtcp(ssrc)[..], [MediaEvent::Rtcp(_)]));
            }
            session.wait(Duration::from_secs(30));
        }
    }
}

#[test]
fn a_new_source_takes_the_place_of_the_longest_silent_only() {
    let _alone = alone();
    let mut session = Session::connected(bounds(Profile::Server).with_max_ssrcs(3));
    for ssrc in [1, 2, 3] {
        assert!(is_rtp(&session.rtp(ssrc, 1)));
        session.wait(Duration::from_secs(1));
    }
    session.wait(Duration::from_secs(21));
    assert!(matches!(
        &session.rtp(4, 1)[..],
        [MediaEvent::SsrcRefused { ssrc: 4 }]
    ));
    assert!(is_rtp(&session.rtp(1, 2)), "a source in use");
    session.wait(Duration::from_secs(2));
    assert!(is_rtp(&session.rtp(4, 2)), "2 was silent for 25 seconds");
    assert!(session.rtp(2, 2).is_empty(), "reported once");
    assert!(is_rtp(&session.rtp(1, 3)) && is_rtp(&session.rtp(3, 2)));
}

#[test]
fn a_forged_packet_does_not_take_a_place() {
    let _alone = alone();
    let mut session = Session::connected(bounds(Profile::Server).with_max_ssrcs(1));
    assert!(is_rtp(&session.rtp(1, 65_535)));
    assert!(is_rtp(&session.rtp(1, 0)));
    session.wait(Duration::from_secs(60));
    session.attack(&unsealed(2, 1));
    assert!(is_rtp(&session.rtp(1, 1)), "its rollover count is kept");
}

#[test]
fn announced_sources_always_have_a_place() {
    let _alone = alone();
    let mut session = Session::connected(bounds(Profile::Server).with_max_ssrcs(6));
    session.victim.announce_ssrcs([1, 1, 2]);
    assert!(is_rtp(&session.rtp(1, 65_535)));
    assert!(is_rtp(&session.rtp(1, 0)));
    session.wait(Duration::from_secs(3_600));
    for minute in 0..4 {
        for ssrc in 0..20 {
            session.rtp(100 + 20 * minute + ssrc, 1);
        }
        session.wait(Duration::from_secs(60));
    }
    assert!(is_rtp(&session.rtp(1, 1)), "kept while silent");
    for ssrc in 0..20 {
        session.rtp(1_000 + ssrc, 1);
    }
    assert!(is_rtp(&session.rtp(2, 1)), "room for one not heard yet");
}

/// `ssrc` takes a place, others push it out, and its packets are returned.
fn pushed_out(session: &mut Session, ssrc: u32, others: u32) -> Vec<Vec<u8>> {
    session.wait(Duration::from_secs(30));
    let sealed: Vec<_> = (0..20)
        .map(|n| session.peer.encrypt_rtp(&rtp(ssrc, n)).unwrap())
        .collect();
    for packet in &sealed {
        assert!(is_rtp(&session.attack(packet)));
    }
    session.wait(Duration::from_secs(30));
    for other in others..others + 3 {
        assert!(is_rtp(&session.rtp(other, 1)));
    }
    sealed
}

#[test]
fn a_replay_of_a_source_that_lost_its_place_takes_none() {
    let _alone = alone();
    let mut session = Session::connected(bounds(Profile::Server).with_max_ssrcs(3));
    let mut recorded = pushed_out(&mut session, 7, 100);
    recorded.extend(pushed_out(&mut session, 8, 200));
    for next in 0..60 {
        session.wait(Duration::from_secs(30));
        for packet in &recorded {
            assert!(!is_rtp(&session.attack(packet)), "a replay was accepted");
        }
        assert!(
            is_rtp(&session.rtp(1_000 + next, 1)),
            "the peer's next SSRC has a place"
        );
    }
}

#[test]
fn a_source_that_lost_its_place_is_refused_and_an_announced_one_is_not() {
    let _alone = alone();
    let mut session = Session::connected(bounds(Profile::Server).with_max_ssrcs(3));
    pushed_out(&mut session, 7, 100);
    session.wait(Duration::from_secs(30));
    assert!(matches!(
        &session.rtp(7, 100)[..],
        [MediaEvent::SsrcRefused { ssrc: 7 }]
    ));
    assert!(session.rtcp(7).is_empty());
    session.victim.announce_ssrcs([7]);
    assert!(is_rtp(&session.rtp(7, 101)));
}

#[test]
fn the_sources_remembered_are_bounded() {
    const HELD: usize = 4 << 10;
    let _alone = alone();
    let mut session = Session::connected(bounds(Profile::Server).with_max_ssrcs(1));
    assert!(is_rtp(&session.rtp(0, 1)));
    let sealed: Vec<_> = (1..=5_000)
        .map(|ssrc| session.peer.encrypt_rtp(&rtp(ssrc, 1)).unwrap())
        .collect();
    let before = ALLOC.live();
    for packet in &sealed {
        session.wait(Duration::from_secs(25));
        assert!(is_rtp(&session.attack(packet)));
    }
    let held = ALLOC.live().saturating_sub(before);
    assert!(held <= HELD, "{held} B held");
    session.wait(Duration::from_secs(25));
    assert!(!is_rtp(&session.attack(&sealed[4_998])));
    assert!(
        is_rtp(&session.attack(&sealed[0])),
        "the oldest is forgotten"
    );
}

#[test]
fn announcing_every_place_leaves_room_for_unnamed_sources() {
    let _alone = alone();
    let mut session = Session::connected(bounds(Profile::Server).with_max_ssrcs(4));
    session.victim.announce_ssrcs(0..1_000);
    assert!(is_rtp(&session.rtp(5_000, 1)));
}
