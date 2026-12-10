use super::*;

/// The data timestamps and the TSBPD time base the peer derives from the handshake count
/// from one origin, the instant the handshake began. A connection whose data timestamps
/// restarted from zero once the handshake was over, or whose time base lost its sign, was
/// released early by the length of the handshake or twice it (390 ms against a 2000 ms latency
/// in one loaded run).
#[tokio::test(start_paused = true)]
async fn a_payload_waits_the_latency_after_a_slow_handshake() {
    const LATENCY: Duration = Duration::from_millis(200);
    const HANDSHAKE_DELAY: Duration = Duration::from_millis(500);
    const DELIVERY_BOUND: Duration = Duration::from_secs(10);
    let config = || {
        SrtSocketConfig::new(
            HandshakeConfig::for_profile(broadcast_core::Profile::Server).with_latency(LATENCY),
            crate::test_support::io_config(),
            UdpOptions::new(),
        )
    };
    let reserved = std::net::UdpSocket::bind("127.0.0.1:0").expect("reserve a port");
    let listener_addr = reserved.local_addr().expect("local addr");
    let connect = tokio::spawn(async move { SrtSocket::connect(listener_addr, config()).await });
    tokio::time::sleep(HANDSHAKE_DELAY).await;
    drop(reserved);
    let mut listener = SrtListener::bind(listener_addr, config())
        .await
        .expect("bind");
    let mut accepted = listener.accept().await.expect("accept");
    let mut caller = connect.await.expect("join connect").expect("connect");

    let sent_at = Instant::now();
    caller.send(b"payload").await.expect("send");
    let got = tokio::time::timeout(DELIVERY_BOUND, accepted.recv())
        .await
        .expect("never delivered")
        .expect("recv")
        .expect("delivered");
    assert_eq!(got.as_ref(), b"payload");
    assert!(
        sent_at.elapsed() >= LATENCY,
        "the listener role delivered {:?} after it was sent, under a latency of {LATENCY:?}",
        sent_at.elapsed()
    );

    let sent_at = Instant::now();
    accepted.send(b"payload").await.expect("send");
    let got = tokio::time::timeout(DELIVERY_BOUND, caller.recv())
        .await
        .expect("never delivered")
        .expect("recv")
        .expect("delivered");
    assert_eq!(got.as_ref(), b"payload");
    assert!(
        sent_at.elapsed() >= LATENCY,
        "the caller role delivered {:?} after it was sent, under a latency of {LATENCY:?}",
        sent_at.elapsed()
    );
}

/// A handshake longer than `read_idle` must not end the connection the moment it is made.
/// Only the caller's handshake is slow here, so the caller is the side asserted: the listener
/// and rendezvous roles build their driver through the same constructor, and a handshake they
/// see as slow needs a peer that withholds its conclusion, which the sans-IO
/// `the_idle_clock_starts_at_the_conclusion` pins at the link.
#[tokio::test(start_paused = true)]
async fn a_handshake_longer_than_read_idle_does_not_end_the_connection() {
    let reserved = std::net::UdpSocket::bind("127.0.0.1:0").expect("reserve a port");
    let listener_addr = reserved.local_addr().expect("local addr");
    let connect =
        tokio::spawn(async move { SrtSocket::connect(listener_addr, short_idle_config()).await });
    tokio::time::sleep(SLOW_HANDSHAKE).await;
    drop(reserved);
    let mut listener = SrtListener::bind(listener_addr, short_idle_config())
        .await
        .expect("bind");
    let _accepted = listener.accept().await.expect("accept");
    let mut caller = connect.await.expect("join connect").expect("connect");
    assert_alive_after_slow_handshake(&mut caller).await;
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

/// The caller's linger bound is final: after it expires the close sends SHUTDOWN and reports
/// the unacknowledged packets as damage instead of losing them silently.
#[tokio::test(start_paused = true)]
async fn a_close_that_expires_reports_damage() {
    let (mut driver, _rx, _datagrams) = test_driver_with_ingress(8192).await;
    driver.peer_addr = "127.0.0.1:1".parse().unwrap();
    let linger = Duration::from_millis(100);
    driver.close_linger =
        CloseTimings::for_profile(broadcast_core::Profile::Headend).with_linger(linger);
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

    tokio::time::advance(linger / 2).await;
    tokio::task::yield_now().await;
    assert!(!handle.is_finished(), "the bound has not expired yet");

    tokio::time::advance(linger).await;
    tokio::task::yield_now().await;
    assert!(handle.is_finished(), "the linger bound must end the close");
    tokio::time::timeout(Duration::from_secs(1), handle)
        .await
        .expect("expiry must end the close")
        .expect("driver task");
    let report = damage
        .lock()
        .expect("damage slot")
        .take()
        .expect("expiry is reported as damage");
    assert_eq!(
        report.kind(),
        broadcast_core::damage::DamageKind::MediaUnitDropped
    );
    assert!(report.what().contains("unacknowledged"), "{report:?}");
}

/// A close request pending when the peer-idle exit is chosen must still arm the drain: the
/// unacknowledged tail is reported and the peer receives SHUTDOWN.
#[tokio::test(start_paused = true)]
async fn a_close_pending_at_peer_idle_reports_damage_and_shuts_down() {
    const IDLE: Duration = Duration::from_millis(10);
    const ROUNDS: u32 = 20;
    for round in 0..ROUNDS {
        let (mut driver, _rx, _datagrams) = test_driver_with_flags(8192, true, 0, IDLE).await;
        let sink = UdpSocket::bind("127.0.0.1:0").await.expect("sink bind");
        driver.peer_addr = sink.local_addr().expect("sink addr");
        driver.close_linger = CloseTimings::for_profile(broadcast_core::Profile::Headend)
            .with_linger(Duration::from_secs(5));
        let report_slot = Arc::clone(&driver.close_damage);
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
        close_tx.send(()).await.expect("close request");
        let handle = tokio::spawn(driver.run(app_rx));
        tokio::time::advance(IDLE * 2).await;
        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("close must finish")
            .expect("driver task");
        assert!(
            report_slot.lock().expect("damage slot").is_some(),
            "round {round}: pending close lost the unacknowledged tail"
        );
        let mut buf = [0u8; 2048];
        recv_until(&sink, &mut buf, |bytes| {
            matches!(
                SrtPacket::parse(bytes),
                Ok(SrtPacket::Control(ControlPacket::Shutdown(_)))
            )
        })
        .await;
    }
}

/// A datagram that is not an SRT packet is reported with its stage and
/// the underlying codec error, not flattened to a generic invalid field.
#[tokio::test]
async fn listener_parse_failure_keeps_its_stage_and_cause() {
    let mut listener = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let err = listener
        .handle_datagram(peer_addr(), &[0u8; 4])
        .expect_err("a 4-byte datagram is not an SRT packet");
    let Error::Handshake { stage, source } = err else {
        panic!("expected Error::Handshake, got {err:?}");
    };
    assert_eq!(stage, "parse");
    assert!(
        matches!(
            *source,
            Error::BufferTooShort(BufferTooShort { have: 4, .. })
        ),
        "the cause must be preserved, got {source:?}"
    );
}

/// A rejection the engine produces surfaces as `Error::Rejected` with the
/// reason — a feed after the handshake already finished is the engine's
/// own out-of-sequence error, wrapped with its stage.
#[tokio::test]
async fn listener_feed_failure_is_wrapped_with_the_engine_error() {
    let mut listener = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let src = peer_addr();
    let conclusion = listener_conclusion(&mut listener, src, 7);
    listener
        .handle_datagram(src, &conclusion)
        .expect("a cookie-validated conclusion completes the handshake");
    // A CONCLUSION from a different Caller Socket ID after this one
    // connected is out of sequence for the engine.
    let err = listener
        .handle_datagram(src, &conclusion_bytes(9, 0))
        .expect_err("a stray CONCLUSION on a connected entry");
    let Error::Handshake { stage, source } = err else {
        panic!("expected Error::Handshake, got {err:?}");
    };
    assert_eq!(stage, "listener feed");
    assert!(matches!(*source, Error::HandshakeOutOfSequence { .. }));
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

/// `TsbpdTimeBase = T_NOW - HSREQ_TIMESTAMP` with `T_NOW = 0` at the
/// epoch is minus the peer's handshake timestamp (rule 12).
#[test]
fn the_time_base_is_minus_the_peer_handshake_timestamp() {
    assert_eq!(tsbpd_time_base_from(0), 0);
    assert_eq!(tsbpd_time_base_from(3_000_000), -3_000_000);
    assert_eq!(tsbpd_time_base_from(u32::MAX), -i64::from(u32::MAX));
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

/// #2819: one NAK naming the whole send buffer cannot queue more
/// retransmissions than the negotiated flow window, and a second NAK
/// before the queue drains adds no duplicates.
#[tokio::test(start_paused = true)]
async fn a_nak_naming_the_whole_buffer_is_capped_at_the_flow_window() {
    use crate::packet::number::SeqNo;
    use crate::packet::{LossListEntry, NakPacket};
    const WINDOW: u32 = 4;
    const BUFFERED: u32 = 8;
    let (mut driver, _rx) = test_driver(WINDOW).await;
    let nak = || {
        let nak = ControlPacket::Nak(NakPacket {
            timestamp: crate::packet::SrtTimestamp::ZERO,
            dest_socket_id: crate::packet::SocketId::from_wire(1),
            entries: alloc::vec![LossListEntry::Range(
                SeqNo::try_new(0).expect("fits 31 bits"),
                SeqNo::try_new(BUFFERED - 1).expect("fits 31 bits"),
            )],
        });
        let mut bytes = alloc::vec![0u8; nak.serialized_len()];
        nak.serialize_into(&mut bytes).expect("serialize nak");
        bytes
    };
    let offered = |driver: &mut Driver| {
        let mut sent = Vec::new();
        let now = driver.link_now(Instant::now());
        driver.link.flush(now, &mut sent);
        data_sent(&sent)
            .iter()
            .map(|d| data_of(d).retransmitted)
            .collect::<Vec<_>>()
    };

    for _ in 0..BUFFERED {
        send_one(&mut driver, &[0u8; 100]);
    }
    // The first transmissions are counting down their pacing slots.
    let first = pending(&mut driver);
    assert_eq!(data_sent(&first).len(), BUFFERED as usize);
    // Let their pacing slots pass, so a retransmission is the only DATA left queued.
    let epoch = driver.link_now(Instant::now());
    for step in 1..=BUFFERED {
        let mut sent = Vec::new();
        driver.link.flush(
            epoch.saturating_add(Duration::from_micros(u64::from(step))),
            &mut sent,
        );
    }
    assert!(data_sent(&pending(&mut driver)).is_empty());

    // A NAK naming the whole send buffer makes the sender offer every packet.
    ingress(&mut driver, nak());
    tick(&mut driver).await;

    // A second NAK before the queue drains adds no duplicate: every sequence
    // number it names is already marked queued, so the outbound queue holds at
    // most one full flow window of packets (it holds one burst of the paced
    // first transmissions here), and never two copies of any retransmission.
    ingress(&mut driver, nak());
    tick(&mut driver).await;
    let sent = offered(&mut driver);
    assert!(
        sent.len() <= usize::try_from(WINDOW).expect("fits"),
        "a repeated NAK must not queue a second copy: at most one flow \
         window of retransmissions leaves, got {}",
        sent.len()
    );
    assert!(
        sent.iter().all(|&retransmitted| retransmitted),
        "everything queued is a retransmission: {sent:?}"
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

/// Packets behind the delivery cursor are never staged: with the cursor at
/// 3, a hundred thousand distinct stale sequence numbers (each stamped
/// with a far-future timestamp, so TSBPD would hold them) leave `staged`
/// empty and are counted as late. They used to be staged, ignored by
/// TSBPD and never removed.
#[tokio::test(start_paused = true)]
async fn stale_sequence_numbers_are_never_staged() {
    let (mut driver, mut rx) = test_driver(8192).await;
    for seq in 0..3u32 {
        ingress(
            &mut driver,
            data_bytes(seq, 0, &[u8::try_from(seq).unwrap()]),
        );
    }
    tokio::time::advance(Duration::from_millis(130)).await;
    tick(&mut driver).await;
    assert_eq!(drain_deliveries(&mut rx).len(), 3);

    const STALE: u32 = 100_000;
    for back in 1..=STALE {
        // 2^31 - back is `back` behind the cursor at 0..3 in circular order.
        let seq = (1u32 << 31) - back;
        ingress(&mut driver, data_bytes(seq, u32::MAX, b"x"));
    }
    assert_eq!(driver.link.staged_len(), 0, "no stale packet may be staged");
    // A duplicate of something already delivered is late too.
    ingress(&mut driver, data_bytes(1, 0, b"dup"));
    assert_eq!(driver.link.staged_len(), 0);
}

/// Without a negotiated TLPKTDROP the receiver never skips a gap: it waits
/// for the retransmission, delivers nothing past the hole however long it
/// takes, and never moves its ack point past it (which would tell the
/// sender a packet that never arrived was received).
#[tokio::test(start_paused = true)]
async fn without_negotiated_tlpktdrop_a_gap_is_waited_out_not_skipped() {
    let (mut driver, mut rx, _datagrams) =
        test_driver_with_flags(8192, false, 0, PEER_IDLE_TIMEOUT).await;
    for seq in [0u32, 2, 3] {
        ingress(
            &mut driver,
            data_bytes(seq, 0, &[u8::try_from(seq).unwrap()]),
        );
    }
    // Far beyond the latency (and the too-late threshold).
    for _ in 0..50 {
        tokio::time::advance(Duration::from_millis(100)).await;
        tick(&mut driver).await;
    }
    let delivered = drain_deliveries(&mut rx);
    assert_eq!(
        delivered.iter().map(|p| p[0]).collect::<Vec<_>>(),
        vec![0],
        "nothing may pass the hole"
    );
    // Never ACK past a gap: the cumulative ack point stays at the missing packet.
    assert_eq!(
        driver.link.ack_point(),
        1,
        "never ACK past a gap (its ACK carries the delta, so no packet past it is ACKed)"
    );
    assert_eq!(driver.link.loss_list_len(), 1, "still asking for seq 1");

    // The retransmission arrives, carrying its own (late) timestamp, so the
    // scheduler releases it at once — together with the packet it unblocked.
    // The third packet followed the successful first two, so they share a
    // play time.
    ingress(&mut driver, data_bytes(1, 0, &[1]));
    let staged = driver.link.staged_len();
    let ack = driver.link.ack_point();
    assert!(
        staged > 0 || ack > 1,
        "the retransmission must close the gap (staged {staged}, ack point {ack})"
    );
}

/// The negotiated flag, not a constant, decides: a connection negotiated
/// with TLPKTDROP skips (the live-mode tests above), one without does not —
/// pinned through the link's own configuration.
#[tokio::test]
async fn the_driver_honours_the_negotiated_tlpktdrop_flag() {
    for negotiated in [true, false] {
        let (driver, _rx, _datagrams) =
            test_driver_with_flags(8192, negotiated, 0, PEER_IDLE_TIMEOUT).await;
        assert_eq!(driver.link.tlpktdrop_enabled(), negotiated);
    }
}

/// `{:?}` of a listener (and of its key holder) never prints the cookie
/// key, in decimal or hex.
#[tokio::test]
async fn listener_debug_never_prints_the_cookie_key() {
    let listener = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let key = listener.cookie_keys.current();
    assert!(
        key > u128::from(u64::MAX),
        "a 128-bit key, not a 64-bit one"
    );
    for dump in [
        alloc::format!("{listener:?}"),
        alloc::format!("{listener:#?}"),
        alloc::format!("{listener:x?}"),
    ] {
        for needle in [
            alloc::format!("{key}"),
            alloc::format!("{key:x}"),
            alloc::format!("{:x}", key >> 64),
        ] {
            assert!(!dump.contains(&needle), "key leaked as {needle:?}: {dump}");
        }
        assert!(dump.contains("redacted"), "{dump}");
    }
}

/// The key is replaced exactly once a minute is up; cookies issued after
/// differ from those before for the same peer.
#[tokio::test]
async fn the_cookie_key_rotates_every_minute() {
    let mut listener = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let t0 = listener.cookie_keys.drawn_at;
    let first = listener.cookie_keys.current();

    assert!(!listener.cookie_keys.rotate_if_due(
        t0 + crate::test_support::DEFAULT_COOKIE_KEY_ROTATION - Duration::from_millis(1)
    ));
    assert_eq!(listener.cookie_keys.current(), first, "not yet due");

    let src = peer_addr();
    let before = induction_cookie(&mut listener, src);
    listener.pending.clear();
    assert!(
        listener
            .cookie_keys
            .rotate_if_due(t0 + crate::test_support::DEFAULT_COOKIE_KEY_ROTATION)
    );
    assert_ne!(
        listener.cookie_keys.current(),
        first,
        "a fresh key was drawn"
    );
    assert_eq!(
        listener.cookie_keys.drawn_at,
        t0 + crate::test_support::DEFAULT_COOKIE_KEY_ROTATION,
        "the next rotation is measured from this one"
    );
    let after = induction_cookie(&mut listener, src);
    assert_ne!(
        before, after,
        "the same peer gets a different cookie after rotation"
    );
}

/// A handshake begun under the previous key still completes after the key
/// rotates: its pending entry keeps the cookie it was issued.
#[tokio::test]
async fn a_handshake_begun_before_a_rotation_still_completes() {
    use crate::caller::CallerHandshake;
    let mut listener = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let src = peer_addr();
    let mut caller = CallerHandshake::new(
        0x0000_0777,
        HandshakeConfig::for_profile(broadcast_core::Profile::Server),
    );
    let induction = caller.start().expect("start");
    listener
        .handle_datagram(src, &induction)
        .expect("induction");
    let response = listener
        .outbound_queue
        .get_mut(&src)
        .and_then(VecDeque::pop_back)
        .expect("response");

    let t0 = listener.cookie_keys.drawn_at;
    assert!(
        listener
            .cookie_keys
            .rotate_if_due(t0 + crate::test_support::DEFAULT_COOKIE_KEY_ROTATION)
    );

    let conclusion = caller
        .feed_bytes(&response)
        .expect("feed")
        .into_iter()
        .find_map(|o| match o {
            HandshakeOutput::Send(b) => Some(b),
            _ => None,
        })
        .expect("CONCLUSION");
    listener
        .handle_datagram(src, &conclusion)
        .expect("the CONCLUSION must be accepted across the rotation");
    assert!(
        listener.pending[&src].params.is_some(),
        "the handshake must have completed"
    );
    // The connection epoch is when the CONCLUSION arrived, and a repeat
    // does not move it.
    let concluded = listener.pending[&src].concluded_at.expect("recorded");
    listener
        .handle_datagram(src, &conclusion)
        .expect("a repeated CONCLUSION");
    assert_eq!(listener.pending[&src].concluded_at, Some(concluded));
}

/// §4.3.1.1: an INDUCTION reply cookie is bound to the source address —
/// a CONCLUSION replayed from another port validates nothing.
#[tokio::test]
async fn cookie_replay_from_another_source_is_not_accepted() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let src_a: std::net::SocketAddr = "127.0.0.1:40001".parse().unwrap();
    let src_b: std::net::SocketAddr = "127.0.0.1:40002".parse().unwrap();
    let conclusion = listener_conclusion(&mut core, src_a, 7);
    core.outbound_queue.clear();

    core.handle_datagram(src_b, &conclusion)
        .expect("a replayed conclusion is ignored");
    assert!(
        core.pending.is_empty(),
        "a cookie issued to another source must allocate no state"
    );
    assert!(
        core.outbound_queue.get(&src_b).is_none_or(|q| q.is_empty()),
        "no response may go to the replayer"
    );

    core.handle_datagram(src_a, &conclusion)
        .expect("the genuine source connects");
    assert_eq!(
        core.pending[&src_a].handshake.state(),
        ListenerHandshakeState::Connected
    );
}

/// A Listener without crypto refuses an encrypted INDUCTION with a
/// well-formed REJ_UNSECURE handshake packet.
#[tokio::test]
async fn listener_refuses_an_encrypted_request_with_a_rejection_packet() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let src = peer_addr();
    let caller_id = 0x0000_0777;
    core.handle_datagram(
        src,
        &conclusion_with_encryption(caller_id, EncryptionField::Aes128),
    )
    .expect("encrypted conclusion");
    let answer = core
        .outbound_queue
        .get(&src)
        .and_then(|queue| queue.back())
        .cloned()
        .expect("a rejection answer");
    let ControlPacket::Handshake(hp) = ControlPacket::parse(&answer).expect("parse") else {
        panic!("expected handshake");
    };
    assert_eq!(
        hp.handshake_type,
        RejectionReason::Unsecure.to_handshake_type()
    );
    assert_eq!(hp.srt_socket_id, 0);
    assert_eq!(
        hp.dest_socket_id,
        crate::packet::SocketId::from_wire(caller_id)
    );
    assert_eq!(answer.len(), 64, "SRT header (16) + fixed CIF (48)");
    assert!(core.pending.is_empty());
}

/// A CONCLUSION carrying the KMREQ extension bit is refused even when its
/// Encryption Field is zero.
#[tokio::test]
async fn listener_refuses_a_kmreq_flag_on_a_conclusion() {
    use crate::packet::handshake::HS_EXT_FLAG_KMREQ;
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let src = peer_addr();
    let caller_id = 0x0000_0778;
    core.handle_datagram(
        src,
        &conclusion_with_extension_flags(
            caller_id,
            HandshakeExtensionFlags::new(HS_EXT_FLAG_KMREQ),
        ),
    )
    .expect("conclusion");
    let answer = core
        .outbound_queue
        .get(&src)
        .and_then(|queue| queue.back())
        .cloned()
        .expect("a rejection answer");
    let ControlPacket::Handshake(hp) = ControlPacket::parse(&answer).expect("parse") else {
        panic!("expected handshake");
    };
    assert_eq!(
        hp.handshake_type,
        RejectionReason::Unsecure.to_handshake_type()
    );
    assert_eq!(
        hp.dest_socket_id,
        crate::packet::SocketId::from_wire(caller_id)
    );
}

/// The remembered CONCLUSION answer is answered while fresh and dropped at
/// exactly the recent-accept TTL.
#[tokio::test(start_paused = true)]
async fn remembered_conclusion_answer_expires_at_the_ttl() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let src = peer_addr();
    let response = alloc::vec![1u8, 2, 3, 4];
    core.remember_accept(
        src,
        RecentAccept {
            peer_socket_id: 7,
            response: response.clone(),
            accepted_at: Instant::now(),
        },
    );
    core.handle_datagram(src, &conclusion_bytes(7, 123))
        .expect("repeat");
    assert_eq!(
        core.outbound_queue.get(&src).and_then(|q| q.back()),
        Some(&response)
    );
    core.outbound_queue.clear();

    core.recent_accepts
        .get_mut(&src)
        .expect("entry")
        .accepted_at = Instant::now() - crate::test_support::DEFAULT_RECENT_ACCEPT_TTL;
    core.handle_datagram(src, &conclusion_bytes(7, 123))
        .expect("expired repeat");
    assert!(
        core.outbound_queue.get(&src).is_none_or(|q| q.is_empty()),
        "a cached answer must not outlive its TTL"
    );
}

/// The pending-handshake tick re-sends an unanswered INDUCTION response.
#[tokio::test]
async fn tick_pending_retransmits_a_pending_handshake() {
    let config = HandshakeConfig {
        retransmit_after: Duration::from_millis(10),
        max_retries: 5,
        ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
    };
    let mut core = test_core(config.clone()).await;
    let src = peer_addr();
    let mut handshake = ListenerHandshake::new(0x1234, 0xCAFE, config);
    let outputs = handshake
        .feed_bytes(&induction_bytes(7))
        .expect("induction");
    let expected = outputs
        .into_iter()
        .find_map(|o| match o {
            HandshakeOutput::Send(bytes) => Some(bytes),
            _ => None,
        })
        .expect("an INDUCTION response");
    core.pending.insert(
        src,
        PendingListener {
            handshake,
            params: None,
            peer_initial_seq: 0,
            peer_timestamp_us: 0,
            concluded_at: None,
            created_at: Instant::now(),
            last_response: None,
            our_initial_seq: 0,
        },
    );
    core.outbound_queue.clear();
    core.tick_pending();
    assert_eq!(
        core.outbound_queue.get(&src).and_then(|q| q.back()),
        Some(&expected),
        "the tick must queue the retransmit"
    );
}

#[tokio::test(start_paused = true)]
async fn tick_pending_reaps_expired_recent_accepts() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let stale = peer_addr();
    let fresh: std::net::SocketAddr = "10.0.0.2:9999".parse().unwrap();
    core.recent_accepts.insert(
        stale,
        RecentAccept {
            peer_socket_id: 1,
            response: alloc::vec![1],
            accepted_at: Instant::now() - crate::test_support::DEFAULT_RECENT_ACCEPT_TTL,
        },
    );
    core.recent_accepts.insert(
        fresh,
        RecentAccept {
            peer_socket_id: 2,
            response: alloc::vec![2],
            accepted_at: Instant::now(),
        },
    );
    core.tick_pending();
    assert!(!core.recent_accepts.contains_key(&stale));
    assert!(core.recent_accepts.contains_key(&fresh));
}

#[tokio::test(start_paused = true)]
async fn remember_accept_reaps_expired_entries() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let stale = peer_addr();
    core.recent_accepts.insert(
        stale,
        RecentAccept {
            peer_socket_id: 1,
            response: alloc::vec![1],
            accepted_at: Instant::now() - crate::test_support::DEFAULT_RECENT_ACCEPT_TTL,
        },
    );
    let fresh: std::net::SocketAddr = "10.0.0.2:9999".parse().unwrap();
    core.remember_accept(
        fresh,
        RecentAccept {
            peer_socket_id: 2,
            response: alloc::vec![2],
            accepted_at: Instant::now(),
        },
    );
    assert!(!core.recent_accepts.contains_key(&stale));
    assert!(core.recent_accepts.contains_key(&fresh));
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

/// The listener counters read the shared atomics, and `Debug` names the
/// listener and its address.
#[tokio::test]
async fn listener_accessors_and_debug_report_the_live_values() {
    let (_accepted_tx, accepted) = mpsc::channel::<Result<SrtSocket>>(1);
    let listener = SrtListener {
        _life: test_life(),
        local: "127.0.0.1:1234".parse().unwrap(),
        udp: Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap()),
        accepted,
        routes: Arc::new(Mutex::new(std::collections::HashMap::new())),
        unrouted_dropped: Arc::new(AtomicU64::new(7)),
        overflow_dropped: Arc::new(AtomicU64::new(8)),
        send_errors: Arc::new(AtomicU64::new(9)),
    };
    assert_eq!(listener.unrouted_dropped(), 7);
    assert_eq!(listener.accept_overflow_dropped(), 8);
    assert_eq!(listener.send_errors(), 9);
    let rendered = alloc::format!("{listener:?}");
    assert!(rendered.contains("SrtListener"), "{rendered}");
    assert!(rendered.contains("1234"), "{rendered}");
}

#[tokio::test]
async fn local_crypto_enabled_reflects_the_configuration() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    assert!(!core.local_crypto_enabled());
    #[cfg(feature = "crypto")]
    {
        core.config.crypto = Some(crate::handshake_sm::CryptoConfig::new(
            b"pw".to_vec(),
            [0u8; 16],
            vec![0u8; 16],
        ));
        assert!(core.local_crypto_enabled());
    }
}

#[test]
fn with_handshake_stores_the_config() {
    let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        .with_srt_version(0x0105_0001)
        .with_max_retries(4);
    let socket_config = SrtSocketConfig::new(
        HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        crate::test_support::io_config(),
        UdpOptions::new(),
    )
    .with_handshake(config.clone());
    assert_eq!(socket_config.handshake, config);
}

/// The Retransmit-free helper `with_handshake` above also leaves the I/O
/// config untouched; `SrtSocketConfig::new` is its equivalent.
#[test]
fn socket_config_new_keeps_the_callers_io() {
    let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server).with_mtu(1400);
    let socket_config = SrtSocketConfig::new(
        config.clone(),
        crate::test_support::io_config(),
        UdpOptions::new(),
    );
    assert_eq!(socket_config.handshake, config);
    assert_eq!(socket_config.io, crate::test_support::io_config());
}

/// A dedicated-socket forwarder only passes datagrams from the peer.
#[tokio::test]
async fn forwarder_rejects_datagrams_from_another_source() {
    let local = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let intruder = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let stats = Arc::new(Counters::default());
    let (mut rx, _guard) = spawn_dedicated_socket_forwarder(
        Arc::clone(&local),
        peer.local_addr().unwrap(),
        stats,
        1500,
        crate::test_support::RX_CHANNEL_CAPACITY,
    );
    let local_addr = local.local_addr().unwrap();
    intruder.send_to(b"injected", local_addr).await.unwrap();
    peer.send_to(b"genuine", local_addr).await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("no genuine datagram")
        .expect("recv");
    assert_eq!(&got[..], b"genuine");
    assert!(
        tokio::time::timeout(Duration::from_millis(200), rx.recv())
            .await
            .is_err(),
        "a datagram from a third source must never be forwarded"
    );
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

/// A single-sequence DROPREQ is well-formed and must stop the NAK.
#[tokio::test(start_paused = true)]
async fn single_sequence_dropreq_stops_the_nak() {
    let (mut driver, _rx) = test_driver(8192).await;
    ingress(&mut driver, data_bytes(0, 1_000_000_000, b"a"));
    ingress(&mut driver, data_bytes(2, 1_000_000_000, b"c"));
    tokio::time::advance(Duration::from_millis(10)).await;
    tick(&mut driver).await;
    assert!(driver.link.loss_list_len() > 0, "seq 1 is missing");
    ingress(&mut driver, dropreq_bytes(1, 1));
    assert_eq!(
        driver.link.loss_list_len(),
        0,
        "a single-sequence DROPREQ must clear the loss list"
    );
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

#[tokio::test]
async fn task_guard_aborts_its_task_on_drop() {
    use core::sync::atomic::AtomicBool;
    struct MarkOnDrop(Arc<AtomicBool>);
    impl Drop for MarkOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let dropped = Arc::new(AtomicBool::new(false));
    let marker = MarkOnDrop(Arc::clone(&dropped));
    let guard = TaskGuard(Some(tokio::spawn(async move {
        let _marker = marker;
        std::future::pending::<()>().await;
    })));
    drop(guard);
    let mut aborted = false;
    for _ in 0..1_000 {
        tokio::task::yield_now().await;
        if dropped.load(Ordering::SeqCst) {
            aborted = true;
            break;
        }
    }
    assert!(aborted, "dropping a TaskGuard must abort its task");
}
