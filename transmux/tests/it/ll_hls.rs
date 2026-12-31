//! Low-Latency HLS gate (issue #454): partial segments + playlist directives,
//! per RFC 8216bis.
//!
//! Every test bites:
//!  - part bytes are parsed with a std-only top-level box walker (`moof`+`mdat`),
//!    their `tfdt` read, and their durations summed against the full segment;
//!  - the `INDEPENDENT` flag is driven off a real sync/non-sync first sample;
//!  - the playlist text is asserted for the exact RFC 8216bis directives, and a
//!    non-low-latency playlist is asserted to carry NONE of them (opt-in);
//!  - a part's sample set is reconstructed and compared to `build_media_segment`.

use crate::hub_fixtures::{audio_track, dummy_avc_config, video_track};
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use broadcast_hls::{DecimalSeconds, LowLatencyConfig, MediaPlaylist, MediaSegment, PartSpec};
use core::time::Duration;
use isobmff::movie_fragment::MovieFragmentBox;
use transmux::ll_hls::LlHlsSegmenter;
use transmux::{CodecConfig, Sample, TrackSpec};

use test_harness::values::timescale;
// ---------------------------------------------------------------------------
// Track specs (minimal but structurally-real configs).
// ---------------------------------------------------------------------------

const VID_DUR: u32 = 3000; // 90 kHz, 1/30 s per AU

fn vsample(is_sync: bool, byte: u8) -> Sample {
    // Synthetic sample for the duration-driven segmenter: dts/pts stay `None`
    // (media plane step 2c — never fabricate a timestamp); the timeline comes
    // from `duration`, exactly as before.
    Sample::new(vec![byte; 32], None, None, Some(VID_DUR), is_sync).expect("valid timing")
}

/// The part target is a `Duration`, and converting it to the wire
/// `#EXT-X-PART-INF:PART-TARGET` value at the edition edge is exact: 334 ms of
/// wall time renders as `0.334`, matching the whole-millisecond value the
/// segmenter advertises. (Before the retype the accessor returned a bare
/// `f64`/`u32`; this pins the typed conversion.)
#[test]
fn part_target_duration_renders_the_exact_wire_value() {
    let seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .unwrap();
    assert_eq!(seg.part_target(), Duration::from_millis(334));
    let ll = LowLatencyConfig::default()
        .with_part_target(DecimalSeconds::from_duration(seg.part_target()));
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 1,
        msn: broadcast_hls::MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![],
        endlist: false,
        extra_tags: vec![],
        low_latency: Some(ll),
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    };
    let m3u8 = pl.to_m3u8().unwrap();
    assert!(
        m3u8.contains("#EXT-X-PART-INF:PART-TARGET=0.334\n"),
        "PART-TARGET must render from the typed Duration:\n{m3u8}"
    );
}

// ---------------------------------------------------------------------------
// Minimal top-level box walker — no external dependency, no hardcoded offsets.
// ---------------------------------------------------------------------------

fn top_boxes(buf: &[u8]) -> Vec<([u8; 4], std::ops::Range<usize>)> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 8 <= buf.len() {
        let size =
            u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) as usize;
        let ty = [buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]];
        let box_len = if size == 0 { buf.len() - off } else { size };
        assert!(
            box_len >= 8 && off + box_len <= buf.len(),
            "malformed box {ty:?}"
        );
        out.push((ty, off..off + box_len));
        off += box_len;
    }
    out
}

fn find_box_body<'a>(data: &'a [u8], fourcc: &[u8; 4]) -> Option<&'a [u8]> {
    top_boxes(data)
        .into_iter()
        .find(|(t, _)| t == fourcc)
        .map(|(_, r)| &data[r.start + 8..r.end])
}

// ===========================================================================
// Test 1 — parts are valid independent fragments; durations sum to the segment
// ===========================================================================

#[test]
fn parts_are_valid_fragments_and_sum_to_segment() {
    // segment target 1000 ms, part target 334 ms.
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .unwrap();

    // ~1 s of 30 fps video: 30 AUs @ 3000 ticks. First AU is a keyframe.
    for i in 0..30u8 {
        seg.push(TrackId::new(1), vsample(i == 0, i)).unwrap();
    }
    // Next keyframe past the target closes the segment; then flush the tail.
    seg.push(TrackId::new(1), vsample(true, 200)).unwrap();
    seg.flush().unwrap();

    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();

    // The 30-AU segment (=1 s at 334 ms parts) yields 3 parts.
    let seg1_parts: Vec<_> = parts.iter().filter(|p| p.segment_seq == 1).collect();
    assert_eq!(
        seg1_parts.len(),
        3,
        "1 s of 334 ms parts must be 3 parts, got {}",
        seg1_parts.len()
    );

    // The first part carries the segment's one `styp`; later parts are bare.
    for (index, p) in seg1_parts.iter().enumerate() {
        let tys: Vec<[u8; 4]> = top_boxes(&p.bytes).iter().map(|(t, _)| *t).collect();
        let expected: Vec<[u8; 4]> = if index == 0 {
            vec![*b"styp", *b"moof", *b"mdat"]
        } else {
            vec![*b"moof", *b"mdat"]
        };
        assert_eq!(tys, expected, "part boxes");
        let moof = find_box_body(&p.bytes, b"moof").expect("part has moof");
        let mf = MovieFragmentBox::parse_body_budgeted(moof, &mut {
            test_harness::isobmff_limits().max_zero_width_trun_samples
        })
        .expect("moof parses");
        let traf = mf.traf.first().expect("part traf");
        assert!(traf.tfdt.is_some(), "part carries a tfdt");
    }

    // The parts' durations sum to the full segment's duration.
    let seg1 = segments
        .iter()
        .find(|s| s.segment_seq == 1)
        .expect("segment 1");
    let parts_sum: Duration = seg1_parts.iter().map(|p| p.duration).sum();
    assert!(
        parts_sum.abs_diff(seg1.duration) < Duration::from_micros(1),
        "parts sum {parts_sum:?} != segment duration {:?}",
        seg1.duration
    );
    // And the segment is a whole 30-AU segment = 1.0 s.
    assert!(
        seg1.duration.abs_diff(Duration::from_secs(1)) < Duration::from_micros(1),
        "segment ~1 s"
    );
    assert_eq!(seg1.part_count, 3, "segment records 3 parts");
}

// ===========================================================================
// Test 2 — INDEPENDENT flag bites (sync first sample => YES, mid-GOP => no)
// ===========================================================================

#[test]
fn independent_flag_tracks_sync_first_sample() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .unwrap();

    // 30 AUs: keyframe only at index 0. Part 1 starts at a sync sample; parts 2
    // and 3 start mid-GOP (no sync).
    for i in 0..30u8 {
        seg.push(TrackId::new(1), vsample(i == 0, i)).unwrap();
    }
    seg.push(TrackId::new(1), vsample(true, 200)).unwrap();
    seg.flush().unwrap();

    let parts = seg.take_ready_parts();
    let seg1: Vec<_> = parts.iter().filter(|p| p.segment_seq == 1).collect();
    assert_eq!(seg1.len(), 3);

    assert!(
        seg1[0].independent,
        "part 0 begins on a keyframe => INDEPENDENT"
    );
    assert!(
        !seg1[1].independent,
        "part 1 begins mid-GOP => not independent"
    );
    assert!(
        !seg1[2].independent,
        "part 2 begins mid-GOP => not independent"
    );

    // Render the parts into a playlist and assert the text reflects both cases.
    let parts_spec: Vec<PartSpec> = seg1
        .iter()
        .enumerate()
        .map(|(i, p)| {
            PartSpec::new(
                format!("seg1.{i}.m4s"),
                // The segmenter's own computed part duration (issue #1140):
                // always finite and non-negative.
                DecimalSeconds::from_duration(p.duration),
            )
            .with_independent(p.independent)
        })
        .collect();
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 1,
        msn: broadcast_hls::MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![MediaSegment {
            uri: "seg1.m4s".into(),
            duration: DecimalSeconds::new(1.0).unwrap(),
            discontinuous: false,
            parts: parts_spec,
            ..Default::default()
        }],
        endlist: false,
        extra_tags: vec![],
        low_latency: Some(
            LowLatencyConfig::default()
                .with_part_target(DecimalSeconds::new(0.334).unwrap())
                .with_part_hold_back(DecimalSeconds::new(1.002).unwrap()),
        ),
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    };
    let m3u8 = pl.to_m3u8().unwrap();
    // Part 0 has INDEPENDENT=YES; parts 1 and 2 do not.
    //
    // The duration is deliberately NOT pinned here: it is an unrounded f64
    // straight out of the segmenter (11/30 s), and `broadcast-hls` now
    // renders durations losslessly rather than rounding them to
    // milliseconds (issue #872 — that rounding silently corrupted real
    // sub-millisecond durations such as Apple's `#EXTINF:9.9766`). What
    // this test is about is the INDEPENDENT flag landing on the right
    // part; the URI-anchored assertion below, the exact count, and the
    // mid-GOP negative case still pin that exactly.
    assert!(
        m3u8.contains("URI=\"seg1.0.m4s\",INDEPENDENT=YES"),
        "independent part must render INDEPENDENT=YES:\n{m3u8}"
    );
    let indep_count = m3u8.matches("INDEPENDENT=YES").count();
    assert_eq!(indep_count, 1, "exactly one part is independent");
    // The mid-GOP parts render without the flag.
    assert!(
        m3u8.contains("URI=\"seg1.1.m4s\"\n") && !m3u8.contains("seg1.1.m4s\",INDEPENDENT"),
        "mid-GOP part must NOT carry INDEPENDENT:\n{m3u8}"
    );
}

#[test]
fn part_with_a_mid_part_sync_sample_is_independent() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .unwrap();
    for i in 0..30u8 {
        seg.push(TrackId::new(1), vsample(i == 0 || i == 15, i))
            .unwrap();
    }
    seg.push(TrackId::new(1), vsample(true, 200)).unwrap();
    seg.flush().unwrap();

    let parts = seg.take_ready_parts();
    let seg1: Vec<_> = parts.iter().filter(|p| p.segment_seq == 1).collect();
    assert_eq!(seg1.len(), 3);
    assert!(seg1[0].independent, "part 0 starts on a keyframe");
    assert!(
        seg1[1].independent,
        "part 1 holds the sync sample at AU 15 (RFC 8216bis 4.4.4.9: contains an independent frame)"
    );
    assert!(!seg1[2].independent, "part 2 has no sync sample");
}

// ===========================================================================
// Test 3 — playlist directive text bites (opt-in)
// ===========================================================================

#[test]
fn playlist_low_latency_directives_present_and_opt_in() {
    let parts = vec![
        PartSpec::new("seg0.0.m4s".into(), DecimalSeconds::new(0.334).unwrap())
            .with_independent(true),
        PartSpec::new("seg0.1.m4s".into(), DecimalSeconds::new(0.334).unwrap())
            .with_independent(false),
    ];
    let mut ll = LowLatencyConfig::default()
        .with_part_target(DecimalSeconds::new(0.334).unwrap())
        // Deliberately too small; renderer must raise to 3 x 0.334 = 1.002.
        .with_part_hold_back(DecimalSeconds::new(0.5).unwrap());
    ll.preload_hint_part = Some("seg0.2.m4s".into());
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 1,
        msn: broadcast_hls::MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![MediaSegment {
            uri: "seg0.m4s".into(),
            duration: DecimalSeconds::new(1.0).unwrap(),
            discontinuous: false,
            parts,
            ..Default::default()
        }],
        endlist: false,
        extra_tags: vec![],
        low_latency: Some(ll.clone()),
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    };
    let m3u8 = pl.to_m3u8().unwrap();

    // #EXT-X-PART-INF exact.
    assert!(
        m3u8.contains("#EXT-X-PART-INF:PART-TARGET=0.334\n"),
        "PART-INF must carry PART-TARGET=0.334:\n{m3u8}"
    );
    // #EXT-X-SERVER-CONTROL with PART-HOLD-BACK >= 3 x part-target.
    let effective = ll
        .effective_part_hold_back()
        .expect("part target present")
        .get();
    assert!((effective - 1.002).abs() < 1e-6, "PHB floor = 3 x 0.334");
    assert!(
        m3u8.contains("#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.002\n"),
        "SERVER-CONTROL must carry CAN-BLOCK-RELOAD + raised PART-HOLD-BACK:\n{m3u8}"
    );
    assert!(
        effective >= 3.0 * ll.part_target.expect("part target present").get(),
        "PART-HOLD-BACK >= 3x part-target"
    );
    // #EXT-X-PART lines for the parts.
    assert!(
        m3u8.contains("#EXT-X-PART:DURATION=0.334,URI=\"seg0.0.m4s\",INDEPENDENT=YES\n"),
        "first part line:\n{m3u8}"
    );
    assert!(
        m3u8.contains("#EXT-X-PART:DURATION=0.334,URI=\"seg0.1.m4s\"\n"),
        "second (non-independent) part line:\n{m3u8}"
    );
    // Parts precede the parent #EXTINF.
    let part_pos = m3u8.find("#EXT-X-PART:").unwrap();
    let extinf_pos = m3u8.find("#EXTINF:").unwrap();
    assert!(part_pos < extinf_pos, "#EXT-X-PART must precede #EXTINF");
    // #EXT-X-PRELOAD-HINT for the next part.
    assert!(
        m3u8.contains("#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"seg0.2.m4s\"\n"),
        "preload hint:\n{m3u8}"
    );

    // Opt-in: the SAME segments with low_latency = None carry NONE of the tags.
    let plain = MediaPlaylist {
        low_latency: None,
        ..pl.clone()
    };
    let plain_m3u8 = plain.to_m3u8().unwrap();
    for tag in [
        "#EXT-X-PART-INF",
        "#EXT-X-SERVER-CONTROL",
        "#EXT-X-PART:",
        "#EXT-X-PRELOAD-HINT",
    ] {
        assert!(
            !plain_m3u8.contains(tag),
            "non-low-latency playlist must NOT contain {tag}:\n{plain_m3u8}"
        );
    }
}

// ===========================================================================
// Test 4 — part <-> segment consistency (parts aren't fabricated)
// ===========================================================================

#[test]
fn part_media_matches_whole_segment_build() {
    // Video + audio: exercise the interleaved final-part behaviour.
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track(), audio_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .unwrap();

    // Build a merged decode-order feed: 30 video AUs (3000 ticks each) + audio
    // AUs (1024 ticks @ 48 kHz), video keyframe only at index 0.
    const N_VID: usize = 30;
    const N_AUD: usize = 45;
    const AUD_DUR: u32 = 1024;

    let mut items: Vec<(f64, bool, usize)> = Vec::new();
    for i in 0..N_VID {
        items.push((i as f64 * VID_DUR as f64 / 90_000.0, true, i));
    }
    for j in 0..N_AUD {
        items.push((j as f64 * AUD_DUR as f64 / 48_000.0, false, j));
    }
    items.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());

    for (_, is_video, idx) in &items {
        if *is_video {
            let s = vsample(*idx == 0, *idx as u8);
            seg.push(TrackId::new(1), s).unwrap();
        } else {
            let s = Sample::from_raw(
                vec![(*idx as u8).wrapping_add(1); 20],
                None,
                None,
                Some(AUD_DUR),
            )
            .expect("valid timing");
            seg.push(TrackId::new(2), s).unwrap();
        }
    }
    // Close the (single) segment and flush.
    seg.push(TrackId::new(1), vsample(true, 250)).unwrap();
    seg.flush().unwrap();

    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();
    let seg1_parts: Vec<_> = parts.iter().filter(|p| p.segment_seq == 1).collect();
    assert!(seg1_parts.len() >= 2, "expected several parts");
    let seg1 = segments.iter().find(|s| s.segment_seq == 1).unwrap();

    // Reconstruct the sample set carried by the parts, per track (in order).
    let mut part_vid: Vec<Vec<u8>> = Vec::new();
    let mut part_aud: Vec<Vec<u8>> = Vec::new();
    for p in &seg1_parts {
        let moof = find_box_body(&p.bytes, b"moof").unwrap();
        let mdat = find_box_body(&p.bytes, b"mdat").unwrap();
        let mf = MovieFragmentBox::parse_body_budgeted(moof, &mut {
            test_harness::isobmff_limits().max_zero_width_trun_samples
        })
        .unwrap();
        // Walk trafs in order; each trun's sample sizes slice the mdat in order.
        let mut cursor = 0usize;
        for traf in &mf.traf {
            let tid = traf.tfhd.track_id;
            for run in &traf.trun {
                for s in &run.samples {
                    let sz = s.sample_size.expect("sample_size present") as usize;
                    let bytes = mdat[cursor..cursor + sz].to_vec();
                    cursor += sz;
                    if tid.value() == 1 {
                        part_vid.push(bytes);
                    } else {
                        part_aud.push(bytes);
                    }
                }
            }
        }
    }

    // The emitted segment is the parts' exact concatenation, so walking every
    // moof/mdat pair in it must reproduce the same sample set as the parts.
    let mut seg_vid: Vec<Vec<u8>> = Vec::new();
    let mut seg_aud: Vec<Vec<u8>> = Vec::new();
    let mut boxes = top_boxes(&seg1.bytes).into_iter();
    while let Some((kind, range)) = boxes.next() {
        if kind != *b"moof" {
            continue;
        }
        let (mdat_kind, mdat_range) = boxes
            .next()
            .expect("mdat follows every moof of the segment");
        assert_eq!(mdat_kind, *b"mdat", "moof is followed by mdat");
        let mf =
            MovieFragmentBox::parse_body_budgeted(&seg1.bytes[range.start + 8..range.end], &mut {
                test_harness::isobmff_limits().max_zero_width_trun_samples
            })
            .unwrap();
        let mdat = &seg1.bytes[mdat_range.start + 8..mdat_range.end];
        let mut cursor = 0usize;
        for traf in &mf.traf {
            let tid = traf.tfhd.track_id;
            for run in &traf.trun {
                for s in &run.samples {
                    let sz = s.sample_size.unwrap() as usize;
                    let bytes = mdat[cursor..cursor + sz].to_vec();
                    cursor += sz;
                    if tid.value() == 1 {
                        seg_vid.push(bytes);
                    } else {
                        seg_aud.push(bytes);
                    }
                }
            }
        }
        assert_eq!(cursor, mdat.len(), "every mdat byte is a sample byte");
    }
    assert_eq!(seg_vid, part_vid, "segment video samples == part samples");
    assert_eq!(seg_aud, part_aud, "segment audio samples == part samples");
}

// ===========================================================================
// Test — a zero anchor-track timescale must not render `inf`/`NaN` into the
// playlist (audit finding #5).
// ===========================================================================

/// `timescale` is a wire `u32` (`mdhd.timescale`, ISO/IEC 14496-12:2026
/// §8.4.2) that `LlHlsSegmenter::with_part_target` does not itself validate —
/// only `target_duration`/`part_target` are checked at construction.
/// The part- and segment-duration computations divide by the anchor track's
/// timescale directly; before the fix, a zero timescale turned every one of
/// those into `f64::INFINITY`/`NaN`, rendered verbatim into
/// `#EXT-X-PART-INF`/`#EXT-X-PART`/`#EXTINF` text (Rust's `Display` for
/// `f64` renders those as the literal substrings `"inf"`/`"NaN"`) — a wrong
/// value shipped to every client with no panic to flag it. The durations are
/// now `Duration`s (finite and non-negative by type); this asserts on the
/// actual rendered playlist text.
#[test]
fn zero_anchor_timescale_does_not_render_inf_or_nan_into_playlist() {
    assert!(
        Timescale::try_new(0).is_err(),
        "a zero mdhd.timescale cannot reach the segmenter: it is refused at the type"
    );
    let zero_ts_video = TrackSpec::new(
        TrackId::new(1),
        timescale(1),
        CodecConfig::Avc {
            config: dummy_avc_config(),
            width: 320,
            height: 240,
        },
    );
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![zero_ts_video],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .expect("construction does not itself validate per-track timescale");

    for i in 0..10u8 {
        seg.push(TrackId::new(1), vsample(i == 0, i)).unwrap();
    }
    seg.flush().unwrap();

    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();
    assert!(!parts.is_empty(), "some part must have been produced");
    assert!(!segments.is_empty(), "some segment must have been produced");
    // Render exactly as a real caller would, and assert on the TEXT.
    let parts_spec: Vec<PartSpec> = parts
        .iter()
        .enumerate()
        .map(|(i, p)| {
            PartSpec::new(
                format!("seg1.{i}.m4s"),
                // Same reasoning as above: segmenter-computed, finite, >= 0.
                DecimalSeconds::from_duration(p.duration),
            )
            .with_independent(p.independent)
        })
        .collect();
    let seg1_duration = segments
        .first()
        .map(|s| s.duration)
        .unwrap_or(Duration::ZERO);
    let pl = MediaPlaylist {
        version: 9,
        target_duration: 1,
        msn: broadcast_hls::MediaSequence::new(0),
        discontinuity_sequence: 0,
        segments: vec![MediaSegment {
            uri: "seg1.m4s".into(),
            // The segmenter's own computed segment duration (issue #1140):
            // always finite and non-negative.
            duration: DecimalSeconds::from_duration(seg1_duration),
            discontinuous: false,
            parts: parts_spec,
            ..Default::default()
        }],
        endlist: false,
        extra_tags: vec![],
        low_latency: Some(
            // `part_target` is a `Duration`: always finite and non-negative.
            LowLatencyConfig::default()
                .with_part_target(DecimalSeconds::from_duration(seg.part_target()))
                .with_part_hold_back(DecimalSeconds::from_duration(seg.part_target() * 3)),
        ),
        iframes_only: false,
        open_segment: None,
        ..Default::default()
    };
    let m3u8 = pl.to_m3u8().unwrap();

    assert!(
        !m3u8.contains("inf"),
        "playlist must never render a literal `inf` duration:\n{m3u8}"
    );
    assert!(
        !m3u8.contains("NaN"),
        "playlist must never render a literal `NaN` duration:\n{m3u8}"
    );
    assert!(
        m3u8.contains("#EXTINF:"),
        "sanity: the playlist must still carry a real #EXTINF line:\n{m3u8}"
    );
}

// ===========================================================================
// Test — audio rides every part, and a part never exceeds PART-TARGET (r05-W27)
// ===========================================================================

/// Count the `traf` boxes in a part's `moof` (via the top-level walker).
fn traf_count(part: &[u8]) -> usize {
    let moof = find_box_body(part, b"moof").expect("moof in part");
    let mut n = 0;
    let mut off = 0usize;
    while off + 8 <= moof.len() {
        let size =
            u32::from_be_bytes([moof[off], moof[off + 1], moof[off + 2], moof[off + 3]]) as usize;
        if size < 8 || off + size > moof.len() {
            break;
        }
        if &moof[off + 4..off + 8] == b"traf" {
            n += 1;
        }
        off += size;
    }
    n
}

/// `tfdt.baseMediaDecodeTime` of the single `traf` in a part whose track_id
/// matches `want_track`; `None` when that track has no `traf` in this part.
fn part_tfdt_for(part: &[u8], want_track: u32) -> Option<u64> {
    let moof = find_box_body(part, b"moof")?;
    let mut off = 0usize;
    while off + 8 <= moof.len() {
        let size =
            u32::from_be_bytes([moof[off], moof[off + 1], moof[off + 2], moof[off + 3]]) as usize;
        if size < 8 || off + size > moof.len() {
            break;
        }
        if &moof[off + 4..off + 8] == b"traf" {
            let body = &moof[off + 8..off + size];
            // tfhd: 8-byte header + flags(3) + track_id(4).
            let mut p = 0usize;
            let mut tid = None;
            while p + 8 <= body.len() {
                let bs =
                    u32::from_be_bytes([body[p], body[p + 1], body[p + 2], body[p + 3]]) as usize;
                let bt = &body[p + 4..p + 8];
                if bs < 8 || p + bs > body.len() {
                    break;
                }
                if bt == b"tfhd" {
                    tid = Some(u32::from_be_bytes([
                        body[p + 12],
                        body[p + 13],
                        body[p + 14],
                        body[p + 15],
                    ]));
                } else if bt == b"tfdt" && tid == Some(want_track) {
                    let v = body[p + 8];
                    let raw = &body[p + 12..];
                    let v = if v == 1 {
                        u64::from_be_bytes([
                            raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
                        ])
                    } else {
                        u64::from(u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]))
                    };
                    return Some(v);
                }
                p += bs;
            }
        }
        off += size;
    }
    None
}

/// Every non-final part of a muxed A/V segment carries both the video and the
/// audio track — a client playing at the live edge must have audio in each part,
/// not only in the segment's last one (RFC 8216bis §4.4.4.9, audit r05-W27).
#[test]
fn every_part_carries_both_tracks() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track(), audio_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .unwrap();

    // 1 s of 30 fps video; 2 audio frames per video frame (1024 @ 48 kHz).
    let mut ai: usize = 0;
    for i in 0..30u8 {
        seg.push(TrackId::new(1), vsample(i == 0, i)).unwrap();
        for _ in 0..2 {
            seg.push(
                TrackId::new(2),
                Sample::new(vec![ai as u8; 8], None, None, Some(1024), true).expect("valid timing"),
            )
            .unwrap();
            ai += 1;
        }
    }
    seg.flush().unwrap();
    let parts = seg.take_ready_parts();
    assert!(
        parts.len() >= 2,
        "expect several parts, got {}",
        parts.len()
    );

    for (i, p) in parts.iter().enumerate() {
        assert_eq!(
            traf_count(&p.bytes),
            2,
            "part {i} (dur {:?}) must carry both video (track 1) and audio (track 2)",
            p.duration
        );
        assert!(part_tfdt_for(&p.bytes, 1).is_some(), "part {i}: video tfdt");
        assert!(part_tfdt_for(&p.bytes, 2).is_some(), "part {i}: audio tfdt");
    }

    // Audio decode times must be strictly advancing and contiguous across the
    // parts — the audio is split, not duplicated.
    let mut prev: Option<u64> = None;
    for p in &parts {
        let t = part_tfdt_for(&p.bytes, 2).expect("audio tfdt");
        if let Some(prev) = prev {
            assert!(
                t > prev,
                "audio tfdt must advance across parts: {prev} -> {t}"
            );
        }
        prev = Some(t);
    }
}

/// A part's declared duration must not exceed the part target (RFC 8216bis
/// §4.4.4.9: a partial segment's duration must not exceed the Part Target
/// Duration).
#[test]
fn part_duration_never_exceeds_part_target() {
    // 334 ms part target, 33.3 ms AUs: the pre-fix code emitted 367 ms parts.
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .unwrap();
    for i in 0..30u8 {
        seg.push(TrackId::new(1), vsample(i == 0, i)).unwrap();
    }
    seg.flush().unwrap();
    let parts = seg.take_ready_parts();
    assert!(parts.len() >= 2, "expect several parts");
    // The *final* part of a segment is exempt from the 85% floor but not from
    // the ceiling; the last part here is the segment tail, checked too.
    for (i, p) in parts.iter().enumerate() {
        assert!(
            p.duration <= Duration::from_millis(334),
            "part {i} duration {:?} exceeds the 334 ms part target",
            p.duration
        );
    }
}

// ===========================================================================
// Item 3 — a part never exceeds PART-TARGET over a long (6 s) A/V segment
// ===========================================================================

/// A 6 s muxed segment cut at a 334 ms part target must produce parts no longer
/// than the target, every one carrying both tracks.
///
/// The old `emit_part` reset `anchor_part_dur` to 0 after a part even when
/// `take_span` had deliberately left the crossing sample (and its elapsed span)
/// in `pending`, so the leftover grew by roughly one sample per part; by the
/// end of a long segment the final "part" held all of it and ran far past the
/// part target (RFC 8216bis §4.4.4.9 bounds a part duration above by
/// PART-TARGET). A 1 s segment hides this, which is what the earlier test used.
#[test]
fn long_segment_parts_stay_within_part_target() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track(), audio_track()],
        timescale(6000),
        Duration::from_secs(6),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .unwrap();

    const N_VID: usize = 155; // ends off a part boundary, so the tail holds anchor time
    const N_AUD: usize = 281; // ~6 s of 1024-sample frames
    const AUD_DUR: u32 = 1024;

    let mut items: Vec<(f64, bool, usize)> = Vec::new();
    for i in 0..N_VID {
        items.push((i as f64 * VID_DUR as f64 / 90_000.0, true, i));
    }
    for j in 0..N_AUD {
        items.push((j as f64 * AUD_DUR as f64 / 48_000.0, false, j));
    }
    items.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());

    for (_, is_video, i) in items {
        if is_video {
            // Keyframe only at the segment start: one 6 s segment.
            seg.push(TrackId::new(1), vsample(i == 0, (i % 251) as u8))
                .unwrap();
        } else {
            seg.push(
                TrackId::new(2),
                Sample::new(vec![(i % 251) as u8; 8], None, None, Some(AUD_DUR), true)
                    .expect("valid timing"),
            )
            .unwrap();
        }
    }
    seg.flush().unwrap();

    let parts = seg.take_ready_parts();
    assert!(
        parts.len() > 10,
        "a 6 s segment at a 334 ms part target needs many parts, got {}",
        parts.len()
    );

    // Every part is within the target (the last part of a segment may be
    // shorter, never longer), and carries both tracks.
    for (i, p) in parts.iter().enumerate() {
        assert!(
            p.duration <= Duration::from_millis(334),
            "part {i} duration {:?} exceeds the 334 ms part target",
            p.duration
        );
        assert_eq!(
            traf_count(&p.bytes),
            2,
            "part {i} (duration {:?}) must carry both video and audio",
            p.duration
        );
    }

    // Sample conservation: the parts' video samples equal what was pushed.
    let video_samples: usize = parts.iter().map(|p| part_sample_count(&p.bytes, 1)).sum();
    assert_eq!(
        video_samples, N_VID,
        "the parts must carry every video sample exactly once"
    );
    let audio_samples: usize = parts.iter().map(|p| part_sample_count(&p.bytes, 2)).sum();
    assert_eq!(
        audio_samples, N_AUD,
        "the parts must carry every audio sample exactly once"
    );
}

/// A segment that has passed its target duration but is still waiting for the
/// next keyframe must keep cutting parts: the tail is not allowed to pile up
/// into one final part longer than PART-TARGET (RFC 8216bis §4.4.4.9; round-9
/// F7 measured 0.48-1.6 s final parts against a 0.2 s target).
///
/// Revert-check: restoring the `anchor_seg_dur < target_ticks` guard on the
/// part boundary in `push` makes the final part of each segment span the whole
/// post-target tail and this fails on the part-duration ceiling.
#[test]
fn a_segment_waiting_for_its_keyframe_keeps_cutting_parts() {
    const GOP_FRAMES: usize = 62;
    const GOPS: usize = 3;
    const PART_TARGET_MS: u32 = 200;
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(90_000),
        Duration::from_secs(1),
        Duration::from_millis(u64::from(PART_TARGET_MS)),
        test_harness::pending_limits(),
    )
    .unwrap();

    for i in 0..GOP_FRAMES * GOPS {
        seg.push(
            TrackId::new(1),
            vsample(i % GOP_FRAMES == 0, (i % 251) as u8),
        )
        .unwrap();
    }
    seg.flush().unwrap();

    let parts = seg.take_ready_parts();
    assert!(!parts.is_empty());
    let ceiling = Duration::from_millis(u64::from(PART_TARGET_MS));
    for (i, p) in parts.iter().enumerate() {
        assert!(
            p.duration <= ceiling,
            "part {i} duration {:?} exceeds the {PART_TARGET_MS} ms part target",
            p.duration
        );
    }
    let video_samples: usize = parts.iter().map(|p| part_sample_count(&p.bytes, 1)).sum();
    assert_eq!(video_samples, GOP_FRAMES * GOPS);
}

/// The sample count of `track_id`'s `trun`s in a part (`moof` walk).
fn part_sample_count(part: &[u8], want_track: u32) -> usize {
    let moof = find_box_body(part, b"moof").expect("moof in part");
    let mut total = 0usize;
    let mut off = 0usize;
    while off + 8 <= moof.len() {
        let size =
            u32::from_be_bytes([moof[off], moof[off + 1], moof[off + 2], moof[off + 3]]) as usize;
        if size < 8 || off + size > moof.len() {
            break;
        }
        if &moof[off + 4..off + 8] == b"traf" {
            let body = &moof[off + 8..off + size];
            let mut p = 0usize;
            let mut tid = None;
            while p + 8 <= body.len() {
                let bs =
                    u32::from_be_bytes([body[p], body[p + 1], body[p + 2], body[p + 3]]) as usize;
                let bt = &body[p + 4..p + 8];
                if bs < 8 || p + bs > body.len() {
                    break;
                }
                if bt == b"tfhd" {
                    tid = Some(u32::from_be_bytes([
                        body[p + 12],
                        body[p + 13],
                        body[p + 14],
                        body[p + 15],
                    ]));
                } else if bt == b"trun" && tid == Some(want_track) {
                    total += u32::from_be_bytes([
                        body[p + 12],
                        body[p + 13],
                        body[p + 14],
                        body[p + 15],
                    ]) as usize;
                }
                p += bs;
            }
        }
        off += size;
    }
    total
}

/// Issue #1597. RFC 8216bis §4.4.4.9: `EXT-X-PART` `DURATION` is the duration
/// of the Partial Segment, so a part never has zero duration, and the parts of
/// a Parent Segment add up to its duration. When the audio lags the video, the
/// part that drains the last video sample before the keyframe leaves audio
/// still to flush at the cut; that audio must ride in the final part together
/// with the video it belongs to, not in a part of its own with no video time.
#[test]
fn lagging_audio_never_makes_a_zero_duration_part() {
    const LAG_FRAMES: usize = 4;
    const FRAMES: usize = 90;
    const GOP: usize = 30;
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track(), audio_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .unwrap();
    let audio = |n: usize| {
        Sample::new(vec![n as u8; 8], None, None, Some(1024), true).expect("valid timing")
    };
    let mut audio_pushed = 0usize;
    for i in 0..FRAMES {
        seg.push(TrackId::new(1), vsample(i % GOP == 0, i as u8))
            .unwrap();
        if i >= LAG_FRAMES {
            for _ in 0..2 {
                seg.push(TrackId::new(2), audio(audio_pushed)).unwrap();
                audio_pushed += 1;
            }
        }
    }
    seg.flush().unwrap();

    let mut parts: std::collections::BTreeMap<u32, Vec<Duration>> =
        std::collections::BTreeMap::new();
    for p in seg.take_ready_parts() {
        assert!(
            !p.duration.is_zero(),
            "part {}.{} has zero duration",
            p.segment_seq,
            p.part_index
        );
        assert!(
            p.duration <= Duration::from_millis(200),
            "part {}.{}",
            p.segment_seq,
            p.part_index
        );
        parts.entry(p.segment_seq).or_default().push(p.duration);
    }
    let segments = seg.take_ready_segments();
    assert_eq!(segments.len(), FRAMES / GOP);
    for s in segments {
        let sum: Duration = parts[&s.segment_seq].iter().sum();
        assert!(
            sum.abs_diff(s.duration) < Duration::from_micros(1),
            "segment {}: parts sum to {sum:?}, segment is {:?}",
            s.segment_seq,
            s.duration
        );
    }
}

// ===========================================================================
// Issue #1621 — parts on the video frame grid meet the 85% floor
// ===========================================================================

const CLOCK_90K: u64 = 90_000;

fn frame_ticks(rate_num: u64, rate_den: u64, count: usize) -> Vec<u32> {
    let boundary = |i: u64| (i * CLOCK_90K * rate_den + rate_num / 2) / rate_num;
    (0..count as u64)
        .map(|i| (boundary(i + 1) - boundary(i)) as u32)
        .collect()
}

fn cut_parts(
    rate_num: u64,
    rate_den: u64,
    durations: Option<Vec<u32>>,
    seconds: u64,
) -> (Duration, Vec<transmux::ll_hls::PartInfo>) {
    const PART_TARGET: Duration = Duration::from_millis(200);
    const SEGMENT_TARGET: Duration = Duration::from_secs(2);
    let frames = (seconds * rate_num / rate_den) as usize;
    let durations = durations.unwrap_or_else(|| frame_ticks(rate_num, rate_den, frames));
    let gop = (SEGMENT_TARGET.as_secs_f64() * rate_num as f64 / rate_den as f64).round() as usize;
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        SEGMENT_TARGET,
        PART_TARGET,
        test_harness::pending_limits(),
    )
    .unwrap();
    for (i, d) in durations.iter().enumerate() {
        let sample =
            Sample::new(vec![0u8; 16], None, None, Some(*d), i % gop == 0).expect("valid timing");
        seg.push(TrackId::new(1), sample).unwrap();
    }
    seg.flush().unwrap();
    (seg.part_target(), seg.take_ready_parts())
}

fn non_terminal(parts: &[transmux::ll_hls::PartInfo]) -> Vec<&transmux::ll_hls::PartInfo> {
    parts
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            parts
                .get(i + 1)
                .is_some_and(|next| next.segment_seq == p.segment_seq)
        })
        .map(|(_, p)| p)
        .collect()
}

const FRAME_RATES: [(u64, u64, u32); 6] = [
    (24_000, 1001, 209),
    (25, 1, 200),
    (30_000, 1001, 201),
    (30, 1, 200),
    (50, 1, 200),
    (60_000, 1001, 200),
];

#[test]
fn non_terminal_parts_are_within_85_to_100_percent_of_part_target() {
    for (num, den, expected_ms) in FRAME_RATES {
        let (target_ms, parts) = cut_parts(num, den, None, 12);
        let target = target_ms.as_secs_f64();
        assert_eq!(
            target_ms,
            Duration::from_millis(u64::from(expected_ms)),
            "{num}/{den} part target"
        );
        let inner = non_terminal(&parts);
        assert!(inner.len() > 20, "{num}/{den}: too few parts");
        for p in &parts {
            assert!(
                p.duration <= target_ms,
                "{num}/{den}: part {} of segment {} lasts {:?} > target {target}",
                p.part_index,
                p.segment_seq,
                p.duration
            );
        }
        for p in inner {
            assert!(
                p.duration.as_secs_f64() >= 0.85 * target - 1e-9,
                "{num}/{den}: non-terminal part {} of segment {} lasts {:?} < 85% of {target}",
                p.part_index,
                p.segment_seq,
                p.duration
            );
        }
    }
}

#[test]
fn variable_frame_duration_keeps_the_configured_part_target() {
    let durations: Vec<u32> = (0..300)
        .map(|i| if i % 2 == 0 { 2000 } else { 4000 })
        .collect();
    let (target_ms, parts) = cut_parts(30, 1, Some(durations), 10);
    assert_eq!(target_ms, Duration::from_millis(200));
    assert!(
        parts
            .iter()
            .all(|p| p.duration <= Duration::from_millis(200))
    );
    assert!(parts.len() <= 100, "{} parts for 10 s", parts.len());
}

#[test]
fn samples_without_durations_keep_the_configured_part_target() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(2),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .unwrap();
    for i in 0..40u8 {
        let sample = Sample::new(vec![0u8; 16], None, None, None, i == 0).expect("valid timing");
        seg.push(TrackId::new(1), sample).unwrap();
    }
    assert_eq!(seg.part_target(), Duration::from_millis(200));
}

#[test]
fn jittered_frame_timestamps_still_land_parts_within_the_band() {
    let durations: Vec<u32> = (0..288)
        .map(|i| if matches!(i % 4, 0 | 3) { 3690 } else { 3780 })
        .collect();
    let (target_ms, parts) = cut_parts(24_000, 1001, Some(durations), 12);
    let target = target_ms.as_secs_f64();
    assert!(
        target_ms > Duration::from_millis(200),
        "the 200 ms target must be raised to whole frames"
    );
    let inner = non_terminal(&parts);
    assert!(inner.len() > 20);
    for p in &parts {
        assert!(p.duration <= target_ms, "{:?} > {target}", p.duration);
    }
    for p in inner {
        assert!(
            p.duration.as_secs_f64() >= 0.85 * target - 1e-9,
            "{:?} < 85% of {target}",
            p.duration
        );
    }
}

#[test]
fn a_part_is_cut_as_soon_as_its_last_frame_arrives() {
    let durations = frame_ticks(24_000, 1001, 120);
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(60),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .unwrap();
    let mut cut_at = Vec::new();
    for (i, d) in durations.iter().enumerate() {
        let sample =
            Sample::new(vec![0u8; 16], None, None, Some(*d), i == 0).expect("valid timing");
        seg.push(TrackId::new(1), sample).unwrap();
        if !seg.take_ready_parts().is_empty() {
            cut_at.push(i);
        }
    }
    let gaps: Vec<usize> = cut_at[1..].windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps.len() > 10);
    assert!(gaps.iter().all(|g| *g == 5), "{cut_at:?}");
    assert!(
        cut_at[2..].iter().all(|i| i % 5 == 4),
        "a part must be cut on its fifth frame, not the sixth: {cut_at:?}"
    );
}

#[test]
fn start_time_moves_every_tfdt_and_nothing_else() {
    let tfdts = |start_ns: Option<u64>| {
        let mut seg = LlHlsSegmenter::with_part_target(
            vec![video_track()],
            timescale(1000),
            Duration::from_secs(1),
            Duration::from_millis(334),
            test_harness::pending_limits(),
        )
        .unwrap();
        if let Some(ns) = start_ns {
            seg.set_start_time(std::time::Duration::from_nanos(ns));
        }
        for i in 0..31u8 {
            seg.push(TrackId::new(1), vsample(i % 30 == 0, i)).unwrap();
        }
        seg.take_ready_parts()
            .iter()
            .filter_map(|p| part_tfdt_for(&p.bytes, 1))
            .collect::<Vec<_>>()
    };
    let from_zero = tfdts(None);
    let from_five_seconds = tfdts(Some(5_000_000_000));
    assert!(!from_zero.is_empty());
    assert_eq!(from_zero[0], 0);
    assert_eq!(from_zero.len(), from_five_seconds.len());
    for (a, b) in from_zero.iter().zip(&from_five_seconds) {
        assert_eq!(*b, *a + 5 * 1000 * 90, "tfdt moved by the start time");
    }
}

// ===========================================================================
// Sequence numbering, deferral, follower guards and tfdt continuity
// ===========================================================================

fn mfhd_seq(bytes: &[u8]) -> u32 {
    let body = find_box_body(bytes, b"moof").expect("fragment has a moof");
    MovieFragmentBox::parse_body_budgeted(body, &mut {
        test_harness::isobmff_limits().max_zero_width_trun_samples
    })
    .expect("moof parses")
    .mfhd
    .sequence_number
}

fn timed_video(dts: i64, duration: u32, sync: bool) -> Sample {
    Sample::new(vec![0u8; 16], Some(dts), Some(dts), Some(duration), sync).expect("valid timing")
}

fn video_600ms_segmenter() -> LlHlsSegmenter {
    LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(90_000),
        Duration::from_millis(600),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .expect("LL-HLS segmenter")
}

fn two_three_part_plans() -> [transmux::ll_hls::CutPlan; 2] {
    let cut = |seq: u32, base: i64| {
        transmux::ll_hls::CutPlan::new(
            seq,
            base,
            90_000,
            vec![
                transmux::ll_hls::PartCut::new(broadcast_hls::PartIndex::new(0), base, None),
                transmux::ll_hls::PartCut::new(
                    broadcast_hls::PartIndex::new(1),
                    base + 18_000,
                    None,
                ),
                transmux::ll_hls::PartCut::new(
                    broadcast_hls::PartIndex::new(2),
                    base + 36_000,
                    None,
                ),
            ],
        )
        .expect("cut plan")
    };
    [cut(1, 0), cut(2, 54_000)]
}

#[test]
fn next_sequence_numbers_resume_strict_monotonic_numbering() {
    let mut seg = video_600ms_segmenter();
    assert_eq!(seg.next_sequence_numbers(), (1, 1));

    for i in 0..30u8 {
        seg.push(
            TrackId::new(1),
            timed_video(i as i64 * 3600, 3600, i % 15 == 0),
        )
        .unwrap();
    }
    seg.flush().unwrap();
    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();
    assert_eq!(parts.len(), 6, "two segments of three parts");
    assert_eq!(segments.len(), 2);

    let last_seq = parts
        .iter()
        .map(|p| mfhd_seq(&p.bytes))
        .chain(segments.iter().map(|s| mfhd_seq(&s.bytes)))
        .max()
        .expect("emitted sequence numbers");
    let (next_seq, current_segment) = seg.next_sequence_numbers();
    assert_eq!(
        next_seq,
        last_seq + 1,
        "next_seq continues past the last moof"
    );
    assert_eq!(
        current_segment,
        segments.last().unwrap().segment_seq + 1,
        "current_segment is the segment after the last emitted one"
    );
    assert_eq!((next_seq, current_segment), (7, 3));

    let mut resumed = LlHlsSegmenter::with_part_target_resuming(
        vec![video_track()],
        timescale(90_000),
        Duration::from_millis(600),
        Duration::from_millis(200),
        transmux::ll_hls::Resume::numbered(next_seq, current_segment),
        test_harness::pending_limits(),
    )
    .expect("resumed segmenter");
    for i in 0..8u8 {
        resumed
            .push(TrackId::new(1), timed_video(i as i64 * 3600, 3600, i == 0))
            .unwrap();
    }
    let resumed_parts = resumed.take_ready_parts();
    assert_eq!(resumed_parts.len(), 1);
    assert_eq!(
        mfhd_seq(&resumed_parts[0].bytes),
        next_seq,
        "the rebuilt segmenter's first part continues the sequence"
    );
}

#[test]
fn the_published_constructor_keeps_its_signature_and_meaning() {
    let mut seg = LlHlsSegmenter::with_part_target_at(
        vec![video_track()],
        timescale(90_000),
        Duration::from_millis(600),
        Duration::from_millis(200),
        7,
        3,
        test_harness::pending_limits(),
    )
    .expect("segmenter");
    assert_eq!(seg.next_sequence_numbers(), (7, 3));
    for i in 0..8u8 {
        seg.push(TrackId::new(1), timed_video(i as i64 * 3600, 3600, i == 0))
            .unwrap();
    }
    let parts = seg.take_ready_parts();
    assert_eq!(mfhd_seq(&parts[0].bytes), 7);
}

#[test]
fn deferred_part_is_emitted_only_on_the_next_anchor_sample() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track(), audio_track()],
        timescale(90_000),
        Duration::from_secs(2),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .expect("LL-HLS segmenter");
    let video = TrackId::new(1);
    let audio = TrackId::new(2);

    for i in 0..49u8 {
        seg.push(video, timed_video(i as i64 * 3600, 3600, i == 0))
            .unwrap();
    }
    let _ = seg.take_ready_parts();
    // The 50th frame reaches the 2 s segment target exactly and its part
    // boundary would drain every anchor sample, so the part is held back.
    seg.push(video, timed_video(49 * 3600, 3600, false))
        .unwrap();
    assert!(
        seg.take_ready_parts().is_empty(),
        "a part that would leave an empty anchor tail is deferred"
    );

    seg.push(
        audio,
        Sample::new(vec![7u8; 8], None, None, Some(1920), true).expect("valid timing"),
    )
    .unwrap();
    assert!(
        seg.take_ready_parts().is_empty(),
        "an audio sample must not release the deferred part"
    );

    seg.push(video, timed_video(50 * 3600, 3600, false))
        .unwrap();
    let parts = seg.take_ready_parts();
    assert_eq!(parts.len(), 1, "the next anchor sample releases the part");
    assert_eq!(
        part_sample_count(&parts[0].bytes, 1),
        5,
        "the deferred part carries the five video AUs before the boundary"
    );
}

fn already_cut_error(err: transmux::Error) -> bool {
    matches!(&err, transmux::Error::InvalidInput(msg) if msg.contains("already cut on its own"))
}

#[test]
fn follow_refuses_each_already_cut_condition() {
    let new = || {
        LlHlsSegmenter::with_part_target(
            vec![video_track()],
            timescale(90_000),
            Duration::from_secs(1),
            Duration::from_millis(200),
            test_harness::pending_limits(),
        )
        .expect("LL-HLS segmenter")
    };
    let plan = || transmux::ll_hls::CutPlan::new(1, 0, 90_000, Vec::new()).expect("cut plan");

    // (a) a finished segment is still queued in `ready`.
    let mut ready = new();
    for i in 0..26u8 {
        ready
            .push(
                TrackId::new(1),
                timed_video(i as i64 * 3600, 3600, i % 25 == 0),
            )
            .unwrap();
    }
    assert!(already_cut_error(ready.follow(plan()).unwrap_err()));

    // (b) a part was emitted and the queue drained: `part_start > 0`.
    let mut part = new();
    for i in 0..8u8 {
        part.push(TrackId::new(1), timed_video(i as i64 * 3600, 3600, i == 0))
            .unwrap();
    }
    let _ = part.take_ready_parts();
    assert!(already_cut_error(part.follow(plan()).unwrap_err()));

    // (c) a segment closed and was drained: `seg_base_decode > 0`.
    let mut closed = new();
    for i in 0..26u8 {
        closed
            .push(
                TrackId::new(1),
                timed_video(i as i64 * 3600, 3600, i % 25 == 0),
            )
            .unwrap();
    }
    let _ = closed.take_ready_parts();
    let _ = closed.take_ready_segments();
    assert!(already_cut_error(closed.follow(plan()).unwrap_err()));

    // Control: a fresh segmenter accepts the plan.
    assert!(new().follow(plan()).is_ok());
}

#[test]
fn parts_and_segments_never_carry_a_traf_for_a_sample_less_track() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track(), audio_track()],
        timescale(90_000),
        Duration::from_secs(10),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .expect("LL-HLS segmenter");
    for i in 0..8u8 {
        seg.push(TrackId::new(1), timed_video(i as i64 * 3600, 3600, i == 0))
            .unwrap();
    }
    let parts = seg.take_ready_parts();
    assert!(!parts.is_empty());
    assert_eq!(
        traf_count(&parts[0].bytes),
        1,
        "an audio track with no sample before the part boundary must not get an empty traf"
    );
    seg.flush().unwrap();
    let segments = seg.take_ready_segments();
    assert_eq!(
        traf_count(&segments[0].bytes),
        1,
        "an audio track with no sample in the segment must not get an empty traf"
    );
}

#[test]
fn mfhd_sequence_numbers_increase_by_one_along_every_path() {
    let expected_parts = [1u32, 2, 3, 4, 5, 6];
    let expected_segments = [1u32, 4];

    // Leader via push/flush.
    let mut leader = video_600ms_segmenter();
    let frames: Vec<Sample> = (0..30)
        .map(|i| timed_video(i * 3600, 3600, i % 15 == 0))
        .collect();
    for s in &frames {
        leader.push(TrackId::new(1), s.clone()).unwrap();
    }
    leader.flush().unwrap();
    let leader_parts = leader.take_ready_parts();
    let leader_segments = leader.take_ready_segments();
    assert_eq!(
        leader_parts
            .iter()
            .map(|p| mfhd_seq(&p.bytes))
            .collect::<Vec<_>>(),
        expected_parts
    );
    assert_eq!(
        leader_segments
            .iter()
            .map(|s| mfhd_seq(&s.bytes))
            .collect::<Vec<_>>(),
        expected_segments
    );
    for segment in &leader_segments {
        let moofs = top_boxes(&segment.bytes)
            .into_iter()
            .filter(|(kind, _)| kind == b"moof")
            .count();
        assert_eq!(
            moofs, segment.part_count as usize,
            "one moof per part, so the segment is the parts' concatenation"
        );
    }

    // Follower via whole-segment plans.
    let plans = two_three_part_plans();
    let mut follow = video_600ms_segmenter();
    follow.follow(plans[0].clone()).unwrap();
    for s in &frames[..15] {
        follow.push(TrackId::new(1), s.clone()).unwrap();
    }
    follow.follow(plans[1].clone()).unwrap();
    for s in &frames[15..] {
        follow.push(TrackId::new(1), s.clone()).unwrap();
    }
    follow.flush().unwrap();
    assert_eq!(
        follow
            .take_ready_parts()
            .iter()
            .map(|p| mfhd_seq(&p.bytes))
            .collect::<Vec<_>>(),
        expected_parts
    );
    assert_eq!(
        follow
            .take_ready_segments()
            .iter()
            .map(|s| mfhd_seq(&s.bytes))
            .collect::<Vec<_>>(),
        expected_segments
    );

    // Follower via incremental part cuts.
    let mut increment = video_600ms_segmenter();
    let cuts = [
        (1u64, 0usize, 0i64),
        (1, 1, 18_000),
        (1, 2, 36_000),
        (2, 0, 54_000),
        (2, 1, 72_000),
        (2, 2, 90_000),
    ];
    let mut next = 0usize;
    for (msn, index, start) in cuts {
        while next < frames.len() && frames[next].timing.and_then(|t| t.dts()).unwrap() < start {
            increment
                .push(TrackId::new(1), frames[next].clone())
                .unwrap();
            next += 1;
        }
        increment
            .follow_part(
                broadcast_hls::MediaSequence::new(msn),
                broadcast_hls::PartIndex::new(index as u32),
                start,
                timescale(90_000),
            )
            .unwrap();
    }
    for s in &frames[next..] {
        increment.push(TrackId::new(1), s.clone()).unwrap();
    }
    increment.flush().unwrap();
    assert_eq!(
        increment
            .take_ready_parts()
            .iter()
            .map(|p| mfhd_seq(&p.bytes))
            .collect::<Vec<_>>(),
        expected_parts
    );
    assert_eq!(
        increment
            .take_ready_segments()
            .iter()
            .map(|s| mfhd_seq(&s.bytes))
            .collect::<Vec<_>>(),
        expected_segments
    );
}

#[test]
fn leader_tfdt_continues_across_segments_and_parts() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(90_000),
        Duration::from_secs(1),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .expect("LL-HLS segmenter");
    for i in 0..100i64 {
        seg.push(TrackId::new(1), timed_video(i * 3600, 3600, i % 25 == 0))
            .unwrap();
    }
    seg.flush().unwrap();
    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();
    assert_eq!(segments.len(), 4);

    for (k, segment) in segments.iter().enumerate() {
        let segment_start = k as u64 * 90_000;
        assert_eq!(
            part_tfdt_for(&segment.bytes, 1),
            Some(segment_start),
            "segment {k} must open at its own timeline position"
        );
        let seg_parts: Vec<_> = parts
            .iter()
            .filter(|p| p.segment_seq == segment.segment_seq)
            .collect();
        assert_eq!(seg_parts.len(), 5, "segment {k} has five parts");
        for (j, part) in seg_parts.iter().enumerate() {
            assert_eq!(
                part_tfdt_for(&part.bytes, 1),
                Some(segment_start + j as u64 * 18_000),
                "segment {k} part {j} continues the part timeline"
            );
        }
    }
}

// ===========================================================================
// observe_frame: 85% band, trigger retuning and the retune give-up
// ===========================================================================

fn jittered_segmenter(part_target: Duration) -> LlHlsSegmenter {
    LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(90_000),
        Duration::from_secs(60),
        part_target,
        test_harness::pending_limits(),
    )
    .expect("LL-HLS segmenter")
}

fn push_durations(seg: &mut LlHlsSegmenter, durations: &[u32]) {
    for (i, d) in durations.iter().enumerate() {
        let sample =
            Sample::new(vec![0u8; 16], None, None, Some(*d), i == 0).expect("valid timing");
        seg.push(TrackId::new(1), sample).unwrap();
    }
}

#[test]
fn a_grid_below_the_85_percent_band_keeps_the_configured_target() {
    let durations: Vec<u32> = (0..40)
        .map(|i| if i % 2 == 0 { 3000 } else { 4000 })
        .collect();
    let mut seg = jittered_segmenter(Duration::from_millis(200));
    push_durations(&mut seg, &durations);
    assert_eq!(seg.part_target(), Duration::from_millis(200));
    for part in seg.take_ready_parts() {
        assert!(part.duration <= Duration::from_millis(200));
    }
}

#[test]
fn the_85_percent_band_edge_accepts_the_grid() {
    let durations: Vec<u32> = (0..40)
        .map(|i| if i % 2 == 0 { 1800 } else { 1900 })
        .collect();
    let mut seg = jittered_segmenter(Duration::from_millis(120));
    push_durations(&mut seg, &durations);
    assert_eq!(
        seg.part_target(),
        Duration::from_millis(134),
        "lo*100 == hi*85 is inside the band, so the target is retuned to whole frames"
    );
}

#[test]
fn a_grid_just_below_the_85_percent_band_keeps_the_configured_target() {
    let durations: Vec<u32> = (0..40)
        .map(|i| if i % 2 == 0 { 1800 } else { 1901 })
        .collect();
    let mut seg = jittered_segmenter(Duration::from_millis(120));
    push_durations(&mut seg, &durations);
    assert_eq!(seg.part_target(), Duration::from_millis(120));
}

#[test]
fn sixty_fps_parts_are_cut_on_their_eleventh_frame() {
    let durations = frame_ticks(60_000, 1001, 240);
    let mut seg = jittered_segmenter(Duration::from_millis(200));
    let mut cut_at = Vec::new();
    for (i, d) in durations.iter().enumerate() {
        let sample =
            Sample::new(vec![0u8; 16], None, None, Some(*d), i == 0).expect("valid timing");
        seg.push(TrackId::new(1), sample).unwrap();
        if !seg.take_ready_parts().is_empty() {
            cut_at.push(i);
        }
    }
    assert_eq!(seg.part_target(), Duration::from_millis(200));
    assert!(cut_at.len() > 10, "expected many parts, got {cut_at:?}");
    assert!(
        cut_at.iter().all(|i| i % 11 == 10),
        "59.94 fps parts must be cut on their eleventh frame: {cut_at:?}"
    );
}

#[test]
fn a_wide_band_grid_does_not_lower_the_trigger() {
    let durations: Vec<u32> = (0..80)
        .map(|i| if i % 2 == 0 { 20_000 } else { 19_000 })
        .collect();
    let mut seg = jittered_segmenter(Duration::from_millis(1640));
    let mut cut_at = Vec::new();
    for (i, d) in durations.iter().enumerate() {
        let sample =
            Sample::new(vec![0u8; 16], None, None, Some(*d), i == 0).expect("valid timing");
        seg.push(TrackId::new(1), sample).unwrap();
        if !seg.take_ready_parts().is_empty() {
            cut_at.push(i);
        }
    }
    assert_eq!(seg.part_target(), Duration::from_millis(1640));
    assert_eq!(
        &cut_at[..2],
        &[7, 14],
        "the worst-case floor does not fit the band, so the trigger stays at the target"
    );
}

#[test]
fn the_retune_gives_up_when_the_grid_is_too_loose() {
    let durations: Vec<u32> = (0..40)
        .map(|i| if i % 2 == 0 { 1800 } else { 1900 })
        .collect();
    let mut seg = jittered_segmenter(Duration::from_millis(144));
    push_durations(&mut seg, &durations);
    assert_eq!(
        seg.part_target(),
        Duration::from_millis(144),
        "a grid where the floor's worst case already spans frames*lo must not be retuned"
    );
}

#[test]
fn a_part_that_leaves_a_remainder_is_emitted_at_once() {
    let durations: Vec<u32> = (0..8)
        .map(|i| if i % 2 == 0 { 3000 } else { 4000 })
        .collect();
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(90_000),
        Duration::from_millis(100),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .expect("LL-HLS segmenter");
    push_durations(&mut seg, &durations);
    assert!(
        !seg.take_ready_parts().is_empty(),
        "the part leaves one sample for the segment tail, so it is not deferred"
    );
}

#[test]
fn a_first_sample_longer_than_the_part_target_is_its_own_part() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(90_000),
        Duration::from_secs(60),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .expect("LL-HLS segmenter");
    let durations = [2250u32, 45_000, 2250, 2250, 2250, 2250, 2250, 2250];
    push_durations(&mut seg, &durations);
    let _ = seg.take_ready_parts();
    push_durations(&mut seg, &[2250]);
    let parts = seg.take_ready_parts();
    assert_eq!(
        parts.len(),
        1,
        "the 500 ms sample is carried as its own part, not dropped"
    );
    assert_eq!(
        parts[0].duration,
        Duration::from_millis(500),
        "the part is the long sample's own span"
    );
}

/// Video-only parts and segments of pictures that last `durations` (90 kHz
/// ticks), a key frame every `gop`, in segments of 2 s.
fn cut_pictures(
    durations: &[u32],
    gop: usize,
    part_target: Duration,
) -> (
    LlHlsSegmenter,
    Vec<transmux::ll_hls::PartInfo>,
    Vec<transmux::ll_hls::SegmentInfo>,
) {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(90_000),
        Duration::from_secs(2),
        part_target,
        test_harness::pending_limits(),
    )
    .expect("LL-HLS segmenter");
    let mut dts = 0i64;
    for (i, &lasts) in durations.iter().enumerate() {
        seg.push(TrackId::new(1), timed_video(dts, lasts, i % gop == 0))
            .unwrap();
        dts += i64::from(lasts);
    }
    seg.flush().unwrap();
    let (parts, segments) = (seg.take_ready_parts(), seg.take_ready_segments());
    (seg, parts, segments)
}

/// Every segment's first part starts (`tfdt`) where the segments before it
/// stated time up to: no media is left for a later segment to state.
fn assert_segments_start_where_stated(
    what: &str,
    parts: &[transmux::ll_hls::PartInfo],
    segments: &[transmux::ll_hls::SegmentInfo],
) {
    let mut stated = Duration::ZERO;
    for segment in segments {
        let first = parts
            .iter()
            .find(|p| p.segment_seq == segment.segment_seq)
            .expect("a part");
        let starts = part_tfdt_for(&first.bytes, 1).expect("tfdt");
        let starts = Duration::from_nanos(starts * 1_000_000_000 / 90_000);
        assert!(
            starts.abs_diff(stated) < Duration::from_micros(20),
            "{what}: segment {} starts at {starts:?}, {stated:?} stated before it",
            segment.segment_seq
        );
        stated += segment.duration;
    }
}

/// #5377: among 40 ms pictures one of 120 ms leaves no cut between 85% and
/// 100% of the part target (0.40 s or 0.52 s at 0.5 s). The part takes the
/// picture that crosses the target and states the target; the next part
/// states the rest with its own media. Every part fits the band, the parts
/// add up to their segment and no segment leaves media for the next to state.
#[test]
fn a_picture_that_crosses_the_part_target_is_made_up_by_the_next_part() {
    const LONG_EVERY: usize = 74;
    let durations: Vec<u32> = (1..=600)
        .map(|i| if i % LONG_EVERY == 0 { 10_800 } else { 3_600 })
        .collect();
    for ms in [500, 334, 200] {
        let what = format!("a 120 ms picture every {LONG_EVERY} at {ms} ms");
        let (seg, parts, segments) = cut_pictures(&durations, 50, Duration::from_millis(ms));
        test_harness::ll_hls::assert_parts_fit(&what, &parts, &segments, seg.part_target());
        assert!(parts.iter().all(|p| p.finding.is_none()), "{what}");
        assert_segments_start_where_stated(&what, &parts, &segments);
        let pictures: usize = parts.iter().map(|p| part_sample_count(&p.bytes, 1)).sum();
        assert_eq!(pictures, durations.len(), "{what}: every picture once");
    }
}

/// Pictures of 500 ms at a 500 ms part target, one of them lasting through a
/// hole of 172 ms: a picture longer than the target fits no part, so the part
/// that holds it states its own time, over the target, and every other part
/// states the target.
#[test]
fn a_picture_longer_than_the_part_target_states_its_own_time() {
    const PICTURE: u32 = 45_000;
    const HOLE: u32 = 15_480;
    let mut durations = [PICTURE; 24];
    durations[5] += HOLE;
    let target = Duration::from_millis(500);
    let (_, parts, segments) = cut_pictures(&durations, 4, target);
    assert_segments_start_where_stated("a 172 ms hole", &parts, &segments);
    let stated: Vec<Duration> = parts.iter().map(|p| p.duration).collect();
    let mut expected = [target; 24];
    expected[5] = Duration::from_millis(672);
    assert_eq!(stated, expected);
}

/// Pictures of 500 ms at a 250 ms part target: no part states the target and
/// leaves the rest of its picture to the next one, which no picture makes up
/// for.
#[test]
fn pictures_longer_than_the_part_target_state_their_own_time() {
    let (_, parts, segments) = cut_pictures(&[45_000; 12], 4, Duration::from_millis(250));
    assert_segments_start_where_stated("500 ms pictures", &parts, &segments);
    assert_eq!(parts.len(), 12);
    assert!(
        parts
            .iter()
            .all(|p| p.duration == Duration::from_millis(500))
    );
}

/// Fuzz target `transmux_ll_hls_segmenter` (#4986): a coarse anchor timescale
/// floors the part target to whole ticks, so a 30 ms target on a 25 Hz track
/// became one 40 ms tick and every 40 ms part passed as fitting. A part over
/// the advertised `PART-TARGET` is reported, whatever the track's clock.
#[test]
fn a_part_over_the_target_on_a_coarse_clock_is_reported() {
    let mut spec = video_track();
    spec.timescale = timescale(25);
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![spec],
        timescale(1000),
        Duration::from_secs(60),
        Duration::from_millis(30),
        test_harness::pending_limits(),
    )
    .expect("LL-HLS segmenter");
    for i in 0..12i64 {
        let sample = Sample::new(vec![0; 4], Some(i), Some(i), Some(1), i == 0).unwrap();
        seg.push(TrackId::new(1), sample).unwrap();
    }
    let parts = seg.take_ready_parts();
    assert!(!parts.is_empty(), "parts are cut");
    for part in &parts {
        assert_eq!(part.duration, Duration::from_millis(40));
        assert!(part.duration > seg.part_target());
        let finding = part
            .finding
            .as_ref()
            .unwrap_or_else(|| panic!("part {} overruns unreported", part.part_index.value()));
        assert_eq!(finding.what(), transmux::ll_hls::PART_TARGET_UNFIT);
    }
}

#[test]
fn a_probe_that_gives_up_cuts_parts_without_waiting_for_eight_frames() {
    let mut seg = jittered_segmenter(Duration::from_millis(200));
    let mut dts = 0i64;
    let mut first_cut = None;
    // Sixteen samples carry only three positive dts deltas: the probe gives up.
    for i in 0..16u8 {
        if i >= 13 {
            dts += 3600;
        }
        seg.push(
            TrackId::new(1),
            Sample::new(vec![0u8; 16], Some(dts), None, None, false).expect("valid timing"),
        )
        .unwrap();
        if !seg.take_ready_parts().is_empty() {
            first_cut = Some(i);
        }
    }
    assert!(
        first_cut.is_none(),
        "no part cuts while the probe is measuring"
    );
    let mut regular = 16u8;
    loop {
        dts += 3600;
        seg.push(
            TrackId::new(1),
            Sample::new(vec![0u8; 16], Some(dts), None, None, false).expect("valid timing"),
        )
        .unwrap();
        if !seg.take_ready_parts().is_empty() {
            first_cut = Some(regular);
            break;
        }
        regular += 1;
        assert!(regular < 40, "the probe never gave up");
    }
    assert_eq!(
        first_cut,
        Some(17),
        "after give-up the part is cut when the accumulated span reaches 200 ms"
    );
}

#[test]
fn dts_only_samples_still_retune_the_part_target() {
    let durations = frame_ticks(24_000, 1001, 120);
    let mut seg = jittered_segmenter(Duration::from_millis(200));
    let mut dts = 0i64;
    for &d in &durations {
        seg.push(
            TrackId::new(1),
            Sample::new(vec![0u8; 16], Some(dts), None, None, false).expect("valid timing"),
        )
        .unwrap();
        dts += i64::from(d);
    }
    assert_eq!(
        seg.part_target(),
        Duration::from_millis(209),
        "a zero elapsed first sample must not be counted as the shortest frame"
    );
}

#[test]
fn cut_plan_starts_come_from_accumulated_durations_without_a_dts() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(90_000),
        Duration::from_secs(1),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .expect("LL-HLS segmenter");
    seg.record_cuts();
    for i in 0..100u8 {
        let sample =
            Sample::new(vec![0u8; 16], None, None, Some(3600), i % 25 == 0).expect("valid timing");
        seg.push(TrackId::new(1), sample).unwrap();
    }
    seg.flush().unwrap();
    let plans = seg.take_ready_cut_plans();
    assert_eq!(plans.len(), 4);
    assert_eq!(
        plans.iter().map(|p| p.segment_start).collect::<Vec<_>>(),
        vec![0, 90_000, 180_000, 270_000]
    );
}

// ── Issue #4154: a break closes the open segment (and parts) and marks next ─

fn ll_stage(two: &crate::discontinuity::TwoSource) -> LlHlsSegmenter {
    LlHlsSegmenter::with_part_target(
        two.media.tracks.iter().map(|t| t.spec.clone()).collect(),
        timescale(1000),
        Duration::from_millis(1200),
        Duration::from_millis(500),
        test_harness::pending_limits(),
    )
    .expect("LL-HLS segmenter")
}

fn split_outputs(
    outputs: Vec<transmux::ll_hls::LlHlsStageOutput>,
) -> (
    Vec<transmux::ll_hls::PartInfo>,
    Vec<transmux::ll_hls::SegmentInfo>,
) {
    let mut parts = Vec::new();
    let mut segments = Vec::new();
    for output in outputs {
        match output {
            transmux::ll_hls::LlHlsStageOutput::Part(part) => parts.push(part),
            transmux::ll_hls::LlHlsStageOutput::Segment(segment) => segments.push(segment),
            _ => {}
        }
    }
    (parts, segments)
}

/// The trailing segment of the first source is closed at the break (so the
/// jump is never inside one segment's part timeline), and only the segment
/// that follows is flagged — which `broadcast-hls` renders as
/// `#EXT-X-DISCONTINUITY` and parses back.
#[test]
fn a_forward_break_closes_the_open_segment_and_marks_the_next() {
    use broadcast_core::stage::Stage;
    use broadcast_hls::{MediaPlaylist, MediaSegment};
    use transmux::mux_stage::MuxInput;

    let two = crate::discontinuity::forward();
    let mut stage = ll_stage(&two);
    let outputs = crate::discontinuity::drive_fixed(&mut stage, &two, None).expect("LL-HLS drive");
    let (parts, segments) = split_outputs(outputs);
    assert!(
        segments.len() >= 2,
        "the break must not be inside one segment"
    );
    let marked: Vec<_> = segments.iter().filter(|s| s.discontinuous).collect();
    assert_eq!(
        marked.len(),
        1,
        "exactly one segment opens the new timeline"
    );
    let marked_seq = marked[0].segment_seq;
    assert!(
        marked_seq > segments[0].segment_seq,
        "the break's segment is not the first one"
    );
    assert!(
        !parts.is_empty(),
        "the closed segments are made of independently addressable parts"
    );
    assert!(
        marked[0].duration < Duration::from_secs(5),
        "the break's jump is not counted as one long segment: {:?}",
        marked[0].duration
    );

    let media: Vec<MediaSegment> = segments
        .iter()
        .map(|segment| MediaSegment {
            uri: format!("s{}.m4s", segment.segment_seq),
            duration: DecimalSeconds::from_duration(segment.duration),
            discontinuous: segment.discontinuous,
            ..Default::default()
        })
        .collect();
    let playlist = MediaPlaylist {
        version: 9,
        target_duration: 2,
        msn: broadcast_hls::MediaSequence::new(u64::from(segments[0].segment_seq)),
        discontinuity_sequence: 0,
        segments: media,
        endlist: true,
        ..Default::default()
    };
    let text = playlist.to_m3u8().expect("playlist renders");
    assert_eq!(
        text.matches("#EXT-X-DISCONTINUITY\n").count(),
        1,
        "exactly one tag:\n{text}"
    );
    let parsed = MediaPlaylist::parse(&text, &test_harness::limits::hls())
        .expect("broadcast-hls parses its own playlist");
    let flagged: Vec<_> = parsed
        .segments
        .iter()
        .filter(|segment| segment.discontinuous)
        .collect();
    assert_eq!(flagged.len(), 1, "the mark survives a parse");

    let mut first_break = stage;
    first_break
        .feed(
            MuxInput::Discontinuity { track: None },
            broadcast_core::stage::Instant::ZERO,
        )
        .expect("a break before the first sample is expressible");
    let outputs = crate::discontinuity::drive_media_fixed(&mut first_break, &two.media)
        .expect("drive with a break at the very start");
    let (_, segments) = split_outputs(outputs);
    assert!(
        segments[0].discontinuous,
        "a break as the first input marks the first segment"
    );
    assert!(
        segments[1..].iter().all(|segment| !segment.discontinuous),
        "and only the first"
    );
}

/// A changed track description cannot be carried by the open segmenter
/// (a new init is `#EXT-X-MAP` territory): the stage refuses it, before or
/// after a break, rather than writing a segment under the wrong map.
#[test]
fn a_changed_track_description_after_a_break_is_refused() {
    use broadcast_core::stage::Stage;
    use transmux::mux_stage::MuxInput;

    let two = crate::discontinuity::forward();
    let mut stage = ll_stage(&two);
    let first = two.media.tracks[0].spec.clone();
    stage
        .feed(
            MuxInput::Sample {
                track: first.track_id,
                sample: two.media.tracks[0].samples[0].clone(),
            },
            broadcast_core::stage::Instant::ZERO,
        )
        .expect("first sample");
    stage
        .feed(
            MuxInput::Discontinuity { track: None },
            broadcast_core::stage::Instant::ZERO,
        )
        .expect("break");
    let error = stage
        .feed(
            MuxInput::Track(Box::new(first)),
            broadcast_core::stage::Instant::ZERO,
        )
        .expect_err("the track set is fixed at construction");
    assert!(
        matches!(&error, transmux::error::Error::TrackSetFixed { stage, .. } if *stage == "ll-hls"),
        "the refusal names the reason: {error:?}"
    );
}

// ===========================================================================
// Reordered video (issue #4651): a part is a stretch of the presentation
// timeline, so its stated duration is its presentation span and the parts tile
// the parent segment's.
// ===========================================================================

const FRAME: i64 = VID_DUR as i64;

fn reordered_sample(index: u8, dts_frames: i64, pts_frames: i64, sync: bool) -> Sample {
    Sample::new(
        vec![index; 4],
        Some(dts_frames * FRAME),
        Some(pts_frames * FRAME),
        Some(VID_DUR),
        sync,
    )
    .expect("valid timing")
}

fn ibbp_presentation(first: i64, gops_of_three: i64) -> Vec<i64> {
    let mut pts = vec![first];
    for m in 0..gops_of_three {
        let base = first + 3 * m;
        pts.extend([base + 3, base + 1, base + 2]);
    }
    pts
}

fn ibp_presentation(first: i64, pairs: i64) -> Vec<i64> {
    let mut pts = vec![first];
    for m in 0..pairs {
        let base = first + 2 * m;
        pts.extend([base + 2, base + 1]);
    }
    pts
}

fn pyramid_presentation() -> Vec<i64> {
    const OFFSETS: [i64; 24] = [
        2, 5, 2, 0, 1, 3, 1, 4, 1, 1, 5, 2, 0, 1, 4, 1, 1, 5, 2, 0, 1, 4, 1, 1,
    ];
    OFFSETS
        .iter()
        .enumerate()
        .map(|(i, offset)| i as i64 + offset)
        .collect()
}

struct CutPart {
    duration: Duration,
    independent: bool,
    samples: Vec<usize>,
    finding: Option<broadcast_core::damage::Damage>,
}

fn cut_reordered(
    presentation: &[i64],
    first_dts_frames: i64,
    segment: Duration,
    part: Duration,
) -> Vec<CutPart> {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        segment,
        part,
        test_harness::pending_limits(),
    )
    .unwrap();
    for (i, pts) in presentation.iter().enumerate() {
        seg.push(
            TrackId::new(1),
            reordered_sample(i as u8, first_dts_frames + i as i64, *pts, i == 0),
        )
        .unwrap();
    }
    let next_idr = presentation.iter().max().copied().unwrap() + 1;
    seg.push(
        TrackId::new(1),
        reordered_sample(
            200,
            first_dts_frames + presentation.len() as i64,
            next_idr,
            true,
        ),
    )
    .unwrap();
    seg.flush().unwrap();
    seg.take_ready_parts()
        .into_iter()
        .filter(|p| p.segment_seq == 1)
        .map(|p| {
            let mdat = find_box_body(&p.bytes, b"mdat").expect("mdat");
            CutPart {
                duration: p.duration,
                independent: p.independent,
                samples: mdat.chunks(4).map(|c| usize::from(c[0])).collect(),
                finding: p.finding.clone(),
            }
        })
        .collect()
}

fn assert_parts_state_their_samples(
    parts: &[CutPart],
    presentation: &[i64],
    part_target: Duration,
    context: &str,
) {
    assert!(parts.len() > 1, "{context}: the segment has several parts");
    let mut next = 0;
    for (n, part) in parts.iter().enumerate() {
        let expected = Duration::from_nanos(
            (part.samples.len() as i64 * FRAME) as u64 * 1_000_000_000 / 90_000,
        );
        assert!(
            part.duration.abs_diff(expected) < Duration::from_micros(1),
            "{context}: part {n} states {:?} for {} samples ({expected:?})",
            part.duration,
            part.samples.len()
        );
        assert_eq!(
            part.samples,
            (next..next + part.samples.len()).collect::<Vec<_>>(),
            "{context}: part {n} holds the next samples in decode order"
        );
        next += part.samples.len();
        let last = n + 1 == parts.len();
        assert!(
            part.duration <= part_target
                && (last
                    || part.independent
                    || part.duration.as_nanos() * 100 >= part_target.as_nanos() * 85),
            "{context}: part {n} lasts {:?} against the part target {part_target:?}",
            part.duration
        );
    }
    assert_eq!(
        next,
        presentation.len(),
        "{context}: every sample is in a part"
    );
}

#[test]
fn ibbp_parts_state_the_sum_of_their_samples() {
    let presentation = ibbp_presentation(2, 10);
    let parts = cut_reordered(
        &presentation,
        0,
        Duration::from_secs(1),
        Duration::from_millis(400),
    );
    assert_parts_state_their_samples(&parts, &presentation, Duration::from_millis(400), "IBBP");
    assert!(parts[0].independent && !parts[1].independent);
}

#[test]
fn ibp_parts_state_the_sum_of_their_samples() {
    let presentation = ibp_presentation(1, 15);
    let parts = cut_reordered(
        &presentation,
        0,
        Duration::from_secs(1),
        Duration::from_millis(400),
    );
    assert_parts_state_their_samples(&parts, &presentation, Duration::from_millis(400), "IBP");
}

#[test]
fn a_part_ends_inside_a_reorder_group_when_no_closed_boundary_fits_the_band() {
    let presentation = pyramid_presentation();
    let parts = cut_reordered(
        &presentation,
        0,
        Duration::from_millis(800),
        Duration::from_millis(400),
    );
    assert_parts_state_their_samples(&parts, &presentation, Duration::from_millis(400), "pyramid");
    assert_eq!(
        parts[0].samples.len(),
        12,
        "the last closed boundary, 10 frames, is under 85% of the 400 ms target"
    );
}

#[test]
fn a_negative_first_decode_time_cuts_the_same_way() {
    let presentation = ibbp_presentation(0, 10);
    let parts = cut_reordered(
        &presentation,
        -2,
        Duration::from_secs(1),
        Duration::from_millis(400),
    );
    assert_parts_state_their_samples(
        &parts,
        &presentation,
        Duration::from_millis(400),
        "negative first dts",
    );
}

#[test]
fn a_stream_without_reordering_cuts_where_it_always_did() {
    let presentation: Vec<i64> = (0..31).collect();
    let parts = cut_reordered(
        &presentation,
        0,
        Duration::from_secs(1),
        Duration::from_millis(400),
    );
    let sizes: Vec<usize> = parts.iter().map(|p| p.samples.len()).collect();
    assert_eq!(
        sizes,
        vec![12, 12, 7],
        "12 frames is the 400 ms part target"
    );
}

fn closed_only_at_group_end(base: i64, len: i64) -> Vec<i64> {
    let mut pts = vec![base + len - 1];
    pts.extend(base..base + len - 1);
    pts
}

#[test]
fn a_part_is_cut_inside_a_group_when_the_closed_boundaries_miss_the_band() {
    let mut presentation: Vec<i64> = (0..15).collect();
    presentation.extend(closed_only_at_group_end(15, 9));
    presentation.extend(closed_only_at_group_end(24, 11));
    presentation.extend(35..40);
    let parts = cut_reordered(
        &presentation,
        0,
        Duration::from_millis(1200),
        Duration::from_millis(500),
    );
    assert_parts_state_their_samples(
        &parts,
        &presentation,
        Duration::from_millis(500),
        "closed at 60% and 130%",
    );
    assert_eq!(
        parts[1].samples.len(),
        15,
        "the closed boundaries are 9 and 20 frames on: the part takes the 15 frames that fit the target"
    );
    assert!(parts[1].finding.is_none(), "{:?}", parts[1].finding);
}

/// Fuzz target `transmux_ll_hls_segmenter`: a segment closed by `Flush` and a
/// duration-less sample after it. The anchor clock charges the sample its dts
/// delta from the previous segment, so the segment stated 2 ticks and the part
/// cutter, whose clock had not seen the first segment's sample, found a zero
/// span, emitted no part and left the sample in no part.
#[test]
fn a_part_carries_the_span_a_duration_less_sample_adds_after_a_flush() {
    use broadcast_core::stage::{Instant, Stage};
    use transmux::ll_hls::LlHlsStageOutput;
    use transmux::mux_stage::MuxInput;

    let spec = video_track();
    let track = spec.track_id;
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![spec],
        timescale(1000),
        Duration::from_millis(500),
        Duration::from_millis(100),
        test_harness::pending_limits(),
    )
    .unwrap();
    let sample = |dts: i64| Sample::new(vec![0u8; 8], Some(dts), Some(dts), None, true).unwrap();
    for input in [
        MuxInput::Sample {
            track,
            sample: sample(0),
        },
        MuxInput::Flush,
        MuxInput::Sample {
            track,
            sample: sample(3000),
        },
        MuxInput::Flush,
    ] {
        seg.feed(input, Instant::ZERO).unwrap();
    }
    let mut parts = Vec::new();
    let mut segments = Vec::new();
    while let Some(out) = seg.poll() {
        match out {
            LlHlsStageOutput::Part(part) => parts.push(part),
            LlHlsStageOutput::Segment(segment) => segments.push(segment),
            _ => {}
        }
    }
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[1].duration, Duration::from_nanos(33_333_333));
    assert_eq!(
        segments[1].part_count, 1,
        "the second segment states a span and has a part"
    );
    assert_eq!(
        parts.len(),
        1,
        "the first segment holds one sample with no time and lists no part: a Partial Segment states a positive span"
    );
    assert!(segments[0].duration.is_zero());
    assert_eq!(segments[0].part_count, 0);
    assert_eq!(parts[0].duration, segments[1].duration);
}

const AUDIO_FRAME: u64 = 1024;
const AUDIO_RATE: u64 = 48_000;
const VIDEO_RATE: u64 = 90_000;

/// A track that joins after the first part opened starts at its real offset
/// on the shared timeline; every part must then carry only the audio whose
/// start lies inside the part's own window, so the parts tile the segment and
/// no audio is pulled forward into an earlier part than its time.
#[test]
fn a_late_track_lands_in_the_part_that_covers_its_time() {
    const JOIN_FRAME: u64 = 12;
    const AUDIO_LEAD_FRAMES: u64 = 8;
    const FRAMES: u8 = 60;
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track(), audio_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .unwrap();

    let join_ticks = JOIN_FRAME * u64::from(VID_DUR) * AUDIO_RATE / VIDEO_RATE;
    let mut audio_ticks = join_ticks;
    let mut audio_pushed = 0usize;
    for i in 0..FRAMES {
        if u64::from(i) == JOIN_FRAME {
            seg.set_start_decode_time(TrackId::new(2), join_ticks)
                .unwrap();
        }
        if u64::from(i) >= JOIN_FRAME {
            let video_end =
                (u64::from(i) + 1 + AUDIO_LEAD_FRAMES) * u64::from(VID_DUR) * AUDIO_RATE
                    / VIDEO_RATE;
            while audio_ticks < video_end {
                seg.push(
                    TrackId::new(2),
                    Sample::new(vec![audio_pushed as u8; 8], None, None, Some(1024), true)
                        .expect("valid timing"),
                )
                .unwrap();
                audio_ticks += AUDIO_FRAME;
                audio_pushed += 1;
            }
        }
        seg.push(TrackId::new(1), vsample(i % 30 == 0, i)).unwrap();
    }
    seg.flush().unwrap();
    let parts = seg.take_ready_parts();
    let mut audio_seen = 0usize;
    for (i, p) in parts.iter().enumerate() {
        let Some(audio_start) = part_tfdt_for(&p.bytes, 2) else {
            continue;
        };
        audio_seen += part_sample_count(&p.bytes, 2);
        let closes_segment = parts
            .get(i + 1)
            .is_none_or(|next| next.segment_seq != p.segment_seq);
        if closes_segment {
            continue;
        }
        let video_start = part_tfdt_for(&p.bytes, 1).expect("video in every part");
        let video_len =
            part_sample_count(&p.bytes, 1) as u64 * u64::from(VID_DUR) * AUDIO_RATE / VIDEO_RATE;
        let window_start = video_start * AUDIO_RATE / VIDEO_RATE;
        let window_end = window_start + video_len;
        let audio_len = part_sample_count(&p.bytes, 2) as u64 * AUDIO_FRAME;
        assert!(
            audio_start + AUDIO_FRAME > window_start && audio_start < window_end,
            "part {i}: audio starts at {audio_start} outside the part window {window_start}..{window_end}"
        );
        assert!(
            audio_start + audio_len < window_end + AUDIO_FRAME,
            "part {i}: audio ends at {} past the part window end {window_end}",
            audio_start + audio_len
        );
    }
    assert_eq!(
        audio_seen, audio_pushed,
        "every audio sample in exactly one part"
    );
}

fn ll_hls_playlist_over(samples: Vec<(bool, Sample)>) -> (String, Vec<(String, Vec<u8>)>) {
    use broadcast_core::stage::{Instant, Stage};
    use transmux::ll_hls::LlHlsStageOutput;
    use transmux::mux_stage::MuxInput;

    let media = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"))
        .expect("demux TS");
    let video = media
        .tracks
        .iter()
        .find(|track| track.spec.config.is_video())
        .expect("a video track");
    let track = video.spec.track_id;
    let part_target = Duration::from_millis(500);
    let mut stage = LlHlsSegmenter::with_part_target(
        vec![video.spec.clone()],
        timescale(1000),
        Duration::from_secs(1),
        part_target,
        test_harness::pending_limits(),
    )
    .unwrap();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    files.push(("init.mp4".into(), stage.init_segment().unwrap()));
    let mut open_parts = Vec::new();
    let mut segments = Vec::new();
    let drain = |stage: &mut LlHlsSegmenter,
                 files: &mut Vec<(String, Vec<u8>)>,
                 open_parts: &mut Vec<broadcast_hls::PartSpec>,
                 segments: &mut Vec<MediaSegment>| {
        while let Some(out) = stage.poll() {
            match out {
                LlHlsStageOutput::Part(part) => {
                    let name = format!("seg{}.{}.m4s", part.segment_seq, part.part_index.value());
                    files.push((name.clone(), part.bytes.to_vec()));
                    open_parts.push(
                        broadcast_hls::PartSpec::new(
                            name,
                            DecimalSeconds::from_duration(part.duration),
                        )
                        .with_independent(part.independent),
                    );
                }
                LlHlsStageOutput::Segment(segment) => {
                    let name = format!("seg{}.m4s", segment.segment_seq);
                    files.push((name.clone(), segment.bytes.to_vec()));
                    segments.push(MediaSegment {
                        uri: name,
                        duration: DecimalSeconds::from_duration(segment.duration),
                        discontinuous: segment.discontinuous,
                        parts: core::mem::take(open_parts),
                        map: Some(
                            broadcast_hls::MapTag {
                                uri: "init.mp4".into(),
                                byte_range: None,
                                extra_attrs: Vec::new(),
                            }
                            .into(),
                        ),
                        ..Default::default()
                    });
                }
                _ => {}
            }
        }
    };
    for (flush_after, sample) in samples {
        stage
            .feed(MuxInput::Sample { track, sample }, Instant::ZERO)
            .unwrap();
        if flush_after {
            stage.feed(MuxInput::Flush, Instant::ZERO).unwrap();
        }
        drain(&mut stage, &mut files, &mut open_parts, &mut segments);
    }
    stage.finish().unwrap();
    drain(&mut stage, &mut files, &mut open_parts, &mut segments);
    let first_seq = segments[0]
        .uri
        .strip_prefix("seg")
        .and_then(|rest| rest.strip_suffix(".m4s"))
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let target = segments
        .iter()
        .map(|s| s.duration.get())
        .fold(1.0f64, f64::max)
        .ceil() as u32;
    let playlist = MediaPlaylist {
        version: 9,
        target_duration: target,
        msn: broadcast_hls::MediaSequence::new(first_seq),
        segments,
        endlist: true,
        low_latency: Some(
            LowLatencyConfig::default()
                .with_part_target(DecimalSeconds::from_duration(part_target))
                .with_part_hold_back(DecimalSeconds::from_duration(part_target * 3))
                .with_can_block_reload(false),
        ),
        ..Default::default()
    };
    (playlist.to_m3u8().unwrap(), files)
}

/// A segment that states no time on any track lists no part (a part of no
/// duration is one Apple's `mediastreamvalidator` objects to, "#EXT-X-PART
/// partial segment must have positive duration"; the held text makes the tag
/// optional, `private/specs-verified/hls/ietf/rfc8216bis-playlist-tags.md`
/// section 4.4.4.9) and its samples stay in the segment file. Skips loudly
/// without the validator.
#[test]
fn a_segment_with_no_time_passes_the_hls_validator_with_no_part() {
    if !test_fixtures::process::msv::available() {
        eprintln!(
            "SKIP a_segment_with_no_time_passes_the_hls_validator_with_no_part: mediastreamvalidator is not installed"
        );
        return;
    }
    let media = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"))
        .expect("demux TS");
    let video = media
        .tracks
        .iter()
        .find(|track| track.spec.config.is_video())
        .expect("a video track");
    let mut first = video.samples[0].clone();
    first.timing = None;
    let mut samples = vec![(true, first)];
    samples.extend(
        video.samples[1..]
            .iter()
            .cloned()
            .map(|sample| (false, sample)),
    );
    let (text, files) = ll_hls_playlist_over(samples);
    let first_segment: Vec<&str> = text
        .lines()
        .take_while(|line| !line.starts_with("seg1.m4s"))
        .collect();
    assert!(
        first_segment.contains(&"#EXTINF:0,"),
        "the first segment states no time: {text}"
    );
    assert!(
        !first_segment
            .iter()
            .any(|line| line.starts_with("#EXT-X-PART:")),
        "and lists no part: {text}"
    );
    let dir = test_fixtures::process::scratch_dir("ll-hls-zero-segment");
    std::fs::write(dir.join("out.m3u8"), &text).unwrap();
    for (name, bytes) in &files {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    let report = test_fixtures::process::msv::MsvRun::new(&dir, "out.m3u8")
        .timeout(Duration::from_secs(60))
        .deadline(Duration::from_secs(120))
        .run();
    let findings: Vec<_> = test_fixtures::process::msv::findings(&report)
        .into_iter()
        .filter(|(_, _, comment)| {
            comment != "No rendition reports in low-latency playlist"
                && !test_fixtures::process::msv::IN_GROUP_PART_COMMENTS.contains(&comment.as_str())
        })
        .collect();
    assert!(findings.is_empty(), "mediastreamvalidator: {findings:?}");
}

/// A full segment is the exact concatenation of its parts (owner decision
/// 2026-12-16, #4970): parts and segment then cannot disagree, and the
/// segment needs no second mux pass.
#[test]
fn segment_bytes_are_the_concatenation_of_its_parts() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(334),
        test_harness::pending_limits(),
    )
    .unwrap();
    for index in 0..30u8 {
        seg.push(TrackId::new(1), vsample(index == 0, index))
            .unwrap();
    }
    seg.push(TrackId::new(1), vsample(true, 200)).unwrap();
    seg.flush().unwrap();

    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();
    let segment = segments
        .iter()
        .find(|item| item.segment_seq == 1)
        .expect("segment 1");
    let concat: Vec<u8> = parts
        .iter()
        .filter(|part| part.segment_seq == segment.segment_seq)
        .flat_map(|part| part.bytes.iter().copied())
        .collect();
    assert_eq!(segment.part_count, 3, "segment has three parts");
    assert_eq!(
        concat, segment.bytes,
        "segment bytes must be the exact concatenation of its parts"
    );
}

fn samples_by_track(bytes: &[u8]) -> std::collections::BTreeMap<u32, Vec<Vec<u8>>> {
    let mut out = std::collections::BTreeMap::new();
    let mut boxes = top_boxes(bytes).into_iter();
    while let Some((kind, range)) = boxes.next() {
        if kind != *b"moof" {
            continue;
        }
        let (mdat_kind, mdat_range) = boxes.next().expect("mdat follows moof");
        assert_eq!(mdat_kind, *b"mdat", "moof is followed by mdat");
        let mf = MovieFragmentBox::parse_body_budgeted(&bytes[range.start + 8..range.end], &mut {
            test_harness::isobmff_limits().max_zero_width_trun_samples
        })
        .expect("moof parses");
        let mdat = &bytes[mdat_range.start + 8..mdat_range.end];
        let mut cursor = 0usize;
        for traf in &mf.traf {
            let track = traf.tfhd.track_id.value();
            for run in &traf.trun {
                for sample in &run.samples {
                    let size = sample.sample_size.expect("sample size") as usize;
                    out.entry(track)
                        .or_insert_with(Vec::new)
                        .push(mdat[cursor..cursor + size].to_vec());
                    cursor += size;
                }
            }
        }
        assert_eq!(cursor, mdat.len(), "every mdat byte is a sample byte");
    }
    out
}

#[test]
fn trailing_audio_samples_survive_the_final_part_and_segment() {
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track(), audio_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .unwrap();
    let mut expected = std::collections::BTreeMap::new();
    for index in 0..12u8 {
        let sample = vsample(index == 0, index);
        expected.insert((1u32, index as usize), sample.data.to_vec());
        seg.push(TrackId::new(1), sample).unwrap();
    }
    for index in 0..3u8 {
        let sample = Sample::from_raw(vec![100 + index; 8], None, None, Some(1024)).unwrap();
        expected.insert((2u32, index as usize), sample.data.to_vec());
        seg.push(TrackId::new(2), sample).unwrap();
    }
    seg.flush().unwrap();

    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();
    let mut in_parts = std::collections::BTreeMap::new();
    for part in &parts {
        for (track, payloads) in samples_by_track(&part.bytes) {
            in_parts
                .entry(track)
                .or_insert_with(Vec::new)
                .extend(payloads);
        }
    }
    let segment_samples = samples_by_track(
        &segments
            .iter()
            .find(|item| item.segment_seq == 1)
            .expect("segment 1")
            .bytes,
    );
    for (key, data) in expected {
        let (track, _) = key;
        assert!(
            in_parts.get(&track).is_some_and(|v| v.contains(&data)),
            "sample {key:?} missing from every part"
        );
        assert!(
            segment_samples
                .get(&track)
                .is_some_and(|v| v.contains(&data)),
            "sample {key:?} missing from the segment"
        );
    }
    assert_eq!(
        in_parts.get(&2).map(Vec::len),
        Some(3),
        "all trailing audio samples are in parts"
    );
    assert_eq!(
        segment_samples.get(&2).map(Vec::len),
        Some(3),
        "all trailing audio samples are in the segment"
    );
}

#[test]
fn every_ll_hls_output_carries_every_sample_of_every_track() {
    fn check(
        name: &str,
        specs: Vec<TrackSpec>,
        movie_timescale: Timescale,
        part_target: Duration,
        samples: Vec<(TrackId, Sample)>,
        with_follower: bool,
    ) {
        let expected: std::collections::BTreeMap<u32, usize> =
            samples
                .iter()
                .fold(std::collections::BTreeMap::new(), |mut map, (track, _)| {
                    *map.entry(track.value()).or_insert(0) += 1;
                    map
                });
        let new = || {
            LlHlsSegmenter::with_part_target(
                specs.clone(),
                movie_timescale,
                Duration::from_secs(1),
                part_target,
                test_harness::pending_limits_with_samples(4096),
            )
            .expect("segmenter")
        };

        let mut leader = new();
        leader.record_cuts();
        for (track, sample) in &samples {
            leader.push(*track, sample.clone()).unwrap();
        }
        leader.flush().unwrap();
        let plans = leader.take_ready_cut_plans();
        assert!(!plans.is_empty(), "{name}: at least one segment was cut");

        let mut follower = with_follower.then(new);
        if let Some(follower) = &mut follower {
            follower.follow(plans[0].clone()).unwrap();
            for (track, sample) in &samples {
                follower.push(*track, sample.clone()).unwrap();
            }
            for plan in &plans[1..] {
                follower.follow(plan.clone()).unwrap();
            }
            follower.flush().unwrap();
        }

        let mut outputs = vec![("leader", leader)];
        if let Some(follower) = follower {
            outputs.push(("follower", follower));
        }
        for (role, mut segmenter) in outputs {
            let parts = segmenter.take_ready_parts();
            let segments = segmenter.take_ready_segments();
            test_harness::ll_hls::assert_parts_fit(
                &format!("{name} {role}"),
                &parts,
                &segments,
                segmenter.part_target(),
            );
            for (what, outputs) in [
                (
                    "parts",
                    parts.iter().map(|item| &item.bytes).collect::<Vec<_>>(),
                ),
                (
                    "segments",
                    segments.iter().map(|item| &item.bytes).collect::<Vec<_>>(),
                ),
            ] {
                let mut actual: std::collections::BTreeMap<u32, usize> =
                    std::collections::BTreeMap::new();
                for bytes in outputs {
                    for (track, payloads) in samples_by_track(bytes) {
                        *actual.entry(track).or_insert(0) += payloads.len();
                    }
                }
                assert_eq!(actual, expected, "{name} {role} {what} carry every sample");
            }
        }
    }

    let media = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"))
        .expect("demux fixture");
    let fixture_samples: Vec<_> = media
        .tracks
        .iter()
        .flat_map(|track| {
            track
                .samples
                .iter()
                .map(|sample| (track.spec.track_id, sample.clone()))
        })
        .collect();
    check(
        "real capture",
        media.tracks.iter().map(|t| t.spec.clone()).collect(),
        media.movie_timescale,
        Duration::from_millis(334),
        fixture_samples,
        true,
    );

    let mut tail = Vec::new();
    for index in 0..12u8 {
        tail.push((TrackId::new(1), vsample(index == 0, index)));
    }
    for index in 0..3u8 {
        tail.push((
            TrackId::new(2),
            Sample::from_raw(vec![100 + index; 8], None, None, Some(1024)).unwrap(),
        ));
    }
    check(
        "trailing audio",
        vec![video_track(), audio_track()],
        timescale(1000),
        Duration::from_millis(200),
        tail,
        false,
    );
}

/// Fuzz regression (`transmux_ll_hls_segmenter`, corpus
/// `regress-4970-zero-span-tail`): a decode time that steps back gives the
/// segment's trailing sample no span at all. It joins the part held before
/// it instead of being left out of every part, so the segment stays the
/// concatenation of its parts (#4970).
#[test]
fn trailing_samples_with_no_span_stay_in_a_part() {
    let mut track = video_track();
    track.timescale = timescale(1);
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![track],
        timescale(1000),
        Duration::from_millis(500),
        Duration::from_millis(1),
        test_harness::pending_limits(),
    )
    .unwrap();
    let mut dts_and_sync: Vec<(i64, bool)> = (1..30).map(|k| (2 * k, true)).collect();
    dts_and_sync.push((21, false));
    dts_and_sync.push((61, true));
    for (index, &(dts, sync)) in dts_and_sync.iter().enumerate() {
        let sample = Sample::new(vec![index as u8; 32], Some(dts), Some(dts), None, sync)
            .expect("valid timing");
        seg.push(TrackId::new(1), sample).unwrap();
    }
    seg.flush().unwrap();
    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();
    // Every frame outlasts the 1 ms part target, so only the sum, the count
    // and the bytes are checked here.
    for segment in &segments {
        let own: Vec<_> = parts
            .iter()
            .filter(|part| part.segment_seq == segment.segment_seq)
            .collect();
        assert_eq!(own.len(), segment.part_count as usize);
        let sum: Duration = own.iter().map(|part| part.duration).sum();
        assert!(
            sum.abs_diff(segment.duration) <= Duration::from_nanos(own.len() as u64),
            "segment {} states {:?}, its parts add up to {sum:?}",
            segment.segment_seq,
            segment.duration
        );
        let concat: Vec<u8> = own.iter().flat_map(|part| part.bytes.clone()).collect();
        assert_eq!(concat, segment.bytes, "the segment is its parts");
    }
    let in_parts: usize = parts
        .iter()
        .map(|part| {
            samples_by_track(&part.bytes)
                .values()
                .map(Vec::len)
                .sum::<usize>()
        })
        .sum();
    assert_eq!(in_parts, dts_and_sync.len(), "every sample is in a part");
}

/// Fuzz regression (`transmux_ll_hls_segmenter`, corpus
/// `regress-4970-anchor-states-final-part`): the anchor has time in the
/// segment, but its last sample adds none while another track's trailing
/// sample spans a long stretch. The final part states the anchor's span, as
/// the segment does, so the parts still add up to the segment (#4970).
#[test]
fn a_final_part_states_the_anchor_span_when_the_segment_has_one() {
    let mut video = video_track();
    video.timescale = timescale(1);
    let mut audio = audio_track();
    audio.timescale = timescale(1);
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video, audio],
        timescale(1000),
        Duration::from_millis(500),
        Duration::from_millis(1),
        test_harness::pending_limits(),
    )
    .unwrap();
    let at = |dts: i64, duration: Option<u32>, sync: bool| {
        Sample::new(vec![0; 8], Some(dts), Some(dts), duration, sync).expect("valid timing")
    };
    seg.push(TrackId::new(2), at(0, None, true)).unwrap();
    for k in 1..30 {
        seg.push(TrackId::new(1), at(2 * k, None, true)).unwrap();
    }
    seg.push(TrackId::new(1), at(60, Some(2), false)).unwrap();
    seg.push(TrackId::new(1), at(60, None, false)).unwrap();
    seg.push(TrackId::new(2), at(1_000_000, None, true))
        .unwrap();
    seg.flush().unwrap();
    let parts = seg.take_ready_parts();
    for segment in seg.take_ready_segments() {
        let sum: Duration = parts
            .iter()
            .filter(|part| part.segment_seq == segment.segment_seq)
            .map(|part| part.duration)
            .sum();
        assert_eq!(
            sum, segment.duration,
            "segment {} states {:?}, its parts add up to {sum:?}",
            segment.segment_seq, segment.duration
        );
    }
}

/// Fuzz target `transmux_ll_hls_segmenter` (#4985): a single-track segment
/// whose parts have all gone out takes a sample that adds no time (its decode
/// time repeats the last one), then is flushed. That sample can only ride in a
/// final part of its own, which stated `DURATION=0`, a part Apple's validator
/// refuses. It states one anchor frame instead, the segment states that frame
/// too, the repair is reported, and the sample stays in the part.
#[test]
fn a_final_part_whose_samples_add_no_time_states_a_frame() {
    const FRAME_TICKS: i64 = 3600;
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(2),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .unwrap();
    for i in 0..10i64 {
        let dts = i * FRAME_TICKS;
        let sample = Sample::new(vec![i as u8; 4], Some(dts), Some(dts), Some(3600), i == 0)
            .expect("valid timing");
        seg.push(TrackId::new(1), sample).unwrap();
    }
    let repeated = 9 * FRAME_TICKS;
    let timeless =
        Sample::new(vec![10; 4], Some(repeated), Some(repeated), None, false).expect("timing");
    seg.push(TrackId::new(1), timeless).unwrap();
    seg.flush().unwrap();
    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();
    let last = parts.last().expect("parts");
    assert!(
        !last.duration.is_zero(),
        "the final part states DURATION=0: {:?}",
        parts.iter().map(|p| p.duration).collect::<Vec<_>>()
    );
    assert_eq!(last.duration, Duration::from_millis(40), "one anchor frame");
    assert_eq!(
        last.finding.as_ref().map(|f| f.what()),
        Some(transmux::ll_hls::PART_TIME_REPAIRED)
    );
    assert_eq!(part_sample_count(&last.bytes, 1), 1, "the sample is kept");
    test_harness::ll_hls::assert_parts_fit("timeless tail", &parts, &segments, seg.part_target());
    assert_eq!(segments[0].duration, Duration::from_millis(440));
}

/// #4983: a segment flushed with no anchor (video) sample at all stated one
/// part over its whole audio span, far over `PART-TARGET`. The audio track
/// leads instead, in parts within the target that add up to the segment.
#[test]
fn an_anchorless_segment_is_cut_into_parts_within_the_target() {
    const AAC_FRAME: u32 = 1024;
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track(), audio_track()],
        timescale(1000),
        Duration::from_secs(2),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .unwrap();
    let audio_scale = i64::from(audio_track().timescale.get());
    let frames = 60;
    for i in 0..frames {
        let dts = i64::from(AAC_FRAME) * i;
        let sample = Sample::new(
            vec![i as u8; 8],
            Some(dts),
            Some(dts),
            Some(AAC_FRAME),
            true,
        )
        .expect("timing");
        seg.push(TrackId::new(2), sample).unwrap();
    }
    seg.flush().unwrap();
    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();
    assert_eq!(segments.len(), 1);
    let expected = Duration::from_nanos(
        (frames * i64::from(AAC_FRAME)) as u64 * 1_000_000_000 / audio_scale as u64,
    );
    assert!(segments[0].duration.abs_diff(expected) < Duration::from_micros(1));
    assert!(
        parts.len() > 1,
        "{:?}",
        parts.iter().map(|p| p.duration).collect::<Vec<_>>()
    );
    test_harness::ll_hls::assert_parts_fit("anchorless", &parts, &segments, seg.part_target());
    let carried: usize = parts.iter().map(|p| part_sample_count(&p.bytes, 2)).sum();
    assert_eq!(carried, frames as usize, "every audio frame is in a part");
}

/// Drive an audio-only follower part by part, as `media-plane`'s audio
/// follower does: leader segments of 1 s at 90 kHz in parts of 200 ms, the
/// follower's audio absent from segment 2. Returns the follower's parts and
/// segments.
fn follow_audio_with_a_silent_segment(
    duration: Option<u32>,
) -> (
    Vec<transmux::ll_hls::PartInfo>,
    Vec<transmux::ll_hls::SegmentInfo>,
) {
    const LEADER_HZ: i64 = 90_000;
    const PART_TICKS: i64 = 18_000;
    const AAC_FRAME: i64 = 1024;
    let leader = Timescale::try_new(90_000).unwrap();
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![audio_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .unwrap();
    seg.set_timeline_origin(0, leader);
    let mut next_frame = 0i64;
    for segment in 1..=4u64 {
        let start = (segment as i64 - 1) * LEADER_HZ;
        for part in 0..5u32 {
            seg.follow_part(
                broadcast_hls::MediaSequence::new(segment),
                broadcast_hls::PartIndex::new(part),
                start + i64::from(part) * PART_TICKS,
                leader,
            )
            .unwrap();
        }
        let end_secs = segment as i64;
        while next_frame * AAC_FRAME < end_secs * 48_000 {
            let dts = next_frame * AAC_FRAME;
            next_frame += 1;
            if segment == 2 {
                continue;
            }
            let sample =
                Sample::new(vec![1; 8], Some(dts), Some(dts), duration, true).expect("timing");
            seg.push(TrackId::new(2), sample).unwrap();
        }
    }
    seg.flush().unwrap();
    (seg.take_ready_parts(), seg.take_ready_segments())
}

/// #4982: an audio follower whose audio stops for a whole leader segment
/// stated the first part after the silence from the last sample before it, a
/// part over a second long (multimux's `split_audio` silent-stretch route
/// showed 9-19 s parts). The timeline restarts after the gap, as its `tfdt`
/// does, so every part stays within the follower's frame-rounded target and
/// the parts add up to each segment.
#[test]
fn a_follower_part_after_a_silent_segment_does_not_span_the_silence() {
    for duration in [Some(1024), None] {
        let (parts, segments) = follow_audio_with_a_silent_segment(duration);
        assert!(
            segments.iter().all(|s| s.segment_seq != 2),
            "segment 2 is silent"
        );
        let audio_target = Duration::from_micros(213_334);
        test_harness::ll_hls::assert_parts_fit(
            &format!("follower, duration {duration:?}"),
            &parts,
            &segments,
            audio_target,
        );
    }
}

/// A follower that loses 1.05 s of sound inside a leader segment lists a part
/// without media for each leader part it has no sample in (RFC 8216bis
/// section 4.4.4.9, `GAP`) and for the rest of the one in which the sound ends;
/// every other part states what the leader's does: the parts are numbered
/// without a hole and add up to each segment. The lost
/// time was in the segment and in no part (#5310).
#[test]
fn a_follower_that_loses_sound_inside_a_segment_lists_parts_without_media() {
    const LEADER_HZ: i64 = 90_000;
    const PART_TICKS: i64 = 18_000;
    const AAC_FRAME: i64 = 1024;
    const LOST: core::ops::Range<i64> = 62 * AAC_FRAME..111 * AAC_FRAME;
    let leader = Timescale::try_new(90_000).unwrap();
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![audio_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .unwrap();
    seg.set_timeline_origin(0, leader);
    let mut next_frame = 0i64;
    for segment in 1..=4u64 {
        let start = (segment as i64 - 1) * LEADER_HZ;
        for part in 0..5u32 {
            seg.follow_part_stating(
                broadcast_hls::MediaSequence::new(segment),
                broadcast_hls::PartIndex::new(part),
                start + i64::from(part) * PART_TICKS,
                leader,
                Duration::from_millis(200),
            )
            .unwrap();
        }
        while next_frame * AAC_FRAME < segment as i64 * 48_000 {
            let dts = next_frame * AAC_FRAME;
            next_frame += 1;
            if LOST.contains(&dts) {
                continue;
            }
            if dts == LOST.end {
                seg.leave_gap(TrackId::new(2), (LOST.end - LOST.start) as u64)
                    .unwrap();
            }
            let sample =
                Sample::new(vec![1; 8], Some(dts), Some(dts), Some(1024), true).expect("timing");
            seg.push(TrackId::new(2), sample).unwrap();
        }
    }
    seg.flush().unwrap();
    let (parts, segments) = (seg.take_ready_parts(), seg.take_ready_segments());
    test_harness::ll_hls::assert_parts_fit(
        "sound lost inside a segment",
        &parts,
        &segments,
        Duration::from_micros(213_334),
    );
    for segment in &segments {
        let indexes = parts
            .iter()
            .filter(|p| p.segment_seq == segment.segment_seq)
            .map(|p| p.part_index.value());
        assert!(indexes.eq(0..segment.part_count), "numbered from 0");
    }
    let without_media: Duration = parts
        .iter()
        .filter(|p| p.bytes.is_empty())
        .map(|p| p.duration)
        .sum();
    let five_frames = Duration::from_secs(5 * 1024) / 48_000;
    let rest = Duration::from_millis(200) - five_frames;
    assert!(
        without_media.abs_diff(rest + Duration::from_millis(800)) < Duration::from_nanos(2),
        "{without_media:?}: behind the sound that ends in the part from 1.2 s, and the leader's \
         four parts from 1.4 s to 2.2 s, in which no sample starts"
    );
    let stated: Duration = segments.iter().map(|s| s.duration).sum();
    assert_eq!(
        stated,
        Duration::from_millis(19 * 200 + 192),
        "nineteen parts of the leader and the sound behind its last cut"
    );
}

/// Every reorder group (six 30 fps frames, 200 ms) is longer than the
/// configured 100 ms part target: the part target stays and every part is the
/// three frames that fit it, cut inside the group.
#[test]
fn reorder_groups_longer_than_the_target_are_cut_inside() {
    let mut presentation = Vec::new();
    for group in 0..8 {
        presentation.extend(closed_only_at_group_end(group * 6, 6));
    }
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(4),
        Duration::from_millis(100),
        test_harness::pending_limits(),
    )
    .unwrap();
    for (i, pts) in presentation.iter().enumerate() {
        seg.push(
            TrackId::new(1),
            reordered_sample(i as u8, i as i64, *pts, i == 0),
        )
        .unwrap();
    }
    seg.flush().unwrap();
    assert_eq!(seg.part_target(), Duration::from_millis(100));
    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();
    test_harness::ll_hls::assert_parts_fit(
        "six-frame groups",
        &parts,
        &segments,
        seg.part_target(),
    );
    for part in &parts {
        assert!(part.finding.is_none(), "{:?}", part.finding);
        assert_eq!(part_sample_count(&part.bytes, 1), 3, "the frames that fit");
    }
}

/// #4982: an audio follower's audio runs on 1.2 s past the leader's last part
/// boundary when the stream ends. Its last part, which no leader boundary
/// ends, took all of it, six times its part target (multimux's split-audio
/// route showed 255 ms parts against 209 ms); it is now published in parts
/// within the target that add up to the segment, and every frame is kept.
#[test]
fn a_follower_tail_past_the_last_leader_boundary_is_cut_into_parts() {
    const PART_TICKS: i64 = 18_000;
    const AAC_FRAME: i64 = 1024;
    let leader = Timescale::try_new(90_000).unwrap();
    let mut seg = LlHlsSegmenter::with_part_target(
        vec![audio_track()],
        timescale(1000),
        Duration::from_secs(1),
        Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .unwrap();
    seg.set_timeline_origin(0, leader);
    for part in 0..5u32 {
        seg.follow_part(
            broadcast_hls::MediaSequence::new(1),
            broadcast_hls::PartIndex::new(part),
            i64::from(part) * PART_TICKS,
            leader,
        )
        .unwrap();
    }
    let frames = 2 * 48_000 / AAC_FRAME;
    for i in 0..frames {
        let dts = i * AAC_FRAME;
        let sample =
            Sample::new(vec![1; 8], Some(dts), Some(dts), Some(1024), true).expect("timing");
        seg.push(TrackId::new(2), sample).unwrap();
    }
    seg.flush().unwrap();
    let parts = seg.take_ready_parts();
    let segments = seg.take_ready_segments();
    test_harness::ll_hls::assert_parts_fit(
        "follower tail",
        &parts,
        &segments,
        Duration::from_micros(213_334),
    );
    let carried: usize = parts.iter().map(|p| part_sample_count(&p.bytes, 2)).sum();
    assert_eq!(carried, frames as usize, "every frame is in a part");
}
