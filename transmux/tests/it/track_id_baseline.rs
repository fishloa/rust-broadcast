//! Real-data gate for the typed-id migration (#1159): demuxes every committed
//! fixture (and, when present, every real capture of the private corpus up to 40 MB) and
//! compares the per-track `track_id` values and sample counts with
//! `golden/mp4/track-ids.txt`, which was captured when `track_id` was a bare
//! `u32`. A `TrackId` newtype must render and number identically.
//!
//! Intentional changes since the capture (each justified; do not re-bless casually):
//! - `fixtures/ts/m6-{single,discontinuity,duplicate}.ts` track 1 `1x7` -> `1x8` (#1255).
//!   Track 1 is PID 0x82, signalled `stream_type 0x06` + DVB Enhanced AC-3
//!   descriptor (0x7A), i.e. E-AC-3 (the PMT of `m6-single.ts`; the other two are
//!   cuts of the same broadcast). The track did not change codec, id or order:
//!   it gains one real E-AC-3 frame (bsid 16, contiguous with the previous
//!   frame's timestamp). A `0B 77` pair inside the payload whose byte 5 reads as
//!   bsid <= 8 used to be parsed as an E-AC-3 header with a garbage length and
//!   swallow that frame; an AC-3-shaped candidate is now judged by its AC-3 CRC
//!   and rejected. Plain AC-3 PIDs (stream_type 0x81 / AC-3 descriptor) are
//!   unaffected (`audio_pes_straddle::sintel_plain_ac3_stays_ac3_*`).
//! - `private/fixtures/suites/tsduck/input/test-013.ts` `(none)` -> `1x31494` and
//!   `private/fixtures/suites/tsduck/reference/test-089/test-089.align-000000.ts` gains a new first track
//!   (`1x102`, every later id +1) since #1326 (#1579). test-013's PMT declares AVC video
//!   0x425, audio 0x426 and teletext 0x428; the capture carries data only on 0x428, and
//!   the absent video head used to hold back every later track until `finish()`, so the
//!   teletext track was never emitted. test-089 `align-000000` opens on an IDR and
//!   carries 1920x1080 H.264 on PID 0x140 (ffprobe agrees), which the 512-AU skip used
//!   to step over and drop; a video head now blocks until it resolves, so it is track 1.
//!   Both are real PMT-declared elementary streams (ISO/IEC 13818-1 Table 2-33,
//!   `elementary_PID`). Both captures are mirrored in `private/fixtures/suites/tsduck/`.
//! - `private/fixtures/ts/france-tnt-uhf32-video-head-6-mb.ts` track 1 `1x63` -> `1x62` and
//!   `private/fixtures/ts/france-tnt-uhf32-video-w30-mb-10-mb.ts` track 8 `8x66` -> `8x65`
//!   (bug audit E). Both are lossy live captures: a continuity-counter gap at the
//!   `payload_unit_start` after a packet that filled its whole payload marks an unbounded PES
//!   that lost its tail, and the truncated access unit is now dropped instead of emitted.
//! - `private/fixtures/ts/france-tnt-uhf32-si-audio.ts` track 6 `6x569` -> `6x108` (issue #1950): track 6 is the H.264 video track in an excerpt made by deleting video packets, so the old 569 "samples" were mostly truncated fragments; PR #1760 drops a video unit whose tail was lost instead of delivering it truncated (lost-tail rule), so the golden value was what was wrong.
//! - `fixtures/ts/m2ts-192.m2ts` `(none)` -> `1x25 2x4` (#3988). The file is 192-byte M2TS, a 4-byte `TP_extra_header` before every 188-byte TS packet (its PROVENANCE records the verified 192/phase-4 lattice), which the resynchroniser could not lock onto, so the fixture demuxed to no track at all. `mpeg_ts::resync::TsResync` now locks at 192 and strips the header; `ffprobe` agrees the file carries H.264 video and AAC audio.
//! - `private/fixtures/suites/tsduck/input/test-059.ts` tracks 11-16 `11x85 12x48 13x60 14x54 15x8 16x7` -> `11x46 12x36 13x36 14x36 15x5 16x4` (audit R9-5): the PAT drops programme 1045 for a stretch, and a programme absent from the PAT is released with its tracks (see `fixtures/golden/mp4/PROVENANCE.md`).
//! - `private/fixtures/suites/tsduck/input/test-002.ts` tracks 8, 14 and 22 each lose one sample (audit R9-4, owner decision #4717): their PMT ES PIDs 85, 5513 and 5840 carry one or two scrambled packets, and a scrambled packet is dropped before any policy can deliver it. The PAT has one version throughout.
//! - `private/fixtures/suites/tsduck/input/test-062.ts` 15 tracks -> 9 (audit R9-4, owner decision #4717): TSDuck counts nine wholly scrambled PIDs (0x100, 0x110, 0x140, 0x160, 0x161, 0x162, 0x170, 0x171, 0x172) in both 0x4800 programmes, and their units now have no clear payload to deliver. The PAT has one version throughout, so no programme was dropped.
//! - `private/fixtures/ts/france-tnt-uhf32-si-audio.ts` gains track 1, `1x97`: AVC 1920x1080 on PID 620 (programme 1542), a PMT-declared stream whose intact units were held before the PMT under the old mixed replay path (#4708). The owner kept the stream (issue #4717). Every later id shifts by one; the old H.264 track 6 drops 108 -> 106 units under the same damaged-unit rule.
//! - Padding `stream_id` 0xBE PES are dropped at demux (#5037): a `padding_stream` PES is stuffing (ISO/IEC 13818-1 §2.4.3.7, Table 2-22), never a data sample. Every changed entry is a Data track: padding-only PIDs announce no track at all and the tracks after them renumber (`france-pcr-discontinuity.ts`, `france-tnt-pcr.ts` lose `13x1 14x1`; `m6-single.ts`/`m6-discontinuity.ts`/`m6-duplicate.ts` 3 goes `3x6 -> 3x1`; `france2.ts` `5x6 6x5 -> 5x2`), padding-only Data PIDs disappear (`france-tnt-uhf32-si-audio.ts` 28 -> 20 tracks, `france-tnt-uhf32-video-head-6-mb.ts` 30 -> 21, `france-tnt-uhf32-video-w30-mb-10-mb.ts` 30 -> 22, the tsduck `test-059`/`test-092`/`test-124` captures and `test-089`), and a Data PID that keeps some of its PES keeps only the `private_stream_1` ones with their sample counts unchanged in bytes (`tnt-5w-12732v-isi6-10s.ts` 12..19 `18 21 19 22 19 20 22 19 -> 1 4 1 8 1 1 7 1`). No codec, AVC, audio or subtitle track is affected anywhere.
//!
//! Regenerate (only for an intentional behaviour change):
//! `RUST_BROADCAST_SOAK=1 TRACK_ID_BLESS=1 cargo test -p transmux --all-features --test track_id_baseline`
//! (bless merges each shard's entries into the golden; stale keys are never dropped)
#![cfg(feature = "std")]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use test_harness::collect::Collected as Media;

/// Largest capture demuxed in a PR run. It keeps the `test-013` (9.4 MB) and
/// `test-089` captures that pin #1255/#1579, and the three captures whose
/// damaged units and first-announced streams moved under the one loss policy
/// (#4737, #4717): `test-002` (20 MB), `test-062` (19 MB) and
/// `france-tnt-uhf32-si-audio.ts` (16 MB). The full 40 MB corpus runs when
/// `RUST_BROADCAST_SOAK` is set.
const PR_MAX_BYTES: u64 = 22 * 1024 * 1024;
const SOAK_MAX_BYTES: u64 = 40 * 1024 * 1024;

fn max_bytes() -> u64 {
    if std::env::var_os("RUST_BROADCAST_SOAK").is_some() {
        SOAK_MAX_BYTES
    } else {
        PR_MAX_BYTES
    }
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn demux(path: &Path, bytes: &[u8]) -> Option<Media> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "ts" | "m2ts" => test_harness::collect::media_from_ts(bytes).ok(),
        "mp4" | "m4s" | "m4a" | "m4v" | "cmfv" | "cmfa" => test_harness::collect::media_from_mp4(
            bytes,
            test_harness::collect::CollectMode::Seekable,
        )
        .ok(),
        "mkv" | "webm" => test_harness::collect::media_from_matroska(
            bytes,
            test_harness::collect::CollectMode::Seekable,
        )
        .ok(),
        "flv" => test_harness::collect::media_from_flv(bytes).ok(),
        "ps" | "mpg" | "mpeg" => test_harness::collect::media_from_ps(bytes, 4096).ok(),
        _ => None,
    }
}

fn summarize(root: &Path, key: impl Fn(&str) -> Option<String>) -> String {
    let mut files = Vec::new();
    walk(root, &mut files);
    files.sort();
    let mut s = String::new();
    for f in files {
        let Ok(md) = std::fs::metadata(&f) else {
            continue;
        };
        if md.len() > max_bytes() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&f) else {
            continue;
        };
        let Some(media) = demux(&f, &bytes) else {
            continue;
        };
        let rel = f.strip_prefix(root).unwrap().display().to_string();
        let Some(key) = key(&rel) else {
            continue;
        };
        let mut line = format!("{key}:");
        for t in &media.tracks {
            // Tracks with no typed codec (a CENC `encv` entry, GoPro `gpmd`,
            // …) are now carried as data tracks instead of being skipped.
            // The committed golden predates that and enumerates only the
            // codec-identified tracks; the data identities are pinned by the
            // `mp4_demux_data_tracks` tests instead.
            if matches!(
                t.spec.config,
                transmux::CodecConfig::Data {
                    identity: transmux::ir::DataIdentity::Mp4 { .. },
                }
            ) || (t.spec.protection.is_some() && !t.spec.config.is_audio())
            {
                continue;
            }
            let _ = write!(line, " {}x{}", t.track_id(), t.samples.len());
        }
        s.push_str(&line);
        s.push('\n');
    }
    s
}

fn golden_path() -> PathBuf {
    test_fixtures::path("golden/mp4/track-ids.txt")
}

fn lines(s: &str) -> BTreeMap<String, String> {
    s.lines()
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect()
}

fn compare(got: &str, committed: bool) {
    let want = lines(&std::fs::read_to_string(golden_path()).unwrap());
    let got = lines(got);
    let mut bad = Vec::new();
    let mut checked = 0;
    for (k, v) in &got {
        match want.get(k) {
            Some(w) if w == v => checked += 1,
            Some(w) => bad.push(format!("{k}: got{v} want{w}")),
            // A file absent from the golden is a new capture, not a regression.
            None => {}
        }
    }
    eprintln!("track_id golden: {checked} files matched");
    assert!(bad.is_empty(), "track ids changed: {bad:#?}");
    if committed {
        assert!(!got.is_empty(), "no fixtures found");
        // Every committed (not real-capture corpus) golden entry must still demux.
        for k in want.keys().filter(|k| k.starts_with("fixtures/")) {
            assert!(
                got.contains_key(k),
                "committed fixture {k} no longer demuxes"
            );
        }
    }
}

fn bless_or(got: &str, committed: bool) {
    if std::env::var_os("TRACK_ID_BLESS").is_some() {
        let path = golden_path();
        let mut all = lines(&std::fs::read_to_string(&path).unwrap_or_default());
        for (k, v) in lines(got) {
            all.insert(k, v);
        }
        let mut out = String::new();
        for (k, v) in all {
            let _ = writeln!(out, "{k}:{v}");
        }
        std::fs::write(path, out).unwrap();
        return;
    }
    compare(got, committed);
}

#[test]
fn committed_fixture_track_ids_match_pre_typed_golden() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let got = summarize(&manifest.join("../fixtures"), |r| {
        Some(format!("fixtures/{r}"))
    });
    bless_or(&got, true);
}

/// Real-capture corpus under `private/fixtures/`; entries absent from the
/// golden are new captures, not regressions.
#[test]
fn private_corpus_track_ids_match_pre_typed_golden() {
    let Some(private) = test_fixtures::private_root() else {
        return;
    };
    let got = summarize(&private.join(Path::new("fixtures")), |r| {
        Some(format!("private/fixtures/{r}"))
    });
    bless_or(&got, false);
}
