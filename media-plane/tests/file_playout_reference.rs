//! The whole-file reference path (`test_harness::file_playout`) and the
//! container selection of `media_plane::file_source`.

use std::collections::VecDeque;
use std::time::Duration;

use broadcast_common::{Demand, Stage};
use broadcast_core::timescale::Timescale;
use container_probe::{Format, Probe};
use media_plane::file_source::*;
use media_plane::ingress::{ProgramId, SessionEvent};
use test_harness::file_playout::ParsedTrack as Track;
use test_harness::file_playout::*;
use transmux::{DemuxEvent, Sample, TrackId, TrackSpec};

fn timescale(value: u32) -> Timescale {
    Timescale::try_new(value).expect("a non-zero timescale")
}

use isobmff::avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord};

/// Demux a real TS fixture into a `ParsedFile`.
fn demux_fixture() -> ParsedFile {
    let bytes = std::fs::read(test_fixtures::path("ts/h264-aac.ts")).expect("read fixture");
    probe_and_demux(&bytes, test_harness::collect::ts_limits()).expect("demux fixture")
}

/// A pass span is a `Duration` whose value is exactly `span_ticks /
/// timescale` of wall time: 90 000 ticks at 90 kHz is 1 s, and a 1536-tick
/// AAC frame at 48 kHz is 32 ms. (Retyped from an `f64` seconds field,
/// #2731; this pins the conversion.)
#[test]
fn pass_span_is_ticks_over_timescale() {
    assert_eq!(
        ticks_to_duration(90_000, timescale(90_000)),
        Duration::from_secs(1)
    );
    assert_eq!(
        ticks_to_duration(1536, timescale(48_000)),
        Duration::from_millis(32)
    );
}

/// A real file's pacing span is the same wall time its tick count stands
/// for, so the loop baseline advances by the typed value.
#[test]
fn fixture_pass_span_matches_its_tick_count() {
    let parsed = demux_fixture();
    let (_, _, ranges) = parsed.build_playout();
    let range = ranges.first().expect("at least one pass range");
    let ts = parsed.tracks[0].spec.timescale;
    assert_eq!(range.span, ticks_to_duration(range.span_ticks, ts));
    assert_eq!(range.frame, ticks_to_duration(range.frame_ticks, ts));
}

/// Drive a session's `poll` until `None`, collecting the DTS of every
/// sample (skipping the program/established events). DTS (decode time) is
/// the intra-track key the reader emits in — decode order — so it is the
/// timestamp whose monotonicity the loop offset must preserve.
fn drain_dts(sess: &mut FileIngestSession) -> Vec<(TrackId, i64)> {
    let mut dts = Vec::new();
    while let Some(ev) = sess.poll() {
        if let SessionEvent::Sample {
            track_id, sample, ..
        } = ev
            && let Some(d) = sample.timing.and_then(|t| t.dts())
        {
            dts.push((track_id, d));
        }
    }
    dts
}

/// The loop offset keeps each track's published **DTS** strictly monotonic
/// across the loop point — no reset to zero, no backwards step — which is
/// the decode-order invariant a B-frame track (this fixture's video has
/// `dts != pts`) depends on: the decoder consumes in DTS order, so a reset
/// at the loop point would corrupt every frame that reorders.
///
/// (The file's audio and video carry different timescales, so raw DTS are
/// not comparable across tracks; the monotonic invariant is therefore held
/// per track, which is exactly the property the offset exists to preserve.)
///
/// MUTATION PROOF, recorded verbatim: removing the per-track PTS offset on
/// refill (`sample.dts = Some(d)` instead of `Some(d + off)` in
/// `FileIngestSession::refill`) makes each pass restart at the file's own
/// per-track first DTS, so a track's pass-1 first sits at or below its own
/// pass-0 last — and this test FAILS with a backwards DTS step across the
/// loop point. Restoring the offset (and a `touch`) makes it pass again.
#[test]
fn loop_refill_keeps_dts_monotonic_across_loop_point() {
    let parsed = demux_fixture();
    let mut sess = FileIngestSession::new(parsed, ProgramId(0), true, false)
        .expect("fixture must have playable samples");

    // Pass the one-time setup gate, then collect pass 0's samples.
    let _ = sess.feed((), broadcast_common::Timestamp::from_nanos(0));
    let _setup = drain_dts(&mut sess);
    let pass0 = drain_dts(&mut sess);
    assert!(!pass0.is_empty(), "pass 0 must emit samples");

    // Trigger the loop refill (pass 1, offset advanced) and collect it.
    let _ = sess.feed((), broadcast_common::Timestamp::from_nanos(0));
    let pass1 = drain_dts(&mut sess);
    assert_eq!(
        pass0.len(),
        pass1.len(),
        "each pass emits the same sample count"
    );
    assert!(!pass1.is_empty(), "a looped pass must emit samples");

    // Per-track: concatenate pass0 + pass1 and assert strictly monotonic.
    let both: Vec<(TrackId, i64)> = pass0.into_iter().chain(pass1).collect();
    let mut by_track: std::collections::HashMap<TrackId, Vec<i64>> =
        std::collections::HashMap::new();
    for (track_id, d) in &both {
        by_track.entry(*track_id).or_default().push(*d);
    }
    for (track_id, seq) in &by_track {
        for pair in seq.windows(2) {
            assert!(
                pair[1] > pair[0],
                "DTS must be strictly monotonic across the loop point (track {track_id}): {} then {}",
                pair[0],
                pair[1]
            );
        }
    }
}

#[test]
fn no_loop_drains_once_then_stops() {
    let parsed = demux_fixture();
    let mut sess = FileIngestSession::new(parsed, ProgramId(0), false, false)
        .expect("fixture must have playable samples");
    let _ = sess.feed((), broadcast_common::Timestamp::from_nanos(0));
    let _setup = drain_dts(&mut sess);
    let pass0 = drain_dts(&mut sess);
    assert!(!pass0.is_empty());
    // A further feed must not refill (loop is off); poll stays empty.
    let _ = sess.feed((), broadcast_common::Timestamp::from_nanos(0));
    assert_eq!(drain_dts(&mut sess).len(), 0, "loop:false must not refill");
}

/// The queue's length after a refill equals its length after the first
/// fill — memory held by the session stays bounded at the file's own
/// sample count no matter how many passes happen (it reuses the same
/// parsed content and queue capacity, never growing per pass).
#[test]
fn queue_length_stays_bounded_across_passes() {
    let parsed = demux_fixture();
    let mut sess = FileIngestSession::new(parsed, ProgramId(0), true, false)
        .expect("fixture must have playable samples");
    let first = sess.queue_len();
    assert!(first > 0, "pass 0 fills the queue");

    // Pass the setup gate once.
    let _ = sess.feed((), broadcast_common::Timestamp::from_nanos(0));
    let _ = drain_dts(&mut sess);
    let _ = drain_dts(&mut sess);

    // Run several passes; after each refill the queue is the same size.
    for _ in 0..5 {
        let _ = drain_dts(&mut sess); // drain the current pass
        let _ = sess.feed((), broadcast_common::Timestamp::from_nanos(0)); // refill for next
        let after = sess.queue_len();
        assert_eq!(
            after, first,
            "queue length must not grow per pass: after a pass it holds {} not {}",
            after, first
        );
    }
}

/// A minimal AVC [`TrackSpec`] at the given timescale — `build_playout`
/// reads only `timescale`/`track_id`, so the codec config body is inert.
fn avc_spec(track_id: TrackId, timescale: Timescale) -> TrackSpec {
    TrackSpec::new(
        track_id,
        timescale,
        transmux::CodecConfig::Avc {
            config: AVCConfigurationBox {
                config: AVCDecoderConfigurationRecord {
                    configuration_version: 1,
                    profile_indication: 66,
                    profile_compatibility: 0,
                    level_indication: 30,
                    length_size_minus_one: 3,
                    sps: vec![],
                    pps: vec![],
                    chroma_format: None,
                    bit_depth_luma_minus8: None,
                    bit_depth_chroma_minus8: None,
                    sps_ext: vec![],
                },
            },
            width: 1920,
            height: 1080,
        },
    )
}

/// A single-track [`ParsedFile`] whose samples carry the given `pts`
/// (with `duration = 10`, `dts = pts`).
fn one_track_file(pts: &[i64]) -> ParsedFile {
    let samples = pts
        .iter()
        .map(|&p| Sample::new(vec![0], Some(p), Some(p), Some(10), true))
        .collect::<Result<Vec<_>, _>>()
        .expect("valid timing");
    ParsedFile {
        damage: Vec::new(),
        tracks: vec![Track::new(
            avc_spec(TrackId::new(1), timescale(90_000)),
            samples,
        )],
    }
}

/// A single-track [`ParsedFile`] at an explicit timescale, each sample
/// carrying the given `pts` (with `dts = pts`, `duration = 10`).
fn one_track_file_at(pts: &[i64], timescale_hz: u32) -> ParsedFile {
    let samples = pts
        .iter()
        .map(|&p| Sample::new(vec![0], Some(p), Some(p), Some(10), true))
        .collect::<Result<Vec<_>, _>>()
        .expect("valid timing");
    ParsedFile {
        damage: Vec::new(),
        tracks: vec![Track::new(
            avc_spec(TrackId::new(1), timescale(timescale_hz)),
            samples,
        )],
    }
}

/// The loop frame period is the track's **minimum positive PTS gap**, not
/// its first or last gap and not the declared sample duration: with gaps
/// `[6000, 3000, 6000]` the frame is `3000`, so a loop pass abuts the
/// previous one instead of overlapping or leaving a hole.
#[test]
fn frame_period_is_the_minimum_positive_pts_gap() {
    let parsed = one_track_file(&[0, 6000, 9000, 15000]);
    let (_, _, ranges) = parsed.build_playout();
    assert_eq!(
        ranges[0].frame_ticks, 3000,
        "the frame must be the smallest positive gap, not the last one"
    );
    assert_eq!(ranges[0].span_ticks, 15_000);
    assert_eq!(
        ranges[0].frame,
        Duration::from_nanos(33_333_333),
        "3000 ticks at 90 kHz is one 30 fps frame"
    );
}

/// A track with a single sample has no PTS gap, so its frame period comes
/// from the sample's own declared duration — and a declared `Some(0)` is
/// duration-absent, never a zero-length loop step.
#[test]
fn single_sample_track_uses_its_positive_declared_duration() {
    let samples =
        vec![Sample::new(vec![0], Some(0), Some(0), Some(3000), true).expect("valid timing")];
    let parsed = ParsedFile {
        damage: Vec::new(),
        tracks: vec![Track::new(
            avc_spec(TrackId::new(1), timescale(90_000)),
            samples,
        )],
    };
    let (_, _, ranges) = parsed.build_playout();
    assert_eq!(ranges[0].span_ticks, 0);
    assert_eq!(ranges[0].frame_ticks, 3000);
}

/// A pacing time that cannot be a wall-clock [`Duration`] (non-finite,
/// negative, or overflowing) is a typed [`FileReaderError::PacingOverflow`],
/// never a `Duration::ZERO` and never a panic.
#[test]
fn secs_to_duration_rejects_non_representable_values() {
    for bad in [f64::NAN, -1.0, 1e300] {
        assert!(
            matches!(
                secs_to_duration(bad),
                Err(FileReaderError::PacingOverflow { .. })
            ),
            "{bad} must be PacingOverflow"
        );
    }
    assert_eq!(
        secs_to_duration(1.5).expect("representable"),
        Duration::from_millis(1500)
    );
}

/// Tick-to-duration conversion rounds to the nearest nanosecond at the
/// half-way point (the `+ denom / 2` half-up step), so 1 tick at 6 Hz is
/// 166_666_667 ns, not the truncated 166_666_666 ns.
#[test]
fn ticks_to_duration_rounds_to_nearest_nanosecond() {
    assert_eq!(
        ticks_to_duration(90_000, timescale(90_000)),
        Duration::from_secs(1)
    );
    assert_eq!(
        ticks_to_duration(1, timescale(3)),
        Duration::from_nanos(333_333_333)
    );
    assert_eq!(
        ticks_to_duration(1, timescale(6)),
        Duration::from_nanos(166_666_667)
    );
}

/// A loop's second pass continues at `first pass max + one frame`, so the
/// 48 kHz sample-count timeline is strictly monotonic across the loop
/// point with no overlapping or skipped frame.
#[test]
fn second_loop_pass_continues_at_span_plus_one_frame() {
    let parsed = one_track_file_at(&[0, 1024], 48_000);
    let (_, _, ranges) = parsed.build_playout();
    assert_eq!(ranges[0].span_ticks, 1024);
    assert_eq!(ranges[0].frame_ticks, 1024);

    let mut sess = FileIngestSession::new(parsed, ProgramId(0), true, false)
        .expect("fixture must have playable samples");
    let _ = sess.feed((), broadcast_common::Timestamp::from_nanos(0));
    let _setup = drain_dts(&mut sess);
    let pass0: Vec<i64> = drain_dts(&mut sess).into_iter().map(|(_, d)| d).collect();
    assert_eq!(pass0, vec![0, 1024]);

    let _ = sess.feed((), broadcast_common::Timestamp::from_nanos(0));
    let pass1: Vec<i64> = drain_dts(&mut sess).into_iter().map(|(_, d)| d).collect();
    assert_eq!(
        pass1,
        vec![2048, 3072],
        "pass 2 starts at span + frame (2048) and ends at max + span + frame (3072)"
    );
}

/// Finding 5: negative PTS (reachable from a version-1 `ctts` leading
/// B-frame) must still merge in ascending presentation order. A
/// `.to_bits()` key inverts negative magnitudes, so `-10` would sort after
/// `0` and before `-5`.
#[test]
fn negative_pts_merge_ascending() {
    let parsed = one_track_file(&[-10, 0, -5, 5]);
    let (_, order, _) = parsed.build_playout();
    let due: Vec<i64> = order
        .iter()
        .map(|i| (i.due_seconds * 90_000.0).round() as i64)
        .collect();
    assert_eq!(
        due,
        vec![-10, -5, 0, 5],
        "presentation order must be ascending, negatives included"
    );
}

/// Finding 6: a zero-duration sample is treated as duration-absent, so the
/// loop frame falls back to one tick — never zero (a zero frame makes
/// `advance_offsets` a permanent no-op and every pass republish identical
/// PTS).
#[test]
fn zero_duration_falls_back_to_unit_frame() {
    let samples =
        vec![Sample::new(vec![0], Some(0), Some(0), Some(0), true).expect("valid timing")];
    let parsed = ParsedFile {
        damage: Vec::new(),
        tracks: vec![Track::new(
            avc_spec(TrackId::new(1), timescale(90_000)),
            samples,
        )],
    };
    let (_, _, ranges) = parsed.build_playout();
    assert_eq!(
        ranges[0].frame_ticks, 1,
        "a zero duration must fall back to a unit frame, never 0"
    );
}

/// Finding 7: advancing an offset past `i64::MAX` fails with
/// [`FileReaderError::OffsetOverflow`] rather than wrapping to a negative
/// offset and replaying backwards.
#[test]
fn advance_offsets_overflow_fails_cleanly() {
    let mut offsets = vec![i64::MAX - 5];
    let ranges = vec![PassRange {
        span_ticks: 100,
        frame_ticks: 10,
        span: Duration::from_secs(1),
        frame: Duration::from_secs(1),
    }];
    let err = advance_offsets(&mut offsets, &ranges);
    assert!(
        matches!(err, Err(FileReaderError::OffsetOverflow)),
        "offset past i64::MAX must be OffsetOverflow, got {err:?}"
    );
}

/// Finding 8: a file yielding zero timed (PTS-carrying) samples fails the
/// route session with [`FileReaderError::NoPlayableSamples`] instead of
/// spinning a no-op publish loop.
#[test]
fn no_playable_samples_fails_session() {
    let samples = vec![Sample::new(vec![0], None, None, None, false).expect("valid timing")];
    let parsed = ParsedFile {
        damage: Vec::new(),
        tracks: vec![Track::new(
            avc_spec(TrackId::new(1), timescale(90_000)),
            samples,
        )],
    };
    let err = FileIngestSession::new(parsed, ProgramId(0), true, false);
    assert!(
        matches!(err, Err(FileReaderError::NoPlayableSamples)),
        "a file with no timed samples must fail"
    );
}

/// Audit r07-O4 (#1083): when a stall makes a long stretch of the file due
/// at once, the paced session must hand it out in bounded drains, and the
/// file route's length-independent sample ring must then carry every
/// sample to the segmenter's cursor with no `Lagged` loss. The queue holds
/// two ring-depths of due samples: handed out in one drain (the old
/// behaviour) it would overflow the ring before the cursor was polled.
#[test]
fn a_due_burst_is_drained_in_bounded_steps_without_overflowing_the_ring() {
    let parsed = demux_fixture();
    let session = FileIngestSession::new(parsed, ProgramId(0), true, true).unwrap();
    let mut driver = media_plane::ingress::IngestDriver::new(
        session,
        media_plane::IngestConfig::new(media_plane::ingress::HandshakePolicy::establish_by(
            broadcast_common::Timestamp::from_nanos(u64::MAX),
        ))
        .with_trunk(
            media_plane::trunk::TrunkConfig::default()
                .with_timed_capacity(std::num::NonZeroUsize::new(FILE_TIMED_RING).unwrap()),
        )
        .with_max_programs(std::num::NonZeroUsize::MIN),
    );
    driver.feed((), broadcast_common::Timestamp::ZERO);
    let trunk = driver
        .trunk(ProgramId(0))
        .cloned()
        .expect("the program was announced");
    let mut cursor = trunk.subscribe();

    // A stall: the whole of a two-ring-deep stretch is due right now.
    let burst = FILE_TIMED_RING * 2;
    let template = driver
        .session()
        .queue
        .front()
        .map(|(track, sample, _)| (*track, sample.clone()))
        .expect("the first pass is queued");
    {
        let session = driver.session_mut();
        session.queue.clear();
        for i in 0..burst {
            let mut sample = template.1.clone();
            let dts = i64::try_from(i).unwrap();
            if let Some(t) = sample.timing.as_mut() {
                t.shift(dts - t.dts().unwrap_or(dts));
            } else {
                sample.timing = Some(transmux::ir::SampleTiming::timed(dts, dts));
            }
            session.queue.push_back((template.0, sample, 0.0));
        }
        session.pass_wall_start =
            std::time::Instant::now().checked_sub(std::time::Duration::from_secs(3600));
    }

    let mut delivered = 0usize;
    let mut feeds = 0usize;
    while delivered < burst {
        feeds += 1;
        assert!(feeds <= burst, "no progress draining the burst");
        driver.feed((), broadcast_common::Timestamp::ZERO);
        let mut this_feed = 0usize;
        while let Some(item) = cursor.poll() {
            match item {
                media_plane::trunk::SampleCursorItem::Timed { .. } => this_feed += 1,
                other => panic!("the ring overflowed: {other:?}"),
            }
        }
        assert!(
            this_feed <= MAX_SAMPLES_PER_DRAIN,
            "one drain handed out {this_feed} samples (bound {MAX_SAMPLES_PER_DRAIN})"
        );
        delivered += this_feed;
    }
    assert_eq!(delivered, burst);
    assert!(
        feeds >= burst / MAX_SAMPLES_PER_DRAIN,
        "the burst must have taken several bounded drains, took {feeds}"
    );
}

/// The file-route ring is a fixed multiple of one drain's bound, so its
/// memory is independent of the file's length. Pinned by value: if either
/// constant moves, the relationship (not just the product) is asserted.
#[test]
fn file_timed_ring_is_four_bounded_drains() {
    assert_eq!(MAX_SAMPLES_PER_DRAIN, 256);
    assert_eq!(FILE_TIMED_RING, 1024);
    assert_eq!(FILE_TIMED_RING, MAX_SAMPLES_PER_DRAIN * 4);
}

/// Every [`DemuxerKind`] label is its documented token, and `Display`
/// renders that same token (workspace #204 convention).
#[test]
fn demuxer_kind_names_are_their_tokens() {
    for (kind, token) in [
        (DemuxerKind::StreamingTs, "StreamingTs"),
        (DemuxerKind::Fmp4, "Fmp4"),
        (DemuxerKind::Progressive, "Progressive"),
        (DemuxerKind::Mp4, "Mp4"),
        (DemuxerKind::Webm, "Webm"),
        (DemuxerKind::Ps, "Ps"),
        (DemuxerKind::StreamingFlv, "StreamingFlv"),
    ] {
        assert_eq!(kind.name(), token);
        assert_eq!(format!("{kind}"), token);
    }
}

/// Identify `bytes` and return the probe's format/detail — the real inputs
/// `select_demuxer` is handed, never a hand-built `Detail`.
fn identify(bytes: &[u8]) -> (Format, container_probe::Detail) {
    match container_probe::probe(bytes) {
        Probe::Identified { format, detail, .. } => (format, detail),
        other => panic!("expected an identified container, got {other:?}"),
    }
}

/// The ISOBMFF layout the probe reports selects exactly one streaming
/// demuxer: a fragmented file gets `Fmp4`, a progressive one
/// `Progressive`, and an unsettled layout gets the one `Mp4` stage, which
/// decides the layout while reading.
#[test]
fn select_demuxer_maps_the_probed_isobmff_layout() {
    let frag = test_fixtures::read("mp4/h264-aac-frag.mp4");
    let (format, detail) = identify(&frag);
    assert_eq!(format, Format::Isobmff);
    assert_eq!(
        select_demuxer(format, detail).expect("fragmented ISOBMFF is supported"),
        DemuxerKind::Fmp4
    );

    let prog = test_fixtures::read("mp4/h264-aac-prog.mp4");
    let (format, detail) = identify(&prog);
    assert_eq!(format, Format::Isobmff);
    assert_eq!(
        select_demuxer(format, detail).expect("progressive ISOBMFF is supported"),
        DemuxerKind::Progressive
    );

    // A prefix holding only `ftyp` identifies as ISOBMFF but cannot settle
    // the layout; the unified stage still reads it.
    let head = test_fixtures::read("mp4/cmaf/av-frag.mp4");
    let (format, detail) = identify(&head[..64]);
    assert_eq!(format, Format::Isobmff);
    assert_eq!(
        select_demuxer(format, detail).expect("an unsettled ISOBMFF layout is supported"),
        DemuxerKind::Mp4
    );

    // An ISOBMFF verdict paired with a non-ISOBMFF detail cannot name a
    // layout either.
    let (_, ts_detail) = identify(&test_fixtures::read("ts/h264-aac.ts"));
    assert!(
        matches!(
            select_demuxer(Format::Isobmff, ts_detail),
            Err(FileReaderError::UndeterminedLayout)
        ),
        "a non-ISOBMFF detail under an ISOBMFF format must not pick a demuxer"
    );
}

/// A buffer far too short to identify is reported with the probe's own
/// `need_at_least`, and that need strictly exceeds the bytes supplied so
/// the documented caller loop can make progress.
#[test]
fn probe_and_demux_reports_a_too_short_file() {
    let bytes = [0u8; 3];
    match probe_and_demux(&bytes, test_harness::collect::ts_limits())
        .err()
        .expect("3 bytes cannot demux")
    {
        FileReaderError::FileTooShortToIdentify {
            need_at_least,
            file_bytes,
        } => {
            assert_eq!(file_bytes, 3);
            assert!(need_at_least > 3, "need {need_at_least} must exceed 3");
        }
        other => panic!("3 bytes must be FileTooShortToIdentify, got {other:?}"),
    }
}

/// A six-packet TS lattice (weak) followed by four chained ADTS frames
/// ties the two probers at `LATTICE_WEAK`, which must surface as
/// `AmbiguousProbe` naming both candidates — never a guessed demuxer.
#[test]
fn probe_and_demux_reports_an_ambiguous_probe() {
    const PACKET: usize = 188;
    const PACKETS: usize = 6;
    const ADTS_LEN: usize = 274;
    let mut bytes = vec![0u8; PACKETS * PACKET + 4 * ADTS_LEN];
    for i in 0..PACKETS {
        bytes[i * PACKET] = 0x47;
    }
    for k in 0..4 {
        let o = PACKETS * PACKET + k * ADTS_LEN;
        bytes[o] = 0xFF;
        bytes[o + 1] = 0xF1;
        bytes[o + 4] = ((ADTS_LEN >> 3) & 0xFF) as u8;
        bytes[o + 5] = ((ADTS_LEN & 0x07) as u8) << 5;
    }
    match probe_and_demux(&bytes, test_harness::collect::ts_limits())
        .err()
        .expect("the tie cannot demux")
    {
        FileReaderError::AmbiguousProbe { candidates } => {
            assert!(
                candidates.iter().any(|c| c == "MpegTs"),
                "the TS candidate must be named, got {candidates:?}"
            );
            assert!(
                candidates.iter().any(|c| c == "AdtsAac" || c == "Mp3"),
                "the elementary-stream candidate must be named, got {candidates:?}"
            );
        }
        other => panic!("a TS/ADTS tie must be AmbiguousProbe, got {other:?}"),
    }
}

/// An AVC track spec at `width` — so a mid-file config change is
/// observable in the collected tracks.
fn avc_spec_sized(track_id: TrackId, width: u16) -> TrackSpec {
    let base = avc_spec(track_id, timescale(90_000));
    let transmux::CodecConfig::Avc { config, height, .. } = base.config else {
        panic!("the helper builds an AVC track");
    };
    TrackSpec::new(
        track_id,
        timescale(90_000),
        transmux::CodecConfig::Avc {
            config,
            width,
            height,
        },
    )
}

/// Collect a scripted [`DemuxEvent`] sequence through the real
/// [`collect_streaming_media`] translator.
fn collect_events(events: Vec<DemuxEvent>) -> ParsedFile {
    let mut queue: VecDeque<DemuxEvent> = events.into();
    collect_streaming_media(&mut queue, |q| q.pop_front())
        .map_err(|_| ())
        .expect("scripted events collect")
}

/// A `TrackUpdated` (a new in-band SPS, or a changed PMT descriptor) must
/// replace the collected track's config, so late codec config reaches the
/// parsed file rather than being dropped.
#[test]
fn collect_streaming_media_applies_a_track_updated_spec() {
    let id = TrackId::new(1);
    let sample = Sample::new(vec![0], Some(0), Some(0), Some(10), true).expect("valid timing");
    let media = collect_events(vec![
        DemuxEvent::TrackAdded(avc_spec_sized(id, 640)),
        DemuxEvent::sample(id, sample.clone()),
        DemuxEvent::TrackUpdated(avc_spec_sized(id, 1280)),
        DemuxEvent::sample(id, sample),
    ]);
    assert_eq!(media.tracks.len(), 1);
    assert_eq!(media.tracks[0].samples.len(), 2);
    assert_eq!(
        media.tracks[0].spec,
        avc_spec_sized(id, 1280),
        "the updated spec must replace the originally-collected one"
    );
}

/// Every non-sample demux event is metadata: it adds no track and no
/// sample, and never removes the one real track.
#[test]
fn collect_streaming_media_ignores_non_sample_events() {
    let id = TrackId::new(1);
    let provenance = transmux::EventProvenance::default();
    let sample = Sample::new(vec![0], Some(0), Some(0), Some(10), true).expect("valid timing");
    let media = collect_events(vec![
        DemuxEvent::TrackAdded(avc_spec_sized(id, 640)),
        DemuxEvent::clock_reference(0, None, timescale(27_000_000), false, provenance),
        DemuxEvent::discontinuity(Some(id), transmux::DiscontinuityKind::Signalled, provenance),
        DemuxEvent::input_degraded(
            Some(id),
            transmux::InputDegradation::TransportError,
            provenance,
        ),
        DemuxEvent::tracks_resolved(1),
        DemuxEvent::sample(id, sample),
        DemuxEvent::track_removed(id, provenance),
        DemuxEvent::track_abandoned(
            None,
            transmux::AbandonReason::ConfigUnrecoverable,
            provenance,
        ),
    ]);
    assert_eq!(media.tracks.len(), 1);
    assert_eq!(media.tracks[0].samples.len(), 1);
}

/// `drained()` is true only for a **started, finite** file whose queue has
/// emptied — never on a fresh session, never before the first sample
/// phase, and never for a looped file.
#[test]
fn drained_requires_a_started_finite_emptied_file() {
    let mut sess = FileIngestSession::new(one_track_file(&[0, 3000]), ProgramId(0), false, false)
        .expect("playable samples");
    assert!(!sess.drained(), "a fresh session has not started");
    let _ = sess.feed((), broadcast_common::Timestamp::ZERO);
    assert!(matches!(sess.poll(), Some(SessionEvent::Established)));
    assert!(matches!(sess.poll(), Some(SessionEvent::NewProgram { .. })));
    assert!(!sess.drained(), "announced but not yet started");
    assert!(sess.poll().is_none(), "the start gate ends this drain");
    assert!(!sess.drained(), "samples are still queued");
    while sess.poll().is_some() {}
    assert!(sess.drained(), "an emptied finite file is drained");

    let mut looped = FileIngestSession::new(one_track_file(&[0, 3000]), ProgramId(0), true, false)
        .expect("playable samples");
    let _ = looped.feed((), broadcast_common::Timestamp::ZERO);
    while looped.poll().is_some() {}
    assert!(
        !looped.drained(),
        "a looped file is never drained while looping"
    );
}

/// A paced session only hands out samples whose within-pass media time has
/// elapsed on the wall clock, and `next_due` names the front sample's
/// instant — never a sample 50 ms in the future on the first call.
#[test]
fn paced_poll_holds_samples_until_their_instant() {
    // 48 kHz: PTS 0 and 2400 are 50 ms apart.
    let mut sess = FileIngestSession::new(
        one_track_file_at(&[0, 2400], 48_000),
        ProgramId(0),
        false,
        true,
    )
    .expect("playable samples");
    assert_eq!(sess.next_due(), None, "no pass baseline before start");
    let _ = sess.feed((), broadcast_common::Timestamp::ZERO);
    assert!(matches!(sess.poll(), Some(SessionEvent::Established)));
    assert!(matches!(sess.poll(), Some(SessionEvent::NewProgram { .. })));
    assert!(sess.poll().is_none(), "the start gate ends this drain");
    let base = sess.pass_wall_start.expect("a paced pass has a baseline");
    assert_eq!(
        sess.next_due(),
        Some(base),
        "the first sample is due at the pass baseline"
    );
    assert!(
        matches!(sess.poll(), Some(SessionEvent::Sample { .. })),
        "the sample due at the baseline is handed out"
    );
    assert!(
        sess.poll().is_none(),
        "a sample 50 ms away must not be handed out yet"
    );
    sess.pass_wall_start = Some(
        base.checked_sub(Duration::from_secs(10))
            .expect("10 s before now"),
    );
    assert!(
        matches!(sess.poll(), Some(SessionEvent::Sample { .. })),
        "once the baseline is 10 s back, the second sample is due"
    );
    assert_eq!(sess.next_due(), None, "an empty queue has no due instant");
}

/// With pacing off, no wall clock is consulted: `next_due` is always
/// `None`.
#[test]
fn unpaced_session_has_no_due_instant() {
    let mut sess = FileIngestSession::new(one_track_file(&[0, 3000]), ProgramId(0), false, false)
        .expect("playable samples");
    let _ = sess.feed((), broadcast_common::Timestamp::ZERO);
    assert!(matches!(sess.poll(), Some(SessionEvent::Established)));
    assert!(matches!(sess.poll(), Some(SessionEvent::NewProgram { .. })));
    assert!(sess.poll().is_none());
    assert_eq!(sess.next_due(), None);
}

/// Paced sample times are measured from the file's **earliest** PTS, not
/// from zero: a file starting at 0.1 s is due at the pass baseline, and
/// its second sample one frame later (33 ms), never 233 ms in.
#[test]
fn paced_sample_times_are_measured_from_the_file_start() {
    // 90 kHz: PTS 9000 and 12000 -> the file starts at 0.1 s and the
    // second sample is 3000 ticks (1/30 s) after the first.
    let mut sess =
        FileIngestSession::new(one_track_file(&[9000, 12000]), ProgramId(0), false, true)
            .expect("playable samples");
    let _ = sess.feed((), broadcast_common::Timestamp::ZERO);
    assert!(matches!(sess.poll(), Some(SessionEvent::Established)));
    assert!(matches!(sess.poll(), Some(SessionEvent::NewProgram { .. })));
    assert!(sess.poll().is_none());
    let base = sess.pass_wall_start.expect("a paced pass has a baseline");
    assert_eq!(
        sess.next_due(),
        Some(base),
        "the file-start sample is due at the baseline, not 0.1 s into it"
    );
    assert!(matches!(sess.poll(), Some(SessionEvent::Sample { .. })));
    assert!(
        sess.poll().is_none(),
        "the second sample is one frame (33 ms) away, not 233 ms"
    );
}

/// A loop pass advances the wall-clock baseline by exactly one pass
/// (`span + frame`) — addition, not subtraction, or every pass after the
/// first would run at full speed.
#[test]
fn loop_refill_advances_the_wall_clock_baseline_by_one_pass() {
    // 90 kHz, span 15000 ticks (0.1666..s), frame 3000 (0.0333..s): the
    // two together are exactly 18000 ticks = 200 ms.
    let mut sess = FileIngestSession::new(
        one_track_file(&[0, 3000, 9000, 15000]),
        ProgramId(0),
        true,
        true,
    )
    .expect("playable samples");
    let _ = sess.feed((), broadcast_common::Timestamp::ZERO);
    assert!(matches!(sess.poll(), Some(SessionEvent::Established)));
    assert!(matches!(sess.poll(), Some(SessionEvent::NewProgram { .. })));
    assert!(sess.poll().is_none());
    let first = sess.pass_wall_start.expect("a paced pass has a baseline");
    sess.queue.clear();
    let _ = sess.feed((), broadcast_common::Timestamp::ZERO);
    let second = sess.pass_wall_start.expect("a paced pass has a baseline");
    assert_eq!(
        second.duration_since(first),
        Duration::from_millis(200),
        "the second pass starts one span+frame (200 ms) after the first"
    );
}

/// The file session asks for no particular read size (it is pulled by its
/// driver, not pushed a socket read).
#[test]
fn file_session_demand_is_zero() {
    let sess = FileIngestSession::new(one_track_file(&[0, 3000]), ProgramId(0), false, false)
        .expect("playable samples");
    assert_eq!(sess.demand(), Demand::new(0));
}
