//! Microsoft Smooth Streaming ([MS-SSTR]) output gate (issue #473) + the
//! client-manifest parser / codec glue that inverts it (issue #759, T1).
//!
//! Input IR: `TsDemux`-of-`fixtures/ts/h264-aac.ts` (75 video + 131 audio
//! samples). Each test bites by parsing the produced outputs (manifest XML +
//! fragment boxes) and asserting against what the crate itself demuxes — never
//! a bare substring or a hardcoded offset. The manifest XML is walked with the
//! crate's own [`broadcast_smooth::SmoothManifest::parse`] — not a
//! second hand-rolled test parser — so these tests double as the parser's
//! strongest bite: round-tripping the real writer's output.
#![cfg(feature = "std")]

use std::path::PathBuf;

use broadcast_bitstream::aac_asc::AudioSpecificConfig;
use broadcast_core::Parse;
use broadcast_smooth::FourCc;
use broadcast_smooth::{QualityLevel, SmoothManifest, StreamType};
use isobmff::box_types::parse_box;
use isobmff::smooth::TFXD_UUID;
use test_harness::collect::Collected as Media;
use transmux::pipeline::{CodecConfig, build_init_segment};
use transmux::smooth::SmoothPackager;
use transmux::track_spec_from_quality_level;

use test_harness::values::timescale;
// ---------------------------------------------------------------------------
// Fixtures + packaging
// ---------------------------------------------------------------------------

fn fixtures_dir() -> PathBuf {
    test_fixtures::root()
}

fn demux_media() -> Media {
    let ts = std::fs::read(fixtures_dir().join("ts/h264-aac.ts"))
        .expect("h264-aac.ts fixture must exist");

    test_harness::collect::media_from_ts(&ts[..]).expect("demux h264-aac.ts")
}

/// One Smooth packaging run: the manifest plus the fragments the segmenter
/// emitted.
struct SmoothFixture {
    media: Media,
    manifest: String,
    fragments: Vec<transmux::mux_stage::SegmentOut>,
}

fn build_smooth() -> SmoothFixture {
    let media = demux_media();
    let (_, fragments) = crate::packagers::smooth_parts(&media, core::time::Duration::from_secs(2))
        .expect("package Smooth fragments");
    let manifest = crate::packagers::smooth(&SmoothPackager, &media).expect("package Smooth");
    SmoothFixture {
        media,
        manifest,
        fragments,
    }
}

// ---------------------------------------------------------------------------
// Oracle helpers — pull expected values from the demuxed IR.
// ---------------------------------------------------------------------------

fn video_track(media: &Media) -> &test_harness::collect::CollectedTrack {
    media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("video track")
}

fn audio_track(media: &Media) -> &test_harness::collect::CollectedTrack {
    media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Aac { .. }))
        .expect("audio track")
}

/// Demuxed SPS + ASC bytes for the oracle checks.
fn demuxed_sps(media: &Media) -> Vec<u8> {
    match &video_track(media).spec.config {
        CodecConfig::Avc { config, .. } => config.config.sps.first().expect("SPS").get().to_vec(),
        _ => unreachable!(),
    }
}

fn demuxed_asc(media: &Media) -> Vec<u8> {
    match &audio_track(media).spec.config {
        CodecConfig::Aac { esds, .. } => esds
            .es_descriptor
            .decoder_config
            .as_ref()
            .and_then(|dc| dc.decoder_specific_info.as_ref())
            .expect("ASC")
            .data
            .clone(),
        _ => unreachable!(),
    }
}

// ---------------------------------------------------------------------------
// Test 1 — Manifest shape (parsed via the real client-manifest parser).
// ---------------------------------------------------------------------------

#[test]
fn manifest_shape() {
    let out = build_smooth();
    let manifest = SmoothManifest::parse(&out.manifest, test_harness::limits::smooth_limits())
        .expect("parse manifest");

    assert_eq!(manifest.major_version, 2, "MajorVersion must be 2");
    assert!(manifest.duration.is_some(), "must carry a Duration");
    assert_eq!(
        manifest.streams.len(),
        2,
        "exactly two StreamIndex (video + audio)"
    );

    let has_video = manifest
        .streams
        .iter()
        .any(|s| s.stream_type == StreamType::Video);
    let has_audio = manifest
        .streams
        .iter()
        .any(|s| s.stream_type == StreamType::Audio);
    assert!(has_video, "a video StreamIndex");
    assert!(has_audio, "an audio StreamIndex");

    for si in &manifest.streams {
        assert_eq!(
            si.qualities.len(),
            1,
            "each StreamIndex has exactly one QualityLevel"
        );
    }
}

// ---------------------------------------------------------------------------
// Test 2 — Codec signalling correct (parsed model vs the packager's INPUTS).
// ---------------------------------------------------------------------------

#[test]
fn codec_signalling_correct() {
    let out = build_smooth();
    let media = &out.media;
    let manifest = SmoothManifest::parse(&out.manifest, test_harness::limits::smooth_limits())
        .expect("parse manifest");

    let video_si = manifest
        .streams
        .iter()
        .find(|s| s.stream_type == StreamType::Video)
        .expect("video StreamIndex");
    let audio_si = manifest
        .streams
        .iter()
        .find(|s| s.stream_type == StreamType::Audio)
        .expect("audio StreamIndex");

    let video_ql = &video_si.qualities[0];
    let audio_ql = &audio_si.qualities[0];

    // Video: FourCC H264 + CodecPrivateData (already hex-decoded by the
    // parser) = start-code SPS+PPS whose SPS matches the demuxed track, and
    // whose bitrate matches what the packager computed.
    assert_eq!(video_ql.four_cc, FourCc::H264.name());
    assert!(video_ql.bitrate > 0, "video bitrate must be positive");
    let cpd = &video_ql.codec_private_data;
    assert_eq!(
        &cpd[0..4],
        &[0x00, 0x00, 0x00, 0x01],
        "SPS start code prefix"
    );
    let sps = demuxed_sps(media);
    assert_eq!(
        &cpd[4..4 + sps.len()],
        &sps[..],
        "CodecPrivateData SPS must equal the demuxed SPS bytes"
    );
    let rest = &cpd[4 + sps.len()..];
    assert_eq!(
        &rest[0..4],
        &[0x00, 0x00, 0x00, 0x01],
        "a PPS start code must follow the SPS"
    );

    // Audio: FourCC AACL + CodecPrivateData == demuxed ASC bytes, bitrate positive.
    assert_eq!(audio_ql.four_cc, FourCc::Aacl.name());
    assert!(audio_ql.bitrate > 0, "audio bitrate must be positive");
    let want_asc = demuxed_asc(media);
    assert_eq!(
        audio_ql.codec_private_data, want_asc,
        "audio CodecPrivateData must equal the demuxed ASC bytes"
    );

    // SamplingRate/Channels must match the decoded ASC.
    let asc = AudioSpecificConfig::parse(&want_asc).expect("parse ASC");
    let want_rate = asc.sampling_frequency().unwrap_or_else(|| {
        const RATES: [u32; 13] = [
            96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
        ];
        RATES[asc.sampling_frequency_index().raw() as usize]
    });
    assert_eq!(
        audio_ql.sampling_rate,
        Some(want_rate),
        "SamplingRate must match ASC"
    );
    assert_eq!(
        audio_ql.channels,
        Some(asc.channel_configuration().raw() as u16),
        "Channels must match ASC channel configuration"
    );
}

// ---------------------------------------------------------------------------
// Test 3 — Fragment `c` timeline (parsed + expanded via `enumerate_chunks`).
// ---------------------------------------------------------------------------

#[test]
fn fragment_c_timeline() {
    let out = build_smooth();
    let media = &out.media;
    let manifest = SmoothManifest::parse(&out.manifest, test_harness::limits::smooth_limits())
        .expect("parse manifest");

    for si in &manifest.streams {
        let track = match si.stream_type {
            StreamType::Video => video_track(media),
            StreamType::Audio => audio_track(media),
            StreamType::Text => panic!("unexpected text stream"),
        };

        // Number of `c` == number of emitted fragments for this track.
        let emitted = out
            .fragments
            .iter()
            .filter(|f| f.summary.track == track.spec.track_id)
            .count();
        assert_eq!(
            si.chunks_list.len(),
            emitted,
            "`c` count must equal emitted fragments for {}",
            si.stream_type
        );
        assert!(emitted > 0, "at least one fragment for {}", si.stream_type);

        // Expand the timeline (also exercises the bounded `r`-run expansion
        // path against real, non-adversarial input) and check the sum of
        // durations against the track total duration in TimeScale ticks.
        let expanded = si
            .enumerate_chunks(test_harness::limits::SMOOTH_MAX_CHUNK_RUN)
            .expect("enumerate_chunks");
        assert_eq!(expanded.len(), emitted);
        let sum_d: u64 = expanded.iter().map(|(_, d)| *d).sum();
        let media_ticks: u64 = track
            .samples
            .iter()
            .map(|s| s.timing.and_then(|t| t.duration()).unwrap_or(0) as u64)
            .sum();
        let ts = track.spec.timescale.get() as u64;
        let expected = (media_ticks * 10_000_000 + ts / 2) / ts;
        // The fragments tile the track's timeline from its (rounded) absolute
        // start, so the sum may differ from the rounded total by one tick.
        assert!(
            sum_d.abs_diff(expected) <= 1,
            "sum of c@d {sum_d} must equal the track total duration {expected} ({})",
            si.stream_type
        );

        // Only the first `c` carries an explicit @t; every entry has a `d`.
        assert!(
            si.chunks_list[0].t.is_some(),
            "first c must carry an explicit @t"
        );
        for c in &si.chunks_list {
            assert!(c.d.is_some(), "every c must carry @d");
        }
    }
}

// ---------------------------------------------------------------------------
// Test 4 — Fragment box structure + tfxd.
// ---------------------------------------------------------------------------

/// Find the tfxd uuid box inside a moof, returning (AbsoluteTime, Duration).
fn find_tfxd(fragment: &[u8]) -> (u64, u64) {
    // Walk top-level boxes to the moof.
    let mut off = 0usize;
    while off + 8 <= fragment.len() {
        let size = u32::from_be_bytes([
            fragment[off],
            fragment[off + 1],
            fragment[off + 2],
            fragment[off + 3],
        ]) as usize;
        let ty = &fragment[off + 4..off + 8];
        if ty == b"moof" {
            // Search for a uuid box with the tfxd usertype within the moof.
            let moof = &fragment[off..off + size];
            let mut i = 8usize;
            // Descend: mfhd, traf(...). We scan for "uuid" fourcc + TFXD usertype.
            while i + 8 <= moof.len() {
                let bsz =
                    u32::from_be_bytes([moof[i], moof[i + 1], moof[i + 2], moof[i + 3]]) as usize;
                let bty = &moof[i + 4..i + 8];
                if bty == b"uuid" && i + 8 + 16 <= moof.len() && moof[i + 8..i + 24] == TFXD_UUID {
                    // body after box header(8) + usertype(16): version/flags(4) then two u64s.
                    let p = &moof[i + 24 + 4..];
                    let at = u64::from_be_bytes([p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7]]);
                    let du =
                        u64::from_be_bytes([p[8], p[9], p[10], p[11], p[12], p[13], p[14], p[15]]);
                    return (at, du);
                }
                // Descend into traf container to keep scanning children.
                if bty == b"traf" {
                    i += 8;
                    continue;
                }
                if bsz == 0 {
                    break;
                }
                i += bsz;
            }
            panic!("tfxd uuid not found in moof");
        }
        if size == 0 {
            break;
        }
        off += size;
    }
    panic!("moof not found");
}

#[test]
fn fragment_box_structure_and_tfxd() {
    let out = build_smooth();
    let media = &out.media;
    let vid_id = video_track(media).spec.track_id;
    let video_frags: Vec<_> = out
        .fragments
        .iter()
        .filter(|f| f.summary.track == vid_id)
        .collect();
    assert!(!video_frags.is_empty(), "video fragments present");

    let mut last_seq = 0u32;
    for (idx, frag) in video_frags.iter().enumerate() {
        // Parses as moof + mdat.
        let (bx0, c0) = parse_box(&frag.bytes).expect("parse first box");
        // First box is styp; then moof, then mdat.
        assert_eq!(&bx0.header.box_type.get(), b"styp");
        let (bx1, c1) = parse_box(&frag.bytes[c0..]).expect("parse second box");
        assert_eq!(&bx1.header.box_type.get(), b"moof", "second box is moof");
        let (bx2, _c2) = parse_box(&frag.bytes[c0 + c1..]).expect("parse third box");
        assert_eq!(&bx2.header.box_type.get(), b"mdat", "third box is mdat");

        // tfxd present with the right UUID + AbsoluteTime == fragment start.
        let (at, du) = find_tfxd(&frag.bytes);
        assert_eq!(
            at, frag.summary.start,
            "tfxd AbsoluteTime must equal the fragment start (frag {idx})"
        );
        assert_eq!(
            du, frag.summary.duration,
            "tfxd Duration must equal the fragment duration"
        );

        // Sequence numbers increase.
        assert!(
            frag.summary.sequence as u32 > last_seq,
            "sequence numbers must strictly increase"
        );
        last_seq = frag.summary.sequence as u32;
    }
}

// ---------------------------------------------------------------------------
// Test 5 — Lossless round-trip (Smooth fragmentation is lossless), driven off
// the demuxed track spec directly (no init-segment synthesis needed here —
// see the parsed-manifest variant below for that).
// ---------------------------------------------------------------------------

#[test]
fn lossless_round_trip_video() {
    let out = build_smooth();
    let media = &out.media;
    let vid = video_track(media);
    let vid_id = vid.spec.track_id;

    // Build a fragmented-MP4 file: the CMAF init segment + every video
    // fragment's moof+mdat concatenated (drop the per-fragment styp so
    // Mp4Demux sees a clean moov + moof/mdat stream).
    // Smooth has no init segment: the client builds the track timescale from
    // the manifest `TimeScale` (10 MHz), so the fragments' `trun` values are
    // read in that timescale (issue #1022).
    let mut spec = vid.spec.clone();
    spec.timescale = broadcast_core::timescale!(10_000_000);
    let specs = vec![spec];
    let mut file = build_init_segment(&specs, media.movie_timescale).expect("init segment");

    for frag in out.fragments.iter().filter(|f| f.summary.track == vid_id) {
        // Strip the leading styp; append moof + mdat.
        let (styp, sc) = parse_box(&frag.bytes).unwrap();
        assert_eq!(&styp.header.box_type.get(), b"styp");
        file.extend_from_slice(&frag.bytes[sc..]);
    }

    let media2 = test_harness::collect::media_from_mp4(
        &file[..],
        test_harness::collect::CollectMode::Seekable,
    )
    .expect("re-demux");
    let vid2 = media2
        .tracks
        .iter()
        .find(|t| t.spec.track_id == vid_id)
        .expect("video track in re-demux");

    assert_eq!(
        vid2.samples.len(),
        vid.samples.len(),
        "sample count preserved (75 video samples)"
    );
    assert_eq!(vid.samples.len(), 75, "fixture has 75 video samples");

    for (i, (a, b)) in vid.samples.iter().zip(vid2.samples.iter()).enumerate() {
        assert_eq!(
            a.data, b.data,
            "coded NAL payload byte-identical at sample {i}"
        );
        let ts = u64::from(vid.spec.timescale.get());
        let in_10mhz = a
            .timing
            .and_then(|t| t.duration())
            .map(|d| ((u64::from(d) * 10_000_000 + ts / 2) / ts) as u32);
        assert_eq!(
            in_10mhz,
            b.timing.and_then(|t| t.duration()),
            "duration preserved at sample {i}"
        );
        assert_eq!(
            a.flags.is_sync, b.flags.is_sync,
            "sync flag preserved at sample {i}"
        );
    }
}

// ---------------------------------------------------------------------------
// Test 6 — Codec glue: parsed CodecPrivateData → synthesized init segment
// that Mp4Demux accepts (the Smooth-pull puller's exact need, issue #759 T1).
// No init segment ever comes over the wire in Smooth — this proves the
// manifest-only codec config is enough to reconstruct one.
// ---------------------------------------------------------------------------

#[test]
fn parsed_manifest_codec_glue_builds_working_init_segment() {
    let out = build_smooth();
    let media = &out.media;
    let manifest = SmoothManifest::parse(&out.manifest, test_harness::limits::smooth_limits())
        .expect("parse manifest");

    let vid = video_track(media);
    let aud = audio_track(media);

    let video_si = manifest
        .streams
        .iter()
        .find(|s| s.stream_type == StreamType::Video)
        .expect("video StreamIndex");
    let audio_si = manifest
        .streams
        .iter()
        .find(|s| s.stream_type == StreamType::Audio)
        .expect("audio StreamIndex");

    let video_spec = track_spec_from_quality_level(
        vid.spec.track_id,
        vid.spec.timescale,
        StreamType::Video,
        &video_si.qualities[0],
    )
    .expect("synthesize video TrackSpec from CodecPrivateData");
    let audio_spec = track_spec_from_quality_level(
        aud.spec.track_id,
        aud.spec.timescale,
        StreamType::Audio,
        &audio_si.qualities[0],
    )
    .expect("synthesize audio TrackSpec from CodecPrivateData");

    // The synthesized config must match the TS source's actual codec/geometry.
    match &video_spec.config {
        CodecConfig::Avc {
            config,
            width,
            height,
        } => {
            let sps = demuxed_sps(media);
            assert_eq!(config.config.sps.first().unwrap().get(), sps);
            let info = broadcast_bitstream::sps::decode_avc_sps(&sps).expect("decode real SPS");
            assert_eq!(
                *width,
                info.width() as u16,
                "width must match the TS source"
            );
            assert_eq!(
                *height,
                info.height() as u16,
                "height must match the TS source"
            );
        }
        _ => panic!("expected CodecConfig::Avc"),
    }
    match &audio_spec.config {
        CodecConfig::Aac {
            sample_rate,
            channel_count,
            ..
        } => {
            let want_asc = demuxed_asc(media);
            let asc = AudioSpecificConfig::parse(&want_asc).unwrap();
            let want_rate = asc.sampling_frequency().unwrap_or(44100);
            assert_eq!(
                *sample_rate, want_rate,
                "sample_rate must match the TS source"
            );
            assert_eq!(
                *channel_count,
                asc.channel_configuration().raw() as u16,
                "channel_count must match the TS source"
            );
        }
        _ => panic!("expected CodecConfig::Aac"),
    }

    // Build the init segment purely from the manifest-derived specs — no
    // Smooth init segment exists on the wire, so this IS the bootstrap.
    let specs = vec![video_spec, audio_spec];
    let mut file = build_init_segment(&specs, media.movie_timescale)
        .expect("build init segment from synthesized TrackSpecs");

    // Feed it the video fragments (styp stripped) exactly like a real puller
    // would append fetched fragment responses.
    for frag in out
        .fragments
        .iter()
        .filter(|f| f.summary.track == vid.spec.track_id)
    {
        let (styp, sc) = parse_box(&frag.bytes).unwrap();
        assert_eq!(&styp.header.box_type.get(), b"styp");
        file.extend_from_slice(&frag.bytes[sc..]);
    }

    let media2 = test_harness::collect::media_from_mp4(
        &file[..],
        test_harness::collect::CollectMode::Seekable,
    )
    .expect("Mp4Demux must accept the synthesized init segment + fragments");
    let vid2 = media2
        .tracks
        .iter()
        .find(|t| t.spec.track_id == vid.spec.track_id)
        .expect("video track in re-demux");
    assert_eq!(
        vid2.samples.len(),
        vid.samples.len(),
        "every video sample survives through the synthesized init segment"
    );
}

// ---------------------------------------------------------------------------
// Empty media is rejected.
// ---------------------------------------------------------------------------

#[test]
fn empty_media_rejected() {
    let media = Media::new(vec![], timescale(90_000));
    assert!(
        matches!(
            crate::packagers::smooth(&SmoothPackager, &media),
            Err(transmux::error::Error::InvalidInput(..))
        ),
        "empty Media must not package"
    );
}

/// #1022: two same-type tracks (two audio languages) must get distinct
/// StreamIndex `Name`s and fragment `Url` templates, or a client cannot tell
/// the streams' fragment requests apart ([MS-SSTR] §2.2.2.3: the template
/// names the stream by `Name`).
#[test]
fn same_type_tracks_get_distinct_stream_names_and_urls() {
    let mut media = demux_media();
    let mut second = audio_track(&media).clone();
    second.spec.track_id = broadcast_core::ids::TrackId::new(99);
    media.tracks.push(second);
    let manifest = crate::packagers::smooth(&SmoothPackager, &media).expect("package Smooth");
    let parsed = SmoothManifest::parse(&manifest, test_harness::limits::smooth_limits())
        .expect("parse manifest");
    assert_eq!(parsed.streams.len(), 3);
    let urls: Vec<&str> = parsed.streams.iter().map(|s| s.url.as_str()).collect();
    for i in 0..urls.len() {
        for j in i + 1..urls.len() {
            assert_ne!(urls[i], urls[j], "fragment Url templates must be unique");
        }
    }
    // The 2nd audio stream carries an explicit Name its Url is keyed by.
    let second = &parsed.streams[2];
    assert_eq!(second.name.as_deref(), Some("audio_2"));
    assert!(second.url.contains("Fragments(audio_2="), "{}", second.url);
}

/// Every `Url` the packager writes conforms to the strict `UrlPattern`
/// grammar, and two streams that state the same bitrate and the same fragment
/// start still name different request paths.
#[test]
fn every_written_url_is_in_the_grammar_and_paths_are_unique() {
    let mut media = demux_media();
    let mut second = audio_track(&media).clone();
    second.spec.track_id = broadcast_core::ids::TrackId::new(99);
    media.tracks.push(second);
    let manifest = crate::packagers::smooth(&SmoothPackager, &media).expect("package Smooth");
    let parsed = SmoothManifest::parse(&manifest, test_harness::limits::smooth_limits())
        .expect("parse manifest");
    let mut paths = Vec::new();
    for stream in &parsed.streams {
        let pattern = broadcast_smooth::FragmentUrlPattern::parse(&stream.url)
            .unwrap_or_else(|error| panic!("{error}"));
        paths.push(pattern.expand(&QualityLevel::new("AACL", 128_000, Vec::new()), 0));
    }
    let mut sorted = paths.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), paths.len(), "{paths:?}");
}

// ── Issue #4154: a break is stated in tfxd and the Manifest's c@t ──────────

/// Smooth has no discontinuity element: a break closes the open fragment and
/// the next fragment states its new start in `tfxd` (MS-SSTR §2.2.4.4) and in
/// the Manifest's `c@t` (§2.2.2.6). Both are read back independently here.
#[test]
fn a_forward_break_states_the_jump_in_tfxd_and_the_manifest() {
    use isobmff::smooth::fragment_tfxd;
    use transmux::SmoothOrigin;
    use transmux::mux_stage::{MuxOutput, SegmentOut};
    use transmux::smooth::SmoothSegmenter;

    let two = crate::discontinuity::forward();
    let specs: Vec<_> = two.media.tracks.iter().map(|t| t.spec.clone()).collect();
    let origin = SmoothOrigin::from_tracks(
        two.media
            .tracks
            .iter()
            .map(|track| (track.spec.timescale, track.samples.as_slice())),
    );
    let mut stage = SmoothSegmenter::new(
        specs.clone(),
        origin,
        core::time::Duration::from_secs(2),
        test_harness::pending_limits(),
    )
    .expect("Smooth segmenter");
    let outputs =
        crate::discontinuity::drive(&mut stage, &two, None).expect("Smooth states a forward break");
    let mut log = transmux::segment_log::SegmentSummaryLog::with_capacity(
        transmux::segment_log::LogCapacity::Unbounded,
    );
    let mut all: Vec<SegmentOut> = Vec::new();
    let mut broken: Vec<SegmentOut> = Vec::new();
    for output in outputs {
        if let MuxOutput::Segment(segment) = output {
            log.push(&segment).expect("summary");
            if segment.summary.discontinuous {
                broken.push((*segment).clone());
            }
            all.push(*segment);
        }
    }
    assert!(
        !broken.is_empty(),
        "at least the video track's next fragment is marked discontinuous"
    );
    for segment in &broken {
        let tfxd = fragment_tfxd(&segment.bytes).expect("every Smooth fragment carries tfxd");
        assert_eq!(
            tfxd.fragment_absolute_time(),
            segment.summary.start,
            "the fragment's tfxd states the same post-break start as its summary"
        );
        assert_eq!(tfxd.fragment_duration(), segment.summary.duration);
        // A forward jump is stated as given, never rebased away: the fragment
        // after the break opens a real gap after the one before it.
        let previous = all
            .iter()
            .find(|candidate| {
                candidate.summary.track == segment.summary.track
                    && candidate.summary.sequence.saturating_add(1) == segment.summary.sequence
            })
            .expect("the fragment before the break");
        let gap = segment.summary.start.saturating_sub(
            previous
                .summary
                .start
                .saturating_add(previous.summary.duration),
        );
        assert!(
            gap >= 5 * broadcast_smooth::SMOOTH_TIMESCALE,
            "the forward jump must stay stated, gap {gap}"
        );
    }

    let manifest = SmoothPackager.render(&specs, &log).expect("manifest");
    let parsed = SmoothManifest::parse(&manifest, test_harness::limits::smooth_limits())
        .expect("the manifest parses");
    for segment in &broken {
        let spec = specs
            .iter()
            .find(|spec| spec.track_id == segment.summary.track)
            .expect("the fragment names an announced track");
        let kind = match spec.config {
            CodecConfig::Avc { .. } => StreamType::Video,
            _ => StreamType::Audio,
        };
        let stream = parsed
            .streams
            .iter()
            .find(|stream| stream.stream_type == kind)
            .expect("the fragment's StreamIndex is in the manifest");
        let index = usize::try_from(segment.summary.sequence.saturating_sub(1))
            .expect("a small fragment ordinal");
        let chunk = stream
            .chunks_list
            .get(index)
            .expect("the break's chunk is in the manifest");
        assert_eq!(
            chunk.t,
            Some(segment.summary.start),
            "c@t states the post-break start instead of letting a client accumulate the old d"
        );
    }
}

/// A break that moves a track's time **backwards** cannot be stated on the
/// Manifest's chunk timeline ([MS-SSTR] §2.2.2.6: a client accumulates `c@d`
/// from `c@t`, and that timeline never goes back), so it is expressed by
/// rebasing: the first fragment after the break continues from the end of the
/// last one written — that track's last start plus its last duration — and
/// every later fragment keeps its spacing. The fragments' `tfxd` and the
/// re-parsed Manifest must both be monotonic on that continuing timeline.
#[test]
fn a_backward_break_continues_the_fragment_timeline() {
    use isobmff::smooth::fragment_tfxd;
    use transmux::SmoothOrigin;
    use transmux::mux_stage::{MuxOutput, SegmentOut};
    use transmux::smooth::SmoothSegmenter;

    let two = crate::discontinuity::backwards();
    // The fixture really does move media time backwards at the seam.
    for (track, &split) in two.media.tracks.iter().zip(&two.split) {
        let previous_end = track.samples[split - 1]
            .timing
            .and_then(|timing| {
                timing
                    .dts()
                    .map(|dts| dts + i64::from(timing.duration().unwrap_or(0)))
            })
            .expect("a timed sample");
        let seam = track.samples[split]
            .timing
            .and_then(|timing| timing.dts())
            .expect("a timed sample");
        assert!(
            seam < previous_end,
            "the seam must move time backwards: {seam} >= {previous_end}"
        );
    }

    let specs: Vec<_> = two.media.tracks.iter().map(|t| t.spec.clone()).collect();
    let origin = SmoothOrigin::from_tracks(
        two.media
            .tracks
            .iter()
            .map(|track| (track.spec.timescale, track.samples.as_slice())),
    );
    let mut stage = SmoothSegmenter::new(
        specs.clone(),
        origin,
        core::time::Duration::from_secs(2),
        test_harness::pending_limits(),
    )
    .expect("Smooth segmenter");
    let outputs = crate::discontinuity::drive(&mut stage, &two, None)
        .expect("a backward break is expressed by rebasing");
    let mut log = transmux::segment_log::SegmentSummaryLog::with_capacity(
        transmux::segment_log::LogCapacity::Unbounded,
    );
    let mut segments: Vec<SegmentOut> = Vec::new();
    for output in outputs {
        if let MuxOutput::Segment(segment) = output {
            log.push(&segment).expect("summary");
            segments.push(*segment);
        }
    }
    assert!(!segments.is_empty(), "the stage emitted no fragment");

    let mut seam_starts = Vec::new();
    for spec in &specs {
        let own: Vec<&SegmentOut> = segments
            .iter()
            .filter(|segment| segment.summary.track == spec.track_id)
            .collect();
        assert!(
            own.len() >= 2,
            "track {:?} needs a fragment on each side of the break",
            spec.track_id
        );
        for pair in own.windows(2) {
            assert_eq!(
                pair[1].summary.start,
                pair[0]
                    .summary
                    .start
                    .saturating_add(pair[0].summary.duration),
                "track {:?}: a fragment continues where the last one ended",
                spec.track_id
            );
        }
        let seam = own
            .iter()
            .find(|segment| segment.summary.discontinuous)
            .expect("the break marks the first fragment after it");
        let tfxd = fragment_tfxd(&seam.bytes).expect("every Smooth fragment carries tfxd");
        assert_eq!(
            tfxd.fragment_absolute_time(),
            seam.summary.start,
            "the rebased fragment states its continuing start in tfxd"
        );
        assert_eq!(tfxd.fragment_duration(), seam.summary.duration);
        seam_starts.push(seam.summary.start);
    }
    // Each track continues from its *own* last end, so the two seams differ:
    // a rebase by another track's duration would place them at one value.
    assert!(
        seam_starts.windows(2).any(|pair| pair[0] != pair[1]),
        "the tracks must end at different times for this test to bite: {seam_starts:?}"
    );

    let manifest = SmoothPackager.render(&specs, &log).expect("manifest");
    let parsed = SmoothManifest::parse(&manifest, test_harness::limits::smooth_limits())
        .expect("the manifest parses");
    for stream in &parsed.streams {
        let kind = stream.stream_type;
        let spec = specs
            .iter()
            .find(|spec| {
                matches!(
                    (&spec.config, kind),
                    (CodecConfig::Avc { .. }, StreamType::Video)
                        | (CodecConfig::Aac { .. }, StreamType::Audio)
                )
            })
            .expect("every stream names an announced track");
        let own: Vec<&SegmentOut> = segments
            .iter()
            .filter(|segment| segment.summary.track == spec.track_id)
            .collect();
        let chunks = stream
            .enumerate_chunks(test_harness::limits::SMOOTH_MAX_CHUNK_RUN)
            .expect("the manifest's chunk times are monotonic");
        assert_eq!(
            chunks,
            own.iter()
                .map(|segment| (segment.summary.start, segment.summary.duration))
                .collect::<Vec<_>>(),
            "the manifest states exactly the fragment times the stage emitted"
        );
    }
}

/// Fuzz target `transmux_segmenters`: `SegmentSummary::bytes` is the size of
/// the segment's bytes; the Smooth segmenter stated the coded sample bytes
/// (22 of a 178-byte fragment), which is `TrackPart::bytes`.
#[test]
fn a_smooth_fragments_summary_states_the_size_of_its_bytes() {
    use broadcast_core::stage::{Instant, Stage};
    use transmux::SmoothOrigin;
    use transmux::mux_stage::{MuxInput, MuxOutput};
    use transmux::pipeline::Sample;
    use transmux::smooth::SmoothSegmenter;

    let spec = crate::hub_fixtures::video_track();
    let track = spec.track_id;
    let mut stage = SmoothSegmenter::new(
        vec![spec],
        SmoothOrigin::default(),
        core::time::Duration::from_secs(2),
        test_harness::pending_limits(),
    )
    .expect("Smooth segmenter");
    for dts in [0, 3000] {
        let sample =
            Sample::new(vec![0u8; 11], Some(dts), Some(dts), Some(3000), true).expect("sample");
        stage
            .feed(MuxInput::Sample { track, sample }, Instant::ZERO)
            .expect("feed");
    }
    stage.finish().expect("finish");
    let Some(MuxOutput::Segment(segment)) = stage.poll() else {
        panic!("a fragment");
    };
    assert_eq!(segment.summary.bytes, segment.bytes.len() as u64);
    assert_eq!(
        segment.tracks[0].bytes, 22,
        "the track part states the coded bytes"
    );
}

/// A track whose samples all precede the origin (a late track that began
/// before the others) used to clamp every fragment's start to 0, so the
/// request path `Fragments(<name>=0)` named all of them (#4700 R5-3).
#[test]
fn fragments_before_the_origin_keep_strictly_increasing_contiguous_starts() {
    use broadcast_core::stage::{Instant, Stage};
    use transmux::SmoothOrigin;
    use transmux::mux_stage::{MuxInput, MuxOutput};
    use transmux::pipeline::Sample;
    use transmux::smooth::SmoothSegmenter;

    const SAMPLES: i64 = 8;
    const ORIGIN_SECONDS: i64 = 100;
    let spec = crate::hub_fixtures::video_track();
    let track = spec.track_id;
    let second = i64::from(spec.timescale.get());
    let mut stage = SmoothSegmenter::new(
        vec![spec.clone()],
        SmoothOrigin::new(ORIGIN_SECONDS * second, spec.timescale),
        core::time::Duration::from_secs(2),
        test_harness::pending_limits(),
    )
    .expect("Smooth segmenter");
    for index in 0..SAMPLES {
        let dts = index * second;
        let sample = Sample::new(
            vec![0u8; 4],
            Some(dts),
            Some(dts),
            Some(u32::try_from(second).expect("one second fits")),
            true,
        )
        .expect("sample");
        stage
            .feed(MuxInput::Sample { track, sample }, Instant::ZERO)
            .expect("feed");
    }
    stage.finish().expect("finish");
    let mut segments = Vec::new();
    while let Some(output) = stage.poll() {
        if let MuxOutput::Segment(segment) = output {
            segments.push(segment.summary);
        }
    }
    assert!(segments.len() >= 3, "several fragments: {segments:?}");
    for pair in segments.windows(2) {
        assert!(
            pair[1].start > pair[0].start,
            "a start repeats: {segments:?}"
        );
        assert_eq!(
            pair[1].start,
            pair[0].start + pair[0].duration,
            "fragments stay contiguous: {segments:?}"
        );
    }
}

#[test]
fn a_repeated_keyframe_decode_time_does_not_repeat_a_fragment_start() {
    use broadcast_core::stage::{Instant, Stage};
    use transmux::SmoothOrigin;
    use transmux::mux_stage::{MuxInput, MuxOutput};
    use transmux::pipeline::Sample;
    use transmux::smooth::SmoothSegmenter;

    let spec = crate::hub_fixtures::video_track();
    let track = spec.track_id;
    let second = u32::try_from(spec.timescale.get()).expect("a timescale fits");
    let mut stage = SmoothSegmenter::new(
        vec![spec.clone()],
        SmoothOrigin::default(),
        core::time::Duration::from_secs(1),
        test_harness::pending_limits(),
    )
    .expect("Smooth segmenter");
    for dts in [0_i64, 0, i64::from(second)] {
        let sample =
            Sample::new(vec![0u8; 4], Some(dts), Some(dts), Some(second), true).expect("sample");
        stage
            .feed(MuxInput::Sample { track, sample }, Instant::ZERO)
            .expect("feed");
    }
    stage.finish().expect("finish");
    let mut starts = Vec::new();
    while let Some(output) = stage.poll() {
        if let MuxOutput::Segment(segment) = output {
            starts.push(segment.summary.start);
        }
    }
    assert!(starts.len() >= 2, "{starts:?}");
    assert!(
        starts.windows(2).all(|pair| pair[0] < pair[1]),
        "{starts:?}"
    );
}
