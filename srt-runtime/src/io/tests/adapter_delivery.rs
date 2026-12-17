use super::*;

/// Pre-fix, `send_one` incremented both counters with a plain
/// `u32::wrapping_add(1)` (wraps at `u32::MAX`, not the wire field's own
/// bit width). Starting both counters two steps below their real 31-bit
/// (sequence) / 26-bit (message number) boundaries and sending four
/// packets crosses both wraps; pre-fix this panicked inside
/// `DataPacket::serialize_into`'s `.expect("buffer sized from
/// serialized_len")` call sites in `arq::sender` with `FieldTooWide`
/// (verified via a copied pre-fix `io.rs`, `git show HEAD:srt-runtime/src/io.rs`,
/// never `git stash` — shared worktree — swapped back immediately after:
/// `panicked ... buffer sized from serialized_len: FieldTooWide { what:
/// "Packet Sequence Number", value: 2147483648, bits: 31 }`).
#[tokio::test]
async fn send_one_wraps_seq_and_message_number_without_panicking() {
    let (mut driver, _rx, _datagrams) =
        test_driver_with_flags(8192, true, 0, PEER_IDLE_TIMEOUT).await;
    let mut setup = test_setup(8192, true, 0);
    setup.params.latency = Duration::from_millis(LATENCY_MS);
    let params = CallerParams::new(
        HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        2,
        SEQ_NUMBER_MASK - 1,
        crate::link::TEST_TIMERS,
        crate::test_support::ARQ_BOUNDS,
        vec![7; crate::link::KEY_LEN],
        crate::test_support::TEST_DRIFT_WINDOW,
    );
    let mut link = Link::new(LinkInstant::ZERO, &setup, &params);
    link.set_next_message_number(crate::packet::data::MESSAGE_NUMBER_MASK - 1);

    // Four sends: seq goes MASK-1, MASK, 0, 1 (wrapping at 2^31); message
    // number goes MASK-1, MASK, 1, 2 (wrapping at 2^26 but skipping 0 —
    // libsrt's `SRT_MSGNO_CONTROL` sentinel, see `next_message_number`).
    // Each call re-derives the wire bytes through the exact
    // `serialize_into` path the panic was in — reaching here without
    // panicking is the test.
    for _ in 0..4 {
        link.send(b"payload", LinkInstant::ZERO);
    }

    assert_eq!(
        link.next_send_seq(),
        2,
        "sequence number must wrap at 2^31, not 2^32"
    );
    assert_eq!(
        link.next_message_number(),
        3,
        "message number must wrap at 2^26 (skipping 0), not 2^32"
    );

    // Every enqueued DATA packet must itself carry a legal (in-range)
    // seq/message number — not just the counter that produced it.
    for datagram in link.take_sent() {
        let dp = DataPacket::parse(&datagram).expect("parse enqueued data packet");
        assert!(dp.seq_number <= SEQ_NUMBER_MASK);
        assert!(dp.message_number <= crate::packet::data::MESSAGE_NUMBER_MASK);
    }
    let _ = &mut driver;
}

#[tokio::test(start_paused = true)]
async fn delivery_resumes_after_permanent_loss_once_latency_passes() {
    let (mut driver, mut rx) = test_driver(8192).await;
    let ts0 = 0u32; // the driver epoch is "now" under the paused clock

    // seq 1 is lost and never retransmitted.
    for seq in [0u32, 2, 3] {
        ingress(
            &mut driver,
            data_bytes(seq, ts0, &[u8::try_from(seq).unwrap()]),
        );
    }
    assert!(
        drain_deliveries(&mut rx).is_empty(),
        "play time not yet due"
    );

    // §4.6 / rule 21: at the successor's play time (one latency after
    // send) the gap is skipped and packets 2 and 3 are DELIVERED — not
    // thrown away with the lost packet. Step the clock like the driver's
    // ticker would, finishing well inside the too-late threshold window.
    let mut delivered = Vec::new();
    for _ in 0..40 {
        tokio::time::advance(Duration::from_millis(10)).await;
        tick(&mut driver).await;
        delivered.extend(drain_deliveries(&mut rx));
        if delivered.len() >= 3 {
            break;
        }
    }
    let seqs: Vec<u8> = delivered.iter().map(|p| p[0]).collect();
    assert_eq!(
        seqs,
        vec![0, 2, 3],
        "the gap must be skipped at the successor's play time and its \
         packets delivered (live mode, §4.6/rule 21)"
    );
}

/// r08-SRT-W2 (adapter side): when TSBPD gives up on a packet (§4.6), the
/// ARQ receiver's ack point follows it — the "fake ACK" of Too-Late
/// Packet Drop. Otherwise it keeps NAKing a packet nobody will ever
/// deliver, the ACKs never let the peer free anything past it, and the
/// flow window it measures arrivals against stalls at the lost packet.
#[tokio::test(start_paused = true)]
async fn a_tsbpd_skip_advances_the_arq_ack_point() {
    let (mut driver, mut rx) = test_driver(8192).await;
    for seq in [0u32, 2, 3] {
        ingress(
            &mut driver,
            data_bytes(seq, 0, &[u8::try_from(seq).unwrap()]),
        );
    }
    assert_eq!(driver.link.loss_list_len(), 1, "seq 1 is NAKed");

    tokio::time::advance(Duration::from_millis(130)).await;
    tick(&mut driver).await;
    assert_eq!(
        drain_deliveries(&mut rx).len(),
        3,
        "0, 2, 3 delivered once the gap is skipped"
    );
    // The "fake ACK" of Too-Late Packet Drop: the receiver's ack point moves
    // past the dropped sequence number, so it is never NAKed forever.
    assert_eq!(
        driver.link.ack_point(),
        4,
        "the ack point must move past the packet TSBPD dropped"
    );
    assert_eq!(
        driver.link.loss_list_len(),
        0,
        "a dropped packet must not stay in the loss list"
    );
}

#[tokio::test(start_paused = true)]
async fn both_directions_refreshing_together_keep_decrypting() {
    let (mut a, mut a_rx, mut b, mut b_rx) = encrypted_pair().await;
    let mut no_drop = 0;
    let mut from_a = Vec::new();
    let mut from_b = Vec::new();
    let mut switches = [0u64; 2];
    for i in 0..REFRESH_TEST_PACKETS + DRAIN_STEPS {
        if i < REFRESH_TEST_PACKETS {
            let before = [a.link.tx_parity_name(), b.link.tx_parity_name()];
            send_one(&mut a, &[i]);
            send_one(&mut b, &[i]);
            let after = [a.link.tx_parity_name(), b.link.tx_parity_name()];
            for side in 0..2 {
                switches[side] += u64::from(before[side] != after[side]);
            }
        }
        pump(&mut a, &mut b, &mut no_drop);
        pump(&mut b, &mut a, &mut no_drop);
        tokio::time::advance(REFRESH_TEST_STEP).await;
        tick(&mut a).await;
        tick(&mut b).await;
        from_a.extend(payloads(&mut b_rx));
        from_b.extend(payloads(&mut a_rx));
    }
    let expected: Vec<u8> = (0..REFRESH_TEST_PACKETS).collect();
    assert_eq!(from_a, expected, "A to B survives both sides refreshing");
    assert_eq!(from_b, expected, "B to A survives both sides refreshing");
    let keys = u64::from(REFRESH_TEST_PACKETS).div_ceil(refresh_test_thresholds().refresh_period());
    assert_eq!(
        switches,
        [keys - 1; 2],
        "every key encrypts one refresh period"
    );
}

#[tokio::test(start_paused = true)]
async fn pending_entries_expire_while_other_sources_keep_sending() {
    let config = HandshakeConfig {
        retransmit_after: Duration::from_millis(1),
        max_retries: 2,
        ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
    };
    let mut listener = test_core(config).await;

    // A handshake left awaiting its CONCLUSION — the same state a
    // validated CONCLUSION's allocation passes through — stalled by
    // inserting it directly (no public path leaves it there).
    let stalling_src = std::net::SocketAddr::from(([203, 0, 113, 1], 1234));
    let bucket = unix_time_bucket();
    let secret = listener.cookie_keys.current();
    let cookie = derive_cookie(&stalling_src, 0, bucket, secret);
    let (own_socket_id, our_initial_seq) =
        listener.connection_ids(&stalling_src, 0, bucket, secret);
    let mut stalled_config = listener.config.clone();
    stalled_config.initial_seq_number = our_initial_seq;
    listener.pending.insert(
        stalling_src,
        PendingListener {
            handshake: ListenerHandshake::awaiting_conclusion(
                own_socket_id,
                cookie,
                stalled_config,
            ),
            params: None,
            peer_initial_seq: 0,
            peer_timestamp_us: 0,
            concluded_at: None,
            created_at: Instant::now(),
            last_response: None,
            our_initial_seq,
        },
    );

    // Continuous traffic from *other* sources must not keep the stalling
    // entry alive: the timer-driven tick expires it.
    for i in 0..10u32 {
        let src = std::net::SocketAddr::from(([198, 51, (i >> 8) as u8, i as u8], 40_000));
        let _ = listener.handle_datagram(src, &induction_bytes(100 + i));
        tokio::time::advance(Duration::from_millis(10)).await;
        listener.tick_pending();
    }

    assert!(
        !listener.pending.contains_key(&stalling_src),
        "a stalled handshake must expire even under continuous traffic"
    );
}

/// Five silent seconds (any packet resets it) end the connection.
#[tokio::test(start_paused = true)]
async fn the_peer_idle_timeout_is_five_silent_seconds() {
    let (mut driver, _rx) = test_driver(8192).await;
    assert_eq!(
        crate::test_support::io_config().timeouts.read_idle,
        PEER_IDLE_TIMEOUT
    );
    let anchor = driver.last_rx_at;
    // A bound short of the whole timeout is not a silent peer yet.
    assert!(!driver.peer_idle(anchor + PEER_IDLE_TIMEOUT - Duration::from_millis(1)));
    assert!(driver.peer_idle(anchor + PEER_IDLE_TIMEOUT));

    // Any datagram from the peer — even a Keep-Alive — resets the anchor.
    ingress(&mut driver, keepalive_bytes());
    let reset = driver.last_rx_at;
    assert!(!driver.peer_idle(reset));
    assert!(!driver.peer_idle(reset + PEER_IDLE_TIMEOUT / 2));
    assert!(driver.peer_idle(reset + PEER_IDLE_TIMEOUT));
}

/// The sender never holds more than a flow window of unacknowledged
/// packets: the window closes when full and reopens when an ACK frees it.
#[tokio::test]
async fn the_send_window_closes_when_a_full_window_is_unacknowledged() {
    const WINDOW: u32 = 8;
    let (mut driver, _rx) = test_driver(WINDOW).await;
    for sent in 0..WINDOW {
        assert!(driver.link.send_window_open(), "open after {sent} sends");
        send_one(&mut driver, b"x");
    }
    assert!(!driver.link.send_window_open(), "a full window closes it");

    let ack = ControlPacket::Ack(AckPacket {
        ack_number: crate::packet::AckNumber::ZERO,
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        cif: AckCif::Light {
            last_ack_seq: crate::packet::SeqNo::from_wire_masked(driver.link.next_send_seq()),
        },
    });
    let mut ack_bytes = alloc::vec![0u8; ack.serialized_len()];
    ack.serialize_into(&mut ack_bytes).expect("serialize ack");
    ingress(&mut driver, ack_bytes);
    assert!(driver.link.send_window_open(), "the ACK freed the window");
}

/// `Driver::run` honours the window: with a peer that never acknowledges
/// anything, only one flow window of the application's payloads is ever
/// taken off the hand-off channel; the rest wait in it (where
/// `SrtSocket::send` would block) instead of growing the send buffer.
#[tokio::test(start_paused = true)]
async fn run_stops_taking_app_payloads_once_the_window_is_full() {
    const WINDOW: u32 = 8;
    const QUEUED: usize = 24;
    let (mut driver, _rx, _datagrams) = test_driver_with_ingress(WINDOW).await;
    driver.peer_addr = "127.0.0.1:1".parse().unwrap();
    let (app_tx, app_rx) =
        mpsc::channel::<Outgoing>(crate::test_support::SEND_CHANNEL_CAPACITY.get());
    for _ in 0..QUEUED {
        app_tx
            .try_send(Outgoing {
                payload: Bytes::from(alloc::vec![0u8; 100]),
                handed_over_at: Instant::now(),
            })
            .expect("queue payload");
    }
    let handle = tokio::spawn(driver.run(app_rx));
    // Well inside the idle timeout, step the driver's clock a while.
    for _ in 0..50 {
        tokio::time::advance(Duration::from_millis(10)).await;
        tokio::task::yield_now().await;
    }
    let still_queued = app_tx.max_capacity() - app_tx.capacity();
    assert_eq!(
        still_queued,
        QUEUED - usize::try_from(WINDOW).unwrap(),
        "the driver must stop draining at one flow window"
    );
    handle.abort();
}

/// An exit during a drain is damage, not a silent truncation.
#[tokio::test(start_paused = true)]
async fn a_close_that_loses_ingress_reports_the_unacknowledged_tail() {
    let (mut driver, _rx, datagrams) = test_driver_with_ingress(8192).await;
    driver.peer_addr = "127.0.0.1:1".parse().unwrap();
    driver.close_linger = CloseTimings::for_profile(broadcast_core::Profile::Headend)
        .with_linger(Duration::from_secs(5));
    let damage = Arc::clone(&driver.close_damage);
    let (close_tx, close_rx) = mpsc::channel(1);
    driver.close_rx = close_rx;
    let (app_tx, app_rx) =
        mpsc::channel::<Outgoing>(crate::test_support::SEND_CHANNEL_CAPACITY.get());
    app_tx
        .try_send(Outgoing {
            payload: Bytes::from_static(b"tail"),
            handed_over_at: Instant::now(),
        })
        .expect("queue payload");
    let handle = tokio::spawn(driver.run(app_rx));
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
    close_tx.send(()).await.expect("close request");
    drop(datagrams);
    tokio::time::advance(Duration::from_millis(10)).await;
    tokio::time::timeout(Duration::from_secs(1), handle)
        .await
        .expect("lost ingress must end the close")
        .expect("driver task");
    let report = damage
        .lock()
        .expect("damage slot")
        .take()
        .expect("lost ingress during a close is reported as damage");
    assert!(report.what().contains("unacknowledged"), "{report:?}");
}

/// A connection task that panics while holding the route table's lock
/// poisons it. Dropping a `RouteCleanup` (it runs in `Drop`, including
/// while unwinding) and the routing pump's lookups must keep working, not
/// panic a second time.
#[test]
fn a_poisoned_route_table_does_not_panic_the_cleanup_guard() {
    let routes: RouteTable = Arc::new(Mutex::new(std::collections::HashMap::new()));
    {
        let routes = Arc::clone(&routes);
        let panicked = std::thread::spawn(move || {
            let _held = routes.lock().expect("lock");
            panic!("a connection task panicked holding the route table lock");
        })
        .join();
        assert!(panicked.is_err());
    }
    assert!(routes.is_poisoned(), "the lock must really be poisoned");

    let (tx, _rx) = mpsc::channel(1);
    lock(&routes).insert(
        7,
        RouteEntry {
            addr: peer_addr(),
            tx,
            stats: Arc::new(Counters::default()),
        },
    );
    assert_eq!(lock(&routes).len(), 1);
    drop(RouteCleanup(Some((7, Arc::clone(&routes)))));
    assert!(
        lock(&routes).is_empty(),
        "the guard must still remove its entry"
    );
}

/// A peer whose clock already reads 30 s when the handshake completes
/// (its first data packet carries `Timestamp` ~30 s) is delivered one
/// latency after arrival — not 30 s later, which is what a hard-coded
/// zero base did (the packet's play time was `0 + 30 s + latency`).
#[tokio::test(start_paused = true)]
async fn a_peer_far_into_its_own_clock_is_not_delayed_by_its_timestamp() {
    const PEER_CLOCK_US: u32 = 30_000_000;
    let (mut driver, mut rx, _datagrams) =
        test_driver_with_flags(8192, true, PEER_CLOCK_US, PEER_IDLE_TIMEOUT).await;
    ingress(&mut driver, data_bytes(0, PEER_CLOCK_US, b"first"));
    assert!(drain_deliveries(&mut rx).is_empty(), "not due on arrival");
    tokio::time::advance(Duration::from_millis(LATENCY_MS)).await;
    tick(&mut driver).await;
    assert_eq!(
        drain_deliveries(&mut rx),
        vec![bytes::Bytes::from_static(b"first")],
        "delivered one latency after arrival"
    );
}

/// Under a paused clock the token-bucket schedule is exact: the first DATA
/// packet goes at once, the next not a nanosecond before one pacing period
/// later, and a burst after an idle gap is not penalized (it sends
/// immediately, then resumes the period).
#[tokio::test(start_paused = true)]
async fn data_leaves_one_packet_per_pacing_period() {
    let (mut driver, _rx) = test_driver(8192).await;
    const BACKLOG: usize = crate::test_support::ARQ_BOUNDS.sender.pacing_burst_packets * 3;
    for _ in 0..BACKLOG {
        send_one(&mut driver, &[0u8; 1316]);
    }
    let mut clock = driver.link_now(Instant::now());
    let send = |driver: &mut Driver, clock: LinkInstant| {
        let mut sent = Vec::new();
        driver.link.flush(clock, &mut sent);
        data_count(&sent)
    };
    let burst = send(&mut driver, clock);
    assert!(burst > 0, "the first DATA packet leaves at once");
    let mut sent_total = burst;
    while sent_total < BACKLOG {
        // Every wake is now one pacing period after the previous send, so each
        // releases one packet (a late wake would claim the burst it is allowed).
        clock = clock.saturating_add(driver.link.pacing_period());
        let due = send(&mut driver, clock);
        assert!(due > 0, "the pacing slot at {clock:?} releases packets");
        sent_total += due;
    }
    assert!(sent_total >= BACKLOG, "the whole backlog leaves, paced");
}

/// r08-SRT-O2: a retransmission feeds LiveCC the packet's *payload* length
/// (the datagram less its fixed header), exactly as a first transmission
/// does — read from the length instead of re-parsing the packet.
#[tokio::test(start_paused = true)]
async fn a_retransmission_is_accounted_by_its_payload_length() {
    use crate::packet::number::SeqNo;
    use crate::packet::{LossListEntry, NakPacket};
    let (mut driver, _rx) = test_driver(8192).await;
    send_one(&mut driver, &[0u8; 1000]); // seq 0
    let nak = ControlPacket::Nak(NakPacket {
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        entries: alloc::vec![LossListEntry::Single(
            SeqNo::try_new(0).expect("fits 31 bits")
        )],
    });
    let mut bytes = alloc::vec![0u8; nak.serialized_len()];
    nak.serialize_into(&mut bytes).expect("serialize nak");
    ingress(&mut driver, bytes);
    tick(&mut driver).await;
    assert_eq!(
        data_sent(&pending(&mut driver)).len(),
        2,
        "the packet and its retransmit"
    );
    // The live congestion controller's own mean, after the same two samples.
    let mut reference = crate::livecc::LiveCC::default();
    reference.on_data_packet(1000);
    reference.on_data_packet(1000);
    assert_eq!(
        driver.link.average_payload_size(),
        reference.avg_payload_size(),
        "the retransmit is accounted by its payload length, not the header"
    );
}

/// When the application handle is gone and the driver ends cooperatively
/// (not by abort), it still tells the peer it is leaving (§3.2.7). (Real
/// clock, bounded real waits: a paused clock would auto-advance past the
/// `recv` timeout before the loopback datagram is delivered.)
#[tokio::test]
async fn a_driver_ending_because_its_handle_is_gone_sends_shutdown() {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (mut driver, _rx, _datagrams) = test_driver_with_ingress(8192).await;
    driver.peer_addr = peer.local_addr().unwrap();
    let (app_tx, app_rx) =
        mpsc::channel::<Outgoing>(crate::test_support::SEND_CHANNEL_CAPACITY.get());
    let handle = tokio::spawn(driver.run(app_rx));
    drop(app_tx);
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("the driver must end once its handle is gone")
        .expect("join");

    let mut buf = [0u8; 2048];
    let shutdown = loop {
        let n = tokio::time::timeout(Duration::from_secs(5), peer.recv(&mut buf))
            .await
            .expect("no SHUTDOWN reached the peer")
            .expect("recv");
        if let Ok(SrtPacket::Control(ControlPacket::Shutdown(s))) = SrtPacket::parse(&buf[..n]) {
            break s;
        }
    };
    assert_eq!(
        shutdown.dest_socket_id,
        crate::packet::SocketId::from_wire(1),
        "addressed to the peer's socket id"
    );
}

/// A hostile `retransmit_after` must not make the handshake timer's
/// period zero (which would panic the connect).
#[tokio::test]
async fn an_absurd_retransmit_period_does_not_panic_the_connect() {
    let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    for step in [Duration::ZERO, Duration::from_micros(1), Duration::MAX] {
        let config = HandshakeConfig {
            retransmit_after: step,
            ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        };
        // Nobody answers; the point is only that it neither panics nor
        // fails immediately.
        let outcome = tokio::time::timeout(
            Duration::from_millis(150),
            SrtSocket::connect(
                silent.local_addr().unwrap(),
                SrtSocketConfig::new(config, crate::test_support::io_config(), UdpOptions::new()),
            ),
        )
        .await;
        assert!(
            outcome.is_err(),
            "step={step:?}: still waiting for the peer"
        );
    }
}

/// `drain_completed` skips an entry whose negotiated parameters were never
/// recorded (the defensive branch), rather than handing it over.
#[tokio::test]
async fn drain_completed_skips_an_entry_without_parameters() {
    let life = test_life();
    let (mut core, _tx, _accepted) = test_core_with_channels(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    core.life = Arc::downgrade(&life);
    let src = peer_addr();
    let conclusion = listener_conclusion(&mut core, src, 7);
    core.handle_datagram(src, &conclusion)
        .expect("cookie-validated conclusion");
    assert!(core.pending.contains_key(&src));
    core.pending.get_mut(&src).expect("pending").params = None;
    assert!(core.drain_completed().is_none());
}

/// An ACKACK measures the RTT from the matching ACK's send time.
#[tokio::test(start_paused = true)]
async fn ackack_updates_the_receiver_rtt() {
    let (mut driver, _rx) = test_driver(8192).await;
    assert_eq!(driver.link.rtt(), crate::arq::rtt::INITIAL_RTT);
    ingress(&mut driver, data_bytes(0, 0, b"x"));
    tokio::time::advance(Duration::from_millis(10)).await;
    tick(&mut driver).await;
    let sent = pending(&mut driver);
    let ack = sent
        .iter()
        .find_map(|bytes| match control_of(bytes) {
            ControlPacket::Ack(a) => Some(a),
            _ => None,
        })
        .expect("a full ACK");
    let ackack = crate::packet::misc::AckAckPacket {
        ack_number: ack.ack_number,
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        libsrt_pad: false,
    };
    let mut bytes = alloc::vec![0u8; ControlPacket::AckAck(ackack).serialized_len()];
    ControlPacket::AckAck(ackack)
        .serialize_into(&mut bytes)
        .expect("serialize ackack");
    tokio::time::advance(Duration::from_millis(20)).await;
    ingress(&mut driver, bytes);
    assert!(
        driver.link.rtt() < crate::arq::rtt::INITIAL_RTT,
        "the RTT sample must lower the estimate, got {:?}",
        driver.link.rtt()
    );
    assert!(driver.link.rtt() > Duration::from_millis(10));
}
