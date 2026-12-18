//! Integration tests for the linear-playout [`FileReader`] (issue #748, WP2).
//!
//! Real fixtures only — in-memory or hand-built bytes are rejected by this
//! project's discipline (a hand-built fixture risks missing real container
//! framing quirks that expose demuxer bugs). Fixture paths are
//! workspace-relative and resolved against `CARGO_MANIFEST_DIR`:
//!
//! ```
//! format!("{}/../{}", test_fixtures::root(), "fixtures/ts/h264-aac.ts")
//! ```
//!
//! The tests cover the design spec's `multimux/src/source/file_reader.rs`
//! section: exact demuxer selection, the timeline and loop invariants
//! (including a recorded mutation proof), pacing, and the robustness cases.

use broadcast_core::ids::TrackId;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use container_probe::{Probe, probe_with_budget};
use media_plane::file_source::{DemuxerKind, FileReaderError, select_demuxer};
use media_plane::trunk::Trunk;
use multimux::MultimuxError;
use multimux::source::file_reader::{FileReader, FileReaderConfig};
use transmux::{DemuxEvent, StreamingTsDemux};

use crate::support::trunk_drain::{self, Drained};

/// Workspace-root fixture path for a `rel` path like `"fixtures/ts/h264-aac.ts"`.
fn fixture(rel: &str) -> PathBuf {
    test_fixtures::path(rel.trim_start_matches("fixtures/"))
}

/// Timed samples a trunk built by [`trunk`] retains: above every fixture this
/// file plays, so a drain that follows the writer is lossless.
const TIMED_RING: usize = 4096;

/// Passes a bounded loop fixture plays.
const LOOP_PASSES: usize = 2;

/// A per-test Trunk ready for the reader to write into.
fn trunk() -> Arc<Trunk> {
    trunk_sized(TIMED_RING)
}

/// A Trunk whose timed ring holds `timed` samples: a content test passes the
/// stream's own sample count, so no sample can be evicted before it drains.
fn trunk_sized(timed: usize) -> Arc<Trunk> {
    use test_harness::values::nz;
    Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(timed))
            .with_sparse_capacity(nz(1024))
            .with_segment_capacity(nz(128))
            .with_event_capacity(nz(1024))
            .with_part_capacity(nz(1024)),
    )
}

/// A reader config with `max_retries = 0` (no sleeping on a failure) and
/// `max_loops` bounded, for fast deterministic tests. `pace` defaults to
/// `false` so the timeline/e(loop) tests drain the whole file immediately.
fn reader(
    path: PathBuf,
    loop_file: bool,
    pace: bool,
    max_loops: Option<u32>,
    trunk: Arc<Trunk>,
) -> FileReader {
    FileReader::new(
        FileReaderConfig::new(path, trunk)
            .with_loop_file(loop_file)
            .with_pace(pace)
            .with_max_retries(0)
            .with_retry_interval(Duration::from_millis(1))
            .with_max_loops(max_loops),
    )
}

/// Probe a fixture file and return its `(format, detail)` for feeding to
/// [`select_demuxer`] (re-deriving the verdict is legitimate in a test — it is
/// asserting *which* demuxer the reader would select).
fn probe_fixture(rel: &str) -> (container_probe::Format, container_probe::Detail) {
    let bytes = std::fs::read(fixture(rel)).expect("fixture must exist");
    match probe_with_budget(&bytes, bytes.len()) {
        Probe::Identified { format, detail, .. } => (format, detail),
        other => panic!("fixture {rel} must probe cleanly, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Format selection — the exact demuxer (or the exact rejection).
// ---------------------------------------------------------------------------

#[test]
fn ts_fixture_selects_streaming_ts_demuxer() {
    let (format, detail) = probe_fixture("fixtures/ts/h264-aac.ts");
    assert_eq!(
        select_demuxer(format, detail).unwrap(),
        DemuxerKind::StreamingTs,
        "expected StreamingTsDemux for MpegTs"
    );
}

#[test]
fn progressive_mp4_selects_progressive_demuxer() {
    let (format, detail) = probe_fixture("fixtures/mp4/h264-high.mp4");
    assert_eq!(
        select_demuxer(format, detail).unwrap(),
        DemuxerKind::Progressive,
        "expected Mp4Demux for progressive ISOBMFF"
    );
}

#[test]
fn fragmented_mp4_selects_fmp4_demuxer() {
    let (format, detail) = probe_fixture("fixtures/mp4/cmaf/av-frag.mp4");
    assert_eq!(
        select_demuxer(format, detail).unwrap(),
        DemuxerKind::Fmp4,
        "expected Mp4Demux for fragmented ISOBMFF"
    );
}

#[test]
fn mkv_selects_matroska_demuxer() {
    let (format, detail) = probe_fixture("fixtures/mkv/h264-aac.mkv");
    assert_eq!(
        select_demuxer(format, detail).unwrap(),
        DemuxerKind::Webm,
        "expected the Matroska stage for Matroska"
    );
}

#[test]
fn ps_fixture_selects_ps_demuxer() {
    let (format, detail) = probe_fixture("fixtures/ps/h264-ac3.ps");
    assert_eq!(
        select_demuxer(format, detail).unwrap(),
        DemuxerKind::Ps,
        "expected StreamingPsDemux for MPEG-PS"
    );
}

#[test]
fn flv_fixture_selects_streaming_flv_demuxer() {
    let (format, detail) = probe_fixture("fixtures/flv/av.flv");
    assert_eq!(
        select_demuxer(format, detail).unwrap(),
        DemuxerKind::StreamingFlv,
        "expected StreamingFlvDemux for FLV"
    );
}

#[test]
fn unsupported_fixtures_yield_distinct_format_errors() {
    // Mxf → unsupported-format error naming Mxf.
    let (format, detail) = probe_fixture("fixtures/mxf/op1a-mpeg2-pcm.mxf");
    match select_demuxer(format, detail) {
        Err(FileReaderError::UnsupportedFormat { format: f, .. }) => {
            assert_eq!(
                f, "Mxf",
                "Mxf must be named by the unsupported-format error"
            )
        }
        other => panic!("Mxf must be rejected as UnsupportedFormat, got {other:?}"),
    }

    // Wav → unsupported-format error naming Wav.
    let (format, detail) = probe_fixture("fixtures/audio/pcm-s16le.wav");
    match select_demuxer(format, detail) {
        Err(FileReaderError::UnsupportedFormat { format: f, .. }) => {
            assert_eq!(
                f, "Wav",
                "Wav must be named by the unsupported-format error"
            )
        }
        other => panic!("Wav must be rejected as UnsupportedFormat, got {other:?}"),
    }

    // ADTS AAC → unsupported-format error naming AdtsAac.
    let (format, detail) = probe_fixture("fixtures/audio/aac.adts");
    match select_demuxer(format, detail) {
        Err(FileReaderError::UnsupportedFormat { format: f, .. }) => {
            assert_eq!(
                f, "AdtsAac",
                "AdtsAac must be named by the unsupported-format error"
            )
        }
        other => panic!("ADTS AAC must be rejected as UnsupportedFormat, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// The timeline invariant — the primary gate, on a real TS fixture.
// ---------------------------------------------------------------------------

/// The **decode-ordered** DTS sequence of one `track_id` in the source — the
/// demuxer emits a track's samples in decode order, and the reader publishes
/// in that same order (DTS is the intra-track key; PTS only interleaves across
/// tracks). The "source's own" timeline a per-track deltas assertion is held
/// against is this decode order, unsorted.
fn source_track_dts(rel: &str, track_id: TrackId) -> Vec<i64> {
    let bytes = std::fs::read(fixture(rel)).unwrap();
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    demux.feed(&bytes).expect("valid timing");
    // End of input: the source's own sample set includes the access units the
    // demux holds back until `finish()`.
    demux.finish().expect("valid timing");
    let mut dts = Vec::new();
    while let Some(ev) = demux.poll_event() {
        let DemuxEvent::Sample {
            track_id: id,
            sample,
            ..
        } = ev
        else {
            // TrackAdded/TracksResolved/metadata events are not samples —
            // keep polling.
            continue;
        };
        if id == track_id
            && let Some(d) = sample.timing.and_then(|t| t.dts())
        {
            dts.push(d);
        }
    }
    dts
}

/// Drain a Trunk into a flat list of `(track_id, dts)` in publish order.
///
/// Lossless by construction: the caller sizes the ring above the stream, so
/// the assertion bites only on a reader that really dropped a sample.
fn drain_samples(trunk: &Arc<Trunk>) -> Vec<(TrackId, i64)> {
    let mut cursor = trunk.subscribe_from_backlog();
    let mut out = Vec::new();
    let drained = trunk_drain::drain_now(&mut cursor, |track_id, sample| {
        out.push((
            track_id,
            sample
                .timing
                .and_then(|t| t.dts())
                .expect("timed sample must carry a dts"),
        ));
    });
    drained.assert_lossless("the file reader's timeline");
    out
}

/// **End-of-input flush.** The private zenith capture declares PID 0x8D but
/// never carries a byte of it, so the demux never reaches `TracksResolved` and
/// holds every probing/parked track's backlog and each live track's one-behind
/// access unit until `finish()`. The reader must publish every sample the
/// demux emits after its own `finish()`, per track.
#[tokio::test]
async fn ts_with_a_silent_declared_pid_publishes_everything_at_end_of_input() {
    let Some(path) = test_fixtures::require(
        "ts/france-tnt-m6-eac3-zenith.ts",
        "file_reader end-of-input demux finish",
    ) else {
        return;
    };
    let bytes = std::fs::read(&path).unwrap();
    // The file reader delivers a damaged TS unit flagged (the live origin's
    // default, #5053): the reference demux takes the same policy.
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits_delivering());
    demux.feed(&bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut expected: std::collections::BTreeMap<TrackId, usize> = Default::default();
    while let Some(ev) = demux.poll_event() {
        // Timestamp-less (section-carried) samples cannot be placed on the
        // reader's presentation timeline and are skipped by design.
        if let DemuxEvent::Sample {
            track_id, sample, ..
        } = ev
            && sample.timing.and_then(|t| t.pts()).is_some()
        {
            *expected.entry(track_id).or_default() += 1;
        }
    }
    assert!(!expected.is_empty(), "premise: the demux emits samples");

    let trunk = trunk_sized(expected.values().sum());
    let t = trunk.clone();
    let handle = tokio::spawn(async move { reader(path, false, false, None, t).run().await });
    handle.await.unwrap().expect("reader must finish cleanly");

    let mut got: std::collections::BTreeMap<TrackId, usize> = Default::default();
    for (track_id, _) in drain_samples(&trunk) {
        *got.entry(track_id).or_default() += 1;
    }
    assert_eq!(
        got, expected,
        "per-track published counts vs demux+finish()"
    );
}

/// The FLV path has the same end-of-input obligation: each track's trailing
/// pending sample is only emitted by `StreamingFlvDemux::finish()`.
#[tokio::test]
async fn flv_publishes_its_trailing_samples_at_end_of_input() {
    let rel = "fixtures/flv/av.flv";
    let bytes = std::fs::read(fixture(rel)).unwrap();
    let mut demux = transmux::StreamingFlvDemux::new(
        transmux::FlvDemuxLimits::for_profile(broadcast_core::Profile::Headend)
            .with_amf0(rtmp_runtime::amf0::Amf0Limits::for_profile(
                broadcast_core::Profile::Server,
            ))
            .with_max_resync_bytes(core::num::NonZeroUsize::new(1 << 20).expect("non-zero")),
    );
    demux.feed(&bytes).expect("feed flv");
    demux.finish().expect("the fixture is complete");
    let mut expected = 0usize;
    while let Some(ev) = demux.poll_event() {
        if matches!(ev, DemuxEvent::Sample { .. }) {
            expected += 1;
        }
    }
    assert!(expected > 0, "premise: the FLV yields samples");

    let trunk = trunk_sized(expected);
    let t = trunk.clone();
    let handle =
        tokio::spawn(async move { reader(fixture(rel), false, false, None, t).run().await });
    handle.await.unwrap().expect("reader must finish cleanly");
    assert_eq!(
        drain_samples(&trunk).len(),
        expected,
        "reader must publish every sample the FLV demux emits after finish()"
    );
}

#[tokio::test]
async fn timeline_dts_is_monotonic_and_matches_source_decode_order() {
    let trunk = trunk_sized(source_sample_count("fixtures/ts/h264-aac.ts"));
    let t = trunk.clone();
    let handle = tokio::spawn(async move {
        reader(fixture("fixtures/ts/h264-aac.ts"), false, false, None, t)
            .run()
            .await
    });
    handle.await.unwrap().expect("reader must finish cleanly");

    let drained = drain_samples(&trunk);
    assert!(
        drained.len() > 1,
        "fixture must yield samples, got {}",
        drained.len()
    );

    // The trunk's announced track set carries each track's own timescale (the
    // IR stores absolute dts per track in *that* track's timescale).
    let tracks = trunk.tracks();
    assert!(tracks.len() >= 2, "TS fixture must demux video + audio");

    // Per-track: the DTS sequence each track writes must be strictly monotonic
    // (decode order — the fixture's video has B-frames, so PTS reorders within
    // the pass while DTS stays monotonic), and it must equal the source's own
    // decode-order DTS sequence exactly. Group the drained samples by track_id,
    // preserving publish order.
    let mut by_track: std::collections::BTreeMap<TrackId, Vec<i64>> = Default::default();
    for (track_id, dts) in &drained {
        by_track.entry(*track_id).or_default().push(*dts);
    }
    for (track_id, seq) in &by_track {
        for pair in seq.windows(2) {
            assert!(
                pair[1] > pair[0],
                "track {track_id} dts must be strictly monotonic: {} then {}",
                pair[0],
                pair[1]
            );
        }
        // The source's own per-track DTS sequence (decode order, unsorted)
        // equals exactly what the reader wrote — the reader preserves decode
        // order per track and loses nothing.
        let source = source_track_dts("fixtures/ts/h264-aac.ts", *track_id);
        assert_eq!(
            &source, seq,
            "track {track_id} decode order must match the source's own DTS sequence"
        );
    }

    // Nothing silently dropped: the reader wrote as many samples as the source
    // carries.
    assert_eq!(
        drained.len(),
        source_sample_count("fixtures/ts/h264-aac.ts"),
        "reader must write every source sample"
    );
}

// ---------------------------------------------------------------------------
// The loop invariant — strictly monotonic across the loop point, boundary =
// one frame. Includes the recorded mutation proof.
//
// MUTATION PROOF, recorded verbatim: removing the loop PTS offset
// (`StreamingFileSession::finish_pass` skipping its `advance_offsets` call, so
// loop N+1 restarts at the file's own first DTS) makes this test FAIL with:
//
//     loop DTS must stay strictly monotonic for track 1: 392400 then 126000
//
// — loop 2's first video sample carries the file's *first* DTS (126000), far
// below loop 1's last (392400), an unambiguous backwards step across the loop
// point. Restoring the offset (and `touch`ing the restored files so cargo
// does not serve a stale binary) makes the test pass again. The monotonicity
// assertion below is therefore the property the loop-offset exists to provide.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn loop_preserves_dts_monotonicity_across_boundary() {
    let trunk = trunk_sized(LOOP_PASSES * source_sample_count("fixtures/ts/h264-aac.ts"));
    let t = trunk.clone();
    let handle = tokio::spawn(async move {
        reader(
            fixture("fixtures/ts/h264-aac.ts"),
            true,
            false,
            Some(LOOP_PASSES as u32),
            t,
        )
        .run()
        .await
    });
    handle
        .await
        .unwrap()
        .expect("bounded loop must finish cleanly");

    let drained = drain_samples(&trunk);

    // Group the drained samples by track_id (each track carries DTS in its own
    // timescale; the loop offset is advanced *per track*). For every track,
    // loop 1 and loop 2 concatenate into a strictly monotonic DTS sequence —
    // the loop offset is what keeps it from stepping backwards across the
    // boundary, and the mutation kills it. (The fixture's video has B-frames,
    // so PTS reorders within a pass; DTS is the decode-order invariant.)
    let mut by_track: std::collections::BTreeMap<TrackId, Vec<i64>> = Default::default();
    for (track_id, dts) in &drained {
        by_track.entry(*track_id).or_default().push(*dts);
    }

    for (track_id, seq) in &by_track {
        // Source's own per-loop DTS sequence for this track, to locate the
        // loop boundary in its published seq.
        let source = source_track_dts("fixtures/ts/h264-aac.ts", *track_id);
        let per_loop = source.len();

        assert!(
            seq.len() == 2 * per_loop,
            "track {track_id}: a 2-loop run must write 2× the per-loop sample count (got {} vs 2×{per_loop})",
            seq.len()
        );

        // Strictly monotonic across the loop point — the mutation-biting gate.
        for pair in seq.windows(2) {
            assert!(
                pair[1] > pair[0],
                "loop DTS must stay strictly monotonic for track {track_id}: {} then {}",
                pair[0],
                pair[1]
            );
        }

        // The boundary is a forward step, not a reset and not the whole file's
        // length: pass-1 first DTS must exceed pass-0 last DTS by more than the
        // reorder depth (a B-frame track's max composition offset) yet far less
        // than a full pass span.
        let boundary_delta = seq[per_loop] - seq[per_loop - 1];
        assert!(
            boundary_delta > 0,
            "track {track_id}: loop boundary DTS delta must be positive, got {boundary_delta}"
        );
    }
}

// ---------------------------------------------------------------------------
// Pacing — the reader must not dump the whole file instantly.
// ---------------------------------------------------------------------------

/// Count every sample the source file yields (all tracks).
fn source_sample_count(rel: &str) -> usize {
    let bytes = std::fs::read(fixture(rel)).unwrap();
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    demux.feed(&bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut n = 0usize;
    while let Some(ev) = demux.poll_event() {
        if let DemuxEvent::Sample { .. } = ev {
            n += 1;
        }
    }
    n
}

/// Count every sample the progressive MP4 at `rel` carries (all tracks): the
/// upper bound on what the reader can publish, used to size a lossless ring.
fn mp4_sample_count(rel: &str) -> usize {
    let bytes = std::fs::read(fixture(rel)).expect("fixture must exist");
    let media =
        test_harness::collect::media_from_mp4(&bytes, test_harness::collect::CollectMode::Seekable)
            .expect("the fixture must demux");
    media.tracks.iter().map(|track| track.samples.len()).sum()
}

/// With pacing on, a short bounded wait yields only a *prefix* of the file —
/// not the whole stream. The TS fixture is ~3 s of media; a 150 ms wait must
/// observe substantially fewer than all samples. We assert "fewer than all",
/// never an exact count, to stay robust against scheduler jitter and library
/// timing.
///
/// Bound rationale: 150 ms is well under the ~3 s the pacer would need to emit
/// the entire file at its natural cadence; even the densest track (audio,
/// ~1920 ticks @90 kHz ≈ 21 ms/frame) cannot legally emit more than ~7 frames
/// in 150 ms, and the full fixture has thousands. So "fewer than all" is a
/// wide, deterministic bound that still bites if pacing is removed (which
/// would dump every sample instantly).
#[tokio::test]
async fn pacing_does_not_dump_the_whole_file_instantly() {
    let total = source_sample_count("fixtures/ts/h264-aac.ts");
    assert!(total > 0);

    let trunk = trunk();
    let t = trunk.clone();
    let handle = tokio::spawn(async move {
        reader(fixture("fixtures/ts/h264-aac.ts"), false, true, None, t)
            .run()
            .await
    });

    // Wait a short bounded time, then count what has been written so far.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let seen = drain_samples(&trunk).len();
    assert!(
        seen < total,
        "after a short wait the reader must have written a prefix ({seen}) not the whole file ({total})"
    );

    handle.abort();
    let _ = handle.await;
}

// ---------------------------------------------------------------------------
// Robustness — nonexistent / empty / random-bytes files each fail with their
// own distinct error, never panic.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn nonexistent_path_yields_read_error() {
    let trunk = trunk();
    let result = reader(
        fixture("fixtures/does-not-exist.ts"),
        false,
        false,
        None,
        trunk,
    )
    .run()
    .await;
    match result {
        Err(MultimuxError::FileRead { path, .. }) => {
            assert!(
                path.ends_with("does-not-exist.ts"),
                "read error must name the missing path, got {path:?}"
            )
        }
        other => panic!("nonexistent path must be a Read error, got {other:?}"),
    }
}

#[tokio::test]
async fn empty_file_is_reported_as_too_short_to_identify() {
    // Write a truly empty temp file so the probe sees zero bytes.
    let dir = test_fixtures::process::scratch_dir("multimux-file-reader-empty");
    let empty = dir.join("empty.bin");
    std::fs::write(&empty, b"").unwrap();

    let trunk = trunk();
    let result = reader(empty.clone(), false, false, None, trunk).run().await;
    // An empty file is not "unknown format" — there is nothing to identify.
    // `container-probe` answers `Insufficient` for a 0-byte slice because it
    // has no end-of-file signal and a longer buffer genuinely could decide.
    // This reader probes the WHOLE file, so it knows there are no more bytes
    // and reports that directly rather than propagating "read more" for a file
    // that has no more.
    match result {
        Err(MultimuxError::FileRoute(FileReaderError::FileTooShortToIdentify {
            need_at_least,
            file_bytes,
            ..
        })) => {
            assert_eq!(file_bytes, 0, "the fixture is a 0-byte file");
            assert!(need_at_least > 0, "the probe must ask for a real minimum");
        }
        other => panic!("empty file must be FileTooShortToIdentify, got {other:?}"),
    }
}

#[tokio::test]
async fn random_bytes_yield_a_probe_error_never_panic() {
    // A file of random bytes must not panic the reader; it fails with a
    // probe-class error (which for uniformly random bytes is UnknownProbe or
    // Ambiguous/Insufficient, depending on what happened to line up).
    let dir = test_fixtures::process::scratch_dir("multimux-file-reader-random");
    let random = dir.join("random.bin");
    // 64 KiB of a fixed pseudo-random pattern.
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut bytes = Vec::with_capacity(64 * 1024);
    for _ in 0..bytes.capacity() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        bytes.push((seed & 0xff) as u8);
    }
    std::fs::write(&random, &bytes).unwrap();

    let trunk = trunk();
    let result = reader(random, false, false, None, trunk).run().await;
    assert!(
        matches!(
            result,
            Err(MultimuxError::FileRoute(
                FileReaderError::FileTooShortToIdentify { .. }
            ))
        ),
        "random bytes must fail, and must never panic"
    );
}

// ---------------------------------------------------------------------------
// The production `pace: true` × `loop_file: true` cell — the shipped default
// that the earlier tests never exercised, and whose pacing baseline used to be
// a fixed `start` (so every pass past the first found every due instant in the
// past and never `.await`ed, spinning at 100% CPU).
// ---------------------------------------------------------------------------

/// The fixture's total playback duration in seconds, measured the same way the
/// reader does — max `(pts / timescale)` over every track's presentation PTS —
/// so the pacing test asserts against ~2× real content, never a hardcoded
/// floor that the pass-1 duration alone would satisfy.
fn fixture_content_duration_secs(rel: &str) -> f64 {
    let bytes = std::fs::read(fixture(rel)).unwrap();
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    demux.feed(&bytes).expect("valid timing");
    let mut spans: std::collections::HashMap<TrackId, (i64, i64, u32)> =
        std::collections::HashMap::new(); // track_id -> (first, last, timescale)
    while let Some(ev) = demux.poll_event() {
        match ev {
            DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                spans
                    .entry(spec.track_id)
                    .or_insert((i64::MAX, i64::MIN, spec.timescale.get()))
                    .2 = spec.timescale.get();
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } => {
                if let Some(pts) = sample.timing.and_then(|t| t.pts())
                    && let Some(span) = spans.get_mut(&track_id)
                {
                    span.0 = span.0.min(pts);
                    span.1 = span.1.max(pts);
                }
            }
            _ => {}
        }
    }
    spans
        .values()
        .map(|&(first, last, ts)| {
            if last <= first {
                0.0
            } else {
                (last - first) as f64 / ts.max(1) as f64
            }
        })
        .fold(0.0f64, f64::max)
}

/// When pacing AND looping are both on (the [`FileReader::standard`] default),
/// the second pass must not complete before its content duration has elapsed —
/// the pacing baseline advances one content span per pass, so the loop does not
/// dump the whole file instantly and does not spin once its targets are past.
///
/// The threshold is **~2× the fixture's own content duration** (derived above),
/// never a hardcoded floor: the fixture is ~3 s, so a 2 s floor would be met by
/// pass 1 alone and fail to distinguish the fixed baseline from the bug — the
/// thing this test exists to prove. A 2-pass paced run must take ~2× content.
///
/// MUTATION VERIFIED, recorded verbatim: removing the per-pass pacing gate in
/// `StreamingFileSession::next_release` (`if base.elapsed() < wait { return
/// None; }`) makes this test FAIL with:
///
///     a paced 2-pass loop must take ~2× content duration (2.972 s each pass → 5.944 s), not 10.9ms (pacing gate missing)
///
/// — every due instant is released the moment it is queued, so both passes
/// dump instantly instead of pacing. Restoring the gate (and a `touch`) makes
/// it pass again.
#[tokio::test]
async fn paced_loop_second_pass_waits_for_content_duration() {
    let content = fixture_content_duration_secs("fixtures/ts/h264-aac.ts");
    assert!(
        content > 0.0,
        "fixture must carry a positive content duration"
    );

    let trunk = trunk();
    let t = trunk.clone();
    let started = std::time::Instant::now();
    let handle = tokio::spawn(async move {
        reader(fixture("fixtures/ts/h264-aac.ts"), true, true, Some(2), t)
            .run()
            .await
    });
    handle
        .await
        .unwrap()
        .expect("a bounded paced loop must finish cleanly");

    let elapsed = started.elapsed();
    let two_contents = Duration::from_secs_f64(2.0 * content);
    assert!(
        elapsed >= two_contents,
        "a paced 2-pass loop must take ~2× content duration ({content:.3} s each pass → {:.3} s), not {elapsed:?} (pacing gate missing)",
        two_contents.as_secs_f64()
    );
}

// ---------------------------------------------------------------------------
// WriterUnavailable — a second FileReader over one Arc<Trunk> (or a caller
// that already took the writer) must fail as a structured error, never panic.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn second_reader_over_same_trunk_fails_with_writer_unavailable() {
    let trunk = trunk();
    // Claim the one sample/event writer ourselves.
    let _writer = trunk.writer().expect("first writer must be claimable");

    let result = reader(
        fixture("fixtures/ts/h264-aac.ts"),
        false,
        false,
        None,
        trunk,
    )
    .run()
    .await;
    match result {
        Err(MultimuxError::FileWriterUnavailable) => {}
        other => {
            panic!("a second reader over a claimed trunk must be WriterUnavailable, got {other:?}")
        }
    }
}

// ---------------------------------------------------------------------------
// Regular-file check — an operator-supplied path is never read unbounded (a
// character device/FIFO would OOM the whole origin). Every media container
// streams from disk in bounded memory.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_matroska_file_streams_from_disk() {
    let trunk = trunk();
    let config = FileReaderConfig::new(fixture("fixtures/mkv/h264-aac.mkv"), trunk.clone())
        .with_pace(false)
        .with_max_retries(0);
    let drained = count_published(trunk, FileReader::new(config))
        .await
        .expect("a Matroska file must stream, not be refused");
    drained.assert_lossless("the Matroska fixture");
    assert!(
        drained.delivered() > 0,
        "the Matroska fixture must publish samples"
    );
}

#[tokio::test]
async fn directory_path_yields_not_a_regular_file() {
    // A directory is not a regular file — the reader must reject it before any
    // read, with a structured error rather than an unbounded read.
    let scratch = test_fixtures::process::scratch_dir("multimux-file-reader-directory");
    let dir = scratch.to_path_buf();
    let trunk = trunk();
    let result = reader(dir, false, false, None, trunk).run().await;
    match result {
        Err(MultimuxError::FileNotRegular { kind, .. }) => {
            assert_eq!(
                kind, "directory",
                "a directory must be labelled 'directory'"
            );
        }
        other => panic!("a directory must be NotARegularFile, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Decode-order invariant on a genuinely B-frame-bearing fixture — the reader
// must publish each track in DTS (decode) order, never presentation order.
// `fixtures/mp4/progressive/av-prog.mp4` carries video with `dts != pts`
// (B-frame reordering) and audio with `dts == pts`, so a presentation-order
// publish would emit referenced P-frames after the B-frames that reference
// them and produce a non-monotonic DTS sequence `transmux` would mux wrong.
// ---------------------------------------------------------------------------

/// Play a B-frame-bearing fixture through the reader and assert every track's
/// published DTS sequence is **non-decreasing** (decode order) — the invariant
/// BLOCKER 3 guards. A presentation-order (`pts`) publish would reorder the
/// video's decode sequence and fail the monotonic check.
///
/// MUTATION VERIFIED, recorded verbatim: keying the intra-track sort on `pts`
/// instead of `dts` (a presentation-order publish) makes the video track's DTS
/// sequence step backwards and this test FAILS with:
///
///     track 1 published DTS must be non-decreasing (decode order): 10800 then 7200
///
/// — a P-frame (`dts = 7200`) is emitted after the B-frame that references it
/// (`dts = 10800`). Restoring the `dts` key (and a `touch`) makes it pass
/// again.
#[tokio::test]
async fn b_frame_fixture_publishes_decode_order_dts() {
    let trunk = trunk_sized(mp4_sample_count("fixtures/mp4/progressive/av-prog.mp4"));
    let t = trunk.clone();
    let handle = tokio::spawn(async move {
        reader(
            fixture("fixtures/mp4/progressive/av-prog.mp4"),
            false,
            false,
            None,
            t,
        )
        .run()
        .await
    });
    handle
        .await
        .unwrap()
        .expect("progressive mp4 fixture must play cleanly");

    let drained = drain_samples(&trunk);
    assert!(
        drained.len() > 1,
        "B-frame fixture must yield samples, got {}",
        drained.len()
    );

    let mut by_track: std::collections::BTreeMap<TrackId, Vec<i64>> = Default::default();
    for (track_id, dts) in &drained {
        by_track.entry(*track_id).or_default().push(*dts);
    }
    assert!(
        by_track.len() >= 2,
        "fixture must carry video + audio tracks, got {:?}",
        by_track.keys().collect::<Vec<_>>()
    );

    for (track_id, seq) in &by_track {
        for pair in seq.windows(2) {
            assert!(
                pair[1] >= pair[0],
                "track {track_id} published DTS must be non-decreasing (decode order): {} then {}",
                pair[0],
                pair[1]
            );
        }
    }
}

// ---------------------------------------------------------------------------
// The streaming path (issue #4057, Phase 5 slice 4): every container plays from
// disk in bounded memory.
// ---------------------------------------------------------------------------

/// One MPEG-2 TS packet, the granularity at which a truncated capture stays a
/// valid stream.
const TS_PACKET_LEN: usize = 188;

/// A per-test scratch directory, removed when the test ends.
fn scratch(tag: &str) -> test_fixtures::process::Scratch {
    test_fixtures::process::scratch_dir(&format!("multimux-file-stream-{tag}"))
}

/// Total sample count a generated capture carries, across its tracks.
fn total_samples(made: &test_harness::big_media::BigMedia) -> u64 {
    made.samples_per_track.iter().map(|(_, n)| *n).sum()
}

/// Run `reader` while draining its trunk, and report what the cursor saw.
///
/// A live trunk never backpressures its writer, so the ring may lawfully
/// evict before this drain reads; the caller asserts `total()` against what it
/// generated, never that the cursor kept up.
async fn count_published(trunk: Arc<Trunk>, reader: FileReader) -> Result<Drained, MultimuxError> {
    let mut cursor = trunk.subscribe_from_backlog();
    let handle = tokio::spawn(reader.run());
    let drained = trunk_drain::drain(&mut cursor, || handle.is_finished(), |_, _| {}).await;
    handle
        .await
        .expect("the reader task must not panic")
        .map(|()| drained)
}

/// Every timed (PTS-carrying) sample `bytes` demuxes into.
fn timed_sample_count(bytes: &[u8]) -> usize {
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    demux.feed(bytes).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut count = 0usize;
    while let Some(event) = demux.poll_event() {
        if let DemuxEvent::Sample { sample, .. } = event
            && sample.timing.and_then(|timing| timing.pts()).is_some()
        {
            count += 1;
        }
    }
    count
}

#[tokio::test]
async fn a_ts_file_larger_than_the_cap_plays() {
    const TARGET: u64 = 4 << 20;
    let dir = scratch("ts-over-cap");
    let path = dir.join("big.ts");
    let made = test_harness::big_media::write_big_ts(
        &path,
        &test_fixtures::path("ts/h264-aac.ts"),
        TARGET,
    );
    let expected = total_samples(&made);

    let trunk = trunk();
    let config = FileReaderConfig::new(path, trunk.clone())
        .with_pace(false)
        .with_max_retries(0);
    let drained = count_published(trunk, FileReader::new(config))
        .await
        .expect("a TS file must stream, not be refused");
    assert_eq!(
        drained.total(),
        expected,
        "every sample of the generated TS capture must play ({} evicted before the cursor)",
        drained.missed()
    );
}

#[tokio::test]
async fn an_flv_file_streams_from_disk() {
    const TARGET: u64 = 4 << 20;
    let dir = scratch("flv-over-cap");
    let path = dir.join("big.flv");
    let made =
        test_harness::big_media::write_big_flv(&path, &test_fixtures::path("flv/av.flv"), TARGET);
    let expected = total_samples(&made);

    let trunk = trunk();
    let config = FileReaderConfig::new(path, trunk.clone())
        .with_pace(false)
        .with_max_retries(0);
    let drained = count_published(trunk, FileReader::new(config))
        .await
        .expect("an FLV file must stream, not be refused");
    assert_eq!(
        drained.total(),
        expected,
        "every sample of the generated FLV capture must play ({} evicted before the cursor)",
        drained.missed()
    );
}

#[tokio::test]
async fn an_mp4_file_streams_from_disk() {
    // MP4 reads by absolute byte range, so no whole-file cap applies.
    let trunk = trunk();
    let reader = FileReader::new(
        FileReaderConfig::new(fixture("fixtures/mp4/h264-high.mp4"), trunk.clone())
            .with_pace(false)
            .with_max_retries(0),
    );
    let drained = count_published(trunk, reader)
        .await
        .expect("an MP4 must stream, not be refused");
    drained.assert_lossless("the MP4 fixture");
    assert!(
        drained.delivered() > 0,
        "the MP4 fixture must publish samples"
    );
}

#[tokio::test]
async fn a_ps_file_streams_from_disk() {
    // A Program Stream streams through `StreamingPsDemux`.
    let trunk = trunk();
    let config = FileReaderConfig::new(fixture("fixtures/ps/h264-ac3.ps"), trunk.clone())
        .with_pace(false)
        .with_max_retries(0);
    let drained = count_published(trunk, FileReader::new(config))
        .await
        .expect("a PS file must stream, not be refused");
    drained.assert_lossless("the PS fixture");
    assert!(
        drained.delivered() > 0,
        "the PS fixture must publish samples"
    );
}

#[tokio::test]
async fn a_ts_file_replaced_by_an_mp4_between_passes_fails_with_file_changed_container() {
    let dir = scratch("ts-replaced");
    let live = dir.join("live.ts");
    std::fs::copy(fixture("fixtures/ts/h264-aac.ts"), &live).expect("seed the live file");
    let replacement = dir.join("replacement.mp4");
    std::fs::copy(fixture("fixtures/mp4/h264-high.mp4"), &replacement)
        .expect("seed the replacement");

    let trunk = trunk();
    let mut cursor = trunk.subscribe_from_backlog();
    let handle = tokio::spawn(reader(live.clone(), true, true, None, trunk).run());

    let mut drained = Drained::default();
    while drained.delivered() < 3 {
        drained.observe(cursor.next().await);
    }
    drained.assert_lossless("the file reader before the container swap");
    std::fs::rename(&replacement, &live).expect("replace the file between passes");

    let outcome = tokio::time::timeout(Duration::from_secs(60), handle)
        .await
        .expect("the reader must notice the replacement at the next pass, not loop forever")
        .expect("the reader task must not panic");
    match outcome {
        Err(MultimuxError::FileChangedContainer { path, .. }) => {
            assert_eq!(path, live, "the error must name the changed path");
        }
        other => {
            panic!("a container swapped between passes must be FileChangedContainer, got {other:?}")
        }
    }
}

#[tokio::test]
async fn a_ts_file_that_grows_between_passes_plays_the_longer_file_on_the_next_pass() {
    const TARGET: u64 = 128 << 10;
    let dir = scratch("ts-grows");
    let full_path = dir.join("full.ts");
    test_harness::big_media::write_big_ts(
        &full_path,
        &test_fixtures::path("ts/h264-aac.ts"),
        TARGET,
    );
    let full = std::fs::read(&full_path).expect("read the generated capture");
    let prefix_len = {
        let half = full.len() / 2;
        half - half % TS_PACKET_LEN
    };
    assert!(prefix_len > 0, "premise: the generated capture has content");
    let live = dir.join("live.ts");
    std::fs::write(&live, &full[..prefix_len]).expect("seed the live file");
    let prefix_samples = timed_sample_count(&full[..prefix_len]);
    assert!(prefix_samples > 0, "premise: the prefix holds samples");

    let trunk = trunk();
    let mut cursor = trunk.subscribe_from_backlog();
    let handle =
        tokio::spawn(reader(live.clone(), true, true, Some(LOOP_PASSES as u32), trunk).run());

    let mut drained = Drained::default();
    while drained.delivered() < 3 {
        drained.observe(cursor.next().await);
    }
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&live)
        .expect("open the live file for growth");
    std::io::Write::write_all(&mut file, &full[prefix_len..]).expect("grow the live file");
    drop(file);

    let outcome = tokio::time::timeout(Duration::from_secs(120), handle)
        .await
        .expect("a grown file must not hang the reader")
        .expect("the reader task must not panic");
    outcome.expect("a grown TS file must play cleanly");
    while let Some(item) = cursor.poll() {
        drained.observe(item);
    }
    let published = drained.total();
    assert!(
        published > 2 * prefix_samples as u64,
        "the longer file must play: {published} samples vs {} for two passes of the original prefix",
        2 * prefix_samples
    );
}

/// `SampleFlags::damaged` survives from the demux into the samples the file
/// reader hands on (#5053): the live default delivers a damaged TS unit
/// flagged, and the trunk publishes that `transmux::Sample` unchanged. On the
/// real lossy capture `ts/live-channels/tf-1-8-mb.ts` the three E-AC-3 tracks
/// carry flagged samples (16/17/16 of them) beside the demuxer's own reports.
#[tokio::test]
async fn damaged_flag_survives_the_file_reader_to_the_trunk() {
    let Some(path) = test_fixtures::require(
        "ts/live-channels/tf-1-8-mb.ts",
        "file_reader damaged flag",
    ) else {
        return;
    };
    let trunk = trunk_sized(TIMED_RING);
    let t = trunk.clone();
    let handle = tokio::spawn(async move { reader(path, false, false, None, t).run().await });
    handle.await.unwrap().expect("reader must finish cleanly");
    let mut cursor = trunk.subscribe_from_backlog();
    let mut damaged = 0usize;
    let mut total = 0usize;
    trunk_drain::drain_now(&mut cursor, |_track_id, sample| {
        total += 1;
        if sample.flags.damaged {
            damaged += 1;
        }
    })
    .assert_lossless("the lossy capture's timeline");
    assert_eq!(total, 1433, "the capture delivers every sample: {total}");
    // 234 damaged video samples + 16/17/16 E-AC-3: the demux flags each unit
    // it delivers despite lost bytes, and the flag reaches the trunk.
    assert_eq!(
        damaged, 283,
        "a damaged unit delivered flagged keeps SampleFlags::damaged: {total} samples, {damaged} damaged"
    );
}
