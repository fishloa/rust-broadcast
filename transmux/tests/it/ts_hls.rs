//! `StreamingTsHlsSegmenter` gate — classic HLS (MPEG-2 TS `.ts` segments + media
//! playlist), verified by round-tripping the outputs through the independent,
//! ffmpeg-oracle-gated `TsDemux` (issue #472).
//!
//! Oracle: `TsDemux` is byte-oracle-gated against ffmpeg in `tests/it/ts_demux.rs`.
//! So demuxing the concatenated `.ts` segments (or the first segment alone) and
//! comparing tracks / coded NAL payloads / audio frames / timing against the
//! original IR proves segmentation is lossless and each segment is decodable —
//! none of it can be faked (a raw-passthrough serialize would not parse back as
//! valid TS with in-segment PAT/PMT + keyframe starts).
//!
//! Pipeline: `ir = TsDemux(h264-aac.ts)` → `out = StreamingTsHlsSegmenter(ir)` →
//! demux `out.segments` (concat and per-segment) → compare.

use crate::ts_hls_stage;
use crate::ts_psi::{first_section, parse_pmt, pid_of, pusi_of, split_lp};
use broadcast_core::Serialize;
use std::time::Duration;
use test_fixtures::process::output_bounded;
use test_harness::collect::{Collected as Media, CollectedTrack as Track};
use transmux::pipeline::CodecConfig;

/// Hard deadline for one `tsanalyze` / `ffmpeg` oracle run.
const TOOL_DEADLINE: Duration = Duration::from_secs(60);

// ── Fixture + pipeline ───────────────────────────────────────────────────────

fn load_ts() -> Vec<u8> {
    let path = test_fixtures::path("ts/h264-aac.ts");
    std::fs::read(path).expect("h264-aac.ts fixture must exist")
}

fn demux(ts: &[u8]) -> Media {
    test_harness::collect::media_from_ts(ts).expect("demux TS")
}

/// A small target (1s) forces multiple segments on the fixture.
fn package(ir: &Media, target_secs: u32) -> ts_hls_stage::HlsOutput {
    ts_hls_stage::hls(ir, target_secs)
}

// ── Minimal TS packet + PSI walking (byte-level, no crate internals) ──────────

const TS: usize = 188;

/// The packet index (in units of 188 bytes) of the first media PES packet — the
/// first packet whose PID is neither 0 (PAT) nor the PMT PID.
fn first_media_packet_index(ts: &[u8], pmt_pid: u16) -> Option<usize> {
    for (i, pkt) in ts.chunks_exact(TS).enumerate() {
        let pid = pid_of(pkt);
        if pid != 0x0000 && pid != pmt_pid {
            return Some(i);
        }
    }
    None
}

/// H.264 `nal_unit_type` for a coded slice of an IDR picture (Table 7-1).
const H264_NAL_IDR: u8 = 5;
const H264_NAL_TYPE_MASK: u8 = 0x1F;

/// True if any NAL in a length-prefixed video sample is an IDR slice.
fn has_idr(sample_data: &[u8]) -> bool {
    split_lp(sample_data)
        .iter()
        .any(|n| !n.is_empty() && (n[0] & H264_NAL_TYPE_MASK) == H264_NAL_IDR)
}

fn avcc_body(track: &Track) -> Vec<u8> {
    match &track.spec.config {
        CodecConfig::Avc { config, .. } => {
            let r = &config.config;
            let mut buf = vec![0u8; r.serialized_len()];
            r.serialize_into(&mut buf).unwrap();
            buf
        }
        other => panic!("expected AVC track, got {other:?}"),
    }
}

/// Index of the (first) AVC video track in an IR.
fn video_idx(m: &Media) -> usize {
    m.tracks
        .iter()
        .position(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("a video track")
}
fn audio_idx(m: &Media) -> usize {
    m.tracks
        .iter()
        .position(|t| matches!(t.spec.config, CodecConfig::Aac { .. }))
        .expect("an audio track")
}

// ── Test 1 — segment structure: whole packets, in-segment PAT+PMT, count ──────

#[test]
fn segments_are_whole_packets_with_pat_pmt_and_expected_count() {
    let ir = demux(&load_ts());
    let out = package(&ir, 1);

    // Every segment is a whole number of 188-byte packets, and non-empty.
    for (i, seg) in out.segments.iter().enumerate() {
        assert!(!seg.is_empty(), "segment {i} must not be empty");
        assert_eq!(seg.len() % TS, 0, "segment {i} must be whole TS packets");
    }

    // Each segment opens with a PAT (PID 0) and a PMT, both before the first
    // media PES packet (parse them; do not byte-match).
    for (i, seg) in out.segments.iter().enumerate() {
        let pat = first_section(seg, 0x0000).unwrap_or_else(|| panic!("segment {i} PAT"));
        assert_eq!(pat[0], 0x00, "segment {i} PAT table_id");
        // The PAT points at a PMT PID; that PMT must resolve and list the ES.
        let body = &pat[8..pat.len() - 4];
        let pmt_pid = (((body[2] & 0x1F) as u16) << 8) | body[3] as u16;
        let pmt = first_section(seg, pmt_pid).unwrap_or_else(|| panic!("segment {i} PMT"));
        assert_eq!(pmt[0], 0x02, "segment {i} PMT table_id");
        let streams = parse_pmt(&pmt);
        assert!(
            streams.iter().any(|s| s.0 == 0x1B),
            "segment {i} PMT lists H.264"
        );

        // PAT and PMT precede the first media PES packet.
        let pat_pkt = seg
            .chunks_exact(TS)
            .position(|p| pid_of(p) == 0x0000 && pusi_of(p))
            .unwrap();
        let pmt_pkt = seg
            .chunks_exact(TS)
            .position(|p| pid_of(p) == pmt_pid && pusi_of(p))
            .unwrap();
        let media_pkt = first_media_packet_index(seg, pmt_pid).unwrap();
        assert!(pat_pkt < media_pkt, "segment {i}: PAT before media");
        assert!(pmt_pkt < media_pkt, "segment {i}: PMT before media");
    }

    // Segment count == ceil(total_video_duration / target) computed from the IR.
    let v = video_idx(&ir);
    let total_ticks: u64 = ir.tracks[v]
        .samples
        .iter()
        .map(|s| s.timing.and_then(|t| t.duration()).unwrap_or(0) as u64)
        .sum();
    let scale = ir.tracks[v].spec.timescale.get() as u64;
    let target = 1u64; // seconds
    let expected = total_ticks.div_ceil(target * scale).max(1) as usize;
    assert_eq!(
        out.segments.len(),
        expected,
        "segment count must equal ceil(total_video_dur / target) = {expected}"
    );
    assert!(out.segments.len() > 1, "small target must yield >1 segment");
}

// ── Test 2 — keyframe-aligned starts: each segment's first video AU is an IDR ──

#[test]
fn each_segment_starts_on_a_keyframe() {
    let ir = demux(&load_ts());
    let out = package(&ir, 1);

    for (i, seg) in out.segments.iter().enumerate() {
        let m = demux(seg);
        let v = video_idx(&m);
        let first = &m.tracks[v].samples[0];
        assert!(
            first.flags.is_sync,
            "segment {i}: first video sample must be a sync sample"
        );
        assert!(
            has_idr(&first.data),
            "segment {i}: first video AU must contain an IDR NAL (type 5)"
        );
    }
}

// ── Test 3 — playlist consistency ─────────────────────────────────────────────

#[test]
fn playlist_is_consistent_with_segments() {
    let ir = demux(&load_ts());
    let out = package(&ir, 1);
    let pl = &out.playlist;

    assert!(
        pl.starts_with("#EXTM3U\n"),
        "playlist must start with #EXTM3U"
    );
    assert!(pl.contains("#EXT-X-VERSION:"), "has #EXT-X-VERSION");
    assert!(pl.contains("#EXT-X-MEDIA-SEQUENCE:0"), "has media sequence");
    assert!(pl.trim_end().ends_with("#EXT-X-ENDLIST"), "VOD endlist");

    // Parse #EXTINF durations + URIs.
    let target: f64 = pl
        .lines()
        .find_map(|l| l.strip_prefix("#EXT-X-TARGETDURATION:"))
        .expect("target duration")
        .trim()
        .parse()
        .unwrap();

    let mut extinfs: Vec<f64> = Vec::new();
    let mut uris: Vec<&str> = Vec::new();
    let mut lines = pl.lines().peekable();
    while let Some(line) = lines.next() {
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let dur: f64 = rest.trim_end_matches(',').parse().unwrap();
            extinfs.push(dur);
            let uri = lines.next().expect("URI after #EXTINF");
            assert!(!uri.starts_with('#'), "URI line must not be a tag");
            assert!(uri.ends_with(".ts"), "classic HLS uses .ts URIs");
            uris.push(uri);
        }
    }

    // #EXTINF/URI pair count == segment count.
    assert_eq!(extinfs.len(), out.segments.len(), "one #EXTINF per segment");
    assert_eq!(uris.len(), out.segments.len(), "one URI per segment");

    // No #EXT-X-MAP (that is a CMAF-only concept).
    assert!(!pl.contains("#EXT-X-MAP"), "no init segment for TS media");

    // #EXT-X-TARGETDURATION >= every #EXTINF.
    for (i, &d) in extinfs.iter().enumerate() {
        assert!(target >= d, "target {target} must be >= EXTINF[{i}] {d}");
    }

    // Sum of #EXTINF ≈ total video duration (within rounding).
    let v = video_idx(&ir);
    let total_ticks: u64 = ir.tracks[v]
        .samples
        .iter()
        .map(|s| s.timing.and_then(|t| t.duration()).unwrap_or(0) as u64)
        .sum();
    let scale = ir.tracks[v].spec.timescale.get() as f64;
    let total_secs = total_ticks as f64 / scale;
    let sum: f64 = extinfs.iter().sum();
    assert!(
        (sum - total_secs).abs() < 0.5,
        "sum of #EXTINF {sum} ≈ total video duration {total_secs}"
    );
}

// ── Test 4 — lossless concat round-trip ───────────────────────────────────────

#[test]
fn concatenated_segments_round_trip_losslessly() {
    let ir = demux(&load_ts());
    let out = package(&ir, 1);

    // Concatenate all .ts segments and demux the result.
    let mut concat = Vec::new();
    for seg in &out.segments {
        concat.extend_from_slice(seg);
    }
    let ir2 = demux(&concat);

    assert_eq!(ir2.tracks.len(), 2, "2 tracks recovered");

    // Video: coded NAL payloads byte-identical, sample-for-sample, count 75.
    let v0 = &ir.tracks[video_idx(&ir)];
    let v2 = &ir2.tracks[video_idx(&ir2)];
    assert_eq!(
        v0.samples.len(),
        75,
        "expected 75 video samples in original"
    );
    assert_eq!(
        v2.samples.len(),
        v0.samples.len(),
        "video sample count preserved through segmentation"
    );
    for (i, (a, b)) in v0.samples.iter().zip(&v2.samples).enumerate() {
        assert_eq!(
            split_lp(&a.data),
            split_lp(&b.data),
            "video sample {i}: coded NAL payloads must be byte-identical"
        );
        // Timing preserved (DTS delta = duration, and composition offset).
        assert_eq!(
            b.timing.and_then(|t| t.duration()),
            a.timing.and_then(|t| t.duration()),
            "video sample {i}: duration preserved"
        );
        assert_eq!(
            b.composition_offset().expect("offset"),
            a.composition_offset().expect("offset"),
            "video sample {i}: composition offset preserved"
        );
    }

    // Audio: 131 raw AAC frames byte-identical.
    let a0 = &ir.tracks[audio_idx(&ir)];
    let a2 = &ir2.tracks[audio_idx(&ir2)];
    assert_eq!(
        a0.samples.len(),
        131,
        "expected 131 audio frames in original"
    );
    assert_eq!(
        a2.samples.len(),
        131,
        "audio frame count preserved through segmentation"
    );
    for (i, (a, b)) in a0.samples.iter().zip(&a2.samples).enumerate() {
        assert_eq!(
            a.data, b.data,
            "audio sample {i}: raw AAC bytes byte-identical"
        );
    }
}

// ── Test 5 — independent-segment decodability ─────────────────────────────────

#[test]
fn first_segment_is_independently_decodable() {
    let ir = demux(&load_ts());
    let out = package(&ir, 1);

    // Demux the FIRST segment alone.
    let m = demux(&out.segments[0]);
    let v = video_idx(&m);

    // Its first video sample is a sync sample.
    assert!(
        m.tracks[v].samples[0].flags.is_sync,
        "first segment's first video sample must be a sync sample"
    );

    // avcC / config is recoverable in-segment (PAT/PMT + SPS/PPS present), and
    // byte-identical to the original stream's avcC.
    let orig_avcc = avcc_body(&ir.tracks[video_idx(&ir)]);
    let seg_avcc = avcc_body(&m.tracks[v]);
    assert_eq!(
        seg_avcc, orig_avcc,
        "first segment's recovered avcC must match the original (SPS/PPS in-segment)"
    );

    // And the first AU carries the IDR.
    assert!(
        has_idr(&m.tracks[v].samples[0].data),
        "first segment's first AU must contain an IDR"
    );

    // The LAST segment is likewise independently decodable — its avcC recovers
    // (SPS/PPS present in-segment) even though it is not the stream's first.
    let last = demux(out.segments.last().unwrap());
    let lv = video_idx(&last);
    assert!(
        last.tracks[lv].samples[0].flags.is_sync,
        "last segment's first video sample must be a sync sample"
    );
    assert_eq!(
        avcc_body(&last.tracks[lv]),
        orig_avcc,
        "last segment's recovered avcC must match the original (SPS/PPS in-segment)"
    );
}

// ── Test — continuity counters span segment boundaries (r05-W21, §2.4.3.3) ────

/// The `continuity_counter` of every PID continues across the segment
/// boundaries: concatenating the `.ts` segments (no `#EXT-X-DISCONTINUITY`
/// between them) must not jump, or a client sees TR 101 290 indicator 1.4
/// errors and this crate's own `TsDemux` reports `InputDegraded`.
#[test]
fn continuity_counters_span_segment_boundaries() {
    let ir = demux(&load_ts());
    let out = package(&ir, 1);
    assert!(out.segments.len() > 1, "need multiple segments to test");

    // Concatenate every segment — the stream a client plays back to back.
    let mut concat: Vec<u8> = Vec::new();
    for s in &out.segments {
        concat.extend_from_slice(s);
    }

    // Per PID, walk every packet in the concatenation and check that each
    // *payload-bearing* packet's CC is exactly one past the previous one of
    // that PID (mod 16). A packet without payload (PCR-only, §2.4.3.3) repeats
    // the previous CC and does not advance it.
    use std::collections::HashMap;
    let mut last: HashMap<u16, u8> = HashMap::new();
    for (i, pkt) in concat.chunks_exact(TS).enumerate() {
        assert_eq!(pkt[0], 0x47, "packet {i}: sync byte");
        let pid = pid_of(pkt);
        let cc = pkt[3] & 0x0F;
        let has_payload = (pkt[3] >> 4) & 0b01 != 0;
        match last.get(&pid) {
            None => assert_eq!(cc, 0, "packet {i}: PID {pid:#x} first CC must be 0"),
            Some(&prev) => {
                if has_payload {
                    assert_eq!(
                        cc,
                        (prev + 1) & 0x0F,
                        "packet {i}: PID {pid:#x} continuity jump {prev} -> {cc} \
                         (ISO/IEC 13818-1 §2.4.3.3)"
                    );
                } else {
                    assert_eq!(
                        cc, prev,
                        "packet {i}: PID {pid:#x} payload-less packet must repeat the CC"
                    );
                }
            }
        }
        last.insert(pid, cc);
    }

    // And the crate's own demuxer must accept the concatenation without
    // flagging a continuity error.
    let re = test_harness::collect::media_from_ts(&concat).expect("demux concatenation");
    assert_eq!(re.tracks.len(), 2, "both tracks recovered");
}

/// Parse the per-PID continuity-error counts from `tsanalyze`'s report. Each
/// line reads `Unexpect: ......... N`; the dots pad a fixed-width field, so
/// they must be skipped before the number.
fn tsanalyze_unexpected_counts(report: &str) -> Vec<u64> {
    report
        .lines()
        .filter(|line| line.contains("Unexpect:"))
        .filter_map(|line| {
            line.split_once("Unexpect:")?
                .1
                .trim_start_matches(['.', ' '])
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })
        .collect()
}

fn run_tsanalyze(ts: &[u8], name: &str) -> Option<String> {
    if !test_fixtures::process::tool_available("tsanalyze", "--version") {
        eprintln!("SKIP ts_hls CC oracle: tsanalyze not on PATH");
        return None;
    }
    let dir = test_fixtures::process::scratch_dir("ts-hls-oracle");
    let path = dir.join(name);
    std::fs::write(&path, ts).expect("write scratch stream");
    let out = output_bounded(
        std::process::Command::new(test_fixtures::process::tool("tsanalyze")).arg(&path),
        TOOL_DEADLINE,
    )
    .expect("spawn tsanalyze");
    Some(format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

/// W21, independent oracle: TSDuck's continuity analysis (when installed) and
/// ffmpeg's full decode must both accept the concatenated segments.
#[test]
fn concatenated_segments_pass_tsanalyze_and_ffmpeg() {
    let ir = demux(&load_ts());
    let out = package(&ir, 1);
    assert!(out.segments.len() > 1, "need multiple segments");

    let dir = test_fixtures::process::scratch_dir("ts-hls-oracle");
    let mut concat: Vec<u8> = Vec::new();
    for s in &out.segments {
        concat.extend_from_slice(s);
    }
    let path = dir.join("concat.ts");
    std::fs::write(&path, &concat).unwrap();

    // ffmpeg: a full decode must be error-free (a continuity jump makes it warn).
    if output_bounded(
        std::process::Command::new(test_fixtures::process::tool("ffmpeg")).arg("-version"),
        TOOL_DEADLINE,
    )
    .is_ok_and(|o| o.status.success())
    {
        let out = output_bounded(
            std::process::Command::new(test_fixtures::process::tool("ffmpeg"))
                .args(["-v", "error", "-i"])
                .arg(&path)
                .args(["-f", "null", "-"]),
            TOOL_DEADLINE,
        )
        .expect("spawn ffmpeg");
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "ffmpeg reports errors decoding the concatenated segments: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    } else {
        eprintln!("SKIP ts_hls CC oracle: ffmpeg not on PATH");
    }

    if let Some(report) = run_tsanalyze(&concat, "concat.ts") {
        let counts = tsanalyze_unexpected_counts(&report);
        assert!(!counts.is_empty(), "tsanalyze must report per-PID counts");
        assert_eq!(
            counts,
            vec![0; counts.len()],
            "tsanalyze reports unexpected (continuity) packets: {report}"
        );
    }
}

/// The oracle must bite: change one continuity_counter in a copy of the
/// produced stream and tsanalyze must report at least one unexpected packet.
#[test]
fn tsanalyze_continuity_check_bites_on_a_corrupted_segment() {
    let ir = demux(&load_ts());
    let out = package(&ir, 1);
    let mut concat: Vec<u8> = out.segments.iter().flatten().copied().collect();
    let pmt_pid = u16::from_be_bytes([concat[1] & 0x1F, concat[2]]);
    let media = concat
        .chunks_exact(TS)
        .enumerate()
        .find(|(_, pkt)| {
            let pid = pid_of(pkt);
            pid != 0x0000 && pid != pmt_pid && pkt[3] & 0x10 != 0
        })
        .map(|(index, _)| index)
        .expect("a media packet with a payload");
    let byte = media * TS + 3;
    concat[byte] = (concat[byte] & 0xF0) | ((concat[byte] + 7) & 0x0F);

    let Some(report) = run_tsanalyze(&concat, "corrupted-cc.ts") else {
        return;
    };
    assert!(
        tsanalyze_unexpected_counts(&report)
            .iter()
            .any(|count| *count > 0),
        "a corrupted continuity_counter must be reported: {report}"
    );
}

// ── r05-W33: byte-identity against the pre-change packager ───────────────────

/// FNV-1a over the bytes, as a 16-hex-digit string plus the length — the
/// golden form recorded below.
fn fnv1a(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &x in bytes {
        h ^= x as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}(len={})", bytes.len())
}

/// The segmenter's whole-`Media` output is **byte-identical** to the batch
/// packager it replaced.
///
/// The batch packager was itself byte-identical to the pre-r05-W33 code (that
/// version recomputed each segment's base DTS by re-walking every earlier
/// sample; the fix carried a running base instead). The literals below were
/// produced by the batch packager on this exact fixture and are unchanged by
/// the move to the streaming segmenter. The playlist hash covers the
/// `#EXTINF` durations, so every segment's duration is pinned too.
#[test]
fn whole_media_segmentation_is_byte_identical_to_the_batch_packager() {
    let ir = demux(&load_ts());
    let out = package(&ir, 2);

    assert_eq!(out.segments.len(), 2, "fixture cuts two segments at 2 s");
    assert_eq!(
        fnv1a(out.playlist.as_bytes()),
        "26b7f6dc378b9feb(len=126)",
        "playlist bytes (incl. every #EXTINF) must be unchanged"
    );
    assert_eq!(
        fnv1a(&out.segments[0]),
        "8deed1d6656fd758(len=54708)",
        "segment 0 bytes must be unchanged"
    );
    assert_eq!(
        fnv1a(&out.segments[1]),
        "ca42400824c83d23(len=27260)",
        "segment 1 bytes must be unchanged"
    );
}

#[test]
fn configured_media_sequence_is_rendered() {
    let ir = demux(&load_ts());
    let specs: Vec<transmux::TrackSpec> = ir.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut seg = transmux::StreamingTsHlsSegmenter::with_start_sequence(
        specs,
        core::time::Duration::from_secs(6),
        usize::MAX,
        42,
        test_harness::pending_limits(),
        test_harness::limits::ts_hls_timings(),
    )
    .expect("segmenter");
    let outputs = test_harness::collect::drive(&mut seg, &ir, broadcast_core::stage::Instant::ZERO)
        .expect("segment media");
    let mut count = 0;
    for output in outputs {
        if let transmux::mux_stage::MuxOutput::Segment(_) = output {
            count += 1;
        }
    }
    assert!(count > 0, "the fixture must cut at least one segment");
    let playlist = seg.playlist().expect("playlist");
    assert!(
        playlist.contains("#EXT-X-MEDIA-SEQUENCE:42"),
        "a non-zero starting sequence must reach the playlist: {playlist}"
    );
}

#[test]
fn hevc_fixture_is_segmented_by_the_low_level_segmenter() {
    let ir = demux(&test_fixtures::read("ts/hevc/main.ts"));
    let want = ir
        .tracks
        .iter()
        .find(|track| matches!(track.spec.config, CodecConfig::Hevc { .. }))
        .expect("an HEVC track in the fixture")
        .samples
        .len();
    let out = package(&ir, 1);
    assert!(!out.segments.is_empty(), "HEVC must not be refused here");
    assert!(out.playlist.contains("#EXT-X-ENDLIST"));
    let got: usize = out
        .segments
        .iter()
        .map(|segment| {
            demux(segment)
                .tracks
                .iter()
                .find(|track| matches!(track.spec.config, CodecConfig::Hevc { .. }))
                .expect("HEVC survives each TS-HLS segment")
                .samples
                .len()
        })
        .sum();
    assert_eq!(got, want, "every HEVC sample must survive segmentation");
}
