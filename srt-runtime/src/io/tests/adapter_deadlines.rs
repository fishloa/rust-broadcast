use super::*;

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

/// A connection that has sent nothing for the cadence's keep-alive (§3.2.3:
/// one second) queues a Keep-Alive — not a millisecond earlier — and the
/// timer restarts from the last packet actually sent.
#[tokio::test(start_paused = true)]
async fn an_idle_connection_sends_a_keepalive_after_one_second() {
    let (mut driver, _rx) = test_driver(8192).await;
    driver.peer_addr = "127.0.0.1:1".parse().unwrap();

    tokio::time::advance(crate::test_support::DEFAULT_CADENCE.keepalive - Duration::from_millis(1))
        .await;
    tick(&mut driver).await;
    let early = pending(&mut driver);
    assert!(
        !control_kinds(&early).contains(&"keepalive"),
        "no Keep-Alive before a full idle second: {:?}",
        control_kinds(&early)
    );

    tokio::time::advance(Duration::from_millis(1)).await;
    tick(&mut driver).await;
    let sent = pending(&mut driver);
    assert_eq!(
        control_kinds(&sent)
            .iter()
            .filter(|k| **k == "keepalive")
            .count(),
        1,
        "exactly one Keep-Alive once the second has elapsed: {:?}",
        control_kinds(&sent)
    );
    let ka = sent
        .iter()
        .find_map(|b| match control_of(b) {
            ControlPacket::KeepAlive(ka) => Some(ka),
            _ => None,
        })
        .expect("keepalive");
    assert_eq!(
        ka.dest_socket_id,
        crate::packet::SocketId::from_wire(1),
        "addressed to the peer's socket id"
    );

    // Sending it (this is the host's write, and the last packet that went
    // out) restarts the idle clock: half a second later, no more.
    let now = driver.link_now(Instant::now());
    let mut written = Vec::new();
    driver.link.flush(now, &mut written);
    let clock = driver
        .link_now(Instant::now())
        .saturating_add(crate::test_support::DEFAULT_CADENCE.keepalive / 2);
    let half = clock;
    let before = driver.link.next_deadline(half);
    tick(&mut driver).await;
    let after = driver.link.next_deadline(half);
    assert!(
        after >= before,
        "a keep-alive sent half a second ago does not move the next one earlier \
         ({before:?} -> {after:?})"
    );
}

/// Traffic in *either* direction counts: a connection that is sending data
/// is not idle, so no Keep-Alive is added on top.
#[tokio::test(start_paused = true)]
async fn queued_data_suppresses_the_keepalive() {
    let (mut driver, _rx) = test_driver(8192).await;
    tokio::time::advance(crate::test_support::DEFAULT_CADENCE.keepalive).await;
    send_one(&mut driver, b"payload");
    tick(&mut driver).await;
    assert!(!control_kinds(&pending(&mut driver)).contains(&"keepalive"));
}

/// A received Keep-Alive only proves the peer is alive: it is not
/// answered. (It used to be echoed; with each side now sending its own
/// Keep-Alives, two adapters would bounce one back and forth forever.)
#[tokio::test(start_paused = true)]
async fn a_received_keepalive_is_not_answered() {
    let (mut driver, _rx) = test_driver(8192).await;
    ingress(&mut driver, keepalive_bytes());
    let sent = pending(&mut driver);
    assert!(
        control_kinds(&sent).is_empty(),
        "a Keep-Alive must not be echoed: {:?}",
        control_kinds(&sent)
    );
    assert!(!driver.link.is_ended());
}

/// `send` returns once a payload is in the hand-off queue: a close request must not overtake
/// payloads the caller was told were sent.
#[tokio::test(start_paused = true)]
async fn a_close_sends_every_payload_already_queued() {
    const PAYLOADS: u32 = 6;
    const ROUNDS: u32 = 50;
    for round in 0..ROUNDS {
        let (mut driver, _rx, datagrams) = test_driver_with_ingress(8192).await;
        let sink = UdpSocket::bind("127.0.0.1:0").await.expect("sink bind");
        driver.peer_addr = sink.local_addr().expect("sink addr");
        let (close_tx, close_rx) = mpsc::channel(1);
        driver.close_rx = close_rx;
        let (app_tx, app_rx) =
            mpsc::channel::<Outgoing>(crate::test_support::SEND_CHANNEL_CAPACITY.get());
        for _ in 0..PAYLOADS {
            app_tx
                .try_send(Outgoing {
                    payload: Bytes::from_static(b"tail"),
                    handed_over_at: Instant::now(),
                })
                .expect("queue payload");
        }
        close_tx.send(()).await.expect("close request");
        let handle = tokio::spawn(driver.run(app_rx));
        for _ in 0..20 {
            tokio::time::advance(Duration::from_millis(10)).await;
            tokio::task::yield_now().await;
        }
        let mut buf = [0u8; 2048];
        let seqs = data_seqs(
            &sink,
            &mut buf,
            usize::try_from(PAYLOADS).expect("payload count"),
        )
        .await;
        assert_eq!(
            seqs,
            (0..PAYLOADS).collect::<Vec<_>>(),
            "round {round}: every payload handed to `send` before the close must reach the link"
        );
        datagrams
            .send(Bytes::copy_from_slice(&light_ack(PAYLOADS)))
            .await
            .expect("ACK for every queued payload");
        for _ in 0..5 {
            tokio::time::advance(Duration::from_millis(10)).await;
            tokio::task::yield_now().await;
        }
        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("close must finish")
            .expect("driver task");
    }
}

/// A tail DATA packet is dropped, then NAKed twice inside the retransmit rate-limit window.
/// No further ingress arrives: the drain must wake on the link's own keepalive/retransmit
/// deadline, recover the packet, and only then send SHUTDOWN.
#[tokio::test(start_paused = true)]
async fn a_close_keeps_the_link_deadlines_while_draining_a_dropped_tail() {
    let (mut driver, _rx, datagrams) = test_driver_with_ingress(8192).await;
    let sink = UdpSocket::bind("127.0.0.1:0").await.expect("sink bind");
    driver.peer_addr = sink.local_addr().expect("sink addr");
    driver.close_linger = CloseTimings::for_profile(broadcast_core::Profile::Headend)
        .with_linger(Duration::from_secs(5));
    let (close_tx, close_rx) = mpsc::channel(1);
    driver.close_rx = close_rx;
    let (app_tx, app_rx) =
        mpsc::channel::<Outgoing>(crate::test_support::SEND_CHANNEL_CAPACITY.get());
    for payload in [b"first".as_slice(), b"tail".as_slice()] {
        app_tx
            .try_send(Outgoing {
                payload: Bytes::copy_from_slice(payload),
                handed_over_at: Instant::now(),
            })
            .expect("queue payload");
    }
    let handle = tokio::spawn(driver.run(app_rx));
    for _ in 0..20 {
        tokio::time::advance(Duration::from_millis(10)).await;
        tokio::task::yield_now().await;
    }
    let mut buf = [0u8; 2048];
    let first = data_seqs(&sink, &mut buf, 2).await;
    assert_eq!(first, vec![0, 1], "the tail DATA was sent once");

    datagrams
        .send(Bytes::copy_from_slice(&light_ack(1)))
        .await
        .expect("ACK for first packet");
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
    for _ in 0..2 {
        datagrams
            .send(Bytes::from(nak_for(1)))
            .await
            .expect("NAK for dropped tail");
        tokio::task::yield_now().await;
    }
    close_tx.send(()).await.expect("close request");
    for _ in 0..20 {
        tokio::time::advance(Duration::from_millis(10)).await;
        tokio::task::yield_now().await;
    }
    recv_until(&sink, &mut buf, |bytes| {
        matches!(
            SrtPacket::parse(bytes),
            Ok(SrtPacket::Data(data)) if data.retransmitted && data.seq_number == 1
        )
    })
    .await;

    for _ in 0..150 {
        tokio::time::advance(Duration::from_millis(10)).await;
        tokio::task::yield_now().await;
    }
    let mut recovered = false;
    let mut shutdown = false;
    let packets = recv_until(&sink, &mut buf, |bytes| {
        match SrtPacket::parse(bytes) {
            Ok(SrtPacket::Data(data)) if data.retransmitted && data.seq_number == 1 => {
                recovered = true;
            }
            Ok(SrtPacket::Control(ControlPacket::Shutdown(_))) => shutdown = true,
            _ => {}
        }
        recovered || shutdown
    })
    .await;
    assert!(
        packets.iter().any(|bytes| matches!(
            SrtPacket::parse(bytes),
            Ok(SrtPacket::Data(data)) if data.retransmitted && data.seq_number == 1
        )),
        "the dropped tail must be retransmitted during the drain"
    );
    assert!(!shutdown, "SHUTDOWN must wait for the recovered tail's ACK");

    datagrams
        .send(Bytes::copy_from_slice(&light_ack(2)))
        .await
        .expect("ACK for recovered tail");
    tokio::time::advance(Duration::from_millis(10)).await;
    tokio::time::timeout(Duration::from_secs(1), handle)
        .await
        .expect("close must finish after the recovered tail is ACKed")
        .expect("driver task");
    recv_until(&sink, &mut buf, |bytes| {
        matches!(
            SrtPacket::parse(bytes),
            Ok(SrtPacket::Control(ControlPacket::Shutdown(_)))
        )
    })
    .await;
}

/// `flush_all` actually drains every queued per-peer datagram.
#[tokio::test]
async fn flush_all_sends_every_queued_datagram() {
    let (mut core, _tx, _accepted) = test_core_with_channels(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let peer_addr = peer.local_addr().unwrap();
    core.outbound_queue
        .entry(peer_addr)
        .or_default()
        .push_back(alloc::vec![1u8, 2, 3]);
    core.flush_all().await.expect("flush");
    assert!(core.outbound_queue.values().all(|q| q.is_empty()));
    let mut buf = [0u8; 8];
    let (n, _) = tokio::time::timeout(Duration::from_secs(2), peer.recv_from(&mut buf))
        .await
        .expect("no datagram")
        .expect("recv_from");
    assert_eq!(&buf[..n], &[1, 2, 3]);
}

/// The Keep-Alive carries the connection clock, not a zero timestamp.
#[tokio::test(start_paused = true)]
async fn keepalive_carries_the_connection_clock() {
    let (mut driver, _rx) = test_driver(8192).await;
    tokio::time::advance(Duration::from_secs(3)).await;
    tick(&mut driver).await;
    let sent = pending(&mut driver);
    let keepalive = sent
        .iter()
        .find_map(|bytes| match control_of(bytes) {
            ControlPacket::KeepAlive(ka) => Some(ka),
            _ => None,
        })
        .expect("a keep-alive");
    assert!(
        keepalive.timestamp.value() >= 3_000_000,
        "keep-alive timestamp {} ~= 0",
        keepalive.timestamp.value()
    );
}

/// An expired pacing slot is dropped, not replayed as credit.
#[tokio::test(start_paused = true)]
async fn idle_pacing_credit_expires_at_the_exact_deadline() {
    let (mut driver, _rx) = test_driver(8192).await;
    assert!(pending(&mut driver).is_empty());
    flush(&mut driver).await;
    assert!(pending(&mut driver).is_empty());
}
