use super::*;

/// Review-focus 2. UDP truncates a datagram larger than the receive buffer
/// without telling the reader; a truncated DATA packet then parses as a
/// shorter, valid packet and its payload is delivered corrupted. The
/// forwarder must read `max + 1` bytes, drop anything longer than `max`,
/// and count it.
#[tokio::test]
async fn an_oversize_datagram_is_dropped_and_counted_never_truncated() {
    let local = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let stats = Arc::new(Counters::default());
    let (mut rx, _guard) = spawn_dedicated_socket_forwarder(
        Arc::clone(&local),
        peer.local_addr().unwrap(),
        Arc::clone(&stats),
        300,
        crate::test_support::RX_CHANNEL_CAPACITY,
    );
    let local_addr = local.local_addr().unwrap();
    peer.send_to(&[1u8; 250], local_addr).await.unwrap();
    peer.send_to(&[2u8; 400], local_addr).await.unwrap(); // > 300
    peer.send_to(&[3u8; 300], local_addr).await.unwrap(); // exactly max: accepted
    let a = rx.recv().await.unwrap();
    let b = rx.recv().await.unwrap();
    assert_eq!((a.len(), a[0]), (250, 1));
    assert_eq!(
        (b.len(), b[0]),
        (300, 3),
        "the 400-byte datagram must not appear, truncated or not"
    );
    assert_eq!(stats.rx_oversize.load(Ordering::Relaxed), 1);
}

#[test]
fn io_config_refuses_a_datagram_size_out_of_range() {
    let base = crate::test_support::io_config();
    assert_eq!(base.max_datagram, 1500);
    for bad in [0, 1, MIN_MAX_DATAGRAM - 1, MAX_MAX_DATAGRAM + 1, usize::MAX] {
        assert!(
            matches!(
                base.with_max_datagram(bad).validate(),
                Err(Error::InvalidConfig {
                    field: "max_datagram",
                    ..
                })
            ),
            "{bad}"
        );
    }
    for good in [MIN_MAX_DATAGRAM, 1500, MAX_MAX_DATAGRAM] {
        assert!(base.with_max_datagram(good).validate().is_ok(), "{good}");
    }
}

#[test]
fn io_config_validate_refuses_every_zero_bound() {
    use crate::test_support as t;
    let make = |listener: ListenerLimits, arq: crate::arq::ArqBounds, drift: u32| {
        IoConfig::for_profile(broadcast_core::Profile::Server)
            .with_max_datagram(1500)
            .with_timeouts(t::SRT_TIMEOUTS)
            .with_cadence(t::DEFAULT_CADENCE)
            .with_listener(listener)
            .with_arq(arq)
            .with_drift_sample_count(drift)
            .with_channels(t::CHANNELS)
            .with_max_bw(crate::livecc::MaxBwConfig::Set(125_000_000))
            .with_close(CloseTimings::for_profile(broadcast_core::Profile::Server))
            .validate()
    };
    let listener = t::DEFAULT_LISTENER_LIMITS;
    let arq = t::ARQ_BOUNDS;
    assert!(make(listener, arq, t::TEST_DRIFT_SAMPLE_COUNT).is_ok());

    let mut table: Vec<(&str, ListenerLimits, crate::arq::ArqBounds)> = Vec::new();
    let mut l = listener;
    l.max_pending = 0;
    table.push(("listener.max_pending", l, arq));
    let mut l = listener;
    l.pending_tick = Duration::ZERO;
    table.push(("listener.pending_tick", l, arq));
    let mut l = listener;
    l.cookie_key_rotation = Duration::ZERO;
    table.push(("listener.cookie_key_rotation", l, arq));
    let mut a = arq;
    a.receiver.max_tracked_window = 0;
    table.push(("receiver.max_tracked_window", listener, a));
    let mut a = arq;
    a.receiver.max_pending_skips = 0;
    table.push(("receiver.max_pending_skips", listener, a));
    let mut a = arq;
    a.receiver.max_outstanding_acks = 0;
    table.push(("receiver.max_outstanding_acks", listener, a));
    let mut a = arq;
    a.sender.max_nak_seqs_per_packet = 0;
    table.push(("sender.max_nak_seqs_per_packet", listener, a));
    let mut a = arq;
    a.sender.pacing_burst_packets = 0;
    table.push(("sender.pacing_burst_packets", listener, a));
    match make(listener, arq, 0) {
        Err(Error::InvalidConfig { field, .. }) => assert_eq!(field, "drift_sample_count"),
        other => panic!("zero drift window: {other:?}"),
    }
    for (field, l, a) in table {
        match make(l, a, t::TEST_DRIFT_SAMPLE_COUNT) {
            Err(Error::InvalidConfig { field: got, .. }) => assert_eq!(got, field),
            other => panic!("{field}: {other:?}"),
        }
    }
    let mut a = arq;
    a.sender.min_retransmit_interval = Duration::ZERO;
    assert!(
        make(listener, a, t::TEST_DRIFT_SAMPLE_COUNT).is_ok(),
        "zero means no floor"
    );
}

#[tokio::test]
async fn a_reader_that_stops_reading_still_gets_the_damage_and_the_refusal() {
    let (mut driver, mut rx) = slow_reader_driver(2).await;
    let refusal = DamageError::new(Damage::new(
        DamageKind::MediaUnitDropped,
        Severity::Degraded,
        "refused",
    ));
    let mut items: Vec<_> = (0..10u8).map(payload_item).collect();
    items.insert(5, damage_item("first damage"));
    items.insert(6, damage_item("second damage"));
    items.push(crate::link::DeliveredItem::Refused(refusal));
    driver.deliver(crate::link::Delivered::from_items(items));
    assert!(driver.stopped);
    let control_stats = Arc::clone(&driver.stats);
    drop(driver);

    let (events, end) = all_events(&mut rx, &control_stats.control).await;
    let payloads = events
        .iter()
        .filter(|e| matches!(e, SrtEvent::Payload(_)))
        .count();
    let damages: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            SrtEvent::Damage(d) => Some(d.what()),
            _ => None,
        })
        .collect();
    assert_eq!(payloads, 2, "only the two slots' payloads were deliverable");
    assert!(damages.contains(&"first damage"), "{damages:?}");
    assert!(
        damages.contains(&"SRT payloads dropped, delivery channel full"),
        "{damages:?}"
    );
    assert_eq!(
        control_stats.damage_coalesced.load(Ordering::Relaxed),
        1,
        "the second damage report is counted, not silent"
    );
    assert!(
        matches!(end, Err(Error::Damage(_))),
        "the refusal ends the stream as an error, never as a clean end: {end:?}"
    );
}

#[tokio::test]
async fn dropped_payloads_are_reported_once_space_frees() {
    let (mut driver, mut rx) = slow_reader_driver(1).await;
    driver.deliver(crate::link::Delivered::from_items(
        (0..4u8).map(payload_item).collect(),
    ));
    assert_eq!(driver.stats.deliver_dropped.load(Ordering::Relaxed), 3);
    let first = next_event(&mut rx, &driver.stats.control).await;
    assert!(matches!(first, Ok(Some(SrtEvent::Payload(_)))));
    let report = next_event(&mut rx, &driver.stats.control).await;
    match report {
        Ok(Some(SrtEvent::Damage(d))) => {
            assert_eq!(d.kind(), DamageKind::MediaUnitDropped);
            assert_eq!(
                d.location().ordinal(),
                Some(1),
                "the first payload not delivered"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn an_idle_driver_deadline_is_the_ack_period_not_a_two_ms_tick() {
    let (driver, _rx) = test_driver(8192).await;
    let d = driver
        .poll_timeout()
        .expect("a connected driver always has a deadline");
    assert_eq!(d - driver.epoch, crate::arq::FULL_ACK_PERIOD);
}

/// The old fixed 2 ms ticker ran `tick_engines` ~50 times per 100 ms of idle time; the
/// deadline-driven loop wakes for the 10 ms ACK cadence only.
#[tokio::test(start_paused = true)]
async fn the_run_loop_wakes_at_deadlines_not_on_a_fixed_two_ms_tick() {
    let (mut driver, _rx, _tx) = test_driver_with_ingress(8192).await;
    // The loop really sends its ACKs: a loopback address accepts them, where
    // the default non-routable test peer errors on some hosts and ends the loop.
    driver.peer_addr = "127.0.0.1:1".parse().unwrap();
    let ticks = Arc::new(AtomicU64::new(0));
    driver.tick_counter = Some(Arc::clone(&ticks));
    let (_app_tx, app_rx) = mpsc::channel(8);
    let handle = tokio::spawn(driver.run(app_rx));
    // `advance` jumps the clock in ONE step, so walk it 1 ms at a time to let every timer fire in order.
    for _ in 0..100 {
        tokio::time::advance(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
    }
    let n = ticks.load(Ordering::Relaxed);
    assert!(
        (8..=14).contains(&n),
        "expected ~10 wake-ups in 100 ms (10 ms ACK cadence), got {n}"
    );
    handle.abort();
}

/// A payload handed over while the loop sits in its wait is stamped with the time it
/// arrived, not the time the wait began (the field stores the packet send time,
/// `private/specs-verified/ietf/specs/ietf_draft_sharabayko_srt_01.txt` §3): a stale
/// stamp makes the receiver's TSBPD release the packet early, or drop it as too late.
#[tokio::test(start_paused = true)]
async fn a_payload_is_stamped_with_the_time_it_was_handed_over() {
    const HANDED_OVER_AFTER: Duration = Duration::from_millis(7);
    let (mut driver, _rx, _tx) = test_driver_with_ingress(8192).await;
    let peer = UdpSocket::bind("127.0.0.1:0").await.expect("peer bind");
    driver.peer_addr = peer.local_addr().expect("peer addr");
    let (app_tx, app_rx) = mpsc::channel(8);
    let handle = tokio::spawn(driver.run(app_rx));
    for _ in 0..HANDED_OVER_AFTER.as_millis() {
        tokio::time::advance(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
    }
    app_tx
        .send(Outgoing {
            payload: Bytes::from_static(b"payload"),
            handed_over_at: Instant::now(),
        })
        .await
        .expect("hand over");
    let mut buf = [0u8; 2048];
    let stamp = loop {
        peer.readable().await.expect("readable");
        let Ok((n, _)) = peer.try_recv_from(&mut buf) else {
            continue;
        };
        if let Ok(SrtPacket::Data(data)) = SrtPacket::parse(&buf[..n]) {
            break Duration::from_micros(u64::from(data.timestamp.value()));
        }
    };
    handle.abort();
    assert!(
        stamp >= HANDED_OVER_AFTER,
        "the payload handed over {HANDED_OVER_AFTER:?} into the connection is stamped {stamp:?}"
    );
}

/// Payloads queued while the driver cannot take them keep the spacing they were handed over
/// with: a queue wait is not part of the timestamp, so the receiver's latency stays constant.
#[tokio::test(start_paused = true)]
async fn queued_payloads_keep_their_hand_over_spacing() {
    const SPACING: Duration = Duration::from_millis(10);
    const QUEUE_WAIT: Duration = Duration::from_millis(500);
    const PAYLOADS: u32 = 3;
    let (mut driver, _rx, _tx) = test_driver_with_ingress(8192).await;
    let peer = UdpSocket::bind("127.0.0.1:0").await.expect("peer bind");
    driver.peer_addr = peer.local_addr().expect("peer addr");
    let (app_tx, app_rx) = mpsc::channel(8);
    let first = Instant::now();
    for index in 0..PAYLOADS {
        app_tx
            .try_send(Outgoing {
                payload: Bytes::from_static(b"payload"),
                handed_over_at: first + SPACING * index,
            })
            .expect("queue");
    }
    tokio::time::advance(QUEUE_WAIT).await;
    let handle = tokio::spawn(driver.run(app_rx));
    let mut stamps = Vec::new();
    let mut buf = [0u8; 2048];
    while stamps.len() < PAYLOADS as usize {
        peer.readable().await.expect("readable");
        let Ok((n, _)) = peer.try_recv_from(&mut buf) else {
            continue;
        };
        if let Ok(SrtPacket::Data(data)) = SrtPacket::parse(&buf[..n]) {
            stamps.push(Duration::from_micros(u64::from(data.timestamp.value())));
        }
    }
    handle.abort();
    assert_eq!(
        stamps,
        (0..PAYLOADS)
            .map(|index| SPACING * index)
            .collect::<Vec<_>>(),
        "stamps follow the hand-over instants, not the {QUEUE_WAIT:?} the queue held them"
    );
}

/// A name that resolves to an address the local socket cannot reach first is not the one used.
#[tokio::test]
async fn a_resolved_address_of_another_family_is_skipped() {
    let mut listener = SrtListener::bind(
        "127.0.0.1:0",
        SrtSocketConfig::new(
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::test_support::io_config(),
            UdpOptions::new(),
        ),
    )
    .await
    .expect("bind");
    let listener_addr = listener.local_addr().expect("local addr");
    let unreachable: std::net::SocketAddr = "[::1]:9".parse().expect("address");
    let candidates = [unreachable, listener_addr];
    let accept = tokio::spawn(async move { listener.accept().await.map(|s| (listener, s)) });
    let _caller = SrtSocket::connect_from(
        "0.0.0.0:0".parse().expect("address"),
        &candidates[..],
        SrtSocketConfig::new(
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::test_support::io_config(),
            UdpOptions::new(),
        ),
    )
    .await
    .expect("connect to the IPv4 address");
    accept.await.expect("join").expect("accept");
}

#[tokio::test(start_paused = true)]
async fn recent_accepts_stop_at_the_callers_small_cap() {
    const CAP: usize = 3;
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    core.io.listener.max_pending = CAP;
    for i in 0..32u32 {
        let addr = format!("127.0.0.1:{}", 10_000 + i).parse().unwrap();
        core.remember_accept(
            addr,
            RecentAccept {
                peer_socket_id: 1,
                response: alloc::vec![0u8; 4],
                accepted_at: Instant::now(),
            },
        );
    }
    assert_eq!(core.recent_accepts.len(), CAP);
}

/// #2860: remembered CONCLUSION responses stay at the listener's `max_pending`
/// under a flood of accepted addresses.
#[tokio::test(start_paused = true)]
async fn recent_accepts_stop_at_the_cap_under_a_flood() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    for i in 0..u32::try_from(crate::test_support::DEFAULT_MAX_PENDING).unwrap() + 64 {
        let addr = format!("127.0.0.1:{}", 10_000 + i).parse().unwrap();
        core.remember_accept(
            addr,
            RecentAccept {
                peer_socket_id: 1,
                response: alloc::vec![0u8; 4],
                accepted_at: Instant::now(),
            },
        );
    }
    assert_eq!(
        core.recent_accepts.len(),
        crate::test_support::DEFAULT_MAX_PENDING
    );
}

#[tokio::test(start_paused = true)]
async fn bounded_turns_a_stuck_future_into_a_timed_out_io_error() {
    let r: Result<()> = bounded(
        Duration::from_secs(3),
        "send",
        std::future::pending::<Result<()>>(),
    )
    .await;
    assert!(
        matches!(
            r,
            Err(Error::Io {
                kind: std::io::ErrorKind::TimedOut,
                context: "send"
            })
        ),
        "{r:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_configured_read_idle_replaces_the_five_second_constant() {
    let (mut driver, _rx, _datagrams) =
        test_driver_with_flags(8192, true, 0, Duration::from_secs(2)).await;
    assert!(!driver.peer_idle(Instant::now()));
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(
        driver.peer_idle(Instant::now()),
        "idle after the configured 2 s, not 5 s"
    );
    assert!(
        driver
            .link
            .poll(driver.link_now(Instant::now()))
            .items()
            .iter()
            .any(|item| matches!(
                item,
                crate::link::DeliveredItem::Ended(crate::link::LinkEnd::PeerIdle)
            )),
        "the link itself ends at the same bound"
    );
}

/// Real time, real socket: a paused clock would auto-advance past the
/// timers while the first `send_to` waits on the reactor.
#[tokio::test]
async fn the_handshake_budget_comes_from_the_config() {
    // black hole: bound UDP socket that never answers
    let hole = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let budget = Duration::from_millis(400);
    let io = crate::test_support::io_config()
        .with_timeouts(crate::test_support::SRT_TIMEOUTS.with_handshake(budget));
    let t0 = Instant::now();
    let err = SrtSocket::connect(
        hole.local_addr().unwrap(),
        SrtSocketConfig::new(
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::test_support::io_config(),
            UdpOptions::new(),
        )
        .with_io(io),
    )
    .await
    .expect_err("nobody answers");
    // The default retransmit budget (12 x 250 ms) would end an unanswered connect at ~3 s with
    // stage "caller retransmit budget"; only the configured deadline yields "caller connect".
    assert!(
        matches!(
            err,
            Error::HandshakeTimedOut {
                stage: "caller connect"
            }
        ),
        "{err:?}"
    );
    let took = Instant::now() - t0;
    assert!(
        took >= budget && took < Duration::from_secs(2),
        "the configured {budget:?} deadline, got {took:?}"
    );
    drop(hole);
}

/// TSBPD release: a packet due at 120 ms, the Full ACK just ticked at
/// 118 ms (next ACK 128 ms), so the release is the earliest deadline.
#[tokio::test(start_paused = true)]
async fn the_deadline_is_the_tsbpd_release_when_it_is_the_earliest_term() {
    let mut driver = quiet_driver().await;
    let start = Instant::now();
    ingress(&mut driver, data_bytes(0, 0, b"p"));
    tokio::time::advance(Duration::from_millis(118)).await;
    tick(&mut driver).await;
    assert_eq!(
        driver.poll_timeout().unwrap(),
        start + Duration::from_millis(LATENCY_MS),
        "the TSBPD release must be the next wake-up"
    );
}

/// With no ACK deadline left (its timestamp cannot represent another
/// period), the TSBPD release alone sets the wake-up.
#[tokio::test(start_paused = true)]
async fn the_tsbpd_release_alone_sets_the_deadline_without_an_ack_term() {
    let mut driver = quiet_driver().await;
    let clock = driver.link_now(Instant::now());
    ingress(&mut driver, data_bytes(0, 0, b"p"));
    let release = instant_after(clock, Duration::from_millis(LATENCY_MS));
    assert!(
        driver.link.next_deadline(clock) <= Some(release),
        "the TSBPD release must be among the next wake-ups"
    );
    assert!(
        driver.link.next_ack() < Some(release),
        "the ACK cadence is the earlier term here: {:?} vs {release:?}",
        driver.link.next_ack()
    );
}

/// With no earlier deadline, the Keep-Alive alone sets the wake-up.
#[tokio::test(start_paused = true)]
async fn the_keepalive_alone_sets_the_deadline_without_an_ack_term() {
    let mut driver = quiet_driver().await;
    assert!(pending(&mut driver).is_empty(), "nothing is queued");
    tokio::time::advance(Duration::from_millis(20)).await;
    let clock = driver.link_now(Instant::now());
    let keepalive = driver
        .link
        .epoch()
        .checked_add(crate::test_support::DEFAULT_CADENCE.keepalive);
    assert!(
        driver.link.next_deadline(clock) <= keepalive,
        "the keep-alive must be among the next wake-ups"
    );
}

/// Pacing: a queued DATA packet whose slot is 3 ms away beats the 10 ms ACK.
#[tokio::test(start_paused = true)]
async fn the_deadline_is_the_pacing_slot_when_it_is_the_earliest_term() {
    let mut driver = quiet_driver().await;
    // A pacing period far beyond the 10 ms ACK cadence and the 1 s keep-alive.
    driver.link.set_max_bw(MaxBwConfig::Set(1));
    let clock = driver.link_now(Instant::now());
    send_one(&mut driver, &[0u8; 100]);
    send_one(&mut driver, &[0u8; 100]);
    let mut sent = Vec::new();
    driver.link.flush(clock, &mut sent);
    assert!(
        !data_sent(&sent).is_empty(),
        "the first packet goes at once"
    );
    let slot = instant_after(clock, driver.link.pacing_period());
    assert!(
        driver.link.next_deadline(clock) <= Some(slot),
        "the pacing slot must be among the next wake-ups"
    );
}

/// Peer idle: a 4 ms read-idle limit beats the 10 ms ACK and the 1 s keep-alive.
#[tokio::test(start_paused = true)]
async fn the_deadline_is_the_peer_idle_expiry_when_it_is_the_earliest_term() {
    let (driver, _rx, _datagrams) =
        test_driver_with_flags(8192, true, 0, Duration::from_millis(4)).await;
    let clock = driver.link_now(Instant::now());
    assert!(
        driver
            .link
            .next_deadline(clock)
            .is_some_and(|at| at <= instant_after(driver.link.epoch(), Duration::from_millis(4))),
        "the peer-idle expiry must be among the next wake-ups"
    );
}

/// Keep-Alive: nothing sent for 995 ms and nothing queued, so the keep-alive
/// at +5 ms beats the 10 ms ACK.
#[tokio::test(start_paused = true)]
async fn the_deadline_is_the_keepalive_when_it_is_the_earliest_term() {
    let mut driver = quiet_driver().await;
    tokio::time::advance(Duration::from_millis(995)).await;
    assert!(pending(&mut driver).is_empty());
    let clock = driver.link_now(Instant::now());
    let keepalive = driver
        .link
        .epoch()
        .checked_add(crate::test_support::DEFAULT_CADENCE.keepalive);
    assert!(
        driver.link.next_deadline(clock) <= keepalive,
        "the keep-alive must be among the next wake-ups"
    );
    // ... and it is NOT a term while something is queued: the queued packet's
    // own pacing slot is due immediately, so the ACK cadence is the next term.
    send_one(&mut driver, b"queued");
    let clock = driver.link_now(Instant::now());
    assert!(
        driver.link.next_deadline(clock).is_some_and(
            |at| at <= instant_after(clock, crate::test_support::DEFAULT_CADENCE.keepalive)
        ),
        "a queued packet must not push the wake-up past the ACK cadence"
    );
}

/// A backlog with NO inbound events and no application traffic (retransmit
/// burst after a NAK, idle app) drains at wake-up granularity: the old
/// one-packet-per-wake ceiling was ~10.5 Mbit/s.
#[tokio::test(start_paused = true)]
async fn an_idle_backlog_drains_faster_than_one_packet_per_wake() {
    let mut driver = quiet_driver().await;
    for _ in 0..3000 {
        send_one(&mut driver, &[0u8; 1316]);
    }
    let sent = drain_for(&mut driver, Duration::from_millis(100)).await;
    let mbit_s = sent as f64 * 1316.0 * 8.0 / 0.1 / 1e6;
    assert!(
        mbit_s >= 20.0,
        "drained {sent} packets in 100 ms = {mbit_s:.1} Mbit/s"
    );
}

/// Pacing still holds with catch-up: at 2.5 MB/s (20 Mbit/s) 100 ms is ~190
/// packets plus at most one burst, never an instantaneous dump.
#[tokio::test(start_paused = true)]
async fn catch_up_never_exceeds_the_paced_rate_by_more_than_one_burst() {
    let mut driver = quiet_driver().await;
    driver.link.set_max_bw(MaxBwConfig::Set(2_500_000));
    for _ in 0..3000 {
        send_one(&mut driver, &[0u8; 1316]);
    }
    let sent = drain_for(&mut driver, Duration::from_millis(100)).await;
    let allowed = (2_500_000.0_f64 * 0.1 / 1316.0).ceil() as usize
        + crate::test_support::ARQ_BOUNDS.sender.pacing_burst_packets
        + 1;
    assert!(
        sent <= allowed,
        "sent {sent} packets, paced allowance {allowed}"
    );
    assert!(sent >= 100, "pacing starved the drain: {sent}");
}

#[tokio::test]
async fn the_listener_deadline_exists_only_while_a_handshake_is_pending() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    assert_eq!(core.poll_timeout(), None, "an idle listener has no timer");
    core.handle_datagram(peer_addr(), &induction_bytes(7))
        .expect("induction");
    assert_eq!(
        core.poll_timeout(),
        None,
        "an INDUCTION allocates no pending handshake (#2820)"
    );
    let src = peer_addr();
    let conclusion = listener_conclusion(&mut core, src, 7);
    core.handle_datagram(src, &conclusion)
        .expect("cookie-validated conclusion");
    assert!(core.pending.contains_key(&src));
    assert_eq!(
        core.poll_timeout(),
        Some(core.last_pending_tick + crate::test_support::DEFAULT_PENDING_TICK_INTERVAL)
    );
    core.accepting = false;
    assert_eq!(
        core.poll_timeout(),
        None,
        "a handle-less core serves nobody"
    );
}

/// A lost INDUCTION response is recovered by the Caller re-sending its
/// INDUCTION, which the stateless listener answers identically — not by a
/// listener-side retransmit tick (#2820). No pending state is created.
#[tokio::test]
async fn a_repeated_induction_is_answered_again_without_state() {
    let config = HandshakeConfig {
        retransmit_after: Duration::from_millis(1),
        max_retries: 5,
        ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
    };
    let mut core = test_core(config).await;
    let src = peer_addr();
    let induction = induction_bytes(7);

    core.handle_datagram(src, &induction).expect("induction");
    let first = core
        .outbound_queue
        .get(&src)
        .and_then(|queue| queue.back())
        .cloned()
        .expect("an INDUCTION response");
    core.handle_datagram(src, &induction).expect("repeat");
    let second = core
        .outbound_queue
        .get(&src)
        .and_then(|queue| queue.back())
        .cloned()
        .expect("the repeat is answered too");
    assert_eq!(first, second, "the stateless answer is identical");
    assert!(core.pending.is_empty(), "neither answer allocated state");
}

/// #2820: a CONCLUSION is validated against the key that issued its
/// cookie even after that key has rotated, and against the previous
/// one-minute bucket.
#[tokio::test(start_paused = true)]
async fn a_conclusion_cookie_survives_a_key_rotation_and_a_bucket_boundary() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let src = peer_addr();
    let bucket = unix_time_bucket();
    let old_secret = core.cookie_keys.current();
    let old_key_cookie = derive_cookie(&src, 5, bucket, old_secret);

    core.cookie_keys.drawn_at = Instant::now() - crate::test_support::DEFAULT_COOKIE_KEY_ROTATION;
    assert!(core.cookie_keys.rotate_if_due(Instant::now()));
    assert_ne!(core.cookie_keys.current(), old_secret);

    assert!(
        core.validated_conclusion_ids(src, 5, old_key_cookie)
            .is_some(),
        "the previous key must still validate a cookie it issued"
    );

    let previous_bucket_cookie =
        derive_cookie(&src, 5, bucket.wrapping_sub(1), core.cookie_keys.current());
    assert!(
        core.validated_conclusion_ids(src, 5, previous_bucket_cookie)
            .is_some(),
        "a cookie issued a minute ago is still within its window"
    );

    let truncated = conclusion_bytes(5, 0);
    core.handle_datagram(src, &truncated)
        .expect("an unvalidated conclusion is ignored");
    assert!(core.pending.is_empty());
}

/// Send errors are counted, never queued: a flood of them must not touch
/// the accept queue that finished connections depend on.
#[tokio::test]
async fn a_flood_of_send_errors_does_not_displace_completed_connections() {
    let (core, _tx, mut accepted) = test_core_with_channels(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    for _ in 0..(crate::test_support::ACCEPT_CAPACITY.get() * 20) {
        core.count_send_error(Err(Error::Io {
            kind: std::io::ErrorKind::HostUnreachable,
            context: "send_to",
        }));
    }
    assert_eq!(
        core.send_errors.load(Ordering::Relaxed),
        (crate::test_support::ACCEPT_CAPACITY.get() * 20) as u64
    );
    assert_eq!(
        core.accepted_tx.capacity(),
        crate::test_support::ACCEPT_CAPACITY.get(),
        "every accept-queue slot is still free for a real connection"
    );
    assert!(accepted.try_recv().is_err());
}

#[tokio::test]
async fn encrypted_data_packet_is_never_staged_or_delivered() {
    let (mut driver, mut rx) = test_driver(8192).await;
    let ts = 0u32;
    // The unencrypted packet at seq 0 is staged normally.
    ingress(&mut driver, data_bytes(0, ts, b"plain"));
    // An encrypted packet (KK != 0) can never reach `staged` or the app:
    // this link holds no key, so it is undecryptable, counted once.
    ingress(&mut driver, encrypted_data_bytes(1, ts, b"ciphertext"));

    assert!(
        driver.link.reported_causes()[2],
        "a KK != 0 data packet must be counted as undecryptable"
    );
    assert_eq!(
        crate::link::Link::counted_cause_what(2),
        Some("SRT encrypted data packet (no usable key)")
    );
    let delivered = drain_deliveries(&mut rx);
    assert!(
        delivered.iter().all(|p| &p[..] != b"ciphertext"),
        "ciphertext must never be delivered to the application"
    );
}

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

/// Pre-fix, a single FIFO `outbound` queue (each item tagged `is_data`)
/// meant `flush_outbound` stopped at the first not-yet-due DATA packet
/// and never looked past it — so an AckAck enqueued *behind* one (the
/// ordinary case: `send_one` queues DATA, then the peer's own Ack —
/// handled by `ingress` — queues the reply) sat there just as
/// pacing-throttled as the DATA in front of it, even though §5.1.2 paces
/// DATA only.
#[tokio::test]
async fn ackack_is_not_queued_behind_a_not_yet_due_paced_data_packet() {
    let (mut driver, _rx) = test_driver(8192).await;
    // `flush` does a real `send_to` below — a loopback address accepts it
    // without needing an actual listener there, unlike `test_driver`'s
    // default non-routable `PEER` test address.
    driver.peer_addr = "127.0.0.1:1".parse().unwrap();
    // A near-zero bandwidth cap pushes each DATA packet's pacing slot far
    // into the future. The very first send establishes that pacing
    // schedule (there is no deadline yet before anything has been sent);
    // the second one is the packet this test actually checks stays
    // queued behind its own not-yet-arrived slot.
    driver.link.set_max_bw(MaxBwConfig::Set(1));
    send_one(&mut driver, &[0u8; 200]);
    flush(&mut driver).await;
    send_one(&mut driver, &[0u8; 200]);
    let queued = pending(&mut driver);
    assert_eq!(queued.len(), 1, "second DATA must be queued");
    assert!(
        data_sent(&queued).len().eq(&0) || seq_of(&queued[0]) == 1,
        "the queued packet is the second DATA packet"
    );

    let ack = ControlPacket::Ack(AckPacket {
        ack_number: crate::packet::AckNumber::from_wire(1),
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        cif: AckCif::Full {
            last_ack_seq: crate::packet::SeqNo::from_wire_masked(0),
            rtt_us: 0,
            rtt_var_us: 0,
            avail_buf_size: 8192,
            pkt_recv_rate: 0,
            est_link_capacity: 0,
            recv_rate_bps: 0,
        },
    });
    let mut ack_bytes = alloc::vec![0u8; ack.serialized_len()];
    ack.serialize_into(&mut ack_bytes).expect("serialize ack");
    ingress(&mut driver, ack_bytes);

    let now = driver.link_now(Instant::now());
    let mut sent = Vec::new();
    driver.link.flush(now, &mut sent);
    assert!(
        sent.iter()
            .any(|d| matches!(control_of(d), ControlPacket::AckAck(_))),
        "the AckAck must leave even though the DATA packet's pacing slot \
         has not arrived yet"
    );
    assert!(
        sent.iter()
            .all(|d| !matches!(SrtPacket::parse(d), Ok(SrtPacket::Data(_)))),
        "the still-not-due DATA packet must remain queued, untouched"
    );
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

/// A gap TSBPD skips is one damage report for the whole run, delivered
/// before the payloads that continue past it, and the run's first
/// sequence number is the ordinal.
#[tokio::test(start_paused = true)]
async fn a_skipped_gap_is_one_damage_report() {
    let (mut driver, mut rx) = test_driver(8192).await;
    // 0 arrives, 1..=3 never do, 4 arrives: a run of three is skipped.
    for seq in [0u32, 4] {
        ingress(
            &mut driver,
            data_bytes(seq, 0, &[u8::try_from(seq).unwrap()]),
        );
    }
    tokio::time::advance(Duration::from_millis(130)).await;
    tick(&mut driver).await;

    let (payloads, reports) = drain_all(&mut rx);
    assert_eq!(reports.len(), 1, "one report per contiguous run");
    assert_eq!(
        reports[0].kind(),
        broadcast_core::damage::DamageKind::MediaUnitDropped
    );
    assert_eq!(
        reports[0].severity(),
        broadcast_core::damage::Severity::Degraded
    );
    assert_eq!(reports[0].location().ordinal(), Some(1));
    assert!(
        reports[0].what().contains("unrecoverable gap"),
        "the report names the reason: {}",
        reports[0].what()
    );
    assert_eq!(payloads.len(), 2, "playback continued past the skipped run");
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

/// A delivered payload is exactly the received datagram's body (its fixed
/// header dropped), never the header or a re-parsed frame.
#[tokio::test(start_paused = true)]
async fn delivery_hands_over_the_received_datagrams_body() {
    let (mut driver, mut rx) = test_driver(8192).await;
    let datagram = data_bytes(0, 0, b"the payload body");
    let body = match SrtPacket::parse(&datagram).expect("parse") {
        SrtPacket::Data(d) => d.data.to_vec(),
        other => panic!("expected DATA, got {other:?}"),
    };
    ingress(&mut driver, datagram);
    tokio::time::advance(Duration::from_millis(130)).await;
    tick(&mut driver).await;
    let delivered = drain_deliveries(&mut rx);
    assert_eq!(delivered.len(), 1);
    assert_eq!(&delivered[0][..], body.as_slice());
}

/// A delivered packet's payload is a view into the received datagram's own
/// allocation (header sliced off the front) — one copy from the socket
/// buffer, not a second `to_vec` per packet (r08-SRT-O4). Pointer identity
/// is the deterministic evidence: a copy would live at a different address.
#[tokio::test(start_paused = true)]
async fn delivery_reuses_the_received_datagrams_allocation() {
    let (mut driver, mut rx) = test_driver(8192).await;
    let datagram = bytes::Bytes::from(data_bytes(0, 0, b"zero-copy payload"));
    let allocation = datagram.as_ptr() as usize;
    driver.ingress(datagram);
    tokio::time::advance(Duration::from_millis(130)).await;
    tick(&mut driver).await;
    let mut delivered = drain_deliveries(&mut rx);
    assert_eq!(delivered.len(), 1);
    let payload = delivered.remove(0);
    assert_eq!(&payload[..], b"zero-copy payload");
    assert_eq!(
        payload.as_ptr() as usize,
        allocation + SRT_HEADER_LEN,
        "the payload must be a view into the received datagram, not a copy"
    );
}

#[tokio::test(start_paused = true)]
async fn dropreq_unblocks_delivery_immediately() {
    let (mut driver, mut rx) = test_driver(8192).await;
    let ts0 = 0u32;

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

    // The peer announces it will never send seq 1.
    ingress(&mut driver, dropreq_bytes(1, 1));

    tokio::time::advance(Duration::from_millis(140)).await;
    tick(&mut driver).await;

    let delivered = drain_deliveries(&mut rx);
    let seqs: Vec<u8> = delivered.iter().map(|p| p[0]).collect();
    assert_eq!(seqs, vec![0, 2, 3], "DROPREQ must unblock the gap");
}

#[tokio::test(start_paused = true)]
async fn dropreq_ahead_of_the_ack_point_does_not_stall_the_flow_window() {
    const WINDOW: u32 = 64;
    let (mut driver, mut rx) = test_driver(WINDOW).await;
    for seq in [0u32, 5] {
        ingress(
            &mut driver,
            data_bytes(seq, 0, &[u8::try_from(seq).unwrap()]),
        );
    }
    ingress(&mut driver, dropreq_bytes(3, 4));
    for seq in [1u32, 2] {
        ingress(
            &mut driver,
            data_bytes(seq, 0, &[u8::try_from(seq).unwrap()]),
        );
    }
    tokio::time::advance(Duration::from_millis(130)).await;
    tick(&mut driver).await;
    let first: Vec<u8> = drain_deliveries(&mut rx).iter().map(|p| p[0]).collect();
    assert_eq!(first, vec![0, 1, 2, 5]);

    let far = 3 + WINDOW + 1;
    for seq in 6..=far {
        ingress(
            &mut driver,
            data_bytes(seq, 130_000, &[u8::try_from(seq).unwrap()]),
        );
    }
    tokio::time::advance(Duration::from_millis(130)).await;
    tick(&mut driver).await;
    let second: Vec<u8> = drain_deliveries(&mut rx).iter().map(|p| p[0]).collect();
    let expected: Vec<u8> = (6..=far).map(|s| u8::try_from(s).unwrap()).collect();
    assert_eq!(
        second, expected,
        "the ARQ receiver stalled at its ack point and never released the later run"
    );
}

#[tokio::test(start_paused = true)]
async fn a_dropreq_wider_than_the_flow_window_is_ignored_by_the_driver() {
    const WINDOW: u32 = 64;
    let (mut driver, mut rx) = test_driver(WINDOW).await;
    ingress(&mut driver, data_bytes(0, 0, &[0]));
    ingress(&mut driver, dropreq_bytes(1, 0x3FFF_FFFF));
    ingress(&mut driver, data_bytes(1, 0, &[1]));
    tokio::time::advance(Duration::from_millis(130)).await;
    tick(&mut driver).await;
    let delivered: Vec<u8> = drain_deliveries(&mut rx).iter().map(|p| p[0]).collect();
    assert_eq!(delivered, vec![0, 1]);
    let sent = pending(&mut driver);
    let acks: Vec<u32> = sent
        .iter()
        .filter_map(|d| match control_of(d) {
            ControlPacket::Ack(a) => Some(a.ack_number.value()),
            _ => None,
        })
        .collect();
    assert!(
        acks.iter().all(|&n| n <= 2),
        "a DROPREQ wider than the flow window must be ignored: {acks:?}"
    );
}

#[tokio::test]
async fn km_refresh_with_both_keys_installs_both_parities() {
    let (mut driver, _rx) = test_driver(8192).await;
    driver.link.set_passphrase(b"audit-d-passphrase".to_vec());
    let salt = [0x5Au8; crate::crypto::SALT_LEN];
    let (even, odd) = ([0x11u8; 16], [0x22u8; 16]);
    let kek = crate::crypto::derive_kek(b"audit-d-passphrase", &salt, 16).unwrap();
    let mut both = even.to_vec();
    both.extend_from_slice(&odd);
    let (icv, wrapped) = crate::crypto::wrap_sek(&kek, &both).unwrap();
    let km = crate::packet::KeyMaterial {
        kk: crate::packet::KmKeyFlag::Both,
        keki: 0,
        cipher: crate::packet::Cipher::AesCtr,
        auth: crate::packet::KmAuth::None,
        se: crate::packet::StreamEncapsulation::MpegTsSrt,
        salt: &salt,
        icv,
        x_sek: &wrapped[..16],
        o_sek: Some(&wrapped[16..]),
    };
    let mut km_buf = vec![0u8; km.serialized_len()];
    km.serialize_into(&mut km_buf).unwrap();
    let ud = ControlPacket::UserDefined(crate::packet::UserDefinedPacket {
        control_type: crate::packet::ControlType::UserDefined.to_bits(),
        subtype: crate::packet::handshake::EXT_TYPE_KMREQ,
        type_specific_info: 0,
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        cif: &km_buf,
    });
    let mut out = vec![0u8; ud.serialized_len()];
    ud.serialize_into(&mut out).unwrap();
    ingress(&mut driver, out);
    let installed = driver.link.rx_keys_installed();
    assert!(
        installed,
        "KK=Both carries both SEKs: even installed = {installed}, odd installed = {installed}"
    );
}

#[tokio::test(start_paused = true)]
async fn repeat_kmreq_is_rate_limited_and_reuses_the_kek() {
    let (mut driver, _rx) = test_driver(8192).await;
    driver
        .link
        .set_passphrase(b"rate-limit-passphrase".to_vec());
    let salt = [0x6Bu8; crate::crypto::SALT_LEN];
    let sek = [0x5Au8; 16];
    let kek = crate::crypto::derive_kek(b"rate-limit-passphrase", &salt, sek.len()).unwrap();
    let (icv, wrapped) = crate::crypto::wrap_sek(&kek, &sek).unwrap();
    let km = crate::packet::KeyMaterial {
        kk: crate::packet::KmKeyFlag::Even,
        keki: 0,
        cipher: crate::packet::Cipher::AesCtr,
        auth: crate::packet::KmAuth::None,
        se: crate::packet::StreamEncapsulation::MpegTsSrt,
        salt: &salt,
        icv,
        x_sek: &wrapped,
        o_sek: None,
    };
    let mut km_buf = vec![0u8; km.serialized_len()];
    km.serialize_into(&mut km_buf).unwrap();
    let ud = ControlPacket::UserDefined(crate::packet::UserDefinedPacket {
        control_type: crate::packet::ControlType::UserDefined.to_bits(),
        subtype: crate::packet::handshake::EXT_TYPE_KMREQ,
        type_specific_info: 0,
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        cif: &km_buf,
    });
    let mut request = vec![0u8; ud.serialized_len()];
    ud.serialize_into(&mut request).unwrap();

    ingress(&mut driver, request.clone());
    assert_eq!(kmrsp_sent(&pending(&mut driver)), 1, "first KMREQ answered");
    assert_eq!(driver.link.kek_derivations(), 1);

    ingress(&mut driver, request.clone());
    assert_eq!(
        kmrsp_sent(&pending(&mut driver)),
        0,
        "a repeat inside KMREQ_MIN_INTERVAL must be dropped"
    );
    assert_eq!(driver.link.kek_derivations(), 1, "no derivation on a drop");

    tokio::time::advance(crate::test_support::DEFAULT_CADENCE.kmreq_min_interval).await;
    ingress(&mut driver, request);
    assert_eq!(
        kmrsp_sent(&pending(&mut driver)),
        1,
        "after the interval: answered"
    );
    assert_eq!(
        driver.link.kek_derivations(),
        1,
        "the same Salt and KLen must reuse the derived KEK"
    );
}

#[tokio::test(start_paused = true)]
async fn a_lost_refresh_kmreq_is_resent_and_no_data_is_lost_across_the_switchover() {
    let (mut a, _a_rx, mut b, mut b_rx) = encrypted_pair().await;
    let mut kmreqs_to_drop = 1;
    let mut no_drop = 0;
    let mut delivered = Vec::new();
    for i in 0..REFRESH_TEST_PACKETS + DRAIN_STEPS {
        if i < REFRESH_TEST_PACKETS {
            send_one(&mut a, &[i]);
        }
        pump(&mut a, &mut b, &mut kmreqs_to_drop);
        pump(&mut b, &mut a, &mut no_drop);
        tokio::time::advance(REFRESH_TEST_STEP).await;
        tick(&mut a).await;
        tick(&mut b).await;
        delivered.extend(payloads(&mut b_rx));
    }
    assert_eq!(kmreqs_to_drop, 0, "the first KMREQ was dropped");
    assert_eq!(
        delivered,
        (0..REFRESH_TEST_PACKETS).collect::<Vec<u8>>(),
        "every packet across the refresh is delivered and decrypted"
    );
    assert_eq!(a.link.tx_parity_name(), "odd", "the switchover happened");
    assert!(!a.link.refresh_pending(), "the KMRSP confirmed the refresh");
}

#[tokio::test(start_paused = true)]
async fn the_sender_keeps_the_old_key_while_the_refresh_is_unconfirmed() {
    let (mut a, _a_rx, mut b, mut b_rx) = encrypted_pair().await;
    let mut kmreqs_to_drop = usize::MAX;
    let mut no_drop = 0;
    let mut delivered = Vec::new();
    for i in 0..REFRESH_TEST_PACKETS + DRAIN_STEPS {
        if i < REFRESH_TEST_PACKETS {
            send_one(&mut a, &[i]);
        }
        pump(&mut a, &mut b, &mut kmreqs_to_drop);
        pump(&mut b, &mut a, &mut no_drop);
        tokio::time::advance(REFRESH_TEST_STEP).await;
        tick(&mut a).await;
        tick(&mut b).await;
        delivered.extend(payloads(&mut b_rx));
    }
    assert_eq!(a.link.tx_parity_name(), "even", "no KMRSP, no switch");
    assert!(a.link.refresh_pending());
    assert_eq!(
        delivered,
        (0..REFRESH_TEST_PACKETS).collect::<Vec<u8>>(),
        "traffic under the old key keeps flowing while the refresh is unconfirmed"
    );
}

#[tokio::test(start_paused = true)]
async fn both_directions_refreshing_together_keep_decrypting() {
    let (mut a, mut a_rx, mut b, mut b_rx) = encrypted_pair().await;
    let mut no_drop = 0;
    let mut from_a = Vec::new();
    let mut from_b = Vec::new();
    for i in 0..REFRESH_TEST_PACKETS + DRAIN_STEPS {
        if i < REFRESH_TEST_PACKETS {
            send_one(&mut a, &[i]);
            send_one(&mut b, &[i]);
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
    assert_eq!(a.link.tx_parity_name(), "odd");
    assert_eq!(b.link.tx_parity_name(), "odd");
}

#[tokio::test]
async fn staged_never_exceeds_the_flow_window() {
    const WINDOW: u32 = 64;
    let (mut driver, mut rx) = test_driver(WINDOW).await;
    let ts = 0u32;

    // seq 0 is the delivery cursor and never arrives; feed window+100
    // packets past the gap.
    for seq in 1..=(WINDOW + 100) {
        ingress(
            &mut driver,
            data_bytes(seq, ts, &[u8::try_from(seq).unwrap()]),
        );
        assert!(
            driver.link.staged_len() <= usize::try_from(WINDOW).unwrap(),
            "staged grew to {} past a gap (window {WINDOW})",
            driver.link.staged_len()
        );
    }
    drain_deliveries(&mut rx);
}

#[tokio::test]
async fn listener_pending_is_capped_under_a_source_flood() {
    let mut listener = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;

    for i in 0..5000u32 {
        let src = std::net::SocketAddr::from(([198, 18, (i >> 8) as u8, i as u8], 40_000));
        let _ = listener.handle_datagram(src, &induction_bytes(i));
    }

    assert!(
        listener.pending.len() <= 1024,
        "pending grew to {} — must be capped at the listener's max_pending",
        listener.pending.len()
    );
    assert_eq!(
        listener.pending.len(),
        0,
        "a spoofed INDUCTION flood must allocate no handshake state (#2820)"
    );
}

#[tokio::test]
async fn stray_conclusions_do_not_hold_listener_handshake_slots() {
    let mut listener = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    // Cookie 0 is never issued (`derive_cookie` forces the low bit), so a
    // CONCLUSION carrying it must allocate nothing.
    let stray = conclusion_bytes(5, 0);
    for i in 0..2000u32 {
        let src = std::net::SocketAddr::from(([198, 18, (i >> 8) as u8, i as u8], 40_000));
        let _ = listener.handle_datagram(src, &stray);
    }
    for _ in 0..1000 {
        listener.tick_pending();
    }
    assert_eq!(
        listener.pending.len(),
        0,
        "stray CONCLUSIONs left {} handshake slots allocated for good",
        listener.pending.len()
    );
    let honest = std::net::SocketAddr::from(([203, 0, 113, 9], 4000));
    let conclusion = listener_conclusion(&mut listener, honest, 7);
    listener
        .handle_datagram(honest, &conclusion)
        .expect("an honest caller");
    assert!(listener.pending.contains_key(&honest));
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

/// Pre-fix, `Driver::run`'s route-table cleanup sat at the tail of its
/// `loop`, reached only on a *normal* exit — `SrtSocket::Drop` instead
/// calls `handle.abort()`, which cancels the task at its next await point
/// and drops its future (the `Driver` included) without ever running
/// that inline code. The entry then sat in `routes` forever: a harmless
/// no-op for the new ID-keyed demux's correctness (a stale entry's key is
/// a dead Socket ID no live peer packet names), but an unbounded
/// per-listener memory leak across repeated accept/drop cycles.
/// `RouteCleanup`'s `Drop` impl runs on both an abort and a normal
/// return, since it fires whenever the guard itself — owned by the
/// `Driver`, and so by the task's future — is dropped.
#[tokio::test]
async fn dropping_an_accepted_socket_removes_its_route_entry() {
    let mut listener = SrtListener::bind(
        "127.0.0.1:0",
        SrtSocketConfig::new(
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::test_support::io_config(),
            UdpOptions::new(),
        ),
    )
    .await
    .expect("bind");
    let listener_addr = listener.local_addr().expect("local addr");

    let accept_jh = tokio::spawn(async move {
        let s = listener.accept().await.expect("accept");
        (listener, s)
    });
    let caller = SrtSocket::connect(
        listener_addr,
        SrtSocketConfig::new(
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::test_support::io_config(),
            UdpOptions::new(),
        ),
    )
    .await
    .expect("connect");
    let (listener, accepted) = accept_jh.await.expect("join accept");

    assert_eq!(
        lock(&listener.routes).len(),
        1,
        "the freshly accepted connection must have registered exactly one route"
    );

    drop(accepted); // SrtSocket::Drop aborts the driver task.
    drop(caller);

    // The abort is not synchronous with `drop` — the aborted task's
    // `Drop` impls (including `RouteCleanup`) run at the task's own next
    // poll. Yield to the (current-thread) runtime until it has had that
    // poll; no wall-clock sleep, bounded by an iteration count.
    let mut cleaned = false;
    for _ in 0..1_000 {
        tokio::task::yield_now().await;
        if lock(&listener.routes).is_empty() {
            cleaned = true;
            break;
        }
    }
    assert!(
        cleaned,
        "route table still has {} entries after the accepted socket was \
         dropped — the route leaked (pre-fix: `Driver::run`'s cleanup only \
         ran on a normal loop exit, never on `SrtSocket::Drop`'s task abort)",
        lock(&listener.routes).len()
    );
}
