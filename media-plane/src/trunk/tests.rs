mod tests {
    use crate::trunk::*;

    use std::sync::mpsc;
    use std::thread;
    use test_harness::values::timescale;
    use transmux::pipeline::{CodecConfig, DataCarriage, DataIdentity};

    /// An opaque `TrackSpec` for track-set tests — mirrors `ingress`'s own
    /// identically-named test helper (same shape, so a track built here and
    /// one built there compare equal field-for-field for any given
    /// `track_id`).
    fn opaque_track(track_id: TrackId) -> TrackSpec {
        TrackSpec::new(
            track_id,
            timescale(90_000),
            CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x06,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                },
            },
        )
    }

    struct CountingWake(AtomicUsize);

    impl std::task::Wake for CountingWake {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn counting_waker() -> (Arc<CountingWake>, std::task::Waker) {
        let counter = Arc::new(CountingWake(AtomicUsize::new(0)));
        let waker = std::task::Waker::from(Arc::clone(&counter));
        (counter, waker)
    }

    const MANY_WAITERS: usize = 1000;

    /// #2523: the waiter cap is independent of `part_capacity`, so far more
    /// registrations than the part ring holds all succeed and all wake on the
    /// next publish.
    #[test]
    fn many_listen_waiters_beyond_part_capacity_all_wake_on_publish() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        let (wakes, waker) = counting_waker();
        let mut cx = Context::from_waker(&waker);

        let mut listeners: Vec<ProgressListener> = (0..MANY_WAITERS)
            .map(|_| trunk.listen().expect("no waiter may be refused"))
            .collect();
        assert_eq!(trunk.waiter_count(), MANY_WAITERS);
        for listener in &mut listeners {
            assert!(Pin::new(listener).poll(&mut cx).is_pending());
        }

        writer.publish_part(part_entry(1, 1, 0));

        assert_eq!(wakes.0.load(Ordering::SeqCst), MANY_WAITERS);
        for listener in &mut listeners {
            assert!(Pin::new(listener).poll(&mut cx).is_ready());
        }
    }

    /// A woken slot-freed waiter that answers without taking the slot hands
    /// the wake to the next parked one, so one freed slot drains every parked
    /// waiter instead of stranding all but the first.
    #[test]
    fn woken_slot_freed_waiter_hands_the_wake_to_the_next() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(4))
                .with_waiter_capacity(nz(1)),
        );
        let held = trunk.listen().expect("the sole slot");
        let (wakes, waker) = counting_waker();
        let mut cx = Context::from_waker(&waker);
        let mut parked: Vec<SlotFreedFuture> = (0..MANY_WAITERS)
            .map(|_| trunk.waiter_slot_freed().expect("slot is held"))
            .collect();
        for parked in &mut parked {
            assert!(Pin::new(parked).poll(&mut cx).is_pending());
        }

        drop(held);
        let mut answered = 0;
        while answered < MANY_WAITERS {
            assert_eq!(wakes.0.load(Ordering::SeqCst), answered + 1);
            let mut next = parked.remove(0);
            assert!(Pin::new(&mut next).poll(&mut cx).is_ready());
            drop(next);
            answered += 1;
        }
    }

    /// #2524: an idle `SampleCursor::next` parks without taking the trunk
    /// lock and is woken by a sample publish.
    #[test]
    fn idle_cursor_next_takes_no_lock_and_wakes_on_sample() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        let mut cursor = trunk.subscribe();
        let (wakes, waker) = counting_waker();
        let mut cx = Context::from_waker(&waker);

        let mut next = Box::pin(cursor.next());
        assert!(next.as_mut().poll(&mut cx).is_pending());
        let locks_when_parked = trunk.lock_takes.load(Ordering::SeqCst);

        thread::sleep(Duration::from_millis(100));
        assert_eq!(trunk.lock_takes.load(Ordering::SeqCst), locks_when_parked);
        assert_eq!(wakes.0.load(Ordering::SeqCst), 0);

        writer.publish(TrackId::new(1), RetentionClass::Timed, sample(7, 4));
        assert_eq!(wakes.0.load(Ordering::SeqCst), 1);
        match next.as_mut().poll(&mut cx) {
            Poll::Ready(item) => assert!(timed_data(&item).is_some()),
            Poll::Pending => panic!("woken cursor must yield the sample"),
        }
    }

    /// `NonZeroUsize` from a literal capacity, for readability at the ~30
    /// `TrunkConfig` call sites below. Panicking on `0` here is correct
    /// and is *not* the behaviour the deleted `zero_*_capacity_panics` tests
    /// asserted: this is a test helper rejecting a typo in test source, not
    /// the library accepting then rejecting a zero at run time — the library
    /// can no longer be handed one at all.
    use test_harness::values::nz;
    fn sample(byte: u8, len: usize) -> Sample {
        Sample::new(Bytes::from(vec![byte; len]), Some(0), Some(0), None, true)
            .expect("valid timing")
    }

    fn timed_data(item: &SampleCursorItem) -> Option<(TrackId, &Sample)> {
        match item {
            SampleCursorItem::Timed { track_id, sample } => Some((*track_id, sample)),
            _ => None,
        }
    }

    fn segment_entry(byte: u8, seq: u32) -> SegmentEntry {
        SegmentEntry::new(
            Bytes::from(vec![byte; 16]),
            SegmentSeq::new(seq),
            Duration::from_secs(2),
            stage::Instant::from_nanos(u64::from(seq) * 2_000_000_000),
            false,
        )
    }

    /// #1188 overflow behaviour: at `u32::MAX` the resumption point
    /// saturates (it can never wrap to a number that would re-pass the
    /// monotonic guard), and a further segment is rejected, not accepted
    /// with a wrapped or duplicate number.
    #[test]
    fn segment_sequence_at_u32_max_saturates_and_rejects_the_next() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        writer.publish_segment(segment_entry(1, u32::MAX)).unwrap();
        let max = SegmentSeq::new(u32::MAX);
        assert_eq!(writer.next_sequence_number(), max);
        assert_eq!(max.checked_next(), None);
        assert_eq!(
            writer
                .publish_segment(segment_entry(2, u32::MAX))
                .unwrap_err(),
            NonMonotonicSequenceNumber {
                attempted: max,
                last_published: Some(max),
            }
        );
        // A wrapped number is also refused.
        assert!(matches!(
            writer.publish_segment(segment_entry(3, 0)),
            Err(NonMonotonicSequenceNumber { .. })
        ));
        assert_eq!(trunk.last_closed_segment(), Some(max));
    }

    fn segment_data(item: &SegmentCursorItem) -> Option<&SegmentEntry> {
        match item {
            SegmentCursorItem::Segment(entry) => Some(entry),
            _ => None,
        }
    }

    /// Drains up to `n` items from `cursor`, stopping early if `poll`
    /// returns `None` — see [`drain`]'s doc for why this is bounded rather
    /// than looping until `None`.
    fn drain_segments(cursor: &mut SegmentCursor, n: usize) -> Vec<SegmentCursorItem> {
        let mut out = Vec::new();
        for _ in 0..n {
            match cursor.poll() {
                Some(item) => out.push(item),
                None => break,
            }
        }
        out
    }

    /// Drains up to `n` items from `cursor`, stopping early if `poll`
    /// returns `None` — a bounded collection loop so a mutation that never
    /// advances `*_consumed` (and would otherwise re-yield the same item
    /// forever) fails the test's length/content assertions instead of
    /// hanging it.
    fn drain(cursor: &mut SampleCursor, n: usize) -> Vec<SampleCursorItem> {
        let mut out = Vec::new();
        for _ in 0..n {
            match cursor.poll() {
                Some(item) => out.push(item),
                None => break,
            }
        }
        out
    }

    // --- 1. multiple cursors, every sample, in order, no dup/no loss -----

    /// MUTATION VERIFIED: removing `self.timed_consumed += 1;` from the
    /// `Timed`-data return arm of `SampleCursor::poll` (so the same ring
    /// index is re-read every call) makes this test fail — `drain` still
    /// returns exactly 5 items (poll never runs out), but they are five
    /// copies of the first published sample (`byte = 0`) instead of the
    /// distinct sequence `0..5`, so the `assert_eq!` on the reconstructed
    /// byte sequence fails with a mismatch at index 1. Recompiled and
    /// re-run to confirm the failure, then reverted.
    #[test]
    fn multiple_cursors_see_every_sample_in_order_with_no_dup_or_loss() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(100))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut c1 = trunk.subscribe();
        let mut c2 = trunk.subscribe();
        let mut c3 = trunk.subscribe();
        let writer = trunk.writer().unwrap();

        for i in 0u8..5 {
            writer.publish(TrackId::new(7), RetentionClass::Timed, sample(i, 16));
        }

        for cursor in [&mut c1, &mut c2, &mut c3] {
            let items = drain(cursor, 5);
            assert_eq!(items.len(), 5, "each cursor must see exactly 5 samples");
            let bytes: Vec<u8> = items
                .iter()
                .map(|item| timed_data(item).unwrap().1.data[0])
                .collect();
            assert_eq!(bytes, vec![0, 1, 2, 3, 4], "must be in publish order");
            assert!(cursor.poll().is_none(), "no extra/duplicated items");
        }
    }

    // --- poison recovery (issue #1134): every lock site survives a panic ---

    /// One consumer panicking while it holds the trunk's state lock must not
    /// turn every later writer/reader call — including a cursor's `Drop` —
    /// into a panic. Poisons the mutex for real (a thread panics holding the
    /// guard), then drives every public entry point and asserts literal
    /// results. Bite-check: reverting `lock_state` to
    /// `.lock().expect("poisoned")` makes the first call after the poisoning
    /// panic.
    #[test]
    fn every_entry_point_survives_a_poisoned_state_lock() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut samples = trunk.subscribe();
        let mut segments = trunk.subscribe_segments();
        let mut events = trunk.subscribe_events();
        let writer = trunk.writer().unwrap();
        let segment_writer = trunk.segment_writer().unwrap();

        let t2 = Arc::clone(&trunk);
        let poisoner = thread::spawn(move || {
            let _guard = t2.lock_state();
            panic!("deliberately poisoning the trunk state lock");
        });
        assert!(
            poisoner.join().is_err(),
            "poisoner thread must have panicked"
        );
        assert!(
            trunk.state.try_lock().is_some(),
            "precondition: the lock is free (and, being parking_lot, unpoisoned) after the holder unwound"
        );

        writer.publish(TrackId::new(7), RetentionClass::Timed, sample(5, 4));
        match samples.poll() {
            Some(SampleCursorItem::Timed { track_id, sample }) => {
                assert_eq!(track_id, TrackId::new(7));
                assert_eq!(sample.data.as_ref(), &[5u8; 4]);
            }
            other => panic!("expected the published sample, got {other:?}"),
        }
        segment_writer.publish_segment(segment_entry(9, 1)).unwrap();
        assert_eq!(trunk.last_closed_segment(), Some(SegmentSeq::new(1)));
        match segments.poll() {
            Some(SegmentCursorItem::Segment(e)) => {
                assert_eq!(e.sequence_number, SegmentSeq::new(1))
            }
            other => panic!("expected segment 1, got {other:?}"),
        }
        segment_writer.publish_part(part_entry(3, 2, 0));
        assert_eq!(
            trunk
                .part_bytes(SegmentSeq::new(2), PartIndex::new(0))
                .unwrap()
                .as_ref(),
            &[3u8; 8]
        );
        writer.publish_event(
            basic_event(4),
            EventAnchor::Media(MediaTime::from_90khz_ticks(10)),
        );
        assert!(matches!(events.poll(), Some(EventCursorItem::Event(_))));
        assert_eq!(
            trunk
                .events_between(
                    MediaTime::from_90khz_ticks(0),
                    MediaTime::from_90khz_ticks(20)
                )
                .len(),
            1
        );
        // Drop paths take the lock too and must not panic.
        drop(samples);
        drop(segments);
        drop(events);
        drop(writer);
        drop(segment_writer);
        assert!(
            trunk.writer().is_some(),
            "slot released by Drop under poison"
        );
    }

    // --- 2. slow reader lags, writer completes regardless -----------------

    /// MUTATION VERIFIED: changing `ClassLog::push`'s eviction condition from
    /// `self.entries.len() == self.capacity` to `false` (i.e. disabling
    /// eviction, simulating a writer that would instead have to wait/reject
    /// once "full") makes `trunk.timed_len()` grow to 1024 instead of
    /// staying at the configured cap of 4, and the lag report's `skipped`
    /// reads back as `0` (base never advances), not `1020`. Recompiled and
    /// re-run to confirm the failure, then reverted.
    #[test]
    fn slow_reader_lags_but_writer_completes_regardless() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut slow = trunk.subscribe();
        let writer = trunk.writer().unwrap();

        // The slow reader never polls while 1024 samples are published —
        // there is no wait-for-reader code path in `publish` for this loop
        // to block on (see `TrunkWriter`'s docs), so this simply completes.
        // A single thread is sufficient to demonstrate this: the absence of
        // a blocking path is a structural property of `publish`, not a race
        // that needs real concurrency to expose (`crate::byte_tap`'s
        // equivalent test uses the same reasoning).
        for i in 0u8..=255u8 {
            for _ in 0..4 {
                writer.publish(TrackId::new(1), RetentionClass::Timed, sample(i, 8));
            }
        }
        // 256 * 4 = 1024 published; ring capacity is 4.
        assert_eq!(
            trunk.timed_len(),
            4,
            "writer unblocked: ring stayed bounded"
        );

        let first = slow.poll().unwrap();
        assert!(
            matches!(first, SampleCursorItem::Lagged { skipped: 1020 }),
            "expected Lagged{{skipped: 1020}}, got {first:?}"
        );
    }

    // --- 3. lag reports an accurate skipped count -------------------------

    /// MUTATION VERIFIED: changing the `skipped` computation in
    /// `SampleCursor::poll`'s `Timed`-lag branch from
    /// `state.timed.base - self.timed_consumed` to
    /// `state.timed.base - self.timed_consumed + 1` makes this test fail:
    /// expected `skipped: 6`, got `skipped: 7`. Recompiled and re-run to
    /// confirm the failure, then reverted.
    #[test]
    fn lag_is_reported_with_an_accurate_skipped_count() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(3))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut cursor = trunk.subscribe();
        let writer = trunk.writer().unwrap();

        // Capacity 3, publish 9: 6 evicted before the cursor ever reads.
        for i in 0u8..9 {
            writer.publish(TrackId::new(2), RetentionClass::Timed, sample(i, 4));
        }

        let first = cursor.poll().unwrap();
        assert!(
            matches!(first, SampleCursorItem::Lagged { skipped: 6 }),
            "expected Lagged{{skipped: 6}}, got {first:?}"
        );

        // The remaining 3 (bytes 6,7,8) must still be readable, in order.
        let items = drain(&mut cursor, 3);
        let bytes: Vec<u8> = items
            .iter()
            .map(|item| timed_data(item).unwrap().1.data[0])
            .collect();
        assert_eq!(bytes, vec![6, 7, 8]);
        assert!(cursor.poll().is_none());
    }

    // --- 4. Sparse loss reports Degraded, distinct from Timed's Lagged ----

    /// MUTATION VERIFIED: changing the `Sparse`-lag branch of
    /// `SampleCursor::poll` to also return `SampleCursorItem::Lagged` (i.e.
    /// collapsing the two variants) makes the
    /// `matches!(item, SampleCursorItem::Degraded { .. })` assertion below
    /// fail — the item is a `Lagged` instead. Recompiled and re-run to
    /// confirm the failure, then reverted.
    #[test]
    fn sparse_reader_loses_data_reports_degraded_distinguishable_from_timed_lagged() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(2))
                .with_sparse_capacity(nz(2))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut cursor = trunk.subscribe();
        let writer = trunk.writer().unwrap();

        // Overflow the Timed ring (cap 2) with 5 publishes: ordinary loss.
        for i in 0u8..5 {
            writer.publish(TrackId::new(3), RetentionClass::Timed, sample(i, 4));
        }
        // Overflow the Sparse ring (cap 2) with 4 publishes: escalated loss.
        for i in 0u8..4 {
            writer.publish(TrackId::new(9), RetentionClass::Sparse, sample(100 + i, 4));
        }

        let timed_loss = cursor.poll().unwrap();
        assert!(
            matches!(timed_loss, SampleCursorItem::Lagged { skipped: 3 }),
            "expected ordinary Lagged{{skipped: 3}} for the Timed ring, got {timed_loss:?}"
        );

        let sparse_loss = cursor.poll().unwrap();
        assert!(
            matches!(sparse_loss, SampleCursorItem::Degraded { skipped: 2 }),
            "expected escalated Degraded{{skipped: 2}} for the Sparse ring, got {sparse_loss:?}"
        );
        assert_ne!(
            core::mem::discriminant(&timed_loss),
            core::mem::discriminant(&sparse_loss),
            "Lagged and Degraded must be distinct variants, not merely different field values"
        );
    }

    // --- 5. the ring is bounded: flooding cannot grow memory unboundedly --

    /// MUTATION VERIFIED: removing the eviction check in `ClassLog::push`
    /// (replacing `if self.entries.len() == self.capacity { .. }` with a
    /// no-op) makes `trunk.timed_len()`/`trunk.sparse_len()` grow well past
    /// the configured caps (`4`/`3`) instead of staying bounded — the
    /// assertions inside the flood loop below fail on the first
    /// over-capacity iteration. Recompiled and re-run to confirm the
    /// failure, then reverted.
    #[test]
    fn ring_is_bounded_under_flood_on_both_classes() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(3))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();

        for i in 0u32..50_000 {
            writer.publish(
                TrackId::new(5),
                RetentionClass::Timed,
                sample((i % 256) as u8, 2),
            );
            assert!(
                trunk.timed_len() <= 4,
                "Timed ring exceeded its cap mid-flood"
            );
            if i % 7 == 0 {
                writer.publish(
                    TrackId::new(6),
                    RetentionClass::Sparse,
                    sample((i % 256) as u8, 2),
                );
                assert!(
                    trunk.sparse_len() <= 3,
                    "Sparse ring exceeded its cap mid-flood"
                );
            }
        }
        assert_eq!(trunk.timed_len(), 4);
        assert_eq!(trunk.sparse_len(), 3);
    }

    // --- 5b. subscribe_from_backlog: exact replay + Lagged on overwrite ---

    /// [`Trunk::subscribe_from_backlog`]'s core promise: a cursor subscribed
    /// *after* samples have already landed in both rings still sees them,
    /// exactly (in order, no dup), for each retention class independently —
    /// the property issue #808's `ProgramSegmenter` fix depends on.
    ///
    /// MUTATION VERIFIED: changing `subscribe_from_backlog`'s
    /// `timed_consumed: state.timed.base` to
    /// `timed_consumed: state.timed.published` (i.e. accidentally reusing
    /// `subscribe`'s live-tail initialisation) makes this test's
    /// `assert_eq!(timed_bytes, vec![10, 11, 12])` fail: `drain` returns an
    /// empty `Vec` (actual) instead of the expected `[10, 11, 12]`, because
    /// `timed_consumed` now equals `published` — every published entry
    /// already counts as "consumed" the instant the cursor is created, so
    /// `poll` immediately returns `None` instead of replaying the resident
    /// backlog. Recompiled and re-run to confirm this exact failure, then
    /// reverted.
    #[test]
    fn subscribe_from_backlog_replays_exact_resident_entries_both_classes() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(100))
                .with_sparse_capacity(nz(100))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();

        // Published *before* the cursor exists — subscribe() would never see
        // any of this; subscribe_from_backlog() must replay all of it, since
        // ring capacity (100) is nowhere near exhausted.
        for i in 10u8..13 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample(i, 4));
        }
        for i in 20u8..22 {
            writer.publish(TrackId::new(2), RetentionClass::Sparse, sample(i, 4));
        }

        let mut cursor = trunk.subscribe_from_backlog();

        // Merge order (module docs): pending lag reports first (none here),
        // then Sparse data, then Timed data.
        let sparse_items = drain(&mut cursor, 2);
        let sparse_bytes: Vec<u8> = sparse_items
            .iter()
            .map(|item| match item {
                SampleCursorItem::Sparse { sample, .. } => sample.data[0],
                other => panic!("expected Sparse, got {other:?}"),
            })
            .collect();
        assert_eq!(sparse_bytes, vec![20, 21], "exact resident Sparse backlog");

        let timed_items = drain(&mut cursor, 3);
        let timed_bytes: Vec<u8> = timed_items
            .iter()
            .map(|item| timed_data(item).unwrap().1.data[0])
            .collect();
        assert_eq!(
            timed_bytes,
            vec![10, 11, 12],
            "exact resident Timed backlog"
        );

        assert!(
            cursor.poll().is_none(),
            "no extra items beyond the resident backlog"
        );

        // New samples published after subscribing still flow through
        // normally, proving this cursor is a real live cursor afterwards,
        // not a one-shot snapshot.
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample(99, 4));
        let live = cursor.poll().unwrap();
        assert_eq!(timed_data(&live).unwrap().1.data[0], 99);
    }

    /// When the backlog a [`Trunk::subscribe_from_backlog`] cursor would
    /// have replayed has *already* been evicted by ring capacity before the
    /// subscribe call, this cursor must behave exactly like an ordinary
    /// [`Trunk::subscribe`] cursor from that point on: report the loss
    /// in-band as `Lagged`/`Degraded`, never silently skip it.
    ///
    /// MUTATION VERIFIED: changing `subscribe_from_backlog`'s
    /// `timed_consumed: state.timed.base` to `timed_consumed: 0` (simulating
    /// "replay from the beginning of time" rather than "replay what the ring
    /// still holds", anchoring at the wrong reference point) makes this
    /// test's `assert!(matches!(first, SampleCursorItem::Lagged { skipped: 6
    /// }))` fail: actual `Lagged { skipped: 12 }` (`12 - 0`, counting the 6
    /// entries already evicted *before* this cursor even subscribed as if
    /// they were its own loss) instead of the expected `Lagged { skipped: 6
    /// }` (`12 - 6`, only the 6 evictions that happened *after* this cursor
    /// subscribed). Recompiled and re-run to confirm this exact failure,
    /// then reverted.
    /// A cursor that falls behind names the span of media it lost: from the
    /// end of the last sample it was handed to the start of the oldest one the
    /// ring still holds.
    #[test]
    fn a_lagged_cursor_reports_the_span_of_media_it_lost() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(2))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(4))
                .with_part_capacity(nz(4)),
        );
        let writer = trunk.writer().unwrap();
        // Two samples at 1 kHz, 100 ticks each: pts 0 and 100.
        writer.set_tracks(vec![TrackSpec::new(
            TrackId::new(1),
            broadcast_core::timescale::Timescale::try_new(1_000).expect("1 kHz"),
            CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x06,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                },
            },
        )]);
        let mut cursor = trunk.subscribe();
        writer.publish(
            TrackId::new(1),
            RetentionClass::Timed,
            timed_sample(0, 100, 1),
        );
        let first = cursor.poll().expect("the first sample");
        assert!(matches!(first, SampleCursorItem::Timed { .. }));
        // Publish three more; capacity 2 evicts the two the cursor has not read.
        for pts in [100, 200, 300] {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                timed_sample(pts, 100, 1),
            );
        }
        let lagged = cursor.poll().expect("the loss");
        assert!(matches!(lagged, SampleCursorItem::Lagged { .. }));
        let reports = cursor.take_damage();
        assert_eq!(reports.len(), 1, "{reports:?}");
        let span = reports[0].location().media_time().expect("a span");
        assert_eq!(span.start(), 100, "from the end of the last sample read");
        assert_eq!(span.end(), 200, "to the oldest one still resident");
        assert_eq!(span.timescale().get(), 1_000);
        assert!(cursor.take_damage().is_empty(), "reported once");
    }

    fn timed_sample(pts: i64, duration: u32, tag: u8) -> Sample {
        let mut sample = sample(tag, 4);
        sample.timing = Some(transmux::ir::SampleTiming::timed_with_duration(
            pts, pts, duration,
        ));
        sample
    }

    /// Every lag item converts to the one damage report, and the data and
    /// marker items convert to none: a host counting losses needs one channel
    /// and one vocabulary.
    #[test]
    fn every_lag_item_states_the_report_it_stands_for() {
        use broadcast_core::damage::{DamageKind, Severity};
        let cases = [
            SampleCursorItem::Lagged { skipped: 6 },
            SampleCursorItem::Degraded { skipped: 2 },
            SampleCursorItem::HandoversLagged { skipped: 1 },
            SampleCursorItem::TracksLagged {
                skipped: 3,
                generation: 1,
                tracks: Arc::from(Vec::new()),
            },
        ];
        for item in &cases {
            let damage = item.damage().expect("a lag states a loss");
            assert_eq!(damage.kind(), DamageKind::MediaUnitDropped);
            assert_eq!(damage.severity(), Severity::Degraded);
            assert!(!damage.what().is_empty());
        }
        assert!(SampleCursorItem::Discontinuity.damage().is_none());
        assert!(
            SampleCursorItem::Timed {
                track_id: TrackId::new(1),
                sample: sample(0, 4),
            }
            .damage()
            .is_none()
        );
    }

    /// The segment cursor's loss items convert too, and a delivered segment or
    /// a terminated pin does not.
    #[test]
    fn every_segment_loss_item_states_the_report_it_stands_for() {
        use broadcast_core::damage::DamageKind;
        assert_eq!(
            SegmentCursorItem::Lagged { skipped: 2 }
                .damage()
                .expect("a lag is a loss")
                .kind(),
            DamageKind::MediaUnitDropped
        );
        assert_eq!(
            SegmentCursorItem::Gap { skipped: 4 }
                .damage()
                .expect("an archive gap is a loss")
                .what(),
            "trunk archive pin"
        );
        assert!(SegmentCursorItem::Terminated.damage().is_none());
    }

    #[test]
    fn subscribe_from_backlog_reports_lagged_when_backlog_already_overwritten() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(3))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();

        // Capacity 3, publish 9: only bytes 6,7,8 remain resident; 0..6 are
        // already gone by the time subscribe_from_backlog is called — this
        // cursor must NOT report those 6 as its own loss (they were never
        // its backlog to miss), which is exactly why it anchors at `base`
        // (6), not `0`.
        for i in 0u8..9 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample(i, 4));
        }
        let mut cursor = trunk.subscribe_from_backlog();

        // Publish 6 more before this cursor ever polls — the ring is
        // already full (capacity 3), so each push evicts exactly one
        // resident entry, advancing `base` from 6 to 12. This IS loss this
        // cursor is responsible for (it subscribed to a live cursor at 6,
        // then fell behind by 6 before its first poll).
        for i in 9u8..15 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample(i, 4));
        }

        let first = cursor.poll().unwrap();
        assert!(
            matches!(first, SampleCursorItem::Lagged { skipped: 6 }),
            "expected Lagged{{skipped: 6}}, got {first:?}"
        );

        // The remaining resident 3 (bytes 12,13,14) must still be readable.
        let items = drain(&mut cursor, 3);
        let bytes: Vec<u8> = items
            .iter()
            .map(|item| timed_data(item).unwrap().1.data[0])
            .collect();
        assert_eq!(bytes, vec![12, 13, 14]);
        assert!(cursor.poll().is_none());
    }

    // --- 6. payload sharing: Bytes::as_ptr() identity, not equality -------

    /// MUTATION VERIFIED: replacing `sample.clone()` in both of
    /// `SampleCursor::poll`'s data-return arms with a hand-rolled copy
    /// (`Sample::new(Bytes::copy_from_slice(sample.data.as_ref()), ...)`,
    /// preserving every field's *value* so content-equality would still
    /// hold) makes this test's pointer-identity assertion fail — with the
    /// mutation, `p1 == p2` is `false` (two distinct heap allocations with
    /// equal contents), whereas the unmutated `clone()` path yields
    /// `p1 == p2 == p3`. This is precisely the distinction a
    /// content-equality assertion would have missed. Recompiled and re-run
    /// to confirm the failure, then reverted.
    #[test]
    fn payload_is_shared_not_copied_across_cursors() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut c1 = trunk.subscribe();
        let mut c2 = trunk.subscribe();
        let mut c3 = trunk.subscribe();
        let writer = trunk.writer().unwrap();

        writer.publish(TrackId::new(4), RetentionClass::Timed, sample(0xAB, 65536));

        let i1 = c1.poll().unwrap();
        let i2 = c2.poll().unwrap();
        let i3 = c3.poll().unwrap();
        let p1 = timed_data(&i1).unwrap().1.data.as_ptr();
        let p2 = timed_data(&i2).unwrap().1.data.as_ptr();
        let p3 = timed_data(&i3).unwrap().1.data.as_ptr();

        assert_eq!(
            p1, p2,
            "cursor 2's payload must be the SAME allocation as cursor 1's"
        );
        assert_eq!(
            p2, p3,
            "cursor 3's payload must be the SAME allocation as cursor 1's"
        );
        // Not just equal contents (that would also pass for two independent
        // 64KiB copies) — the ptr comparison above is the real assertion;
        // this just confirms the payload wasn't corrupted in the process.
        assert_eq!(timed_data(&i1).unwrap().1.data.len(), 65536);
    }

    // --- Construction invariants -------------------------------------------
    //
    // The five `zero_*_capacity_panics` tests that used to live here are
    // deliberately GONE, not merely disabled: every `TrunkConfig` capacity is
    // now a `NonZeroUsize`, so a zero capacity is unrepresentable rather than
    // rejected at run time, and `Trunk::new` no longer has (or needs) the
    // `assert!`s they pinned. A test asserting a panic that can no longer
    // occur would not compile against the new signature anyway, and keeping a
    // rewritten version would only be asserting that `NonZeroUsize::new(0)`
    // returns `None` — a property of the standard library, not of this crate.

    #[test]
    fn second_writer_is_refused() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let _first = trunk.writer().unwrap();
        assert!(
            trunk.writer().is_none(),
            "a Trunk has exactly one sample/event writer"
        );
    }

    // --- W1. the SegmentWriter half of the split is single-take too, ------
    // --- independently of TrunkWriter ---------------------------------------

    /// MUTATION VERIFIED: replacing `Trunk::segment_writer`'s
    /// `compare_exchange` call with an unconditional `Some(SegmentWriter {
    /// .. })` (i.e. reintroducing "anyone can take it, any number of times")
    /// makes this test's `assert!(trunk.segment_writer().is_none(), ..)`
    /// fail — the second call succeeds instead of being refused. Recompiled
    /// and re-run to confirm the failure, then reverted.
    #[test]
    fn second_segment_writer_is_refused() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let _first = trunk.segment_writer().unwrap();
        assert!(
            trunk.segment_writer().is_none(),
            "a Trunk has exactly one segment/part writer"
        );
    }

    // --- W2. THE GAP THIS STEP CLOSES: a sample/event writer and a --------
    // --- segment/part writer can be held AT THE SAME TIME -------------------

    /// This is the property that was **structurally impossible** before this
    /// step: `Trunk::writer()` and a hypothetical segment-writing capability
    /// shared one `AtomicBool`, so whichever component (the ingest driver)
    /// took the one writer made it impossible for anything else (a
    /// segmenter) to ever publish a segment or a part.
    ///
    /// MUTATION VERIFIED: changing `Trunk::segment_writer` to gate on
    /// `self.writer_taken` instead of its own `self.segment_writer_taken`
    /// (i.e. reintroducing the single-shared-flag bug this step fixes) makes
    /// this test's `let segments = trunk.segment_writer().unwrap();` line
    /// panic — `segment_writer()` returns `None` because the sample/event
    /// writer taken just above already flipped the shared flag. Recompiled
    /// and re-run to confirm the failure, then reverted.
    #[test]
    fn sample_and_segment_writers_can_be_held_simultaneously() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let samples = trunk.writer().unwrap();
        let segments = trunk.segment_writer().expect(
            "the segment/part writer must still be takeable while the sample/event writer is held",
        );

        // Both are simultaneously live and independently usable — not merely
        // both `Some` a moment apart.
        samples.publish(TrackId::new(1), RetentionClass::Timed, sample(1, 4));
        segments.publish_segment(segment_entry(1, 1)).unwrap();
        assert_eq!(trunk.timed_len(), 1);
        assert_eq!(trunk.segment_len(), 1);
    }

    // --- W3. THE SEGMENTER-SHAPED, END-TO-END PROPERTY: a segmenter reads --
    // --- samples through its own cursor and publishes the segment/part it --
    // --- derives from them through the OTHER writer — unreachable before ---
    // --- this step, since there was only one writer for the whole Trunk ----

    /// The load-bearing test for this step: models exactly the component the
    /// gap analysis found could not exist — a segmenter that holds a
    /// [`SampleCursor`] (to read the samples it segments) *and* a
    /// [`SegmentWriter`] (to publish what it produces) at the same time,
    /// distinct from the ingest driver's own [`TrunkWriter`].
    ///
    /// MUTATION VERIFIED: commenting out `state.segments.log.push(entry);` in
    /// `SegmentWriter::publish_segment` (simulating "the moved method is a
    /// stub that does not actually reach the ring") makes this test's
    /// `let got = seg_cursor.poll().expect(..)` panic — nothing was ever
    /// pushed, so the segment log stays empty and the cursor has nothing to
    /// return. Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn segmenter_holds_sample_cursor_and_segment_writer_at_once() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );

        // The ingest driver's own handle — a different component, a
        // different ring group.
        let ingest = trunk.writer().unwrap();
        // The segmenter's read side (its own SampleCursor) and write side
        // (the SegmentWriter) — held together, which is exactly what the
        // single-writer-per-Trunk model made impossible.
        let mut samples = trunk.subscribe();
        let segmenter = trunk.segment_writer().expect(
            "a segmenter must be able to take the segment/part writer \
                     while the ingest driver still holds the sample/event writer",
        );
        // `subscribe_segments` only sees entries published *after* this call
        // (exactly `Trunk::subscribe`'s "starts from now" contract) — taken
        // up front so the read-back below has something to see.
        let mut seg_cursor = trunk.subscribe_segments();

        for i in 0u8..3 {
            ingest.publish(TrackId::new(1), RetentionClass::Timed, sample(i, 4));
        }

        // The segmenter consumes exactly the samples it is about to derive
        // a segment from.
        let mut muxed = Vec::new();
        for _ in 0..3 {
            match samples.poll() {
                Some(SampleCursorItem::Timed { sample, .. }) => {
                    muxed.push(sample.data[0]);
                }
                other => panic!("expected a Timed sample, got {other:?}"),
            }
        }
        assert_eq!(muxed, vec![0, 1, 2]);

        // ...then publishes the segment (and one live part of it) derived
        // from exactly those samples — through the OTHER writer.
        segmenter.publish_part(part_entry(0xAB, 1, 0));
        segmenter.publish_segment(segment_entry(0xAA, 1)).unwrap();

        // Read both back through the segment/part log's own query surface —
        // proving the publish actually reached the shared Trunk, not just a
        // private buffer inside the segmenter.
        let got = seg_cursor
            .poll()
            .expect("the segmenter's published segment must be visible");
        assert_eq!(
            segment_data(&got).unwrap().sequence_number,
            SegmentSeq::new(1)
        );
        assert_eq!(
            trunk.part_bytes(SegmentSeq::new(1), PartIndex::new(0)),
            Some(Bytes::from(vec![0xAB; 8])),
            "the segmenter's published part must be individually addressable too"
        );
    }

    #[test]
    fn subscribe_starts_from_now_not_from_history() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample(1, 4));
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample(2, 4));

        // Subscribing after two publishes must not see either of them.
        let mut cursor = trunk.subscribe();
        assert!(cursor.poll().is_none());

        writer.publish(TrackId::new(1), RetentionClass::Timed, sample(3, 4));
        let item = cursor.poll().unwrap();
        assert_eq!(timed_data(&item).unwrap().1.data[0], 3);
    }

    // ===================== segment log ====================================

    // --- S1. multiple cursors, every segment, in order, no dup/no loss ----

    /// MUTATION VERIFIED: removing the `self.consumed += 1;` from the
    /// non-pinning data-return arm of `SegmentCursor::poll` (so the same
    /// ring index is re-read every call) makes this test fail exactly like
    /// `SampleCursor::poll`'s equivalent mutation: `drain_segments` still
    /// returns 5 items, but all 5 are the first published segment
    /// (`sequence_number == 1`) instead of the distinct sequence `1..=5`, so
    /// the `assert_eq!` on the reconstructed sequence-number list fails at
    /// index 1. Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn multiple_segment_cursors_see_every_segment_in_order_with_no_dup_or_loss() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(100))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut c1 = trunk.subscribe_segments();
        let mut c2 = trunk.subscribe_segments();
        let mut c3 = trunk.subscribe_segments();
        let writer = trunk.segment_writer().unwrap();

        for i in 0u32..5 {
            writer
                .publish_segment(segment_entry(i as u8, i + 1))
                .unwrap();
        }

        for cursor in [&mut c1, &mut c2, &mut c3] {
            let items = drain_segments(cursor, 5);
            assert_eq!(items.len(), 5, "each cursor must see exactly 5 segments");
            let seqs: Vec<SegmentSeq> = items
                .iter()
                .map(|item| segment_data(item).unwrap().sequence_number)
                .collect();
            assert_eq!(
                seqs,
                [1, 2, 3, 4, 5].map(SegmentSeq::new),
                "must be in playlist order"
            );
            assert!(cursor.poll().is_none(), "no extra/duplicated items");
        }
    }

    // --- S2. a non-pinning slow reader lags; writer completes regardless --

    /// MUTATION VERIFIED: changing `SegmentLog::push`'s eviction condition
    /// from `self.entries.len() == self.capacity` to `false` (disabling
    /// eviction) makes `trunk.segment_len()` grow to 1024 instead of staying
    /// at the configured cap of 4, and the subsequent `Lagged` assertion
    /// fails because `base` never advanced (`skipped` reads back as `0`, not
    /// `1020`). Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn non_pinning_slow_segment_reader_lags_but_writer_completes_regardless() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut slow = trunk.subscribe_segments();
        let writer = trunk.segment_writer().unwrap();

        // The slow (non-pinning) reader never polls while 1024 segments are
        // published — there is no wait-for-reader path for a non-pinning
        // cursor, so this simply completes (same reasoning as
        // `slow_reader_lags_but_writer_completes_regardless`).
        for i in 0u32..1024 {
            writer
                .publish_segment(segment_entry((i % 256) as u8, i + 1))
                .unwrap();
        }
        assert_eq!(
            trunk.segment_len(),
            4,
            "writer unblocked: segment log stayed bounded"
        );

        let first = slow.poll().unwrap();
        assert!(
            matches!(first, SegmentCursorItem::Lagged { skipped: 1020 }),
            "expected Lagged{{skipped: 1020}}, got {first:?}"
        );
    }

    // --- S3. THE DVR PROPERTY: a pinning reader loses nothing while a ------
    // --- non-pinning sibling lags, and StallIngest is what makes it true --

    /// MUTATION VERIFIED: changing the `must_wait` computation in
    /// `SegmentWriter::publish_segment`'s `ArchiveOverrun::StallIngest` arm
    /// from `must_wait = true;` to `{}` (a no-op, i.e. treating
    /// `StallIngest` exactly like `Gap`) makes this test fail: the third
    /// `publish_segment` call no longer blocks, so the background-thread
    /// completion channel's `recv_timeout` at the "still blocked" checkpoint
    /// returns `Ok(())` instead of timing out, and the assertion that it
    /// timed out (`is_err()`) fails. Recompiled and re-run to confirm the
    /// failure, then reverted.
    #[test]
    fn pinning_reader_receives_every_segment_while_non_pinning_reader_lags() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(2))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut slow = trunk.subscribe_segments(); // non-pinning: will lag
        let mut archive = trunk.pin_segments(ArchiveOverrun::StallIngest); // pinning: must lose nothing
        let writer = Arc::new(trunk.segment_writer().unwrap());

        // Fill the segment log's capacity (2) without any eviction yet.
        writer.publish_segment(segment_entry(1, 1)).unwrap();
        writer.publish_segment(segment_entry(2, 2)).unwrap();

        // A third publish must evict the oldest (seq 1), which `archive`'s
        // pin has not yet consumed — with `StallIngest`, this call blocks.
        // Run it on a background thread (the same one `SegmentWriter`,
        // shared via `Arc` — this is the segment/part ring group's own
        // single-writer invariant, just called from a different thread) and
        // prove, via a completion channel, that it has NOT returned yet.
        let (done_tx, done_rx) = mpsc::channel();
        let blocked_writer = Arc::clone(&writer);
        let handle = thread::spawn(move || {
            blocked_writer.publish_segment(segment_entry(3, 3)).unwrap();
            done_tx.send(()).unwrap();
        });

        wait_until_stalled(&trunk, 1);
        assert!(
            done_rx.try_recv().is_err(),
            "publish_segment must still be blocked: archive has not consumed seq 1 yet"
        );

        // `archive` catches up: consuming seq 1 releases its pin on it,
        // which must wake and unblock the writer thread.
        let first = archive.poll().unwrap();
        assert_eq!(
            segment_data(&first).unwrap().sequence_number,
            SegmentSeq::new(1)
        );

        // HANG GUARD (issue #807): generous on purpose, same reasoning as
        // `retention.rs`'s `archive_overrun_stall_ingest_blocks_writer_until_driver_advances`
        // (the sibling proof of this same mechanism) -- the claim is "the
        // writer unblocks once the pin is drained", not "within N seconds".
        // The unblock is observed across a thread boundary, so a tight bound
        // measures the machine's scheduler, not this code.
        done_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("publish_segment must unblock once the pin advances");
        handle.join().unwrap();

        // `archive` receives every remaining segment with ZERO loss — no
        // `Gap`, no `Lagged` — proving the DVR property: pinning protected
        // it from the eviction that just happened.
        let second = archive.poll().unwrap();
        assert_eq!(
            segment_data(&second).unwrap().sequence_number,
            SegmentSeq::new(2)
        );
        let third = archive.poll().unwrap();
        assert_eq!(
            segment_data(&third).unwrap().sequence_number,
            SegmentSeq::new(3)
        );
        assert!(archive.poll().is_none());

        // Meanwhile `slow` (non-pinning, never polled) DID lag: exactly one
        // segment (seq 1) was evicted out from under it.
        let lag = slow.poll().unwrap();
        assert!(
            matches!(lag, SegmentCursorItem::Lagged { skipped: 1 }),
            "expected Lagged{{skipped: 1}}, got {lag:?}"
        );
        let remaining: Vec<SegmentSeq> = drain_segments(&mut slow, 2)
            .iter()
            .map(|item| segment_data(item).unwrap().sequence_number)
            .collect();
        assert_eq!(remaining, [2, 3].map(SegmentSeq::new));
    }

    // --- S4. pinning is bounded: an un-acking consumer cannot grow --------
    // --- memory without limit ----------------------------------------------

    /// MUTATION VERIFIED: removing the eviction check in `SegmentLog::push`
    /// (replacing `if self.entries.len() == self.capacity { .. }` with a
    /// no-op, exactly like the sample-ring equivalent mutation) makes
    /// `trunk.segment_len()` grow past the configured cap of `4` instead of
    /// staying bounded — the in-loop assertion below fails on the first
    /// over-capacity iteration. Recompiled and re-run to confirm the
    /// failure, then reverted.
    #[test]
    fn pinning_is_bounded_an_unacking_consumer_cannot_grow_memory_without_limit() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        // Default policy (`Gap`) pinning cursor that never polls at all —
        // the worst case for memory growth: a dead/wedged archive consumer.
        let _archive = trunk.pin_segments(ArchiveOverrun::Gap);
        let writer = trunk.segment_writer().unwrap();

        for i in 0u32..50_000 {
            writer
                .publish_segment(segment_entry((i % 256) as u8, i + 1))
                .unwrap();
            assert!(
                trunk.segment_len() <= 4,
                "segment log exceeded its cap mid-flood despite an un-acking pinning cursor"
            );
        }
        assert_eq!(trunk.segment_len(), 4);
    }

    // --- S5. ArchiveOverrun::Gap gaps and reports --------------------------

    /// MUTATION VERIFIED: changing the pinning branch of `SegmentCursor::poll`
    /// to report `SegmentCursorItem::Lagged` instead of `SegmentCursorItem::Gap`
    /// (collapsing the two, mirroring the sample path's Timed/Sparse
    /// mutation) makes the `matches!(item, SegmentCursorItem::Gap { .. })`
    /// assertion below fail — the item is a `Lagged` instead. Recompiled and
    /// re-run to confirm the failure, then reverted.
    #[test]
    fn archive_overrun_gap_evicts_and_reports_gap() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(2))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut archive = trunk.pin_segments(ArchiveOverrun::Gap);
        let writer = trunk.segment_writer().unwrap();

        // Publish 5 segments into a capacity-2 log without archive ever
        // polling: with `Gap`, eviction proceeds unconditionally, so this
        // never blocks.
        for i in 0u32..5 {
            writer
                .publish_segment(segment_entry(i as u8, i + 1))
                .unwrap();
        }
        assert_eq!(trunk.segment_len(), 2);

        let gap = archive.poll().unwrap();
        assert!(
            matches!(gap, SegmentCursorItem::Gap { skipped: 3 }),
            "expected Gap{{skipped: 3}}, got {gap:?}"
        );
        // The recording has a hole, but the stream survives: archive keeps
        // reading the segments that remain.
        let remaining: Vec<SegmentSeq> = drain_segments(&mut archive, 2)
            .iter()
            .map(|item| segment_data(item).unwrap().sequence_number)
            .collect();
        assert_eq!(remaining, [4, 5].map(SegmentSeq::new));
        assert!(archive.poll().is_none());
    }

    // --- S6. ArchiveOverrun::StallIngest actually applies back-pressure ---

    /// MUTATION VERIFIED: same mutation and same observed failure as
    /// `pinning_reader_receives_every_segment_while_non_pinning_reader_lags`'s
    /// doc comment (removing `must_wait = true;` from the `StallIngest`
    /// arm) — this test is the narrower, single-purpose proof that
    /// `publish_segment` genuinely blocks, isolated from the sibling-lag
    /// scenario. Recompiled and re-run to confirm the failure, then
    /// reverted.
    #[test]
    fn archive_overrun_stall_ingest_actually_blocks_the_writer() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut archive = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let writer = Arc::new(trunk.segment_writer().unwrap());

        writer.publish_segment(segment_entry(1, 1)).unwrap(); // fills capacity-1 log

        let (done_tx, done_rx) = mpsc::channel();
        let blocked_writer = Arc::clone(&writer);
        let handle = thread::spawn(move || {
            blocked_writer.publish_segment(segment_entry(2, 2)).unwrap();
            done_tx.send(()).unwrap();
        });

        wait_until_stalled(&trunk, 1);
        assert!(
            matches!(
                done_rx.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Empty)
            ),
            "publish_segment must block: the pin has not consumed seq 1 yet"
        );

        let first = archive.poll().unwrap();
        assert_eq!(
            segment_data(&first).unwrap().sequence_number,
            SegmentSeq::new(1)
        );

        // HANG GUARD (issue #807): generous on purpose, same reasoning as the
        // sibling test above (`pinning_reader_receives_every_segment_while_non_pinning_reader_lags`)
        // -- claim is "unblocks once drained", not "within N seconds"; the
        // unblock crosses a thread boundary so a tight bound measures the
        // scheduler, not this code.
        done_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("publish_segment must unblock once the pin advances");
        handle.join().unwrap();
    }

    /// The stalled-publisher probe is what replaces the 200 ms negative waits:
    /// it must read 1 exactly while `publish_segment` is parked and 0 after.
    /// It also bounds how long the unblock takes: the pin advance must wake
    /// the parked publisher through `notify_all`, not let it run out
    /// `STALL_INGEST_MAX_WAIT` (the bounded-wait path also returns, so
    /// "it returned" alone cannot tell a lost wake from a delivered one).
    #[test]
    fn stalled_publisher_probe_tracks_a_parked_publish_segment() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = Arc::new(trunk.segment_writer().unwrap());
        let mut pin = trunk.pin_segments(ArchiveOverrun::StallIngest);
        writer.publish_segment(segment_entry(1, 1)).unwrap();
        assert_eq!(trunk.stalled_publishers.load(Ordering::Acquire), 0);

        let bg = Arc::clone(&writer);
        let handle = thread::spawn(move || bg.publish_segment(segment_entry(2, 2)).unwrap());
        wait_until_stalled(&trunk, 1);
        assert_eq!(trunk.stalled_publishers.load(Ordering::Acquire), 1);

        let released_at = Instant::now();
        assert!(pin.poll().is_some(), "consume seq 1: releases the pin");
        handle.join().unwrap();
        assert!(
            released_at.elapsed() < STALL_INGEST_MAX_WAIT / 2,
            "the publisher must be woken by the pin advance, not time out ({:?})",
            released_at.elapsed()
        );
        assert_eq!(trunk.stalled_publishers.load(Ordering::Acquire), 0);
    }

    /// While a publisher is parked in StallIngest, ordinary sample publish and
    /// cursor polls on the same Trunk must proceed (the Condvar releases the lock).
    #[test]
    fn sample_publish_proceeds_while_a_segment_publisher_is_stalled() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let seg_writer = Arc::new(trunk.segment_writer().unwrap());
        let writer = trunk.writer().unwrap();
        let mut pin = trunk.pin_segments(ArchiveOverrun::StallIngest);
        seg_writer.publish_segment(segment_entry(1, 1)).unwrap();
        let bg = Arc::clone(&seg_writer);
        let handle = thread::spawn(move || bg.publish_segment(segment_entry(2, 2)).unwrap());
        wait_until_stalled(&trunk, 1);

        writer.publish(TrackId::new(1), RetentionClass::Timed, sample(7, 4)); // must not deadlock
        assert_eq!(trunk.timed_len(), 1);

        assert!(pin.poll().is_some());
        handle.join().unwrap();
    }

    // --- S7. ArchiveOverrun::Terminate drops the cursor --------------------

    /// MUTATION VERIFIED: changing `ArchiveOverrun::Terminate => pin.terminated
    /// = true,` in `SegmentWriter::publish_segment` to `ArchiveOverrun::Terminate
    /// => {}` (a no-op, treating `Terminate` exactly like `Gap`) makes this
    /// test fail: `archive.poll()` returns `Some(Gap { .. })` instead of
    /// `Some(Terminated)`, so the `matches!` assertion on `Terminated` fails.
    /// Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn archive_overrun_terminate_drops_the_cursor() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(2))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut archive = trunk.pin_segments(ArchiveOverrun::Terminate);
        let writer = trunk.segment_writer().unwrap();

        // Publish past capacity without archive ever polling: `Terminate`
        // never blocks (like `Gap`), so this completes.
        for i in 0u32..5 {
            writer
                .publish_segment(segment_entry(i as u8, i + 1))
                .unwrap();
        }
        assert_eq!(trunk.segment_len(), 2, "writer unblocked despite Terminate");

        let item = archive.poll().unwrap();
        assert!(
            matches!(item, SegmentCursorItem::Terminated),
            "expected Terminated, got {item:?}"
        );
        // The cursor is done: every poll after `Terminated` returns `None`,
        // never resuming as if nothing happened.
        assert!(archive.poll().is_none());
        assert!(archive.poll().is_none());

        // The log itself is unaffected: publishing continues to work, and a
        // fresh cursor still sees ordinary segment log behaviour.
        writer.publish_segment(segment_entry(9, 6)).unwrap();
        assert_eq!(trunk.segment_len(), 2);
    }

    // --- S8. segment bytes are shared, not copied, across cursors ---------

    /// MUTATION VERIFIED: replacing `entry.clone()` in
    /// `SegmentCursor::poll`'s non-pinning data-return arm with a hand-rolled
    /// copy (`SegmentEntry { bytes: Bytes::copy_from_slice(entry.bytes.as_ref()),
    /// ..entry.clone() }`, preserving every field's *value*) makes this
    /// test's pointer-identity assertion fail — `p1 == p2` becomes `false`
    /// (two distinct heap allocations with equal contents) instead of the
    /// unmutated `clone()` path's `p1 == p2 == p3`. This is exactly the
    /// distinction a content-equality assertion would have missed.
    /// Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn segment_bytes_are_shared_not_copied_across_cursors() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut c1 = trunk.subscribe_segments();
        let mut c2 = trunk.subscribe_segments();
        let mut c3 = trunk.subscribe_segments();
        let writer = trunk.segment_writer().unwrap();

        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(vec![0xCDu8; 65536]),
                SegmentSeq::new(1),
                Duration::from_secs(2),
                stage::Instant::from_nanos(0),
                false,
            ))
            .unwrap();

        let i1 = c1.poll().unwrap();
        let i2 = c2.poll().unwrap();
        let i3 = c3.poll().unwrap();
        let p1 = segment_data(&i1).unwrap().bytes.as_ptr();
        let p2 = segment_data(&i2).unwrap().bytes.as_ptr();
        let p3 = segment_data(&i3).unwrap().bytes.as_ptr();

        assert_eq!(
            p1, p2,
            "cursor 2's segment payload must be the SAME allocation as cursor 1's"
        );
        assert_eq!(
            p2, p3,
            "cursor 3's segment payload must be the SAME allocation as cursor 1's"
        );
        assert_eq!(segment_data(&i1).unwrap().bytes.len(), 65536);
    }

    // ===================== event log =======================================

    use timed_metadata::{EventKind, SourcePayload};

    /// A minimal `TimedEvent` for tests that don't care about the SCTE-35
    /// source payload itself — only about how the event *log* addresses and
    /// resolves it. `at`/`duration` are left `None`: this step's
    /// [`EventAnchor`] carries the resolution state, not `TimedEvent::at`.
    fn basic_event(id: u32) -> TimedEvent {
        TimedEvent::new(
            EventKind::BreakStart,
            SourcePayload::Scte35 { raw: Vec::new() },
        )
        .with_id(id)
    }

    fn event_id(item: &EventCursorItem) -> Option<u32> {
        match item {
            EventCursorItem::Event(e) => e.event.id,
            _ => None,
        }
    }

    /// Build real, valid (Parse/Serialize round-tripping) `splice_insert()`
    /// bytes carrying `pts_time`, via `scte35-splice`'s own builder +
    /// serializer — not hand-rolled/fabricated wire bytes. Used to drive
    /// `timed_metadata::Timeline::push_scte35`'s 33-bit wrap-unroll across a
    /// genuine wrap boundary (see `a_33_bit_pts_wrap_does_not_corrupt_event_log_ordering`).
    fn splice_insert_bytes(event_id: u32, pts_time: u64) -> Vec<u8> {
        use broadcast_core::Serialize;
        use scte35_splice::SpliceInfoSection;
        use scte35_splice::commands::AnyCommand;
        use scte35_splice::commands::{ProgramSplice, SpliceInsert, SpliceMode};
        use scte35_splice::descriptor_loop::SpliceDescriptorLoop;
        use scte35_splice::time::SpliceTime;

        let si = SpliceInsert {
            splice_event_id: event_id,
            out_of_network_indicator: true,
            mode: SpliceMode::Program(ProgramSplice::At(SpliceTime::at(
                broadcast_common::clock33::Clock33::try_new(pts_time).expect("in range"),
            ))),
            ..SpliceInsert::default()
        };
        let section = SpliceInfoSection::new_clear(
            AnyCommand::SpliceInsert(si),
            SpliceDescriptorLoop::new(&[]),
        );
        section.try_to_bytes().unwrap()
    }

    // --- E1. events_between: half-open [from, to), boundaries exact -------

    /// MUTATION VERIFIED: changing the upper-bound comparison in
    /// `Trunk::events_between`'s filter from `t.0 < to.0` to `t.0 <= to.0`
    /// (making the range closed instead of half-open) makes this test fail:
    /// `ids` becomes `[2, 3, 4]` (the boundary event at `to` is wrongly
    /// included) instead of the expected `[2, 3]`. Recompiled and re-run to
    /// confirm the failure, then reverted.
    #[test]
    fn events_between_returns_exactly_the_half_open_range() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();

        for (id, ticks) in [(1u32, 1_000u64), (2, 2_000), (3, 3_000), (4, 4_000)] {
            writer.publish_event(
                basic_event(id),
                EventAnchor::Media(MediaTime::from_90khz_ticks(ticks)),
            );
        }

        let got = trunk.events_between(
            MediaTime::from_90khz_ticks(2_000),
            MediaTime::from_90khz_ticks(4_000),
        );
        let ids: Vec<u32> = got.iter().map(|e| e.event.id.unwrap()).collect();
        assert_eq!(
            ids,
            vec![2, 3],
            "start (2_000) inclusive, end (4_000) exclusive"
        );
    }

    // --- E2. a Segment-anchored entry resolves at PUBLISH time when the ---
    // --- boundary is already known ------------------------------------------

    /// MUTATION VERIFIED: changing `EventLog::try_resolve`'s `Segment` arm
    /// to always return the anchor unresolved (`_ => anchor` in place of the
    /// `segment_starts` lookup) makes this test fail: `events_in_segment(SegmentSeq::new(3))`
    /// comes back empty instead of containing the published event, because
    /// the entry never leaves `EventAnchor::Segment`. Recompiled and re-run
    /// to confirm the failure, then reverted.
    #[test]
    fn segment_relative_event_resolves_at_publish_time_when_boundary_already_known() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        // Two separate writers, held at once: `note_segment_start` lives on
        // the segmenter's `SegmentWriter`, `publish_event` on the ingest
        // driver's `TrunkWriter` — exactly the split this step introduces.
        let writer = trunk.writer().unwrap();
        let segment_writer = trunk.segment_writer().unwrap();

        segment_writer.note_segment_start(SegmentSeq::new(3), MediaTime::from_90khz_ticks(300_000));
        writer.publish_event(
            basic_event(9),
            EventAnchor::Segment {
                segment_number: SegmentSeq::new(3),
                delta: 1_500,
            },
        );

        let got = trunk.events_in_segment(SegmentSeq::new(3));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].event.id, Some(9));
        assert!(matches!(
            got[0].anchor,
            EventAnchor::Media(t) if t.ticks_90khz() == 301_500
        ));
    }

    // --- E3. THE B1 SEGMENT CASE: a segment-relative event resolves to ----
    // --- the segment it actually named, not whichever segment is open -----

    /// MUTATION VERIFIED: removing the `if n == segment_number` guard in
    /// `EventLog::note_segment_start` (resolving *every* pending `Segment`
    /// entry against whichever boundary arrives, regardless of which
    /// segment it targets) makes this test fail at the first assertion:
    /// after `note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(0))` — segment 1, NOT the
    /// event's actual target segment 2 — the entry is wrongly resolved to
    /// `MediaTime::from_90khz_ticks(1_000)` (segment 1's start + delta) instead of staying
    /// `EventAnchor::Segment { segment_number: 2, .. }`, so the
    /// `matches!(entry.anchor, EventAnchor::Segment { segment_number: 2, .. })`
    /// assertion fails. Recompiled and re-run to confirm the failure, then
    /// reverted.
    #[test]
    fn segment_relative_event_resolves_to_the_named_segment_not_whichever_is_open() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        let segment_writer = trunk.segment_writer().unwrap();
        let mut cursor = trunk.subscribe_events();

        // The event targets segment 2 specifically, delta 1_000 after ITS
        // start — published before ANY segment boundary is known.
        writer.publish_event(
            basic_event(42),
            EventAnchor::Segment {
                segment_number: SegmentSeq::new(2),
                delta: 1_000,
            },
        );

        // Segment 1 — a DIFFERENT, "currently open" segment — reports its
        // start first. This must NOT resolve the segment-2-targeted event.
        segment_writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(0));

        let item = cursor.poll().unwrap();
        let entry = match item {
            EventCursorItem::Event(e) => e,
            other => panic!("expected Event, got {other:?}"),
        };
        assert!(
            matches!(
                entry.anchor,
                EventAnchor::Segment {
                    segment_number,
                    delta: 1_000,
                } if segment_number == SegmentSeq::new(2)
            ),
            "must stay pending on segment 2 — segment 1 being open must not \
             resolve it against the wrong boundary: {:?}",
            entry.anchor
        );
        assert!(
            trunk.events_in_segment(SegmentSeq::new(2)).is_empty(),
            "not resolved yet: must not appear under segment 2 either"
        );
        assert!(trunk.events_in_segment(SegmentSeq::new(1)).is_empty());

        // Now segment 2's own start arrives: resolves in place, to the
        // RIGHT segment's start + delta.
        segment_writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(90_000));

        let in_seg2 = trunk.events_in_segment(SegmentSeq::new(2));
        assert_eq!(in_seg2.len(), 1);
        assert_eq!(in_seg2[0].event.id, Some(42));
        assert!(matches!(
            in_seg2[0].anchor,
            EventAnchor::Media(t) if t.ticks_90khz() == 91_000
        ));
        assert!(
            trunk.events_in_segment(SegmentSeq::new(1)).is_empty(),
            "must not ALSO appear under segment 1"
        );
    }

    // --- E3b. A reused segment_number resolves against its MOST RECENT ---
    // --- boundary, not a stale earlier one with the same number -----------

    /// MUTATION VERIFIED: reverting `EventLog::try_resolve`'s `Segment` arm
    /// and `Trunk::events_in_segment`'s two lookups from `.iter().rev().find`
    /// back to a plain front-to-back `.iter().find` makes this test's final
    /// assertion fail: the event published against the *second* occurrence
    /// of segment number 1 resolves to `MediaTime::from_90khz_ticks(1_500)` (the FIRST
    /// occurrence's start 0 + delta 1_500) instead of `MediaTime::from_90khz_ticks(201_500)`
    /// (the second occurrence's start 200_000 + delta 1_500) — a stale
    /// boundary from a segment number that has since been reused.
    /// Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn reused_segment_number_resolves_against_its_most_recent_boundary() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        let segment_writer = trunk.segment_writer().unwrap();

        // Segment number 1 occurs TWICE (a segmenter restart / counter
        // wraparound) with two different starts, far apart in time.
        segment_writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(0));
        segment_writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(90_000));
        segment_writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(200_000)); // reused
        segment_writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(290_000)); // reused too

        // Published AFTER both occurrences of segment 1 already exist, so
        // it resolves immediately (at `publish_event` time) against
        // whichever boundary `try_resolve` picks.
        writer.publish_event(
            basic_event(7),
            EventAnchor::Segment {
                segment_number: SegmentSeq::new(1),
                delta: 1_500,
            },
        );

        let in_seg1 = trunk.events_in_segment(SegmentSeq::new(1));
        assert_eq!(in_seg1.len(), 1);
        assert!(
            matches!(
                in_seg1[0].anchor,
                EventAnchor::Media(t) if t.ticks_90khz() == 201_500
            ),
            "must resolve against the MOST RECENT segment-1 boundary \
             (200_000 + 1_500), not the stale first one (0 + 1_500): {:?}",
            in_seg1[0].anchor
        );
    }

    // --- E4. THE B1 CRUX: a UTC-only event stays honestly unanchored ------
    // --- until a TimeAnchor arrives, then resolves correctly ---------------

    /// MUTATION VERIFIED: changing `EventLog::try_resolve`'s `Utc` arm to
    /// fabricate `EventAnchor::Media(MediaTime::from_90khz_ticks(0))` whenever no
    /// `time_anchor` is set yet (in place of returning the anchor
    /// unresolved) — i.e. reintroducing the exact B1 bug this design
    /// exists to prevent — makes this test fail at the first assertion:
    /// `entry.anchor` is `EventAnchor::Media(MediaTime::from_90khz_ticks(0))` instead of the
    /// expected `EventAnchor::Utc { utc_epoch_ms: 5_000 }`, so the
    /// `matches!` assertion fails. Recompiled and re-run to confirm the
    /// failure, then reverted.
    #[test]
    fn utc_only_event_stays_unanchored_until_a_time_anchor_arrives() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        let segment_writer = trunk.segment_writer().unwrap();
        let mut cursor = trunk.subscribe_events();

        // A GPS/UTC-scheduled event (SCTE-35 splice_schedule.utc_splice_time
        // semantics, §9.7.4) with no media anchor yet.
        writer.publish_event(
            basic_event(7),
            EventAnchor::Utc {
                utc_epoch_ms: 5_000,
            },
        );

        let item = cursor.poll().unwrap();
        let entry = match item {
            EventCursorItem::Event(e) => e,
            other => panic!("expected Event, got {other:?}"),
        };
        assert!(
            matches!(
                entry.anchor,
                EventAnchor::Utc {
                    utc_epoch_ms: 5_000
                }
            ),
            "must stay honestly unanchored — NO fabricated media time: {:?}",
            entry.anchor
        );
        // Nothing to filter a media time against yet: the point-in-time
        // query must not surface it either.
        assert!(
            trunk
                .events_between(
                    MediaTime::from_90khz_ticks(0),
                    MediaTime::from_90khz_ticks(u64::MAX)
                )
                .is_empty(),
            "an unanchored event must not appear in a media-time query"
        );

        // An anchor arrives: pts 0 == epoch 1_000ms (`TimeAnchor`'s own
        // convention), so epoch 5_000ms is 4_000ms == 360_000 ticks later.
        segment_writer.set_time_anchor(TimeAnchor {
            pts_90k: 0,
            utc_epoch_ms: 1_000,
        });

        let resolved = trunk.events_between(
            MediaTime::from_90khz_ticks(0),
            MediaTime::from_90khz_ticks(u64::MAX),
        );
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].event.id, Some(7));
        assert!(
            matches!(resolved[0].anchor, EventAnchor::Media(t) if t.ticks_90khz() == 360_000),
            "expected MediaTime(360_000), got {:?}",
            resolved[0].anchor
        );
    }

    // --- E5. a 33-bit PTS wrap does not corrupt event log ordering --------
    // --- (reuses timed_metadata::Timeline's unroll; does not hand-roll it) -

    /// MUTATION VERIFIED: re-introducing a 33-bit mask on an
    /// already-unrolled `MediaTime` in `EventLog::try_resolve`'s `Media`
    /// arm (`EventAnchor::Media(MediaTime::from_90khz_ticks(t)) => EventAnchor::Media(MediaTime::from_90khz_ticks(t
    /// & ((1u64 << 33) - 1)))` in place of the pass-through `anchor`) makes
    /// this test fail: `ev2`'s post-wrap absolute tick value
    /// (`(1u64 << 33) + 5`) exceeds 33 bits, so it is stored truncated to
    /// `5` instead of the value `Timeline` actually computed, and
    /// `matches!(got[1].anchor, EventAnchor::Media(t) if t.0 == at2.0)`
    /// fails (stored `5` != `at2.0` ≈ `2^33 + 5`). (The earlier
    /// `at2.0 > at1.0` assertion, which only reads `Timeline`'s local return
    /// value, does NOT catch this mutation — a stored-value mutation only
    /// shows up in what the log hands back, which is exactly why this test
    /// asserts against `got[..].anchor`, not just `at1`/`at2`.) Recompiled
    /// and re-run to confirm the failure, then reverted.
    #[test]
    fn a_33_bit_pts_wrap_does_not_corrupt_event_log_ordering() {
        const PTS_WRAP: u64 = 1u64 << 33;

        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        let mut timeline = timed_metadata::Timeline::default();

        // Event 1: a PTS 10 ticks before the 33-bit wrap point.
        let before_wrap = splice_insert_bytes(1, PTS_WRAP - 10);
        let ev1 = timeline.push_scte35(&before_wrap).unwrap();
        let at1 = ev1.at.unwrap();
        writer.publish_event(ev1, EventAnchor::Media(at1));

        // Event 2: a small RAW PTS after the wrap. `Timeline` must unroll
        // this into a value larger than `at1`, not a small one.
        let after_wrap = splice_insert_bytes(2, 5);
        let ev2 = timeline.push_scte35(&after_wrap).unwrap();
        let at2 = ev2.at.unwrap();
        writer.publish_event(ev2, EventAnchor::Media(at2));

        assert!(
            at2.ticks_90khz() > at1.ticks_90khz(),
            "Timeline itself must unroll monotonically: at1={}, at2={}",
            at1.ticks_90khz(),
            at2.ticks_90khz()
        );

        // The event log must store EXACTLY the MediaTime `Timeline` already
        // unrolled — no re-derivation, re-masking, or truncation of an
        // already-unrolled value anywhere in this module's storage/
        // resolution path. (Publish-order preservation across a wrap is
        // trivial regardless of the anchor's value — `VecDeque` iteration
        // order does not depend on it — so the real assertion here is
        // value-exactness, not position.)
        let got = trunk.events_between(
            MediaTime::from_90khz_ticks(0),
            MediaTime::from_90khz_ticks(u64::MAX),
        );
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].event.id, Some(1));
        assert_eq!(got[1].event.id, Some(2));
        assert!(
            matches!(got[0].anchor, EventAnchor::Media(t) if t.ticks_90khz() == at1.ticks_90khz()),
            "event 1's stored anchor must equal Timeline's unrolled value \
             exactly, got {:?}",
            got[0].anchor
        );
        assert!(
            matches!(got[1].anchor, EventAnchor::Media(t) if t.ticks_90khz() == at2.ticks_90khz()),
            "event 2's stored (post-wrap) anchor must equal Timeline's \
             unrolled value exactly — not re-masked back into 33 bits, got {:?}",
            got[1].anchor
        );
    }

    // --- E6. the event log is bounded: flooding cannot grow memory --------
    // --- without limit -------------------------------------------------------

    /// MUTATION VERIFIED: removing the eviction check in `EventLog::push`
    /// (replacing `if self.entries.len() == self.capacity { .. }` with a
    /// no-op) makes `trunk.event_len()` grow well past the configured cap
    /// (`3`) instead of staying bounded — the in-loop assertion fails on
    /// the first over-capacity iteration. Recompiled and re-run to confirm
    /// the failure, then reverted.
    #[test]
    fn event_log_is_bounded_under_flood() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(3))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();

        for i in 0u32..50_000 {
            writer.publish_event(
                basic_event(i),
                EventAnchor::Media(MediaTime::from_90khz_ticks(u64::from(i))),
            );
            assert!(
                trunk.event_len() <= 3,
                "event log exceeded its cap mid-flood"
            );
        }
        assert_eq!(trunk.event_len(), 3);
    }

    // --- E7. event cursor lag is reported in-band with an accurate --------
    // --- skipped count; the writer never blocks -----------------------------

    /// MUTATION VERIFIED: changing the `skipped` computation in
    /// `EventCursor::poll`'s lag branch from `log.base - self.consumed` to
    /// `log.base - self.consumed + 1` makes this test fail: expected
    /// `skipped: 6`, got `skipped: 7`. Recompiled and re-run to confirm the
    /// failure, then reverted.
    #[test]
    fn event_cursor_lag_is_reported_with_an_accurate_skipped_count_writer_never_blocks() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(3))
                .with_part_capacity(nz(8)),
        );
        let mut cursor = trunk.subscribe_events();
        let writer = trunk.writer().unwrap();

        // Capacity 3, publish 9: 6 evicted before the cursor ever reads.
        // Never blocks — there is no wait-for-reader path in
        // `EventLog::push`.
        for i in 0u32..9 {
            writer.publish_event(
                basic_event(i),
                EventAnchor::Media(MediaTime::from_90khz_ticks(u64::from(i))),
            );
        }
        assert_eq!(
            trunk.event_len(),
            3,
            "writer unblocked: event log stayed bounded"
        );

        let first = cursor.poll().unwrap();
        assert!(
            matches!(first, EventCursorItem::Lagged { skipped: 6 }),
            "expected Lagged{{skipped: 6}}, got {first:?}"
        );

        // The remaining 3 (ids 6, 7, 8) must still be readable, in order.
        let mut ids = Vec::new();
        for _ in 0..3 {
            ids.push(event_id(&cursor.poll().unwrap()).unwrap());
        }
        assert_eq!(ids, vec![6, 7, 8]);
        assert!(cursor.poll().is_none());
    }

    // --- E8. `epoch_ms_to_media` really is the inverse of ------------------
    // --- `TimeAnchor::media_to_epoch_ms` -----------------------------------

    /// A wall-clock anchor with room on *both* sides of `pts_90k`, so a sign
    /// error in the (signed) delta shows up rather than being clipped away:
    /// 10 s of media already elapsed, mapped to a realistic epoch instant.
    fn round_trip_anchor() -> TimeAnchor {
        TimeAnchor {
            pts_90k: 900_000,                // 10 s at 90 kHz
            utc_epoch_ms: 1_700_000_000_000, // ~2023-11-14T22:13:20Z
        }
    }

    /// Ticks of the 90 kHz media clock per millisecond of the epoch clock.
    ///
    /// Derived, not asserted: the media clock is [`PTS_HZ`] ticks/second and
    /// `utc_epoch_ms` counts milliseconds, i.e. thousandths of a second, so
    /// one millisecond spans `PTS_HZ / 1000` ticks.
    const TICKS_PER_EPOCH_MS: u64 = PTS_HZ / 1000;

    /// The exact worst-case `media -> epoch_ms -> media` error, in ticks.
    ///
    /// **Derivation (not a tuned constant).**
    /// [`TimeAnchor::media_to_epoch_ms`] computes
    /// `delta_ticks * 1000 / PTS_HZ`, i.e. `delta_ticks / TICKS_PER_EPOCH_MS`,
    /// in integer arithmetic — floored (`div_euclid`, issue #2724), so it
    /// discards a non-negative remainder `r` with `r <= TICKS_PER_EPOCH_MS - 1`.
    /// `epoch_ms_to_media` then multiplies the surviving whole milliseconds
    /// back up by `TICKS_PER_EPOCH_MS`, reconstructing `delta_ticks - r`
    /// exactly. The round-trip error is therefore *precisely* that discarded
    /// remainder: at most `TICKS_PER_EPOCH_MS - 1` == 89 ticks, i.e. strictly
    /// less than one millisecond. `media_round_trip_is_lossy_by_at_most_one_
    /// millisecond` additionally asserts this bound is **tight** (some input
    /// attains exactly 89), so it cannot silently be loosened into a
    /// tolerance that hides a real error.
    const MEDIA_ROUND_TRIP_MAX_TICKS: u64 = TICKS_PER_EPOCH_MS - 1;

    /// The `epoch_ms -> media -> epoch_ms` direction is **exact** — the media
    /// clock is finer-grained than the millisecond clock (90 ticks per ms),
    /// so no information is lost going to ticks and back. Asserted with
    /// equality, no tolerance.
    ///
    /// MUTATION VERIFIED: flipping the sign of the delta in
    /// `epoch_ms_to_media` (`i128::from(anchor.utc_epoch_ms) -
    /// i128::from(utc_epoch_ms)` in place of the correct
    /// `i128::from(utc_epoch_ms) - i128::from(anchor.utc_epoch_ms)`) makes
    /// this test fail on the first non-zero offset: for `+1` ms the
    /// round-tripped epoch comes back as `1699999999999` instead of
    /// `1700000000001`. **Second mutation, also verified:** changing the
    /// scale conversion from `* PTS_HZ / 1000` to `* PTS_HZ * 1000` fails the
    /// same assertion with `1700001000000` instead of `1700000000001`. So
    /// both the *sign* and the *magnitude* of the inverse are pinned, not
    /// just its shape. Recompiled and re-run to confirm each failure, then
    /// reverted.
    #[test]
    fn epoch_ms_round_trip_through_media_time_is_exact() {
        let anchor = round_trip_anchor();

        // Offsets in ms from the anchor's own epoch instant. Zero, both
        // signs at ±1 ms and ±1 s, a full day forward, a backward offset
        // that lands well clear of the clamp, and one large enough that
        // `delta_ms * PTS_HZ` (2e14 * 9e4 = 1.8e19) exceeds `i64::MAX`
        // (~9.2e18) — the case that exercises the `i128` widening.
        for offset_ms in [
            0i64,
            1,
            -1,
            1_000,
            -1_000,
            86_400_000,
            -9_000,
            200_000_000_000_000,
        ] {
            let epoch_ms = anchor.utc_epoch_ms + offset_ms;
            let media = epoch_ms_to_media(&anchor, epoch_ms).unwrap();
            let back = anchor.media_to_epoch_ms(media);
            assert_eq!(
                back, epoch_ms,
                "epoch_ms -> media -> epoch_ms must be EXACT at offset {offset_ms} ms \
                 (media = {media:?})"
            );
        }
    }

    /// The `media -> epoch_ms -> media` direction is **lossy**, by a bounded
    /// and derived amount: the media clock is 90× finer than the millisecond
    /// clock, so sub-millisecond tick precision cannot survive the trip. See
    /// [`MEDIA_ROUND_TRIP_MAX_TICKS`] for the derivation. This test also
    /// pins the bound as *tight*, so it is a real property and not a loose
    /// tolerance hiding an error.
    ///
    /// MUTATION VERIFIED: flipping the sign of the delta in
    /// `epoch_ms_to_media` (as in
    /// `epoch_ms_round_trip_through_media_time_is_exact`'s note) makes this
    /// test fail at the first offset that is a whole number of milliseconds
    /// away from the anchor: at media offset `+90` ticks the value comes
    /// back as `899_910` instead of `900_090`, a diff of `180` ticks, so the
    /// `diff <= MEDIA_ROUND_TRIP_MAX_TICKS` (89) assertion fails.
    /// **Second mutation, also verified:** the `* PTS_HZ * 1000` scale error
    /// fails the same assertion with a diff of `89_999_910` ticks. Recompiled
    /// and re-run to confirm each failure, then reverted.
    #[test]
    fn media_round_trip_is_lossy_by_at_most_one_millisecond() {
        let anchor = round_trip_anchor();
        let mut worst = 0u64;

        // Tick offsets from the anchor's own `pts_90k`. Both signs, values
        // that are and are not whole multiples of TICKS_PER_EPOCH_MS (so the
        // truncated remainder is genuinely exercised), the exact worst-case
        // remainder on each side (±89), and a large offset well past the
        // i64/i128 boundary region.
        for offset_ticks in [
            0i64,
            1,
            -1,
            89,
            -89,
            90,
            -90,
            91,
            -91,
            18_000_000_000_000_037,
        ] {
            let media = MediaTime::from_90khz_ticks((anchor.pts_90k as i64 + offset_ticks) as u64);
            let epoch_ms = anchor.media_to_epoch_ms(media);
            let back = epoch_ms_to_media(&anchor, epoch_ms).unwrap();
            let diff = media.ticks_90khz().abs_diff(back.ticks_90khz());
            assert!(
                diff <= MEDIA_ROUND_TRIP_MAX_TICKS,
                "media -> epoch_ms -> media lost {diff} ticks at offset \
                 {offset_ticks} (bound is {MEDIA_ROUND_TRIP_MAX_TICKS}, i.e. \
                 < 1 ms): {media:?} -> {epoch_ms} -> {back:?}"
            );
            worst = worst.max(diff);
        }

        // The bound is TIGHT: the ±89-tick cases attain it exactly. Without
        // this, `MEDIA_ROUND_TRIP_MAX_TICKS` could be quietly raised to
        // paper over a genuine arithmetic error and the test above would
        // still pass.
        assert_eq!(
            worst, MEDIA_ROUND_TRIP_MAX_TICKS,
            "the derived bound must be attained, not merely respected — \
             otherwise it is a loose tolerance, not a property"
        );
    }

    /// r06-W6: an epoch instant before the anchor's timeline origin implies
    /// a negative media time, which is unrepresentable; `epoch_ms_to_media`
    /// must say so (`None`) instead of clamping to a fabricated `0`.
    /// Mutation check: restoring `media.clamp(0, u64::MAX)` makes the first
    /// assertion fail (`Some(MediaTime::from_90khz_ticks(0))`).
    #[test]
    fn epoch_before_the_timeline_origin_is_unresolvable_not_clamped() {
        let anchor = round_trip_anchor();
        // 20 s before the anchor's epoch, but only 10 s of media elapsed
        // at the anchor: the implied media time is -10 s.
        assert_eq!(
            epoch_ms_to_media(&anchor, anchor.utc_epoch_ms - 20_000),
            None
        );
        // Exactly the origin (10 s before the anchor) is representable: 0.
        assert_eq!(
            epoch_ms_to_media(&anchor, anchor.utc_epoch_ms - 10_000),
            Some(MediaTime::from_90khz_ticks(0))
        );
        // One millisecond earlier is not.
        assert_eq!(
            epoch_ms_to_media(&anchor, anchor.utc_epoch_ms - 10_001),
            None
        );
        // Beyond u64 ticks is also unresolvable rather than saturated.
        let far = TimeAnchor {
            pts_90k: u64::MAX,
            utc_epoch_ms: 0,
        };
        assert_eq!(epoch_ms_to_media(&far, 1_000), None);
        assert_eq!(epoch_ms_to_media(&far, i64::MIN), None);
    }

    /// r06-W6, end to end: a stale `splice_schedule` UTC instant (before the
    /// timeline origin) stays `Utc` — whether the anchor arrives before or
    /// after the event — and never appears at media time 0.
    #[test]
    fn pre_origin_utc_event_stays_unresolved_through_the_trunk() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        let segment_writer = trunk.segment_writer().unwrap();
        // Event published BEFORE the anchor (resolved in `set_time_anchor`).
        writer.publish_event(
            basic_event(1),
            EventAnchor::Utc {
                utc_epoch_ms: 5_000,
            },
        );
        // Anchor: media 900_000 ticks (10 s) == epoch 100_000 ms, so the
        // timeline origin is epoch 90_000 ms; 5_000 ms is before it.
        segment_writer.set_time_anchor(TimeAnchor {
            pts_90k: 900_000,
            utc_epoch_ms: 100_000,
        });
        // Event published AFTER the anchor (resolved in `try_resolve`); one
        // in-range instant (epoch 100_000 ms == media 900_000) as control.
        writer.publish_event(
            basic_event(2),
            EventAnchor::Utc {
                utc_epoch_ms: 5_000,
            },
        );
        writer.publish_event(
            basic_event(3),
            EventAnchor::Utc {
                utc_epoch_ms: 100_000,
            },
        );
        let got = trunk.events_between(
            MediaTime::from_90khz_ticks(0),
            MediaTime::from_90khz_ticks(u64::MAX),
        );
        assert_eq!(got.len(), 1, "only the in-range event is media-resolvable");
        assert_eq!(got[0].event.id, Some(3));
        assert_eq!(
            got[0].anchor,
            EventAnchor::Media(MediaTime::from_90khz_ticks(900_000))
        );
        assert!(
            trunk
                .events_between(
                    MediaTime::from_90khz_ticks(0),
                    MediaTime::from_90khz_ticks(1)
                )
                .is_empty(),
            "a pre-origin event must not be reported at the start of the stream"
        );
    }

    // === Step 3b-iv: live-part log + reader-wake primitive =================

    fn part_entry(byte: u8, segment_number: u32, part_index: u32) -> PartEntry {
        PartEntry::new(
            Bytes::from(vec![byte; 8]),
            SegmentSeq::new(segment_number),
            PartIndex::new(part_index),
            Duration::from_millis(200),
            part_index == 0,
        )
    }

    /// r06-O1: part lookups touch only the requested segment's own parts,
    /// never the whole ring. 4_000 resident parts (1_000 segments x 4); the
    /// newest segment's lookups must examine at most its own 4 parts. The
    /// work counter is `PartLog::visits`, incremented at the single point
    /// every lookup dereferences a ring entry. Bite-check: replacing the
    /// two `PartLog` lookups with the old full-ring `iter().filter`/`find`
    /// scan (counting each examined entry) makes this fail at ~4_000.
    #[test]
    fn part_lookups_scan_only_their_own_segment_not_the_ring() {
        use core::sync::atomic::Ordering;
        const SEGMENTS: u32 = 1_000;
        const PARTS_PER_SEGMENT: u32 = 4;
        let ring = usize::try_from(SEGMENTS * PARTS_PER_SEGMENT).unwrap();
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(ring)),
        );
        let writer = trunk.segment_writer().unwrap();
        for seg in 0..SEGMENTS {
            for part in 0..PARTS_PER_SEGMENT {
                writer.publish_part(part_entry(
                    u8::try_from((seg + part) % 251).unwrap(),
                    seg,
                    part,
                ));
            }
        }
        assert_eq!(trunk.part_len(), ring);

        let visits = || trunk.lock_state().parts.visits.load(Ordering::Relaxed);
        let before = visits();
        let newest = SEGMENTS - 1;
        let parts = trunk.parts_in_segment(SegmentSeq::new(newest));
        assert_eq!(
            parts
                .iter()
                .map(|p| p.part_index.value())
                .collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
        assert_eq!(visits() - before, 4, "parts_in_segment work units");

        let before = visits();
        let bytes = trunk
            .part_bytes(SegmentSeq::new(newest), PartIndex::new(3))
            .expect("newest part resident");
        assert_eq!(
            bytes.as_ref(),
            &[u8::try_from((newest + 3) % 251).unwrap(); 8]
        );
        assert!(
            visits() - before <= 4,
            "part_bytes must touch at most its own segment's parts, touched {}",
            visits() - before
        );
        // A segment that was never published touches nothing.
        let before = visits();
        assert!(
            trunk
                .part_bytes(SegmentSeq::new(SEGMENTS + 5), PartIndex::new(0))
                .is_none()
        );
        assert!(
            trunk
                .parts_in_segment(SegmentSeq::new(SEGMENTS + 5))
                .is_empty()
        );
        assert_eq!(visits() - before, 0);
        // Index keys are bounded by the resident segments: a 4_000-part
        // ring of 4-part segments holds exactly 1_000 distinct keys.
        assert_eq!(trunk.lock_state().parts.by_segment.len(), 1_000);
        // Publish one more segment: the oldest segment's key is evicted
        // part by part, never left dangling.
        for part in 0..PARTS_PER_SEGMENT {
            writer.publish_part(part_entry(1, SEGMENTS, part));
        }
        let state = trunk.lock_state();
        assert_eq!(state.parts.by_segment.len(), 1_000);
        assert!(!state.parts.by_segment.contains_key(&SegmentSeq::new(0)));
    }

    /// The index must follow eviction exactly: after the ring wraps, evicted
    /// parts are gone, a partly-evicted segment reports only its survivors
    /// (publish order), a reused `segment_number` returns both runs with the
    /// newest winning `part_bytes`, and the index never outgrows the ring.
    #[test]
    fn part_index_tracks_eviction_and_reused_segment_numbers() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(5)),
        );
        let writer = trunk.segment_writer().unwrap();
        // Ring of 5: (7,0) (7,1) (7,2) (8,0) (8,1) ...
        for (seg, part, byte) in [(7, 0, 10), (7, 1, 11), (7, 2, 12), (8, 0, 20), (8, 1, 21)] {
            writer.publish_part(part_entry(byte, seg, part));
        }
        // ... two more evict (7,0) and (7,1); then segment 7 is REUSED.
        writer.publish_part(part_entry(22, 8, 2));
        writer.publish_part(part_entry(99, 7, 2));
        assert_eq!(
            trunk.part_bytes(SegmentSeq::new(7), PartIndex::new(0)),
            None,
            "evicted"
        );
        assert_eq!(
            trunk.part_bytes(SegmentSeq::new(7), PartIndex::new(1)),
            None,
            "evicted"
        );
        let seven: Vec<(PartIndex, u8)> = trunk
            .parts_in_segment(SegmentSeq::new(7))
            .iter()
            .map(|p| (p.part_index, p.bytes[0]))
            .collect();
        assert_eq!(
            seven,
            vec![(PartIndex::new(2), 12), (PartIndex::new(2), 99)],
            "survivor then the reused run"
        );
        assert_eq!(
            trunk
                .part_bytes(SegmentSeq::new(7), PartIndex::new(2))
                .unwrap()
                .as_ref(),
            &[99u8; 8],
            "newest publish of the pair wins"
        );
        assert_eq!(trunk.part_len(), 5);
        let state = trunk.lock_state();
        let indexed: usize = state.parts.by_segment.values().map(|v| v.len()).sum();
        assert_eq!(indexed, 5, "index holds exactly the resident entries");
        assert_eq!(state.parts.log.entries.len(), 5);
        assert_eq!(state.parts.by_segment.len(), 2, "emptied keys are removed");
    }

    /// The LL-HLS property this whole step exists for: a part must be
    /// addressable and readable **before** its parent segment closes — if
    /// this does not hold, nothing else in this step matters (blocking
    /// reload has nothing to answer with).
    ///
    /// MUTATION VERIFIED: commenting out `state.parts.push(entry);` in
    /// `SegmentWriter::publish_part` (simulating "the part never actually
    /// lands in the log") makes `trunk.part_bytes(SegmentSeq::new(9), PartIndex::new(0))` return `None`
    /// instead of `Some(..)`, failing the `expect` below. Recompiled and
    /// re-run to confirm the failure, then reverted.
    #[test]
    fn part_is_addressable_and_readable_before_its_parent_segment_closes() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();

        // Segment 9 has never been closed — no `publish_segment` call for it
        // anywhere in this test.
        assert!(
            trunk.last_closed_segment().is_none(),
            "sanity check: nothing has closed yet"
        );

        writer.publish_part(part_entry(0xAB, 9, 0));

        let bytes = trunk
            .part_bytes(SegmentSeq::new(9), PartIndex::new(0))
            .expect("a published part of an open segment must be addressable now");
        assert_eq!(bytes, Bytes::from(vec![0xAB; 8]));

        // Still true: segment 9 has still never closed.
        assert!(
            trunk.last_closed_segment().is_none(),
            "the part landed without any segment ever closing"
        );
    }

    /// A waiter blocked on a not-yet-existing part wakes once it is
    /// published, and resolves to exactly that part — not merely "wakes",
    /// which a mutation could satisfy vacuously if `part_bytes` mismatched
    /// the wrong entry (this test publishes a decoy part first to make
    /// "the right one" a real assertion).
    ///
    /// MUTATION VERIFIED (two independent mutations, each reverted after
    /// confirming failure):
    /// 1. Removing `self.trunk.progress.notify(usize::MAX);` from
    ///    `SegmentWriter::publish_part` makes `listener.wait_deadline(..)`
    ///    time out (`false`) instead of waking (`true`) within the 2 s bound
    ///    used below — the first assertion fails.
    /// 2. Changing `Trunk::part_bytes`'s filter from
    ///    `p.segment_number == segment_number && p.part_index == part_index`
    ///    to drop the `part_index` half (matching on `segment_number` alone)
    ///    makes the final `assert_eq!` fail: with the decoy part (index 1)
    ///    published first, `part_bytes(SegmentSeq::new(9), PartIndex::new(0))` would resolve to the decoy's
    ///    `0xCC` bytes instead of the awaited part's `0xAB` bytes.
    #[test]
    fn waiter_is_woken_when_the_awaited_part_lands_and_resolves_to_it() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = Arc::new(trunk.segment_writer().unwrap());

        // Register BEFORE re-checking/waiting — the documented no-missed-
        // wakeup ordering.
        let listener = trunk.listen().expect("first registration must succeed");
        assert!(
            trunk
                .part_bytes(SegmentSeq::new(9), PartIndex::new(0))
                .is_none(),
            "not published yet"
        );

        let bg_writer = Arc::clone(&writer);
        let handle = thread::spawn(move || {
            // A decoy: a different part of the same segment, published
            // first. If `part_bytes` ever matched on `segment_number` alone,
            // this would be the value wrongly returned for a request for
            // part 0.
            bg_writer.publish_part(part_entry(0xCC, 9, 1));
            bg_writer.publish_part(part_entry(0xAB, 9, 0));
        });

        // Deliberately generous. The claim under test is "the listener wakes
        // rather than parking forever", NOT "it wakes inside N seconds": the
        // publish happens on another thread, so any tight upper bound is a
        // bound on the *machine's* scheduling, not on this code. A 2s bound
        // here failed once during a loaded full-workspace run and passed on
        // 38 consecutive idle runs -- a false red that trains people to
        // re-run the suite. 10s still fails instantly if the wake channel
        // genuinely never fires, which is the only failure worth reporting.
        let woken = listener.wait_deadline(std::time::Instant::now() + Duration::from_secs(10));
        assert!(
            woken,
            "listener must wake on publish_part, not park forever"
        );
        handle.join().unwrap();

        let bytes = trunk
            .part_bytes(SegmentSeq::new(9), PartIndex::new(0))
            .expect("the awaited part must now be readable");
        assert_eq!(
            bytes,
            Bytes::from(vec![0xAB; 8]),
            "must resolve to the awaited part (index 0), not the decoy (index 1)"
        );
    }

    /// A waiter whose target never arrives is bounded by its own deadline —
    /// it does not park forever. This composes with
    /// `crate::egress::AwaitPolicy`'s deadline exactly the same way: the
    /// caller converts its own bound to a `std::time::Instant` and passes it
    /// here.
    ///
    /// MUTATION VERIFIED: changing `ProgressListener::wait_deadline`'s body
    /// from `listener.wait_deadline(deadline).is_some()` to unconditionally
    /// `true` makes this test's `assert!(!woken, ..)` fail — `woken` is
    /// `true` even though nothing was ever published. Recompiled and re-run
    /// to confirm the failure, then reverted.
    #[test]
    fn waiter_whose_target_never_arrives_is_bounded_not_parked_forever() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let listener = trunk.listen().unwrap();

        let start = std::time::Instant::now();
        let woken = listener.wait_deadline(start + Duration::from_millis(150));
        let elapsed = start.elapsed();

        assert!(!woken, "must report timeout, not a fabricated wake-up");
        // Same reasoning as the generous bound in
        // `awaited_part_wakes_its_listener`: this asserts "returns rather
        // than parking forever", and any tight bound measures the machine.
        // The real assertion is `!woken` above; this one only catches a hang.
        assert!(
            elapsed < Duration::from_secs(60),
            "must actually return at the deadline, not hang: took {elapsed:?}"
        );
    }

    /// The hard invariant this whole file exists to preserve, extended to
    /// the wake channel: `publish_part`/`publish_segment` must still
    /// complete even with a waiter registered and never serviced (no one
    /// ever calls `wait`/`.await`/drops it) — a slow or vanished reader must
    /// never stall the writer. Proven the same way this file's existing
    /// `StallIngest`-blocks proof works, but for the opposite claim: a
    /// background-thread `publish_*` call, and a bounded `recv_timeout`
    /// proving it completed promptly.
    ///
    /// This specific guarantee is structural, not something a local
    /// mutation of this crate's code can plausibly violate: `publish_part`/
    /// `publish_segment` call `Event::notify(usize::MAX)`, which by
    /// `event_listener`'s own documented contract wakes registered listeners
    /// without waiting for any of them to resume — there is no "wait for
    /// the listener to be serviced" code path in this module to remove.
    /// Reaching a blocking wake-up would require swapping the whole
    /// primitive for a different one (the architectural choice already
    /// argued in this module's docs), not a one-line mutation, so no
    /// mutation transcript is claimed for this test — see this crate's
    /// convention that a structural property is reported as such rather
    /// than backed by an invented mutation.
    #[test]
    fn writer_never_blocks_with_a_registered_never_serviced_waiter() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = Arc::new(trunk.segment_writer().unwrap());

        // Registered, kept alive for the whole test, and never waited on or
        // dropped before the assertions below run.
        let _never_serviced = trunk.listen().unwrap();

        let (done_tx, done_rx) = mpsc::channel();
        let bg_writer = Arc::clone(&writer);
        thread::spawn(move || {
            bg_writer.publish_part(part_entry(1, 1, 0));
            bg_writer.publish_segment(segment_entry(2, 1)).unwrap();
            done_tx.send(()).unwrap();
        });

        // HANG GUARD (issue #807): the property under test is "never blocks",
        // i.e. these calls return almost immediately (`Event::notify`
        // doesn't wait for listeners to resume) -- a stuck/blocked writer
        // here is the only thing this should ever catch, so raised for
        // load-tolerance rather than left as a timing claim.
        done_rx.recv_timeout(Duration::from_secs(60)).expect(
            "publish_part/publish_segment must complete promptly even with \
                 a live, never-serviced waiter registered",
        );
    }

    /// The waiter set itself is bounded — a flood of `listen()` calls cannot
    /// grow memory without limit.
    ///
    /// MUTATION VERIFIED: replacing `Trunk::listen`'s cap check (the
    /// `if current >= self.waiter_cap { return None; }` loop) with a
    /// version that always registers (never returns `None`) makes the
    /// `assert!(trunk.listen().is_none(), ..)` below fail — the call
    /// succeeds instead of being refused at the cap. Recompiled and re-run
    /// to confirm the failure, then reverted.
    #[test]
    fn waiter_set_is_bounded_a_flood_of_listen_calls_cannot_grow_without_limit() {
        let cap = nz(4).get();
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(4))
                .with_waiter_capacity(nz(cap)),
        );

        // Fill exactly to the cap, keeping every registration alive.
        let mut held: Vec<ProgressListener> = Vec::new();
        for _ in 0..cap {
            held.push(trunk.listen().expect("must succeed up to the cap"));
        }
        assert_eq!(trunk.waiter_count(), cap);

        // One more must be refused, not silently over-admitted.
        assert!(
            trunk.listen().is_none(),
            "must refuse a registration beyond waiter_capacity"
        );

        // A flood of register-then-immediately-drop calls (no one keeping
        // them alive) must never push the live count past the cap, however
        // many times it runs.
        for _ in 0..50_000 {
            let l = trunk.listen();
            assert!(
                trunk.waiter_count() <= cap,
                "waiter count exceeded waiter_capacity mid-flood"
            );
            drop(l);
        }
        assert_eq!(
            trunk.waiter_count(),
            cap,
            "the held registrations are still exactly at the cap"
        );

        // Releasing one held slot frees exactly one registration.
        held.pop();
        assert_eq!(trunk.waiter_count(), cap - 1);
        assert!(
            trunk.listen().is_some(),
            "a released slot must be re-usable"
        );
    }

    /// Releasing a waiter slot wakes ONLY a caller parked on
    /// `waiter_slot_freed`, never an unrelated caller parked on the shared
    /// `progress` event (the part/segment-close wake every `listen()` waiter
    /// is on).
    ///
    /// MUTATION VERIFIED: restoring `self.0.progress.notify(usize::MAX);` in
    /// `WaiterSlot::drop` (the wake-storm bug — C1) makes this test fail: the
    /// 50 ms wait below wakes (`woken == true`) because the drop fires the
    /// shared `progress` event the `b` waiter is registered on, instead of the
    /// dedicated `slot_freed` event. Recompiled and re-run to confirm the
    /// failure, then reverted.
    #[test]
    fn freeing_a_waiter_slot_does_not_wake_an_unrelated_progress_waiter() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );

        let a = trunk.listen().expect("first registration succeeds");
        // `b` is a `progress` waiter (its listener is registered on the shared
        // event at `listen()` time) that must NOT be woken by A's slot release.
        let b = trunk.listen().expect("second registration succeeds");

        drop(a);

        let woken = b.wait_deadline(std::time::Instant::now() + Duration::from_millis(50));
        assert!(
            !woken,
            "releasing a waiter slot must not wake an unrelated `progress` \
             waiter — that is the ping-pong wake-storm (a >2-waiter caller set \
             would 100% CPU with no media progress)"
        );
    }

    /// A caller parked on `waiter_slot_freed` IS woken when a holder releases
    /// its slot — the positive half of the dedicated-event fix.
    #[test]
    fn a_parked_slot_freed_waiter_wakes_when_a_slot_is_freed() {
        let cap = nz(4).get();
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(4))
                .with_waiter_capacity(nz(cap)),
        );

        // Fill to the cap so `waiter_slot_freed` returns a real listener.
        let mut held: Vec<ProgressListener> = Vec::new();
        for _ in 0..cap {
            held.push(trunk.listen().expect("succeeds up to the cap"));
        }
        let parked = trunk
            .waiter_slot_freed()
            .expect("at the cap, a slot-freed future must be returned");

        // A slot freed on another thread must wake the parked waiter.
        let holder = held.pop().expect("a held slot");
        let handle = thread::spawn(move || {
            drop(holder);
        });

        let woken = parked
            .wait_deadline(std::time::Instant::now() + Duration::from_secs(10))
            .is_some();
        assert!(
            woken,
            "a released slot must wake the caller parked on `waiter_slot_freed`"
        );
        handle.join().unwrap();
    }

    /// `waiter_slot_freed` registers BEFORE re-checking the count (the same
    /// no-missed-wakeup ordering `listen` requires), so a slot freed between
    /// the registration and the check cannot be lost. Bites the old
    /// check-then-listen: with the cap saturated, a simultaneous release on
    /// another thread races the check — a check-first shape can observe "full"
    /// after the release and still return a listener that nothing will ever
    /// wake.
    ///
    /// MUTATION VERIFIED: reordering `waiter_slot_freed` to check the count
    /// first and only then `self.slot_freed.listen()` makes this fail
    /// intermittently-to-deterministically (the release lands in the window);
    /// the register-first shape cannot.
    #[test]
    fn waiter_slot_freed_registers_before_rechecking_the_count() {
        let cap = nz(4).get();
        for _ in 0..200 {
            let trunk = Trunk::new(
                TrunkConfig::for_test()
                    .with_timed_capacity(nz(4))
                    .with_sparse_capacity(nz(4))
                    .with_segment_capacity(nz(4))
                    .with_event_capacity(nz(8))
                    .with_part_capacity(nz(4))
                    .with_waiter_capacity(nz(cap)),
            );
            let mut held: Vec<ProgressListener> = Vec::new();
            for _ in 0..cap {
                held.push(trunk.listen().expect("succeeds up to the cap"));
            }

            // Release one slot concurrently with the `waiter_slot_freed` call.
            let holder = held.pop().expect("a held slot");
            let t = Arc::clone(&trunk);
            let handle = thread::spawn(move || {
                drop(holder);
                // Keep the `Trunk` alive until the waiter below has resolved.
                let _ = &t;
            });

            let fut = trunk.waiter_slot_freed();
            match fut {
                // A slot is free now (the release already landed): the caller
                // must fall through to a live `listen`, not park.
                None => {
                    assert!(
                        trunk.listen().is_some(),
                        "a `None` from `waiter_slot_freed` promises a free slot"
                    );
                }
                // The check saw "full": the registered listener must still be
                // woken by the concurrent release (register-before-recheck).
                Some(listener) => {
                    let woken = listener
                        .wait_deadline(std::time::Instant::now() + Duration::from_millis(50))
                        .is_some();
                    assert!(
                        woken,
                        "a slot freed concurrently with `waiter_slot_freed` must \
                         wake the returned listener (check-then-listen misses it)"
                    );
                }
            }
            handle.join().unwrap();
        }
    }

    /// The decided close-behaviour, asserted: a part remains addressable via
    /// `part_bytes` after its parent segment closes (this trunk's `Trunk`
    /// does not evict/transform parts on `publish_segment`), right up until
    /// `part_capacity`'s ordinary eviction reclaims it — at which point a
    /// client requesting that same part gets `None`, indistinguishable from
    /// "never existed", exactly like every other ring's eviction in this
    /// module.
    ///
    /// MUTATION VERIFIED: adding an eviction step to `publish_segment` that
    /// removes every `PartLog` entry whose `segment_number` matches the
    /// just-closed segment (simulating the rejected "evict a segment's
    /// parts the instant it closes" alternative documented in this module's
    /// docs) makes the first `part_bytes(SegmentSeq::new(1), PartIndex::new(0))` assertion below fail
    /// immediately after `publish_segment` — it returns `None` instead of
    /// `Some(..)`. Recompiled and re-run to confirm the failure, then
    /// reverted.
    #[test]
    fn parts_remain_addressable_after_segment_close_until_ordinary_eviction_reclaims_them() {
        let part_cap = nz(4).get();
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(part_cap)),
        );
        let writer = trunk.segment_writer().unwrap();

        writer.publish_part(part_entry(0xAB, 1, 0));
        writer.publish_segment(segment_entry(1, 1)).unwrap();

        // The part a client just watched roll into a closed segment is
        // still `Some` — the same answer as before the close.
        assert_eq!(
            trunk.part_bytes(SegmentSeq::new(1), PartIndex::new(0)),
            Some(Bytes::from(vec![0xAB; 8])),
            "a just-closed segment's part must still be individually fetchable"
        );
        assert_eq!(trunk.last_closed_segment(), Some(SegmentSeq::new(1)));

        // Flood the part ring with `part_cap` more entries for an unrelated
        // segment — enough to evict the original part via ordinary
        // capacity-based eviction, with no further segment closes involved.
        for i in 0..part_cap as u32 {
            writer.publish_part(part_entry(0xFF, 99, i));
        }

        assert!(
            trunk
                .part_bytes(SegmentSeq::new(1), PartIndex::new(0))
                .is_none(),
            "the part is gone once ordinary part_capacity eviction reclaims \
             it — NOT because its segment closed, but because the ring's own \
             bound was exceeded, exactly like every other ring in this module"
        );
    }

    // === Issue #781: track-set snapshot + generation counter ==============

    /// A freshly-minted `Trunk` announces no tracks yet — `set_tracks` has
    /// never been called, so there is nothing to seed `tracks()`/
    /// `track_generation()` from other than the empty defaults `Trunk::new`
    /// establishes.
    ///
    /// MUTATION VERIFIED: changing `Trunk::new`'s `track_generation: 0` to
    /// `track_generation: 1` makes the second `assert_eq!` below fail — it
    /// reads back `1` instead of `0`. Recompiled and re-run to confirm the
    /// failure, then reverted.
    #[test]
    fn fresh_trunk_has_no_tracks_and_generation_zero() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        assert_eq!(trunk.tracks().len(), 0, "nothing has ever set a track set");
        assert_eq!(trunk.track_generation(), 0);
    }

    /// `set_tracks` is a **whole-set replacement**, not a merge/append, and
    /// bumps the generation by exactly one per call.
    ///
    /// MUTATION VERIFIED: changing `TrunkWriter::set_tracks`'s body to merge
    /// the old set with the new one (`let mut merged = state.tracks.to_vec();
    /// merged.extend(tracks); state.tracks = Arc::from(merged);`) instead of
    /// replacing outright makes the second `assert_eq!` below fail —
    /// `trunk.tracks()`'s track ids read back `[1, 7, 9]` (the old track 1
    /// still present) instead of `[7, 9]`. Recompiled and re-run to confirm
    /// the failure, then reverted.
    #[test]
    fn set_tracks_replaces_the_whole_set_and_bumps_generation_by_one_per_call() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();

        writer.set_tracks(vec![opaque_track(TrackId::new(1))]);
        assert_eq!(
            trunk
                .tracks()
                .iter()
                .map(|t| t.track_id)
                .collect::<Vec<_>>(),
            vec![TrackId::new(1)]
        );
        assert_eq!(trunk.track_generation(), 1);

        // A completely different, larger set: if this were a merge/append
        // rather than a replacement, the old track_id 1 would still be
        // present alongside the two new ones.
        writer.set_tracks(vec![
            opaque_track(TrackId::new(7)),
            opaque_track(TrackId::new(9)),
        ]);
        assert_eq!(
            trunk
                .tracks()
                .iter()
                .map(|t| t.track_id)
                .collect::<Vec<_>>(),
            vec![TrackId::new(7), TrackId::new(9)],
            "set_tracks must replace the set wholesale, not append to it"
        );
        assert_eq!(
            trunk.track_generation(),
            2,
            "generation must advance by exactly one per set_tracks call"
        );
    }

    /// **A10-3.** The snapshot's generation and tracks are one `set_tracks`
    /// call's result, and the cursor reports exactly the changes after it.
    #[test]
    fn backlog_subscription_snapshots_cursor_generation_and_tracks_together() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(16))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        writer.set_tracks(vec![opaque_track(TrackId::new(1))]);
        writer.set_tracks(vec![opaque_track(TrackId::new(2))]);
        let (mut cursor, generation, tracks) = trunk.subscribe_from_backlog_with_tracks();
        assert_eq!(generation, 2);
        assert_eq!(tracks[0].track_id, TrackId::new(2));
        assert_eq!(trunk.tracks_with_generation().0, generation);
        writer.set_tracks(vec![opaque_track(TrackId::new(3))]);
        let mut later = Vec::new();
        while let Some(item) = cursor.poll() {
            if let SampleCursorItem::TracksChanged { generation, .. } = item
                && generation > 2
            {
                later.push(generation);
            }
        }
        assert_eq!(later, vec![3]);
    }

    fn track_marker_trunk(timed_capacity: usize) -> (Arc<Trunk>, TrunkWriter) {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(timed_capacity))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        (trunk, writer)
    }

    /// **A11-2.** Every retained sample is delivered after the marker that
    /// governed it when it was published, for a cursor starting at the oldest
    /// retained sample, across more changes than the old 32-entry log held.
    #[test]
    fn a_backlog_cursor_reads_every_sample_under_its_own_marker() {
        let (trunk, writer) = track_marker_trunk(256);
        let changes = 40u32;
        for id in 1..=changes {
            writer.set_tracks(vec![opaque_track(TrackId::new(id))]);
            writer.publish(
                TrackId::new(id),
                RetentionClass::Timed,
                sample(u8::try_from(id).unwrap(), 1),
            );
        }
        let mut cursor = trunk.subscribe_from_backlog();
        let mut current = 0u32;
        let mut delivered = 0u32;
        while let Some(item) = cursor.poll() {
            match item {
                SampleCursorItem::TracksChanged { tracks, .. } => {
                    current = tracks[0].track_id.value();
                }
                SampleCursorItem::Timed { track_id, .. } => {
                    assert_eq!(track_id.value(), current, "sample under the wrong set");
                    delivered += 1;
                }
                other => panic!("unexpected item {other:?}"),
            }
        }
        assert_eq!(delivered, changes);
    }

    /// **A11-2.** A cursor lagging on the sample ring lands on the marker
    /// governing its first surviving sample, not on the oldest marker.
    #[test]
    fn a_lagging_cursor_gets_the_marker_governing_its_first_sample() {
        let (trunk, writer) = track_marker_trunk(8);
        let mut cursor = trunk.subscribe();
        for id in 1..=20u32 {
            writer.set_tracks(vec![opaque_track(TrackId::new(id))]);
            writer.publish(TrackId::new(id), RetentionClass::Timed, sample(0, 1));
        }
        let mut current = 0u32;
        let mut delivered = 0u32;
        while let Some(item) = cursor.poll() {
            match item {
                SampleCursorItem::TracksChanged { tracks, .. } => {
                    current = tracks[0].track_id.value();
                }
                SampleCursorItem::Timed { track_id, .. } => {
                    assert_eq!(track_id.value(), current, "sample under the wrong set");
                    delivered += 1;
                }
                SampleCursorItem::Lagged { .. } => {}
                other => panic!("unexpected item {other:?}"),
            }
        }
        assert_eq!(delivered, 8);
    }

    /// **A11-2.** Markers the sample ring has moved past are evicted.
    #[test]
    fn markers_are_evicted_once_the_sample_ring_passes_the_next_one() {
        let (trunk, writer) = track_marker_trunk(4);
        for id in 1..=100u32 {
            writer.set_tracks(vec![opaque_track(TrackId::new(id))]);
            writer.publish(TrackId::new(id), RetentionClass::Timed, sample(0, 1));
        }
        let state = trunk.lock_state();
        assert!(state.track_changes.entries.len() <= 5);
        assert_eq!(state.track_changes.published, 100);
    }

    /// **A11-2.** Flapping past the hard cap drops the ungoverned samples
    /// explicitly and carries the current track set.
    #[test]
    fn exceeding_the_marker_cap_reports_tracks_lagged_with_the_current_set() {
        let capacity = u32::try_from(TRACK_CHANGE_LOG_CAPACITY).unwrap();
        let changes = capacity + 8;
        let (trunk, writer) = track_marker_trunk(usize::try_from(changes).unwrap() * 2);
        let mut cursor = trunk.subscribe();
        for id in 1..=changes {
            writer.set_tracks(vec![opaque_track(TrackId::new(id))]);
            writer.publish(TrackId::new(id), RetentionClass::Timed, sample(0, 1));
        }
        let first = cursor.poll().expect("an item");
        let SampleCursorItem::TracksLagged {
            skipped,
            generation,
            tracks,
        } = first
        else {
            panic!("expected TracksLagged, got {first:?}");
        };
        assert_eq!(skipped, 8);
        assert_eq!(generation, u64::from(changes));
        assert_eq!(tracks[0].track_id.value(), changes);
        let mut current = 0u32;
        while let Some(item) = cursor.poll() {
            match item {
                SampleCursorItem::TracksChanged { tracks, .. } => {
                    current = tracks[0].track_id.value();
                }
                SampleCursorItem::Timed { track_id, .. } => {
                    assert_eq!(track_id.value(), current);
                }
                other => panic!("unexpected item {other:?}"),
            }
        }
    }

    #[test]
    fn tracks_changed_is_ordered_against_samples_whenever_the_cursor_reads() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(16))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        let mut cursor = trunk.subscribe_from_backlog();
        writer.set_tracks(vec![opaque_track(TrackId::new(1))]);
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample(1, 4));
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample(2, 4));
        writer.set_tracks(vec![opaque_track(TrackId::new(2))]);
        writer.publish(TrackId::new(2), RetentionClass::Timed, sample(3, 4));

        let mut seen = Vec::new();
        while let Some(item) = cursor.poll() {
            match item {
                SampleCursorItem::TracksChanged { generation, tracks } => {
                    seen.push(format!("gen{generation}:{}", tracks[0].track_id.value()));
                }
                SampleCursorItem::Timed { track_id, sample } => {
                    seen.push(format!("t{}:{}", track_id.value(), sample.data[0]));
                }
                _ => {}
            }
        }
        assert_eq!(
            seen,
            ["gen1:1", "t1:1", "t1:2", "gen2:2", "t2:3"],
            "every sample must be read under the track set it was published under"
        );
    }

    /// `track_generation` is stable across everything that is *not*
    /// `set_tracks` — publishing samples/events/segments/parts must never
    /// bump it, so a consumer polling the generation as a cheap "did the
    /// track set change" check cannot see false positives.
    ///
    /// MUTATION VERIFIED: adding `state.track_generation += 1;` to
    /// `TrunkWriter::publish` (simulating "generation accidentally bumped by
    /// unrelated activity") makes the final `assert_eq!` below fail — the
    /// generation reads back `11` (bumped once per one of the 10 published
    /// samples, on top of the `1` from `set_tracks`) instead of staying at
    /// `1`. Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn generation_is_stable_across_unrelated_activity() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();

        writer.set_tracks(vec![opaque_track(TrackId::new(1))]);
        assert_eq!(trunk.track_generation(), 1);

        for i in 0u8..10 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample(i, 4));
        }
        writer.publish_event(
            basic_event(1),
            EventAnchor::Media(MediaTime::from_90khz_ticks(0)),
        );

        assert_eq!(
            trunk.track_generation(),
            1,
            "publishing samples/events must never bump track_generation"
        );
    }

    /// `set_tracks` wakes a registered [`Trunk::listen`] listener, the same
    /// broad `progress` channel [`SegmentWriter::publish_part`]/
    /// [`SegmentWriter::publish_segment`] already wake — see
    /// [`waiter_is_woken_when_the_awaited_part_lands_and_resolves_to_it`] for
    /// the identical pattern this test mirrors.
    ///
    /// MUTATION VERIFIED: removing `self.trunk.progress.notify(usize::MAX);`
    /// from `TrunkWriter::set_tracks` makes `listener.wait_deadline(..)`
    /// time out (`false`) instead of waking (`true`) within the 10s bound
    /// used below. Recompiled and re-run to confirm the failure, then
    /// reverted.
    #[test]
    fn set_tracks_wakes_a_registered_listener() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = Arc::new(trunk.writer().unwrap());

        // Register BEFORE the change — the documented no-missed-wakeup
        // ordering every other `listen()` test in this module follows.
        let listener = trunk.listen().expect("first registration must succeed");

        let bg_writer = Arc::clone(&writer);
        let handle = thread::spawn(move || {
            bg_writer.set_tracks(vec![opaque_track(TrackId::new(1))]);
        });

        // Same generous, machine-independent bound as this module's other
        // wake tests — see their comments for why 10s asserts only "it woke
        // at all", not "it woke fast".
        let woken = listener.wait_deadline(std::time::Instant::now() + Duration::from_secs(10));
        assert!(woken, "listener must wake on set_tracks, not park forever");
        handle.join().unwrap();

        assert_eq!(trunk.track_generation(), 1);
    }

    /// A panic on another thread while it holds `state` must not break later
    /// calls. `parking_lot::Mutex` has no poisoning, so there is nothing to
    /// recover from — the test pins that no future change reintroduces a
    /// poisoning lock (a `.lock().unwrap()` on the std type would turn this
    /// panic into a permanent one).
    #[test]
    fn subscriber_side_panic_while_holding_the_lock_does_not_poison_later_calls() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();

        let trunk_for_panic = Arc::clone(&trunk);
        let handle = thread::spawn(move || {
            let _guard = trunk_for_panic.state.lock();
            panic!("simulated panic while holding Trunk::state");
        });
        assert!(
            handle.join().is_err(),
            "setup: the thread must have panicked"
        );

        writer.publish(TrackId::new(1), RetentionClass::Timed, sample(1, 4));
        assert_eq!(
            trunk.timed_len(),
            1,
            "publish after the panic must take effect"
        );
        assert!(
            trunk.state.try_lock().is_some(),
            "the lock must be free after the panicking holder unwound"
        );
    }

    /// A segment must never be observable before the samples it was built
    /// from — the guarantee the single lock gave structurally and a split
    /// would keep by program order + rest-then-samples read order.
    #[test]
    fn segment_never_overtakes_its_samples_under_a_split_lock() {
        const ROUNDS: u32 = 2_000;
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4096))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4096))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        let seg_writer = trunk.segment_writer().unwrap();
        let mut seg_samples = trunk.subscribe();
        let mut watcher_samples = trunk.subscribe();
        let mut watcher_segments = trunk.subscribe_segments();

        let ingest = thread::spawn(move || {
            for i in 0..ROUNDS {
                writer.publish(
                    TrackId::new(1),
                    RetentionClass::Timed,
                    sample((i % 251) as u8, 4),
                );
            }
        });
        // The "segmenter": publishes segment k only after polling k samples.
        let segmenter = thread::spawn(move || {
            let mut seen = 0u32;
            let mut seq = 1u32;
            while seq <= ROUNDS {
                if let Some(SampleCursorItem::Timed { .. }) = seg_samples.poll() {
                    seen += 1;
                    if seen == seq {
                        seg_writer.publish_segment(segment_entry(0, seq)).unwrap();
                        seq += 1;
                    }
                }
            }
        });
        // The watcher: for each segment it sees (segment state first), the
        // sample cursor (sample state second) must already be able to
        // deliver at least `seq` samples.
        let mut delivered = 0u32;
        let mut segs = 0u32;
        while segs < ROUNDS {
            if let Some(SegmentCursorItem::Segment(entry)) = watcher_segments.poll() {
                segs += 1;
                while delivered < entry.sequence_number.value() {
                    match watcher_samples.poll() {
                        Some(SampleCursorItem::Timed { .. }) => delivered += 1,
                        Some(_) => {}
                        None => panic!(
                            "segment {} visible but only {delivered} samples deliverable",
                            entry.sequence_number
                        ),
                    }
                }
            }
        }
        ingest.join().unwrap();
        segmenter.join().unwrap();
    }

    /// `SegmentWriter::try_publish_segment` lets a single thread that owns
    /// *both* the writer and the pin's own draining loop make progress
    /// without ever blocking itself — exactly the case
    /// `SegmentWriter::publish_segment`'s unconditional block cannot
    /// service: on one thread, nothing else could ever call `poll` to
    /// release the pin.
    ///
    /// MUTATION VERIFIED: changing `try_publish_segment`'s
    /// `if must_wait { return Err(entry); }` to instead call
    /// `self.publish_segment(entry).unwrap(); return Ok(());` (falling back to the
    /// blocking path) was run once on this single-threaded test and, as
    /// expected, never returned — confirmed by wrapping the call in a
    /// `thread::spawn` + bounded `recv_timeout`, which timed out instead of
    /// completing. Reverted immediately (not left in the suite, since a
    /// genuinely-hanging assertion would stall the whole run); this is why
    /// the mutation transcript is reported narratively here rather than as
    /// a recompiled/rerun in-place edit like this module's other entries.
    #[test]
    fn try_publish_segment_lets_a_single_thread_drain_its_own_pin() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(10))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        let mut cursor = trunk.pin_segments(ArchiveOverrun::StallIngest);

        // Fills the one-entry segment log.
        writer
            .try_publish_segment(segment_entry(1, 1))
            .expect("room for the first segment");

        // A second publish would need to evict seq 1, which the
        // `StallIngest` pin has not consumed yet: this must be reported
        // immediately as `Err`, not block — there is no other thread on
        // this test that could ever drain it.
        let entry2 = match writer.try_publish_segment(segment_entry(2, 2)) {
            Err(TryPublishSegmentError::WouldStall(entry)) => entry,
            other => panic!(
                "must report WouldStall (Err) instead of silently evicting \
                 the un-consumed seq 1: {other:?}"
            ),
        };
        assert_eq!(
            trunk.segment_len(),
            1,
            "seq 1 must not have been evicted yet"
        );

        // This single thread drains the pin itself — exactly what a
        // caller's own retry loop is expected to do between attempts (see
        // `try_publish_segment`'s doc example).
        assert!(matches!(cursor.poll(), Some(SegmentCursorItem::Segment(_))));

        // The retry now succeeds, without this thread ever having blocked.
        writer
            .try_publish_segment(entry2)
            .expect("must succeed once the pin has advanced past seq 1");
        assert_eq!(trunk.segment_len(), 1);
        assert_eq!(trunk.last_closed_segment(), Some(SegmentSeq::new(2)));
    }

    /// `SegmentWriter::publish_segment`'s block on a stuck
    /// `ArchiveOverrun::StallIngest` pin is bounded, not permanent: past
    /// `STALL_INGEST_MAX_WAIT` it gives up and evicts anyway, exactly like
    /// `ArchiveOverrun::Gap` would, rather than hanging the calling thread
    /// forever. This is what turns the single-thread deadlock case (this
    /// same thread also owns the only cursor that could ever drain the
    /// pin) into a bounded delay instead of a permanent hang.
    #[test]
    fn publish_segment_blocking_path_is_bounded_not_permanent() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(10))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        // A pin that is never, ever drained on this single thread.
        let mut cursor = trunk.pin_segments(ArchiveOverrun::StallIngest);

        writer.publish_segment(segment_entry(1, 1)).unwrap();

        // This call would block forever pre-fix (nothing ever drains the
        // pin above); post-fix it returns once the test-sized
        // `STALL_INGEST_MAX_WAIT` elapses. Run on a background thread and
        // observed through a channel with a generous bound, so a
        // regression (an unbounded wait) fails this test instead of
        // hanging the whole suite — the same pattern this module's other
        // cross-thread wake tests already use.
        let (done_tx, done_rx) = mpsc::channel();
        let writer = Arc::new(writer);
        let bg_writer = Arc::clone(&writer);
        let handle = thread::spawn(move || {
            bg_writer.publish_segment(segment_entry(2, 2)).unwrap();
            done_tx.send(()).unwrap();
        });
        done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("publish_segment must give up and return within its bounded wait");
        handle.join().unwrap();

        assert_eq!(
            trunk.segment_len(),
            1,
            "seq 1 was evicted to make room for seq 2"
        );
        assert_eq!(trunk.last_closed_segment(), Some(SegmentSeq::new(2)));

        // The pin's guarantee was broken by the bound, not silently
        // downgraded to ordinary `Gap` loss: its cursor must report
        // `Terminated`, exactly `ArchiveOverrun::Terminate`'s own signal.
        assert!(
            matches!(cursor.poll(), Some(SegmentCursorItem::Terminated)),
            "an expired StallIngest wait must terminate the pin, not \
             silently gap it"
        );
    }

    // --- Writer re-issue / reconnect (T5, issue #1082) --------------------

    /// The main T5 regression test: an already-subscribed `SampleCursor`,
    /// never resubscribed, keeps reading across a `TrunkWriter` drop +
    /// re-issue (a source reconnect) — A's samples, exactly one
    /// `Discontinuity`, then B's samples, in order.
    ///
    /// Verified to fail pre-fix by temporarily reverting two things in a
    /// scratch copy of this file (backed up first, no `git stash`):
    /// (1) removing `impl Drop for TrunkWriter` makes `trunk.writer()`'s
    /// second call return `None` instead of `Some` — the whole scenario
    /// cannot even be set up, since a dropped writer's slot is never
    /// released; (2) with the `Drop` restored but the `writer_issued_once`/
    /// `WriterHandover` recording in `Trunk::writer` reverted to nothing,
    /// the cursor instead sees A's two samples immediately followed by B's
    /// two samples with **no** `Discontinuity` in between — the middle
    /// `poll()` in this test returns a `Timed` sample instead, failing the
    /// `matches!(.., SampleCursorItem::Discontinuity)` assertion. Both
    /// reverts were compiled, run, confirmed failing exactly as described,
    /// then restored.
    #[test]
    fn writer_handover_keeps_subscribers_reading_across_a_reconnect() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(10))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut cursor = trunk.subscribe();

        {
            let writer_a = trunk.writer().expect("first take succeeds");
            writer_a.publish(TrackId::new(1), RetentionClass::Timed, sample(0xAA, 4));
            writer_a.publish(TrackId::new(1), RetentionClass::Timed, sample(0xAB, 4));
        } // A dropped here — its slot must be released.

        let writer_b = trunk
            .writer()
            .expect("re-issue after the first writer was dropped must succeed");
        writer_b.publish(TrackId::new(1), RetentionClass::Timed, sample(0xBA, 4));
        writer_b.publish(TrackId::new(1), RetentionClass::Timed, sample(0xBB, 4));

        for expected in [0xAAu8, 0xAB] {
            match cursor.poll() {
                Some(SampleCursorItem::Timed { sample, .. }) => {
                    assert_eq!(sample.data.as_ref(), &[expected; 4]);
                }
                other => panic!("expected A's sample 0x{expected:02X}, got {other:?}"),
            }
        }

        assert!(
            matches!(cursor.poll(), Some(SampleCursorItem::Discontinuity)),
            "exactly one Discontinuity must appear between A's data and B's"
        );

        for expected in [0xBAu8, 0xBB] {
            match cursor.poll() {
                Some(SampleCursorItem::Timed { sample, .. }) => {
                    assert_eq!(sample.data.as_ref(), &[expected; 4]);
                }
                other => panic!("expected B's sample 0x{expected:02X}, got {other:?}"),
            }
        }

        assert!(
            cursor.poll().is_none(),
            "no extra Discontinuity or data beyond what was published"
        );
    }

    #[test]
    fn back_to_back_writer_reissues_with_no_data_between_report_one_discontinuity() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(10))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut cursor = trunk.subscribe();
        {
            let a = trunk.writer().expect("first take succeeds");
            a.publish(TrackId::new(1), RetentionClass::Timed, sample(0xAA, 4));
        }
        drop(trunk.writer().expect("second take succeeds"));
        let c = trunk.writer().expect("third take succeeds");
        c.publish(TrackId::new(1), RetentionClass::Timed, sample(0xCC, 4));

        let mut seq = Vec::new();
        while let Some(it) = cursor.poll() {
            seq.push(match it {
                SampleCursorItem::Timed { .. } => "timed",
                SampleCursorItem::Discontinuity => "DISC",
                other => panic!("unexpected item: {other:?}"),
            });
        }
        assert_eq!(seq, vec!["timed", "DISC", "timed"], "got {seq:?}");
    }

    /// Adversarial-review finding: a writer hand-off gates BOTH classes on
    /// its own per-class position, not just whichever class happens to
    /// reach it first — otherwise a `Sparse`-only publish from the new
    /// writer can overtake the old writer's still-undelivered `Timed`
    /// backlog and the `Discontinuity` itself, because the `Sparse` axis
    /// alone was already "caught up" (nothing was published to it before
    /// the hand-off, so its own threshold is trivially satisfied).
    ///
    /// MUTATION VERIFIED: reverting `SampleCursor::poll`'s `sparse_blocked`/
    /// `timed_blocked` gating (serve `Sparse` unconditionally once ready,
    /// the pre-fix shape) makes this test's final assertion fail: `seq` is
    /// `["A-timed", "B-sparse", "DISC"]` instead of the expected
    /// `["A-timed", "DISC", "B-sparse"]` — B's sparse item is delivered
    /// *before* the Discontinuity that should have preceded it. Recompiled
    /// and re-run to confirm the failure, then reverted.
    #[test]
    fn discontinuity_gates_both_classes_not_just_the_one_that_catches_up_first() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(10))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut cursor = trunk.subscribe();
        {
            let a = trunk.writer().expect("first take succeeds");
            a.publish(TrackId::new(1), RetentionClass::Timed, sample(0xAA, 4));
        }
        let b = trunk
            .writer()
            .expect("re-issue after the first writer was dropped must succeed");
        b.publish(TrackId::new(2), RetentionClass::Sparse, sample(0xBB, 4));

        let mut seq = Vec::new();
        while let Some(it) = cursor.poll() {
            seq.push(match it {
                SampleCursorItem::Timed { .. } => "A-timed",
                SampleCursorItem::Sparse { .. } => "B-sparse",
                SampleCursorItem::Discontinuity => "DISC",
                other => panic!("unexpected item: {other:?}"),
            });
        }
        assert_eq!(seq, vec!["A-timed", "DISC", "B-sparse"], "got {seq:?}");
    }

    /// The segment+parts ring group's counterpart: a non-pinning
    /// `SegmentCursor`, never resubscribed, keeps reading segments across a
    /// `SegmentWriter` drop + re-issue, in sequence order. (No
    /// `Discontinuity`-equivalent marker exists on this side — only the
    /// sample ring group tracks `WriterHandover`s — so this test's bar is
    /// "does not orphan", the same bar `Drop for SegmentWriter` exists for.)
    ///
    /// Verified to fail pre-fix the same way as the sample-ring test above:
    /// with `impl Drop for SegmentWriter` removed (scratch copy, restored
    /// after), `trunk.segment_writer()`'s second call returns `None`, so
    /// writer B can never be taken at all.
    #[test]
    fn segment_writer_handover_keeps_subscriber_reading_across_a_reconnect() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(10))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut cursor = trunk.subscribe_segments();

        {
            let writer_a = trunk.segment_writer().expect("first take succeeds");
            writer_a.publish_segment(segment_entry(0xAA, 1)).unwrap();
            writer_a.publish_segment(segment_entry(0xAB, 2)).unwrap();
        } // A dropped here.

        let writer_b = trunk
            .segment_writer()
            .expect("re-issue after the first segment writer was dropped must succeed");
        writer_b.publish_segment(segment_entry(0xBA, 3)).unwrap();
        writer_b.publish_segment(segment_entry(0xBB, 4)).unwrap();

        for expected_seq in 1..=4u32 {
            match cursor.poll() {
                Some(SegmentCursorItem::Segment(entry)) => {
                    assert_eq!(entry.sequence_number, SegmentSeq::new(expected_seq));
                }
                other => panic!("expected Segment({expected_seq}), got {other:?}"),
            }
        }
        assert!(cursor.poll().is_none());
    }

    /// Taking a second writer while the first is still alive must still be
    /// refused — the re-issue fix must not weaken the single-writer-at-a-time
    /// invariant. Not a "fails pre-fix" test (this behaviour never changed);
    /// a regression guard for the invariant the re-issue fix sits next to.
    #[test]
    fn writer_still_refused_while_the_first_is_alive() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let _writer_a = trunk.writer().expect("first take succeeds");
        assert!(
            trunk.writer().is_none(),
            "a second concurrent TrunkWriter must still be refused"
        );

        let _segment_writer_a = trunk.segment_writer().expect("first take succeeds");
        assert!(
            trunk.segment_writer().is_none(),
            "a second concurrent SegmentWriter must still be refused"
        );
    }

    /// More than `WRITER_HANDOVER_LOG_CAPACITY` hand-offs happen while a
    /// subscribed cursor never polls: the specific `WriterHandover` markers
    /// this cursor missed are gone (the backlog is bounded), but that must
    /// surface as `HandoversLagged`, not vanish silently.
    ///
    /// MUTATION VERIFIED (scratch copy, restored after): reverting
    /// `SampleCursor::poll`'s handover-backlog-overflow arm from
    /// `return Some(SampleCursorItem::HandoversLagged { skipped })` back to
    /// the pre-fix silent catch-up (`self.handovers_consumed =
    /// state.handovers.base;` with no `return`) makes this test's first
    /// assertion fail: `poll()` returns the first `Timed` sample directly,
    /// with no loss report at all, instead of the expected
    /// `HandoversLagged { skipped: 4 }`. Compiled, run, confirmed failing,
    /// then reverted.
    #[test]
    fn handover_backlog_overflow_reports_handovers_lagged_not_silence() {
        // Timed/Sparse rings sized so they never themselves evict anything
        // across this test — the only overflow exercised here is the
        // (much smaller, fixed) handover backlog.
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(1_000))
                .with_sparse_capacity(nz(1_000))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut cursor = trunk.subscribe();

        let total_takes = WRITER_HANDOVER_LOG_CAPACITY + 5;
        for _ in 0..total_takes {
            let w = trunk.writer().expect("reissue must keep succeeding");
            w.publish(TrackId::new(1), RetentionClass::Timed, sample(0x01, 4));
        } // each writer dropped at the end of its own iteration

        // The first take never records a `WriterHandover` (nothing to
        // report yet); every later re-issue does.
        let pushes = total_takes - 1;
        let expected_skipped = (pushes - WRITER_HANDOVER_LOG_CAPACITY) as u64;

        match cursor.poll() {
            Some(SampleCursorItem::HandoversLagged { skipped }) => {
                assert_eq!(skipped, expected_skipped);
            }
            other => {
                panic!("expected HandoversLagged {{ skipped: {expected_skipped} }}, got {other:?}")
            }
        }

        // The remaining, still-resident handovers (the newest
        // `WRITER_HANDOVER_LOG_CAPACITY` of them — only the oldest 4 were
        // evicted and folded into the `Lagged` above) are still
        // individually reportable, so further `Discontinuity` items are
        // expected as the cursor reaches each one's position; what matters
        // is that every published sample still arrives, and nothing panics
        // or loops forever.
        let mut timed_count = 0;
        while let Some(item) = cursor.poll() {
            if matches!(item, SampleCursorItem::Timed { .. }) {
                timed_count += 1;
            }
        }
        assert_eq!(
            timed_count, total_takes,
            "every published sample must still be delivered"
        );
    }

    // --- Adversarial-review round 2 findings (retained, monotonic --------
    // --- sequence numbers, positional boundaries) -------------------------

    /// `Trunk::part_bytes` must resolve a reused `(segment_number,
    /// part_index)` pair to the MOST RECENT entry, not a stale one from an
    /// earlier `SegmentWriter` round — `publish_part` itself places no
    /// monotonicity restriction on an in-progress segment's parts (only
    /// `publish_segment` rejects a non-monotonic `sequence_number`), so this
    /// is a real, currently-reachable case at the `Trunk` API level.
    ///
    /// MUTATION VERIFIED: reverting `part_bytes`'s `.iter().rev().find(..)`
    /// back to a plain front-to-back `.iter().find(..)` makes the final
    /// assertion fail: `part_bytes(SegmentSeq::new(1), PartIndex::new(0))` returns `b"old"` instead of the
    /// expected `b"new"`. Recompiled and re-run to confirm the failure,
    /// then reverted.
    #[test]
    fn part_bytes_reused_segment_number_returns_the_most_recent() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        {
            let w = trunk.segment_writer().unwrap();
            w.publish_part(PartEntry::new(
                Bytes::from_static(b"old"),
                SegmentSeq::new(1),
                PartIndex::new(0),
                Duration::from_millis(200),
                true,
            ));
        }
        let w2 = trunk.segment_writer().unwrap();
        w2.publish_part(PartEntry::new(
            Bytes::from_static(b"new"),
            SegmentSeq::new(1),
            PartIndex::new(0),
            Duration::from_millis(200),
            true,
        ));
        assert_eq!(
            trunk
                .part_bytes(SegmentSeq::new(1), PartIndex::new(0))
                .unwrap()
                .as_ref(),
            b"new"
        );
    }

    /// `Trunk::events_in_segment` for a currently-OPEN reused segment number
    /// must not be hidden by a stale, chronologically-earlier "next
    /// boundary" found by matching on `segment_number + 1` — segment 2's
    /// start from a previous round predates the reused segment 1's start,
    /// so looking it up by number inverts the range into one nothing can
    /// ever fall inside.
    ///
    /// MUTATION VERIFIED: reverting `events_in_segment`'s positional
    /// `segment_starts.get(chosen_idx + 1)` end-boundary lookup back to
    /// searching by number (`.rev().find(|(n, _)| *n == segment_number + 1)`)
    /// makes the assertion fail: `events_in_segment(SegmentSeq::new(1)).len()` is `0` instead
    /// of the expected `1` — the stale segment-2 boundary (start 90_000)
    /// inverts the range against the reused segment-1 start (200_000).
    /// Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn events_in_open_reused_segment_not_hidden_by_a_stale_next_boundary() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        let sw = trunk.segment_writer().unwrap();
        sw.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(0));
        sw.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(90_000));
        sw.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(200_000)); // reused, seg 2 not yet re-noted
        writer.publish_event(
            basic_event(7),
            EventAnchor::Segment {
                segment_number: SegmentSeq::new(1),
                delta: 1_500,
            },
        );
        assert_eq!(
            trunk.events_in_segment(SegmentSeq::new(1)).len(),
            1,
            "open reused segment 1 must contain the event"
        );
    }

    /// `SegmentWriter::try_publish_segment` must mark an
    /// `ArchiveOverrun::Terminate` pin terminated only when an eviction
    /// actually happens THIS call — not merely because the pin scan
    /// happened to consider it while a *different* pin (`StallIngest`)
    /// forced the whole call to return `Err` without evicting anything at
    /// all.
    ///
    /// MUTATION VERIFIED: reverting `try_publish_segment` to its pre-fix
    /// single-pass shape (scan pins once, apply `Terminate`'s side effect
    /// unconditionally, THEN check `must_wait` and possibly return `Err`)
    /// makes the final assertion fail: `term.poll()` returns
    /// `Some(SegmentCursorItem::Terminated)` instead of the expected
    /// `Some(SegmentCursorItem::Segment(_))` — the `Terminate` pin was
    /// marked terminated for an eviction of seq 2 that never actually
    /// happened (the call returned `Err` because of the `StallIngest` pin),
    /// so it can no longer read seq 1, which is still genuinely resident.
    /// Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn try_publish_segment_does_not_terminate_a_pin_for_an_eviction_that_never_happened() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(10))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let w = trunk.segment_writer().unwrap();
        let _stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut term = trunk.pin_segments(ArchiveOverrun::Terminate);
        w.try_publish_segment(segment_entry(1, 1))
            .expect("room for the first segment");
        assert!(matches!(
            w.try_publish_segment(segment_entry(2, 2)),
            Err(TryPublishSegmentError::WouldStall(_))
        ));
        // seq 1 is still resident; the Terminate pin must still read it —
        // it must not have been marked terminated for an eviction that,
        // because of the StallIngest pin, never actually happened.
        assert_eq!(trunk.segment_len(), 1);
        let it = term.poll();
        assert!(
            matches!(it, Some(SegmentCursorItem::Segment(_))),
            "got {it:?}"
        );
    }

    /// The blocking publish applies `Terminate`'s side effect only once the
    /// eviction is committed, as the non-blocking one does: while a
    /// `StallIngest` pin holds the publisher parked, a `Terminate` pin on the
    /// same oldest entry can still read it.
    #[test]
    fn publish_segment_does_not_terminate_a_pin_while_a_stall_pin_holds_the_eviction() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(10))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = Arc::new(trunk.segment_writer().unwrap());
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut term = trunk.pin_segments(ArchiveOverrun::Terminate);
        writer.publish_segment(segment_entry(1, 1)).unwrap();

        let blocked_writer = Arc::clone(&writer);
        let handle = thread::spawn(move || {
            blocked_writer.publish_segment(segment_entry(2, 2)).unwrap();
        });
        wait_until_stalled(&trunk, 1);

        let read = term.poll();
        assert!(
            matches!(read, Some(SegmentCursorItem::Segment(_))),
            "the Terminate pin was terminated for an eviction still on hold: {read:?}"
        );
        assert!(matches!(stall.poll(), Some(SegmentCursorItem::Segment(_))));
        handle.join().unwrap();
    }

    /// `SegmentWriter::expire_stalled_pins` lets a caller with its own
    /// non-blocking retry queue force the same give-up decision
    /// `publish_segment`'s bounded wait would eventually make, without ever
    /// blocking — the mechanism `multimux::ProgramSegmenter`'s bounded
    /// pending-segment queue needs (issue #1082's T7/T6 findings).
    #[test]
    fn expire_stalled_pins_terminates_on_demand_without_blocking() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(10))
                .with_sparse_capacity(nz(10))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let w = trunk.segment_writer().unwrap();
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);

        // A no-op: nothing has even been published yet, so nothing can be
        // blocking eviction.
        assert_eq!(w.expire_stalled_pins(), 0);

        w.publish_segment(segment_entry(1, 1)).unwrap();

        // Fills capacity; a second entry would need to evict seq 1, which
        // the never-drained `stall` pin blocks — `try_publish_segment`
        // reports it non-blockingly rather than actually stalling.
        assert!(w.try_publish_segment(segment_entry(2, 2)).is_err());

        // Force the give-up decision on demand, without blocking:
        assert_eq!(
            w.expire_stalled_pins(),
            1,
            "exactly the one blocking StallIngest pin must be terminated"
        );
        assert!(
            matches!(stall.poll(), Some(SegmentCursorItem::Terminated)),
            "the pin's cursor must see Terminated, exactly ArchiveOverrun::Terminate's own signal"
        );

        // The retry now succeeds, without this thread ever having blocked.
        w.try_publish_segment(segment_entry(2, 2))
            .expect("must succeed once the blocking pin has been terminated");
        assert_eq!(trunk.last_closed_segment(), Some(SegmentSeq::new(2)));
    }

    /// [`Trunk::parts_in_segment`] must find a still-open segment's parts
    /// even when a *later* segment's opening part has already landed in the
    /// ring ahead of it — exactly what a live LL-HLS producer does the
    /// moment it starts buffering segment N+1's first part before segment
    /// N's own close has been queued (`multimux::source::segment`'s own
    /// stream-order publishing still allows this: only the *pending-queue*
    /// order is fixed, and a segment that is not itself stuck is queued
    /// (and drained) immediately, well before this method's caller ever
    /// looks).
    ///
    /// MUTATION VERIFIED: with the from-the-back `take_while` isolation this
    /// method used before (stopping at the first entry whose
    /// `segment_number != segment_number`), this test's
    /// `assert_eq!(trunk.parts_in_segment(SegmentSeq::new(1)).len(), 2, ...)` fails: actual
    /// `0` (the tail entry is segment 2's part, so the `take_while` stops
    /// immediately, before ever reaching either of segment 1's two parts) —
    /// segment 1's still-open parts vanish from the query entirely, which
    /// would silently drop its `#EXT-X-PART` tags from a served LL-HLS
    /// playlist. Recompiled with the `take_while` version restored, re-ran
    /// to confirm this exact failure, then reverted to the plain-filter
    /// fix.
    #[test]
    fn parts_in_segment_finds_open_segments_parts_even_after_a_later_segments_part_arrives() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let w = trunk.segment_writer().unwrap();
        w.publish_part(PartEntry::new(
            Bytes::from_static(b"a"),
            SegmentSeq::new(1),
            PartIndex::new(0),
            Duration::from_millis(200),
            true,
        ));
        w.publish_part(PartEntry::new(
            Bytes::from_static(b"b"),
            SegmentSeq::new(1),
            PartIndex::new(1),
            Duration::from_millis(200),
            false,
        ));
        // Segment 2's opening part, already in the ring while segment 1 is
        // still open (not yet closed via `publish_segment`/
        // `try_publish_segment`) — the exact interleaving
        // `ProgramSegmenter::publish_in_stream_order` still permits, and
        // the shape this method must stay correct against.
        w.publish_part(PartEntry::new(
            Bytes::from_static(b"c"),
            SegmentSeq::new(2),
            PartIndex::new(0),
            Duration::from_millis(200),
            true,
        ));

        assert_eq!(
            trunk.parts_in_segment(SegmentSeq::new(1)).len(),
            2,
            "the still-open segment 1's own two parts must not vanish"
        );
        assert_eq!(
            trunk.parts_in_segment(SegmentSeq::new(2)).len(),
            1,
            "segment 2's own opening part must resolve independently"
        );
    }

    #[test]
    fn segment_start_time_returns_reported_start() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(4))
                .with_part_capacity(nz(4)),
        );
        let writer = trunk.segment_writer().unwrap();
        writer.note_segment_start(SegmentSeq::new(7), MediaTime::from_90khz_ticks(12345));
        assert_eq!(
            trunk.segment_start_time(SegmentSeq::new(7)),
            Some(MediaTime::from_90khz_ticks(12345))
        );
    }

    #[test]
    fn segment_start_time_unknown_seq_is_none() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(4))
                .with_part_capacity(nz(4)),
        );
        let writer = trunk.segment_writer().unwrap();
        writer.note_segment_start(SegmentSeq::new(7), MediaTime::from_90khz_ticks(12345));
        assert_eq!(trunk.segment_start_time(SegmentSeq::new(8)), None);
    }

    #[test]
    fn segment_start_time_evicted_returns_none() {
        // event_capacity == 2 => segment_starts capacity == 2.
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(2))
                .with_part_capacity(nz(4)),
        );
        let writer = trunk.segment_writer().unwrap();
        writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(100));
        writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(200));
        writer.note_segment_start(SegmentSeq::new(3), MediaTime::from_90khz_ticks(300));
        // seq 1 evicted from the bounded table.
        assert_eq!(trunk.segment_start_time(SegmentSeq::new(1)), None);
        assert_eq!(
            trunk.segment_start_time(SegmentSeq::new(2)),
            Some(MediaTime::from_90khz_ticks(200))
        );
        assert_eq!(
            trunk.segment_start_time(SegmentSeq::new(3)),
            Some(MediaTime::from_90khz_ticks(300))
        );
    }

    #[test]
    fn segment_start_time_two_segments_distinct() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(4))
                .with_part_capacity(nz(4)),
        );
        let writer = trunk.segment_writer().unwrap();
        writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(1000));
        writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(2000));
        assert_eq!(
            trunk.segment_start_time(SegmentSeq::new(1)),
            Some(MediaTime::from_90khz_ticks(1000))
        );
        assert_eq!(
            trunk.segment_start_time(SegmentSeq::new(2)),
            Some(MediaTime::from_90khz_ticks(2000))
        );
    }

    // === Audit 21 finding 58: loss accounting from a non-zero position ====

    /// A cursor that has already read part of the ring loses only what it had
    /// not read yet: `base - consumed`, not `base + consumed` and not the whole
    /// `base`.
    #[test]
    fn timed_lag_is_counted_from_the_cursor_position() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut cursor = trunk.subscribe();
        let writer = trunk.writer().unwrap();

        for i in 0u8..4 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample(i, 4));
        }
        let seen: Vec<u8> = drain(&mut cursor, 2)
            .iter()
            .map(|item| timed_data(item).unwrap().1.data[0])
            .collect();
        assert_eq!(seen, vec![0, 1], "the cursor read the first two");
        for i in 4u8..12 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample(i, 4));
        }
        // Capacity 4 with 12 published: base is 8. The cursor was at 2, so it
        // lost entries 2..8 — six of them.
        match cursor.poll() {
            Some(SampleCursorItem::Lagged { skipped }) => assert_eq!(skipped, 6),
            other => panic!("expected Lagged {{ skipped: 6 }}, got {other:?}"),
        }
        let rest: Vec<u8> = drain(&mut cursor, 4)
            .iter()
            .map(|item| timed_data(item).unwrap().1.data[0])
            .collect();
        assert_eq!(rest, vec![8, 9, 10, 11]);
        assert!(
            cursor.poll().is_none(),
            "a cursor that has consumed exactly to `base` is not lagging"
        );
    }

    /// The same accounting for the sparse (`Degraded`) ring.
    #[test]
    fn sparse_lag_is_counted_from_the_cursor_position() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut cursor = trunk.subscribe();
        let writer = trunk.writer().unwrap();

        for i in 0u8..4 {
            writer.publish(TrackId::new(1), RetentionClass::Sparse, sample(i, 4));
        }
        assert_eq!(drain(&mut cursor, 2).len(), 2, "the cursor read two");
        for i in 4u8..12 {
            writer.publish(TrackId::new(1), RetentionClass::Sparse, sample(i, 4));
        }
        match cursor.poll() {
            Some(SampleCursorItem::Degraded { skipped }) => assert_eq!(skipped, 6),
            other => panic!("expected Degraded {{ skipped: 6 }}, got {other:?}"),
        }
        // The four still-resident entries arrive, then the cursor is caught up
        // and reports nothing (not a zero-skip `Degraded`).
        assert!(
            matches!(cursor.poll(), Some(SampleCursorItem::Sparse { .. })),
            "the first item after the loss report is data, not a zero-skip loss"
        );
        assert_eq!(drain(&mut cursor, 3).len(), 3);
        assert!(
            cursor.poll().is_none(),
            "a sparse cursor that has consumed exactly to `base` is not lagging"
        );
    }

    /// A cursor that fell behind the fixed handover backlog reports how many
    /// hand-offs it missed **past its own position**, not the whole backlog.
    #[test]
    fn handover_lag_is_counted_from_the_cursor_position() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(1_000))
                .with_sparse_capacity(nz(1_000))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut cursor = trunk.subscribe();

        // Three writer takes, all of whose samples the cursor reads: two
        // hand-off markers are reported and consumed (the first take records
        // none), so its handover position is 2.
        for _ in 0..3 {
            let w = trunk.writer().expect("take");
            w.publish(TrackId::new(1), RetentionClass::Timed, sample(0x01, 4));
        }
        let mut samples = 0;
        let mut discontinuities = 0;
        while let Some(item) = cursor.poll() {
            match item {
                SampleCursorItem::Timed { .. } => samples += 1,
                SampleCursorItem::Discontinuity => discontinuities += 1,
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(samples, 3);
        assert_eq!(discontinuities, 2, "two hand-offs between three takes");

        // Overflow the handover backlog well past that position.
        for _ in 0..WRITER_HANDOVER_LOG_CAPACITY + 5 {
            let w = trunk.writer().expect("reissue");
            w.publish(TrackId::new(1), RetentionClass::Timed, sample(0x02, 4));
        }
        let base = trunk.lock_state().handovers.base;
        match cursor.poll() {
            Some(SampleCursorItem::HandoversLagged { skipped }) => {
                assert_eq!(skipped, base - 2, "five markers past the cursor's own");
            }
            other => panic!("expected HandoversLagged, got {other:?}"),
        }
    }

    /// The segment and event cursors count their loss from their own read
    /// position too, and a pinning cursor reports the gap it missed.
    #[test]
    fn segment_and_event_lag_is_counted_from_the_cursor_position() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(4))
                .with_part_capacity(nz(8)),
        );
        let pinning = trunk.pin_segments(ArchiveOverrun::Gap);
        let writer = trunk.segment_writer().unwrap();
        for seq in 1..=12u32 {
            writer
                .publish_segment(segment_entry(u8::try_from(seq).unwrap(), seq))
                .expect("a Gap pin never blocks");
        }
        // Capacity 4, 12 published: base 8, and the pin read none of them.
        let mut pinning = pinning;
        match pinning.poll() {
            Some(SegmentCursorItem::Gap { skipped }) => assert_eq!(skipped, 8),
            other => panic!("expected Gap {{ skipped: 8 }}, got {other:?}"),
        }

        let sample_writer = trunk.writer().unwrap();
        let mut events = trunk.subscribe_events();
        for id in 0..4u32 {
            sample_writer.publish_event(
                basic_event(id),
                EventAnchor::Media(MediaTime::from_90khz_ticks(u64::from(id))),
            );
        }
        assert_eq!(
            std::iter::from_fn(|| events.poll())
                .filter(|i| matches!(i, EventCursorItem::Event(_)))
                .count(),
            4
        );
        for id in 4..12u32 {
            sample_writer.publish_event(
                basic_event(id),
                EventAnchor::Media(MediaTime::from_90khz_ticks(u64::from(id))),
            );
        }
        // The event ring holds 4 and 12 were published: base 8, the cursor was
        // at 4, so it lost four — not twelve.
        match events.poll() {
            Some(EventCursorItem::Lagged { skipped }) => assert_eq!(skipped, 4),
            other => panic!("expected Lagged {{ skipped: 4 }}, got {other:?}"),
        }
    }

    /// An eviction marks a `Terminate` pin as terminated, so its cursor learns
    /// the recording ended rather than silently losing segments.
    #[test]
    fn an_eviction_terminates_a_terminate_pinned_cursor() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        let mut pin = trunk.pin_segments(ArchiveOverrun::Terminate);
        for seq in 1..=4u32 {
            writer
                .publish_segment(segment_entry(u8::try_from(seq).unwrap(), seq))
                .unwrap();
        }
        // The pin has read nothing, so the fifth segment's eviction terminates
        // it instead of gapping or stalling.
        writer
            .publish_segment(segment_entry(5, 5))
            .expect("a Terminate pin never blocks ingest");
        assert!(matches!(pin.poll(), Some(SegmentCursorItem::Terminated)));
        // And it is gone: the next segment publishes without it.
        writer
            .publish_segment(segment_entry(6, 6))
            .expect("the terminated pin is dropped");
    }

    /// A cursor that has read two segments loses exactly what it had not read.
    #[test]
    fn segment_lag_from_a_non_zero_position() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        let mut cursor = trunk.subscribe_segments();
        for seq in 1..=4u32 {
            writer
                .publish_segment(segment_entry(u8::try_from(seq).unwrap(), seq))
                .unwrap();
        }
        assert_eq!(drain_segments(&mut cursor, 2).len(), 2, "read two");
        for seq in 5..=12u32 {
            writer
                .publish_segment(segment_entry(u8::try_from(seq).unwrap(), seq))
                .unwrap();
        }
        match cursor.poll() {
            Some(SegmentCursorItem::Lagged { skipped }) => assert_eq!(skipped, 6),
            other => panic!("expected Lagged {{ skipped: 6 }}, got {other:?}"),
        }
        assert!(matches!(cursor.poll(), Some(SegmentCursorItem::Segment(_))));
    }

    /// `expire_stalled_pins` terminates exactly the `StallIngest` pins that
    /// have not consumed the entry blocking eviction — not a pin that already
    /// read it, and not one under a different policy.
    #[test]
    fn expire_stalled_pins_terminates_only_the_blocking_stall_ingest_pin() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        let mut stale = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut caught_up = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut gapping = trunk.pin_segments(ArchiveOverrun::Gap);

        for seq in 1..=4u32 {
            writer
                .publish_segment(segment_entry(u8::try_from(seq).unwrap(), seq))
                .expect("first four fit without eviction");
        }
        // `caught_up` reads all four, so its `consumed` is past `oldest` (0);
        // `stale` never reads, so it still blocks entry 0's eviction.
        assert_eq!(drain_segments(&mut caught_up, 4).len(), 4);

        let blocked = writer
            .try_publish_segment(segment_entry(5, 5))
            .expect_err("the stale StallIngest pin blocks eviction");
        assert!(matches!(blocked, TryPublishSegmentError::WouldStall(_)));
        assert_eq!(
            writer.expire_stalled_pins(),
            1,
            "only the stale StallIngest pin is terminated"
        );
        writer
            .try_publish_segment(segment_entry(5, 5))
            .expect("with the pin terminated, ingest proceeds");
        assert!(
            matches!(stale.poll(), Some(SegmentCursorItem::Terminated)),
            "the terminated pin's cursor is told"
        );
        assert!(
            matches!(gapping.poll(), Some(SegmentCursorItem::Gap { skipped: 1 })),
            "the Gap pin reports its own loss, it is not terminated"
        );
    }

    /// Dropping a pinning cursor releases its pin, so a writer blocked by it
    /// resumes and the pin table is empty again.
    #[test]
    fn dropping_a_pinning_cursor_releases_its_pin() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        let pin = trunk.pin_segments(ArchiveOverrun::StallIngest);
        for seq in 1..=4u32 {
            writer
                .publish_segment(segment_entry(u8::try_from(seq).unwrap(), seq))
                .expect("first four fit");
        }
        assert_eq!(
            trunk.lock_state().segments.pins.len(),
            1,
            "the pin is registered"
        );
        assert!(writer.try_publish_segment(segment_entry(5, 5)).is_err());
        drop(pin);
        assert_eq!(
            trunk.lock_state().segments.pins.len(),
            0,
            "a dropped cursor releases its pin"
        );
        writer
            .try_publish_segment(segment_entry(5, 5))
            .expect("ingest resumes once the pin is gone");
    }

    /// `generation()` is strictly greater after a publish of state, and a
    /// `listen()` registration taken before it wakes exactly once.
    #[test]
    fn generation_advances_and_a_registered_listener_wakes_on_publish() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        let before = trunk.generation();
        let mut listener = trunk.listen().expect("a waiter slot");
        let (wakes, waker) = counting_waker();
        let mut cx = Context::from_waker(&waker);
        assert!(Pin::new(&mut listener).poll(&mut cx).is_pending());
        assert_eq!(wakes.0.load(Ordering::SeqCst), 0);

        writer.publish_part(part_entry(1, 1, 0));
        let after = trunk.generation();
        assert!(after > before, "a publish advances the generation");
        assert_eq!(wakes.0.load(Ordering::SeqCst), 1, "the listener woke once");
        assert!(Pin::new(&mut listener).poll(&mut cx).is_ready());
    }

    /// The read-back accessors report the configured trunk, the anchor the
    /// writer set, and the segment still being written.
    #[test]
    fn accessors_report_the_configured_state() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(7))
                .with_sparse_capacity(nz(3))
                .with_segment_capacity(nz(5))
                .with_event_capacity(nz(9))
                .with_part_capacity(nz(11)),
        );
        assert_eq!(trunk.config().timed_capacity, nz(7));
        assert_eq!(trunk.config().segment_capacity, nz(5));
        assert_eq!(trunk.config().part_capacity, nz(11));

        let writer = trunk.segment_writer().unwrap();
        assert_eq!(trunk.time_anchor(), None);
        writer.set_time_anchor(TimeAnchor {
            pts_90k: 90_000,
            utc_epoch_ms: 1_000,
        });
        assert_eq!(
            trunk.time_anchor(),
            Some(TimeAnchor {
                pts_90k: 90_000,
                utc_epoch_ms: 1_000,
            })
        );

        assert_eq!(trunk.open_segment(), None);
        writer.publish_part(part_entry(1, 3, 0));
        assert_eq!(
            trunk.open_segment(),
            Some(SegmentSeq::new(3)),
            "the segment a resident part belongs to is the open one"
        );
        writer
            .publish_segment(segment_entry(1, 3))
            .expect("publish the segment the part belongs to");
        assert_eq!(
            trunk.open_segment(),
            None,
            "once the segment closes its parts are no longer open"
        );
    }

    /// `TracksLagged` counts only the samples the cursor had not read: a
    /// cursor three samples in skips five, not eleven.
    #[test]
    fn tracks_lagged_is_counted_from_the_cursor_position() {
        let capacity = u32::try_from(TRACK_CHANGE_LOG_CAPACITY).unwrap();
        let (trunk, writer) = track_marker_trunk(TRACK_CHANGE_LOG_CAPACITY * 4);
        let mut cursor = trunk.subscribe_from_backlog();
        for id in 1..=capacity {
            writer.set_tracks(vec![opaque_track(TrackId::new(id))]);
            writer.publish(TrackId::new(id), RetentionClass::Timed, sample(0, 1));
        }
        // Read three samples: the cursor is at timed position 3. The markers
        // governing them are reported as `TracksChanged` along the way.
        let mut read = 0;
        while read < 3 {
            match cursor.poll() {
                Some(SampleCursorItem::Timed { .. }) => read += 1,
                Some(SampleCursorItem::TracksChanged { .. }) => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        // Eight more markers evict the oldest eight, whose last position (8) is
        // now the oldest resident marker's `timed_at`.
        for id in capacity + 1..=capacity + 8 {
            writer.set_tracks(vec![opaque_track(TrackId::new(id))]);
            writer.publish(TrackId::new(id), RetentionClass::Timed, sample(0, 1));
        }
        loop {
            match cursor.poll() {
                Some(SampleCursorItem::Timed { .. }) => {}
                Some(SampleCursorItem::TracksLagged { skipped, .. }) => {
                    assert_eq!(skipped, 5);
                    break;
                }
                other => panic!("expected TracksLagged {{ skipped: 5 }}, got {other:?}"),
            }
        }
    }

    /// A backlog cursor whose oldest resident marker sits at or behind its
    /// sample position has skipped nothing, so it reports `TracksChanged` (or
    /// data), never `TracksLagged`.
    #[test]
    fn a_marker_at_or_behind_the_sample_base_is_not_a_lag() {
        let capacity = u32::try_from(TRACK_CHANGE_LOG_CAPACITY).unwrap();
        // (timed capacity, publishes) — the marker log keeps its own 1024.
        for (timed_capacity, last, want_lag) in [
            // The marker log is the shorter one: its oldest resident marker is
            // ahead of the cursor, so the jump really is a lag.
            (
                TRACK_CHANGE_LOG_CAPACITY * 4,
                2 * capacity,
                Some(u64::from(capacity)),
            ),
            // The timed ring evicted past the marker, and the two bases meet:
            // nothing was skipped.
            (TRACK_CHANGE_LOG_CAPACITY, 2 * capacity, None),
            (8, 2 * capacity, None),
        ] {
            let (trunk, writer) = track_marker_trunk(timed_capacity);
            for id in 1..=last {
                writer.set_tracks(vec![opaque_track(TrackId::new(id))]);
                writer.publish(TrackId::new(id), RetentionClass::Timed, sample(0, 1));
            }
            let mut cursor = trunk.subscribe_from_backlog();
            let first = cursor.poll().expect("an item");
            match (want_lag, &first) {
                (Some(skipped), SampleCursorItem::TracksLagged { skipped: got, .. }) => {
                    assert_eq!(*got, skipped, "timed capacity {timed_capacity}");
                }
                (None, SampleCursorItem::TracksLagged { skipped, .. }) => panic!(
                    "timed capacity {timed_capacity}, {last} markers: nothing was skipped, \
                     but TracksLagged {{ skipped: {skipped} }} was reported"
                ),
                (Some(_), other) => panic!("expected TracksLagged, got {other:?}"),
                (None, SampleCursorItem::TracksChanged { .. }) => {}
                (None, other) => panic!(
                    "timed capacity {timed_capacity}: expected the resident marker, got {other:?}"
                ),
            }
        }
    }

    /// With no marker evicted, a marker ahead of the cursor is a *future*
    /// change, not a lag: the cursor reports data until it reaches it.
    #[test]
    fn a_marker_ahead_of_a_caught_up_cursor_is_not_yet_a_lag() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(32))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().unwrap();
        for _ in 0..5u8 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample(0, 1));
        }
        writer.set_tracks(vec![opaque_track(TrackId::new(1))]);
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample(1, 1));
        // Marker positions: the change sits after five samples, and the marker
        // log evicted nothing, so the backlog cursor reads data first.
        let mut cursor = trunk.subscribe_from_backlog();
        assert!(
            matches!(cursor.poll(), Some(SampleCursorItem::Timed { .. })),
            "the first item is the oldest sample, not a lag report"
        );
    }

    /// A hand-off recorded at (or behind) the cursor's subscribe point is not
    /// reported as a `Discontinuity`: the cursor never saw the old writer, so
    /// the seam is not a seam *it* crossed.
    #[test]
    fn a_handover_at_or_before_the_subscribe_point_is_not_reported() {
        // At the subscribe point: the very first writer is taken and dropped
        // before any sample exists, so both positions equal the cursor's.
        {
            let trunk = Trunk::new(
                TrunkConfig::for_test()
                    .with_timed_capacity(nz(10))
                    .with_sparse_capacity(nz(10))
                    .with_segment_capacity(nz(4))
                    .with_event_capacity(nz(8))
                    .with_part_capacity(nz(8)),
            );
            let mut cursor = trunk.subscribe();
            let first = trunk.writer().expect("first take");
            drop(first);
            let second = trunk.writer().expect("re-issue records a hand-over");
            second.publish(TrackId::new(1), RetentionClass::Timed, sample(0xAA, 4));
            assert!(
                matches!(cursor.poll(), Some(SampleCursorItem::Timed { .. })),
                "a hand-over at the subscribe point is silent"
            );
        }

        // Behind the subscribe point, on both classes: the rings evict past
        // the hand-over's positions before the backlog cursor is created.
        {
            let trunk = Trunk::new(
                TrunkConfig::for_test()
                    .with_timed_capacity(nz(2))
                    .with_sparse_capacity(nz(1))
                    .with_segment_capacity(nz(4))
                    .with_event_capacity(nz(8))
                    .with_part_capacity(nz(8)),
            );
            let a = trunk.writer().expect("first take");
            a.publish(TrackId::new(1), RetentionClass::Timed, sample(0x01, 4));
            a.publish(TrackId::new(1), RetentionClass::Timed, sample(0x02, 4));
            drop(a);
            let b = trunk.writer().expect("hand-over at (timed 2, sparse 0)");
            for i in 0..3u8 {
                b.publish(TrackId::new(1), RetentionClass::Sparse, sample(0x10 + i, 4));
            }
            for i in 0..3u8 {
                b.publish(TrackId::new(1), RetentionClass::Timed, sample(0x20 + i, 4));
            }
            // timed base 3, sparse base 2 — both past the hand-over's (2, 0).
            let mut backlog = trunk.subscribe_from_backlog();
            let mut saw_discontinuity = false;
            let mut samples = 0;
            while let Some(item) = backlog.poll() {
                match item {
                    SampleCursorItem::Discontinuity => saw_discontinuity = true,
                    SampleCursorItem::Timed { .. } | SampleCursorItem::Sparse { .. } => {
                        samples += 1
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            assert!(samples > 0, "the backlog replays the resident samples");
            assert!(
                !saw_discontinuity,
                "a hand-over from before the subscribe point is not reported"
            );
        }
    }

    /// A pinning cursor's `Gap` counts only the segments it had not read: the
    /// base minus its own position.
    #[test]
    fn pinning_gap_is_counted_from_the_pin_position() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        let mut pin = trunk.pin_segments(ArchiveOverrun::Gap);
        for seq in 1..=4u32 {
            writer
                .publish_segment(segment_entry(u8::try_from(seq).unwrap(), seq))
                .unwrap();
        }
        assert_eq!(drain_segments(&mut pin, 2).len(), 2, "the pin read two");
        for seq in 5..=8u32 {
            writer
                .publish_segment(segment_entry(u8::try_from(seq).unwrap(), seq))
                .unwrap();
        }
        // Capacity 4 with 8 published: base 4, the pin was at 2.
        match pin.poll() {
            Some(SegmentCursorItem::Gap { skipped }) => assert_eq!(skipped, 2),
            other => panic!("expected Gap {{ skipped: 2 }}, got {other:?}"),
        }
    }

    /// `events_in_segment` covers `[start_N, start_{N+1})`: an event stamped
    /// exactly on the next segment's start belongs to the next segment.
    #[test]
    fn events_in_segment_excludes_its_closing_boundary() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(1_000));
        writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(2_000));
        writer.note_segment_start(SegmentSeq::new(3), MediaTime::from_90khz_ticks(3_000));
        let event_writer = trunk.writer().unwrap();
        for (id, at) in [(1u32, 1_000u64), (2, 1_500), (3, 2_000), (4, 3_000)] {
            event_writer.publish_event(
                basic_event(id),
                EventAnchor::Media(MediaTime::from_90khz_ticks(at)),
            );
        }
        let ids = |seg: u32| -> Vec<Option<u32>> {
            trunk
                .events_in_segment(SegmentSeq::new(seg))
                .iter()
                .map(|e| e.event.id)
                .collect()
        };
        assert_eq!(ids(1), alloc::vec![Some(1), Some(2)], "1 000..2 000");
        assert_eq!(
            ids(2),
            alloc::vec![Some(3)],
            "the event exactly on 2 000 opens segment 2, it does not close 1"
        );
        assert_eq!(ids(3), alloc::vec![Some(4)], "3 000 opens segment 3");
    }

    /// A `Terminate` pin is marked by the eviction `try_publish_segment` makes,
    /// so its cursor reports `Terminated` rather than silently losing segments.
    #[test]
    fn try_publish_segment_terminates_a_terminate_pin_on_eviction() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        let mut pin = trunk.pin_segments(ArchiveOverrun::Terminate);
        for seq in 1..=4u32 {
            writer
                .publish_segment(segment_entry(u8::try_from(seq).unwrap(), seq))
                .unwrap();
        }
        writer
            .try_publish_segment(segment_entry(5, 5))
            .expect("a Terminate pin never blocks ingest");
        assert!(matches!(pin.poll(), Some(SegmentCursorItem::Terminated)));
    }

    /// A `StallIngest` pin that has consumed everything up to `oldest` still
    /// needs the entry being evicted, so `try_publish_segment` reports the
    /// stall rather than dropping it.
    #[test]
    fn try_publish_segment_stalls_a_pin_that_has_read_up_to_oldest() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        let mut pin = trunk.pin_segments(ArchiveOverrun::StallIngest);
        for seq in 1..=4u32 {
            writer
                .publish_segment(segment_entry(u8::try_from(seq).unwrap(), seq))
                .unwrap();
        }
        assert_eq!(
            drain_segments(&mut pin, 4).len(),
            4,
            "the pin reads all four"
        );
        // Four more publishes evict the four it has read; the fifth eviction
        // would take segment 5, which it has not.
        for seq in 5..=8u32 {
            writer
                .try_publish_segment(segment_entry(u8::try_from(seq).unwrap(), seq))
                .expect("the pin has read the entry being evicted");
        }
        assert!(matches!(
            writer.try_publish_segment(segment_entry(9, 9)),
            Err(TryPublishSegmentError::WouldStall(_))
        ));
    }

    /// The open segment is the **lowest** one above the last closed segment: a
    /// part belonging to a segment that has already closed is not it.
    #[test]
    fn the_open_segment_is_the_lowest_above_the_last_closed_one() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_segment_capacity(nz(4))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.segment_writer().unwrap();
        writer.publish_part(part_entry(1, 1, 0));
        writer.publish_part(part_entry(2, 4, 0));
        writer
            .publish_segment(segment_entry(1, 1))
            .expect("close segment 1");
        assert_eq!(
            trunk.open_segment(),
            Some(SegmentSeq::new(4)),
            "segment 1's own part is closed; segment 4 is the open one"
        );
    }
}
