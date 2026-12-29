//! The WebRTC session driver (`session_driver::run_session`) on its own: a
//! sans-IO host with no `multimux` behind it. A loopback pair of
//! `MediaTransport`s runs ICE and DTLS over one real UDP socket; a small
//! handler stands in for the protocol (it records what it is told).
#![cfg(all(feature = "media", feature = "tokio", feature = "test-seams"))]

use std::net::SocketAddr;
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
    Control, ControlSender, EndReason, Restart, SessionConfig, SessionHandler, control_channel,
    run_session,
};

const ESTABLISH: Duration = Duration::from_millis(400);
const IDLE: Duration = Duration::from_millis(600);
const MAX_DATAGRAM: usize = 2048;
const STEP: Duration = Duration::from_millis(5);
const PEER_SSRC: u32 = 0x0BAD_F00D;
const PAYLOAD_TYPE: u8 = 96;
const GUARD: Duration = Duration::from_secs(30);
const TIMER_FLOOR: Duration = Duration::from_millis(1);

fn bounds(epoch: Instant, max_ssrcs: usize) -> MediaTransportBounds {
    MediaTransportBounds::for_profile(broadcast_core::Profile::Headend, epoch)
        .with_max_remote_candidates(webrtc_runtime::media::MAX_REMOTE_CANDIDATES)
        .with_timer_floor(TIMER_FLOOR)
        .with_replay_window(1024)
        .with_max_consecutive_bad_dtls_records(8)
        .with_max_ssrcs(max_ssrcs)
}

fn config(establish: Duration, idle: Duration) -> SessionConfig {
    SessionConfig::for_protocol("test", MAX_DATAGRAM, establish, idle)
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
        let mut peer = MediaTransport::with_certificate_for_test(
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

/// A transport that never completes a handshake: an address on loopback no
/// peer sends from, a well-formed remote fingerprint.
fn idle_transport(epoch: Instant, with_gatherer: bool) -> MediaTransport {
    let config = MediaTransportConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        "driveruf".into(),
        "driver-ice-password-0000".into(),
        "peerufra".into(),
        "peer-ice-password-00000".into(),
        SetupRole::Passive,
        "sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
         00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff"
            .into(),
    );
    let config = if with_gatherer {
        config.with_stun_server("127.0.0.1:9".parse().unwrap())
    } else {
        config
    };
    MediaTransport::new(config, stage::Instant::ZERO, bounds(epoch, 16)).unwrap()
}

/// A socket that reads one datagram per poll as a flood, or nothing.
struct FloodSocket {
    ready: bool,
    reads: std::sync::atomic::AtomicU64,
}

impl FloodSocket {
    fn new(ready: bool) -> Self {
        Self {
            ready,
            reads: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

impl webrtc_runtime::session_driver::DatagramIo for FloodSocket {
    async fn recv_from(&self, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
        if !self.ready {
            std::future::pending::<()>().await;
        }
        self.reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        buf[..8].fill(0xAB);
        Ok((8, "127.0.0.1:9".parse().unwrap()))
    }
    async fn send_to(&self, buf: &[u8], _target: SocketAddr) -> std::io::Result<usize> {
        Ok(buf.len())
    }
}

struct TestHandler {
    wake_immediate: bool,
    wakes: u64,
    established: bool,
    rtp: u64,
    live: bool,
    turns: u64,
    timer_fires: u64,
    candidates: u64,
    restarts: Vec<(String, String)>,
    timer_times: Vec<Instant>,
}

impl TestHandler {
    fn new() -> Self {
        Self {
            wake_immediate: false,
            wakes: 0,
            established: false,
            rtp: 0,
            live: false,
            turns: 0,
            timer_fires: 0,
            candidates: 0,
            restarts: Vec::new(),
            timer_times: Vec::new(),
        }
    }
}

impl SessionHandler for TestHandler {
    fn on_handshake_complete(&mut self) {
        self.established = true;
    }
    fn on_events(&mut self, events: &[MediaEvent]) {
        let rtp = events
            .iter()
            .filter(|e| matches!(e, MediaEvent::Rtp(_)))
            .count() as u64;
        self.rtp += rtp;
        self.live = rtp > 0;
    }
    fn is_live(&self) -> bool {
        self.live
    }
    fn wake(&mut self, now: Instant) -> Option<Instant> {
        if self.wake_immediate {
            self.wakes += 1;
            Some(now)
        } else {
            None
        }
    }
    fn on_turn(&mut self, _media: &mut MediaTransport) -> Vec<(SocketAddr, Vec<u8>)> {
        self.turns += 1;
        Vec::new()
    }
    fn timer_fired(&mut self) {
        self.timer_fires += 1;
        self.timer_times.push(Instant::now());
    }
    fn candidates_applied(&mut self, count: u64) {
        self.candidates += count;
    }
    fn restart_applied(&mut self, ufrag: &str, pwd: &str) {
        self.restarts.push((ufrag.to_string(), pwd.to_string()));
    }
}

#[tokio::test]
async fn a_session_with_no_datagram_ends_at_the_establish_timeout() {
    let (tx, control) = control_channel(8);
    let mut handler = TestHandler::new();
    let end = tokio::time::timeout(
        GUARD,
        run_session(
            Arc::new(FloodSocket::new(false)),
            idle_transport(Instant::now(), false),
            control,
            &mut handler,
            &config(ESTABLISH, IDLE),
            None,
        ),
    )
    .await
    .expect("the establish timeout ends a silent session");
    assert_eq!(end, EndReason::EstablishTimeout);
    drop(tx);
}

#[tokio::test(start_paused = true)]
async fn an_idle_session_ends_on_its_own_idle_deadline_and_not_before() {
    // An idle bound shorter than the establish bound: the idle clock runs out
    // first, and the session ends then, not earlier.
    let (tx, control) = control_channel(8);
    let mut handler = TestHandler::new();
    let config = config(Duration::from_secs(600), IDLE);
    let task = tokio::spawn(async move {
        run_session(
            Arc::new(FloodSocket::new(false)),
            idle_transport(Instant::now(), false),
            control,
            &mut handler,
            &config,
            None,
        )
        .await
    });
    tokio::time::sleep(IDLE - Duration::from_millis(1)).await;
    assert!(
        !task.is_finished(),
        "the session ended before its idle deadline"
    );
    tokio::time::sleep(Duration::from_millis(2)).await;
    let end = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the session ends on its idle deadline")
        .expect("task");
    assert_eq!(end, EndReason::Idle);
    drop(tx);
}

#[tokio::test(start_paused = true)]
async fn a_stalled_session_does_not_hold_up_another() {
    const SHORT: Duration = Duration::from_millis(50);
    const LONG: Duration = Duration::from_secs(3600);
    let start = |idle: Duration| {
        let (tx, control) = control_channel(8);
        let config = config(LONG, idle);
        let task = tokio::spawn(async move {
            let mut handler = TestHandler::new();
            run_session(
                Arc::new(FloodSocket::new(false)),
                idle_transport(Instant::now(), false),
                control,
                &mut handler,
                &config,
                None,
            )
            .await
        });
        (tx, task)
    };
    let (_long_tx, long) = start(LONG);
    let (short_tx, short) = start(SHORT);
    let end = tokio::time::timeout(Duration::from_secs(1), short)
        .await
        .expect("the short session ended on its own")
        .expect("task");
    assert_eq!(end, EndReason::Idle);
    assert!(!long.is_finished(), "the stalled session is still waiting");
    long.abort();
    drop(short_tx);
    drop(_long_tx);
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
    let (tx, control) = control_channel(8);
    let config = config(ESTABLISH, IDLE);
    let session = tokio::spawn(async move {
        let mut handler = TestHandler::new();
        let end = run_session(socket, driver, control, &mut handler, &config, None).await;
        (end, handler)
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
    drop(tx);
}

#[tokio::test]
async fn a_delete_command_ends_the_session_before_any_datagram() {
    let (tx, control) = control_channel(8);
    let mut handler = TestHandler::new();
    assert!(tx.terminate());
    let end = run_session(
        Arc::new(FloodSocket::new(false)),
        idle_transport(Instant::now(), false),
        control,
        &mut handler,
        &config(ESTABLISH, IDLE),
        None,
    )
    .await;
    assert_eq!(end, EndReason::Deleted);
}

/// A `DELETE` that arrives while the session is parked on nothing else
/// (no datagram, no handler wake) ends it at once, every round: the wake is
/// a stored permit ([`tokio::sync::Notify::notify_one`]), so a command that
/// lands between the loop's check and the wait is never lost.
/// A `DELETE` racing a session that has nothing else to wait on (garbage on
/// its socket only, never a handler wake) ends it at once, every round: the
/// wake is a stored permit, so a command that lands between the loop's check
/// and the wait is never lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delete_racing_an_idle_session_always_ends_it_promptly() {
    const ROUNDS: u64 = 400;
    const PROMPT: Duration = Duration::from_millis(200);
    for round in 0..ROUNDS {
        let (tx, control) = control_channel(8);
        let config = config(Duration::from_secs(60), Duration::from_secs(60));
        let task = tokio::spawn(async move {
            let mut handler = TestHandler::new();
            run_session(
                Arc::new(FloodSocket::new(true)),
                idle_transport(Instant::now(), false),
                control,
                &mut handler,
                &config,
                None,
            )
            .await
        });
        let delay = Duration::from_micros(200 + (round * 37) % 5000);
        let pusher = std::thread::spawn(move || {
            std::thread::sleep(delay);
            assert!(tx.terminate());
            tx
        });
        let tx = tokio::task::spawn_blocking(move || pusher.join().expect("pusher"))
            .await
            .expect("join");
        let end = tokio::time::timeout(PROMPT, task)
            .await
            .unwrap_or_else(|_| panic!("round {round}: the DELETE did not end the session"))
            .expect("task");
        assert_eq!(end, EndReason::Deleted, "round {round}");
        let _: ControlSender = tx;
        let _: Control = control_channel(1).1;
    }
}

// ---------------------------------------------------------------------------
// The transport's timer: fires with no inbound datagram, cannot be flooded
// away, and a fatal timer error ends the session.
// ---------------------------------------------------------------------------

/// Defect 1 (structural): a transport with a pending timer (here a STUN
/// gatherer, armed with `stun_server`) fires the timer with NO inbound
/// datagram — the handler's timer counter increments and the session stays
/// live (never reaped) until the establish timeout.
#[tokio::test]
async fn a_transport_timer_fires_with_no_inbound_datagram() {
    let (tx, control) = control_channel(8);
    let mut handler = TestHandler::new();
    let start = Instant::now();
    let task = tokio::spawn(async move {
        let end = run_session(
            Arc::new(FloodSocket::new(false)),
            idle_transport(Instant::now(), true),
            control,
            &mut handler,
            &config(ESTABLISH, IDLE),
            None,
        )
        .await;
        (end, handler)
    });
    // The STUN gatherer's first retransmit is sub-second: the establish
    // timeout ends the session, and a transport timer fired before that.
    let (end, handler) = tokio::time::timeout(GUARD, task)
        .await
        .expect("the establish timeout ends a silent session")
        .expect("task");
    assert_eq!(end, EndReason::EstablishTimeout);
    assert!(handler.timer_fires > 0, "the timer fired with no datagram");
    assert!(start.elapsed() < GUARD);
    drop(tx);
}

/// Shared counters for the flood test: reads the socket served and timers
/// the handler saw fire.
#[derive(Default)]
struct FloodCounts {
    reads: std::sync::atomic::AtomicU64,
    reads_with_fires: std::sync::atomic::AtomicU64,
    fires: std::sync::atomic::AtomicU64,
}

/// A socket whose every read is ready at once: a datagram flood, each read
/// advancing the paused clock by the flood's tick, for `limit` reads.
struct FloodingSocket {
    tick: Duration,
    limit: u64,
    counts: Arc<FloodCounts>,
}

impl webrtc_runtime::session_driver::DatagramIo for FloodingSocket {
    async fn recv_from(&self, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
        let read = self
            .counts
            .reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if read >= self.limit {
            std::future::pending::<()>().await;
        }
        tokio::time::advance(self.tick).await;
        // The transport timer count at the first read: an overdue timer is
        // serviced BEFORE a datagram is read.
        if read == 0 {
            self.counts.reads_with_fires.store(
                self.counts.fires.load(std::sync::atomic::Ordering::SeqCst),
                std::sync::atomic::Ordering::SeqCst,
            );
        }
        buf[..8].fill(0xAB);
        Ok((8, "127.0.0.1:9".parse().unwrap()))
    }
    async fn send_to(&self, buf: &[u8], _target: SocketAddr) -> std::io::Result<usize> {
        Ok(buf.len())
    }
}

/// A handler counting timer fires into a shared counter and noting when
/// each fired.
struct CountingHandler {
    counts: Arc<FloodCounts>,
    fired_at: Vec<tokio::time::Instant>,
}

impl SessionHandler for CountingHandler {
    fn is_live(&self) -> bool {
        false
    }
    fn timer_fired(&mut self) {
        self.counts
            .fires
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.fired_at.push(tokio::time::Instant::now());
    }
}

/// Issue #1150, on a paused (virtual) clock: a datagram flood with
/// sub-millisecond gaps (a datagram per virtual 500 us) must not postpone the
/// transport's ICE/DTLS timer. The first deadline is already overdue when the
/// flood starts; it must fire BEFORE the first datagram is read, and the
/// retransmit chain must keep firing through the flood.
#[tokio::test(start_paused = true)]
async fn a_datagram_flood_cannot_postpone_the_transport_timer() {
    const TICK: Duration = Duration::from_micros(500);
    const DATAGRAMS: u64 = 4000;
    let counts = Arc::new(FloodCounts::default());
    let socket = Arc::new(FloodingSocket {
        tick: TICK,
        limit: DATAGRAMS,
        counts: Arc::clone(&counts),
    });
    let mut media = idle_transport(Instant::now(), true);
    let first = media.next_deadline().expect("a STUN gatherer has a timer");
    // The first deadline is already overdue by 5 ms when the flood starts.
    tokio::time::advance(
        first.saturating_duration_since(media.now_at(stage::Instant::ZERO))
            + Duration::from_millis(5),
    )
    .await;
    let (tx, control) = control_channel(8);
    let config = config(Duration::from_secs(3600), Duration::from_secs(3600));
    let handler_counts = Arc::clone(&counts);
    let task = tokio::spawn(async move {
        let mut handler = CountingHandler {
            counts: handler_counts,
            fired_at: Vec::new(),
        };
        run_session(socket, media, control, &mut handler, &config, None).await;
        handler
    });
    while counts.reads.load(std::sync::atomic::Ordering::SeqCst) < DATAGRAMS {
        tokio::task::yield_now().await;
    }
    assert!(
        counts
            .reads_with_fires
            .load(std::sync::atomic::Ordering::SeqCst)
            >= 1,
        "the overdue timer must fire before any datagram is read"
    );
    let fires = counts.fires.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        fires >= 3,
        "the retransmit chain must keep firing through the flood, fired {fires}x"
    );
    task.abort();
    drop(tx);
}

/// A staged fatal transport timer error ends the session: the reason is
/// `TimerError` carrying the error's text (finding N3).
#[tokio::test]
async fn a_timer_error_event_is_surfaced() {
    let mut media = idle_transport(Instant::now(), false);
    media.force_next_timer_error("boom");
    let (tx, control) = control_channel(8);
    let mut handler = TestHandler::new();
    let end = tokio::time::timeout(
        GUARD,
        run_session(
            Arc::new(FloodSocket::new(false)),
            media,
            control,
            &mut handler,
            &config(ESTABLISH, IDLE),
            None,
        ),
    )
    .await
    .expect("the timer error ends the session");
    assert_eq!(end, EndReason::TimerError("boom".into()));
    drop(tx);
}

/// A handler that says every datagram is live (for the idle-reason test).
struct AlwaysLiveHandler {
    live: bool,
    established: bool,
    seen: u64,
}

impl SessionHandler for AlwaysLiveHandler {
    fn on_handshake_complete(&mut self) {
        self.established = true;
    }
    fn on_events(&mut self, _events: &[MediaEvent]) {
        self.live = true;
        self.seen += 1;
    }
    fn is_live(&self) -> bool {
        self.live
    }
}

/// The idle end is named by the bound that passed, not guessed: a datagram
/// before the handshake moves the idle clock, and still the establish bound
/// is the one that passes first, so the session ends with `EstablishTimeout`.
#[tokio::test(start_paused = true)]
async fn the_idle_reason_is_the_bound_that_passed() {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let addr = socket.local_addr().unwrap();
    let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (tx, control) = control_channel(8);
    let config = config(Duration::from_millis(100), Duration::from_millis(600));
    let task = tokio::spawn(async move {
        let mut handler = AlwaysLiveHandler {
            live: false,
            established: false,
            seen: 0,
        };
        let end = run_session(
            socket,
            idle_transport(Instant::now(), false),
            control,
            &mut handler,
            &config,
            None,
        )
        .await;
        (end, handler)
    });
    // Let the session reach its first wait at the admission instant, then
    // move the clock: a stray empty datagram (handled with no event, which
    // the handler counts as live) moves the idle clock off the admission
    // instant before the handshake.
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_millis(1)).await;
    sender.send_to(&[], addr).await.unwrap();
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    // Past the establish bound (101 ms), before the idle bound from the
    // datagram (601 ms): the establish bound is the one that passed.
    assert!(!task.is_finished());
    let (end, handler) = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the establish bound ends the session")
        .expect("task");
    assert!(
        handler.seen >= 1,
        "the datagram reached the handler (seen {})",
        handler.seen
    );
    assert_eq!(end, EndReason::EstablishTimeout);
    assert!(!handler.established);
    drop(tx);
}

/// A stray datagram that fails handling (garbage: not STUN, DTLS or SRTP)
/// does not end the session, before the handshake or after it: the session
/// stays live until the establish bound reaps it. This is the rule for both
/// protocols (WHIP and WHEP).
#[tokio::test(start_paused = true)]
async fn a_stray_datagram_does_not_end_the_session_before_the_handshake() {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let addr = socket.local_addr().unwrap();
    let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (tx, control) = control_channel(8);
    let config = config(Duration::from_secs(1), Duration::from_secs(1));
    let task = tokio::spawn(async move {
        let mut handler = TestHandler::new();
        let end = run_session(
            socket,
            idle_transport(Instant::now(), false),
            control,
            &mut handler,
            &config,
            None,
        )
        .await;
        (end, handler)
    });
    let mut buf = vec![0u8; 2048];
    // A datagram whose first byte is in no band (0x7F): silently ignored,
    // `handle_datagram` returns Ok(()) with no event.
    let _ = buf.pop();
    sender.send_to(&[0x7F; 32], addr).await.unwrap();
    // A DTLS-looking record from an address ICE never selected: rejected by
    // the transport with an error (not authenticated) — must be a stray too.
    sender
        .send_to(&[0x16, 0xFE, 0xFD, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], addr)
        .await
        .unwrap();
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
    assert!(
        !task.is_finished(),
        "a stray datagram must not end a session before the handshake"
    );
    let (end, _handler) = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the establish bound reaps the session")
        .expect("task");
    assert!(matches!(end, EndReason::Idle | EndReason::EstablishTimeout));
    drop(tx);
}

/// Applied ICE changes are counted only when the transport accepts them, and
/// an applied restart reports its new local credentials.
#[tokio::test]
async fn apply_ice_ops_counts_only_applied_changes() {
    let (tx, control) = control_channel(8);
    let good = "1 1 udp 2130706431 127.0.0.1 5000 typ host".to_string();
    assert!(tx.candidates(vec![good, "not a candidate".to_string()]));
    let fragment = b"a=ice-ufrag:newufrag\r\na=ice-pwd:newpwd0123456789abcdefghijk\r\n";
    let restart = Restart {
        plan: webrtc_runtime::ice_fragment::plan_restart(fragment, "peerufra", &[], |len| {
            "k".repeat(len)
        })
        .expect("a valid restart fragment"),
        etag: "etag".into(),
    };
    let expected_ufrag = restart.plan.restart.local_ufrag.clone();
    let expected_pwd = restart.plan.restart.local_pwd().to_string();
    assert!(tx.restart(restart, Vec::new()));
    let mut handler = TestHandler::new();
    let config = config(ESTABLISH, IDLE);
    let task = tokio::spawn(async move {
        let end = run_session(
            Arc::new(FloodSocket::new(false)),
            idle_transport(Instant::now(), false),
            control,
            &mut handler,
            &config,
            None,
        )
        .await;
        (end, handler)
    });
    drop(tx);
    let (end, handler) = tokio::time::timeout(GUARD, task)
        .await
        .expect("the establish bound ends the session")
        .expect("task");
    assert_eq!(end, EndReason::EstablishTimeout);
    assert_eq!(handler.candidates, 1, "only the accepted candidate counted");
    assert_eq!(
        handler.restarts,
        [(expected_ufrag, expected_pwd)],
        "the applied restart reports its new local credentials"
    );
}

/// ICE passwords never render in `Debug`: the restart plan, its credentials,
/// the restart the driver carries and a trickle fragment.
#[test]
fn ice_restart_and_fragment_debug_hide_the_passwords() {
    let fragment = b"a=ice-ufrag:lu\r\na=ice-pwd:local-pwd-secret-0123456789\r\n";
    let restart = Restart {
        plan: webrtc_runtime::ice_fragment::plan_restart(fragment, "oldufrag", &[], |len| {
            "x".repeat(len)
        })
        .expect("a valid restart fragment"),
        etag: "etag".into(),
    };
    for text in [
        format!("{restart:?}"),
        format!("{:?}", restart.plan),
        format!("{:?}", restart.plan.restart),
    ] {
        assert!(!text.contains("pwd-secret"), "{text}");
        assert!(text.contains("lu"), "{text}");
    }
    let parsed = webrtc_runtime::ice_fragment::parse_fragment(
        b"a=ice-ufrag:u\r\na=ice-pwd:fragment-pwd-secret-012345\r\n",
    )
    .expect("a fragment");
    let text = format!("{parsed:?}");
    assert!(!text.contains("pwd-secret"), "{text}");
    assert!(text.contains("redacted"), "{text}");
}

/// A handler whose source has something new the moment it has drained it.
struct Chained {
    source: Arc<tokio::sync::Notify>,
    established: bool,
    turns: Arc<std::sync::atomic::AtomicU64>,
}

const CHAIN: u64 = 200;

impl SessionHandler for Chained {
    fn on_handshake_complete(&mut self) {
        self.established = true;
    }
    fn is_live(&self) -> bool {
        true
    }
    fn wait_event(&mut self) -> Option<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>> {
        Some(Box::pin(Arc::clone(&self.source).notified_owned()))
    }
    fn on_turn(&mut self, _media: &mut MediaTransport) -> Vec<(SocketAddr, Vec<u8>)> {
        use std::sync::atomic::Ordering::Relaxed;
        if self.established && self.turns.fetch_add(1, Relaxed) < CHAIN {
            self.source.notify_waiters();
        }
        Vec::new()
    }
}

/// What is published while or just after the handler drains its source wakes the session: the
/// driver waits on the source from before the turn, not from after it.
#[tokio::test]
async fn what_is_published_right_after_a_turn_is_not_missed() {
    let Pair {
        driver,
        mut peer,
        socket,
        peer_socket,
    } = Pair::connect().await;
    let (tx, control) = control_channel(8);
    let turns = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let mut handler = Chained {
        source: Arc::new(tokio::sync::Notify::new()),
        established: false,
        turns: Arc::clone(&turns),
    };
    let session = tokio::spawn(async move {
        run_session(
            Arc::new(socket),
            driver,
            control,
            &mut handler,
            &config(GUARD, GUARD),
            None,
        )
        .await
    });
    let mut buf = vec![0u8; MAX_DATAGRAM];
    tokio::time::timeout(GUARD, async {
        while !peer_step(&mut peer, &peer_socket, &mut buf).await {}
    })
    .await
    .expect("the handshake");
    let since = Instant::now();
    while turns.load(std::sync::atomic::Ordering::Relaxed) <= CHAIN
        && since.elapsed() < Duration::from_millis(500)
    {
        peer_step(&mut peer, &peer_socket, &mut buf).await;
    }
    let taken = turns.load(std::sync::atomic::Ordering::Relaxed);
    assert!(taken > CHAIN, "{taken} turns");
    tx.terminate();
    assert_eq!(session.await.expect("the session"), EndReason::Deleted);
}
