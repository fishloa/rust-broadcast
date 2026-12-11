use super::*;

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
