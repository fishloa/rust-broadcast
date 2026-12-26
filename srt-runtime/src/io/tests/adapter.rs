use super::*;
use crate::packet::SRT_HEADER_LEN;
use crate::packet::{
    AckCif, AckPacket, DataPacket, DropReqPacket, EncryptionKeyField, HandshakeExtensionFlags,
    HandshakeExtensions, HandshakePacket, PacketPosition,
};
use broadcast_core::error::BufferTooShort;

const PEER: &str = "10.0.0.1:9999";
/// TSBPD latency used by the test drivers (the spec minimum, §4.5.1).
const LATENCY_MS: u64 = 120;

fn peer_addr() -> std::net::SocketAddr {
    PEER.parse().unwrap()
}

/// The default peer-idle bound (libsrt's `SRTO_PEERIDLETIMEO`).
const PEER_IDLE_TIMEOUT: Duration = Duration::from_secs(5);

/// `epoch` plus `span`.
fn instant_after(epoch: LinkInstant, span: Duration) -> LinkInstant {
    epoch.checked_add(span).expect("fits")
}

fn data_of(datagram: &[u8]) -> DataPacket<'_> {
    match SrtPacket::parse(datagram) {
        Ok(SrtPacket::Data(d)) => d,
        other => panic!("expected a DATA packet, got {other:?}"),
    }
}

fn control_of(datagram: &[u8]) -> ControlPacket<'_> {
    match SrtPacket::parse(datagram) {
        Ok(SrtPacket::Control(c)) => c,
        other => panic!("expected a control packet, got {other:?}"),
    }
}

fn seq_of(datagram: &[u8]) -> u32 {
    data_of(datagram).seq_number
}

/// Advance the paused clock and run the driver's timer pass at the new instant.
async fn tick(driver: &mut Driver) {
    let now = driver.link_now(Instant::now());
    let delivered = driver.link.poll(now);
    driver.deliver(delivered);
}

/// Hand one datagram to the link and collect what it delivered.
fn ingress(driver: &mut Driver, datagram: Vec<u8>) {
    let now = driver.link_now(Instant::now());
    let delivered = driver.link.on_datagram(&datagram, now);
    driver.deliver(delivered);
}

/// Queue one application payload for transmission at the link's current instant.
fn send_one(driver: &mut Driver, payload: &[u8]) {
    let now = driver.link_now(Instant::now());
    driver.link.send(payload, now);
}

/// Everything the link has queued, in send order.
fn pending(driver: &mut Driver) -> Vec<Vec<u8>> {
    driver.link.take_sent()
}

/// Write everything the link holds out to the socket at the link's current instant.
async fn flush(driver: &mut Driver) {
    let now = driver.link_now(Instant::now());
    let mut sent = Vec::new();
    let delivered = driver.link.poll_io(now, &mut sent);
    driver.deliver(delivered);
    driver.flush_outbound(sent).await.expect("flush");
}

/// The next DATA packet's body when the sender holds one, else the whole queue.
fn data_sent(sent: &[Vec<u8>]) -> Vec<Vec<u8>> {
    sent.iter()
        .filter(|d| matches!(SrtPacket::parse(d), Ok(SrtPacket::Data(_))))
        .cloned()
        .collect()
}

/// How many of `sent` are DATA packets.
fn data_count(sent: &[Vec<u8>]) -> usize {
    sent.iter()
        .filter(|d| matches!(SrtPacket::parse(d), Ok(SrtPacket::Data(_))))
        .count()
}

/// The caller-side settings a test connection runs with.
fn test_params(read_idle: Duration) -> CallerParams {
    CallerParams::new(
        HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        2,
        0,
        LinkTimers {
            cadence: crate::test_support::DEFAULT_CADENCE,
            handshake_timeout: Duration::from_secs(5),
            read_idle,
        },
        crate::test_support::ARQ_BOUNDS,
        vec![7; crate::link::KEY_LEN],
        crate::test_support::TEST_DRIFT_WINDOW,
    )
}

/// What a test connection settled: these values on both sides, peer ISN 0.
fn test_setup(max_flow_window: u32, tlpkt_drop: bool, peer_timestamp_us: u32) -> LinkSetup {
    let socket_id = 1;
    let mut flags = crate::packet::HandshakeExtensionMessageFlags::new(0);
    if tlpkt_drop {
        flags = crate::packet::HandshakeExtensionMessageFlags::new(
            crate::packet::handshake::HS_MSG_FLAG_TLPKTDROP,
        );
    }
    let params = handshake_sm::NegotiatedParams {
        version: 5,
        flags,
        latency: Duration::from_millis(LATENCY_MS),
        own_socket_id: socket_id + 1,
        peer_socket_id: socket_id,
        mtu: 1500,
        max_flow_window_size: max_flow_window,
        stream_id: None,
        group: None,
        #[cfg(feature = "crypto")]
        sek: None,
        #[cfg(feature = "crypto")]
        salt: None,
        #[cfg(feature = "crypto")]
        passphrase: None,
    };
    LinkSetup::new(params, 0, peer_timestamp_us)
}

/// A `Driver` wired to a throwaway bound socket and an unbounded delivery
/// channel, with the same engine defaults `spawn` uses — so the connection
/// can be driven directly through its link without a live handshake.
async fn test_driver(max_flow_window: u32) -> (Driver, mpsc::Receiver<Delivered>) {
    let (driver, rx, _datagram_tx) = test_driver_with_ingress(max_flow_window).await;
    // The inbound-datagram sender is dropped here: the tests that use this
    // drive the link directly, never `Driver::run`'s select loop (which
    // would see the closed channel as "upstream gone").
    (driver, rx)
}

/// Like [`test_driver`], but also returns the live sender of the
/// driver's inbound-datagram channel, so `Driver::run` can be spawned.
async fn test_driver_with_ingress(
    max_flow_window: u32,
) -> (Driver, mpsc::Receiver<Delivered>, mpsc::Sender<Bytes>) {
    test_driver_with_flags(max_flow_window, true, 0, PEER_IDLE_TIMEOUT).await
}

/// A driver whose connection negotiated `tlpkt_drop`, whose peer handshake carried
/// `peer_timestamp_us`, and whose peer may stay silent for `read_idle`.
async fn test_driver_with_flags(
    max_flow_window: u32,
    tlpkt_drop: bool,
    peer_timestamp_us: u32,
    read_idle: Duration,
) -> (Driver, mpsc::Receiver<Delivered>, mpsc::Sender<Bytes>) {
    let udp = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    // Make the socket's writability known up front. Without it the first
    // `send_to` yields to the reactor, and under a paused clock the
    // runtime would then auto-advance time to the (new) write-timeout
    // timer before the real send completes.
    udp.writable().await.unwrap();
    let (deliver, rx) = mpsc::channel(crate::test_support::DELIVER_CHANNEL_CAPACITY.get());
    let (datagram_tx, datagram_rx) = mpsc::channel(crate::test_support::RX_CHANNEL_CAPACITY.get());
    let epoch = Instant::now();
    let (close_tx, close_rx) = mpsc::channel(1);
    let driver = Driver {
        udp,
        peer_addr: peer_addr(),
        peer_socket_id: 1,
        stats: Arc::new(Counters::default()),
        rx: datagram_rx,
        _route_cleanup: RouteCleanup(None),
        _forwarder_guard: TaskGuard(None),
        link: Link::new(
            LinkInstant::ZERO,
            &test_setup(max_flow_window, tlpkt_drop, peer_timestamp_us),
            &test_params(read_idle),
        ),
        last_rx_at: epoch,
        epoch,
        deliver,
        stopped: false,
        read_idle,
        write_timeout: crate::test_support::io_config().timeouts.write,
        keepalive: crate::test_support::DEFAULT_CADENCE.keepalive,
        close_linger: CloseTimings::for_profile(broadcast_core::Profile::Server),
        close_rx,
        close_keepalive: Some(close_tx),
        close_damage: Arc::new(std::sync::Mutex::new(None)),
        #[cfg(test)]
        tick_counter: None,
    };
    (driver, rx, datagram_tx)
}

fn data_bytes(seq: u32, timestamp: u32, payload: &[u8]) -> Vec<u8> {
    let dp = DataPacket {
        seq_number: seq,
        position: PacketPosition::Solo,
        in_order: true,
        key_flag: EncryptionKeyField::NotEncrypted,
        retransmitted: false,
        message_number: seq & crate::packet::data::MESSAGE_NUMBER_MASK,
        timestamp: crate::packet::SrtTimestamp::from_wire(timestamp),
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        data: payload,
    };
    let mut buf = alloc::vec![0u8; dp.serialized_len()];
    dp.serialize_into(&mut buf).expect("serialize data");
    buf
}

fn encrypted_data_bytes(seq: u32, timestamp: u32, payload: &[u8]) -> Vec<u8> {
    let mut buf = data_bytes(seq, timestamp, payload);
    // Flip the `KK` field of word 1 from `00b` to `01b` (even key).
    let word1 = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let word1 = (word1 & !(0b11 << 27)) | (u32::from(EncryptionKeyField::Even.to_bits()) << 27);
    buf[4..8].copy_from_slice(&word1.to_be_bytes());
    buf
}

fn dropreq_bytes(first: u32, last: u32) -> Vec<u8> {
    let pkt = ControlPacket::DropReq(DropReqPacket {
        message_number: crate::packet::MessageNumber::try_new(0).expect("fits"),
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        first_seq: crate::packet::SeqNo::from_wire_masked(first),
        last_seq: crate::packet::SeqNo::from_wire_masked(last),
    });
    let mut buf = alloc::vec![0u8; pkt.serialized_len()];
    pkt.serialize_into(&mut buf).expect("serialize dropreq");
    buf
}

pub(super) fn induction_bytes(socket_id: u32) -> Vec<u8> {
    let hp = HandshakePacket {
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::CONNECTION_REQUEST,
        version: crate::handshake_sm::HANDSHAKE_VERSION_4,
        encryption_field: crate::packet::EncryptionField::NoEncryption,
        extension_field: HandshakeExtensionFlags::new(
            crate::handshake_sm::INDUCTION_LEGACY_SOCKET_TYPE,
        ),
        initial_seq_number: 0,
        mtu: 1500,
        max_flow_window_size: 8192,
        handshake_type: crate::packet::HandshakeType::Induction,
        srt_socket_id: socket_id,
        syn_cookie: 0,
        peer_ip: [0; 4],
        extensions: HandshakeExtensions(Vec::new()),
    };
    let pkt = ControlPacket::Handshake(hp);
    let mut buf = alloc::vec![0u8; pkt.serialized_len()];
    pkt.serialize_into(&mut buf).expect("serialize induction");
    buf
}

/// A CONCLUSION with no extensions and `cookie` — either a stray (cookie
/// 0 never validates) or a probe with a chosen cookie.
fn conclusion_bytes(socket_id: u32, cookie: u32) -> Vec<u8> {
    let hp = HandshakePacket {
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::CONNECTION_REQUEST,
        version: crate::handshake_sm::HANDSHAKE_VERSION_5,
        encryption_field: crate::packet::EncryptionField::NoEncryption,
        extension_field: HandshakeExtensionFlags::new(0),
        initial_seq_number: 0,
        mtu: 1500,
        max_flow_window_size: 8192,
        handshake_type: crate::packet::HandshakeType::Conclusion,
        srt_socket_id: socket_id,
        syn_cookie: cookie,
        peer_ip: [0; 4],
        extensions: HandshakeExtensions(Vec::new()),
    };
    let pkt = ControlPacket::Handshake(hp);
    let mut buf = alloc::vec![0u8; pkt.serialized_len()];
    pkt.serialize_into(&mut buf).expect("serialize conclusion");
    buf
}

/// Drives a real [`CallerHandshake`] through its INDUCTION against `core`
/// and returns the CONCLUSION bytes it produces, leaving `core` with no
/// queued handshake datagram for `src`.
pub(super) fn listener_conclusion(
    core: &mut ListenerCore,
    src: std::net::SocketAddr,
    caller_socket_id: u32,
) -> Vec<u8> {
    let mut caller = CallerHandshake::new(
        caller_socket_id,
        HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
    );
    let induction = caller.start().expect("caller induction");
    core.handle_datagram(src, &induction)
        .expect("the listener answers an induction");
    let answer = core
        .outbound_queue
        .get(&src)
        .and_then(|queue| queue.back())
        .expect("an INDUCTION response")
        .clone();
    core.outbound_queue.remove(&src);
    let parsed = ControlPacket::parse(&answer).expect("parse induction response");
    let mut conclusion = None;
    for outcome in caller.feed(&parsed).expect("caller feed") {
        if let HandshakeOutput::Send(bytes) = outcome {
            conclusion = Some(bytes);
        }
    }
    conclusion.expect("the caller sends a conclusion")
}

fn payload_item(byte: u8) -> crate::link::DeliveredItem {
    crate::link::DeliveredItem::Payload(crate::link::Payload::of(&[byte]))
}

fn damage_item(what: &'static str) -> crate::link::DeliveredItem {
    crate::link::DeliveredItem::Damage(Damage::new(
        DamageKind::MediaUnitDropped,
        Severity::Degraded,
        what,
    ))
}

async fn slow_reader_driver(slots: usize) -> (Driver, mpsc::Receiver<Delivered>) {
    let (mut driver, _rx) = test_driver(8192).await;
    let (tx, rx) = mpsc::channel(slots);
    driver.deliver = tx;
    (driver, rx)
}

async fn all_events(
    rx: &mut mpsc::Receiver<Delivered>,
    control: &Mutex<DeliverControl>,
) -> (Vec<SrtEvent>, Result<Option<SrtEvent>>) {
    let mut events = Vec::new();
    loop {
        match next_event(rx, control).await {
            Ok(Some(event)) => events.push(event),
            other => return (events, other),
        }
    }
}

/// A [`ListenerCore`] over a throwaway socket, never spawned: tests drive
/// `handle_datagram`/`tick_pending` and read its state directly.
pub(super) async fn test_core(config: HandshakeConfig) -> ListenerCore {
    test_core_with_channels(config).await.0
}

/// [`test_core`] plus the live ends of its channels: the unrouted-datagram
/// sender and the accepted-connection receiver.
async fn test_core_with_channels(
    config: HandshakeConfig,
) -> (
    ListenerCore,
    mpsc::Sender<(std::net::SocketAddr, Bytes)>,
    mpsc::Receiver<Result<SrtSocket>>,
) {
    let udp = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let (unrouted_tx, unrouted_rx) =
        mpsc::channel(crate::test_support::UNROUTED_CHANNEL_CAPACITY.get());
    let (accepted_tx, accepted) = mpsc::channel(crate::test_support::ACCEPT_CAPACITY.get());
    let core = ListenerCore {
        udp,
        config,
        io: crate::test_support::io_config(),
        damage_policy: DamagePolicy::default(),
        cookie_keys: CookieKeys::new(
            Instant::now(),
            crate::test_support::DEFAULT_COOKIE_KEY_ROTATION,
        )
        .unwrap(),
        pending: std::collections::HashMap::new(),
        outbound_queue: std::collections::HashMap::new(),
        recent_accepts: std::collections::HashMap::new(),
        routes: Arc::new(Mutex::new(std::collections::HashMap::new())),
        unrouted_rx,
        life: std::sync::Weak::new(),
        accepted_tx,
        overflow_dropped: Arc::new(AtomicU64::new(0)),
        send_errors: Arc::new(AtomicU64::new(0)),
        kek_cache: crate::crypto::KekCache::with_capacity(crate::test_support::DEFAULT_MAX_PENDING),
        key_failures: KeyFailures::new(&crate::test_support::DEFAULT_LISTENER_LIMITS),
        refusals: watch::channel(ListenerRefusals::default()).0,
        accepting: true,
        last_pending_tick: Instant::now(),
    };
    (core, unrouted_tx, accepted)
}

// -----------------------------------------------------------------------
// Each `Driver::poll_timeout` term, with every EARLIER term pushed out of
// the way, so deleting any one of them changes the asserted deadline.
// -----------------------------------------------------------------------

async fn quiet_driver() -> Driver {
    let (mut driver, _rx) = test_driver(8192).await;
    driver.peer_addr = "127.0.0.1:1".parse().unwrap();
    driver
}

/// Wake the loop exactly as `run` would (at `poll_timeout`) for `window`
/// of virtual time, returning how many DATA packets left the queue.
async fn drain_for(driver: &mut Driver, window: Duration) -> usize {
    let start = Instant::now();
    let before = driver.link.queued_len();
    while Instant::now() - start < window {
        let at = driver.poll_timeout().unwrap();
        tokio::time::advance(at - Instant::now()).await;
        tick(driver).await;
        flush(driver).await;
    }
    before - driver.link.queued_len()
}

// -----------------------------------------------------------------------
// Listener: the deadline wiring and send-error handling
// -----------------------------------------------------------------------

fn drain_deliveries(rx: &mut mpsc::Receiver<Delivered>) -> Vec<Bytes> {
    let mut out = Vec::new();
    while let Ok(item) = rx.try_recv() {
        if let Delivered::Event(SrtEvent::Payload(payload)) = item {
            out.push(payload);
        }
    }
    out
}

/// Everything queued for the application, split into payloads and damage
/// reports (one pass: a second drain would find the channel empty).
fn drain_all(rx: &mut mpsc::Receiver<Delivered>) -> (Vec<Bytes>, Vec<Damage>) {
    let mut payloads = Vec::new();
    let mut damages = Vec::new();
    while let Ok(item) = rx.try_recv() {
        match item {
            Delivered::Event(SrtEvent::Payload(payload)) => payloads.push(payload),
            Delivered::Event(SrtEvent::Damage(damage)) => damages.push(damage),
        }
    }
    (payloads, damages)
}

// -----------------------------------------------------------------------
// Item 1 — encryption in the tokio adapter
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Issue #1062 — sequence/message-number wrap must not panic
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Item 6 — ACK/NAK must not queue behind a not-yet-due paced DATA packet
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Item 2 — one loss must not freeze delivery or grow memory
// -----------------------------------------------------------------------

// Paused-clock tests: `Driver` reads `tokio::time::Instant`, so
// `tokio::time::advance` moves its notion of "now" exactly and instantly —
// no real sleeping, no dependence on scheduler timing.

#[cfg(feature = "crypto")]
#[cfg(feature = "crypto")]
fn refresh_test_thresholds() -> crate::km_refresh::KmRefreshThresholds {
    crate::km_refresh::KmRefreshThresholds::new(20, 5).unwrap()
}

/// #2840: a peer re-sending the same Key Material message back to back
/// gets one answer, not one PBKDF2 run per datagram; a repeat after the
/// interval is answered from the KEK cache instead of deriving again.
/// How many Key Material responses (`KMRSP`) a link queued.
#[cfg(feature = "crypto")]
fn kmrsp_sent(sent: &[Vec<u8>]) -> usize {
    sent.iter()
        .filter(|d| {
            matches!(
                control_of(d),
                ControlPacket::UserDefined(u)
                    if u.subtype == crate::packet::handshake::EXT_TYPE_KMRSP
            )
        })
        .count()
}

#[cfg(feature = "crypto")]
async fn encrypted_pair() -> (
    Driver,
    mpsc::Receiver<Delivered>,
    Driver,
    mpsc::Receiver<Delivered>,
) {
    let (mut a, a_rx) = test_driver(8192).await;
    let (mut b, b_rx) = test_driver(8192).await;
    let salt = [0x3Cu8; crate::crypto::SALT_LEN];
    let sek = vec![0x42u8; 16];
    for d in [&mut a, &mut b] {
        d.link.install_refresh_test_keys(
            b"refresh-passphrase",
            &sek,
            salt,
            refresh_test_thresholds(),
        );
    }
    (a, a_rx, b, b_rx)
}

#[cfg(feature = "crypto")]
fn is_kmreq(datagram: &[u8]) -> bool {
    matches!(
        SrtPacket::parse(datagram),
        Ok(SrtPacket::Control(ControlPacket::UserDefined(u)))
            if u.subtype == crate::packet::handshake::EXT_TYPE_KMREQ
    )
}

#[cfg(feature = "crypto")]
fn pump(from: &mut Driver, to: &mut Driver, kmreqs_to_drop: &mut usize) {
    for datagram in pending(from) {
        if is_kmreq(&datagram) && *kmreqs_to_drop > 0 {
            *kmreqs_to_drop -= 1;
            continue;
        }
        ingress(to, datagram);
    }
}

#[cfg(feature = "crypto")]
const REFRESH_TEST_PACKETS: u8 = 100;
#[cfg(feature = "crypto")]
const DRAIN_STEPS: u8 = 10;
#[cfg(feature = "crypto")]
const REFRESH_TEST_STEP: Duration = Duration::from_millis(20);

#[cfg(feature = "crypto")]
fn payloads(rx: &mut mpsc::Receiver<Delivered>) -> Vec<u8> {
    drain_deliveries(rx).iter().map(|p| p[0]).collect()
}

// -----------------------------------------------------------------------
// Item 3 — bound listener pending state
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Item 2 (BLOCKER) — dropping an accepted socket must not leak its route
// -----------------------------------------------------------------------

const SLOW_HANDSHAKE: Duration = Duration::from_millis(500);
const SHORT_IDLE: Duration = Duration::from_millis(300);

fn short_idle_config() -> SrtSocketConfig {
    SrtSocketConfig::new(
        HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        crate::test_support::io_config()
            .with_timeouts(crate::test_support::SRT_TIMEOUTS.with_read_idle(SHORT_IDLE)),
        UdpOptions::new(),
    )
}

/// A connection made after a handshake longer than the idle bound is still up when it is made:
/// the silence clock starts at the conclusion, not at the handshake's start.
async fn assert_alive_after_slow_handshake(socket: &mut SrtSocket) {
    let concluded = Instant::now();
    let ended = tokio::time::timeout(SHORT_IDLE / 2, socket.recv()).await;
    assert!(
        ended.is_err(),
        "the caller ended {:?} after its handshake concluded: {ended:?}",
        concluded.elapsed()
    );
}

// -----------------------------------------------------------------------
// r08-SRT-W6 — liveness: keep-alive, idle timeout, bounded send buffer
// -----------------------------------------------------------------------

fn control_kind(datagram: &[u8]) -> &'static str {
    match control_of(datagram) {
        ControlPacket::KeepAlive(_) => "keepalive",
        ControlPacket::Ack(_) => "ack",
        ControlPacket::Nak(_) => "nak",
        ControlPacket::AckAck(_) => "ackack",
        _ => "other",
    }
}

/// The control packets a link hands over, named.
fn control_kinds(sent: &[Vec<u8>]) -> Vec<&'static str> {
    sent.iter()
        .filter(|d| matches!(SrtPacket::parse(d), Ok(SrtPacket::Control(_))))
        .map(|d| control_kind(d))
        .collect()
}

fn keepalive_bytes() -> Vec<u8> {
    let ka = ControlPacket::KeepAlive(crate::packet::KeepAlivePacket {
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        libsrt_pad: true,
    });
    let mut buf = alloc::vec![0u8; ka.serialized_len()];
    ka.serialize_into(&mut buf).expect("serialize keepalive");
    buf
}

fn light_ack(last_ack: u32) -> Vec<u8> {
    let ack = ControlPacket::Ack(AckPacket {
        ack_number: crate::packet::AckNumber::ZERO,
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        cif: AckCif::Light {
            last_ack_seq: crate::packet::SeqNo::from_wire_masked(last_ack),
        },
    });
    let mut bytes = alloc::vec![0u8; ack.serialized_len()];
    ack.serialize_into(&mut bytes).expect("serialize ack");
    bytes
}

fn nak_for(seq: u32) -> Vec<u8> {
    use crate::packet::number::SeqNo;
    use crate::packet::{LossListEntry, NakPacket};
    let nak = ControlPacket::Nak(NakPacket {
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        entries: alloc::vec![LossListEntry::Single(
            SeqNo::try_new(seq).expect("fits 31 bits")
        )],
    });
    let mut bytes = alloc::vec![0u8; nak.serialized_len()];
    nak.serialize_into(&mut bytes).expect("serialize nak");
    bytes
}

/// A datagram wait's budget, in steps of paused time. Each step moves the clock by at most
/// [`crate::link::MIN_WAKE`] (the driver's own wake-up floor) or parks on the socket, so
/// the count is engine work, not wall time, and a loaded host cannot use any of it up.
const DATAGRAM_WAIT_STEPS: u32 = 30_000;

/// Wait for one datagram in the socket. With the clock paused the runtime only moves time
/// when it parks on a timer, so the one timer here is the driver's own floor: time moves
/// a driver floor at a time and the driver's deadlines fire in order, however loaded the
/// host is. A datagram already sent is taken via the biased socket branch first.
async fn recv_one(sink: &UdpSocket, buf: &mut [u8]) -> Vec<u8> {
    for _ in 0..DATAGRAM_WAIT_STEPS {
        tokio::select! {
            biased;
            read = sink.recv(buf) => {
                let n = read.expect("UDP receive");
                return buf[..n].to_vec();
            }
            () = tokio::time::sleep(crate::link::MIN_WAKE) => {}
        }
    }
    panic!("timed out waiting for a datagram after {DATAGRAM_WAIT_STEPS} driver wake-ups");
}

/// Wait for the driver task to end, counting steps of paused time rather than wall time.
async fn await_driver(handle: tokio::task::JoinHandle<()>) {
    let mut handle = handle;
    for _ in 0..DATAGRAM_WAIT_STEPS {
        tokio::select! {
            biased;
            joined = &mut handle => {
                joined.expect("driver task");
                return;
            }
            () = tokio::time::sleep(crate::link::MIN_WAKE) => {}
        }
    }
    panic!("the driver task did not end within {DATAGRAM_WAIT_STEPS} driver wake-ups");
}

async fn data_seqs(sink: &UdpSocket, buf: &mut [u8], expected: usize) -> Vec<u32> {
    let mut seqs = Vec::new();
    while seqs.len() < expected {
        let bytes = recv_one(sink, buf).await;
        if let Ok(SrtPacket::Data(data)) = SrtPacket::parse(&bytes)
            && !data.retransmitted
        {
            seqs.push(data.seq_number);
        }
    }
    seqs
}

async fn recv_until(
    sink: &UdpSocket,
    buf: &mut [u8],
    mut found: impl FnMut(&[u8]) -> bool,
) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    loop {
        let bytes = recv_one(sink, buf).await;
        let done = found(&bytes);
        packets.push(bytes);
        if done {
            return packets;
        }
    }
}

// -----------------------------------------------------------------------
// r08-SRT-W12 — typed errors
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// #1134 — a poisoned lock must not cascade
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// r08-SRT-W9 — the time base is seeded from the handshake
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Pacing schedule (issue #1061), deterministically
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// Stale sequence numbers, and the negotiated TLPKTDROP flag
// -----------------------------------------------------------------------

// -----------------------------------------------------------------------
// #1142 / O5 — the cookie key is secret, 128 bits, and rotates
// -----------------------------------------------------------------------

fn induction_cookie(listener: &mut ListenerCore, src: std::net::SocketAddr) -> u32 {
    listener
        .handle_datagram(src, &induction_bytes(7))
        .expect("induction");
    let response = listener
        .outbound_queue
        .get_mut(&src)
        .and_then(VecDeque::pop_back)
        .expect("an INDUCTION response");
    match SrtPacket::parse(&response).expect("parse") {
        SrtPacket::Control(ControlPacket::Handshake(hp)) => hp.syn_cookie,
        other => panic!("expected a handshake, got {other:?}"),
    }
}

fn test_life() -> Arc<ListenerLife> {
    Arc::new(ListenerLife {
        cancel: CancellationToken::new(),
        tasks: TaskTracker::new(),
    })
}

fn conclusion_with_encryption(socket_id: u32, encryption_field: EncryptionField) -> Vec<u8> {
    let hp = HandshakePacket {
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::CONNECTION_REQUEST,
        version: crate::handshake_sm::HANDSHAKE_VERSION_5,
        encryption_field,
        extension_field: HandshakeExtensionFlags::new(0),
        initial_seq_number: 0,
        mtu: 1500,
        max_flow_window_size: 8192,
        handshake_type: crate::packet::HandshakeType::Conclusion,
        srt_socket_id: socket_id,
        syn_cookie: 0,
        peer_ip: [0; 4],
        extensions: HandshakeExtensions(Vec::new()),
    };
    let pkt = ControlPacket::Handshake(hp);
    let mut buf = alloc::vec![0u8; pkt.serialized_len()];
    pkt.serialize_into(&mut buf).expect("serialize conclusion");
    buf
}

fn conclusion_with_extension_flags(
    socket_id: u32,
    extension_field: HandshakeExtensionFlags,
) -> Vec<u8> {
    let hp = HandshakePacket {
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::CONNECTION_REQUEST,
        version: crate::handshake_sm::HANDSHAKE_VERSION_5,
        encryption_field: EncryptionField::NoEncryption,
        extension_field,
        initial_seq_number: 0,
        mtu: 1500,
        max_flow_window_size: 8192,
        handshake_type: crate::packet::HandshakeType::Conclusion,
        srt_socket_id: socket_id,
        syn_cookie: 0,
        peer_ip: [0; 4],
        extensions: HandshakeExtensions(Vec::new()),
    };
    let pkt = ControlPacket::Handshake(hp);
    let mut buf = alloc::vec![0u8; pkt.serialized_len()];
    pkt.serialize_into(&mut buf).expect("serialize conclusion");
    buf
}

#[path = "adapter_backpressure.rs"]
mod adapter_backpressure;
#[path = "adapter_config.rs"]
mod adapter_config;
#[path = "adapter_crypto.rs"]
mod adapter_crypto;
#[path = "adapter_deadlines.rs"]
mod adapter_deadlines;
#[path = "adapter_delivery.rs"]
mod adapter_delivery;
#[path = "adapter_handshake.rs"]
mod adapter_handshake;
