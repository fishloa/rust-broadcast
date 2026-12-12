mod tests {
    use crate::ingress::*;
    use broadcast_core::stage::Demand;

    use std::collections::VecDeque;
    use test_harness::values::timescale;
    use transmux::pipeline::{CodecConfig, DataCarriage, DataIdentity};

    fn test_reconnect_policy() -> ReconnectPolicy {
        ReconnectPolicy::doubling(
            std::time::Duration::from_secs(1),
            std::time::Duration::from_secs(30),
            broadcast_net::backoff::RetryLimit::Forever,
        )
    }

    /// `NonZeroUsize` from a literal capacity — see `trunk`'s identical test
    /// helper.
    use test_harness::values::nz;
    /// Minimal config every test's `Trunk`s share — capacities are irrelevant
    /// to these tests beyond "large enough that nothing evicts mid-test".
    fn trunk_config() -> TrunkConfig {
        TrunkConfig::for_test()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(16))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(8))
    }

    /// A handshake deadline far enough out that it never fires — for the
    /// tests that are not about the handshake bound. The two that *are* about
    /// it set their own tight deadline explicitly.
    fn handshake() -> HandshakePolicy {
        HandshakePolicy::establish_by(stage::Instant::from_nanos(u64::MAX))
    }

    /// An ambient `max_programs` bound for tests that are not about the
    /// program cap itself — large enough that no test relying on this
    /// helper ever hits it. The tests that *are* about the cap pass their
    /// own small `nz(N)` explicitly.
    fn max_programs() -> std::num::NonZeroUsize {
        nz(1024)
    }

    fn sample(byte: u8) -> Sample {
        Sample::new(Bytes::from(vec![byte; 4]), Some(0), Some(0), Some(1), true)
            .expect("valid timing")
    }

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

    /// A fake, `#[cfg(test)]`-only error type for scripted sessions/dialers —
    /// carries a reason string purely for assertion messages.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct FakeError(&'static str);

    /// What one `feed()` call on a [`ScriptedSession`] does.
    enum FeedOutcome {
        /// Succeed, queuing these events for `poll()` to hand back.
        Events(Vec<SessionEvent>),
        /// Fail outright with this error.
        Err(FakeError),
        /// Queue these events for `poll()` to hand back, THEN fail this same
        /// `feed()` call — modelling a session that queued real progress
        /// internally before hitting whatever made it return `Err` overall.
        EventsThenErr(Vec<SessionEvent>, FakeError),
    }

    /// A fully scripted [`IngestSession`]: each `feed()` call consumes the
    /// next entry of `script`, either queuing its events or failing; `finish`
    /// hands back `finish_outcome` (defaults to a clean `Ok(())`).
    ///
    /// Starts with [`SessionEvent::Established`] already queued — modelling a
    /// source whose handshake is a purely local operation with nothing to
    /// negotiate (binding a UDP socket), which is a real case, not a shortcut.
    /// The genuinely multi-round-trip case has its own session type below
    /// ([`HandshakeSession`]).
    struct ScriptedSession {
        script: VecDeque<FeedOutcome>,
        pending: VecDeque<SessionEvent>,
        finish_outcome: Result<(), FakeError>,
        /// Queued into `pending` by `finish()` itself, right before it
        /// returns `finish_outcome` — models a session that made real
        /// progress as part of the same call that ultimately failed it.
        finish_events: Vec<SessionEvent>,
        deadline_outcome: Result<(), FakeError>,
    }

    impl ScriptedSession {
        fn new(script: Vec<FeedOutcome>) -> Self {
            ScriptedSession {
                script: script.into(),
                pending: VecDeque::from(vec![SessionEvent::Established]),
                finish_outcome: Ok(()),
                finish_events: Vec::new(),
                deadline_outcome: Ok(()),
            }
        }

        fn failing_deadline(mut self, err: FakeError) -> Self {
            self.deadline_outcome = Err(err);
            self
        }

        fn failing_finish(mut self, err: FakeError) -> Self {
            self.finish_outcome = Err(err);
            self
        }

        /// Queue `events` at `finish()` time, before it fails with `err`.
        fn failing_finish_with_events(mut self, events: Vec<SessionEvent>, err: FakeError) -> Self {
            self.finish_events = events;
            self.finish_outcome = Err(err);
            self
        }
    }

    impl Stage for ScriptedSession {
        type In<'a> = &'a [u8];
        type Out = SessionEvent;
        type Error = FakeError;

        fn feed(&mut self, _input: &[u8], _now: stage::Instant) -> Result<(), FakeError> {
            match self.script.pop_front() {
                Some(FeedOutcome::Events(evs)) => {
                    self.pending.extend(evs);
                    Ok(())
                }
                Some(FeedOutcome::Err(e)) => Err(e),
                Some(FeedOutcome::EventsThenErr(evs, e)) => {
                    self.pending.extend(evs);
                    Err(e)
                }
                None => Ok(()),
            }
        }

        fn poll(&mut self) -> Option<SessionEvent> {
            self.pending.pop_front()
        }

        fn finish(&mut self) -> Result<(), FakeError> {
            self.pending.extend(std::mem::take(&mut self.finish_events));
            self.finish_outcome.clone()
        }

        fn on_deadline(&mut self, _now: stage::Instant) -> Result<(), FakeError> {
            self.deadline_outcome.clone()
        }

        fn demand(&self) -> Demand {
            Demand::Next { hint: 4096 }
        }
    }

    /// Nothing to send: takes `poll_transmit`'s default.
    impl IngestSession for ScriptedSession {
        type Request = Bytes;
    }

    /// A fake [`Dialer`] yielding one pre-built session then erroring on
    /// every call after (or always erroring, for the reconnect test).
    struct ScriptedDialer {
        sessions: VecDeque<ScriptedSession>,
        fail_with: FakeError,
    }

    impl Dialer for ScriptedDialer {
        type Session = ScriptedSession;
        type Error = FakeError;

        fn dial(&mut self) -> Result<ScriptedSession, FakeError> {
            self.sessions
                .pop_front()
                .ok_or_else(|| self.fail_with.clone())
        }
    }

    // --- run_dial: happy path, samples land in the Trunk ------------------

    #[test]
    fn run_dial_drives_fake_session_end_to_end_samples_land_in_trunk() {
        let session = ScriptedSession::new(vec![
            FeedOutcome::Events(vec![SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(7))],
            }]),
            FeedOutcome::Events(vec![SessionEvent::Sample {
                program: ProgramId::new(1),
                track_id: TrackId::new(7),
                retention: RetentionClass::Timed,
                sample: sample(0xAB),
            }]),
        ]);
        let mut dialer = ScriptedDialer {
            sessions: VecDeque::from(vec![session]),
            fail_with: FakeError("unused"),
        };

        let mut driver = run_dial(&mut dialer, trunk_config(), handshake(), max_programs())
            .expect("fake dial succeeds");
        let trunk_before = driver.trunk(ProgramId::new(1)).cloned();
        assert!(
            trunk_before.is_none(),
            "no Trunk before NewProgram is announced"
        );

        driver.feed(b"pat", stage::Instant::ZERO);
        let trunk = driver
            .trunk(ProgramId::new(1))
            .cloned()
            .expect("NewProgram announced a Trunk for program 1");
        let mut cursor = trunk.subscribe();

        driver.feed(b"pes", stage::Instant::from_nanos(1));

        let item = cursor.poll().expect("the published sample is on the ring");
        match item {
            crate::SampleCursorItem::Timed { track_id, sample } => {
                assert_eq!(track_id, TrackId::new(7));
                assert_eq!(sample.data.as_ref(), &[0xAB; 4]);
            }
            other => panic!("expected Timed, got {other:?}"),
        }
    }

    // --- Track-set plumbing (issue #781): NewProgram seeds, TracksChanged --
    // --- replaces, unannounced TracksChanged drops -------------------------

    /// The discarded-track-list fix, made to fail against the pre-fix code:
    /// before `drain()`'s `NewProgram` arm called `writer.set_tracks(tracks)`,
    /// `tracks` was bound with `..` and never touched a `Trunk` at all, so
    /// every `Trunk::tracks()` stayed permanently empty.
    ///
    /// MUTATION VERIFIED: reverting `drain()`'s `NewProgram` arm to bind
    /// `SessionEvent::NewProgram { program, .. }` (dropping `tracks`, as it
    /// was before this change) and removing the `writer.set_tracks(tracks)`
    /// call makes the `assert_eq!` below fail — `track_ids` reads back `[]`
    /// instead of `[3, 9]`. Recompiled and re-run to confirm the failure,
    /// then reverted.
    #[test]
    fn new_program_seeds_the_trunk_with_exactly_the_announced_tracks() {
        let session =
            ScriptedSession::new(vec![FeedOutcome::Events(vec![SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(3)), opaque_track(TrackId::new(9))],
            }])]);
        let mut dialer = ScriptedDialer {
            sessions: VecDeque::from(vec![session]),
            fail_with: FakeError("unused"),
        };
        let mut driver = run_dial(&mut dialer, trunk_config(), handshake(), max_programs())
            .expect("fake dial succeeds");

        driver.feed(b"pat", stage::Instant::ZERO);

        let trunk = driver
            .trunk(ProgramId::new(1))
            .cloned()
            .expect("NewProgram announced a Trunk for program 1");
        let track_ids: Vec<TrackId> = trunk.tracks().iter().map(|t| t.track_id).collect();
        assert_eq!(
            track_ids,
            vec![TrackId::new(3), TrackId::new(9)],
            "the Trunk must expose exactly the tracks NewProgram carried"
        );
    }

    /// `TracksChanged` replaces the previously-seeded set wholesale and
    /// bumps `track_generation` — NewProgram's own seeding call counts as
    /// the first `set_tracks`, so generation reads `1` right after
    /// admission and `2` after the `TracksChanged`.
    ///
    /// MUTATION VERIFIED: changing `drain()`'s `TracksChanged` arm from
    /// `writer.set_tracks(tracks)` to `writer.publish_event(..)`-style no-op
    /// (concretely: commenting out the `writer.set_tracks(tracks);` call,
    /// leaving the event silently absorbed) makes both assertions below
    /// fail — `track_ids` still reads back `[1]` instead of `[1, 2]`, and
    /// `track_generation()` stays at `1` instead of advancing to `2`.
    /// Recompiled and re-run to confirm the failure, then reverted.
    /// The reports a session publishes are kept for the host, in order and
    /// with their program, not merely counted.
    ///
    /// MUTATION VERIFIED: replacing `self.damage.reports.push_back(event)` in
    /// `drain` with nothing (counting only) makes `take_damage` return an
    /// empty list and both assertions below fail; reverted.
    #[test]
    fn a_damage_report_is_kept_for_the_host_and_counted() {
        let report = broadcast_core::damage::Damage::new(
            broadcast_core::damage::DamageKind::MediaUnitDropped,
            broadcast_core::damage::Severity::Degraded,
            "PES packet",
        )
        .with_track(broadcast_core::ids::TrackId::new(3))
        .with_ordinal(7);
        let session = ScriptedSession::new(vec![FeedOutcome::Events(vec![
            SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(3))],
            },
            SessionEvent::damage(Some(ProgramId::new(1)), report.clone()),
        ])]);
        let mut dialer = ScriptedDialer {
            sessions: VecDeque::from(vec![session]),
            fail_with: FakeError("unused"),
        };
        let mut driver = run_dial(&mut dialer, trunk_config(), handshake(), max_programs())
            .expect("fake dial succeeds");
        driver.feed(b"x", stage::Instant::from_nanos(0));
        assert_eq!(driver.damage_report_count(), 1);
        let kept = driver.take_damage();
        assert_eq!(kept.len(), 1, "the report itself, not only its count");
        match &kept[0] {
            SessionEvent::Damage { program, damage } => {
                assert_eq!(*program, Some(ProgramId::new(1)));
                assert_eq!(damage, &report);
                assert_eq!(
                    damage.location().track(),
                    Some(broadcast_core::ids::TrackId::new(3))
                );
                assert_eq!(damage.location().ordinal(), Some(7));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(
            driver.take_damage().is_empty(),
            "draining empties the queue"
        );
    }

    /// A track change for a program that was never admitted is reported, once
    /// per program, and the pairs the driver remembers stay within
    /// `max_programs` however many distinct refused programs and tracks a
    /// session cycles through.
    #[test]
    fn unadmitted_programs_are_reported_and_the_remembered_set_is_bounded() {
        let bound = max_programs().get();
        let mut events = vec![SessionEvent::TracksChanged {
            program: ProgramId::new(500),
            tracks: vec![opaque_track(TrackId::new(1))],
        }];
        let cycled = bound * 20;
        events.extend((0..cycled).map(|n| SessionEvent::Sample {
            program: ProgramId::new(1000 + n as u32),
            track_id: TrackId::new(1 + n as u32),
            retention: RetentionClass::Timed,
            sample: sample(0x11),
        }));
        let session = ScriptedSession::new(vec![FeedOutcome::Events(events)]);
        let mut dialer = ScriptedDialer {
            sessions: VecDeque::from(vec![session]),
            fail_with: FakeError("unused"),
        };
        let mut driver = run_dial(&mut dialer, trunk_config(), handshake(), max_programs())
            .expect("fake dial succeeds");
        driver.feed(b"x", stage::Instant::from_nanos(0));
        assert_eq!(
            driver.damage_report_count(),
            1 + cycled as u64,
            "the track change and every distinct refused sample are reported"
        );
        assert!(
            driver.damage.dropped.seen.len() <= bound,
            "the remembered set is {} against a bound of {bound}",
            driver.damage.dropped.seen.len()
        );
    }

    /// A sample for a program that was never admitted is reported once per
    /// track: the run of frames is one report, not one per sample.
    #[test]
    fn a_sample_for_an_unadmitted_program_is_reported_once_per_track() {
        let session = ScriptedSession::new(vec![FeedOutcome::Events(vec![
            SessionEvent::Sample {
                program: ProgramId::new(9),
                track_id: TrackId::new(4),
                retention: RetentionClass::Timed,
                sample: sample(0x11),
            },
            SessionEvent::Sample {
                program: ProgramId::new(9),
                track_id: TrackId::new(4),
                retention: RetentionClass::Timed,
                sample: sample(0x11),
            },
        ])]);
        let mut dialer = ScriptedDialer {
            sessions: VecDeque::from(vec![session]),
            fail_with: FakeError("unused"),
        };
        let mut driver = run_dial(&mut dialer, trunk_config(), handshake(), max_programs())
            .expect("fake dial succeeds");
        driver.feed(b"x", stage::Instant::from_nanos(0));
        let kept = driver.take_damage();
        assert_eq!(kept.len(), 1, "coalesced by (program, track)");
        match &kept[0] {
            SessionEvent::Damage { program, damage } => {
                assert_eq!(*program, Some(ProgramId::new(9)));
                assert_eq!(
                    damage.kind(),
                    broadcast_core::damage::DamageKind::TrackDropped
                );
                assert_eq!(
                    damage.location().track(),
                    Some(broadcast_core::ids::TrackId::new(4))
                );
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn tracks_changed_replaces_the_set_and_bumps_generation() {
        let session = ScriptedSession::new(vec![
            FeedOutcome::Events(vec![SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(1))],
            }]),
            FeedOutcome::Events(vec![SessionEvent::TracksChanged {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(1)), opaque_track(TrackId::new(2))],
            }]),
        ]);
        let mut dialer = ScriptedDialer {
            sessions: VecDeque::from(vec![session]),
            fail_with: FakeError("unused"),
        };
        let mut driver = run_dial(&mut dialer, trunk_config(), handshake(), max_programs())
            .expect("fake dial succeeds");

        driver.feed(b"pat", stage::Instant::from_nanos(0));
        let trunk = driver.trunk(ProgramId::new(1)).cloned().unwrap();
        assert_eq!(
            trunk.track_generation(),
            1,
            "NewProgram's seed counts as the first set_tracks call"
        );

        driver.feed(b"pmt-bump", stage::Instant::from_nanos(1));
        let track_ids: Vec<TrackId> = trunk.tracks().iter().map(|t| t.track_id).collect();
        assert_eq!(
            track_ids,
            vec![TrackId::new(1), TrackId::new(2)],
            "TracksChanged must replace the set with the new complete snapshot"
        );
        assert_eq!(
            trunk.track_generation(),
            2,
            "TracksChanged must bump the generation exactly once"
        );
    }

    /// A `TracksChanged` for a program never announced via `NewProgram` is a
    /// contract violation, handled exactly like an unannounced `Sample`:
    /// dropped, not panicking, and never minting a `Trunk` on its own.
    ///
    /// MUTATION VERIFIED: changing `drain()`'s `TracksChanged` arm from
    /// `if let Some(writer) = self.writers.get(&program) { .. }` to
    /// unconditionally minting a fresh `Trunk`/`writer` for `program`
    /// (mirroring what `NewProgram` does) makes the `assert!` below fail —
    /// `driver.trunk(ProgramId::new(1))` comes back `Some(..)` instead of `None`.
    /// Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn tracks_changed_for_an_unannounced_program_is_dropped_not_panicking_and_mints_nothing() {
        let session = ScriptedSession::new(vec![FeedOutcome::Events(vec![
            SessionEvent::TracksChanged {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(1))],
            },
        ])]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(max_programs()),
        );

        // Must not panic.
        driver.feed(b"stray", stage::Instant::ZERO);

        assert!(
            driver.trunk(ProgramId::new(1)).is_none(),
            "TracksChanged must never mint a Trunk on its own"
        );
        assert_eq!(
            driver.program_count(),
            0,
            "an unannounced program must not be admitted by TracksChanged"
        );
    }

    /// `track_generation` is stable across everything that is *not* a
    /// `NewProgram` seed or a `TracksChanged` — ordinary samples and no-op
    /// feed calls must never bump it, so a consumer polling the generation
    /// as a cheap "did the track set change" check sees no false positives.
    ///
    /// MUTATION VERIFIED: adding a `writer.set_tracks(Vec::new())` call to
    /// `drain()`'s `Sample` arm (simulating "generation accidentally bumped
    /// by unrelated activity") makes the final `assert_eq!` below fail —
    /// `track_generation()` reads back `2` instead of `1` after the sample
    /// is published. Recompiled and re-run to confirm the failure, then
    /// reverted.
    #[test]
    fn track_generation_is_stable_when_nothing_changes() {
        let session = ScriptedSession::new(vec![
            FeedOutcome::Events(vec![SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(1))],
            }]),
            FeedOutcome::Events(vec![SessionEvent::Sample {
                program: ProgramId::new(1),
                track_id: TrackId::new(1),
                retention: RetentionClass::Timed,
                sample: sample(0xAB),
            }]),
            FeedOutcome::Events(vec![]),
        ]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(max_programs()),
        );

        driver.feed(b"1", stage::Instant::from_nanos(0));
        let trunk = driver.trunk(ProgramId::new(1)).cloned().unwrap();
        assert_eq!(trunk.track_generation(), 1);

        driver.feed(b"2", stage::Instant::from_nanos(1));
        driver.feed(b"3", stage::Instant::from_nanos(2));

        assert_eq!(
            trunk.track_generation(),
            1,
            "samples and no-op feeds must never bump track_generation"
        );
    }

    /// A REPEAT `NewProgram` for an already-admitted program must update the
    /// existing `Trunk` in place, never mint a replacement.
    ///
    /// This asserts continuity from the *subscriber's* side, which is the
    /// property that actually matters and the one a track-set assertion
    /// alone would miss: `Trunk` is a cloneable handle over shared state, so
    /// re-minting swaps a fresh empty `Trunk` into `programs` while every
    /// already-issued cursor keeps reading the orphaned one that no longer
    /// receives writes. The stream does not error — it silently stops, which
    /// is far harder to diagnose in production than a crash, and whatever
    /// the old `Trunk` still buffered (and so the DVR window) goes with it.
    ///
    /// MUTATION VERIFIED: removing the `if let Some(writer) =
    /// self.writers.get(&program) { .. continue }` early-return from
    /// `drain()`'s `NewProgram` arm (restoring the unconditional
    /// `Trunk::new`) fails this test on the track-set assertion first —
    /// `left: [7], right: [7, 8]`, the re-announcement's tracks having
    /// landed on a replacement `Trunk` the subscriber cannot see.
    ///
    /// Both assertions were confirmed to bite independently: re-running the
    /// mutation with the track-set assertion suppressed then fails on
    /// `cursor.poll()` returning `None` ("a cursor subscribed before the
    /// re-announcement must still receive samples"), which is the direct
    /// proof of subscriber stranding rather than an inference from the
    /// track set. Recompiled and re-run for each, then reverted.
    #[test]
    fn repeat_new_program_updates_in_place_and_does_not_strand_subscribers() {
        let session = ScriptedSession::new(vec![
            FeedOutcome::Events(vec![SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(7))],
            }]),
            // The same program announced again, with a grown track set --
            // what a session that re-states its program on a PMT change
            // emits, rather than using `TracksChanged`.
            FeedOutcome::Events(vec![SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(7)), opaque_track(TrackId::new(8))],
            }]),
            FeedOutcome::Events(vec![SessionEvent::Sample {
                program: ProgramId::new(1),
                track_id: TrackId::new(7),
                retention: RetentionClass::Timed,
                sample: sample(0xCD),
            }]),
        ]);
        let mut dialer = ScriptedDialer {
            sessions: VecDeque::from(vec![session]),
            fail_with: FakeError("unused"),
        };
        let mut driver = run_dial(&mut dialer, trunk_config(), handshake(), max_programs())
            .expect("fake dial succeeds");

        driver.feed(b"pat", stage::Instant::ZERO);
        let trunk = driver
            .trunk(ProgramId::new(1))
            .cloned()
            .expect("NewProgram announced a Trunk for program 1");
        let mut cursor = trunk.subscribe();

        driver.feed(b"pat-again", stage::Instant::from_nanos(1));

        // The re-announcement is an update, not a new program.
        assert_eq!(
            driver.program_count(),
            1,
            "a repeat announcement must not add a program"
        );
        let track_ids: Vec<TrackId> = trunk.tracks().iter().map(|t| t.track_id).collect();
        assert_eq!(
            track_ids,
            vec![TrackId::new(7), TrackId::new(8)],
            "the re-announcement's track set must land on the SAME Trunk the \
             subscriber already holds"
        );

        driver.feed(b"pes", stage::Instant::from_nanos(2));

        let announced = cursor
            .poll()
            .expect("a cursor subscribed before the re-announcement must see the track change");
        assert!(
            matches!(
                announced,
                crate::SampleCursorItem::TracksChanged { generation: 2, .. }
            ),
            "the re-announcement is an in-band track change, got {announced:?}"
        );
        let item = cursor
            .poll()
            .expect("a cursor subscribed before the re-announcement must still receive samples");
        match item {
            crate::SampleCursorItem::Timed { track_id, sample } => {
                assert_eq!(track_id, TrackId::new(7));
                assert_eq!(sample.data.as_ref(), &[0xCD; 4]);
            }
            other => panic!("expected Timed, got {other:?}"),
        }
    }

    // --- EOF vs failure: the test that makes HealthState::Failed real -----

    #[test]
    fn clean_finish_yields_ended_not_failed() {
        let session = ScriptedSession::new(vec![]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(max_programs()),
        );
        assert!(
            matches!(driver.health(), HealthState::Establishing),
            "a freshly dialled session has not established yet"
        );

        driver.finish();

        // MUTATION-CHECKED: flip this to `Failed` in the impl (or make
        // `finish()`'s `Ok` arm also set `Failed`) and this assertion is the
        // one that catches it.
        assert!(
            matches!(driver.health(), HealthState::Ended),
            "a session that finished cleanly must be Ended, not Failed: {:?}",
            driver.health()
        );
    }

    #[test]
    fn erroring_feed_yields_failed_not_ended() {
        let session = ScriptedSession::new(vec![FeedOutcome::Err(FakeError("bad continuity"))]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(max_programs()),
        );

        driver.feed(b"garbage", stage::Instant::ZERO);

        match driver.health() {
            HealthState::Failed(FakeError(reason)) => assert_eq!(*reason, "bad continuity"),
            other => panic!("expected Failed(\"bad continuity\"), got {other:?}"),
        }
    }

    #[test]
    fn on_deadline_advances_the_clock_downstream_stages_read() {
        let session = ScriptedSession::new(vec![]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(max_programs()),
        );
        let now = stage::Instant::from_millis(20);
        driver.on_deadline(now);
        assert_eq!(driver.now(), now);
    }

    #[test]
    fn erroring_on_deadline_yields_failed() {
        let session = ScriptedSession::new(vec![]).failing_deadline(FakeError("keepalive lost"));
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(max_programs()),
        );

        driver.on_deadline(stage::Instant::ZERO);

        match driver.health() {
            HealthState::Failed(FakeError(reason)) => assert_eq!(*reason, "keepalive lost"),
            other => panic!("expected Failed(\"keepalive lost\"), got {other:?}"),
        }
    }

    #[test]
    fn erroring_finish_yields_failed_not_ended() {
        let session = ScriptedSession::new(vec![]).failing_finish(FakeError("truncated tail"));
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(max_programs()),
        );

        driver.finish();

        match driver.health() {
            HealthState::Failed(FakeError(reason)) => assert_eq!(*reason, "truncated tail"),
            other => panic!("expected Failed(\"truncated tail\"), got {other:?}"),
        }
    }

    /// MUTATION VERIFIED: reverting `IngestDriver::feed`'s `Err` arm from
    /// `{ self.drain(); self.health = HealthState::Failed(e); }` back to the
    /// pre-fix `self.health = HealthState::Failed(e)` alone makes this
    /// test's final assertion fail: `driver.trunk(ProgramId::new(1))` is `None`
    /// instead of `Some` — the `NewProgram` event that this same `feed`
    /// call queued internally, immediately before the error that failed it,
    /// is silently dropped instead of dispatched. Recompiled and re-run to
    /// confirm the failure, then reverted.
    #[test]
    fn feed_drains_events_queued_before_the_error_that_failed_it() {
        let session = ScriptedSession::new(vec![FeedOutcome::EventsThenErr(
            vec![SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(1))],
            }],
            FakeError("bad continuity"),
        )]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(max_programs()),
        );

        driver.feed(b"garbage", stage::Instant::ZERO);

        match driver.health() {
            HealthState::Failed(FakeError(reason)) => assert_eq!(*reason, "bad continuity"),
            other => panic!("expected Failed(\"bad continuity\"), got {other:?}"),
        }
        assert!(
            driver.trunk(ProgramId::new(1)).is_some(),
            "the NewProgram event queued before the error must still have \
             been dispatched, not dropped on the floor"
        );
    }

    /// Companion to the above for `IngestDriver::finish`'s `Err` arm — same
    /// mutation transcript: reverting `finish`'s `Err` arm to skip `drain()`
    /// makes the final assertion fail the same way (`trunk(..)` stays
    /// `None`). Recompiled and re-run to confirm the failure, then
    /// reverted.
    #[test]
    fn finish_drains_events_queued_before_the_error_that_failed_it() {
        let session = ScriptedSession::new(vec![]).failing_finish_with_events(
            vec![SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(1))],
            }],
            FakeError("truncated tail"),
        );
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(max_programs()),
        );

        driver.finish();

        match driver.health() {
            HealthState::Failed(FakeError(reason)) => assert_eq!(*reason, "truncated tail"),
            other => panic!("expected Failed(\"truncated tail\"), got {other:?}"),
        }
        assert!(
            driver.trunk(ProgramId::new(1)).is_some(),
            "the NewProgram event queued by finish() before its error must \
             still have been dispatched, not dropped on the floor"
        );
    }

    #[test]
    fn terminated_driver_ignores_further_feed_and_finish() {
        let session = ScriptedSession::new(vec![FeedOutcome::Err(FakeError("boom"))]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(max_programs()),
        );
        driver.feed(b"x", stage::Instant::ZERO);
        assert!(matches!(driver.health(), HealthState::Failed(_)));

        // Once Failed, feed/finish must be no-ops: no panic, and health does
        // not flip back to Ended via a stray finish() call.
        driver.finish();
        assert!(matches!(driver.health(), HealthState::Failed(_)));
    }

    // --- Multi-program (B5): two programs -> two Trunks; late program -----

    #[test]
    fn one_connection_two_programs_yields_two_trunks_including_one_announced_late() {
        let session = ScriptedSession::new(vec![
            FeedOutcome::Events(vec![
                SessionEvent::NewProgram {
                    program: ProgramId::new(1),
                    tracks: vec![opaque_track(TrackId::new(1))],
                },
                SessionEvent::Sample {
                    program: ProgramId::new(1),
                    track_id: TrackId::new(1),
                    retention: RetentionClass::Timed,
                    sample: sample(0x01),
                },
            ]),
            // Nothing new this round: proves NewProgram isn't required on
            // every feed call.
            FeedOutcome::Events(vec![]),
            // Program 2 appears only now, after program 1's samples were
            // already flowing — the exact "announced after ingest started"
            // case B5 requires.
            FeedOutcome::Events(vec![
                SessionEvent::NewProgram {
                    program: ProgramId::new(2),
                    tracks: vec![opaque_track(TrackId::new(9))],
                },
                SessionEvent::Sample {
                    program: ProgramId::new(2),
                    track_id: TrackId::new(9),
                    retention: RetentionClass::Timed,
                    sample: sample(0x02),
                },
            ]),
        ]);
        let mut dialer = ScriptedDialer {
            sessions: VecDeque::from(vec![session]),
            fail_with: FakeError("unused"),
        };
        let mut driver =
            run_dial(&mut dialer, trunk_config(), handshake(), max_programs()).unwrap();

        driver.feed(b"1", stage::Instant::from_nanos(0));
        assert!(driver.trunk(ProgramId::new(1)).is_some());
        assert!(
            driver.trunk(ProgramId::new(2)).is_none(),
            "program 2 must not exist before it is announced"
        );

        driver.feed(b"2", stage::Instant::from_nanos(1));
        assert!(
            driver.trunk(ProgramId::new(2)).is_none(),
            "a no-op feed must not fabricate a program"
        );

        driver.feed(b"3", stage::Instant::from_nanos(2));
        let trunk1 = driver.trunk(ProgramId::new(1)).cloned().unwrap();
        let trunk2 = driver
            .trunk(ProgramId::new(2))
            .cloned()
            .expect("program 2 announced mid-session must get its own Trunk");
        assert!(
            !Arc::ptr_eq(&trunk1, &trunk2),
            "each program must get a genuinely distinct Trunk"
        );

        let mut programs: Vec<_> = driver.programs().collect();
        programs.sort();
        assert_eq!(programs, vec![ProgramId::new(1), ProgramId::new(2)]);

        // Both Trunks actually carry their own program's sample, subscribed
        // fresh now (after the fact) — proving the two rings are genuinely
        // independent, not aliases of the same one.
        assert_eq!(trunk1.timed_len(), 1);
        assert_eq!(trunk2.timed_len(), 1);
    }

    // --- max_programs: the fifth unbounded-allocation vector, bounded ------

    #[test]
    fn programs_up_to_max_get_a_trunk_each_the_next_one_is_refused_and_reported() {
        let cap = 2;
        let session = ScriptedSession::new(vec![FeedOutcome::Events(vec![
            SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(1))],
            },
            SessionEvent::NewProgram {
                program: ProgramId::new(2),
                tracks: vec![opaque_track(TrackId::new(2))],
            },
            // The (cap+1)th distinct program in the same drain() call.
            SessionEvent::NewProgram {
                program: ProgramId::new(3),
                tracks: vec![opaque_track(TrackId::new(3))],
            },
        ])]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(nz(cap)),
        );

        driver.feed(b"pat", stage::Instant::ZERO);

        assert!(
            driver.trunk(ProgramId::new(1)).is_some(),
            "program 1 admitted"
        );
        assert!(
            driver.trunk(ProgramId::new(2)).is_some(),
            "program 2 admitted"
        );
        assert!(
            driver.trunk(ProgramId::new(3)).is_none(),
            "the (cap+1)th program must be refused a Trunk"
        );
        assert_eq!(
            driver.program_count(),
            cap,
            "admitted program count must sit exactly at the cap, not above it"
        );
        // MUTATION-CHECKED: dropping the `refused_programs += 1` (or the
        // whole cap check) in `drain()`'s `NewProgram` arm makes this fail —
        // reported, not a silent drop.
        assert_eq!(
            driver.refused_program_count(),
            1,
            "the refusal must be reported via a queryable counter, never silent"
        );
    }

    #[test]
    fn repeat_announcement_of_an_already_admitted_program_is_never_refused() {
        // A program re-announcing itself (e.g. a PMT version bump reiterating
        // the same program_number) must not be treated as a new admission and
        // so must never count against the cap or be refused.
        let cap = 1;
        let session = ScriptedSession::new(vec![FeedOutcome::Events(vec![
            SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(1))],
            },
            SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(1))],
            },
        ])]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(nz(cap)),
        );

        driver.feed(b"pat", stage::Instant::ZERO);

        assert_eq!(driver.program_count(), 1);
        assert_eq!(
            driver.refused_program_count(),
            0,
            "re-announcing an already-admitted program must not be refused"
        );
    }

    #[test]
    fn refusal_does_not_disturb_already_admitted_programs_their_samples_keep_flowing() {
        let cap = 1;
        let session = ScriptedSession::new(vec![
            FeedOutcome::Events(vec![SessionEvent::NewProgram {
                program: ProgramId::new(1),
                tracks: vec![opaque_track(TrackId::new(1))],
            }]),
            // In the SAME drain() call: program 2 is refused, and a sample
            // for the already-admitted program 1 is published — proving the
            // refusal of one program does not interrupt delivery for another
            // already flowing, which is the whole justification for
            // "refuse the extra program" over "fail the session".
            FeedOutcome::Events(vec![
                SessionEvent::NewProgram {
                    program: ProgramId::new(2),
                    tracks: vec![opaque_track(TrackId::new(2))],
                },
                SessionEvent::Sample {
                    program: ProgramId::new(1),
                    track_id: TrackId::new(1),
                    retention: RetentionClass::Timed,
                    sample: sample(0x01),
                },
            ]),
        ]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(nz(cap)),
        );

        driver.feed(b"1", stage::Instant::from_nanos(0));
        let trunk1 = driver.trunk(ProgramId::new(1)).cloned().unwrap();
        let mut cursor = trunk1.subscribe();

        driver.feed(b"2", stage::Instant::from_nanos(1));

        assert!(
            driver.trunk(ProgramId::new(2)).is_none(),
            "program 2 must be refused, not given a Trunk"
        );
        assert_eq!(driver.refused_program_count(), 1);
        // MUTATION-CHECKED: if refusing program 2 were implemented by
        // failing the whole session (e.g. setting `self.health =
        // HealthState::Failed(..)`) instead of just skipping the one
        // `NewProgram`, this poll would come back empty because `feed`
        // would have stopped draining before the Sample event — this is
        // the assertion that would catch that.
        match cursor
            .poll()
            .expect("program 1's sample must still land despite program 2 being refused")
        {
            crate::SampleCursorItem::Timed { track_id, sample } => {
                assert_eq!(track_id, TrackId::new(1));
                assert_eq!(sample.data.as_ref(), &[0x01; 4]);
            }
            other => panic!("expected Timed, got {other:?}"),
        }
        assert!(
            matches!(driver.health(), HealthState::Live),
            "refusing an extra program must not fail the session: {:?}",
            driver.health()
        );
    }

    #[test]
    fn newprogram_flood_is_bounded_admits_exactly_max_programs_and_allocates_no_more_trunks() {
        let cap = 3;
        let mut events = Vec::with_capacity(10_000);
        for i in 0..10_000u32 {
            events.push(SessionEvent::NewProgram {
                program: ProgramId::new(i),
                tracks: vec![opaque_track(TrackId::new(i))],
            });
        }
        let session = ScriptedSession::new(vec![FeedOutcome::Events(events)]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(handshake())
                .with_trunk(trunk_config())
                .with_max_programs(nz(cap)),
        );

        driver.feed(b"flood", stage::Instant::ZERO);

        // The count, not merely the outcome: exactly `cap` Trunks exist no
        // matter how many thousands of distinct ProgramIds were announced —
        // this is the assertion a `Vec<ProgramId>`-of-refusals regression
        // (unbounded in the same way the bug itself was) would still pass,
        // which is why it is checked here rather than only "some program
        // beyond the cap has no Trunk".
        assert_eq!(
            driver.program_count(),
            cap,
            "a 10,000-program flood must admit exactly max_programs Trunks, never more"
        );
        assert_eq!(
            driver.refused_program_count(),
            10_000 - cap as u64,
            "every program past the cap must be counted as refused"
        );
    }

    // --- run_listen: max_sessions is a hard bound --------------------------

    /// A [`Listener`] that always has a fresh session ready to accept —
    /// models an unbounded flood of inbound connections.
    struct FloodingListener {
        max_sessions: usize,
    }

    impl Listener for FloodingListener {
        type Session = ScriptedSession;
        type Error = FakeError;

        fn max_sessions(&self) -> usize {
            self.max_sessions
        }

        fn poll_accept(&mut self) -> Result<Option<ScriptedSession>, FakeError> {
            Ok(Some(ScriptedSession::new(vec![])))
        }
    }

    /// A listener serving one session per [`Self::release`], then idle.
    struct QueuedListener {
        paused: std::cell::Cell<bool>,
        max_sessions: usize,
    }

    impl QueuedListener {
        fn release(&self) {
            self.paused.set(false);
        }
    }

    impl Listener for QueuedListener {
        type Session = ScriptedSession;
        type Error = FakeError;

        fn max_sessions(&self) -> usize {
            self.max_sessions
        }

        fn poll_accept(&mut self) -> Result<Option<ScriptedSession>, FakeError> {
            Ok((!self.paused.replace(true)).then(|| ScriptedSession::new(vec![])))
        }
    }

    /// The bookkeeping shared by every concurrently-admitting ingest loop.
    /// Mutation-checked against the two hand-written loops this replaces: a
    /// route-wide clock origin (rather than per admission) and a reap that
    /// skips the live-session gauge are each caught here.
    #[test]
    fn admitted_driver_measures_each_session_from_its_own_admission_and_frees_its_slot() {
        use std::time::{Duration, Instant};

        let start = Instant::now();
        let mut admitted: AdmittedDriver<QueuedListener, ()> = AdmittedDriver::new(
            run_listen(
                QueuedListener {
                    paused: std::cell::Cell::new(false),
                    max_sessions: 2,
                },
                trunk_config(),
                handshake(),
                max_programs(),
            ),
            start,
        );
        let active = admitted.active_sessions();

        let first = admitted.accept().expect("accept");
        assert_eq!(first.len(), 1, "one queued session is admitted");
        admitted.register(first[0], start);
        assert_eq!(active.load(std::sync::atomic::Ordering::SeqCst), 1);

        // A 150 s into the route's life, B joins; A's clock is from A's own
        // admission, B's from B's (never the route's start).
        let at = |secs: u64| start + Duration::from_secs(secs);
        admitted.listener().release();
        let second = admitted.accept().expect("accept");
        admitted.register(second[0], at(150));
        assert_eq!(active.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(
            admitted.now(first[0], at(150)),
            stage::Instant::from_nanos(150_000_000_000)
        );
        assert_eq!(
            admitted.now(second[0], at(155)),
            stage::Instant::from_nanos(5_000_000_000)
        );

        // An unrecognised session falls back to the route's start.
        assert_eq!(
            admitted.now(SessionId(99), at(7)),
            stage::Instant::from_nanos(7_000_000_000)
        );

        // Ending a session frees its slot; its books go with it.
        admitted.finish(first[0]);
        assert!(admitted.reap(first[0]), "a finished session is reaped");
        assert_eq!(active.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(admitted.session_count(), 1);
        assert!(!admitted.reap(first[0]), "reaping twice is a no-op");

        // A live session's reap is a no-op too — nothing is removed early.
        assert!(!admitted.reap(second[0]));
        assert_eq!(admitted.session_count(), 1);

        // Idle is measured from the last activity, never the admission.
        admitted.touch(second[0], at(200));
        assert_eq!(
            admitted.idle_deadline(second[0], Duration::from_secs(10)),
            at(210)
        );
    }

    #[test]
    fn prune_clocks_forgets_every_session_still_live() {
        use std::time::Instant;

        let start = Instant::now();
        let mut admitted: AdmittedDriver<QueuedListener, ()> = AdmittedDriver::new(
            run_listen(
                QueuedListener {
                    paused: std::cell::Cell::new(false),
                    max_sessions: 1,
                },
                trunk_config(),
                handshake(),
                max_programs(),
            ),
            start,
        );
        let id = admitted.accept().expect("accept")[0];
        admitted.register(id, start);
        let at = start + std::time::Duration::from_secs(1);
        admitted.finish(id);
        admitted.reap(id);
        // A reaped session keeps no clock: it falls back to the route start.
        admitted.prune_clocks();
        assert_eq!(
            admitted.now(id, at),
            stage::Instant::from_nanos(1_000_000_000)
        );
    }

    #[test]
    fn with_session_and_session_parts_on_unknown_id_do_not_insert_progress() {
        use std::time::Instant;

        let start = Instant::now();
        let mut admitted: AdmittedDriver<QueuedListener, ()> = AdmittedDriver::new(
            run_listen(
                QueuedListener {
                    paused: std::cell::Cell::new(false),
                    max_sessions: 1,
                },
                trunk_config(),
                handshake(),
                max_programs(),
            ),
            start,
        );
        let before = admitted.len();
        assert_eq!(admitted.session_count(), 0);
        assert!(
            admitted
                .with_session(SessionId(9999), |_d, _p| ())
                .is_none()
        );
        assert!(admitted.session_parts(SessionId(9999)).is_none());
        assert_eq!(admitted.len(), before);
        assert_eq!(admitted.session_count(), 0);
    }

    #[test]
    fn run_listen_admits_up_to_max_sessions_then_refuses_and_stays_bounded() {
        let max_sessions = 3;
        let mut driver = run_listen(
            FloodingListener { max_sessions },
            trunk_config(),
            handshake(),
            max_programs(),
        );

        for _ in 0..max_sessions {
            assert!(matches!(driver.poll_accept(), AcceptOutcome::Admitted(_)));
        }
        assert_eq!(driver.session_count(), max_sessions);

        // Flood far beyond the bound: every one of these must be refused,
        // and — the memory-growth assertion — session_count must never
        // exceed max_sessions, checked on every single iteration, not just
        // at the end.
        for _ in 0..10_000 {
            assert!(matches!(driver.poll_accept(), AcceptOutcome::Refused));
            assert!(
                driver.session_count() <= max_sessions,
                "session_count grew past max_sessions under flood"
            );
        }
        assert_eq!(driver.session_count(), max_sessions);
    }

    #[test]
    fn ended_session_is_reaped_freeing_a_slot() {
        let mut driver = run_listen(
            FloodingListener { max_sessions: 1 },
            trunk_config(),
            handshake(),
            max_programs(),
        );
        let AcceptOutcome::Admitted(id) = driver.poll_accept() else {
            panic!("expected admission");
        };
        assert_eq!(driver.session_count(), 1);
        assert!(matches!(driver.poll_accept(), AcceptOutcome::Refused));

        let health = driver.finish(id).expect("finish terminates the session");
        assert!(matches!(health, HealthState::Ended));
        assert_eq!(
            driver.session_count(),
            0,
            "a terminated session must be reaped, freeing its slot"
        );
        assert!(
            driver.health(id).is_none(),
            "a reaped session is no longer queryable by id"
        );

        // The freed slot admits a new connection.
        assert!(matches!(driver.poll_accept(), AcceptOutcome::Admitted(_)));
    }

    /// `driver`/`driver_mut`/`reap_if_terminal` (issue #805 task 4) must let a
    /// caller reassemble exactly what `Self::feed`/`Self::finish` do in one
    /// call, but with the observe step exposed *between* the state change and
    /// the reap — the whole reason these exist (see `Self::driver`'s doc: a
    /// `Listener::Session` whose `Stage::In` isn't `&[u8]`, e.g.
    /// `multimux::source::rtmp`'s `RtmpIngestSession`, cannot use
    /// `Self::feed` at all).
    ///
    /// MUTATION-CHECKED: dropping the `driver_mut(id).finish()` call (so the
    /// session is never actually finished) would leave `driver(id)`'s health
    /// at `Live`, failing the `Ended` assertion below; dropping the
    /// `reap_if_terminal` call would leave `session_count()` at 1 and
    /// `driver(id)` still `Some(_)`, failing the assertions after it.
    #[test]
    fn driver_mut_and_reap_if_terminal_mirror_feed_semantics() {
        let mut driver = run_listen(
            FloodingListener { max_sessions: 1 },
            trunk_config(),
            handshake(),
            max_programs(),
        );
        let AcceptOutcome::Admitted(id) = driver.poll_accept() else {
            panic!("expected admission");
        };
        assert!(
            matches!(
                driver.driver(id).map(IngestDriver::health),
                Some(HealthState::Establishing)
            ),
            "a freshly admitted session must be Establishing, observable via driver()"
        );

        // `driver_mut` feeds through the exact same `IngestDriver::feed`
        // `Self::feed` calls internally, but does NOT reap on termination.
        driver
            .driver_mut(id)
            .expect("session just admitted")
            .feed(b"reply", stage::Instant::from_nanos(1));
        assert!(
            matches!(
                driver.driver(id).map(IngestDriver::health),
                Some(HealthState::Live)
            ),
            "driver_mut's feed must reach the session exactly like Self::feed would"
        );
        assert_eq!(driver.session_count(), 1, "not reaped: still Live");

        // Finishing must be observable via `driver()` BEFORE `reap_if_terminal`
        // removes it -- the exact ordering a driving loop that must
        // publish/flush before reaping depends on.
        driver.driver_mut(id).expect("still admitted").finish();
        assert!(
            matches!(
                driver.driver(id).map(IngestDriver::health),
                Some(HealthState::Ended)
            ),
            "finish() through driver_mut must be observable via driver() before reaping"
        );
        assert_eq!(driver.session_count(), 1, "not yet reaped");

        let health = driver
            .reap_if_terminal(id)
            .expect("a terminal session must be reaped");
        assert!(matches!(health, HealthState::Ended));
        assert_eq!(
            driver.session_count(),
            0,
            "reap_if_terminal must free the slot"
        );
        assert!(driver.driver(id).is_none());

        // A second call on an already-reaped id is a no-op, not a panic.
        assert!(driver.reap_if_terminal(id).is_none());
    }

    // --- Reconnect: bounded, caller-configurable, never spins --------------

    /// The smallest representable policy (`NonZeroU32::MIN`, 1 attempt) gives
    /// up on the first failed dial — and the zero policy that used to panic
    /// in `new` is now unrepresentable (`NonZeroU32::new(0)` is `None`).
    #[test]
    fn minimum_policy_gives_up_on_first_failure_and_zero_is_unrepresentable() {
        assert_eq!(std::num::NonZeroU32::new(0), None);
        let dialer = ScriptedDialer {
            sessions: VecDeque::new(),
            fail_with: FakeError("connection refused"),
        };
        let mut supervisor = DialSupervisor::new(
            dialer,
            test_reconnect_policy().with_limit(broadcast_net::backoff::RetryLimit::AtMost(
                std::num::NonZeroU32::MIN,
            )),
        );
        assert!(matches!(
            supervisor.try_dial(trunk_config(), handshake(), max_programs()),
            DialAttempt::GaveUp(_)
        ));
        assert_eq!(supervisor.attempts(), 1);
        assert!(supervisor.is_exhausted());
    }

    #[test]
    fn permanently_failing_dial_is_bounded_and_does_not_spin_or_grow() {
        let dialer = ScriptedDialer {
            sessions: VecDeque::new(),
            fail_with: FakeError("connection refused"),
        };
        let mut supervisor = DialSupervisor::new(
            dialer,
            test_reconnect_policy().with_limit(broadcast_net::backoff::RetryLimit::AtMost(
                std::num::NonZeroU32::new(3).unwrap(),
            )),
        );

        assert!(matches!(
            supervisor.try_dial(trunk_config(), handshake(), max_programs()),
            DialAttempt::Retry(_)
        ));
        assert_eq!(supervisor.attempts(), 1);
        assert!(matches!(
            supervisor.try_dial(trunk_config(), handshake(), max_programs()),
            DialAttempt::Retry(_)
        ));
        assert_eq!(supervisor.attempts(), 2);
        assert!(matches!(
            supervisor.try_dial(trunk_config(), handshake(), max_programs()),
            DialAttempt::GaveUp(_)
        ));
        assert_eq!(supervisor.attempts(), 3);
        assert!(supervisor.is_exhausted());

        // Flood: however many more times this is called, it must never dial
        // again (no growth in `attempts`) and must always report Exhausted,
        // not spin back into Retry/GaveUp.
        for _ in 0..10_000 {
            assert!(matches!(
                supervisor.try_dial(trunk_config(), handshake(), max_programs()),
                DialAttempt::Exhausted
            ));
            assert_eq!(
                supervisor.attempts(),
                3,
                "attempts must not grow past max_attempts under flood"
            );
        }
    }

    #[test]
    fn dial_supervisor_succeeds_within_the_bound_and_resets_attempts() {
        let good_session = ScriptedSession::new(vec![]);
        let dialer = ScriptedDialer {
            sessions: VecDeque::from(vec![good_session]),
            fail_with: FakeError("refused"),
        };
        let mut supervisor = DialSupervisor::new(
            dialer,
            test_reconnect_policy().with_limit(broadcast_net::backoff::RetryLimit::AtMost(
                std::num::NonZeroU32::new(2).unwrap(),
            )),
        );

        // First attempt succeeds immediately (the scripted dialer's one
        // queued session comes out on the very first `dial()` call).
        match supervisor.try_dial(trunk_config(), handshake(), max_programs()) {
            DialAttempt::Connected(_) => {}
            DialAttempt::Retry(_) => panic!("expected Connected, got Retry"),
            DialAttempt::GaveUp(_) => panic!("expected Connected, got GaveUp"),
            DialAttempt::Exhausted => panic!("expected Connected, got Exhausted"),
        }
        assert_eq!(supervisor.attempts(), 0);
        assert!(!supervisor.is_exhausted());
    }

    // --- Establishment: a real multi-round-trip handshake, no I/O ----------

    /// A genuinely multi-round-trip [`IngestSession`], shaped exactly like
    /// `rtsp_runtime::client::ClientSession`'s DESCRIBE → SETUP → PLAY
    /// sequence: it emits one request at a time via `poll_transmit`, consumes
    /// the peer's reply via `feed`, and only announces
    /// [`SessionEvent::Established`] after the third exchange completes.
    ///
    /// **It performs no I/O of any kind** — it has no socket, no runtime, and
    /// no `async fn`; it only moves bytes between its own two queues. The test
    /// below owns the "wire" itself, which is what makes the no-I/O claim an
    /// observable property rather than a promise.
    struct HandshakeSession {
        /// How many peer replies have been consumed so far.
        step: usize,
        outbound: VecDeque<Bytes>,
        pending: VecDeque<SessionEvent>,
    }

    /// The three requests `HandshakeSession` sends, in order — named after
    /// the RTSP sequence they stand in for.
    const HANDSHAKE_REQUESTS: [&[u8]; 3] = [b"DESCRIBE", b"SETUP", b"PLAY"];

    impl HandshakeSession {
        /// Queues the *first* request only. Note this is all `dial()` does —
        /// no connection, no negotiation.
        fn new() -> Self {
            HandshakeSession {
                step: 0,
                outbound: VecDeque::from(vec![Bytes::from_static(HANDSHAKE_REQUESTS[0])]),
                pending: VecDeque::new(),
            }
        }
    }

    impl Stage for HandshakeSession {
        type In<'a> = &'a [u8];
        type Out = SessionEvent;
        type Error = FakeError;

        fn feed(&mut self, input: &[u8], _now: stage::Instant) -> Result<(), FakeError> {
            if self.step >= HANDSHAKE_REQUESTS.len() {
                // Post-handshake media.
                self.pending.push_back(SessionEvent::Sample {
                    program: ProgramId::new(1),
                    track_id: TrackId::new(7),
                    retention: RetentionClass::Timed,
                    sample: sample(0xAB),
                });
                return Ok(());
            }
            // Each reply must be the 200 for the request we actually sent —
            // a real state machine correlates, so this fake does too.
            let expected = format!(
                "200 {}",
                String::from_utf8_lossy(HANDSHAKE_REQUESTS[self.step])
            );
            if input != expected.as_bytes() {
                return Err(FakeError("handshake reply out of sequence"));
            }
            self.step += 1;
            match HANDSHAKE_REQUESTS.get(self.step) {
                // More handshake to do: queue the next request.
                Some(next) => self.outbound.push_back(Bytes::from_static(next)),
                // Final reply consumed: now established, and the track set is
                // known (it came from the DESCRIBE-equivalent).
                None => {
                    self.pending.push_back(SessionEvent::Established);
                    self.pending.push_back(SessionEvent::NewProgram {
                        program: ProgramId::new(1),
                        tracks: vec![opaque_track(TrackId::new(7))],
                    });
                }
            }
            Ok(())
        }

        fn poll(&mut self) -> Option<SessionEvent> {
            self.pending.pop_front()
        }

        fn finish(&mut self) -> Result<(), FakeError> {
            Ok(())
        }

        fn demand(&self) -> Demand {
            Demand::Next { hint: 4096 }
        }
    }

    /// The handshake's outbound side: this is the *only* way a request leaves
    /// the session — it has no socket to write to.
    impl IngestSession for HandshakeSession {
        type Request = Bytes;

        fn poll_transmit(&mut self) -> Option<Bytes> {
            self.outbound.pop_front()
        }
    }

    /// A [`Dialer`] over [`HandshakeSession`] — `dial()` constructs and
    /// returns immediately, connecting nothing.
    struct HandshakeDialer;

    impl Dialer for HandshakeDialer {
        type Session = HandshakeSession;
        type Error = FakeError;

        fn dial(&mut self) -> Result<HandshakeSession, FakeError> {
            Ok(HandshakeSession::new())
        }
    }

    #[test]
    fn multi_round_trip_handshake_completes_through_feed_and_poll_transmit_only() {
        let mut dialer = HandshakeDialer;
        let mut driver = run_dial(&mut dialer, trunk_config(), handshake(), max_programs())
            .expect("dial constructs a session");

        // `dial()` did no I/O and did not establish anything.
        assert!(
            matches!(driver.health(), HealthState::Establishing),
            "dial() must not establish the session: {:?}",
            driver.health()
        );

        // The whole "network" is this Vec — every byte the session sends is
        // recorded here by the test, and every reply is handed back through
        // `feed`. Nothing else can move bytes, so a session that tried to do
        // its own I/O simply would not progress.
        let mut wire: Vec<Bytes> = Vec::new();
        let mut now = 0u64;

        // Pump: drain poll_transmit, answer each request, feed the reply.
        // Three round trips, driven entirely by this loop.
        for _ in 0..HANDSHAKE_REQUESTS.len() {
            let req = driver
                .poll_transmit()
                .expect("the session has a handshake request to send");
            assert!(
                driver.poll_transmit().is_none(),
                "one request in flight at a time"
            );
            wire.push(req.clone());

            let reply = format!("200 {}", String::from_utf8_lossy(&req));
            now += 1;
            driver.feed(reply.as_bytes(), stage::Instant::from_nanos(now));
        }

        // The exact request sequence went out, in order, through
        // poll_transmit — nowhere else.
        let sent: Vec<&[u8]> = wire.iter().map(|b| b.as_ref()).collect();
        assert_eq!(sent, HANDSHAKE_REQUESTS, "handshake request sequence");

        // MUTATION-CHECKED: the promotion out of Establishing lives in
        // `drain()`'s `Established` arm.
        assert!(
            matches!(driver.health(), HealthState::Live),
            "after the final handshake reply the session must be Live: {:?}",
            driver.health()
        );

        // And it is genuinely usable: the program announced with Established
        // has a Trunk, and post-handshake media lands in it.
        let trunk = driver
            .trunk(ProgramId::new(1))
            .cloned()
            .expect("the handshake announced program 1");
        let mut cursor = trunk.subscribe();
        driver.feed(b"media", stage::Instant::from_nanos(now + 1));
        match cursor.poll().expect("post-handshake sample on the ring") {
            crate::SampleCursorItem::Timed { track_id, .. } => {
                assert_eq!(track_id, TrackId::new(7))
            }
            other => panic!("expected Timed, got {other:?}"),
        }
    }

    /// A session that sends its first request and then never establishes,
    /// whatever it is fed — the stalled/half-open peer.
    struct StallingSession {
        outbound: VecDeque<Bytes>,
    }

    impl Stage for StallingSession {
        type In<'a> = &'a [u8];
        type Out = SessionEvent;
        type Error = FakeError;

        fn feed(&mut self, _input: &[u8], _now: stage::Instant) -> Result<(), FakeError> {
            Ok(()) // never errors, never establishes — just silence
        }

        fn poll(&mut self) -> Option<SessionEvent> {
            None
        }

        fn finish(&mut self) -> Result<(), FakeError> {
            Ok(())
        }

        fn demand(&self) -> Demand {
            Demand::Next { hint: 4096 }
        }
    }

    impl IngestSession for StallingSession {
        type Request = Bytes;

        fn poll_transmit(&mut self) -> Option<Bytes> {
            self.outbound.pop_front()
        }
    }

    struct StallingListener {
        max_sessions: usize,
    }

    impl Listener for StallingListener {
        type Session = StallingSession;
        type Error = FakeError;

        fn max_sessions(&self) -> usize {
            self.max_sessions
        }

        fn poll_accept(&mut self) -> Result<Option<StallingSession>, FakeError> {
            // Queues its first request, exactly like a real session would —
            // so this models "we sent our opening request and the peer went
            // silent", not "nothing ever happened".
            Ok(Some(StallingSession {
                outbound: VecDeque::from(vec![Bytes::from_static(HANDSHAKE_REQUESTS[0])]),
            }))
        }
    }

    #[test]
    fn never_completing_handshake_is_bounded_and_reported_not_leaked() {
        // `stage::Instant` counts microseconds: 1 s, with a full microsecond to the
        // deadline for the "strictly before" feed below.
        const DEADLINE: stage::Instant = stage::Instant::from_millis(1_000);
        let mut driver = run_listen(
            StallingListener { max_sessions: 1 },
            trunk_config(),
            HandshakePolicy::establish_by(DEADLINE),
            max_programs(),
        );

        let AcceptOutcome::Admitted(id) = driver.poll_accept() else {
            panic!("expected admission");
        };
        assert!(matches!(driver.health(id), Some(HealthState::Establishing)));
        // The one slot is taken, so nothing else gets in while this peer
        // stalls — which is exactly why the bound below must exist.
        assert!(matches!(driver.poll_accept(), AcceptOutcome::Refused));

        // Before the deadline, feeding it more silence must NOT terminate it:
        // a slow-but-progressing handshake is legitimate.
        assert!(
            driver
                .feed(id, b"...", stage::Instant::from_micros(999_999))
                .is_none(),
            "must not time out before the deadline"
        );
        assert!(matches!(driver.health(id), Some(HealthState::Establishing)));
        assert_eq!(driver.session_count(), 1);

        // At the deadline, with the handshake still incomplete, it terminates
        // — reported, with the deadline that was blown.
        // MUTATION-CHECKED: `check_handshake_deadline`.
        let health = driver
            .on_deadline(id, DEADLINE)
            .expect("the blown deadline must terminate the session");
        assert_eq!(
            health,
            HealthState::HandshakeTimedOut { deadline: DEADLINE },
            "a never-completing handshake must be reported as HandshakeTimedOut"
        );

        // And it is REAPED, not leaked: the slot is free again, so a flood of
        // half-open connections cannot squat max_sessions forever.
        assert_eq!(
            driver.session_count(),
            0,
            "a timed-out session must be reaped, not left pinning its slot"
        );
        assert!(driver.health(id).is_none());
        assert!(matches!(driver.poll_accept(), AcceptOutcome::Admitted(_)));
    }

    #[test]
    fn handshake_completing_exactly_at_the_deadline_still_establishes() {
        const DEADLINE: stage::Instant = stage::Instant::from_nanos(500);
        // A locally-established session (Established already queued), fed at
        // exactly the deadline: the deadline check runs *after* the feed is
        // drained, so this must be Live, not HandshakeTimedOut.
        let session = ScriptedSession::new(vec![]);
        let mut driver = IngestDriver::new(
            session,
            IngestConfig::for_test(HandshakePolicy::establish_by(DEADLINE))
                .with_trunk(trunk_config())
                .with_max_programs(max_programs()),
        );
        driver.feed(b"reply", DEADLINE);
        assert!(
            matches!(driver.health(), HealthState::Live),
            "a handshake completing exactly at the deadline must establish, \
             not be rejected by a nanosecond: {:?}",
            driver.health()
        );
    }

    #[test]
    fn next_deadline_surfaces_the_handshake_bound_while_establishing() {
        const DEADLINE: stage::Instant = stage::Instant::from_nanos(9_000);
        let mut dialer = HandshakeDialer;
        let mut driver = run_dial(
            &mut dialer,
            trunk_config(),
            HandshakePolicy::establish_by(DEADLINE),
            max_programs(),
        )
        .unwrap();

        // The session itself has no deadline of its own, so a caller driving
        // purely off next_deadline() would never fire the timeout check
        // unless the driver contributes the handshake bound here.
        assert_eq!(
            driver.next_deadline(),
            Some(DEADLINE),
            "while Establishing, next_deadline must surface the handshake bound"
        );

        // Once established it drops out again (the session's own None wins).
        for _ in 0..HANDSHAKE_REQUESTS.len() {
            let req = driver.poll_transmit().expect("handshake request");
            let reply = format!("200 {}", String::from_utf8_lossy(&req));
            driver.feed(reply.as_bytes(), stage::Instant::ZERO);
        }
        assert!(matches!(driver.health(), HealthState::Live));
        assert_eq!(
            driver.next_deadline(),
            None,
            "the handshake bound must not linger after establishment"
        );
    }

    /// [`HealthState`] equality is structural: states compare by variant, and
    /// `Failed` by the concrete error — never all-equal and never inverted.
    #[test]
    fn health_state_equality_is_structural() {
        let establishing_a: HealthState<FakeError> = HealthState::Establishing;
        let establishing_b: HealthState<FakeError> = HealthState::Establishing;
        let live: HealthState<FakeError> = HealthState::Live;
        let ended: HealthState<FakeError> = HealthState::Ended;
        let failed_a: HealthState<FakeError> = HealthState::Failed(FakeError("a"));
        let failed_a2: HealthState<FakeError> = HealthState::Failed(FakeError("a"));
        let failed_b: HealthState<FakeError> = HealthState::Failed(FakeError("b"));
        let timed_out_5: HealthState<FakeError> = HealthState::HandshakeTimedOut {
            deadline: stage::Instant::from_micros(5),
        };
        let timed_out_5b: HealthState<FakeError> = HealthState::HandshakeTimedOut {
            deadline: stage::Instant::from_micros(5),
        };
        let timed_out_6: HealthState<FakeError> = HealthState::HandshakeTimedOut {
            deadline: stage::Instant::from_micros(6),
        };

        assert_eq!(establishing_a, establishing_b);
        assert_eq!(live, HealthState::Live);
        assert_eq!(ended, HealthState::Ended);
        assert_eq!(failed_a, failed_a2);
        assert_eq!(timed_out_5, timed_out_5b);

        assert_ne!(live, ended);
        assert_ne!(establishing_a, failed_a);
        assert_ne!(failed_a, failed_b);
        assert_ne!(timed_out_5, timed_out_6);
        assert_ne!(live, timed_out_5);
    }

    /// A listener that hands back one pre-built session per queued entry, then
    /// idle — so a test can script exactly what each admitted session received.
    struct ScriptedListener {
        sessions: VecDeque<ScriptedSession>,
        max_sessions: usize,
    }

    impl Listener for ScriptedListener {
        type Session = ScriptedSession;
        type Error = FakeError;

        fn max_sessions(&self) -> usize {
            self.max_sessions
        }

        fn poll_accept(&mut self) -> Result<Option<ScriptedSession>, FakeError> {
            Ok(self.sessions.pop_front())
        }
    }

    /// The bounds and per-session accessors a `ListenDriver` exposes must
    /// report what it was built with and what its sessions announced — never a
    /// hardcoded bound, `None` for a live trunk, or a lost termination.
    #[test]
    fn listen_driver_exposes_bounds_refusals_and_trunks() {
        let announce = |program: u32, track: u32| SessionEvent::NewProgram {
            program: ProgramId::new(program),
            tracks: vec![opaque_track(TrackId::new(track))],
        };
        let session = ScriptedSession::new(vec![FeedOutcome::Events(vec![
            announce(0, 1),
            announce(1, 2),
            announce(2, 3),
            announce(3, 4),
        ])]);
        let mut driver = run_listen(
            ScriptedListener {
                sessions: VecDeque::from(vec![session]),
                max_sessions: 5,
            },
            trunk_config(),
            handshake(),
            nz(3),
        );

        assert_eq!(driver.max_programs(), nz(3));
        assert_eq!(driver.max_sessions(), 5);

        let AcceptOutcome::Admitted(id) = driver.poll_accept() else {
            panic!("expected admission");
        };
        assert_eq!(
            driver.refused_program_count(id),
            Some(0),
            "nothing refused before the session announces anything"
        );
        assert_eq!(
            driver.refused_program_count(SessionId(9999)),
            None,
            "an unknown session has no refusal count"
        );

        driver.feed(id, b"pat", stage::Instant::ZERO);
        assert_eq!(
            driver.refused_program_count(id),
            Some(1),
            "the fourth program past max_programs=3 is counted as refused"
        );
        assert!(
            driver.trunk(id, ProgramId::new(0)).is_some(),
            "an admitted program's Trunk is exposed"
        );
        assert!(
            driver.trunk(id, ProgramId::new(3)).is_none(),
            "a refused program gets no Trunk"
        );
    }

    /// `ListenDriver::feed` reports a session that went terminal, and reaps
    /// it; feeding an unknown id afterwards is a no-op.
    #[test]
    fn listen_driver_feed_reports_a_terminal_session() {
        let session = ScriptedSession::new(vec![FeedOutcome::Err(FakeError("boom"))]);
        let mut driver = run_listen(
            ScriptedListener {
                sessions: VecDeque::from(vec![session]),
                max_sessions: 2,
            },
            trunk_config(),
            handshake(),
            max_programs(),
        );
        let AcceptOutcome::Admitted(id) = driver.poll_accept() else {
            panic!("expected admission");
        };
        let health = driver
            .feed(id, b"bad", stage::Instant::ZERO)
            .expect("a failed session is reported, not swallowed");
        assert_eq!(health, HealthState::Failed(FakeError("boom")));
        assert_eq!(driver.session_count(), 0, "the terminal session was reaped");
        assert!(
            driver.feed(id, b"again", stage::Instant::ZERO).is_none(),
            "feeding an unknown id reports nothing"
        );
    }

    /// `IngestDriver` reports its configured bound, and `note_activity` marks
    /// a peer heard by a path other than `feed`.
    #[test]
    fn ingest_driver_reports_its_bound_and_activity() {
        let mut driver = IngestDriver::new(
            ScriptedSession::new(vec![]),
            IngestConfig::for_test(handshake()).with_max_programs(nz(3)),
        );
        assert_eq!(driver.max_programs(), nz(3));
        assert!(!driver.took_input(), "a fresh driver heard nothing");
        driver.note_activity();
        assert!(driver.took_input(), "note_activity marks the peer heard");
    }

    /// A feed to a running session is input from the peer: `took_input` reads
    /// true after it, through the driver and through `AdmittedDriver`, and
    /// false for a session that never heard anything.
    #[test]
    fn a_feed_to_a_running_session_is_input_from_the_peer() {
        let mut driver = IngestDriver::new(
            ScriptedSession::new(vec![FeedOutcome::Events(vec![])]),
            IngestConfig::for_test(handshake()),
        );
        assert!(!driver.took_input());
        driver.feed(b"bytes", stage::Instant::ZERO);
        assert!(driver.took_input(), "the feed carried input");
    }

    /// `AdmittedDriver`'s wrappers read the underlying session: progress
    /// state, drivers, delivered input, the live count, and the per-session
    /// clock origins — including after one session is reaped.
    #[test]
    fn admitted_driver_wrappers_and_reap_clock_retention() {
        use std::time::{Duration, Instant};

        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let session =
            ScriptedSession::new(vec![FeedOutcome::Events(vec![SessionEvent::NewProgram {
                program: ProgramId::new(0),
                tracks: vec![opaque_track(TrackId::new(1))],
            }])]);
        let mut admitted: AdmittedDriver<ScriptedListener, u32> = AdmittedDriver::new(
            run_listen(
                ScriptedListener {
                    sessions: VecDeque::from(vec![session, ScriptedSession::new(vec![])]),
                    max_sessions: 4,
                },
                trunk_config(),
                handshake(),
                max_programs(),
            ),
            start,
        );
        let active = admitted.active_sessions();
        assert!(admitted.is_empty());
        assert_eq!(admitted.len(), 0);

        let ids = admitted.accept().expect("accept");
        assert_eq!(ids.len(), 2);
        let (a, b) = (ids[0], ids[1]);
        admitted.register(a, start);
        admitted.register(b, at(150));
        assert_eq!(admitted.len(), 2);
        assert!(!admitted.is_empty());
        assert_eq!(active.load(std::sync::atomic::Ordering::SeqCst), 2);

        // The wrapper accessors reach the underlying session.
        assert!(admitted.driver(a).is_some());
        assert!(admitted.driver_mut(b).is_some());
        assert_eq!(
            admitted.with_session(a, |_driver, progress| {
                *progress += 1;
                *progress
            }),
            Some(1)
        );
        let parts = admitted.session_parts(b);
        assert!(parts.is_some(), "session_parts exposes the live session");
        assert!(admitted.with_session(SessionId(9999), |_, _| ()).is_none());

        // `took_input` reads the session's own activity mark.
        admitted
            .driver_mut(a)
            .expect("a is admitted")
            .note_activity();
        assert!(admitted.took_input(a));
        assert!(!admitted.took_input(b), "b heard nothing");
        assert!(!admitted.took_input(SessionId(9999)));

        // `feed` delivers the session's input (the NewProgram reaches the driver).
        admitted.feed(a, b"pat", stage::Instant::ZERO);
        assert!(
            admitted
                .driver(a)
                .and_then(|d| d.trunk(ProgramId::new(0)))
                .is_some(),
            "the fed session's announced program has a trunk"
        );

        // Reaping A frees its slot and its own clock, while B's admission
        // instant is retained.
        admitted.finish(a);
        assert!(admitted.reap(a), "a ended session is reaped");
        assert_eq!(admitted.len(), 1);
        assert_eq!(active.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            admitted.clocks.admit_base(b),
            at(150),
            "B's clock origin must survive A's reap"
        );
        assert_eq!(
            admitted.clocks.admit_base(a),
            start,
            "a reaped session keeps no clock origin"
        );
        assert_eq!(
            admitted.now(b, at(160)),
            stage::Instant::from_nanos(10_000_000_000)
        );
        assert_eq!(
            admitted.now(a, at(160)),
            stage::Instant::from_nanos(160_000_000_000)
        );

        // prune_clocks drops only ids that are no longer live.
        admitted.clocks.admit(SessionId(99), at(5));
        admitted.prune_clocks();
        assert_eq!(
            admitted.now(SessionId(99), at(7)),
            stage::Instant::from_nanos(7_000_000_000),
            "a non-live id's clock is dropped, falling back to the route start"
        );
        assert_eq!(
            admitted.clocks.admit_base(b),
            at(150),
            "prune_clocks keeps a live session's origin"
        );
    }
}
