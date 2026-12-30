#[cfg(test)]
pub(crate) mod segmenter_tests {
    /// #4363: a finished TS-HLS segment's bytes reach the trunk entry as the
    /// segmenter's own shared buffer, not a copy of it.
    #[test]
    fn a_ready_segment_shares_the_segmenters_buffer() {
        let bytes = bytes::Bytes::from(vec![7u8; 1024]);
        let out = transmux::mux_stage::SegmentOut {
            bytes: bytes.clone(),
            summary: transmux::mux_stage::SegmentSummary {
                track: broadcast_core::ids::TrackId::new(1),
                sequence: 0,
                start: 0,
                duration: 90_000,
                timescale: 90_000,
                bytes: 1024,
                independent: true,
                discontinuous: false,
            },
            tracks: Vec::new(),
        };
        let ready = ReadySegment::from(out);
        assert_eq!(ready.bytes.as_ptr(), bytes.as_ptr());
    }

    use crate::publish_queue::{
        TEST_PENDING_PUBLISH_MAX_WAIT as PENDING_PUBLISH_MAX_WAIT,
        TEST_PENDING_PUBLISH_QUEUE_CAP as PENDING_PUBLISH_QUEUE_CAP,
    };
    use crate::segmenter::program::*;
    use crate::trunk::{
        ArchiveOverrun, EventAnchor, PartEntry, RetentionClass, SegmentCursorItem, TrunkConfig,
    };
    use broadcast_hls::PartIndex;
    use timed_metadata::MediaTime;
    use transmux::pipeline::CodecConfig;

    pub(crate) const FRAME_DUR: u32 = transmux::VIDEO_CLOCK_RATE / 30;
    pub(crate) const GOP: u32 = 30;

    pub(super) use test_harness::values::nz;
    pub(crate) fn sample_at(i: u32, is_sync: bool) -> Sample {
        let nal = [0x65u8, 0xAAu8.wrapping_add(i as u8), (i % 256) as u8];
        let mut data = (nal.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&nal);
        Sample::new(
            data,
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(FRAME_DUR),
            is_sync,
        )
        .expect("valid timing")
    }

    /// A real H.264 video track at 90 kHz, as `media_plane::ts_session`'s
    /// test support builds it.
    pub(crate) fn track_spec(track_id: TrackId) -> TrackSpec {
        crate::ts_session::test_support::track_spec(track_id)
    }

    /// A Data track (a DVB SCTE-35/teletext PID) that cannot ride in fMP4.
    pub(crate) fn data_track_spec(track_id: TrackId) -> TrackSpec {
        TrackSpec::new(
            track_id,
            Timescale::try_new(90_000).expect("non-zero timescale"),
            CodecConfig::Data {
                identity: transmux::pipeline::DataIdentity::Ts {
                    stream_type: 0x86,
                    descriptors: Vec::new(),
                    carriage: transmux::pipeline::DataCarriage::Sections,
                },
            },
        )
    }

    pub(crate) fn fake_ready_entry(seq: u32) -> SegmentEntry {
        SegmentEntry::new(
            bytes::Bytes::from(vec![seq as u8; 4]),
            SegmentSeq::new(seq),
            Duration::from_secs(1),
            broadcast_core::stage::Instant::from_nanos(u64::from(seq)),
            false,
        )
    }

    /// A helper for these low-level tests: build a `ProgramSegmenter`
    /// directly (bypassing `try_new`'s real TS/fMP4 pipeline) over a
    /// caller-supplied `Trunk`, so a test can control the `Trunk`'s segment
    /// capacity and pins precisely.
    pub(crate) fn bare_segmenter(trunk: &Arc<Trunk>) -> ProgramSegmenter {
        let segment_writer = trunk.segment_writer().expect("first take succeeds");
        let seg = AnySegmenter::Ts(Box::new(
            StreamingTsHlsSegmenter::new(
                vec![track_spec(TrackId::new(1))],
                core::time::Duration::from_secs(1),
                8,
                test_harness::pending_limits(),
                test_harness::limits::ts_hls_timings(),
            )
            .expect("valid placeholder TS segmenter"),
        ));
        let mut ps = ProgramSegmenter {
            config: SegmenterConfig::new(test_limits(), test_targets()),
            extra_damage: parking_lot::Mutex::new(Vec::new()),
            parts_produced: 0,
            segments_produced: 0,
            non_idr_ts_cuts: 0,
            backlogged: false,
            timescale_moves: HashMap::new(),
            cursor: trunk.subscribe_from_backlog(),
            segment_writer,
            seg,
            mark_next_discontinuous: false,
            gap: None,
            next_timeline_ns: 0,
            track_generation: trunk.track_generation(),
            published_tracks: trunk.tracks(),
            reported_break: false,
            opened_by_break: BTreeSet::new(),
            gate_video_only: false,
            pending: VecDeque::new(),
            now: stage::Instant::ZERO,
            pending_since: None,
            anchor: None,
            pending_anchor: None,
            start_gate_open: false,
            start_gate_dropped: 0,
            start_gate_video_dropped: 0,
            start_gate_opened_logged: false,
            timeline_reanchor_pending: false,
            idr_wait: transmux::IdrWait::new(std::time::Duration::from_secs(6)),
            idr_fallback_active: false,
            idr_hold: VecDeque::new(),
            idr_hold_bytes: 0,
            gate_tail: VecDeque::new(),
            followers: Vec::new(),
            subtitle_followers: Vec::new(),
            leader_durations: LeaderDurations::new(),
            caption_detectors: HashMap::new(),
            captions_seen: BTreeSet::new(),
            captions_declared: Vec::new(),
            captions_unreported: false,
            caption_scan_started: HashMap::new(),
            captions_scan_complete: false,
            part_target_published: None,
            timeline: transmux::JumpDetector::new(Some(test_timeline_jump())),
            without_media: Default::default(),
            anchor_moves: Default::default(),
            anchor_seen: None,
            returning: Vec::new(),
            held_over: None,
            segment_earliest_pts: Default::default(),
            clock: Default::default(),
            rebase: Rebase::at(0),
            stepped: std::collections::VecDeque::new(),
            ingest_origin: broadcast_core::stage::Instant::ZERO,
        };
        ps.timeline.on_tracks(&ps.published_tracks);
        ps
    }

    /// Pre-populate `trunk`'s segment log with segments `1..=5`, as if
    /// published by an earlier `SegmentWriter`.
    pub(crate) fn pre_seed_five_segments(trunk: &Arc<Trunk>) {
        let seeding_writer = trunk.segment_writer().expect("first take succeeds");
        for seq in 1..=5u32 {
            seeding_writer
                .publish_segment(fake_ready_entry(seq))
                .expect("pre-seed accepted");
        }
    }

    pub(crate) fn pending_sequence_numbers(segmenter: &ProgramSegmenter) -> Vec<u32> {
        segmenter
            .pending
            .iter()
            .map(|item| match item {
                PendingPublish::Segment(e) => e.sequence_number.value(),
                PendingPublish::Part(p) => p.segment_number.value(),
            })
            .collect()
    }

    pub(crate) const NO_SIBLINGS: () = ();

    /// Build a segmenter for `trunk` with the route-like config a test wants.
    pub(crate) fn segmenter_for(trunk: &Arc<Trunk>, config: SegmenterConfig) -> ProgramSegmenter {
        let (segmenter, events) = ProgramSegmenter::try_new_with_siblings(
            trunk,
            config,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            events.is_empty(),
            "a healthy build emits no constructor events"
        );
        segmenter.expect("segmenter builds")
    }

    /// A trunk sized like the start-gate tests want (a 64-frame sample ring)
    /// carrying one real H.264 video track.
    pub(crate) fn video_trunk() -> (Arc<Trunk>, crate::trunk::TrunkWriter) {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        (trunk, writer)
    }

    /// The AAC track spec of the public `h264-aac.ts` capture, renumbered.
    pub(crate) fn aac_track_spec(track_id: TrackId) -> TrackSpec {
        let ts = test_fixtures::read("ts/h264-aac.ts");
        let media = test_harness::collect::media_from_ts(&ts).expect("demux TS");
        let mut spec = media
            .tracks
            .iter()
            .find(|t| matches!(t.spec.config, CodecConfig::Aac { .. }))
            .expect("fixture has an AAC track")
            .spec
            .clone();
        spec.track_id = track_id;
        spec
    }

    pub(crate) fn fmp4_config() -> SegmenterConfig {
        SegmenterConfig::new(test_limits(), test_targets())
            .with_container(Container::Fmp4)
            .with_target_duration(Duration::from_secs(1))
            .with_part_target(Duration::from_millis(250))
    }

    pub(crate) fn ts_config() -> SegmenterConfig {
        SegmenterConfig::new(test_limits(), test_targets())
            .with_container(Container::MpegTs)
            .with_target_duration(Duration::from_secs(1))
            .with_part_target(Duration::from_millis(250))
    }

    /// A zero timescale is an error where it is read, never a silent 1 Hz:
    /// the typed boundary refuses it (`Timescale::try_new(0)`), and
    /// `rescale_to_90k` only ever sees a non-zero `Timescale`.
    #[test]
    pub(crate) fn a_zero_timescale_is_a_typed_error_not_a_silent_one() {
        let err = Timescale::try_new(0).expect_err("a zero timescale is an error");
        assert_eq!(err.field, "timescale");
        assert_eq!(err.reason, "must be non-zero");
        assert_eq!(
            rescale_to_90k(7, Timescale::try_new(1).expect("non-zero timescale")),
            7 * 90_000
        );
    }

    /// Issue #1083 W9: the production segmenter must call
    /// [`SegmentWriter::note_segment_start`], so the trunk's per-segment
    /// event attribution (`Trunk::events_in_segment`) is non-empty for a
    /// segment a real SCTE-35 event falls inside. Before this fix nothing in
    /// production ever called `note_segment_start`, so the DASH `emsg`
    /// injection path (`crate::origin::resource::inject_segment_events`) saw
    /// an empty event list for every real segment.
    ///
    /// Drives the real `ProgramSegmenter::pump` (the production entry point
    /// `drive_program_segmenters` calls, where the segment start is
    /// recorded), not a direct `seg.push` — the latter would bypass exactly
    /// the code this fixes.
    ///
    /// Biting test: delete the `self.segment_writer.note_segment_start(...)`
    /// call from `queue_segment` and this test's `events_in_segment` walk
    /// finds nothing, failing the assertion.
    #[test]
    pub(crate) fn program_segmenter_notes_each_segments_start_media_time() {
        // A bare trunk with the real video track (90000 ticks/s == the event
        // ring's own 90 kHz clock).
        // A sample ring large enough to retain every frame (the segmenter
        // subscribes from the backlog; a small ring would evict the head).
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(512))
                .with_sparse_capacity(nz(16))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(16))
                .with_part_capacity(nz(16)),
        );
        let writer = trunk.writer().expect("first trunk writer");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);

        // A real SCTE-35 splice_insert (event_id 2002) at pts 0.
        let splice_bytes = test_fixtures::read("scte35/splice-insert-2002.bin");
        let mut timeline = timed_metadata::Timeline::default();
        let ev = timeline.push_scte35(&splice_bytes).unwrap();
        writer.publish_event(ev, EventAnchor::Media(MediaTime::from_90khz_ticks(0)));

        // Write enough frames into the trunk to cut a few real segments (a
        // sync frame every 45 frames == 0.5 s, target 1.0 s).
        for i in 0..200u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(45)),
            );
        }

        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        // `pump` drains the backlog cursor and publishes whatever segments
        // that produced — the production path.
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let last = trunk
            .last_closed_segment()
            .expect("the segmenter must have closed at least one segment");
        let attributed = (1..=last.value()).any(|seq| {
            trunk
                .events_in_segment(SegmentSeq::new(seq))
                .iter()
                .any(|e| {
                    matches!(
                        e.event.source,
                        timed_metadata::event::SourcePayload::Scte35 { .. }
                    )
                })
        });
        assert!(
            attributed,
            "a published SCTE-35 event must be attributable to a segment;  \
            `note_segment_start` was never called by the production segmenter before W9  \
            (closed segments: 1..={last})"
        );
    }

    /// **Review item 1, `try_new`'s `Container::MpegTs` arm.** Building a
    /// TS-container segmenter against a `Trunk` that already holds segments
    /// (e.g. a `SegmentWriter` dropped and re-issued — `media_plane` issue
    /// #1082) must resume numbering from `SegmentWriter::next_sequence_number()`,
    /// not renumber from 1 — a segmenter seeded from 1 has every segment it
    /// cuts rejected as non-monotonic and dropped.
    #[test]
    pub(crate) fn try_new_ts_arm_seeds_from_an_already_populated_trunk() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        trunk
            .writer()
            .expect("first take succeeds")
            .set_tracks(vec![track_spec(TrackId::new(1))]);
        pre_seed_five_segments(&trunk);

        let mut segmenter = segmenter_for(&trunk, ts_config());

        // Push samples through a sync boundary past the 1s target so the
        // segmenter cuts at least one real segment.
        for i in 0..90u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);

        assert_eq!(
            trunk.last_closed_segment(),
            Some(SegmentSeq::new(6)),
            "the first segment a freshly-built TS segmenter cuts against an \
             already-populated Trunk must resume from next_sequence_number(), \
             not renumber from 1"
        );
    }

    #[test]
    fn apply_track_change_ts_rebuild_rearms_the_start_gate() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        trunk
            .writer()
            .expect("first take succeeds")
            .set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = bare_segmenter(&trunk);
        segmenter.config = ts_config();
        segmenter.published_tracks = trunk.tracks();
        segmenter.start_gate_open = true;
        segmenter.start_gate_dropped = 7;
        segmenter.start_gate_video_dropped = 7;
        segmenter.start_gate_opened_logged = true;
        segmenter
            .idr_hold
            .push_back((TrackId::new(1), sample_at(0, true)));
        segmenter.idr_hold_bytes = 1;

        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );

        assert!(!segmenter.start_gate_open);
        assert_eq!(segmenter.start_gate_dropped, 0);
        assert_eq!(segmenter.start_gate_video_dropped, 0);
        assert!(!segmenter.start_gate_opened_logged);
        assert!(segmenter.idr_hold.is_empty());
        assert_eq!(segmenter.idr_hold_bytes, 0);
    }

    #[test]
    fn build_fmp4_segmenter_uses_the_caller_sequence_numbers() {
        let config = fmp4_config();
        let seg = build_fmp4_segmenter(
            &config,
            vec![track_spec(TrackId::new(1))],
            transmux::ll_hls::Resume::numbered(9, 8),
        )
        .expect("fMP4 builder succeeds with one video track");
        assert_eq!(seg.next_sequence_numbers(), (9, 8));
    }

    /// **Review item 1's rebuild arm.** A rebuilt TS segmenter's first cut
    /// segment must resume from `next_sequence_number()`, not renumber from 1.
    #[test]
    pub(crate) fn apply_track_change_ts_rebuild_seeds_from_next_sequence_number() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        trunk
            .writer()
            .expect("first take succeeds")
            .set_tracks(vec![track_spec(TrackId::new(1))]);
        pre_seed_five_segments(&trunk);

        // `bare_segmenter` already builds its placeholder Ts segmenter over
        // track 1 — so re-announcing that same track_id below fails
        // `add_track`'s duplicate check on the (only) entry, forcing the
        // rebuild path.
        let mut segmenter = bare_segmenter(&trunk);
        // The placeholder segmenter `bare_segmenter` builds is a TS one, so
        // the rebuild it triggers below takes `apply_track_change`'s own
        // `Container::MpegTs` arm.
        segmenter.config = ts_config();

        segmenter.published_tracks = trunk.tracks();
        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );

        for i in 0..90u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);

        assert_eq!(
            trunk.last_closed_segment(),
            Some(SegmentSeq::new(6)),
            "the rebuilt TS segmenter's first cut segment must resume from \
             next_sequence_number(), not renumber from 1"
        );
    }

    /// Push ~3 s of 25 fps video (a keyframe every 25 frames) and publish what
    /// closes.
    pub(crate) fn push_gop_run(segmenter: &mut ProgramSegmenter, first_frame: u32) {
        for i in first_frame..first_frame + 75 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(25)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);
    }

    /// Audit r07-C7 (#1083): a Data/Subtitle track joining mid-stream must
    /// neither panic the rebuild nor leave an MPEG-TS placeholder installed
    /// on an fMP4 route (which would publish TS bytes as `seg-*.m4s`). The
    /// fMP4 segmenter is rebuilt over the muxable tracks only and numbering
    /// continues.
    #[test]
    pub(crate) fn fmp4_rebuild_with_a_data_track_keeps_fmp4_and_numbering() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(64)),
        );
        let writer = trunk.writer().expect("first take succeeds");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut cursor = trunk.subscribe_segments();
        push_gop_run(&mut segmenter, 0);
        let before = trunk.last_closed_segment().expect("a segment closed");

        // A routine PMT version bump adds a Data PID.
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            data_track_spec(TrackId::new(2)),
        ]);
        segmenter.published_tracks = trunk.tracks();
        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );
        let AnySegmenter::Fmp4(rebuilt) = &segmenter.seg else {
            panic!("an fMP4 route must keep producing fMP4 after a track change");
        };
        // The rebuilt segmenter carries only the muxable tracks, so its init
        // segment is buildable (a Data track of another family makes it `DataIdentityMismatch`).
        rebuilt
            .init_segment()
            .expect("rebuilt segmenter must be able to build its init segment");

        push_gop_run(&mut segmenter, 75);
        let after = trunk.last_closed_segment().expect("segments closed");
        assert!(
            after > before,
            "numbering must continue: {before} -> {after}"
        );
        let mut checked = 0;
        while let Some(item) = cursor.poll() {
            if let SegmentCursorItem::Segment(entry) = item {
                assert_ne!(
                    entry.bytes[0], TS_SYNC_BYTE,
                    "segment {} is MPEG-TS bytes on an fMP4 route",
                    entry.sequence_number
                );
                let four_cc = &entry.bytes[4..8];
                assert!(
                    four_cc == isobmff::segments::STYP.as_slice()
                        || four_cc == isobmff::segments::MOOF.as_slice(),
                    "segment {} does not start with an fMP4 box: {:02x?}",
                    entry.sequence_number,
                    &entry.bytes[..8]
                );
                checked += 1;
            }
        }
        assert!(
            checked >= 2,
            "expected segments from both runs, saw {checked}"
        );
    }

    pub(crate) const TS_SYNC_BYTE: u8 = 0x47;

    /// The effective track set a refused change leaves behind: the segmenter
    /// keeps producing fMP4 and its published set does not grow.
    #[test]
    pub(crate) fn fmp4_rebuild_with_no_muxable_track_keeps_the_current_segmenter() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(64)),
        );
        let writer = trunk.writer().expect("first take succeeds");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());

        writer.set_tracks(vec![data_track_spec(TrackId::new(2))]);
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(matches!(segmenter.seg, AnySegmenter::Fmp4(_)));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SegmenterEvent::TracksActive(false))),
            "a data-only change must announce no active tracks: {events:?}"
        );
        assert_eq!(
            segmenter
                .published_tracks
                .iter()
                .map(|t| t.track_id)
                .collect::<Vec<_>>(),
            vec![TrackId::new(1)],
            "a refused change must leave the published set the installed segmenter carries"
        );

        // And an empty set (every track removed).
        writer.set_tracks(Vec::new());
        segmenter.published_tracks = trunk.tracks();
        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );
        assert!(matches!(segmenter.seg, AnySegmenter::Fmp4(_)));
    }

    /// The in-band marker, not the trunk's generation, decides when the
    /// announced track specs move.
    #[test]
    pub(crate) fn route_track_specs_follow_the_in_band_marker_not_the_trunk_generation() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(512))
                .with_sparse_capacity(nz(16))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(16))
                .with_part_capacity(nz(16)),
        );
        let writer = trunk.writer().expect("first take succeeds");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        for i in 0..10u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(45)),
            );
        }
        let mut changed = track_spec(TrackId::new(1));
        changed.timescale = broadcast_core::timescale!(45_000);
        writer.set_tracks(vec![changed.clone()]);
        assert_eq!(trunk.track_generation(), 2);
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SegmenterEvent::TrackSpecs(_))),
            "the in-band marker must announce the new specs: {events:?}"
        );
        assert_eq!(segmenter.published_tracks[0].timescale.get(), 45_000);
    }

    /// Item 5 (unit): a discontinuity recorded while a segment is in progress
    /// must NOT change that segment's start — it is promoted to the NEXT
    /// segment boundary. Driven directly on the anchor state, since an fMP4
    /// segmenter cannot be made to keep cutting after a jump large enough to
    /// be detected as a discontinuity.
    ///
    /// Biting test: assign `self.anchor = Some(fresh)` unconditionally (the
    /// pre-fix behaviour) and the in-progress segment's start changes.
    #[test]
    fn a_pending_anchor_does_not_change_the_in_progress_segment() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(16))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(16))
                .with_part_capacity(nz(16)),
        );
        trunk
            .writer()
            .expect("writer")
            .set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());

        // Establish the initial anchor for segment 1.
        segmenter.anchor = Some(MediaAnchor {
            source_90k: 0,
            timeline_ns: 0,
        });
        // A discontinuity observed mid-segment-1: it must NOT retro-stamp
        // segment 1.
        segmenter.pending_anchor = Some(MediaAnchor {
            source_90k: 900_090,
            timeline_ns: 0,
        });
        assert_eq!(
            segmenter.anchor.map(|a| a.source_90k),
            Some(0),
            "the in-progress segment's anchor must be unchanged by a pending one"
        );

        // Close segment 1 (duration 1 s == 90000 ticks) -> the pending anchor
        // is promoted, offset by that segment's duration.
        segmenter.queue_segment(ReadySegment {
            bytes: vec![0u8; 8].into(),
            segment_seq: SegmentSeq::new(1),
            duration: Duration::from_secs(1),
            discontinuous: false,
        });
        let promoted = segmenter.anchor.expect("anchor promoted");
        assert_eq!(
            promoted.source_90k, 900_090,
            "the NEXT segment must be anchored to the post-jump clock"
        );
        assert_eq!(
            promoted.timeline_ns, 1_000_000_000,
            "the promoted anchor's timeline position is the end of the closed segment (1 s in ns)"
        );
        assert!(
            segmenter.pending_anchor.is_none(),
            "the pending anchor is consumed, not re-applied"
        );
    }

    /// Issue #1428: an AAC config change (sample rate or channel count) is a
    /// discontinuity trigger on a classic-TS route; an unchanged AAC
    /// re-announce is not.
    #[test]
    fn apply_track_change_ts_aac_config_change_arms_discontinuity() {
        let video = track_spec(TrackId::new(1));
        let audio = aac_track_spec(TrackId::new(2));

        let unchanged = ts_playlist_after_respec(
            vec![video.clone(), audio.clone()],
            vec![video.clone(), audio.clone()],
        );
        assert!(
            !unchanged.contains("#EXT-X-DISCONTINUITY"),
            "unchanged AAC re-announce must not arm a discontinuity: {unchanged}"
        );

        let mut rate = audio.clone();
        if let CodecConfig::Aac { sample_rate, .. } = &mut rate.config {
            *sample_rate = if *sample_rate == 48_000 {
                44_100
            } else {
                48_000
            };
        }
        let pl = ts_playlist_after_respec(
            vec![video.clone(), audio.clone()],
            vec![video.clone(), rate],
        );
        assert!(
            pl.contains("#EXT-X-DISCONTINUITY"),
            "AAC sample_rate change must arm a discontinuity: {pl}"
        );

        let mut chans = audio.clone();
        if let CodecConfig::Aac { channel_count, .. } = &mut chans.config {
            *channel_count = if *channel_count == 2 { 1 } else { 2 };
        }
        let pl = ts_playlist_after_respec(vec![video.clone(), audio], vec![video, chans]);
        assert!(
            pl.contains("#EXT-X-DISCONTINUITY"),
            "AAC channel_count change must arm a discontinuity: {pl}"
        );
    }

    /// Push a first run, apply `respec` as a track change, push a second run,
    /// and return the rebuilt TS segmenter's rendered playlist.
    fn ts_playlist_after_respec(initial: Vec<TrackSpec>, respec: Vec<TrackSpec>) -> String {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("first take succeeds");
        writer.set_tracks(initial);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        for i in 0..45u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);
        writer.set_tracks(respec);
        segmenter.published_tracks = trunk.tracks();
        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );
        for i in 45..90u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);
        let AnySegmenter::Ts(ts) = &segmenter.seg else {
            panic!("ts")
        };
        ts.playlist().expect("playlist")
    }

    /// A changed spec must arm a discontinuity on the rebuilt TS segmenter;
    /// an unchanged re-announce must not.
    #[test]
    pub(crate) fn apply_track_change_ts_changed_spec_arms_discontinuity() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("first take succeeds");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());

        // Push a first run so a segment closes.
        for i in 0..45u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);

        // Changed spec: bump the timescale (a discontinuity trigger).
        let mut changed = track_spec(TrackId::new(1));
        changed.timescale = broadcast_core::timescale!(45_000);
        writer.set_tracks(vec![changed.clone()]);
        segmenter.published_tracks = trunk.tracks();
        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );

        for i in 45..90u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);

        let AnySegmenter::Ts(ts) = &segmenter.seg else {
            panic!("ts")
        };
        let pl = ts.playlist().expect("playlist");
        assert!(
            pl.contains("#EXT-X-DISCONTINUITY"),
            "changed spec must arm a discontinuity: {pl}"
        );

        // Unchanged re-announce: no discontinuity armed.
        let trunk2 = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer2 = trunk2.writer().expect("first take succeeds");
        writer2.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter2 = segmenter_for(&trunk2, ts_config());
        for i in 0..45u32 {
            segmenter2
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter2.publish_ready(stage::Instant::ZERO);
        writer2.set_tracks(vec![track_spec(TrackId::new(1))]);
        segmenter2.published_tracks = trunk2.tracks();
        let mut events2 = Vec::new();
        segmenter2.apply_track_change(
            &trunk2,
            &mut events2,
            &NO_SIBLINGS,
            trunk2.track_generation(),
            stage::Instant::ZERO,
        );
        for i in 45..90u32 {
            segmenter2
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter2.publish_ready(stage::Instant::ZERO);
        let AnySegmenter::Ts(ts2) = &segmenter2.seg else {
            panic!("ts")
        };
        let pl2 = ts2.playlist().expect("playlist");
        assert!(
            !pl2.contains("#EXT-X-DISCONTINUITY"),
            "unchanged re-announce must not arm a discontinuity: {pl2}"
        );
    }

    /// `ProgramSegmenter::publish_without_blocking` must never call the
    /// blocking `SegmentWriter::publish_segment` — `pump`/`flush` run
    /// synchronously on whatever thread the owning async ingest task is
    /// scheduled on (a shared tokio worker in production), so a stalled
    /// `ArchiveOverrun::StallIngest` DVR pin blocking that call would park
    /// the worker thread for up to `media_plane`'s bounded wait.
    #[test]
    pub(crate) fn publish_without_blocking_never_blocks_the_calling_thread() {
        // Segment-log capacity 1, and a `StallIngest` pin this test never
        // drains: every publish past the first would need to block under
        // the pre-fix, direct `publish_segment` call. Only 5 entries — well
        // under `PENDING_PUBLISH_QUEUE_CAP` — so the queue-depth expiry
        // (tested separately below) does not also fire here.
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let _pinned_cursor = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            for seq in 1..=5u32 {
                segmenter.publish_without_blocking(
                    PendingPublish::Segment(fake_ready_entry(seq)),
                    stage::Instant::ZERO,
                );
            }
            done_tx.send(segmenter).expect("send back for inspection");
        });

        let segmenter = done_rx.recv_timeout(Duration::from_millis(500)).expect(
            "publish_without_blocking must never block — the pinned \
                 cursor above is never drained in this test",
        );
        handle.join().unwrap();

        // Nothing was silently dropped: whatever could not go through yet
        // is queued, in order, for the next call to retry.
        assert_eq!(
            pending_sequence_numbers(&segmenter),
            (2..=5).collect::<Vec<_>>(),
            "the queue must hold exactly the entries that could not be \
             published yet, in order — seq 1 alone fit before capacity was reached"
        );
    }

    #[test]
    pub(crate) fn pending_queue_is_capped_even_before_the_deadline_elapses() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);

        // Publish well past the cap; the never-drained `stall` pin blocks
        // every eviction past the first.
        for seq in 1..=(PENDING_PUBLISH_QUEUE_CAP as u32 + 20) {
            segmenter.publish_without_blocking(
                PendingPublish::Segment(fake_ready_entry(seq)),
                stage::Instant::ZERO,
            );
        }

        assert!(
            segmenter.pending.len() <= PENDING_PUBLISH_QUEUE_CAP,
            "queue length {} exceeded the cap {}",
            segmenter.pending.len(),
            PENDING_PUBLISH_QUEUE_CAP
        );
        // The stalled pin must actually have been terminated (live output
        // unfroze), not merely have its backlog silently truncated.
        assert!(
            matches!(stall.poll(), Some(SegmentCursorItem::Terminated)),
            "the stalled StallIngest pin must be terminated once the queue cap is hit"
        );
    }

    #[test]
    pub(crate) fn queue_cap_counts_stuck_segments_not_queued_parts() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(64))
                .with_part_capacity(nz(64)),
        );
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);

        // Seg 1 fills the (capacity-1) segment log with no eviction needed,
        // so it publishes immediately. Seg 2 needs to evict seg 1, which
        // the never-drained `stall` pin (still sitting on seg 1) blocks —
        // this is the one that actually gets stuck.
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(1)),
            stage::Instant::ZERO,
        );
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(2)),
            stage::Instant::ZERO,
        );

        // ...then far more parts than the (item-count) cap used to allow —
        // simulating an LL-HLS route's part cadence while that one segment
        // stays stuck. Every one of these queues up behind the stuck
        // segment (parts never jump ahead — see `publish_in_stream_order`'s
        // own doc) rather than draining.
        for i in 0..(PENDING_PUBLISH_QUEUE_CAP as u32 * 4) {
            segmenter.publish_without_blocking(
                PendingPublish::Part(PartEntry::new(
                    bytes::Bytes::from_static(b"x"),
                    SegmentSeq::new(2),
                    PartIndex::new(i),
                    Duration::from_millis(200),
                    i == 0,
                )),
                stage::Instant::ZERO,
            );
        }

        // `stall`'s cursor legitimately has real backlog to read (seg 1) —
        // the assertion is that it was never force-expired (`Terminated`),
        // not that `poll()` returns nothing at all.
        assert!(
            !matches!(stall.poll(), Some(SegmentCursorItem::Terminated)),
            "a single stuck segment behind a flood of queued parts must not \
             force-expire the pin — only PENDING_PUBLISH_QUEUE_CAP SEGMENTS \
             (or the 30s deadline) may do that"
        );
    }

    #[test]
    pub(crate) fn stuck_segment_under_the_deadline_is_not_expired() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);
        let base = stage::Instant::from_millis(60_000);

        // Seg 1 fills the (capacity-1) log with no eviction needed; seg 2
        // needs to evict it, which the never-drained `stall` pin blocks.
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(1)),
            stage::Instant::ZERO,
        );
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(2)),
            stage::Instant::ZERO,
        );
        assert_eq!(
            segmenter.pending.len(),
            1,
            "seg 2 must be stuck, not dropped"
        );

        // A 3s-old stall — comfortably under PENDING_PUBLISH_MAX_WAIT (30s).
        segmenter.pending_since = Some(
            base.checked_sub(Duration::from_secs(3))
                .expect("injected past instant"),
        );
        segmenter.drain_pending(base);

        // `stall`'s cursor legitimately has real backlog to read (seg 1) —
        // the assertion is that it was never force-expired (`Terminated`),
        // not that `poll()` returns nothing at all.
        assert!(
            !matches!(stall.poll(), Some(SegmentCursorItem::Terminated)),
            "a 3s stall must not force-expire the pin — PENDING_PUBLISH_MAX_WAIT is 30s"
        );
        assert_eq!(
            segmenter.pending.len(),
            1,
            "the segment must still be queued, waiting for the pin to advance"
        );
    }

    #[test]
    pub(crate) fn stuck_segment_past_the_deadline_is_expired() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);
        let base = stage::Instant::from_millis(60_000);

        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(1)),
            stage::Instant::ZERO,
        );
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(2)),
            stage::Instant::ZERO,
        );

        segmenter.pending_since = Some(
            base.checked_sub(PENDING_PUBLISH_MAX_WAIT + Duration::from_secs(1))
                .expect("injected past instant"),
        );
        segmenter.drain_pending(base);

        assert!(
            matches!(stall.poll(), Some(SegmentCursorItem::Terminated)),
            "a stall past PENDING_PUBLISH_MAX_WAIT must force-expire the pin"
        );
        assert_eq!(
            segmenter.pending.len(),
            0,
            "the segment must have been retried and accepted once the pin was expired"
        );
    }

    #[test]
    pub(crate) fn pending_since_resets_when_the_front_item_publishes_not_only_when_the_queue_empties()
     {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);
        let base = stage::Instant::from_millis(60_000);

        // Seg 1 fills the (capacity-1) log immediately. Seg 2 needs to
        // evict it, which the pin (not yet having consumed seg 1) blocks.
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(1)),
            stage::Instant::ZERO,
        );
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(2)),
            stage::Instant::ZERO,
        );
        // Seg 3 queues up behind the still-stuck seg 2 — never even
        // attempted yet, since `drain_pending` stops at the stuck front.
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(3)),
            stage::Instant::ZERO,
        );
        assert_eq!(
            pending_sequence_numbers(&segmenter),
            vec![2, 3],
            "seg 2 stuck, seg 3 queued behind it"
        );

        // Make seg 2's stall LOOK already past the deadline — simulating
        // that it has been stuck for a long time before finally resolving.
        segmenter.pending_since = Some(
            base.checked_sub(PENDING_PUBLISH_MAX_WAIT + Duration::from_secs(1))
                .expect("injected past instant"),
        );

        // The pin genuinely advances now: it consumes seg 1, so evicting it
        // for seg 2 is no longer blocked.
        assert!(
            matches!(stall.poll(), Some(SegmentCursorItem::Segment(_))),
            "the pin must read real backlog (seg 1) here, not Terminated"
        );
        segmenter.drain_pending(base);

        // The decisive check: seg 3's own stall (the pin still has not
        // consumed seg 2, so evicting it for seg 3 is freshly blocked) has
        // been underway for 0 real seconds and must not be force-expired on
        // the strength of seg 2's old, already-resolved stall timestamp.
        // Pre-fix, it IS force-expired here — which (as an observable side
        // effect) also lets seg 3 itself slip through immediately once the
        // pin gives up, leaving `pending` empty instead of `[3]`.
        assert!(
            !matches!(stall.poll(), Some(SegmentCursorItem::Terminated)),
            "seg 3's stall just started (0s old) — it must not be force-expired on \
             the strength of seg 2's old, already-resolved stall timestamp"
        );
        assert_eq!(
            pending_sequence_numbers(&segmenter),
            vec![3],
            "seg 2 must have been accepted once the pin advanced past it, and seg 3 \
             must still be waiting (genuinely stuck, not force-expired through)"
        );
    }

    #[test]
    pub(crate) fn stream_order_keeps_a_later_segments_part_from_landing_ahead_of_a_stuck_segment() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(64))
                .with_part_capacity(nz(64)),
        );
        let _stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);

        // Segment 0 fills the (capacity-1) log; the pin (created before it,
        // and never drained) has not consumed it, so evicting it for
        // segment 1 is blocked.
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(0)),
            stage::Instant::ZERO,
        );

        let parts = vec![
            PartInfo::new(
                vec![0u8; 4],
                Duration::from_millis(200),
                1,
                PartIndex::new(0),
            )
            .with_independent(true),
            PartInfo::new(
                vec![0u8; 4],
                Duration::from_millis(200),
                1,
                PartIndex::new(1),
            )
            .with_independent(false),
            // Segment 2's opening part — already produced (the segmenter
            // has started buffering the next segment) even though segment
            // 1 has not been queued yet in this same call.
            PartInfo::new(
                vec![0u8; 4],
                Duration::from_millis(200),
                2,
                PartIndex::new(0),
            )
            .with_independent(true),
        ];
        let segments = vec![ReadySegment {
            bytes: vec![1u8; 4].into(),
            segment_seq: SegmentSeq::new(1),
            duration: Duration::from_secs(1),
            discontinuous: false,
        }];

        segmenter.publish_in_stream_order(parts, segments);

        // Segment 1's own two parts must have gone through — they were
        // never behind anything stuck.
        assert!(
            trunk
                .part_bytes(SegmentSeq::new(1), PartIndex::new(0))
                .is_some()
                && trunk
                    .part_bytes(SegmentSeq::new(1), PartIndex::new(1))
                    .is_some(),
            "segment 1's own parts must reach the Trunk — nothing was ever stuck ahead of them"
        );
        // Segment 1 itself must be stuck (queued, not yet in the Trunk) —
        // the last CLOSED segment is still segment 0, the one that filled
        // capacity.
        assert_eq!(
            trunk.last_closed_segment(),
            Some(SegmentSeq::new(0)),
            "segment 1 must still be stuck behind the un-consumed StallIngest pin"
        );
        // THE INVARIANT: segment 2's opening part must NOT have bypassed
        // the still-stuck segment 1 — it must be queued behind it, in
        // stream order, not delivered early.
        assert!(
            trunk
                .part_bytes(SegmentSeq::new(2), PartIndex::new(0))
                .is_none(),
            "segment 2's opening part must not land in the Trunk ahead of the \
             still-stuck segment 1's own close"
        );
    }

    /// One segment per second: 30 fps frames with a sync sample every 30.
    pub(crate) fn gapless_pts(i: u32) -> i64 {
        i64::from(i) * i64::from(FRAME_DUR)
    }

    pub(crate) fn on_90k(pts: i64) -> u64 {
        u64::try_from(pts).expect("test clocks stay positive")
    }

    pub(super) struct JumpRig {
        trunk: Arc<Trunk>,
        writer: crate::trunk::TrunkWriter,
        segmenter: ProgramSegmenter,
    }

    impl JumpRig {
        fn new() -> Self {
            let trunk = Trunk::new(
                TrunkConfig::for_test()
                    .with_timed_capacity(nz(256))
                    .with_sparse_capacity(nz(64))
                    .with_segment_capacity(nz(16))
                    .with_event_capacity(nz(8))
                    .with_part_capacity(nz(8)),
            );
            let writer = trunk.writer().expect("writer");
            writer.set_tracks(vec![track_spec(TrackId::new(1))]);
            let segmenter = segmenter_for(&trunk, fmp4_config());
            Self {
                trunk,
                writer,
                segmenter,
            }
        }

        /// Push `count` frames from frame index `first`, with a sync sample
        /// every [`GOP`] frames, through the production `pump` path.
        fn push_frames(&mut self, first: u32, count: u32, pts_at: impl Fn(u32) -> i64) {
            for i in first..first + count {
                let pts = pts_at(i);
                let mut sample = sample_at(i, i.is_multiple_of(GOP));
                if let Some(t) = sample.timing.as_mut() {
                    t.shift(pts - t.dts().unwrap_or(pts));
                } else {
                    sample.timing = Some(transmux::ir::SampleTiming::timed(pts, pts));
                }
                self.writer
                    .publish(TrackId::new(1), RetentionClass::Timed, sample);
                let mut events = Vec::new();
                self.segmenter.pump(
                    ProgramId::new(0),
                    &self.trunk,
                    &mut events,
                    &NO_SIBLINGS,
                    stage::Instant::ZERO,
                );
            }
        }

        /// The reported start of segments `1..=last` on the source clock.
        fn source_starts(&mut self, last: u32) -> Vec<Option<u64>> {
            self.segmenter.flush(broadcast_core::stage::Instant::ZERO);
            (1..=last)
                .map(|seq| {
                    self.trunk
                        .segment_start_time(SegmentSeq::new(seq))
                        .map(|t| t.ticks_90khz())
                })
                .collect()
        }
    }

    /// (a) A video track whose PTS steps back 2 s mid-stream re-anchors: the
    /// first segment after the step starts at the stepped-back source clock,
    /// not at the pre-step clock continued forward.
    #[test]
    pub(crate) fn a_backward_pts_step_reanchors_the_segments_source_clock() {
        let mut rig = JumpRig::new();
        rig.push_frames(0, 60, gapless_pts);
        let back = 2 * i64::from(transmux::VIDEO_CLOCK_RATE);
        rig.push_frames(60, 60, |i| gapless_pts(i) - back);

        assert_eq!(
            rig.source_starts(3),
            vec![Some(0), Some(90_000), Some(on_90k(gapless_pts(60) - back))],
            "the segment after a 2 s backward PTS step must restart from the stepped-back \
             source clock (frame 60 PTS minus 2 s), not continue the pre-step line at 180000"
        );
    }

    /// (b) A forward PTS step re-anchors to the jumped-to clock.
    #[test]
    pub(crate) fn a_forward_pts_step_reanchors_the_segments_source_clock() {
        let mut rig = JumpRig::new();
        rig.push_frames(0, 60, gapless_pts);
        let forward = 8 * i64::from(transmux::VIDEO_CLOCK_RATE);
        rig.push_frames(60, 60, |i| gapless_pts(i) + forward);

        assert_eq!(
            rig.source_starts(3),
            vec![
                Some(0),
                Some(90_000),
                Some(on_90k(gapless_pts(60) + forward))
            ],
            "the segment after an 8 s forward PTS step must restart from the jumped-to source \
             clock (frame 60 PTS plus 8 s)"
        );
    }

    /// (c) B-frame reordering is not a jump: the starts follow the first
    /// picture of each segment and stay 90 000 apart.
    #[test]
    pub(crate) fn b_frame_reordering_does_not_reanchor() {
        let mut rig = JumpRig::new();
        let reordered = |i: u32| -> i64 {
            let display_offset = match i % 3 {
                0 => 1,
                1 => -2,
                _ => -1,
            };
            gapless_pts(i) + i64::from(display_offset * 1_000)
        };
        rig.push_frames(0, 60, reordered);
        rig.push_frames(60, 60, reordered);

        assert_eq!(
            rig.source_starts(3),
            vec![Some(1_000), Some(91_000), Some(181_000)],
            "B-frame reordering must not re-anchor: the starts follow the first picture of each \
             segment (frame 0, 30, 60 at +1 ms per the reorder) and stay 90000 apart"
        );
    }

    #[test]
    fn segmenter_config_builders_store_their_arguments() {
        use transmux::audio_profile::{AudioProfile, AudioProfileOverride, AudioTrackSelector};
        let config = SegmenterConfig::new(test_limits(), test_targets())
            .with_container(Container::MpegTs)
            .with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly)
            .with_ts_idr_fallback(TsHlsIdrFallback::After(IdrWaitBound {
                targets: 5,
                floor: Duration::ZERO,
            }))
            .with_target_duration(Duration::from_secs(4))
            .with_part_target(Duration::from_millis(600))
            .with_window_segments_cap(nz(3))
            .with_route_name("route-r7")
            .with_audio_rendition_sources(vec![AudioTrackSelector::Index(1)])
            .with_audio_profiles(vec![AudioProfileOverride {
                track: AudioTrackSelector::TrackId(2),
                audio_profile: AudioProfile::HeAac,
            }])
            .with_subtitles(false)
            .with_trunk_config(TrunkConfig::for_test().with_segment_capacity(nz(3)));

        assert_eq!(config.container, Container::MpegTs);
        assert_eq!(config.ts_cut_policy, transmux::SegmentCutPolicy::IdrOnly);
        assert_eq!(
            config.ts_idr_fallback,
            TsHlsIdrFallback::After(IdrWaitBound {
                targets: 5,
                floor: Duration::ZERO,
            })
        );
        assert_eq!(config.target_duration, Duration::from_secs(4));
        assert_eq!(config.part_target, Duration::from_millis(600));
        assert_eq!(config.window_segments_cap.get(), 3);
        assert_eq!(config.route_name, "route-r7");
        assert_eq!(
            config.audio_rendition_sources,
            vec![AudioTrackSelector::Index(1)]
        );
        assert_eq!(config.audio_profiles.len(), 1);
        assert_eq!(config.audio_profiles[0].audio_profile, AudioProfile::HeAac);
        assert_eq!(
            config.audio_profiles[0].track,
            AudioTrackSelector::TrackId(2)
        );
        assert!(!config.subtitles_enabled);
        assert_eq!(config.trunk_config.segment_capacity.get(), 3);

        let defaults = SegmenterConfig::new(test_limits(), test_targets());
        assert_ne!(config.container, defaults.container);
        assert_ne!(config.ts_cut_policy, defaults.ts_cut_policy);
        assert_ne!(config.ts_idr_fallback, defaults.ts_idr_fallback);
        assert_ne!(config.target_duration, defaults.target_duration);
        assert_ne!(config.part_target, defaults.part_target);
        assert_ne!(config.window_segments_cap, defaults.window_segments_cap);
        assert_ne!(config.route_name, defaults.route_name);
        assert_ne!(
            config.trunk_config.segment_capacity,
            defaults.trunk_config.segment_capacity
        );
    }

    #[test]
    fn resolve_audio_sources_returns_both_declared_renditions() {
        let tracks = vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
            aac_track_spec(TrackId::new(3)),
        ];
        let config = SegmenterConfig::new(test_limits(), test_targets())
            .with_audio_rendition_sources(vec![
                transmux::audio_profile::AudioTrackSelector::Index(0),
                transmux::audio_profile::AudioTrackSelector::Index(1),
            ]);
        let mapped = config.resolve_audio_sources(&tracks);
        assert_eq!(mapped.len(), 2, "both audio renditions must map");
        assert_eq!(mapped[0].0, 0);
        assert_eq!(mapped[0].1.track_id, TrackId::new(2));
        assert_eq!(mapped[1].0, 1);
        assert_eq!(mapped[1].1.track_id, TrackId::new(3));
    }

    #[test]
    fn unit_siblings_build_no_followers_and_the_segmenter_runs_with_them() {
        let (trunk, writer) = video_trunk();
        let mapped = vec![(0, aac_track_spec(TrackId::new(2)))];
        assert!(
            <() as SiblingTrunks>::build_audio_followers(
                &(),
                &trunk,
                &mapped,
                Duration::from_secs(1),
                Duration::from_millis(250),
                stage::Instant::ZERO,
            )
            .is_empty()
        );
        assert!(
            <() as SiblingTrunks>::build_subtitle_followers(
                &(),
                &trunk,
                &[track_spec(TrackId::new(1))],
                stage::Instant::ZERO,
            )
            .is_empty()
        );

        let (segmenter, events) =
            ProgramSegmenter::try_new(&trunk, fmp4_config(), stage::Instant::ZERO);
        assert!(events.is_empty());
        let mut segmenter = segmenter.expect("a segmenter builds with the unit siblings");
        assert!(segmenter.followers.is_empty());
        assert!(segmenter.subtitle_followers.is_empty());
        for i in 0..45u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        let (_, segments) = segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            segments >= 1,
            "the segmenter must still cut with no siblings"
        );
    }

    /// The timeline-jump detector's origin is the caller's instant, not a
    /// clock read inside the segmenter.
    #[test]
    fn segmenter_uses_the_injected_clock_for_its_timeline_origin() {
        let (trunk, _writer) = video_trunk();
        let fixed = stage::Instant::ZERO;
        let (segmenter, _) = ProgramSegmenter::try_new(&trunk, fmp4_config(), fixed);
        let segmenter = segmenter.expect("a segmenter");
        assert_eq!(segmenter.ingest_origin, fixed);
    }

    /// Feeds one group of pictures per entry of `starts` (in frames), a break
    /// reported before each entry that says so, all read by one `pump` at
    /// `now`.
    fn marks_after(starts: &[(i64, bool)], now: stage::Instant) -> Vec<bool> {
        let trunk = Trunk::new(TrunkConfig::for_test().with_segment_capacity(nz(16)));
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut cursor = trunk.subscribe_segments();
        for (index, (start, reported)) in starts.iter().enumerate() {
            if *reported {
                writer.mark_discontinuity();
            }
            for frame in 0..GOP {
                let mut sample = sample_at(frame, frame == 0);
                if let Some(timing) = sample.timing.as_mut() {
                    timing.shift(start * i64::from(FRAME_DUR));
                }
                writer.publish(TrackId::new(1), RetentionClass::Timed, sample);
            }
            let first = index == 0;
            if first || index + 1 == starts.len() {
                segmenter.pump(
                    ProgramId::new(0),
                    &trunk,
                    &mut Vec::new(),
                    &NO_SIBLINGS,
                    if first { stage::Instant::ZERO } else { now },
                );
            }
        }
        segmenter.flush(now);
        std::iter::from_fn(|| cursor.poll())
            .filter_map(|item| match item {
                crate::trunk::SegmentCursorItem::Segment(entry) => Some(entry.discontinuous),
                _ => None,
            })
            .collect()
    }

    /// 8 s pass while the timeline moves 8 s: only a report tells that from
    /// lost media. The report and the detector agree on one mark.
    #[test]
    fn a_reported_break_is_marked_once_whatever_the_clock_says() {
        let gop = i64::from(GOP);
        let late = stage::Instant::from_millis(20_000);
        let far = 1_000 * gop;
        assert_eq!(
            marks_after(&[(0, false), (far, false), (far + gop, false)], late),
            [false, true, false],
            "a step of 1000 s in 20 s is found from the times"
        );
        let near = 9 * gop;
        assert!(
            !marks_after(&[(0, false), (near, false), (near + gop, false)], late).contains(&true),
            "8 s in 20 s looks like lost media"
        );
        for start in [near, far, -far] {
            assert_eq!(
                marks_after(&[(0, false), (start, true), (start + gop, false)], late),
                [false, true, false],
                "reported: {start}"
            );
        }
    }

    /// Audio published between the report and the picture that opens the new
    /// timeline does not use the report up; a report whose marker was evicted
    /// is told by the ones kept.
    #[test]
    fn a_report_waits_for_the_leading_track_and_survives_a_full_log() {
        for breaks in [1, 40] {
            let trunk = Trunk::new(TrunkConfig::for_test().with_segment_capacity(nz(16)));
            let writer = trunk.writer().expect("writer");
            writer.set_tracks(vec![
                track_spec(TrackId::new(1)),
                aac_track_spec(TrackId::new(2)),
            ]);
            let mut segmenter = segmenter_for(&trunk, fmp4_config());
            let mut cursor = trunk.subscribe_segments();
            let mut pump = |now| {
                let mut events = Vec::new();
                segmenter.pump(ProgramId::new(0), &trunk, &mut events, &NO_SIBLINGS, now);
            };
            for frame in 0..GOP {
                writer.publish(
                    TrackId::new(1),
                    RetentionClass::Timed,
                    sample_at(frame, frame == 0),
                );
            }
            pump(stage::Instant::ZERO);
            for audio in 0..breaks {
                writer.mark_discontinuity();
                writer.publish(TrackId::new(2), RetentionClass::Timed, audio_sample(audio));
            }
            let mut opens = sample_at(0, true);
            let far = 9 * i64::from(GOP) * i64::from(FRAME_DUR);
            opens.timing.as_mut().expect("timed").shift(far);
            writer.publish(TrackId::new(1), RetentionClass::Timed, opens);
            pump(stage::Instant::from_millis(20_000));
            segmenter.flush(stage::Instant::from_millis(20_000));
            let marks: Vec<bool> = std::iter::from_fn(|| cursor.poll())
                .filter_map(|item| match item {
                    crate::trunk::SegmentCursorItem::Segment(entry) => Some(entry.discontinuous),
                    _ => None,
                })
                .collect();
            assert_eq!(marks, [false, true], "{breaks} reports");
        }
    }

    /// The break is on the first part of the new segment and on no other, and
    /// on the segment with the same number, in the audio and the subtitle
    /// rendition as in the programme's own playlist.
    #[test]
    fn every_rendition_carries_the_break_on_its_part_and_its_segment() {
        let (trunk, writer) = counted_trunk();
        let (audio_trunk, _audio_writer) = counted_trunk();
        let (subtitle_trunk, _subtitle_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
            teletext_data_track(TrackId::new(3)),
        ]);
        let siblings = TestSiblings {
            audio: Some(audio_trunk.clone()),
            subtitle: Some(subtitle_trunk.clone()),
        };
        let config = fmp4_config().with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]);
        let (segmenter, _events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            config,
            &siblings,
            stage::Instant::ZERO,
        );
        let mut segmenter = segmenter.expect("segmenter");
        let audio_scale = i64::from(trunk.tracks()[1].timescale.get());
        for start_s in [0, 100] {
            for frame in 0..2 * GOP {
                let mut video = sample_at(frame, frame % GOP == 0);
                let by = start_s * i64::from(transmux::VIDEO_CLOCK_RATE);
                video.timing.as_mut().expect("timed").shift(by);
                writer.publish(TrackId::new(1), RetentionClass::Timed, video);
            }
            for frame in 0..100u32 {
                let mut audio = audio_sample(frame);
                let by = start_s * audio_scale;
                audio.timing.as_mut().expect("timed").shift(by);
                writer.publish(TrackId::new(2), RetentionClass::Timed, audio);
            }
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(stage::Instant::ZERO);
        for (name, trunk) in [
            ("video", &trunk),
            ("audio", &audio_trunk),
            ("subtitles", &subtitle_trunk),
        ] {
            let last = trunk.last_closed_segment().expect("segments").value();
            let marked_parts: Vec<(u32, u32)> = (1..=last)
                .flat_map(|seq| trunk.parts_in_segment(SegmentSeq::new(seq)))
                .filter(|part| part.discontinuous)
                .map(|part| (part.segment_number.value(), part.part_index.value()))
                .collect();
            assert_eq!(marked_parts, [(3, 0)], "{name}");
        }
    }

    #[test]
    fn two_breaks_read_together_are_two_marks() {
        let far = 1_000 * i64::from(GOP);
        assert_eq!(
            marks_after(&[(0, false), (far, true), (0, true)], stage::Instant::ZERO),
            [false, true, true]
        );
        assert_eq!(
            marks_after(
                &[(0, false), (far, false), (0, false)],
                stage::Instant::ZERO
            ),
            [false, true, true]
        );
    }

    /// Two video tracks jump together: one jump, one mark, also when each is
    /// read in a `pump` of its own.
    #[test]
    fn two_video_tracks_that_jump_together_are_one_mark() {
        let trunk = Trunk::new(TrunkConfig::for_test().with_segment_capacity(nz(16)));
        let writer = trunk.writer().expect("writer");
        let tracks = [TrackId::new(1), TrackId::new(2)];
        writer.set_tracks(tracks.map(track_spec).to_vec());
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut cursor = trunk.subscribe_segments();
        for start in [0, 1_000 * i64::from(GOP)] {
            for frame in 0..GOP {
                for track in tracks {
                    let mut sample = sample_at(frame, frame == 0);
                    if let Some(timing) = sample.timing.as_mut() {
                        timing.shift(start * i64::from(FRAME_DUR));
                    }
                    writer.publish(track, RetentionClass::Timed, sample);
                    segmenter.pump(
                        ProgramId::new(0),
                        &trunk,
                        &mut Vec::new(),
                        &NO_SIBLINGS,
                        stage::Instant::ZERO,
                    );
                }
            }
        }
        segmenter.flush(stage::Instant::ZERO);
        let marks: Vec<bool> = std::iter::from_fn(|| cursor.poll())
            .filter_map(|item| match item {
                crate::trunk::SegmentCursorItem::Segment(entry) => Some(entry.discontinuous),
                _ => None,
            })
            .collect();
        assert_eq!(marks, [false, true]);
    }

    #[test]
    fn a_break_before_the_first_sample_marks_nothing() {
        assert_eq!(
            marks_after(&[(0, true), (i64::from(GOP), false)], stage::Instant::ZERO),
            [false, false]
        );
    }

    /// The same PTS step is a jump only when the injected clock has not
    /// advanced to explain it.
    #[test]
    fn jump_decision_follows_the_injected_clock() {
        for (now, expect_jump) in [
            (stage::Instant::ZERO, true),
            (stage::Instant::from_millis(8_000), false),
        ] {
            let (trunk, _writer) = video_trunk();
            let (segmenter, _) =
                ProgramSegmenter::try_new(&trunk, fmp4_config(), stage::Instant::ZERO);
            let mut segmenter = segmenter.expect("a segmenter");
            let track = TrackId::new(1);
            segmenter.ingest_sample(track, sample_at(0, true));
            let mut stepped = sample_at(1, true);
            if let Some(timing) = stepped.timing.as_mut() {
                timing.shift(8 * i64::from(transmux::VIDEO_CLOCK_RATE));
            }
            segmenter.now = now;
            segmenter.ingest_sample(track, stepped);
            assert_eq!(
                segmenter.pending_anchor.is_some(),
                expect_jump,
                "the caller's now at {now:?} must decide the jump"
            );
        }
    }

    #[test]
    fn ts_hls_idr_fallback_labels_and_policy() {
        let bound = |targets, floor_secs| IdrWaitBound {
            targets,
            floor: Duration::from_secs(floor_secs),
        };
        assert!(TsHlsIdrFallback::After(bound(3, 6)).falls_back());
        assert!(!TsHlsIdrFallback::Never(bound(3, 6)).falls_back());

        assert_eq!(TsHlsIdrFallback::After(bound(3, 6)).name(), "after");
        assert_eq!(TsHlsIdrFallback::Never(bound(3, 6)).name(), "never");

        assert_eq!(
            TsHlsIdrFallback::After(bound(3, 6)).bound(Duration::from_secs(1)),
            Duration::from_secs(6),
            "the floor wins under three short targets"
        );
        assert_eq!(
            TsHlsIdrFallback::After(bound(3, 6)).bound(Duration::from_secs(3)),
            Duration::from_secs(9),
            "the targets win once past the floor"
        );
        assert_eq!(
            TsHlsIdrFallback::After(bound(2, 0)).bound(Duration::from_secs(3)),
            Duration::from_secs(6),
            "a zero floor leaves exactly n target durations"
        );
        assert_eq!(
            TsHlsIdrFallback::Never(bound(3, 6)).bound(Duration::from_secs(2)),
            Duration::from_secs(6)
        );
        assert_eq!(
            TsHlsIdrFallback::Never(bound(3, 6)).bound(Duration::from_secs(4)),
            Duration::from_secs(12)
        );

        assert_eq!(TsHlsIdrStatus::FellBack.name(), "fell_back");
        assert_eq!(TsHlsIdrStatus::Awaiting.name(), "awaiting");
    }

    #[test]
    fn ts_hls_rejection_labels_name_the_forbidden_codec() {
        assert_eq!(TsHlsRejection::Hevc.name(), "HEVC");
        assert_eq!(TsHlsRejection::Av1.name(), "AV1");
        assert_eq!(
            TsHlsRejection::Hevc.reason(),
            "HEVC needs an fMP4 route (LL-HLS or CMAF HLS): HEVC is not allowed in MPEG-TS HLS segments (Apple HLS Authoring Spec 1.5, private/specs-verified/hls/apple/hls-authoring-spec.md)"
        );
        assert_eq!(
            TsHlsRejection::Av1.reason(),
            "AV1 is not allowed in MPEG-TS HLS segments"
        );
        assert_eq!(
            TsHlsRejection::Hevc.message(),
            "ts_hls output cannot carry HEVC: HEVC needs an fMP4 route (LL-HLS or CMAF HLS): HEVC is not allowed in MPEG-TS HLS segments (Apple HLS Authoring Spec 1.5, private/specs-verified/hls/apple/hls-authoring-spec.md)"
        );
        assert_eq!(
            TsHlsRejection::Av1.message(),
            "ts_hls output cannot carry AV1: AV1 is not allowed in MPEG-TS HLS segments"
        );
    }

    fn any_segmenter(container: Container) -> AnySegmenter {
        let tracks = vec![track_spec(TrackId::new(1))];
        match container {
            Container::Fmp4 => AnySegmenter::Fmp4(Box::new(
                LlHlsSegmenter::with_part_target(
                    tracks,
                    transmux::VIDEO_CLOCK_TIMESCALE,
                    Duration::from_secs(1),
                    Duration::from_millis(250),
                    test_harness::pending_limits(),
                )
                .expect("fmp4 segmenter"),
            )),
            Container::MpegTs => AnySegmenter::Ts(Box::new(
                StreamingTsHlsSegmenter::new(
                    tracks,
                    core::time::Duration::from_secs(1),
                    8,
                    test_harness::pending_limits(),
                    test_harness::limits::ts_hls_timings(),
                )
                .expect("ts segmenter"),
            )),
            _ => panic!("test builds only the two delegated containers"),
        }
    }

    fn tfdt_of(segment: &[u8]) -> u64 {
        let moof = isobmff::box_types::find_box(segment, &isobmff::segments::MOOF)
            .expect("an fMP4 segment carries a moof box");
        let body = isobmff::box_types::box_body(moof, 0, "moof").expect("moof has a header");
        let moof = isobmff::movie_fragment::MovieFragmentBox::parse_body_budgeted(body, &mut {
            test_harness::isobmff_limits().max_zero_width_trun_samples
        })
        .expect("an fMP4 segment carries a parsable moof");
        moof.traf[0]
            .tfdt
            .as_ref()
            .expect("an fMP4 segment carries a tfdt box")
            .base_media_decode_time()
    }

    #[test]
    fn any_segmenter_delegates_init_and_part_target_per_container() {
        let fmp4 = any_segmenter(Container::Fmp4);
        let mut damage = Vec::new();
        let init = fmp4
            .init_segment(&mut damage)
            .expect("fMP4 has an init segment");
        assert!(damage.is_empty());
        assert!(!init.is_empty());
        assert_eq!(
            &init[4..8],
            isobmff::segments::FTYP.as_slice(),
            "the init segment starts with ftyp"
        );
        assert_eq!(
            fmp4.part_target(),
            Some(Duration::from_millis(250)),
            "fMP4 advertises the configured part target"
        );

        let ts = any_segmenter(Container::MpegTs);
        assert!(
            ts.init_segment(&mut Vec::new()).is_none(),
            "classic TS segments are self-initialising"
        );
        assert_eq!(ts.part_target(), None, "classic TS has no parts");
    }

    #[test]
    fn any_segmenter_delegates_push_cuts_parts_segments_and_finish() {
        for container in [Container::Fmp4, Container::MpegTs] {
            let mut seg = any_segmenter(container);
            seg.record_part_cuts();
            for i in 0..60u32 {
                seg.push(TrackId::new(1), sample_at(i, i.is_multiple_of(30)))
                    .expect("push");
            }
            let parts = seg.take_ready_parts();
            let cuts = seg.take_ready_part_cuts();
            let mut segments = seg.take_ready_segments();
            seg.finish().expect("finish");
            segments.extend(seg.take_ready_segments());

            match container {
                Container::Fmp4 => {
                    assert!(!parts.is_empty(), "fMP4 produces parts");
                    assert!(!cuts.is_empty(), "record_part_cuts is honoured");
                }
                Container::MpegTs => {
                    assert!(parts.is_empty(), "classic TS produces no parts");
                    assert!(cuts.is_empty(), "classic TS produces no cuts");
                }
                _ => panic!("test builds only the two delegated containers"),
            }
            assert!(
                segments.len() >= 2,
                "{container:?}: the sync at frame 30 closes one segment and finish \
                 flushes the trailing one, got {}",
                segments.len()
            );
            assert_eq!(
                segments[0].segment_seq.value(),
                1,
                "the first segment is numbered from 1"
            );
        }
    }

    #[test]
    fn any_segmenter_add_track_is_in_place_only_for_classic_ts() {
        let mut ts = any_segmenter(Container::MpegTs);
        assert!(
            ts.add_track(&track_spec(TrackId::new(2)), &mut Vec::new()),
            "classic TS admits a track in place"
        );
        let mut fmp4 = any_segmenter(Container::Fmp4);
        assert!(
            !fmp4.add_track(&track_spec(TrackId::new(2)), &mut Vec::new()),
            "fMP4 has no add_track and reports a rebuild is required"
        );
    }

    #[test]
    fn any_segmenter_set_start_time_offsets_the_first_segment() {
        let mut fmp4 = any_segmenter(Container::Fmp4);
        fmp4.set_start_time(Duration::from_secs(10));
        for i in 0..45u32 {
            fmp4.push(TrackId::new(1), sample_at(i, i.is_multiple_of(15)))
                .expect("push");
        }
        let segments = fmp4.take_ready_segments();
        assert_eq!(
            tfdt_of(&segments[0].bytes),
            900_000,
            "10 s at 90 kHz is the first segment's tfdt"
        );

        let mut ts = any_segmenter(Container::MpegTs);
        ts.set_start_time(Duration::from_secs(10));
        for i in 0..45u32 {
            ts.push(TrackId::new(1), sample_at(i, i.is_multiple_of(15)))
                .expect("push");
        }
        let segments = ts.take_ready_segments();
        let media = test_harness::collect::media_from_ts(&segments[0].bytes)
            .expect("demux the muxed segment");
        let first_pts = media
            .tracks
            .iter()
            .filter_map(|track| track.samples.first())
            .find_map(|sample| sample.timing.and_then(|t| t.pts()))
            .expect("the first sample carries a PTS");
        assert_eq!(
            first_pts, 909_000,
            "classic TS restarts at 10 s (900000) plus the muxer's 9000-tick PCR lead"
        );
    }

    fn hevc_config() -> CodecConfig {
        CodecConfig::Hevc {
            config: isobmff::HEVCConfigurationBox::new(isobmff::HEVCDecoderConfigurationRecord {
                reserved: isobmff::HvcCReserved::default(),
                configuration_version: 1,
                general_profile_space: 0,
                general_tier_flag: false,
                general_profile_idc: 1,
                general_profile_compatibility_flags: 0,
                general_constraint_indicator_flags: 0,
                general_level_idc: 90,
                min_spatial_segmentation_idc: 0,
                parallelism_type: 0,
                chroma_format_idc: 1,
                bit_depth_luma_minus8: 0,
                bit_depth_chroma_minus8: 0,
                avg_frame_rate: 0,
                constant_frame_rate: 0,
                num_temporal_layers: 1,
                temporal_id_nested: true,
                length_size_minus_one: 3,
                arrays: Vec::new(),
            }),
            width: 0,
            height: 0,
        }
    }

    fn vvc_config() -> CodecConfig {
        CodecConfig::Vvc {
            config: isobmff::VvcConfigurationBox::new(isobmff::VvcDecoderConfigurationRecord {
                length_size_minus_one: 3,
                ptl_present: false,
                ols_idx: 0,
                num_sublayers: 1,
                constant_frame_rate: 0,
                chroma_format_idc: 1,
                bit_depth_minus8: 0,
                ptl: None,
                max_picture_width: 0,
                max_picture_height: 0,
                avg_frame_rate: 0,
                arrays: Vec::new(),
            }),
            width: 0,
            height: 0,
        }
    }

    fn av1_config() -> CodecConfig {
        CodecConfig::Av1 {
            config: isobmff::Av1ConfigurationBox {
                version: 1,
                seq_profile: 0,
                seq_level_idx_0: 0,
                seq_tier_0: false,
                high_bitdepth: false,
                twelve_bit: false,
                monochrome: false,
                chroma_subsampling_x: true,
                chroma_subsampling_y: true,
                chroma_sample_position: 0,
                initial_presentation_delay_minus_one: None,
                reserved: Default::default(),
                config_obus: Vec::new(),
            },
            width: 0,
            height: 0,
        }
    }

    fn gate_sample(codec: broadcast_bitstream::NalCodec, idr: bool, is_sync: bool) -> Sample {
        use broadcast_bitstream::NalCodec;
        let nal: [u8; 4] = match (codec, idr) {
            (NalCodec::Avc, true) => [0x65, 0x01, 0x00, 0x00],
            (NalCodec::Avc, false) => [0x41, 0x01, 0x00, 0x00],
            (NalCodec::Hevc, true) => [19 << 1, 0x01, 0x00, 0x00],
            (NalCodec::Hevc, false) => [1 << 1, 0x01, 0x00, 0x00],
            (NalCodec::Vvc, true) => [0x00, 7 << 3, 0x01, 0x00],
            (NalCodec::Vvc, false) => [0x00, 1 << 3, 0x01, 0x00],
            _ => panic!("the test builds only the codecs the gate understands"),
        };
        let mut data = (nal.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&nal);
        Sample::new(data, Some(0), Some(0), Some(FRAME_DUR), is_sync).expect("valid timing")
    }

    fn gate_config(container: Container, policy: transmux::SegmentCutPolicy) -> SegmenterConfig {
        SegmenterConfig::new(test_limits(), test_targets())
            .with_container(container)
            .with_ts_cut_policy(policy)
    }

    #[test]
    fn gate_opens_on_requires_an_idr_for_ts_idr_only_per_codec() {
        use broadcast_bitstream::NalCodec;
        let config = gate_config(Container::MpegTs, transmux::SegmentCutPolicy::IdrOnly);
        let cases = [
            ("avc", NalCodec::Avc, track_spec(TrackId::new(1)).config),
            ("hevc", NalCodec::Hevc, hevc_config()),
            ("vvc", NalCodec::Vvc, vvc_config()),
        ];
        for (name, codec, codec_config) in cases {
            assert!(
                gate_opens_on(
                    &config,
                    Some(&codec_config),
                    &gate_sample(codec, true, false),
                    false
                ),
                "{name}: an IDR slice opens the gate even without the sync flag"
            );
            assert!(
                !gate_opens_on(
                    &config,
                    Some(&codec_config),
                    &gate_sample(codec, false, true),
                    false
                ),
                "{name}: a non-IDR sync sample must not open an idr_only gate"
            );
            assert!(
                !gate_opens_on(
                    &config,
                    Some(&codec_config),
                    &gate_sample(codec, true, false),
                    true
                ),
                "{name}: with fallback active the sync flag alone decides (false)"
            );
            assert!(
                gate_opens_on(
                    &config,
                    Some(&codec_config),
                    &gate_sample(codec, false, true),
                    true
                ),
                "{name}: with fallback active a non-IDR sync sample opens the gate"
            );
        }

        let avc = track_spec(TrackId::new(1)).config;
        let fmp4 = gate_config(Container::Fmp4, transmux::SegmentCutPolicy::IdrOnly);
        assert!(
            gate_opens_on(
                &fmp4,
                Some(&avc),
                &gate_sample(NalCodec::Avc, false, true),
                false
            ),
            "outside classic TS the sync flag decides"
        );
        assert!(
            !gate_opens_on(
                &fmp4,
                Some(&avc),
                &gate_sample(NalCodec::Avc, true, false),
                false
            ),
            "outside classic TS an IDR without the sync flag is not a gate opener"
        );

        let any_rap = gate_config(Container::MpegTs, transmux::SegmentCutPolicy::AnyRap);
        assert!(
            !gate_opens_on(
                &any_rap,
                Some(&avc),
                &gate_sample(NalCodec::Avc, true, false),
                false
            ),
            "an AnyRap TS route uses the sync flag, not IDR detection"
        );
        assert!(
            gate_opens_on(
                &any_rap,
                Some(&avc),
                &gate_sample(NalCodec::Avc, false, true),
                false
            ),
            "an AnyRap TS route opens on any sync sample"
        );
    }

    #[test]
    fn ts_hls_tracks_acceptable_rejects_the_forbidden_codecs() {
        let config = SegmenterConfig::new(test_limits(), test_targets());
        let avc = track_spec(TrackId::new(1)).config;
        let mut events = Vec::new();
        assert!(
            ts_hls_tracks_acceptable(&config, &mut events, [&avc]),
            "AVC is allowed in classic TS"
        );
        assert!(events.is_empty());

        let mut events = Vec::new();
        assert!(
            !ts_hls_tracks_acceptable(&config, &mut events, [&hevc_config()]),
            "HEVC is not allowed in classic TS"
        );
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::OutputFailed(TsHlsRejection::Hevc)]
        ));

        let mut events = Vec::new();
        assert!(
            !ts_hls_tracks_acceptable(&config, &mut events, [&av1_config()]),
            "AV1 is not allowed in classic TS"
        );
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::OutputFailed(TsHlsRejection::Av1)]
        ));

        let mut events = Vec::new();
        assert!(
            ts_hls_tracks_acceptable(&config, &mut events, [&vvc_config()]),
            "the codec gate has no VVC rejection (it only names HEVC and AV1)"
        );
        assert!(events.is_empty());
    }

    #[test]
    fn round_secs_u32_rounds_half_away_from_zero_and_floors_at_one() {
        assert_eq!(round_secs_u32(Duration::from_millis(1499)), 1);
        assert_eq!(round_secs_u32(Duration::from_millis(1500)), 2);
        assert_eq!(round_secs_u32(Duration::ZERO), 1);
        assert_eq!(round_secs_u32(Duration::from_millis(6_000)), 6);
        assert_eq!(round_secs_u32(Duration::from_millis(499)), 1);
        assert_eq!(round_secs_u32(Duration::from_millis(2_499)), 2);
    }

    #[test]
    fn ts_segmenter_window_is_the_configured_segment_cap() {
        for cap in [3usize, 7] {
            let config = SegmenterConfig::new(test_limits(), test_targets())
                .with_window_segments_cap(nz(cap));
            assert_eq!(ts_segmenter_window(&config), cap);
        }
    }

    struct TestSiblings {
        audio: Option<Arc<Trunk>>,
        subtitle: Option<Arc<Trunk>>,
    }

    impl SiblingTrunks for TestSiblings {
        fn build_audio_followers(
            &self,
            _trunk: &Trunk,
            mapped: &[(usize, transmux::pipeline::TrackSpec)],
            target_duration: Duration,
            part_target: Duration,
            now: stage::Instant,
        ) -> Vec<AudioFollower> {
            let Some(sibling) = &self.audio else {
                return Vec::new();
            };
            let Some((_, spec)) = mapped.first() else {
                return Vec::new();
            };
            AudioFollower::try_new(
                spec,
                sibling,
                target_duration,
                part_target,
                crate::segmenter::audio::AudioFollowerLimits {
                    max_queued_cuts: 16,
                    max_held_samples: 8192,
                    publish: crate::publish_queue::test_publish_limits(),
                    pending: test_harness::pending_limits(),
                },
                now,
            )
            .into_iter()
            .collect()
        }

        fn build_subtitle_followers(
            &self,
            _trunk: &Trunk,
            tracks: &[transmux::pipeline::TrackSpec],
            now: stage::Instant,
        ) -> Vec<SubtitleFollower> {
            let Some(sibling) = &self.subtitle else {
                return Vec::new();
            };
            let Some(spec) = tracks
                .iter()
                .find(|t| matches!(t.config, CodecConfig::Data { .. }))
            else {
                return Vec::new();
            };
            let page = crate::segmenter::subtitle::TeletextPage {
                source_track: spec.track_id,
                language: "en".to_string(),
                hearing_impaired: false,
                magazine: 8,
                page: 0x89,
            };
            SubtitleFollower::try_new(
                &page,
                spec.timescale,
                sibling,
                crate::publish_queue::test_publish_limits(),
                now,
            )
            .into_iter()
            .collect()
        }
    }

    fn audio_sample(i: u32) -> Sample {
        let at = i64::from(i) * 1024;
        Sample::new(vec![0xAA; 8], Some(at), Some(at), Some(1024), false)
            .expect("valid audio timing")
    }

    fn teletext_data_track(track_id: TrackId) -> TrackSpec {
        let mut spec = data_track_spec(track_id);
        spec.es_info_descriptors = vec![
            dvb_si::descriptors::teletext::TAG,
            5,
            b'e',
            b'n',
            b'g',
            (0x02 << 3) | 8,
            0x88,
        ];
        spec
    }

    pub(crate) fn counted_trunk() -> (Arc<Trunk>, crate::trunk::TrunkWriter) {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4096))
                .with_sparse_capacity(nz(16))
                .with_segment_capacity(nz(32))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(64)),
        );
        let writer = trunk.writer().expect("writer");
        (trunk, writer)
    }

    #[test]
    fn continue_after_reconnect_moves_the_published_timeline() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut cursor = trunk.subscribe_segments();

        for i in 0..60u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
            segmenter.pump(
                ProgramId::new(0),
                &trunk,
                &mut Vec::new(),
                &NO_SIBLINGS,
                stage::Instant::ZERO,
            );
        }
        segmenter.continue_after_reconnect(Duration::from_secs(5));
        for i in 60..150u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
            segmenter.pump(
                ProgramId::new(0),
                &trunk,
                &mut Vec::new(),
                &NO_SIBLINGS,
                stage::Instant::ZERO,
            );
        }
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let mut starts = Vec::new();
        while let Some(item) = cursor.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                starts.push((entry.timeline_position.as_nanos(), entry.discontinuous));
            }
        }
        let first_after = starts
            .iter()
            .position(|(_, discontinuous)| *discontinuous)
            .expect("the reconnected segment is marked discontinuous");
        assert_eq!(
            starts[first_after].0, 5_000_000_000,
            "the first segment after the reconnect starts at the resumed 5 s"
        );
        assert!(
            starts[first_after..]
                .iter()
                .all(|(start, _)| *start >= 5_000_000_000),
            "no segment after the reconnect may fall back before 5 s: {:?}",
            &starts[first_after..]
        );
    }

    #[test]
    fn try_new_gates_on_tracks_and_container_codec_rules() {
        let (valid, _writer) = video_trunk();
        let (segmenter, events) =
            ProgramSegmenter::try_new(&valid, ts_config(), stage::Instant::ZERO);
        assert!(segmenter.is_some(), "a muxable classic-TS track set builds");
        assert!(events.is_empty());

        let empty = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let (segmenter, events) =
            ProgramSegmenter::try_new(&empty, ts_config(), stage::Instant::ZERO);
        assert!(segmenter.is_none(), "no tracks means no segmenter");
        assert!(events.is_empty());

        let (hevc_trunk, hevc_writer) = counted_trunk();
        hevc_writer.set_tracks(vec![TrackSpec::new(
            TrackId::new(1),
            transmux::VIDEO_CLOCK_TIMESCALE,
            hevc_config(),
        )]);
        let (segmenter, events) =
            ProgramSegmenter::try_new(&hevc_trunk, ts_config(), stage::Instant::ZERO);
        assert!(segmenter.is_none(), "HEVC cannot be muxed into classic TS");
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::OutputFailed(TsHlsRejection::Hevc)]
        ));
    }

    #[test]
    fn init_segment_is_the_fmp4_init_and_absent_for_classic_ts() {
        let (fmp4_trunk, _writer) = video_trunk();
        let fmp4 = segmenter_for(&fmp4_trunk, fmp4_config());
        let init = fmp4.init_segment().expect("fMP4 exposes its init segment");
        assert!(!init.is_empty());
        assert_eq!(&init[4..8], isobmff::segments::FTYP.as_slice());

        let (ts_trunk, _writer) = video_trunk();
        let ts = segmenter_for(&ts_trunk, ts_config());
        assert!(
            ts.init_segment().is_none(),
            "classic TS segments self-initialise"
        );
    }

    pub(crate) fn non_idr_sample_at(i: u32, is_sync: bool) -> Sample {
        let nal = [0x41u8, 0xAAu8.wrapping_add(i as u8), (i % 256) as u8];
        let mut data = (nal.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&nal);
        Sample::new(
            data,
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(FRAME_DUR),
            is_sync,
        )
        .expect("valid timing")
    }

    #[test]
    fn pump_totals_count_the_segments_it_actually_published() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        for i in 1..120u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(30)),
            );
            writer.publish(TrackId::new(2), RetentionClass::Timed, audio_sample(i));
        }
        let totals = segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(
            totals,
            (0, 3),
            "classic TS has no parts; the syncs at 30/60/90 cut three segments"
        );
        assert_eq!(segmenter.parts_produced(), 0);
        assert_eq!(segmenter.segments_produced(), 3);
    }

    #[test]
    fn pump_batch_splits_at_the_item_budget_and_accumulates_totals() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        for i in 0..600u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        let first = segmenter.pump_batch(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.backlogged, "600 items exceed one 512-item batch");
        assert!(first.0 > 0, "the first batch produced fMP4 parts");
        assert!(first.1 > 1, "the first batch closed fMP4 segments");
        assert_eq!(
            (segmenter.parts_produced(), segmenter.segments_produced()),
            first
        );

        let second = segmenter.pump_batch(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(!segmenter.backlogged, "the remainder fits one batch");
        assert_eq!(
            (segmenter.parts_produced(), segmenter.segments_produced()),
            (first.0 + second.0, first.1 + second.1),
            "the cumulative counters add both batches"
        );
    }

    #[test]
    fn pump_totals_equal_the_counters_across_batches() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        for i in 0..600u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        let totals = segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(totals.0 > 0 && totals.1 > 1);
        assert_eq!(
            totals,
            (segmenter.parts_produced(), segmenter.segments_produced()),
            "pump sums every batch, like pump_batch's counters"
        );
    }

    #[test]
    fn a_stale_or_equal_track_marker_does_not_rebuild_the_segmenter() {
        for generation in [1u64, 2] {
            let (trunk, writer) = counted_trunk();
            writer.set_tracks(vec![track_spec(TrackId::new(1))]);
            let mut segmenter = segmenter_for(&trunk, fmp4_config());
            segmenter.track_generation = generation;
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
            let mut events = Vec::new();
            segmenter.pump(
                ProgramId::new(0),
                &trunk,
                &mut events,
                &NO_SIBLINGS,
                stage::Instant::ZERO,
            );
            assert!(
                !events.iter().any(|e| matches!(
                    e,
                    SegmenterEvent::TrackSpecs(_) | SegmenterEvent::BeginTrackSpecs { .. }
                )),
                "a generation {generation} marker is not newer than the segmenter's",
            );
            assert!(segmenter.start_gate_open, "no rebuild re-armed the gate");
        }
    }

    #[test]
    fn start_gate_does_not_drop_a_non_sync_sample_after_it_opened() {
        let (trunk, writer) = video_trunk();
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(1, false));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open);
        assert_eq!(
            segmenter.start_gate_dropped, 0,
            "once open, the gate must not gate later samples"
        );
        assert!(
            segmenter.start_gate_opened_logged,
            "the gate-open transition is recorded exactly once"
        );
    }

    #[test]
    fn start_gate_does_not_open_on_a_sync_audio_sample() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        writer.publish(TrackId::new(2), RetentionClass::Timed, sample_at(0, true));
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open);
        assert_eq!(
            segmenter.start_gate_dropped, 1,
            "the leading audio sample is gated away; only video opens the gate"
        );
    }

    #[test]
    fn idr_wait_exhaustion_reports_and_replays_through_pump() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let config = SegmenterConfig::new(test_limits(), test_targets())
            .with_container(Container::MpegTs)
            .with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly)
            .with_target_duration(Duration::from_secs(1));
        let mut segmenter = segmenter_for(&trunk, config);
        for i in 0..180u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                non_idr_sample_at(i, true),
            );
        }
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );

        assert_eq!(segmenter.non_idr_ts_cuts(), 1);
        assert!(segmenter.idr_fallback_active);
        assert!(segmenter.start_gate_open);
        assert!(matches!(
            events.first(),
            Some(SegmenterEvent::TsIdrMissing(TsHlsIdrStatus::FellBack))
        ));
        assert!(
            segmenter.segments_produced() > 0,
            "the held stream must be replayed from the first non-IDR sync sample"
        );
    }

    #[test]
    fn idr_hold_starts_only_when_an_idr_wait_that_falls_back_applies() {
        let (fmp4_trunk, fmp4_writer) = counted_trunk();
        fmp4_writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut fmp4 = segmenter_for(&fmp4_trunk, fmp4_config());
        fmp4_writer.publish(
            TrackId::new(1),
            RetentionClass::Timed,
            non_idr_sample_at(0, true),
        );
        fmp4.pump(
            ProgramId::new(0),
            &fmp4_trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            fmp4.idr_hold.is_empty(),
            "an fMP4 route has no IDR wait, so nothing is held"
        );

        let (ts_trunk, ts_writer) = counted_trunk();
        ts_writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut ts = segmenter_for(
            &ts_trunk,
            ts_config()
                .with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly)
                .with_ts_idr_fallback(TsHlsIdrFallback::Never(IdrWaitBound {
                    targets: 3,
                    floor: Duration::from_secs(6),
                })),
        );
        ts_writer.publish(
            TrackId::new(1),
            RetentionClass::Timed,
            non_idr_sample_at(0, true),
        );
        ts.pump(
            ProgramId::new(0),
            &ts_trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            ts.idr_hold.is_empty(),
            "a never-fall-back route holds nothing for a replay it will not do"
        );
    }

    #[test]
    fn idr_wait_applies_is_exactly_a_classic_ts_idr_only_wait_that_has_not_fallen_back() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(
            &trunk,
            ts_config().with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly),
        );
        assert!(segmenter.idr_wait_applies());

        segmenter.config = fmp4_config().with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly);
        assert!(
            !segmenter.idr_wait_applies(),
            "only classic TS has an IDR wait"
        );

        segmenter.config = ts_config();
        assert!(
            !segmenter.idr_wait_applies(),
            "an any_rap classic-TS route does not wait for an IDR"
        );

        segmenter.config = ts_config().with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly);
        segmenter.idr_fallback_active = true;
        assert!(
            !segmenter.idr_wait_applies(),
            "a route that already fell back no longer waits"
        );
    }

    #[test]
    fn idr_hold_starts_on_a_sync_video_sample_then_takes_everything() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());

        segmenter.hold_for_fallback(false, TrackId::new(1), non_idr_sample_at(0, false));
        assert!(segmenter.idr_hold.is_empty(), "audio cannot start the hold");
        segmenter.hold_for_fallback(true, TrackId::new(1), non_idr_sample_at(1, false));
        assert!(
            segmenter.idr_hold.is_empty(),
            "a non-sync video sample cannot start the hold"
        );
        segmenter.hold_for_fallback(true, TrackId::new(1), non_idr_sample_at(2, true));
        assert_eq!(segmenter.idr_hold.len(), 1, "a sync video sample starts it");
        segmenter.hold_for_fallback(false, TrackId::new(1), non_idr_sample_at(3, false));
        assert_eq!(
            segmenter.idr_hold.len(),
            2,
            "once started, every later sample is held"
        );
    }

    #[test]
    fn idr_hold_is_cleared_only_when_it_exceeds_the_byte_cap() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());

        let exact = Sample::new(
            vec![0u8; TEST_IDR_HOLD_MAX_BYTES],
            Some(0),
            Some(0),
            Some(FRAME_DUR),
            true,
        )
        .expect("valid timing");
        segmenter.hold_for_fallback(true, TrackId::new(1), exact);
        assert_eq!(segmenter.idr_hold.len(), 1);
        assert_eq!(segmenter.idr_hold_bytes, TEST_IDR_HOLD_MAX_BYTES);

        let plus_one = Sample::new(
            vec![0u8; 1],
            Some(FRAME_DUR.into()),
            Some(FRAME_DUR.into()),
            Some(FRAME_DUR),
            false,
        )
        .expect("valid timing");
        segmenter.hold_for_fallback(false, TrackId::new(1), plus_one);
        assert!(
            segmenter.idr_hold.is_empty(),
            "one byte past the cap clears the hold"
        );
        assert_eq!(segmenter.idr_hold_bytes, 0);
    }

    #[test]
    fn idr_wait_exhaustion_replays_held_samples_and_opens_the_gate() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(
            &trunk,
            ts_config().with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly),
        );
        segmenter.hold_for_fallback(true, TrackId::new(1), non_idr_sample_at(0, true));
        for index in 1..=TEST_START_GATE_MAX_VIDEO_DROPPED + 4 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                non_idr_sample_at(u32::try_from(index).unwrap(), false),
            );
        }
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );

        assert!(segmenter.idr_hold.is_empty());
        assert_eq!(segmenter.idr_hold_bytes, 0);
        assert!(segmenter.start_gate_open);
        assert!(events.iter().any(|event| matches!(
            event,
            SegmenterEvent::TsIdrMissing(TsHlsIdrStatus::FellBack)
        )));
    }

    #[test]
    fn idr_wait_exhaustion_reports_fell_back_or_awaiting_and_counts_every_call() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(
            &trunk,
            ts_config().with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly),
        );
        let mut events = Vec::new();
        segmenter.idr_wait_ran_out(ProgramId::new(0), &mut events);
        assert_eq!(segmenter.non_idr_ts_cuts(), 1);
        assert!(segmenter.idr_fallback_active);
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::TsIdrMissing(TsHlsIdrStatus::FellBack)]
        ));
        let AnySegmenter::Ts(ts) = &segmenter.seg else {
            panic!("classic TS segmenter");
        };
        assert!(ts.idr_fallback_active(), "the TS segmenter fell back too");
        segmenter.idr_wait_ran_out(ProgramId::new(0), &mut events);
        assert_eq!(segmenter.non_idr_ts_cuts(), 2);

        let (never_trunk, never_writer) = counted_trunk();
        never_writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut never = segmenter_for(
            &never_trunk,
            ts_config()
                .with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly)
                .with_ts_idr_fallback(TsHlsIdrFallback::Never(IdrWaitBound {
                    targets: 3,
                    floor: Duration::from_secs(6),
                })),
        );
        let mut events = Vec::new();
        never.idr_wait_ran_out(ProgramId::new(0), &mut events);
        assert_eq!(never.non_idr_ts_cuts(), 1);
        assert!(!never.idr_fallback_active, "never falls back");
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::TsIdrMissing(TsHlsIdrStatus::Awaiting)]
        ));
        never.idr_wait_ran_out(ProgramId::new(0), &mut events);
        assert_eq!(never.non_idr_ts_cuts(), 2);
    }

    fn cc_data_caption_au() -> Vec<u8> {
        fn odd(byte: u8) -> u8 {
            if byte.count_ones() % 2 == 1 {
                byte
            } else {
                byte | 0x80
            }
        }
        let triplets = [
            [0xFC, odd(0x14), odd(0x29)],
            [0xFC, odd(b'H'), odd(b'I')],
            [0xFC, odd(0x14), odd(0x2F)],
        ];
        let mut cc = vec![0xC0 | 3, 0xFF];
        for triplet in triplets {
            cc.extend_from_slice(&triplet);
        }
        cc.push(0xFF);
        let mut payload = vec![0xB5, 0x00, 0x31, b'G', b'A', b'9', b'4', 0x03];
        payload.extend_from_slice(&cc);
        let mut nal = vec![0x00, 0x00, 0x01, 0x06, 0x04, payload.len() as u8];
        nal.extend_from_slice(&payload);
        broadcast_bitstream::annexb_to_length_prefixed(&nal)
    }

    #[test]
    fn caption_scan_declares_none_exactly_at_the_ten_second_window() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let video = sample_at(0, true).data;

        segmenter.observe_captions(TrackId::new(1), &video, Some(0));
        let mut events = Vec::new();
        segmenter.observe_captions(TrackId::new(1), &video, Some(891_000));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(!segmenter.captions_scan_complete);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, SegmenterEvent::ClosedCaptions { .. })),
            "9.9 s is still inside the scan window"
        );

        segmenter.observe_captions(TrackId::new(1), &video, Some(900_000));
        assert!(segmenter.captions_scan_complete);
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                SegmenterEvent::ClosedCaptions { detected, .. } if detected.is_empty()
            )),
            "10 s with no caption declares NONE: {events:?}"
        );

        segmenter.observe_captions(TrackId::new(1), &cc_data_caption_au(), Some(990_000));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                SegmenterEvent::ClosedCaptions { detected, .. } if !detected.is_empty()
            )),
            "a later detection replaces NONE: {events:?}"
        );
    }

    #[test]
    fn closed_captions_are_reported_once_across_two_pumps() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        segmenter.observe_captions(TrackId::new(1), &cc_data_caption_au(), Some(0));
        segmenter.observe_captions(TrackId::new(1), &cc_data_caption_au(), Some(90_000));
        let mut events = Vec::new();

        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );

        let reports = events
            .iter()
            .filter_map(|event| match event {
                SegmenterEvent::ClosedCaptions {
                    detected,
                    languages,
                } => Some((detected, languages)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(reports.len(), 1, "one one-shot report: {events:?}");
        assert!(!reports[0].0.is_empty(), "a caption service was detected");
        assert!(
            reports[0].1.is_empty(),
            "no declared caption languages on this track: {:?}",
            reports[0].1
        );
    }

    #[test]
    fn part_target_is_published_once_and_again_only_when_it_changes() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut events = Vec::new();
        segmenter.publish_part_target(&mut events);
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::PartTarget(target)] if *target == Duration::from_millis(250)
        ));
        segmenter.publish_part_target(&mut events);
        assert_eq!(events.len(), 1, "an unchanged target is not republished");

        segmenter.part_target_published = Some(Duration::from_millis(1));
        segmenter.publish_part_target(&mut events);
        assert_eq!(events.len(), 2, "a changed target is republished");

        let (ts_trunk, ts_writer) = counted_trunk();
        ts_writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut ts = segmenter_for(&ts_trunk, ts_config());
        let mut ts_events = Vec::new();
        ts.publish_part_target(&mut ts_events);
        assert!(ts_events.is_empty(), "classic TS has no part target");
    }

    fn ts_of(v: u32) -> Timescale {
        Timescale::try_new(v).expect("non-zero timescale")
    }

    #[test]
    fn timescale_moves_names_only_tracks_whose_declared_timescale_differs() {
        let published = vec![track_spec(TrackId::new(1))];
        let mut moved = track_spec(TrackId::new(1));
        moved.timescale = ts_of(48_000);
        let moves = timescale_moves(&published, &[moved]);
        assert_eq!(moves.len(), 1);
        assert_eq!(
            moves.get(&TrackId::new(1)),
            Some(&(ts_of(90_000), ts_of(48_000)))
        );

        assert!(
            timescale_moves(&published, &published).is_empty(),
            "an unchanged timescale needs no move"
        );
        assert!(
            timescale_moves(&published, &[track_spec(TrackId::new(2))]).is_empty(),
            "a track that was not published needs no move"
        );
    }

    #[test]
    fn ts_track_addition_is_admitted_in_place_and_does_not_rearm_the_gate() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open);

        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            segmenter.start_gate_open,
            "classic TS adds the track in place, without rebuilding the segmenter"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SegmenterEvent::TrackSpecs(specs) if specs.iter().any(|t| t.track_id == TrackId::new(2)))),
            "the in-place admission announces the new set: {events:?}"
        );
    }

    #[test]
    fn ts_unchanged_reannounce_rebuilds_and_rearms_the_gate() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open);

        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            !segmenter.start_gate_open,
            "an unchanged re-announce admits nothing, so it takes the rebuild path"
        );
    }

    #[test]
    fn fmp4_track_addition_rebuilds_and_advances_the_generation() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            track_spec(TrackId::new(2)),
        ]);
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SegmenterEvent::BeginTrackSpecs { .. })),
            "fMP4 has no in-place add_track, so it rebuilds: {events:?}"
        );
        assert!(matches!(segmenter.seg, AnySegmenter::Fmp4(_)));
        assert_eq!(segmenter.track_generation, trunk.track_generation());
    }

    #[test]
    fn enter_gap_publishes_one_empty_segment_and_stops_keeping_its_own_state() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut cursor = trunk.subscribe_segments();
        let mut events = Vec::new();
        segmenter.enter_gap(ProgramId::new(0), &trunk, &mut events, &NO_SIBLINGS);
        assert!(matches!(events[0], SegmenterEvent::TracksActive(false)));
        assert!(segmenter.gap.is_some());
        assert!(
            segmenter.leader_durations.is_empty(),
            "no follower needs a placeholder duration"
        );

        let mut gap_segments = 0;
        while let Some(item) = cursor.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                assert!(entry.bytes.is_empty());
                gap_segments += 1;
            }
        }
        assert_eq!(gap_segments, 1, "exactly one gap segment is published");

        segmenter.enter_gap(ProgramId::new(0), &trunk, &mut events, &NO_SIBLINGS);
        assert!(
            cursor.poll().is_none(),
            "a second gap must not publish another placeholder"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, SegmenterEvent::TracksActive(false)))
                .count(),
            2
        );
    }

    #[test]
    fn enter_gap_remembers_the_duration_when_a_follower_needs_it() {
        let (trunk, writer) = counted_trunk();
        let (audio_trunk, _audio_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: Some(audio_trunk),
            subtitle: None,
        };
        let config = fmp4_config().with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]);
        let (segmenter, _events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            config,
            &siblings,
            stage::Instant::ZERO,
        );
        let mut segmenter = segmenter.expect("segmenter");
        let mut events = Vec::new();
        segmenter.enter_gap(ProgramId::new(0), &trunk, &mut events, &siblings);
        let seq = trunk
            .last_closed_segment()
            .expect("a gap segment was published");
        assert_eq!(
            segmenter.leader_durations.get(&seq.value()),
            Some(&Duration::from_secs(1)),
            "a follower sizes its own gap from the leader's duration"
        );
    }

    #[test]
    fn repeated_gaps_keep_the_leader_duration_history_bounded() {
        let (trunk, writer) = counted_trunk();
        let (audio_trunk, _audio_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: Some(audio_trunk),
            subtitle: None,
        };
        let config = fmp4_config().with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]);
        let (segmenter, _events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            config,
            &siblings,
            stage::Instant::ZERO,
        );
        let mut segmenter = segmenter.expect("segmenter");
        let mut events = Vec::new();
        for _ in 0..TEST_LEADER_DURATION_HISTORY * 2 {
            segmenter.gap = None;
            segmenter.enter_gap(ProgramId::new(0), &trunk, &mut events, &siblings);
        }
        assert_eq!(
            segmenter.leader_durations.len(),
            TEST_LEADER_DURATION_HISTORY,
            "gap placeholders prune the history like segments do"
        );
    }

    #[test]
    fn last_queued_segment_sees_queued_segments_and_the_closed_log() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        assert_eq!(segmenter.last_queued_segment(&trunk), None);

        segmenter
            .pending
            .push_back(PendingPublish::Segment(fake_ready_entry(7)));
        assert_eq!(
            segmenter.last_queued_segment(&trunk),
            Some(7),
            "a queued segment counts even before it is published"
        );
        segmenter.pending.clear();

        segmenter
            .segment_writer
            .publish_segment(fake_ready_entry(4))
            .expect("publish");
        assert_eq!(segmenter.last_queued_segment(&trunk), Some(4));
    }

    #[test]
    fn fmp4_rebuild_records_part_cuts_for_an_audio_only_follower_set() {
        let (trunk, writer) = counted_trunk();
        let (audio_trunk, _audio_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: Some(audio_trunk.clone()),
            subtitle: None,
        };
        let config = fmp4_config().with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]);
        let (segmenter, _events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            config,
            &siblings,
            stage::Instant::ZERO,
        );
        let mut segmenter = segmenter.expect("segmenter");
        let mut audio_segments = audio_trunk.subscribe_segments();

        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
            track_spec(TrackId::new(3)),
        ]);
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        assert_eq!(
            segmenter.followers.len(),
            1,
            "the rebuild rebuilt the follower"
        );

        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        for i in 0..120u32 {
            writer.publish(TrackId::new(2), RetentionClass::Timed, audio_sample(i));
        }
        for i in 1..120u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let mut carried_audio = 0;
        while let Some(item) = audio_segments.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item
                && !entry.bytes.is_empty()
            {
                carried_audio += 1;
            }
        }
        assert!(
            carried_audio >= 2,
            "a rebuilt fMP4 segmenter must record part cuts for its rebuilt audio follower"
        );
    }

    #[test]
    fn fmp4_rebuild_records_part_cuts_for_a_subtitle_only_follower_set() {
        let (trunk, writer) = counted_trunk();
        let (subtitle_trunk, _subtitle_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            teletext_data_track(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: None,
            subtitle: Some(subtitle_trunk.clone()),
        };
        let (segmenter, _events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            fmp4_config(),
            &siblings,
            stage::Instant::ZERO,
        );
        let mut segmenter = segmenter.expect("segmenter");

        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            teletext_data_track(TrackId::new(2)),
            track_spec(TrackId::new(3)),
        ]);
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.subtitle_followers.len(), 1);

        for i in 0..120u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        assert!(
            subtitle_trunk.part_len() + subtitle_trunk.segment_len() > 0,
            "a rebuilt fMP4 segmenter must record part cuts for its rebuilt subtitle follower"
        );
    }

    fn audio_follower_segmenter() -> (
        Arc<Trunk>,
        crate::trunk::TrunkWriter,
        Arc<Trunk>,
        TestSiblings,
        ProgramSegmenter,
    ) {
        let (trunk, writer) = counted_trunk();
        let (audio_trunk, _audio_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: Some(audio_trunk.clone()),
            subtitle: None,
        };
        let config = fmp4_config().with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]);
        let (segmenter, events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            config,
            &siblings,
            stage::Instant::ZERO,
        );
        assert!(events.is_empty());
        (
            trunk,
            writer,
            audio_trunk,
            siblings,
            segmenter.expect("segmenter"),
        )
    }

    #[test]
    fn a_follower_publishes_the_leaders_three_segments() {
        let (trunk, writer, audio_trunk, siblings, mut segmenter) = audio_follower_segmenter();
        let mut leader_segments = trunk.subscribe_segments();
        let mut audio_segments = audio_trunk.subscribe_segments();

        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        for i in 0..150u32 {
            writer.publish(TrackId::new(2), RetentionClass::Timed, audio_sample(i));
        }
        for i in 1..90u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let mut leader: Vec<(u32, Duration)> = Vec::new();
        while let Some(item) = leader_segments.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                leader.push((entry.sequence_number.value(), entry.duration));
            }
        }
        assert_eq!(leader.len(), 3, "the leader closed three segments");
        let mut follower: Vec<(u32, Duration)> = Vec::new();
        while let Some(item) = audio_segments.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                follower.push((entry.sequence_number.value(), entry.duration));
            }
        }
        assert_eq!(
            follower.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            leader.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            "the follower's segments carry the leader's sequence numbers"
        );
        assert!(
            follower.iter().all(|(_, duration)| !duration.is_zero()),
            "every follower segment has a duration"
        );
    }

    #[test]
    fn leader_parts_pairs_each_cut_with_its_own_renditions_part() {
        let (_trunk, _writer, _audio_trunk, siblings, mut segmenter) = audio_follower_segmenter();
        let _ = &siblings;
        let (subtitle_trunk, _subtitle_writer) = counted_trunk();
        segmenter.subtitle_followers = vec![
            crate::segmenter::subtitle::SubtitleFollower::try_new(
                &crate::segmenter::subtitle::TeletextPage {
                    source_track: TrackId::new(2),
                    language: "en".to_string(),
                    hearing_impaired: false,
                    magazine: 8,
                    page: 0x89,
                },
                Timescale::try_new(90_000).expect("non-zero timescale"),
                &subtitle_trunk,
                crate::publish_queue::test_publish_limits(),
                stage::Instant::ZERO,
            )
            .expect("subtitle follower"),
        ];
        let cut = |msn: u64, part: u32| LeaderPart {
            cut: PartCutReady {
                msn: broadcast_hls::MediaSequence::new(msn),
                part_index: PartIndex::new(part),
                start_dts: 0,
                timescale: Timescale::try_new(90_000).expect("non-zero timescale"),
            },
            duration: Duration::ZERO,
        };
        let cuts: Vec<LeaderPart> = vec![cut(1, 0), cut(1, 1), cut(2, 0)];
        let parts = vec![
            PartInfo::new(vec![2], Duration::from_millis(300), 2, PartIndex::new(0)),
            PartInfo::new(vec![1], Duration::from_millis(200), 1, PartIndex::new(1)),
            PartInfo::new(vec![0], Duration::from_millis(100), 1, PartIndex::new(0)),
        ];
        let leader_parts =
            segmenter.leader_parts(&cuts.iter().map(|p| p.cut).collect::<Vec<_>>(), &parts);
        assert_eq!(
            leader_parts.iter().map(|p| p.duration).collect::<Vec<_>>(),
            vec![
                Duration::from_millis(100),
                Duration::from_millis(200),
                Duration::from_millis(300)
            ],
            "each cut uses its own (msn, part index) part, never another rendition's"
        );
    }

    #[test]
    fn note_leader_segments_remembers_recent_durations_and_bounds_history() {
        let (_trunk, _writer, _audio, _siblings, mut segmenter) = audio_follower_segmenter();
        let segments: Vec<ReadySegment> = (1..=513u32)
            .map(|seq| ReadySegment {
                bytes: vec![0u8; 4].into(),
                segment_seq: SegmentSeq::new(seq),
                duration: Duration::from_millis(u64::from(seq)),
                discontinuous: false,
            })
            .collect();
        segmenter.note_leader_segments(&segments);
        assert_eq!(
            segmenter.leader_durations.len(),
            TEST_LEADER_DURATION_HISTORY
        );
        assert_eq!(
            segmenter.leader_durations.keys().next().copied(),
            Some(2),
            "the oldest durations are dropped first"
        );
        assert_eq!(
            segmenter.leader_durations.get(&513),
            Some(&Duration::from_millis(513))
        );
    }

    #[test]
    fn queue_segment_marks_a_discontinuity_from_either_source() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut cursor = trunk.subscribe_segments();
        let ready = |seq: u32, discontinuous: bool| ReadySegment {
            bytes: vec![seq as u8; 4].into(),
            segment_seq: SegmentSeq::new(seq),
            duration: Duration::from_secs(1),
            discontinuous,
        };

        segmenter.mark_next_discontinuous = false;
        segmenter.queue_segment(ready(1, true));
        segmenter.queue_segment(ready(2, false));
        segmenter.mark_next_discontinuous = true;
        segmenter.queue_segment(ready(3, false));

        let mut marks = Vec::new();
        while let Some(item) = cursor.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                marks.push((entry.sequence_number.value(), entry.discontinuous));
            }
        }
        assert_eq!(marks, vec![(1, true), (2, false), (3, true)]);

        segmenter.mark_next_discontinuous = true;
        segmenter.queue_segment(ready(4, true));
        segmenter.queue_segment(ready(5, false));
        let marks: Vec<bool> = std::iter::from_fn(|| cursor.poll())
            .filter_map(|item| match item {
                crate::trunk::SegmentCursorItem::Segment(entry) => Some(entry.discontinuous),
                _ => None,
            })
            .collect();
        assert_eq!(
            marks,
            [true, false],
            "two reasons for one segment are one mark"
        );
    }

    #[test]
    fn try_new_with_siblings_records_part_cuts_for_an_audio_only_follower_set() {
        let (trunk, writer) = counted_trunk();
        let (audio_trunk, _audio_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: Some(audio_trunk.clone()),
            subtitle: None,
        };
        let config = fmp4_config().with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]);
        let (segmenter, events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            config,
            &siblings,
            stage::Instant::ZERO,
        );
        assert!(events.is_empty());
        let mut segmenter = segmenter.expect("segmenter");
        assert_eq!(segmenter.followers.len(), 1);
        let mut audio_segments = audio_trunk.subscribe_segments();

        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        for i in 0..120u32 {
            writer.publish(TrackId::new(2), RetentionClass::Timed, audio_sample(i));
        }
        for i in 1..120u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let mut carried_audio = 0;
        while let Some(item) = audio_segments.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item
                && !entry.bytes.is_empty()
            {
                carried_audio += 1;
            }
        }
        assert!(
            carried_audio >= 2,
            "the audio follower must cut with the leader (only {carried_audio} segments \
             carry audio; the rest are gap placeholders)"
        );
    }

    fn teletext_fixture_track() -> Option<(TrackSpec, Vec<Sample>)> {
        let path = test_fixtures::tsduck("input/test-012.ts", "media-plane")?;
        let bytes = std::fs::read(path).ok()?;
        let media = test_harness::collect::media_from_ts(&bytes).ok()?;
        let track = media
            .tracks
            .into_iter()
            .find(|t| matches!(t.spec.config, CodecConfig::Data { .. }))?;
        let first = track
            .samples
            .iter()
            .filter_map(|s| s.timing.and_then(|t| t.pts()))
            .min()?;
        let mut spec = track.spec.clone();
        spec.track_id = TrackId::new(2);
        let samples = track
            .samples
            .iter()
            .filter_map(|s| {
                let pts = s.timing.and_then(|t| t.pts())? - first;
                Sample::new(s.data.to_vec(), Some(pts), Some(pts), None, false).ok()
            })
            .collect();
        Some((spec, samples))
    }

    #[test]
    fn subtitle_follower_decodes_its_own_tracks_pes_data() {
        let Some((teletext, data_samples)) = teletext_fixture_track() else {
            return;
        };
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1)), teletext]);
        let (subtitle_trunk, _subtitle_writer) = counted_trunk();
        let siblings = TestSiblings {
            audio: None,
            subtitle: Some(subtitle_trunk.clone()),
        };
        let (segmenter, events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            fmp4_config(),
            &siblings,
            stage::Instant::ZERO,
        );
        assert!(events.is_empty());
        let mut segmenter = segmenter.expect("segmenter");
        let mut cursor = subtitle_trunk.subscribe_segments();

        for sample in data_samples {
            writer.publish(TrackId::new(2), RetentionClass::Timed, sample);
        }
        for i in 0..240u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let mut published = String::new();
        while let Some(item) = cursor.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                published.push_str(&String::from_utf8_lossy(&entry.bytes));
                published.push('\n');
            }
        }
        assert!(
            published.contains("Un train met dix secondes"),
            "the subtitle rendition must carry the teletext page's first cue; got {published:?}"
        );
    }

    #[test]
    fn try_new_with_siblings_records_part_cuts_for_a_subtitle_only_follower_set() {
        let (trunk, writer) = counted_trunk();
        let (subtitle_trunk, _subtitle_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            teletext_data_track(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: None,
            subtitle: Some(subtitle_trunk.clone()),
        };
        let (segmenter, events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            fmp4_config(),
            &siblings,
            stage::Instant::ZERO,
        );
        assert!(events.is_empty());
        let mut segmenter = segmenter.expect("segmenter");
        assert_eq!(segmenter.subtitle_followers.len(), 1);

        for i in 0..120u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        assert!(
            subtitle_trunk.part_len() + subtitle_trunk.segment_len() > 0,
            "the subtitle follower must receive the leader's part cuts"
        );
    }
    #[test]
    fn a_ts_add_track_refusal_is_reported_as_track_dropped() {
        let mut ts = any_segmenter(Container::MpegTs);
        let mut events = Vec::new();
        assert!(!ts.add_track(&track_spec(TrackId::new(1)), &mut events));
        assert!(
            events.iter().any(|event| matches!(
                event,
                SegmenterEvent::Damage(damage)
                    if damage.kind() == broadcast_core::damage::DamageKind::TrackDropped
            )),
            "the refused track must be reported: {events:?}"
        );
    }

    #[test]
    fn a_ts_update_track_failure_is_reported_as_track_dropped() {
        let mut events = Vec::new();
        report_track_change_failure(&mut events, "changed track config in TS-HLS segmenter");
        assert!(
            events.iter().any(|event| matches!(
                event,
                SegmenterEvent::Damage(damage)
                    if damage.kind() == broadcast_core::damage::DamageKind::TrackDropped
            )),
            "the failed track update must be reported: {events:?}"
        );
    }

    #[test]
    fn an_fmp4_init_build_failure_is_reported_as_damaged_media() {
        let mut broken_data = data_track_spec(TrackId::new(3));
        broken_data.config = CodecConfig::Data {
            identity: transmux::pipeline::DataIdentity::Mp4 {
                handler: *b"meta",
                sample_entry: bytes::Bytes::from_static(b"short"),
            },
        };
        let seg = LlHlsSegmenter::with_part_target(
            vec![track_spec(TrackId::new(1)), broken_data],
            transmux::VIDEO_CLOCK_TIMESCALE,
            Duration::from_secs(1),
            Duration::from_millis(250),
            test_harness::pending_limits(),
        )
        .expect("a data track can be admitted to the segmenter");
        let fmp4 = AnySegmenter::Fmp4(Box::new(seg));
        let mut damage = Vec::new();
        assert!(fmp4.init_segment(&mut damage).is_none());
        assert!(
            damage
                .iter()
                .any(|report| report.kind() == broadcast_core::damage::DamageKind::MediaUnitDamaged),
            "the init build failure must be reported: {damage:?}"
        );
    }
}

#[cfg(test)]
mod segmenter_gate_tests {
    use super::segmenter_tests::*;
    use crate::segmenter::program::*;
    use crate::trunk::{RetentionClass, TrunkConfig};
    use transmux::pipeline::CodecConfig;

    #[test]
    fn start_gate_drops_leading_non_sync_video() {
        let (trunk, writer) = video_trunk();
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        for i in 0..4u32 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(i, i == 3));
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.start_gate_dropped, 3);
        assert_eq!(segmenter.start_gate_video_dropped, 3);
        assert!(segmenter.start_gate_open);
    }

    /// The gate runs BEFORE the media-anchor block (issue #1425): the first
    /// segment's reported start is the first KEPT (sync) sample's PTS on the
    /// source 90 kHz clock, not a dropped leading sample's. Biting: with the
    /// gate placed after the anchor block timeline 0 pins to sample 0 and the
    /// start comes out `3 * FRAME_DUR` early.
    #[test]
    fn start_gate_anchor_pins_to_the_first_kept_sync_sample() {
        let (trunk, writer) = video_trunk();
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        // Source clock starts 10 s in; samples 0..3 are mid-GOP, 3 is the
        // first sync, then a sync every 45 frames (1 s) so segment 1 closes
        // when sample 48 arrives.
        let offset = 10 * i64::from(transmux::VIDEO_CLOCK_RATE);
        let at = |i: u32, is_sync: bool| {
            let mut s = sample_at(i, is_sync);
            let pts = offset + i64::from(i) * i64::from(FRAME_DUR);
            if let Some(t) = s.timing.as_mut() {
                t.shift(pts - t.dts().unwrap_or(pts));
            } else {
                s.timing = Some(transmux::ir::SampleTiming::timed(pts, pts));
            }
            s
        };
        for i in 0..100u32 {
            let is_sync = i == 3 || (i > 3 && (i - 3).is_multiple_of(45));
            writer.publish(TrackId::new(1), RetentionClass::Timed, at(i, is_sync));
            // Pump as we go: the sample ring is bounded (64), so an unpumped
            // burst of 100 would evict the leading samples before the gate
            // ever saw them.
            if i % 16 == 15 {
                segmenter.pump(
                    ProgramId::new(0),
                    &trunk,
                    &mut Vec::new(),
                    &NO_SIBLINGS,
                    stage::Instant::ZERO,
                );
            }
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.start_gate_dropped, 3);
        assert!(
            trunk.last_closed_segment().is_some(),
            "segment 1 must have closed"
        );
        let first_kept_pts_90k = u64::try_from(offset + 3 * i64::from(FRAME_DUR)).unwrap();
        assert_eq!(
            trunk.segment_start_time(SegmentSeq::new(1)),
            Some(timed_metadata::MediaTime::from_90khz_ticks(
                first_kept_pts_90k
            )),
            "first segment starts at the first kept sync sample's PTS"
        );
    }

    #[test]
    fn start_gate_safety_valve_opens_without_any_sync_sample() {
        let (trunk, writer) = video_trunk();
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let total = u32::try_from(TEST_START_GATE_MAX_VIDEO_DROPPED).unwrap() + 3;
        for i in 0..total {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(i, false));
            if i % 16 == 15 {
                segmenter.pump(
                    ProgramId::new(0),
                    &trunk,
                    &mut Vec::new(),
                    &NO_SIBLINGS,
                    stage::Instant::ZERO,
                );
            }
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open, "valve must open the gate");
        assert_eq!(
            segmenter.start_gate_video_dropped, TEST_START_GATE_MAX_VIDEO_DROPPED,
            "exactly the valve's worth of video samples were dropped first"
        );
    }

    #[test]
    fn start_gate_no_drop_when_starts_on_sync() {
        let (trunk, writer) = video_trunk();
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        for i in 0..4u32 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(i, true));
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.start_gate_dropped, 0);
        assert!(segmenter.start_gate_open);
    }

    #[test]
    fn start_gate_audio_only_drops_nothing() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![TrackSpec::new(
            TrackId::new(2),
            Timescale::try_new(48000).expect("non-zero timescale"),
            CodecConfig::Vorbis {
                codec_private: Vec::new(),
                channels: 2,
                sample_rate: 48000,
            },
        )]);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        for i in 0..4u32 {
            writer.publish(TrackId::new(2), RetentionClass::Timed, sample_at(i, false));
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.start_gate_dropped, 0);
    }

    #[test]
    fn start_gate_video_plus_audio_drops_audio_before_first_video_sync() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            data_track_spec(TrackId::new(2)),
        ]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        for i in 0..3u32 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(i, false));
            let s = sample_at(i, false);
            writer.publish(TrackId::new(2), RetentionClass::Timed, s);
        }
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(3, true));
        // audio after the sync is kept
        writer.publish(TrackId::new(2), RetentionClass::Timed, sample_at(4, false));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.start_gate_dropped, 6);
        assert_eq!(segmenter.start_gate_video_dropped, 3);
        assert!(segmenter.start_gate_open);
    }

    const GEN1_MARK: u8 = 0xDD;
    const GEN2_MARK: u8 = 0xEE;

    fn marked_sample(i: u32, is_sync: bool, mark: u8) -> Sample {
        let nal = [0x65u8, mark, (i % 256) as u8];
        let mut data = (nal.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&nal);
        Sample::new(
            data,
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(FRAME_DUR),
            is_sync,
        )
        .expect("valid timing")
    }

    fn marks_in(bytes: &[u8]) -> (bool, bool) {
        let has = |mark: u8| bytes.windows(2).any(|w| w == [0x65, mark]);
        (has(GEN1_MARK), has(GEN2_MARK))
    }

    /// **A9-4.** Samples published before `set_tracks` are muxed under the
    /// old track set even when the segmenter first runs after both the
    /// samples and the change are already in the ring.
    #[test]
    fn samples_published_before_a_track_change_are_not_muxed_under_the_new_set() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(256))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(64)),
        );
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut segments = trunk.subscribe_segments();

        for i in 0..45u32 {
            let sample = marked_sample(i, i == 0, GEN1_MARK);
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample);
        }
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            data_track_spec(TrackId::new(2)),
        ]);
        for i in 45..120u32 {
            let sample = marked_sample(i, i % 30 == 0, GEN2_MARK);
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample);
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );

        let mut checked = 0;
        let mut saw = (false, false);
        while let Some(item) = segments.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                let marks = marks_in(&entry.bytes);
                assert!(
                    !(marks.0 && marks.1),
                    "segment {} mixes samples of both track sets",
                    entry.sequence_number
                );
                saw = (saw.0 || marks.0, saw.1 || marks.1);
                checked += 1;
            }
        }
        assert!(
            checked >= 2,
            "expected segments from both sets, saw {checked}"
        );
        assert_eq!(saw, (true, true), "both generations must reach a segment");
    }

    /// A video-only spec change must not re-arm the start gate for audio: the
    /// gate holds back video only.
    #[test]
    fn audio_keeps_flowing_across_a_video_only_track_change() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(256))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(64)),
        );
        let writer = trunk.writer().expect("writer");
        let video = track_spec(TrackId::new(1));
        let audio = aac_track_spec(TrackId::new(2));
        writer.set_tracks(vec![video.clone(), audio.clone()]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        writer.publish(
            TrackId::new(1),
            RetentionClass::Timed,
            marked_sample(0, true, GEN1_MARK),
        );
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open);

        let mut changed = video.clone();
        if let CodecConfig::Avc { width, .. } = &mut changed.config {
            *width = 1280;
        }
        writer.set_tracks(vec![changed, audio]);
        for i in 0..3u32 {
            writer.publish(TrackId::new(2), RetentionClass::Timed, sample_at(i, true));
        }
        writer.publish(
            TrackId::new(1),
            RetentionClass::Timed,
            marked_sample(1, true, GEN2_MARK),
        );
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(
            segmenter.start_gate_dropped, 0,
            "audio must not be dropped by the video start gate after a video-only change"
        );
        assert!(segmenter.start_gate_open);
    }
}

#[cfg(test)]
mod segmenter_limits_presets {
    use crate::segmenter::program::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = SegmenterLimits::for_profile(Profile::Embedded);
            assert_eq!(
                limits.idr_hold_max_bytes, SEGMENTER_IDR_HOLD_MAX_BYTES,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                limits.start_gate_max_video_dropped,
                SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_EMBEDDED,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                limits.caption_scan_window, SEGMENTER_CAPTION_SCAN_WINDOW,
                "caption_scan_window"
            );
            assert_eq!(
                limits.pump_batch_items, SEGMENTER_PUMP_BATCH_ITEMS_EMBEDDED,
                "pump_batch_items"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Embedded),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Embedded),
                "pending"
            );
            assert_eq!(
                limits.ts.max_pcr_fill,
                transmux::TsHlsTimings::for_profile(Profile::Embedded).max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                limits.ts.catch_up_hold,
                transmux::TsHlsTimings::for_profile(Profile::Embedded).catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(
                limits.trunk,
                crate::trunk::TrunkLimits::for_profile(Profile::Embedded),
                "trunk"
            );
            assert_eq!(
                limits.leader_duration_history, SEGMENTER_LEADER_DURATION_HISTORY_EMBEDDED,
                "leader_duration_history"
            );
        }
        {
            let limits = SegmenterLimits::for_profile(Profile::Device);
            assert_eq!(
                limits.idr_hold_max_bytes, SEGMENTER_IDR_HOLD_MAX_BYTES,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                limits.start_gate_max_video_dropped, SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_DEVICE,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                limits.caption_scan_window, SEGMENTER_CAPTION_SCAN_WINDOW,
                "caption_scan_window"
            );
            assert_eq!(
                limits.pump_batch_items, SEGMENTER_PUMP_BATCH_ITEMS_DEVICE,
                "pump_batch_items"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Device),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Device),
                "pending"
            );
            assert_eq!(
                limits.ts.max_pcr_fill,
                transmux::TsHlsTimings::for_profile(Profile::Device).max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                limits.ts.catch_up_hold,
                transmux::TsHlsTimings::for_profile(Profile::Device).catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(
                limits.trunk,
                crate::trunk::TrunkLimits::for_profile(Profile::Device),
                "trunk"
            );
            assert_eq!(
                limits.leader_duration_history, SEGMENTER_LEADER_DURATION_HISTORY_DEVICE,
                "leader_duration_history"
            );
        }
        {
            let limits = SegmenterLimits::for_profile(Profile::Server);
            assert_eq!(
                limits.idr_hold_max_bytes, SEGMENTER_IDR_HOLD_MAX_BYTES,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                limits.start_gate_max_video_dropped, SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_SERVER,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                limits.caption_scan_window, SEGMENTER_CAPTION_SCAN_WINDOW,
                "caption_scan_window"
            );
            assert_eq!(
                limits.pump_batch_items, SEGMENTER_PUMP_BATCH_ITEMS_SERVER,
                "pump_batch_items"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Server),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Server),
                "pending"
            );
            assert_eq!(
                limits.ts.max_pcr_fill,
                transmux::TsHlsTimings::for_profile(Profile::Server).max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                limits.ts.catch_up_hold,
                transmux::TsHlsTimings::for_profile(Profile::Server).catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(
                limits.trunk,
                crate::trunk::TrunkLimits::for_profile(Profile::Server),
                "trunk"
            );
            assert_eq!(
                limits.leader_duration_history, SEGMENTER_LEADER_DURATION_HISTORY_SERVER,
                "leader_duration_history"
            );
        }
        {
            let limits = SegmenterLimits::for_profile(Profile::Headend);
            assert_eq!(
                limits.idr_hold_max_bytes, SEGMENTER_IDR_HOLD_MAX_BYTES,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                limits.start_gate_max_video_dropped, SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_HEADEND,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                limits.caption_scan_window, SEGMENTER_CAPTION_SCAN_WINDOW,
                "caption_scan_window"
            );
            assert_eq!(
                limits.pump_batch_items, SEGMENTER_PUMP_BATCH_ITEMS_HEADEND,
                "pump_batch_items"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Headend),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Headend),
                "pending"
            );
            assert_eq!(
                limits.ts.max_pcr_fill,
                transmux::TsHlsTimings::for_profile(Profile::Headend).max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                limits.ts.catch_up_hold,
                transmux::TsHlsTimings::for_profile(Profile::Headend).catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(
                limits.trunk,
                crate::trunk::TrunkLimits::for_profile(Profile::Headend),
                "trunk"
            );
            assert_eq!(
                limits.leader_duration_history, SEGMENTER_LEADER_DURATION_HISTORY_HEADEND,
                "leader_duration_history"
            );
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| SegmenterLimits::for_profile(p).idr_hold_max_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "idr_hold_max_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| SegmenterLimits::for_profile(p).start_gate_max_video_dropped);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "start_gate_max_video_dropped: {v:?}"
        );
        let v = Profile::ALL.map(|p| SegmenterLimits::for_profile(p).pump_batch_items);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "pump_batch_items: {v:?}"
        );
        let v = Profile::ALL.map(|p| SegmenterLimits::for_profile(p).leader_duration_history);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "leader_duration_history: {v:?}"
        );
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_idr_hold_max_bytes(value);
            assert_eq!(changed.idr_hold_max_bytes, value);
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_start_gate_max_video_dropped(value);
            assert_eq!(changed.start_gate_max_video_dropped, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = core::time::Duration::from_millis(1);
            let changed = base.with_caption_scan_window(value);
            assert_eq!(changed.caption_scan_window, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = crate::preset_units::non_zero(1);
            let changed = base.with_pump_batch_items(value);
            assert_eq!(changed.pump_batch_items, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = crate::publish_queue::PublishQueueLimits::for_profile(Profile::Embedded);
            let changed = base.with_publish(value);
            assert_eq!(changed.publish, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = transmux::segmenter::PendingLimits::for_profile(Profile::Embedded);
            let changed = base.with_pending(value);
            assert_eq!(changed.pending, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = core::time::Duration::from_millis(1);
            let changed = base.with_ts_max_pcr_fill(value);
            assert_eq!(changed.ts.max_pcr_fill, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = core::time::Duration::from_millis(1);
            let changed = base.with_ts_catch_up_hold(value);
            assert_eq!(changed.ts.catch_up_hold, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = crate::trunk::TrunkLimits::for_profile(Profile::Embedded);
            let changed = base.with_trunk(value);
            assert_eq!(changed.trunk, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_leader_duration_history(value);
            assert_eq!(changed.leader_duration_history, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
        }
    }
}
