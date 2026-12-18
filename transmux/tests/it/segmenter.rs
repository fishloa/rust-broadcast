//! Gate tests for the stateful CMAF [`Segmenter`].
//!
//! Two layers:
//!  1. A **synthetic** test with fully controlled sample durations + keyframe
//!     positions pins the exact segmentation arithmetic — segment count, per-track
//!     `tfdt` contiguity, keyframe-aligned segment starts, sample preservation, and
//!     byte-identity of a single-segment run against [`build_media_segment`]. These
//!     are properties a broken cut/accounting cannot satisfy.
//!  2. A **real-fixture** test remuxes `fixtures/ts/h264-aac.ts` through the
//!     segmenter and checks every emitted segment parses and preserves the stream.

use crate::hub_fixtures::{audio_track, video_track};
use broadcast_core::Serialize;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use core::time::Duration;
use isobmff::movie_fragment::MovieFragmentBox;
use isobmff::{
    AVCConfigurationBox, AVCDecoderConfigurationRecord, DecoderConfigDescriptor,
    DecoderSpecificInfo, ESDescriptor, EsdsBox, SLConfigDescriptor,
};
use mpeg_pes::PesAssembler;
use mpeg_ts::OwnedTsPacket;
use transmux::{CodecConfig, FragmentTrackData, Sample, Segmenter, TrackSpec, build_media_segment};

/// Wire value of a sync (random-access) `sample_flags`, per ISO/IEC 14496-12:2026
/// §8.8.3.1 (`sample_is_non_sync_sample == 0`, `sample_depends_on == 2`).
use test_harness::values::timescale;
const WIRE_SYNC_FLAGS: u32 = 0x0200_0000;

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

/// Parse the `moof` of a media segment and return, per traf, the tuple
/// `(track_id, base_media_decode_time, sample_count, first_sample_flags)`.
/// `first_sample_flags` resolves `first_sample_flags` when present, else the
/// first per-sample `sample_flags`.
fn moof_summary(segment: &[u8]) -> Vec<(TrackId, u64, usize, u32)> {
    let moof = find_box_body(segment, b"moof").expect("segment has moof");
    // find_box_body gave us the moof *body*; MovieFragmentBox::parse_body wants that.
    let mf = MovieFragmentBox::parse_body_budgeted(moof, &mut {
        test_harness::isobmff_limits().max_zero_width_trun_samples
    })
    .expect("moof parses");
    mf.traf
        .iter()
        .map(|traf| {
            let track_id = traf.tfhd.track_id;
            let base = traf
                .tfdt
                .as_ref()
                .map(|b| b.base_media_decode_time())
                .unwrap_or(0);
            let count: usize = traf.trun.iter().map(|r| r.samples.len()).sum();
            let first_flags = traf
                .trun
                .first()
                .map(|r| {
                    r.first_sample_flags
                        .or_else(|| r.samples.first().and_then(|s| s.sample_flags))
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            (track_id, base, count, first_flags)
        })
        .collect()
}

/// Interleave video (90 kHz) and audio (48 kHz) samples in decode order and push
/// them through a segmenter with a 0.3 s target. Video keyframes every 10 AUs.
#[test]
fn synthetic_cuts_are_exact_and_lossless() {
    let mut seg = Segmenter::new(
        vec![video_track(), audio_track()],
        timescale(1000),
        Duration::from_millis(300),
        test_harness::pending_limits(),
    )
    .unwrap();

    // 30 video AUs @ 3000 ticks (=1/30 s), IDR every 10th → keyframes at 0,10,20.
    const N_VID: usize = 30;
    const VID_DUR: u32 = 3000; // 90 kHz
    const N_AUD: usize = 48;
    const AUD_DUR: u32 = 1024; // 48 kHz

    // Build a merged (decode-time, is_video, index) order.
    let mut items: Vec<(f64, bool, usize)> = Vec::new();
    for i in 0..N_VID {
        items.push((i as f64 * VID_DUR as f64 / 90_000.0, true, i));
    }
    for j in 0..N_AUD {
        items.push((j as f64 * AUD_DUR as f64 / 48_000.0, false, j));
    }
    // Stable sort by time; ties keep video before audio (insertion order above).
    items.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());

    for (_, is_video, idx) in &items {
        if *is_video {
            let is_sync = idx % 10 == 0;
            // Duration-driven segmenter: dts/pts stay `None` for these
            // synthetic samples (media plane step 2c — never fabricated).
            crate::segmenter_stage::feed(
                &mut seg,
                TrackId::new(1),
                Sample::new(vec![0xAA; 16], None, None, Some(VID_DUR), is_sync)
                    .expect("valid timing"),
            )
            .unwrap();
        } else {
            crate::segmenter_stage::feed(
                &mut seg,
                TrackId::new(2),
                Sample::from_raw(vec![0xBB; 8], None, None, Some(AUD_DUR)).expect("valid timing"),
            )
            .unwrap();
        }
    }
    crate::segmenter_stage::flush(&mut seg).unwrap();
    let segments = crate::segmenter_stage::take_bytes(&mut seg);

    // --- exact segment count: keyframes at 0/10/20, target 0.3s (=27000 ticks).
    // cut fires at AU10 (buffered 30000≥27000) and AU20 → 2 mid cuts + 1 flush = 3.
    assert_eq!(segments.len(), 3, "expected exactly 3 segments");

    // --- per-track invariants across the segments.
    let mut vid_seen = 0usize;
    let mut aud_seen = 0usize;
    let mut vid_next_tfdt = 0u64;
    let mut aud_next_tfdt = 0u64;
    for (si, s) in segments.iter().enumerate() {
        // Every segment must carry an styp + a parseable moof + an mdat.
        assert!(find_box_body(s, b"styp").is_some(), "seg {si} has styp");
        assert!(find_box_body(s, b"mdat").is_some(), "seg {si} has mdat");
        // The mfhd sequence number increments once per cut, starting at 1
        // (ISO/IEC 14496-12:2026 §8.8.2): [1, 2, 3] for the three segments.
        let moof = find_box_body(s, b"moof").expect("moof body");
        let mf = MovieFragmentBox::parse_body_budgeted(moof, &mut {
            test_harness::isobmff_limits().max_zero_width_trun_samples
        })
        .expect("moof parses");
        assert_eq!(
            mf.mfhd.sequence_number,
            u32::try_from(si).unwrap() + 1,
            "seg {si} mfhd.sequence_number must increment per segment"
        );
        for (track_id, base, count, first_flags) in moof_summary(s) {
            match track_id.value() {
                1 => {
                    // Video segment must START on a keyframe (sync flags on sample 0).
                    assert_eq!(
                        first_flags, WIRE_SYNC_FLAGS,
                        "seg {si} video must start on a sync sample"
                    );
                    // tfdt is contiguous: equals total video duration emitted so far.
                    assert_eq!(base, vid_next_tfdt, "seg {si} video tfdt contiguity");
                    vid_next_tfdt += count as u64 * VID_DUR as u64;
                    vid_seen += count;
                }
                2 => {
                    assert_eq!(base, aud_next_tfdt, "seg {si} audio tfdt contiguity");
                    aud_next_tfdt += count as u64 * AUD_DUR as u64;
                    aud_seen += count;
                }
                other => panic!("unexpected track_id {other}"),
            }
        }
    }
    // No sample dropped or duplicated.
    assert_eq!(vid_seen, N_VID, "all video samples preserved");
    assert_eq!(aud_seen, N_AUD, "all audio samples preserved");
    // Each 0.3s segment holds ~10 video AUs (keyframe cadence) → 10/10/10.
    assert_eq!(vid_next_tfdt, N_VID as u64 * VID_DUR as u64);
}

/// A segmenter with a target larger than the whole stream never cuts mid-stream,
/// so `flush` emits exactly one segment — and that segment must be byte-identical
/// to a direct `build_media_segment(1, [video_all, audio_all])`. Any reordering,
/// duplication, or mangling in the segmenter breaks this equality.
#[test]
fn single_segment_is_byte_identical_to_batch_builder() {
    let vid: Vec<Sample> = (0..12)
        .map(|i| {
            let dts = i as i64 * 3000;
            Sample::new(
                vec![i as u8; 10],
                Some(dts),
                Some(dts),
                Some(3000),
                i % 6 == 0,
            )
        })
        .collect::<std::result::Result<Vec<_>, _>>()
        .expect("valid timing");
    let aud: Vec<Sample> = (0..20)
        .map(|i| {
            let dts = i as i64 * 1024;
            Sample::from_raw(vec![0x5A; 6], Some(dts), Some(dts), Some(1024))
        })
        .collect::<std::result::Result<Vec<_>, _>>()
        .expect("valid timing");

    // Batch reference: one media segment, video traf first then audio.
    let reference = build_media_segment(
        1,
        &[
            FragmentTrackData::new(TrackId::new(1), 0, &vid),
            FragmentTrackData::new(TrackId::new(2), 0, &aud),
        ],
    )
    .unwrap();

    // Segmenter with a 1000 s target → no mid cut. Push interleaved; flush once.
    let mut seg = Segmenter::new(
        vec![video_track(), audio_track()],
        timescale(1000),
        Duration::from_secs(1000),
        test_harness::pending_limits(),
    )
    .unwrap();
    for v in &vid {
        crate::segmenter_stage::feed(&mut seg, TrackId::new(1), v.clone()).unwrap();
    }
    for a in &aud {
        crate::segmenter_stage::feed(&mut seg, TrackId::new(2), a.clone()).unwrap();
    }
    crate::segmenter_stage::flush(&mut seg).unwrap();
    let segments = crate::segmenter_stage::take_bytes(&mut seg);
    assert_eq!(segments.len(), 1, "huge target → single segment");
    assert_eq!(
        segments[0], reference,
        "single-segment output must equal the batch builder byte-for-byte"
    );
}

#[test]
fn empty_track_set_is_a_typed_no_tracks_error() {
    let err = Segmenter::new(
        vec![],
        timescale(1000),
        Duration::from_secs(2),
        test_harness::pending_limits(),
    )
    .err()
    .expect("no tracks");
    assert_eq!(format!("{err:?}"), "NoTracks");
}

#[test]
fn duplicate_track_id_is_a_typed_error() {
    let err = Segmenter::new(
        vec![video_track(), video_track()],
        timescale(1000),
        Duration::from_secs(2),
        test_harness::pending_limits(),
    )
    .err()
    .expect("duplicate track");
    assert!(
        matches!(
            err,
            transmux::Error::DuplicateTrack { track, .. } if track == video_track().track_id
        ),
        "got {err:?}"
    );
}

#[test]
fn invalid_target_duration_is_a_typed_config_error() {
    let err = Segmenter::new(
        vec![video_track()],
        timescale(1000),
        Duration::ZERO,
        test_harness::pending_limits(),
    )
    .err()
    .expect("zero duration");
    assert!(
        matches!(
            err,
            transmux::Error::InvalidConfig { field, rule, .. }
                if field == "target_duration" && rule == "must be positive"
        ),
        "got {err:?}"
    );
}

#[test]
fn changing_a_fixed_track_set_is_a_typed_error() {
    let mut stage = Segmenter::new(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(2),
        test_harness::pending_limits(),
    )
    .expect("stage");
    let err = broadcast_core::stage::Stage::feed(
        &mut stage,
        transmux::mux_stage::MuxInput::Track(Box::new(video_track())),
        broadcast_core::stage::Instant::ZERO,
    )
    .expect_err("a new track");
    assert!(matches!(err, transmux::Error::TrackSetFixed { stage, .. } if stage == "segmenter"));
}

#[test]
fn removing_a_track_from_a_fixed_set_is_a_typed_error() {
    let mut stage = Segmenter::new(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(2),
        test_harness::pending_limits(),
    )
    .expect("stage");
    let err = broadcast_core::stage::Stage::feed(
        &mut stage,
        transmux::mux_stage::MuxInput::TrackRemoved {
            track: video_track().track_id,
        },
        broadcast_core::stage::Instant::ZERO,
    )
    .expect_err("a removed track");
    assert!(
        matches!(err, transmux::Error::TrackRemovalNotCarried { stage, .. } if stage == "cmaf")
    );
}

#[test]
fn rejects_bad_construction() {
    assert!(
        Segmenter::new(
            vec![],
            timescale(1000),
            Duration::from_secs(2),
            test_harness::pending_limits()
        )
        .is_err(),
        "empty tracks"
    );
    assert!(
        Segmenter::new(
            vec![video_track()],
            timescale(1000),
            Duration::ZERO,
            test_harness::pending_limits()
        )
        .is_err(),
        "zero duration"
    );
    assert!(
        Segmenter::new(
            vec![video_track(), video_track()],
            timescale(1000),
            Duration::from_secs(2),
            test_harness::pending_limits()
        )
        .is_err(),
        "duplicate track_id"
    );
    let mut seg = Segmenter::new(
        vec![video_track()],
        timescale(1000),
        Duration::from_secs(2),
        test_harness::pending_limits(),
    )
    .unwrap();
    assert!(
        crate::segmenter_stage::feed(
            &mut seg,
            TrackId::new(99),
            Sample::from_raw(vec![0], None, None, Some(1)).expect("valid timing")
        )
        .is_err(),
        "unknown track_id"
    );
}

// ---------------------------------------------------------------------------
// Real-fixture remux: h264-aac.ts → segmenter → structural validity.
// ---------------------------------------------------------------------------

fn sfi_to_hz(sfi: u8) -> u32 {
    const TABLE: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    TABLE.get(sfi as usize).copied().unwrap_or(48000)
}

/// Split concatenated ADTS frames in a PES payload into per-frame slices.
fn split_adts_frames(payload: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut off = 0;
    while off + 7 <= payload.len() {
        if payload[off] != 0xFF || (payload[off + 1] & 0xF0) != 0xF0 {
            break;
        }
        let len = (((payload[off + 3] as usize & 0x03) << 11)
            | ((payload[off + 4] as usize) << 3)
            | ((payload[off + 5] as usize & 0xE0) >> 5))
            & 0x1FFF;
        if len < 7 || off + len > payload.len() {
            break;
        }
        out.push(&payload[off..off + len]);
        off += len;
    }
    out
}

#[test]
fn real_fixture_remux_is_lossless_and_parseable() {
    let path = test_fixtures::path("ts/h264-aac.ts");
    let ts = std::fs::read(path).expect("fixture exists");

    let mut vid_asm = PesAssembler::new(1 << 24);
    let mut aud_asm = PesAssembler::new(1 << 24);
    let mut vid: Vec<(Vec<u8>, u64, Option<u64>)> = Vec::new();
    let mut aud: Vec<Vec<u8>> = Vec::new();

    let ingest_vid = |completed: &[u8], vid: &mut Vec<(Vec<u8>, u64, Option<u64>)>| {
        if let Ok(pes) = mpeg_pes::PesPacket::parse(completed) {
            let pts = pes.header.as_ref().and_then(|h| h.pts.map(|p| p.ticks()));
            let dts = pes.header.as_ref().and_then(|h| h.dts.map(|d| d.ticks()));
            if !pes.payload.is_empty() {
                vid.push((pes.payload.to_vec(), pts.unwrap_or(0), dts));
            }
        }
    };

    for chunk in ts.chunks_exact(188) {
        let pkt = OwnedTsPacket::parse(chunk.try_into().unwrap()).expect("valid TS packet");
        let Some(payload) = pkt.payload() else {
            continue;
        };
        let continuity = crate::common::continuity_of(pkt.raw());
        match pkt.pid().value() {
            0x0100 => {
                vid_asm.feed(pkt.pusi(), payload, continuity);
                while let Some(c) = vid_asm.pop() {
                    ingest_vid(&c, &mut vid);
                }
            }
            0x0101 => {
                aud_asm.feed(pkt.pusi(), payload, continuity);
                while let Some(c) = aud_asm.pop() {
                    if let Ok(pes) = mpeg_pes::PesPacket::parse(&c)
                        && !pes.payload.is_empty()
                    {
                        aud.push(pes.payload.to_vec());
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(c) = vid_asm.flush() {
        ingest_vid(&c, &mut vid);
    }
    if let Some(c) = aud_asm.flush()
        && let Ok(pes) = mpeg_pes::PesPacket::parse(&c)
        && !pes.payload.is_empty()
    {
        aud.push(pes.payload.to_vec());
    }
    assert!(!vid.is_empty() && !aud.is_empty(), "demux produced samples");

    // Synthesize avcC from the first SPS/PPS + IDR flags.
    let mut sps = None;
    let mut pps = None;
    let mut idr = Vec::with_capacity(vid.len());
    for (payload, _, _) in &vid {
        let mut has_idr = false;
        for nal in broadcast_bitstream::iter_annexb_nals(payload) {
            match nal[0] & 0x1F {
                7 if sps.is_none() => sps = Some(nal.to_vec()),
                8 if pps.is_none() => pps = Some(nal.to_vec()),
                5 => has_idr = true,
                _ => {}
            }
        }
        idr.push(has_idr);
    }
    let sps = sps.expect("SPS");
    let pps = pps.expect("PPS");
    let config = AVCConfigurationBox::new(AVCDecoderConfigurationRecord {
        configuration_version: 1,
        profile_indication: sps[1],
        profile_compatibility: sps[2],
        level_indication: sps[3],
        length_size_minus_one: 3,
        sps: vec![isobmff::AvcSps::new(sps.clone())],
        pps: vec![isobmff::AvcPps::new(pps.clone())],
        chroma_format: None,
        bit_depth_luma_minus8: None,
        bit_depth_chroma_minus8: None,
        sps_ext: vec![],
    });

    let adts = broadcast_bitstream::parse_adts_header(&aud[0]).expect("ADTS header");
    let asc = broadcast_bitstream::AudioSpecificConfig::from_adts_header(&adts);
    let esds = EsdsBox::new(ESDescriptor::new(
        1,
        0,
        Some(DecoderConfigDescriptor::new(
            0x40,
            0x05,
            false,
            0,
            0,
            0,
            Some(DecoderSpecificInfo::new(asc.try_to_bytes().unwrap())),
        )),
        Some(SLConfigDescriptor::predefined_two()),
    ));
    let audio_rate = sfi_to_hz(adts.sampling_frequency_index());

    let vtrack = TrackSpec::new(
        TrackId::new(1),
        timescale(90_000),
        CodecConfig::Avc {
            config,
            width: 0,
            height: 0,
        },
    );
    let atrack = TrackSpec::new(
        TrackId::new(2),
        Timescale::try_new(audio_rate).unwrap(),
        CodecConfig::Aac {
            esds,
            channel_count: adts.channel_configuration() as u16,
            sample_rate: audio_rate,
            sample_size: 16,
        },
    );

    // Count expected samples for the loss check.
    let expect_vid = vid.len();
    let mut expect_aud = 0usize;
    for p in &aud {
        for f in split_adts_frames(p) {
            if f.len() > 7 {
                expect_aud += 1;
            }
        }
    }

    let mut seg = Segmenter::new(
        vec![vtrack, atrack],
        timescale(1000),
        Duration::from_millis(500),
        test_harness::pending_limits(),
    )
    .unwrap();
    let init = seg.init_segment().expect("init");
    assert!(find_box_body(&init, b"ftyp").is_some() && find_box_body(&init, b"moov").is_some());

    for (i, (payload, pts, dts)) in vid.iter().enumerate() {
        // media plane step 2c: feed the real absolute PES dts/pts pair.
        let dts_val = (*dts).unwrap_or(*pts) as i64;
        crate::segmenter_stage::feed(
            &mut seg,
            TrackId::new(1),
            Sample::from_annexb(
                payload,
                Some(dts_val),
                Some(*pts as i64),
                Some(3000),
                idr[i],
            )
            .expect("valid timing"),
        )
        .unwrap();
    }
    for p in &aud {
        for f in split_adts_frames(p) {
            if f.len() > 7 {
                crate::segmenter_stage::feed(
                    &mut seg,
                    TrackId::new(2),
                    Sample::from_raw(f[7..].to_vec(), None, None, Some(1024))
                        .expect("valid timing"),
                )
                .unwrap();
            }
        }
    }
    crate::segmenter_stage::flush(&mut seg).unwrap();
    let segments = crate::segmenter_stage::take_bytes(&mut seg);
    assert!(!segments.is_empty(), "produced segments");

    let mut vid_seen = 0usize;
    let mut aud_seen = 0usize;
    let mut vid_tfdt = 0u64;
    for s in &segments {
        assert!(find_box_body(s, b"styp").is_some());
        assert!(find_box_body(s, b"mdat").is_some());
        for (tid, base, count, first_flags) in moof_summary(s) {
            match tid.value() {
                1 => {
                    assert_eq!(first_flags, WIRE_SYNC_FLAGS, "video seg starts on keyframe");
                    assert_eq!(base, vid_tfdt, "video tfdt contiguity");
                    vid_tfdt += count as u64 * 3000;
                    vid_seen += count;
                }
                2 => aud_seen += count,
                other => panic!("track {other}"),
            }
        }
    }
    assert_eq!(vid_seen, expect_vid, "no video sample lost");
    assert_eq!(aud_seen, expect_aud, "no audio sample lost");
}

/// Fuzz target `transmux_segmenters`: with no sample durations the first
/// segment stated its anchor's first absolute dts as elapsed time, because the
/// cut measured from the track's `tfdt` (0) instead of from the previous
/// sample's dts.
#[test]
fn a_duration_less_first_segment_does_not_state_its_absolute_start() {
    use broadcast_core::stage::{Instant, Stage};
    use transmux::mux_stage::{MuxInput, MuxOutput};

    let spec = video_track();
    let track = spec.track_id;
    let mut seg = Segmenter::new(
        vec![spec],
        timescale(1000),
        Duration::from_secs(2),
        test_harness::pending_limits(),
    )
    .unwrap();
    for dts in [900_000, 903_000] {
        let sample = Sample::new(vec![0u8; 8], Some(dts), Some(dts), None, true).unwrap();
        seg.feed(MuxInput::Sample { track, sample }, Instant::ZERO)
            .unwrap();
    }
    seg.finish().unwrap();
    let Some(MuxOutput::Segment(segment)) = seg.poll() else {
        panic!("a segment");
    };
    assert_eq!(segment.summary.duration, 3000);
    assert_eq!(segment.tracks[0].duration, 3000);
}
