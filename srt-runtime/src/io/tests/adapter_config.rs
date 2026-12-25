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
    let mut l = listener;
    l.key_failures_per_peer = 0;
    table.push(("listener.key_failures_per_peer", l, arq));
    let mut l = listener;
    l.key_failure_window = Duration::ZERO;
    table.push(("listener.key_failure_window", l, arq));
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

#[tokio::test]
async fn local_crypto_enabled_reflects_the_configuration() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    assert!(!core.local_crypto_enabled());
    #[cfg(feature = "crypto")]
    {
        core.config.crypto = Some(crate::test_support::test_crypto(b"pw"));
        assert!(core.local_crypto_enabled());
    }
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
