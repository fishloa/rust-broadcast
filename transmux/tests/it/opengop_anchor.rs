//! Open-GOP AVC random-access anchor gate — issue #595.
//!
//! Broadcast H.264 is frequently **open-GOP**: it never codes an IDR (NAL
//! type 5) at all. Each GOP instead opens with SPS(7)/PPS(8) + a non-IDR
//! I-slice, usually announced by a `recovery_point` SEI message (ITU-T H.264
//! Annex D.1.7 syntax / D.2.7 semantics). Before #595, `TsDemux` /
//! `StreamingTsDemux` set `Sample.is_sync` only for an IDR NAL, so an
//! open-GOP AU never anchored — `Segmenter` buffered the *entire* stream into
//! one giant segment.
//!
//! Fixtures:
//! - `fixtures/ts/gulli-opengop.ts` — real open-GOP Gulli DVB-T capture
//!   (H.264 PID `0x100`): **zero IDR**; 5 SPS-led GOP starts, each carrying a
//!   `recovery_point` SEI (see `fixtures/ts/gulli-opengop-provenance.md`).
//! - `fixtures/ts/h264/main.ts` — closed-GOP IDR fixture (H.264 PID `0x100`):
//!   proves IDR-based anchoring is unchanged.
//!
//! Test 1 re-derives the open-GOP RAP count with a NAL walker written
//! independently of `broadcast_bitstream::nal` (own PES/AU reassembly, own start-code
//! scan, own `sei_message()` `payloadType` decode) so the "matches" assertion
//! actually cross-checks the implementation rather than exercising the same
//! code path twice.

use core::time::Duration;
use std::path::PathBuf;

use isobmff::movie_fragment::MovieFragmentBox;
use transmux::{CodecConfig, Segmenter};

fn fixtures_dir() -> PathBuf {
    test_fixtures::path("ts")
}

/// AVC video elementary-stream PID in both committed fixtures.
const VIDEO_PID: u16 = 0x0100;

// ── Independent (test-owned) TS → AU → NAL-type walk ────────────────────────
//
// Deliberately does NOT call anything in `broadcast_bitstream::nal` or `broadcast_bitstream::annexb`
// — this is a from-scratch re-implementation so Test 1's "is_sync count
// matches the independent count" assertion is a real cross-check.

/// Split an Annex B byte stream into its NAL units (start code `00 00 01`
/// stripped, trailing `zero_byte` padding stripped).
fn split_annexb_nals(annexb: &[u8]) -> Vec<&[u8]> {
    let n = annexb.len();
    let mut positions = Vec::new();
    let mut i = 0usize;
    while i + 3 <= n {
        if annexb[i] == 0 && annexb[i + 1] == 0 && annexb[i + 2] == 1 {
            positions.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::new();
    for (idx, &pos) in positions.iter().enumerate() {
        let start = pos + 3;
        let end = positions.get(idx + 1).copied().unwrap_or(n);
        if start >= end {
            continue;
        }
        let mut nal = &annexb[start..end];
        while let Some((&0, rest)) = nal.split_last() {
            nal = rest;
        }
        if !nal.is_empty() {
            nals.push(nal);
        }
    }
    nals
}

/// Remove H.264 `emulation_prevention_three_byte` (`00 00 03` → `00 00`).
fn unescape_ebsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut i = 0usize;
    while i < nal.len() {
        if i + 2 < nal.len() && nal[i] == 0 && nal[i + 1] == 0 && nal[i + 2] == 3 {
            out.push(0);
            out.push(0);
            i += 3;
        } else {
            out.push(nal[i]);
            i += 1;
        }
    }
    out
}

/// Whether a type-6 SEI NAL carries a `recovery_point` message (payloadType
/// 6) — ITU-T H.264 §7.3.2.3.1 `sei_payload()` varint coding, walked
/// independently of `broadcast_bitstream::nal::recovery_point_sei`.
fn independent_sei_has_recovery_point(nal: &[u8]) -> bool {
    if nal.is_empty() || nal[0] & 0x1F != 6 {
        return false;
    }
    let rbsp = unescape_ebsp(&nal[1..]);
    let mut i = 0usize;
    while i < rbsp.len() {
        let mut payload_type: u32 = 0;
        loop {
            if i >= rbsp.len() {
                return false;
            }
            let b = rbsp[i];
            i += 1;
            payload_type += u32::from(b);
            if b != 0xFF {
                break;
            }
        }
        let mut payload_size: u32 = 0;
        loop {
            if i >= rbsp.len() {
                return false;
            }
            let b = rbsp[i];
            i += 1;
            payload_size += u32::from(b);
            if b != 0xFF {
                break;
            }
        }
        if payload_type == 6 {
            return true;
        }
        i += payload_size as usize;
        if i >= rbsp.len() {
            return false;
        }
    }
    false
}

/// Whether an Annex B AVC access unit is an open-GOP RAP by the independent
/// walk: IDR (type 5), SPS (type 7), or a `recovery_point` SEI (type 6).
fn independent_au_is_rap(annexb: &[u8]) -> bool {
    for nal in split_annexb_nals(annexb) {
        let nal_type = nal[0] & 0x1F;
        if nal_type == 5 || nal_type == 7 {
            return true;
        }
        if nal_type == 6 && independent_sei_has_recovery_point(nal) {
            return true;
        }
    }
    false
}

/// Reassemble Annex B access units for `pid` from a raw TS byte slice.
fn access_units(ts: &[u8], pid: u16) -> Vec<Vec<u8>> {
    crate::ts_psi::pes_packets(ts, pid)
        .iter()
        .map(|pes| crate::ts_psi::pes_es_payload(pes).to_vec())
        .collect()
}

// ── moof inspection (reused pattern from tests/it/segmenter.rs) ────────────────

/// Find the first top-level box of `fourcc` in a serialized segment and return
/// its **body** (bytes after the 8-byte box header).
fn find_box_body<'a>(data: &'a [u8], fourcc: &[u8; 4]) -> Option<&'a [u8]> {
    let mut off = 0usize;
    while off + 8 <= data.len() {
        let size = u32::from_be_bytes(data[off..off + 4].try_into().unwrap()) as usize;
        let ty = &data[off + 4..off + 8];
        if size < 8 || off + size > data.len() {
            return None;
        }
        if ty == fourcc {
            return Some(&data[off + 8..off + size]);
        }
        off += size;
    }
    None
}

/// Total sample count across every `traf`/`trun` in one media segment's `moof`.
fn segment_sample_count(segment: &[u8]) -> usize {
    let moof = find_box_body(segment, b"moof").expect("segment has moof");
    let mf = MovieFragmentBox::parse_body_budgeted(moof, &mut {
        test_harness::isobmff_limits().max_zero_width_trun_samples
    })
    .expect("moof parses");
    mf.traf
        .iter()
        .map(|traf| traf.trun.iter().map(|r| r.samples.len()).sum::<usize>())
        .sum()
}

// ── Test 1: open-GOP fixture anchors + segments (the headline case) ─────────

#[test]
fn open_gop_gulli_fixture_anchors_and_segments() {
    let ts = std::fs::read(fixtures_dir().join("gulli-opengop.ts"))
        .expect("gulli-opengop.ts fixture must exist");

    // Independent cross-check: walk the raw TS ourselves and count AUs that
    // carry an open-GOP RAP signal (SPS or recovery-point SEI; no IDR exists
    // in this fixture per the provenance note).
    let aus = access_units(&ts, VIDEO_PID);
    assert!(
        aus.len() > 100,
        "fixture must carry many AUs (got {})",
        aus.len()
    );
    let independent_rap_indices: Vec<usize> = aus
        .iter()
        .enumerate()
        .filter(|(_, au)| independent_au_is_rap(au))
        .map(|(i, _)| i)
        .collect();
    assert!(
        independent_rap_indices.len() >= 2,
        "independent walk must find >=2 open-GOP RAPs (got {})",
        independent_rap_indices.len()
    );
    // No IDR anywhere in this fixture (confirms it truly is open-GOP, not
    // something that happens to also carry IDR).
    assert!(
        aus.iter()
            .all(|au| !split_annexb_nals(au).iter().any(|nal| nal[0] & 0x1F == 5)),
        "fixture must contain zero IDR NALs (open-GOP)"
    );

    // Now demux through the real pipeline and check `is_sync`.

    let media = test_harness::collect::media_from_ts(&ts).expect("demux gulli-opengop.ts");
    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("AVC video track present");
    // This capture is field-coded (PAFF, one PES per field): our PES walk counts
    // fields, and the demuxer emits one sample per complementary field pair
    // (issue #1161; H.264 §3.35-3.37) -- ceil(fields / 2), the odd tail field
    // standing alone.
    assert_eq!(
        video.samples.len(),
        aus.len().div_ceil(2),
        "demuxed sample count must equal our own field count paired two-to-one"
    );

    let is_sync_indices: Vec<usize> = video
        .samples
        .iter()
        .enumerate()
        .filter(|(_, s)| s.flags.is_sync)
        .map(|(i, _)| i)
        .collect();

    // Pre-fix this would be empty (0 is_sync AUs) — the headline assertion.
    assert!(
        is_sync_indices.len() >= 2,
        "expected >=2 is_sync access units on an open-GOP fixture, got {}",
        is_sync_indices.len()
    );
    // RAP positions were walked per field; a pair is a RAP when its first field is.
    let mut independent_rap_samples: Vec<usize> =
        independent_rap_indices.iter().map(|i| i / 2).collect();
    independent_rap_samples.dedup();
    assert_eq!(
        is_sync_indices, independent_rap_samples,
        "demuxer is_sync positions must match the independently-walked open-GOP RAP positions"
    );

    // Segment the demuxed track: a target duration far below the real ~2.3 s
    // GOP spacing forces a cut on every subsequent RAP.
    let mut seg = Segmenter::new(
        vec![video.spec.clone()],
        video.spec.timescale,
        Duration::from_millis(50),
        test_harness::pending_limits(),
    )
    .expect("segmenter construction");
    let init = seg.init_segment().expect("init segment");
    assert!(!init.is_empty());

    let mut segments: Vec<Vec<u8>> = Vec::new();
    for sample in &video.samples {
        crate::segmenter_stage::feed(&mut seg, video.spec.track_id, sample.clone())
            .expect("segmenter push");
        segments.extend(crate::segmenter_stage::take_bytes(&mut seg));
    }
    crate::segmenter_stage::flush(&mut seg).expect("segmenter flush");
    segments.extend(crate::segmenter_stage::take_bytes(&mut seg));

    // Pre-fix, this fixture yields exactly one giant segment. Post-fix it
    // must cut at every GOP start.
    assert!(
        segments.len() > 1,
        "open-GOP stream must cut into multiple segments, got {}",
        segments.len()
    );

    // Sane per-segment sample counts: every segment carries at least one
    // sample, no segment carries the *entire* stream, and the segments
    // together are lossless (sum == total pushed samples).
    let mut total = 0usize;
    for s in &segments {
        let n = segment_sample_count(s);
        assert!(n > 0, "every emitted segment must carry >=1 sample");
        assert!(
            n < video.samples.len(),
            "no single segment may carry the whole stream (got {n} of {})",
            video.samples.len()
        );
        total += n;
    }
    assert_eq!(
        total,
        video.samples.len(),
        "segments must losslessly cover every pushed sample"
    );
}

// ── Test 2: closed-GOP IDR fixture is unchanged ──────────────────────────────

#[test]
fn closed_gop_h264_main_ts_idr_anchoring_unchanged() {
    let ts = std::fs::read(fixtures_dir().join("h264/main.ts")).expect("h264/main.ts fixture");

    let aus = access_units(&ts, VIDEO_PID);
    assert!(aus.len() > 1, "need multiple AUs to bite");

    // Independent IDR-only count (this fixture is closed-GOP: SPS is sent
    // only once, alongside the sole IDR — no separate open-GOP signal).
    let independent_idr_indices: Vec<usize> = aus
        .iter()
        .enumerate()
        .filter(|(_, au)| split_annexb_nals(au).iter().any(|nal| nal[0] & 0x1F == 5))
        .map(|(i, _)| i)
        .collect();
    assert!(
        !independent_idr_indices.is_empty(),
        "closed-GOP fixture must contain at least one IDR"
    );

    let media = test_harness::collect::media_from_ts(&ts).expect("demux h264/main.ts");
    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("AVC video track present");
    assert_eq!(video.samples.len(), aus.len());

    let is_sync_indices: Vec<usize> = video
        .samples
        .iter()
        .enumerate()
        .filter(|(_, s)| s.flags.is_sync)
        .map(|(i, _)| i)
        .collect();

    assert_eq!(
        is_sync_indices, independent_idr_indices,
        "closed-GOP is_sync positions must match the IDR positions exactly (unchanged behaviour)"
    );
    // Bite: not every AU is a keyframe, otherwise the comparison is trivial.
    assert!(is_sync_indices.len() < video.samples.len());
}
