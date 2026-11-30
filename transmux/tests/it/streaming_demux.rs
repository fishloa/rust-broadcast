//! `StreamingTsDemux` gate (issue #555): chunk-boundary equivalence against
//! the batch `TsDemux`, event-surface coverage, bounded-memory eager polling,
//! and `finish()` trailing-flush semantics.
//!
//! Every fixture here is a real, committed broadcast capture (never
//! hand-built bytes): `fixtures/ts/h264-aac.ts`, `fixtures/ts/dolby/*.ts`
//! (AC-3/E-AC-3), `fixtures/ts/m6-single.ts` (real DVB mux — subtitle/
//! teletext data tracks, zero PCRs, one codec PID with no packets in this
//! excerpt), and `fixtures/ts/france-pcr-discontinuity.ts` (a genuine PCR
//! discontinuity). `m6-single.ts` lives in `fixtures/ts/` (not
//! `fixtures/ts/`) in this checkout — `transmux/tests/it/ir_timing.rs`
//! already reads it from that path.

use broadcast_core::timescale::Timescale;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::Pcr;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use test_harness::collect::{Collected as Media, CollectedTrack as Track};
use transmux::TrackId;
use transmux::media::PcrSample;
use transmux::pipeline::{CodecConfig, TrackSpec};
use transmux::ts_demux::{DemuxEvent, StreamingTsDemux};

fn timescale(value: u32) -> Timescale {
    Timescale::try_new(value).expect("a non-zero timescale")
}

// ── Fixture loading ─────────────────────────────────────────────────────────

fn fixtures_ts_dir() -> PathBuf {
    test_fixtures::path("ts")
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn dolby_files() -> Vec<PathBuf> {
    let dir = fixtures_ts_dir().join("dolby");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("ts"))
        .collect();
    files.sort();
    assert!(
        !files.is_empty(),
        "fixtures/ts/dolby must contain at least one .ts file"
    );
    files
}

fn equivalence_fixture_files() -> Vec<PathBuf> {
    let mut files = vec![
        fixtures_ts_dir().join("h264-aac.ts"),
        fixtures_ts_dir().join("m6-single.ts"),
        fixtures_ts_dir().join("france-pcr-discontinuity.ts"),
    ];
    files.extend(dolby_files());
    files
}

// ── Fold a StreamingTsDemux event stream into a Media (mirrors TsDemux::demux) ─

fn assemble(mut demux: StreamingTsDemux) -> Media {
    let mut tracks: Vec<Track> = Vec::new();
    let mut index_by_id: BTreeMap<TrackId, usize> = BTreeMap::new();
    let mut pcr_samples: Vec<PcrSample> = Vec::new();
    while let Some(event) = demux.poll_event() {
        match event {
            DemuxEvent::TrackAdded(spec) => {
                index_by_id.insert(spec.track_id, tracks.len());
                tracks.push(Track::new(spec, Vec::new()));
            }
            DemuxEvent::TrackUpdated(spec) => {
                if let Some(&i) = index_by_id.get(&spec.track_id) {
                    tracks[i].spec = spec;
                }
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } => {
                if let Some(&i) = index_by_id.get(&track_id) {
                    let track = &mut tracks[i];
                    // `Track::start_decode_time` is no longer carried by
                    // `TrackAdded` (issue #774 reshape) — it is exactly the
                    // first sample's own `dts` (media plane step 2c
                    // invariant), so derive it here instead, matching
                    // `TsDemux::demux`'s own oracle derivation.
                    if track.samples.is_empty()
                        && let Some(dts) = sample.timing.and_then(|t| t.dts())
                    {
                        track.start_decode_time = dts as u64;
                    }
                    track.samples.push(sample);
                }
            }
            DemuxEvent::ClockReference {
                ticks,
                discontinuous,
                provenance,
                ..
            } => {
                // The event carries the 27 MHz ticks only, so the mirror
                // rebuilds the `Pcr` from them (the fixtures carry no
                // off-clock extension).
                let wire = Pcr::from_27mhz(ticks)
                    .unwrap_or_else(|e| panic!("clock reference {ticks} is not a PCR: {e}"));
                pcr_samples.push(PcrSample::new(
                    wire,
                    provenance.pid.unwrap_or(Pid::from_const(0)),
                    provenance.packet_index.unwrap_or(0),
                    discontinuous,
                ));
            }
            DemuxEvent::Discontinuity { .. } => {}
            _ => {}
        }
    }
    Media::new(tracks, timescale(90_000)).with_pcr(pcr_samples)
}

fn feed_in_chunks(data: &[u8], chunk_size: usize) -> Media {
    let mut demux =
        StreamingTsDemux::new(test_harness::collect::ts_limits()).with_strict_pmt_order();
    for chunk in data.chunks(chunk_size.max(1)) {
        demux.feed(chunk).expect("valid timing");
    }
    demux.finish().expect("valid timing");
    assemble(demux)
}

/// Deep-equality assertion between two `Media` values built via different
/// paths. `pcr` compares via `PcrSample`'s own `PartialEq`; everything else
/// (tracks/samples/codec configs/absolute dts+pts/durations) compares
/// via the complete `Debug` dump of `Media::tracks` — every nested type here
/// (`Sample`, `TrackSpec`, `CodecConfig` and its box types) is derived-Debug
/// plain data, so any byte, timestamp, or config divergence between the two
/// paths surfaces as a string mismatch. `Media`/`Track`/`Sample` do not
/// implement `PartialEq` themselves (only their leaf field types do), so this
/// is the practical whole-value equality check available from outside the
/// crate's own internals.
fn assert_media_eq(label: &str, chunked: &Media, oracle: &Media) {
    assert_eq!(
        chunked.movie_timescale, oracle.movie_timescale,
        "{label}: movie_timescale"
    );
    assert_eq!(chunked.pcr, oracle.pcr, "{label}: pcr timeline");
    assert_eq!(
        chunked.tracks.len(),
        oracle.tracks.len(),
        "{label}: track count"
    );
    let chunked_dump = format!("{:#?}", chunked.tracks);
    let oracle_dump = format!("{:#?}", oracle.tracks);
    assert_eq!(
        chunked_dump, oracle_dump,
        "{label}: tracks differ (full Debug dump — see the diff above)"
    );
}

const CHUNK_SIZES: [usize; 8] = [1, 7, 100, 187, 188, 189, 1024, 65536];

/// Test 1 (headline gate) — for every fixture, for every chunk size, feeding
/// the file through `StreamingTsDemux` in that chunk size must reconstruct a
/// `Media` byte-identical (all tracks, all sample bytes, all absolute dts/pts
/// values, all pcr entries) to the one-shot batch `TsDemux::demux()` result.
/// Chunk size 1 (byte-at-a-time) is included.
#[test]
fn chunk_boundary_equivalence_matches_batch() {
    for path in equivalence_fixture_files() {
        let data = read(&path);
        assert_eq!(
            data.len() % 188,
            0,
            "{}: must be whole 188-byte TS packets",
            path.display()
        );
        let oracle: Media = test_harness::collect::media_from_ts(&data)
            .unwrap_or_else(|e| panic!("{}: batch demux: {e}", path.display()));

        for &size in &CHUNK_SIZES {
            let chunked = feed_in_chunks(&data, size);
            assert_media_eq(
                &format!("{} @ chunk_size={size}", path.display()),
                &chunked,
                &oracle,
            );
        }
    }
}

// ── Test 2 — event-surface coverage ──────────────────────────────────────────

#[test]
fn m6_single_track_added_covers_every_live_pid_incl_data_tracks() {
    let data = read(&fixtures_ts_dir().join("m6-single.ts"));

    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    demux.feed(&data).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut added: Vec<TrackSpec> = Vec::new();
    while let Some(event) = demux.poll_event() {
        if let DemuxEvent::TrackAdded(spec) = event {
            added.push(spec);
        }
    }

    assert!(
        !added.is_empty(),
        "m6-single.ts must produce at least one TrackAdded event"
    );
    assert!(
        added
            .iter()
            .any(|t| matches!(t.config, CodecConfig::Data { .. })),
        "TrackAdded must cover at least one opaque Data (stream_type 0x06) track"
    );

    // Every track the batch wrapper (built on the very same engine) settles
    // on must have had exactly one corresponding TrackAdded fire.
    let batch: Media =
        test_harness::collect::media_from_ts(&data).expect("batch demux of m6-single.ts");
    assert_eq!(
        added.len(),
        batch.tracks.len(),
        "TrackAdded count must equal the final track count"
    );
}

#[test]
fn france_discontinuity_fixture_fires_discontinuity_event() {
    let data = read(&fixtures_ts_dir().join("france-pcr-discontinuity.ts"));

    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    demux.feed(&data).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut saw_discontinuity = false;
    while let Some(event) = demux.poll_event() {
        if matches!(event, DemuxEvent::Discontinuity { .. }) {
            saw_discontinuity = true;
        }
    }
    assert!(
        saw_discontinuity,
        "france-pcr-discontinuity.ts must produce at least one Discontinuity event"
    );
}

#[test]
fn h264_aac_pcr_event_count_matches_batch_media_pcr_len() {
    let data = read(&fixtures_ts_dir().join("h264-aac.ts"));
    let batch: Media =
        test_harness::collect::media_from_ts(&data).expect("batch demux of h264-aac.ts");
    assert!(!batch.pcr.is_empty(), "h264-aac.ts must carry PCR");

    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    demux.feed(&data).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut pcr_events = 0usize;
    while let Some(event) = demux.poll_event() {
        if matches!(event, DemuxEvent::ClockReference { .. }) {
            pcr_events += 1;
        }
    }
    assert_eq!(
        pcr_events,
        batch.pcr.len(),
        "Pcr event count must equal batch Media.pcr.len()"
    );
}

// ── Test 3 — bounded-memory smoke: eager polling across a doubled input ─────

/// Feed `h264-aac.ts` twice back-to-back (188-byte chunks), draining events
/// after *every* `feed()` call (not just at the end). Continuity across the
/// concatenation seam is not required to be seamless (a fresh PAT/PMT/PES
/// cycle restarts mid-stream) — only that no `Sample` event is lost when the
/// caller polls eagerly, and that memory does not require draining solely at
/// `finish()`: total sample count must be exactly 2x a single pass.
#[test]
fn bounded_memory_smoke_double_feed_eager_poll() {
    let data = read(&fixtures_ts_dir().join("h264-aac.ts"));
    let mut doubled = data.clone();
    doubled.extend_from_slice(&data);
    assert_eq!(doubled.len() % 188, 0);

    let single: Media =
        test_harness::collect::media_from_ts(&data).expect("single-pass batch demux");
    let single_sample_count: usize = single.tracks.iter().map(|t| t.samples.len()).sum();
    assert!(single_sample_count > 0, "single pass must yield samples");

    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let mut sample_count = 0usize;
    for chunk in doubled.chunks(188) {
        demux.feed(chunk).expect("valid timing");
        while let Some(event) = demux.poll_event() {
            if matches!(event, DemuxEvent::Sample { .. }) {
                sample_count += 1;
            }
        }
    }
    demux.finish().expect("valid timing");
    while let Some(event) = demux.poll_event() {
        if matches!(event, DemuxEvent::Sample { .. }) {
            sample_count += 1;
        }
    }

    assert_eq!(
        sample_count,
        single_sample_count * 2,
        "doubled input, eagerly polled after every feed() call, must yield exactly 2x the samples"
    );
}

// ── Test 4 — finish() flushes the trailing partial access unit ─────────────

/// Truncate `h264-aac.ts` short of EOF (dropping the tail so a live track's
/// one-behind pending sample is never resolved by a following access unit)
/// and assert: before `finish()`, strictly fewer samples than the full
/// (finish()-included) demux of that same truncated input; after `finish()`,
/// exactly the remainder — i.e. the trailing partial access unit appears
/// only once `finish()` is called.
#[test]
fn finish_flushes_trailing_partial_access_unit_only_at_finish() {
    let data = read(&fixtures_ts_dir().join("h264-aac.ts"));
    let truncate_at = data.len() - (5 * 188);
    let truncated = data[..truncate_at].to_vec();
    assert_eq!(truncated.len() % 188, 0);

    // Oracle: the batch wrapper always calls finish() internally, so this is
    // "what a fully-flushed demux of this exact truncated input looks like".
    let oracle: Media =
        test_harness::collect::media_from_ts(&truncated).expect("batch demux of truncated input");
    let oracle_total: usize = oracle.tracks.iter().map(|t| t.samples.len()).sum();
    assert!(oracle_total > 0, "truncated input must still yield samples");

    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    demux.feed(&truncated).expect("valid timing");
    let mut before_count = 0usize;
    while let Some(event) = demux.poll_event() {
        if matches!(event, DemuxEvent::Sample { .. }) {
            before_count += 1;
        }
    }
    assert!(
        before_count < oracle_total,
        "before finish(), the trailing partial access unit must NOT yet be emitted \
         (before={before_count}, full-oracle-total={oracle_total})"
    );

    demux.finish().expect("valid timing");
    let mut after_count = 0usize;
    while let Some(event) = demux.poll_event() {
        if matches!(event, DemuxEvent::Sample { .. }) {
            after_count += 1;
        }
    }
    assert!(
        after_count > 0,
        "finish() must flush at least one trailing sample"
    );
    assert_eq!(
        before_count + after_count,
        oracle_total,
        "finish() must flush exactly the remaining trailing samples, no more, no less"
    );
}
