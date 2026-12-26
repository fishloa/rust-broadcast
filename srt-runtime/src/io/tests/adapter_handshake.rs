use super::*;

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

/// `TsbpdTimeBase = T_NOW - HSREQ_TIMESTAMP` with `T_NOW = 0` at the
/// epoch is minus the peer's handshake timestamp (rule 12).
#[test]
fn the_time_base_is_minus_the_peer_handshake_timestamp() {
    assert_eq!(tsbpd_time_base_from(0), 0);
    assert_eq!(tsbpd_time_base_from(3_000_000), -3_000_000);
    assert_eq!(tsbpd_time_base_from(u32::MAX), -i64::from(u32::MAX));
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
        crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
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
        refusals: watch::channel(ListenerRefusals {
            unanswered: 10,
            ..ListenerRefusals::default()
        })
        .1,
    };
    assert_eq!(listener.unrouted_dropped(), 7);
    assert_eq!(listener.accept_overflow_dropped(), 8);
    assert_eq!(listener.send_errors(), 9);
    assert_eq!(listener.key_requests_refused(), 10);
    let rendered = alloc::format!("{listener:?}");
    assert!(rendered.contains("SrtListener"), "{rendered}");
    assert!(rendered.contains("1234"), "{rendered}");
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
