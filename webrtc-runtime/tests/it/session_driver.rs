//! The WebRTC session driver (`session_driver::run_session`) on its own: a
//! sans-IO host with no `multimux` behind it. A loopback pair of
//! `MediaTransport`s runs ICE and DTLS over one real UDP socket; a small
//! handler stands in for the protocol (it records what it is told). Each test
//! breaks one behaviour of the driver.
#![cfg(all(feature = "media", feature = "tokio", feature = "test-seams"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use broadcast_core::stage;
use rtc_dtls::crypto::Certificate;
use rtc_dtls::crypto_provider::default_provider;
use tokio::net::UdpSocket;
use webrtc_runtime::media::{
    MediaEvent, MediaTransport, MediaTransportBounds, MediaTransportConfig, SetupRole,
    certificate_fingerprint,
};
use webrtc_runtime::session_driver::{
    Counters, EndReason, LivenessRule, SessionClock, SessionConfig, SessionHandler, SystemClock,
    Trigger, control_channel, run_session,
};

const ESTABLISH: Duration = Duration::from_millis(400);
const IDLE: Duration = Duration::from_millis(600);
const MAX_DATAGRAM: usize = 2048;
const STEP: Duration = Duration::from_millis(5);
const PEER_SSRC: u32 = 0x0BAD_F00D;
const PAYLOAD_TYPE: u8 = 96;
const GUARD: Duration = Duration::from_secs(30);

fn bounds(epoch: Instant, max_ssrcs: usize) -> MediaTransportBounds {
    MediaTransportBounds::for_profile(broadcast_core::Profile::Headend, epoch)
        .with_max_remote_candidates(webrtc_runtime::media::MAX_REMOTE_CANDIDATES)
        .with_timer_floor(Duration::from_millis(1))
        .with_replay_window(1024)
        .with_max_consecutive_bad_dtls_records(8)
        .with_max_ssrcs(max_ssrcs)
}

/// A loopback pair: `driver` is the passive side the session answers for,
/// `peer` the active side, on loopback addresses `socket` and `peer_socket`
/// are bound to.
struct Pair {
    driver: MediaTransport,
    peer: MediaTransport,
    socket: UdpSocket,
    peer_socket: UdpSocket,
}

impl Pair {
    async fn connect() -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let driver_addr = socket.local_addr().unwrap();
        let peer_addr = peer_socket.local_addr().unwrap();
        let provider = default_provider().unwrap();
        let ours =
            Certificate::generate_self_signed(vec!["localhost".into()], provider.crypto()).unwrap();
        let theirs =
            Certificate::generate_self_signed(vec!["localhost".into()], provider.crypto()).unwrap();
        let (fo, ft) = (
            certificate_fingerprint(&ours),
            certificate_fingerprint(&theirs),
        );
        let epoch = Instant::now();
        let mut driver = MediaTransport::with_certificate_for_test(
            MediaTransportConfig::new(
                driver_addr,
                "driveruf".into(),
                "driver-ice-password-0000".into(),
                "peerufra".into(),
                "peer-ice-password-00000".into(),
                SetupRole::Passive,
                format!("sha-256 {ft}"),
            )
            .with_is_controlling(false),
            ours,
            stage::Instant::ZERO,
            bounds(epoch, 16),
        )
        .unwrap();
        let peer = MediaTransport::with_certificate_for_test(
            MediaTransportConfig::new(
                peer_addr,
                "peerufra".into(),
                "peer-ice-password-00000".into(),
                "driveruf".into(),
                "driver-ice-password-0000".into(),
                SetupRole::Active,
                format!("sha-256 {fo}"),
            )
            .with_is_controlling(true),
            theirs,
            stage::Instant::ZERO,
            bounds(epoch, 1 << 20),
        )
        .unwrap();
        let mut peer = peer;
        let driver_candidate = driver.local_candidates().remove(0);
        let peer_candidate = peer.local_candidates().remove(0);
        driver.add_remote_candidate(&peer_candidate).unwrap();
        peer.add_remote_candidate(&driver_candidate).unwrap();
        Self {
            driver,
            peer,
            socket,
            peer_socket,
        }
    }
}

/// One step of the peer side: sends what it owes the driver's socket and
/// feeds it what its own socket received.
async fn peer_step(peer: &mut MediaTransport, peer_socket: &UdpSocket, buf: &mut [u8]) -> bool {
    while let Some(d) = peer.poll_transmit() {
        let _ = peer_socket.send_to(&d.bytes, d.peer).await;
    }
    let now = peer.stamp_of(Instant::now());
    let events = tokio::select! {
        r = peer_socket.recv_from(buf) => {
            let (n, from) = r.unwrap();
            peer.handle_datagram(from, &buf[..n], now).unwrap_or_default()
        }
        () = tokio::time::sleep(STEP) => peer.on_deadline(now),
    };
    events
        .iter()
        .any(|e| matches!(e, MediaEvent::DtlsHandshakeComplete))
}

struct TestHandler {
    established: bool,
    rtp: u64,
    ended_turns: u64,
    timer_errors: Vec<String>,
}

impl TestHandler {
    fn new() -> Self {
        Self {
            established: false,
            rtp: 0,
            ended_turns: 0,
            timer_errors: Vec::new(),
        }
    }
}

impl SessionHandler for TestHandler {
    fn is_established(&self) -> bool {
        self.established
    }
    fn on_handshake_complete(&mut self) {
        self.established = true;
    }
    fn on_events(
        &mut self,
        rtp: &[Vec<u8>],
        _unserialisable: u64,
        _rtcp: &[rtp_packet::rtcp::CompoundPacket],
    ) {
        self.rtp += rtp.len() as u64;
    }
    fn is_live(&self) -> bool {
        self.rtp > 0
    }
    fn wake(&mut self) -> Option<Instant> {
        None
    }
    fn on_time(&mut self, _now: Instant) {}
    fn on_turn(&mut self, _media: &mut Option<MediaTransport>, trigger: Trigger) {
        if trigger == Trigger::Ending {
            self.ended_turns += 1;
        }
    }
    fn on_timer_error(&mut self, error: &str) {
        self.timer_errors.push(error.to_string());
    }
}

fn config(liveness: LivenessRule) -> SessionConfig {
    SessionConfig::for_protocol("test", MAX_DATAGRAM, ESTABLISH, IDLE, liveness)
}

#[tokio::test]
async fn a_session_with_no_datagram_ends_at_the_establish_timeout() {
    let pair = Pair::connect().await;
    let (_tx, rx) = control_channel(8);
    let mut handler = TestHandler::new();
    let clock: Arc<dyn SessionClock> = Arc::new(SystemClock::new());
    let counters = Counters::default();
    let end = run_session(
        Arc::new(pair.socket),
        pair.driver,
        rx,
        &mut handler,
        &config(LivenessRule::Rtp),
        clock,
        &counters,
    )
    .await;
    assert_eq!(end, EndReason::EstablishTimeout);
    assert_eq!(handler.ended_turns, 1, "the ending turn ran once");
    let _ = pair.peer;
}

#[tokio::test]
async fn the_loopback_peer_handshakes_sends_rtp_and_its_close_notify_ends_the_session() {
    let Pair {
        driver,
        mut peer,
        socket,
        peer_socket,
    } = Pair::connect().await;
    let start = tokio::time::Instant::now();
    let socket = Arc::new(socket);
    let driver_addr = socket.local_addr().unwrap();
    let (tx, rx) = control_channel(8);
    let config = config(LivenessRule::Rtp);
    let counters = Arc::new(Counters::default());
    let clock: Arc<dyn SessionClock> = Arc::new(SystemClock::new());
    let session = tokio::spawn({
        let clock = Arc::clone(&clock);
        let counters = Arc::clone(&counters);
        let socket = Arc::clone(&socket);
        async move {
            let mut handler = TestHandler::new();
            let end =
                run_session(socket, driver, rx, &mut handler, &config, clock, &*counters).await;
            (end, handler)
        }
    });
    let mut buf = vec![0u8; 2048];
    let mut handshaken = false;
    for _round in 0..400 {
        if peer_step(&mut peer, &peer_socket, &mut buf).await {
            handshaken = true;
            break;
        }
        if tokio::time::Instant::now() > start + GUARD {
            break;
        }
    }

    assert!(handshaken, "the loopback peer completes its handshake");
    let packet = rtp_packet::RtpPacket {
        marker: true,
        payload_type: PAYLOAD_TYPE,
        sequence_number: 1.into(),
        timestamp: 0,
        ssrc: PEER_SSRC.into(),
        csrc: Vec::new(),
        extension: None,
        padding: None,
        payload: &[0x65, 0xaa, 0xbb],
    };
    let sealed = peer.encrypt_rtp(&packet).unwrap();
    peer_socket.send_to(&sealed, driver_addr).await.unwrap();
    for _ in 0..200 {
        let _ = peer_step(&mut peer, &peer_socket, &mut buf).await;
        if counters.stats().rtp_packets >= 1 {
            break;
        }
    }
    assert_eq!(counters.stats().rtp_packets, 1, "one decrypted RTP packet");
    let now = peer.stamp_of(Instant::now());
    peer.close(now);
    while let Some(d) = peer.poll_transmit() {
        let _ = peer_socket.send_to(&d.bytes, driver_addr).await;
    }
    let (end, handler) = tokio::time::timeout(GUARD, session)
        .await
        .expect("the session ends")
        .expect("task");
    assert_eq!(end, EndReason::PeerClosed);
    assert_eq!(handler.rtp, 1, "the handler saw the decrypted packet");
    assert_eq!(handler.ended_turns, 1);
    drop(tx);
}

#[tokio::test]
async fn a_delete_command_ends_the_session_before_any_datagram() {
    let pair = Pair::connect().await;
    let (tx, rx) = control_channel(8);
    let mut handler = TestHandler::new();
    let clock: Arc<dyn SessionClock> = Arc::new(SystemClock::new());
    let counters = Counters::default();
    assert!(tx.terminate());
    let end = run_session(
        Arc::new(pair.socket),
        pair.driver,
        rx,
        &mut handler,
        &config(LivenessRule::Rtp),
        clock,
        &counters,
    )
    .await;
    assert_eq!(end, EndReason::Deleted);
    assert_eq!(handler.ended_turns, 1);
    let _ = pair.peer;
}
