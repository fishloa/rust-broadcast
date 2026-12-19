//! Gate tests for issues #556 (per-sample source timing / AC-3 & E-AC-3
//! syncframe splitting) and #557 (opaque PES data tracks + PCR timeline).
//!
//! Every assertion below is checked against an oracle *independently*
//! derived in this file (a fresh walk of the raw TS bytes: PES reassembly,
//! PMT section parsing, or an adaptation-field scan) — never against the
//! `TsDemux` internals under test.

use broadcast_core::ids::TrackId;
use mpeg_pes::PesAssembler;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{SectionReassembler, TsPacket};
use std::collections::HashMap;
use std::path::PathBuf;
use test_harness::collect::CollectedSelectExt;

use broadcast_bitstream::Ec3SyncframeInfo;
use test_harness::collect::{Collected as Media, CollectedTrack as Track};
use transmux::ir::DataIdentity;
use transmux::pipeline::{CodecConfig, DataCarriage, Sample, TrackSpec};
use transmux::{Error, PcrSample};

use test_harness::values::timescale;
// ── Fixture loading ─────────────────────────────────────────────────────────

fn fixtures_dir() -> PathBuf {
    test_fixtures::path("ts")
}

fn read_fixture(rel: &str) -> Vec<u8> {
    let path = fixtures_dir().join(rel);
    let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{rel}: {e}"));
    assert_eq!(
        data.len() % 188,
        0,
        "{rel}: must be whole 188-byte TS packets"
    );
    data
}

fn demux(data: &[u8]) -> Media {
    test_harness::collect::media_from_ts(data).expect("TS demux must succeed")
}

fn demux_delivering(data: &[u8]) -> Media {
    test_harness::collect::media_from_ts_delivering(data).expect("TS demux must succeed")
}

// ── Independent PES-reassembly oracle ────────────────────────────────────────

/// Bytes of PES optional header before its `PES_header_data_length` region:
/// the three flag/length bytes at offsets 6..9 (ISO/IEC 13818-1 Table 2-21).
const PES_OPTIONAL_HEADER_FIXED_BYTES: usize = 3;

/// The 33-bit PTS/DTS modulus (ISO/IEC 13818-1 §2.4.3.7, 90 kHz clock): the
/// demux's absolute PTS is the wire value plus whole multiples of this.
const TS_WRAP: u64 = 1 << 33;

/// One PES access unit collected by an independent walk of the raw TS bytes
/// (separate from `TsDemux`'s own PES reassembly).
struct PesAu {
    payload: Vec<u8>,
    pts: Option<u64>,
    dts: Option<u64>,
    /// The payload length this PES's own header promised, when it declares a
    /// bounded packet (ISO/IEC 13818-1 §2.4.3.7). Used to spot a *truncated*
    /// delivered sample: one shorter than the length its own header stated.
    declared_payload_len: Option<usize>,
}

/// Reassemble every PES access unit on `target_pid`, in stream order.
fn collect_pes(data: &[u8], target_pid: u16) -> Vec<PesAu> {
    let mut assembler = PesAssembler::new(1 << 24);
    let mut out = Vec::new();
    for chunk in data.chunks_exact(188) {
        let Ok(pkt) = TsPacket::parse(chunk) else {
            continue;
        };
        if pkt.header.pid != Pid::try_new(target_pid).expect("pid fits the 13-bit field") {
            continue;
        }
        let Some(payload) = pkt.payload else {
            continue;
        };
        let discontinuity = pkt
            .adaptation_field()
            .and_then(Result::ok)
            .is_some_and(|field| field.discontinuity_indicator);
        assembler.feed(
            pkt.header.pusi,
            payload,
            Some(mpeg_ts::unit::Continuity::new(
                pkt.header.continuity_counter,
                discontinuity,
            )),
        );
        while let Some(completed) = assembler.pop() {
            push_pes(&mut out, &completed);
        }
    }
    if let Some(completed) = assembler.flush() {
        push_pes(&mut out, &completed);
    }
    out
}

/// Reassemble **every** PES access unit on `target_pid` straight from the raw
/// bytes, with no continuity-counter filtering at all: the ground truth a
/// delivered sample is checked against (r04-W49 review).
///
/// The previous oracle mirrored the demux's own gap algorithm — including the
/// damage flag it was supposed to police — so it could only ever agree with it.
/// This one is a plain `PesAssembler` walk and knows nothing about gaps.
fn collect_all_pes(data: &[u8], target_pid: u16) -> Vec<PesAu> {
    let mut assembler = PesAssembler::new(1 << 24);
    let mut out = Vec::new();
    for chunk in data.chunks_exact(188) {
        let Ok(pkt) = TsPacket::parse(chunk) else {
            continue;
        };
        if pkt.header.pid != Pid::try_new(target_pid).expect("pid fits the 13-bit field") {
            continue;
        }
        let Some(payload) = pkt.payload else {
            continue;
        };
        let discontinuity = pkt
            .adaptation_field()
            .and_then(Result::ok)
            .is_some_and(|field| field.discontinuity_indicator);
        assembler.feed(
            pkt.header.pusi,
            payload,
            Some(mpeg_ts::unit::Continuity::new(
                pkt.header.continuity_counter,
                discontinuity,
            )),
        );
        while let Some(completed) = assembler.pop() {
            push_pes(&mut out, &completed);
        }
    }
    if let Some(completed) = assembler.flush() {
        push_pes(&mut out, &completed);
    }
    out
}

/// `stream_id` of `padding_stream` (ISO/IEC 13818-1 Table 2-22): a PES of
/// stuffing bytes that carries no elementary-stream data (§2.4.3.7), dropped
/// at demux (issue #5037), so it is no access unit of the oracle either.
const PADDING_STREAM_ID: u8 = 0xBE;

fn push_pes(out: &mut Vec<PesAu>, bytes: &[u8]) {
    let Ok(pes) = mpeg_pes::PesPacket::parse(bytes) else {
        return;
    };
    if pes.payload.is_empty() || pes.stream_id.get() == PADDING_STREAM_ID {
        return;
    }
    let pts = pes.header.as_ref().and_then(|h| h.pts.map(|p| p.ticks()));
    let dts = pes.header.as_ref().and_then(|h| h.dts.map(|d| d.ticks()));
    // `PES_packet_length` counts the bytes after its own two-byte field: three
    // fixed optional-header bytes, `PES_header_data_length` optional bytes,
    // then the payload. Both are read from the raw header (offsets 4-5 and 8,
    // ISO/IEC 13818-1 Table 2-21).
    let declared_pes_len = bytes
        .get(4..6)
        .map(|l| usize::from(u16::from_be_bytes([l[0], l[1]])));
    let declared_payload_len = bytes.get(8).and_then(|&hdl| {
        declared_pes_len
            .filter(|&len| len != 0)
            .and_then(|len| len.checked_sub(PES_OPTIONAL_HEADER_FIXED_BYTES + hdl as usize))
    });
    out.push(PesAu {
        payload: pes.payload.to_vec(),
        pts,
        dts,
        declared_payload_len,
    });
}

/// Cumulative byte offsets: `starts[i]` is the sum of `lens[0..i]`.
fn cumulative_starts(lens: &[usize]) -> Vec<usize> {
    let mut acc = 0usize;
    let mut out = Vec::with_capacity(lens.len());
    for &l in lens {
        out.push(acc);
        acc += l;
    }
    out
}

/// Rescale a 90 kHz PES-clock timestamp into a track's own media timescale,
/// floored — mirroring `ts_demux`'s `rescale_to_track` exactly, so the
/// comparison below stays a 0-drift equality rather than a tolerance.
///
/// Needed because since media plane step 2c a sample's absolute `dts`/`pts`
/// are in the **track** timescale (an audio track's is its sample rate), while
/// the PES clock is always 90 kHz (ISO/IEC 13818-1 §2.4.3.7). For a 90 kHz
/// (video / opaque `Data`) track this is the identity.
fn pes_ts_in_track_ticks(pes_ts: u64, timescale: broadcast_core::timescale::Timescale) -> u64 {
    let timescale = timescale.get();
    if timescale == 90_000 {
        return pes_ts;
    }
    ((pes_ts as u128 * u128::from(timescale)) / 90_000u128) as u64
}

/// Assert that splitting a track's PES access units into `samples` lost no
/// bytes (concatenation is byte-identical to the concatenated PES payloads)
/// and that every sample landing exactly on a PES boundary carries that PES's
/// PTS as its **absolute** `pts`, within 1 tick of the independently-rescaled
/// PES PTS (media plane step 2c; tolerance per issue B5, media plane step-2
/// fix wave 1 — see the comment inline below for why 1 tick, not 0, is now
/// the right bar).
fn assert_pes_boundary_timing(
    samples: &[Sample],
    pes: &[PesAu],
    timescale: broadcast_core::timescale::Timescale,
) {
    let sample_lens: Vec<usize> = samples.iter().map(|s| s.data.len()).collect();
    let sample_starts = cumulative_starts(&sample_lens);
    let pes_lens: Vec<usize> = pes.iter().map(|p| p.payload.len()).collect();
    let pes_starts = cumulative_starts(&pes_lens);

    let concat_samples: Vec<u8> = samples.iter().flat_map(|s| s.data.clone()).collect();
    let concat_pes: Vec<u8> = pes.iter().flat_map(|p| p.payload.clone()).collect();
    assert_eq!(
        concat_samples, concat_pes,
        "splitting must be byte-identical / lossless"
    );

    for (&pes_start, pes_au) in pes_starts.iter().zip(pes.iter()) {
        let idx = sample_starts
            .iter()
            .position(|&s| s == pes_start)
            .expect("every PES boundary must align exactly with a sample boundary");
        let sample_pts = samples[idx]
            .timing
            .and_then(|t| t.pts())
            .expect("a PES-boundary sample must carry an absolute pts");
        if let Some(pts) = pes_au.pts {
            let oracle = pes_ts_in_track_ticks(pts, timescale);
            // Issue B5 (media plane step-2 fix wave 1): the demuxer anchors a
            // track's dts/pts ONCE from the first access unit, then advances
            // by the intrinsic per-frame duration — it no longer re-derives
            // every PES boundary's pts from this lossy wire stamp (90000
            // does not evenly divide a typical audio sample rate, so this
            // oracle's OWN floor-rescale carries up to 1 tick of rounding
            // noise per boundary). Demanding bit-exact equality against a
            // lossy oracle at every boundary would re-encode that same
            // rounding as a (spurious) per-PES jitter requirement — exactly
            // the bug this fix removes. A tolerance of 1 tick still catches
            // a genuinely wrong anchor/track/accumulation bug (which would
            // show up as a persistent, larger-than-1-tick disagreement at
            // ANY boundary, checked independently here), while accepting the
            // legitimate sub-tick 90kHz<->track-timescale quantization.
            let diff = (sample_pts - oracle as i64).abs();
            assert!(
                diff <= 1,
                "PES-boundary sample PTS must be within 1 tick of the independently \
                 rescaled PES PTS; got sample={sample_pts} oracle={oracle} (diff {diff})"
            );
        }
    }
}

// ── #556: AC-3 / E-AC-3 syncframe splitting + exact PES-boundary PTS ────────

const DOLBY_AUDIO_PID: u16 = 0x0100;

#[test]
fn ac3_syncframe_splitting_exact_pts_and_duration() {
    let data = read_fixture("dolby/ac3.ts");
    let pes = collect_pes(&data, DOLBY_AUDIO_PID);
    assert!(!pes.is_empty(), "fixture must carry AC-3 PES packets");

    let media = demux(&data);
    let track = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Ac3 { .. }))
        .expect("AC-3 track");

    assert!(
        track.samples.len() >= pes.len(),
        "at least one syncframe per PES access unit"
    );
    assert_pes_boundary_timing(&track.samples, &pes, track.timescale());
    for s in &track.samples {
        assert_eq!(
            s.timing.and_then(|t| t.duration()),
            Some(broadcast_bitstream::ac3_syncframe::AC3_SAMPLES_PER_SYNCFRAME),
            "every AC-3 sample duration must be 1536 (6 blocks x 256 samples)"
        );
    }
}

#[test]
fn eac3_syncframe_splitting_exact_pts_and_duration() {
    let data = read_fixture("dolby/eac3.ts");
    let pes = collect_pes(&data, DOLBY_AUDIO_PID);
    assert!(!pes.is_empty(), "fixture must carry E-AC-3 PES packets");

    // Independent `numblks` oracle: parse the BSI of the very first syncframe
    // (the library's own BSI parser, exactly as the pre-existing `dolby.rs`
    // gate test does — the byte-exactness of the *split* / *timing*, not the
    // BSI bit-parsing itself, is what this test exercises).
    let info = Ec3SyncframeInfo::from_es(&pes[0].payload).expect("E-AC-3 BSI");
    let expected_duration = info.numblks() as u32 * 256;

    let media = demux(&data);
    let track = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Eac3 { .. }))
        .expect("E-AC-3 track");

    assert!(
        track.samples.len() >= pes.len(),
        "at least one access unit per PES access unit"
    );
    assert_pes_boundary_timing(&track.samples, &pes, track.timescale());
    for s in &track.samples {
        assert_eq!(
            s.timing.and_then(|t| t.duration()),
            Some(expected_duration),
            "every E-AC-3 sample duration must be numblks * 256"
        );
    }
}

// ── #556: AAC exact PES-boundary PTS + absolute video dts/pts ───────────────

const H264_AAC_VIDEO_PID: u16 = 0x0100;
const H264_AAC_AUDIO_PID: u16 = 0x0101;

#[test]
fn aac_exact_pes_boundary_pts_and_absolute_video_timing() {
    let data = read_fixture("h264-aac.ts");
    let video_pes = collect_pes(&data, H264_AAC_VIDEO_PID);
    let audio_pes = collect_pes(&data, H264_AAC_AUDIO_PID);
    assert!(!video_pes.is_empty());
    assert!(!audio_pes.is_empty());

    let media = demux(&data);
    let video_track = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("AVC video track");
    let audio_track = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Aac { .. }))
        .expect("AAC audio track");

    // Video: every sample now carries ABSOLUTE dts/pts (media plane step 2c),
    // and the FIRST video sample's pts/dts match the first video PES exactly.
    assert!(
        video_track
            .samples
            .iter()
            .all(|s| s.timing.and_then(|t| t.dts()).is_some()
                && s.timing.and_then(|t| t.pts()).is_some()),
        "every H.264 sample must carry absolute dts/pts (issue #556 / step 2c)"
    );
    let first_video_pes = &video_pes[0];
    let expected_pts = first_video_pes.pts.expect("first video PES has a PTS");
    let expected_dts = first_video_pes.dts.unwrap_or(expected_pts);
    // The very first access unit in decode order should be the very first
    // access unit in wire order for this fixture (no B-frame reordering at
    // the stream head), so comparing the track's first sample is valid.
    let first = &video_track.samples[0];
    let vts = video_track.timescale();
    assert_eq!(
        first
            .timing
            .and_then(|t| t.pts())
            .expect("first video sample has an absolute pts") as u64,
        pes_ts_in_track_ticks(expected_pts, vts)
    );
    assert_eq!(
        first
            .timing
            .and_then(|t| t.dts())
            .expect("first video sample has an absolute dts") as u64,
        pes_ts_in_track_ticks(expected_dts, vts)
    );

    // AAC: exact PES-boundary PTS. Unlike AC-3/E-AC-3 (which keep the raw
    // syncframe bytes verbatim), each AAC `Sample` strips the 7-byte ADTS
    // header, so byte-length correlation doesn't apply here — instead,
    // independently count ADTS frames per PES access unit (a from-scratch
    // ADTS frame-length walk) to locate each PES's first decoded sample.
    let mut pes_boundary_indices = Vec::with_capacity(audio_pes.len());
    let mut idx = 0usize;
    for pes_au in &audio_pes {
        pes_boundary_indices.push(idx);
        idx += count_adts_frames(&pes_au.payload);
    }
    assert_eq!(
        idx,
        audio_track.samples.len(),
        "total decoded AAC samples must match an independent ADTS frame count"
    );
    for (pes_au, &boundary_idx) in audio_pes.iter().zip(pes_boundary_indices.iter()) {
        let sample_pts = audio_track.samples[boundary_idx]
            .timing
            .and_then(|t| t.pts())
            .expect("a PES-boundary AAC sample must carry an absolute pts");
        if let Some(pts) = pes_au.pts {
            // Issue B5 (media plane step-2 fix wave 1): tolerance, not exact
            // equality — see the doc comment on `assert_pes_boundary_timing`
            // above for why. The demuxer anchors once and advances by the
            // intrinsic per-frame duration; it no longer re-derives every
            // PES boundary's pts from the lossy 90 kHz wire stamp, so this
            // independent oracle's OWN floor-rescale (44.1 kHz doesn't
            // evenly divide 90 kHz either) can legitimately disagree by 1
            // tick without indicating drift.
            let oracle = pes_ts_in_track_ticks(pts, audio_track.timescale());
            let diff = (sample_pts - oracle as i64).abs();
            assert!(
                diff <= 1,
                "PES-boundary AAC sample PTS must be within 1 tick of the independently \
                 rescaled PES PTS; got sample={sample_pts} oracle={oracle} (diff {diff})"
            );
        }
    }
}

/// Independent ADTS frame-length walk (ISO/IEC 13818-7 Annex A / 14496-3
/// Annex 1), used only to locate PES-boundary sample indices for the AAC
/// timing assertion above — written from scratch, not calling into
/// `transmux`'s own ADTS parser.
fn count_adts_frames(payload: &[u8]) -> usize {
    let mut n = 0usize;
    let mut off = 0usize;
    while off + 7 <= payload.len() {
        if payload[off] != 0xFF || (payload[off + 1] & 0xF0) != 0xF0 {
            break;
        }
        let frame_len = (((payload[off + 3] & 0x03) as usize) << 11)
            | ((payload[off + 4] as usize) << 3)
            | ((payload[off + 5] as usize) >> 5);
        if frame_len < 7 || off + frame_len > payload.len() {
            break;
        }
        n += 1;
        off += frame_len;
    }
    n
}

// ── #557: opaque PES data track (real DVB mux, m6-single.ts) ────────────────

const M6_PMT_PID: u16 = 0x0064;
const STREAM_TYPE_PES_PRIVATE: u8 = 0x06;
/// `descriptor_tag` for the DVB subtitling_descriptor (ETSI EN 300 468 §6.2.41).
const SUBTITLING_DESCRIPTOR_TAG: u8 = 0x59;

/// Independently reassemble & parse every PMT section on `pmt_pid`, returning
/// `(stream_type, elementary_pid, ES_info descriptor bytes)` for every ES
/// loop entry across every distinct section seen. Written from scratch here
/// (ISO/IEC 13818-1 §2.4.4.9) rather than reusing `TsDemux`'s private parser.
fn collect_pmt_es(data: &[u8], pmt_pid: u16) -> Vec<(u8, u16, Vec<u8>)> {
    const TABLE_ID_PMT: u8 = 0x02;
    let mut reasm = SectionReassembler::default();
    let mut out = Vec::new();
    for chunk in data.chunks_exact(188) {
        let Ok(pkt) = TsPacket::parse(chunk) else {
            continue;
        };
        if pkt.header.pid != Pid::try_new(pmt_pid).expect("pid fits the 13-bit field") {
            continue;
        }
        let Some(payload) = pkt.payload else {
            continue;
        };
        reasm.feed(payload, pkt.header.pusi);
        while let Some(section) = reasm.pop_section() {
            if section.first().copied() != Some(TABLE_ID_PMT) {
                continue;
            }
            if section.len() < 12 {
                continue;
            }
            let section_length = (((section[1] & 0x0F) as usize) << 8) | section[2] as usize;
            let end = (3 + section_length).min(section.len());
            if end < 12 {
                continue;
            }
            let body = &section[8..end - 4];
            if body.len() < 4 {
                continue;
            }
            let program_info_length = (((body[2] & 0x0F) as usize) << 8) | body[3] as usize;
            let mut off = 4 + program_info_length;
            while off + 5 <= body.len() {
                let stream_type = body[off];
                let pid = (((body[off + 1] & 0x1F) as u16) << 8) | body[off + 2] as u16;
                let es_info_length =
                    (((body[off + 3] & 0x0F) as usize) << 8) | body[off + 4] as usize;
                let ds = off + 5;
                let de = (ds + es_info_length).min(body.len());
                out.push((stream_type, pid, body[ds..de].to_vec()));
                off += 5 + es_info_length;
            }
        }
    }
    out
}

/// Whether a descriptor with `tag` appears anywhere in a raw ES_info
/// descriptor loop (`tag(1) + length(1) + data(length)`, repeated).
fn descriptor_loop_has_tag(descriptors: &[u8], tag: u8) -> bool {
    let mut off = 0usize;
    while off + 2 <= descriptors.len() {
        let this_tag = descriptors[off];
        let len = descriptors[off + 1] as usize;
        if this_tag == tag {
            return true;
        }
        off += 2 + len;
    }
    false
}

#[test]
fn data_track_subtitle_pes_passthrough() {
    let data = read_fixture("m6-single.ts");

    let media = demux(&data);
    assert!(
        media.tracks.iter().any(|t| matches!(
            t.spec.config,
            CodecConfig::Data { identity: DataIdentity::Ts { stream_type, .. } }
                if stream_type == STREAM_TYPE_PES_PRIVATE
        )),
        "at least one CodecConfig::Data track with stream_type 0x06 must exist"
    );

    // m6-single.ts's PMT is re-sent with different content over the capture
    // (subtitle PIDs get renumbered / gain a STREAM_IDENTIFIER descriptor
    // partway through); not every PMT-listed PID has actual PES payload
    // within this short excerpt. Pick, independently of the demuxer, a
    // stream_type 0x06 PID that (a) carries a DVB subtitling_descriptor
    // anywhere in its ES_info descriptor loop and (b) actually has PES data
    // in this fixture.
    let pmt_es = collect_pmt_es(&data, M6_PMT_PID);
    let (target_pid, descriptors) = pmt_es
        .iter()
        .filter(|(stream_type, _, descriptors)| {
            *stream_type == STREAM_TYPE_PES_PRIVATE
                && descriptor_loop_has_tag(descriptors, SUBTITLING_DESCRIPTOR_TAG)
        })
        .find_map(|(_, pid, descriptors)| {
            let pes = collect_pes(&data, *pid);
            (!pes.is_empty()).then(|| (*pid, descriptors.clone()))
        })
        .expect("at least one DVB subtitle PID with real PES data in this fixture");

    let data_track = media
        .tracks
        .iter()
        .find(|t| match &t.spec.config {
            CodecConfig::Data {
                identity: DataIdentity::Ts { descriptors: d, .. },
            } => d.as_slice() == descriptors.as_slice(),
            _ => false,
        })
        .unwrap_or_else(|| {
            panic!("a Data track with PID {target_pid:#06x}'s exact descriptor bytes must exist")
        });
    match &data_track.spec.config {
        CodecConfig::Data {
            identity: DataIdentity::Ts { stream_type, .. },
        } => assert_eq!(*stream_type, STREAM_TYPE_PES_PRIVATE),
        _ => unreachable!(),
    }

    // r04-W49: a PES whose reassembly spanned a continuity-counter gap is
    // dropped rather than delivered truncated. `m6-single.ts` is a real capture
    // with hundreds of genuine CC gaps, and on a unit whose last packet and
    // whose successor's `payload_unit_start` carry the same jump the demux's
    // per-unit boundary need not match an offline walk's. The properties
    // asserted are therefore the ones that must hold whatever that boundary is,
    // checked against *every* PES in the raw stream (`collect_all_pes`):
    //   * the demux never invents a unit;
    //   * every delivered sample is one whole PES payload, in order;
    //   * no delivered sample is a truncated copy of a PES that declared a
    //     longer payload.
    let all_pes = collect_all_pes(&data, target_pid);
    assert!(!all_pes.is_empty(), "the chosen PID carries PES packets");
    assert!(
        !data_track.samples.is_empty(),
        "the chosen PID carries deliverable PES in this capture, so a demux          that dropped all of them is wrong, not conservative"
    );
    assert!(
        data_track.samples.len() <= all_pes.len(),
        "the demux must never invent an access unit: {} samples from {} PES",
        data_track.samples.len(),
        all_pes.len()
    );
    // A floor, not just a ceiling: a demux that dropped *every* Data sample
    // would satisfy the upper bound and every per-sample check vacuously. This
    // PID is one of the badly damaged ones in a badly damaged capture — 8 PES
    // units across 68 payload-bearing packets, of which only 30 are contiguous
    // — so the demux must keep the handful of units whose packets really did
    // arrive together. One is the measured outcome here: the `padding_stream`
    // PES on this PID are dropped at demux (#5037), the unit-splitting change
    // of #5048 no longer applies to them, and one intact elementary-stream
    // unit survives, asserted as a floor so a regression to zero is caught.
    assert_eq!(
        data_track.samples.len(),
        1,
        "the units whose packets arrived intact must survive: {} of {} PES delivered",
        data_track.samples.len(),
        all_pes.len()
    );

    // Every delivered sample matches a whole PES from the raw stream, in order,
    // and carries *that PES's* own PTS when the PES had one. `Data` is a 90 kHz
    // track, so the demux stores the wire PTS verbatim — the only
    // transformation is the absolute unwrap, which is a whole number of 33-bit
    // periods, so the equality is exact modulo `TS_WRAP`.
    //
    // The PTS comparison is graded, not absolute: this capture's surviving PES
    // on this PID happen to declare no PTS at all (`PTS_DTS_flags = '00'`), so
    // requiring a match unconditionally would fail for a reason that has
    // nothing to do with the demux. Instead, the *rule* is asserted — whenever
    // the wire PES carried a PTS, the sample's must be that value — and the
    // count of AUs that actually exercised it is asserted to be consistent
    // with the capture, so this can never silently become vacuous if the
    // fixture ever gains a stamped PES.
    let mut cursor = 0usize;
    let mut stamped_pairs = 0usize;
    for (i, sample) in data_track.samples.iter().enumerate() {
        let at = all_pes[cursor..]
            .iter()
            .position(|p| p.payload == sample.data)
            .unwrap_or_else(|| {
                panic!(
                    "sample {i} ({} bytes) is not a whole PES payload from the raw stream — it is a fragment or a re-assembly of several",
                    sample.data.len()
                )
            });
        let matched = &all_pes[cursor + at];
        cursor += at + 1;
        let sample_pts = sample.timing.and_then(|t| t.pts()).map(|p| p as u64);
        match (matched.pts, sample_pts) {
            (Some(wire_pts), Some(sample_pts)) => {
                stamped_pairs += 1;
                assert_eq!(
                    sample_pts % TS_WRAP,
                    wire_pts % TS_WRAP,
                    "sample {i}'s pts must be its own PES's PTS (modulo the 33-bit unwrap): got {sample_pts}, wire {wire_pts}"
                );
            }
            (Some(wire_pts), None) => {
                panic!("sample {i}'s PES carried PTS {wire_pts}, so the sample must carry it")
            }
            // No stamp to give it: an opaque data stream has no frame period
            // to carry an earlier stamp forward with, so it is untimed (#5035).
            (None, None) => {}
            (None, Some(pts)) => {
                panic!("sample {i}'s PES carried no PTS, so the stamp {pts} was invented")
            }
        }
    }
    assert_eq!(
        stamped_pairs,
        all_pes
            .iter()
            .filter(|p| p.pts.is_some() && data_track.samples.iter().any(|s| s.data == p.payload))
            .count(),
        "every delivered sample whose PES carried a PTS must have been checked          against it — otherwise this assertion is vacuous"
    );

    for (i, sample) in data_track.samples.iter().enumerate() {
        for other in &all_pes {
            let Some(declared) = other.declared_payload_len else {
                continue;
            };
            if declared == other.payload.len()
                && sample.data.len() < declared
                && other.payload.starts_with(&sample.data)
            {
                panic!(
                    "sample {i} ({} bytes) is a truncated copy of a PES declaring {declared} payload bytes",
                    sample.data.len()
                );
            }
        }
    }
}

// ── #557: PCR timeline ───────────────────────────────────────────────────────

/// Independently collect every PCR observation from `data`'s TS adaptation
/// fields (ISO/IEC 13818-1 §2.4.3.4/§2.4.3.5), in packet order.
fn collect_pcr_oracle(data: &[u8]) -> Vec<PcrSample> {
    let mut out = Vec::new();
    for (idx, chunk) in data.chunks_exact(188).enumerate() {
        let Ok(pkt) = TsPacket::parse(chunk) else {
            continue;
        };
        let Some(Ok(af)) = pkt.adaptation_field() else {
            continue;
        };
        let Some(pcr) = af.pcr else {
            continue;
        };
        out.push(PcrSample::new(
            pcr,
            pkt.header.pid,
            idx as u64,
            af.discontinuity_indicator,
        ));
    }
    out
}

/// 27 MHz ticks in one second — the threshold above which a same-PID PCR
/// delta is treated as a discontinuity rather than ordinary jitter.
const ONE_SECOND_27MHZ: i128 = 27_000_000;

/// Find the first same-PID consecutive pair whose PCR delta is negative
/// (backwards) or exceeds one second, returning `(index_before, index_after)`
/// into `samples`.
fn find_discontinuity(samples: &[PcrSample]) -> Option<(usize, usize)> {
    let mut last: HashMap<u16, (usize, u64)> = HashMap::new();
    for (i, s) in samples.iter().enumerate() {
        let ticks = s.pcr_27mhz().expect("fixture PCR is on the 27 MHz clock");
        if let Some(&(prev_idx, prev_val)) = last.get(&s.pid.value()) {
            let delta = ticks as i128 - prev_val as i128;
            if !(0..=ONE_SECOND_27MHZ).contains(&delta) {
                return Some((prev_idx, i));
            }
        }
        last.insert(s.pid.value(), (i, ticks));
    }
    None
}

#[test]
fn pcr_timeline_france_discontinuity() {
    let data = read_fixture("france-pcr-discontinuity.ts");
    let oracle = collect_pcr_oracle(&data);
    assert!(!oracle.is_empty(), "fixture must carry PCR");

    let media = demux(&data);
    assert!(!media.pcr.is_empty());
    assert_eq!(
        media.pcr, oracle,
        "TsDemux's PCR timeline must match an independent adaptation-field walk exactly"
    );

    let (oracle_before, oracle_after) =
        find_discontinuity(&oracle).expect("fixture must contain a PCR discontinuity");
    let (lib_before, lib_after) =
        find_discontinuity(&media.pcr).expect("library PCR must show the same discontinuity");
    assert_eq!(
        oracle_before, lib_before,
        "discontinuity position must be stable between the oracle and the library"
    );
    assert_eq!(
        oracle_after, lib_after,
        "discontinuity position must be stable between the oracle and the library"
    );
    assert!(
        oracle[oracle_after].discontinuity,
        "the anomalous PCR sample should carry discontinuity_indicator=true"
    );
}

#[test]
fn pcr_timeline_clean_stream_monotonic() {
    // h264-aac.ts carries real PCR (39 observations on PID 0x100, verified
    // independently); a clean stream's PCR timeline must be non-empty,
    // match the oracle, and be monotonic (no discontinuities).
    let data = read_fixture("h264-aac.ts");
    let media = demux(&data);
    let oracle = collect_pcr_oracle(&data);
    assert!(!oracle.is_empty(), "h264-aac.ts must carry PCR");
    assert_eq!(media.pcr, oracle);
    assert!(
        find_discontinuity(&media.pcr).is_none(),
        "h264-aac.ts PCR must be monotonic throughout"
    );

    // m6-single.ts is PID-filtered such that no adaptation field carries PCR
    // (verified independently): the timeline must then be empty, not invented.
    let m6 = read_fixture("m6-single.ts");
    let m6_media = demux(&m6);
    assert!(
        m6_media.pcr.is_empty(),
        "m6-single.ts carries no PCR; none may be invented"
    );
}

// ── #556/#557: CMAF mux interaction ──────────────────────────────────────────

#[test]
fn cmaf_mux_ac3_durations_no_longer_zero() {
    let ts = read_fixture("dolby/ac3.ts");
    let media = demux(&ts);
    let fmp4 = crate::cmaf::package(&media).expect("package TS-sourced AC-3 to CMAF");

    let round: Media =
        test_harness::collect::media_from_mp4(&fmp4, test_harness::collect::CollectMode::Seekable)
            .expect("re-parse our own CMAF output");
    let ac3_track = round
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Ac3 { .. }))
        .expect("AC-3 track survives the fMP4 round trip");
    assert!(!ac3_track.samples.is_empty());
    for s in &ac3_track.samples {
        assert_ne!(
            s.timing.and_then(|t| t.duration()),
            Some(0),
            "AC-3 trun durations must be non-zero after issue #556 (pre-#556 they were all 0)"
        );
    }
}

#[test]
fn data_track_errors_named_by_cmaf_unlike_vorbis() {
    // Media plane step 2d: a `CodecConfig::Data` track has no ISOBMFF sample
    // entry in this crate, so the CMAF muxer names the offending track and
    // errors (issue #576: it must not vanish from the output without the
    // caller knowing) — the same
    // outcome (rejection) as the genuinely-unsupported WebM-native VP8, but
    // with a different, more specific error naming the track.
    let data_only = Media::new(
        vec![Track::new(
            TrackSpec::new(
                TrackId::new(1),
                timescale(90_000),
                CodecConfig::Data {
                    identity: DataIdentity::Ts {
                        stream_type: 0x06,
                        descriptors: vec![],
                        carriage: DataCarriage::Pes,
                    },
                },
            ),
            vec![Sample::from_raw(vec![1, 2, 3], None, None, None).expect("valid timing")],
        )],
        timescale(90_000),
    );
    let vorbis_media = Media::new(
        vec![Track::new(
            TrackSpec::new(
                TrackId::new(1),
                timescale(90_000),
                CodecConfig::Vorbis {
                    codec_private: vec![2],
                    channels: 2,
                    sample_rate: 44_100,
                },
            ),
            vec![Sample::from_raw(vec![1, 2, 3], None, None, None).expect("valid timing")],
        )],
        timescale(90_000),
    );

    // A Media of a Data track must now fail with the specific, named
    // `DataIdentityMismatch` error — not the generic `UnsupportedCodec`.
    let data_err = crate::cmaf::package(&data_only).unwrap_err();
    assert!(
        matches!(
            data_err,
            Error::DataIdentityMismatch {
                track,
                have: "ts",
                want: "mp4", ..
            } if track.value() == 1
        ),
        "a Data track must fail with DataIdentityMismatch naming the track \
         and both container families, got {data_err:?}"
    );

    // Vorbis has no grounded ISOBMFF carriage and must still fail exactly as
    // before.
    let vorbis_err = crate::cmaf::package(&vorbis_media).unwrap_err();
    assert!(
        matches!(
            vorbis_err,
            Error::UnsupportedCodec {
                codec: "Vorbis",
                ..
            }
        ),
        "Vorbis must still fail exactly as before, got {vorbis_err:?}"
    );

    // Confirm the named error (not a silent skip) on the real demuxed
    // m6-single.ts Data tracks too. Since issue #641, this excerpt's 3 audio
    // PIDs (0x82/0x83/0x84) classify as real, CMAF-carriable
    // `CodecConfig::Eac3` tracks rather than opaque Data (see
    // `tests/it/any_stream.rs`), so this Media mixes carriable and opaque
    // tracks: `CmafMuxStage` must reject it naming one of the Data tracks, and
    // only succeed once the caller explicitly filters them out.
    let ts = read_fixture("m6-single.ts");
    let media = demux_delivering(&ts);
    assert!(
        media
            .tracks
            .iter()
            .any(|t| matches!(t.spec.config, CodecConfig::Data { .. })),
        "m6-single.ts must still produce at least one Data track (subtitle/sections)"
    );
    assert!(
        media
            .tracks
            .iter()
            .any(|t| matches!(t.spec.config, CodecConfig::Eac3 { .. })),
        "m6-single.ts must produce at least one E-AC-3 track (issue #641)"
    );
    let mixed_err = crate::cmaf::package(&media).unwrap_err();
    assert!(
        matches!(mixed_err, Error::DataIdentityMismatch { .. }),
        "a mixed Media with a Data track must be rejected naming it, got {mixed_err:?}"
    );

    let carriable = media
        .select_tracks_by(|t| !matches!(t.spec.config, CodecConfig::Data { .. }))
        .expect("at least the E-AC-3 tracks remain carriable");
    let out = crate::cmaf::package(&carriable)
        .expect("CmafMuxStage must succeed once the Data tracks are explicitly filtered out");
    assert!(
        out.windows(4).any(|w| w == b"moov"),
        "CmafMuxStage output must contain a moov box for the carriable E-AC-3 tracks"
    );
}

// ── Provenance builder sanity (replaces the deleted `SourceTiming`) ─────────

#[test]
fn provenance_builder_round_trips() {
    // media plane step 2c: absolute timing lives on the sample itself; the raw
    // pre-unwrap wire stamps survive only as debug-only `Provenance`.
    let s = Sample::from_raw(vec![0u8; 4], Some(12000), Some(12345), Some(100))
        .expect("valid timing")
        .with_provenance(transmux::Provenance::new(Some(12000), Some(12345)));
    assert_eq!(
        s.timing.and_then(|t| t.dts()),
        Some(12000),
        "absolute dts is carried on the sample"
    );
    assert_eq!(
        s.timing.and_then(|t| t.pts()),
        Some(12345),
        "absolute pts is carried on the sample"
    );
    assert_eq!(
        s.composition_offset().expect("offset").unwrap_or(0),
        345,
        "pts - dts"
    );
    let p = s.provenance.expect("with_provenance must set the field");
    assert_eq!(p.wire_dts, Some(12000));
    assert_eq!(p.wire_pts, Some(12345));
}

// ── padding_stream PES on a data PID (real TF1 capture) ─────────────────────

/// TF1's two data PIDs (0x96/0x97) carry mostly `padding_stream` PES packets
/// (`PADDING_STREAM_ID`) ahead of one stamped `private_stream_1` PES. A
/// `padding_stream` PES is stuffing, dropped at demux (issue #5037): it is
/// never delivered — untimed or otherwise — so every data sample is one of the
/// stamped `private_stream_1` PES and none is stamped PTS 0. Before #4862 an
/// unanchored data access unit was stamped PTS 0, which put the data track
/// tens of thousands of seconds behind the media (broadcast-client #4859).
#[test]
fn an_unanchored_data_access_unit_is_untimed_not_stamped_zero() {
    let Some(data) = test_fixtures::require_bytes(
        "ts/tf1-data-pid-pts0-head-2-mb-zenith-tv.ts",
        "an_unanchored_data_access_unit_is_untimed_not_stamped_zero",
    ) else {
        return;
    };
    let data_pids = [0x96u16, 0x97].map(|p| Pid::try_new(p).expect("13-bit pid"));
    let padding = data
        .chunks_exact(188)
        .filter_map(|chunk| TsPacket::parse(chunk).ok())
        .filter(|pkt| pkt.header.pusi && data_pids.contains(&pkt.header.pid))
        .filter_map(|pkt| pkt.payload)
        .filter(|payload| payload.starts_with(&[0x00, 0x00, 0x01, PADDING_STREAM_ID]))
        .count();
    assert!(
        padding > 0,
        "the capture's data PIDs carry padding_stream PES"
    );
    // The elementary-stream PES on the data PIDs: every delivered data sample
    // must be one of these, and a private_stream_1 PES with no PTS would be
    // the only kind deliverable untimed.
    let mut stamped_pes = 0usize;
    for pid in data_pids {
        let pes = collect_all_pes(&data, pid.value());
        // The excerpt is a head of the capture: one of its data PIDs may carry
        // its PES only later.
        stamped_pes += pes.iter().filter(|p| p.pts.is_some()).count();
    }
    assert!(stamped_pes > 0, "the capture's data PIDs carry stamped PES");

    let media = demux(&data);
    let data_tracks: Vec<_> = media
        .tracks
        .iter()
        .filter(|t| matches!(t.spec.config, CodecConfig::Data { .. }))
        .collect();
    assert!(!data_tracks.is_empty(), "the capture has data tracks");
    let samples = data_tracks.iter().flat_map(|t| &t.samples).count();
    assert!(
        samples <= stamped_pes,
        "every data sample is one of the capture's stamped PES ({samples} samples, \
         {stamped_pes} stamped PES, {padding} padding PES dropped)"
    );
    for track in data_tracks {
        for sample in &track.samples {
            assert_ne!(
                sample.timing.and_then(|t| t.pts()),
                Some(0),
                "track {:?}: no data sample is stamped PTS 0",
                track.spec.track_id
            );
            assert!(
                sample.timing.is_some(),
                "track {:?}: the capture's only unstamped PES are padding_stream, dropped at demux",
                track.spec.track_id
            );
        }
    }
}
