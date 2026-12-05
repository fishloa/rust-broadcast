//! Real 4K Dolby Vision media demuxes end to end under the smallest profile
//! (`private/fixtures/video/dolby-vision/`, PROVENANCE.md): per-unit caps are
//! ceilings, not allocations (#4809).

#![cfg(feature = "std")]

use broadcast_core::Profile;
use broadcast_core::stage::{Demand, Instant, Stage};
use test_harness::collect::{Collected, CollectedTrack, media_from_events, media_from_ts};
use transmux::ir::CodecConfig;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};
use transmux::mux_stage::MuxOutput;
use transmux::segmenter::PendingLimits;
use transmux::{StreamingTsDemux, StreamingTsHlsSegmenter, TsDemuxLimits, TsHlsTimings};

const TS: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.ts";
const MP4: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4";
const MIN_SAMPLES: usize = 200;
const TS_HLS_TARGET_SECS: u32 = 1;
const TS_HLS_WINDOW: usize = 16;

fn segment_ts_hls_embedded(media: &Collected) -> crate::ts_hls_stage::HlsOutput {
    let specs: Vec<_> = media
        .tracks
        .iter()
        .map(|track| track.spec.clone())
        .collect();
    let mut seg = StreamingTsHlsSegmenter::new(
        specs,
        TS_HLS_TARGET_SECS,
        TS_HLS_WINDOW,
        PendingLimits::for_profile(Profile::Embedded),
        TsHlsTimings::for_profile(Profile::Embedded),
    )
    .expect("embedded TS-HLS segmenter");
    let outputs =
        test_harness::collect::drive(&mut seg, media, Instant::ZERO).expect("segment media");
    let segments = outputs
        .into_iter()
        .filter_map(|output| match output {
            MuxOutput::Segment(segment) => Some(segment.bytes.to_vec()),
            _ => None,
        })
        .collect();
    crate::ts_hls_stage::HlsOutput {
        segments,
        playlist: seg.playlist().expect("playlist"),
    }
}

fn video(media: &Collected) -> &CollectedTrack {
    media
        .tracks
        .iter()
        .find(|track| matches!(track.spec.config, CodecConfig::Hevc { .. }))
        .expect("an HEVC video track")
}

fn collect_ts(bytes: &[u8]) -> Collected {
    let mut demux = StreamingTsDemux::new(TsDemuxLimits::for_profile(Profile::Embedded));
    for piece in bytes.chunks(188 * 64) {
        demux.feed(piece).expect("4K TS demux");
    }
    demux.finish().expect("4K TS finish");
    let mut events = Vec::new();
    while let Some(event) = demux.poll_event() {
        events.push(event);
    }
    media_from_events(events)
}

fn collect_mp4(bytes: &[u8]) -> Collected {
    let total = u64::try_from(bytes.len()).expect("fixture length");
    let config = Mp4DemuxConfig::new(isobmff::Limits::for_profile(Profile::Embedded))
        .with_total_len(Some(total));
    let mut demux = Mp4Demux::sequential(config);
    let mut offset = 0usize;
    while offset < bytes.len() {
        let want = match demux.demand() {
            Demand::Next { hint } => hint.max(1),
            Demand::At { offset: at, len } => {
                let end = usize::try_from(at)
                    .unwrap_or(usize::MAX)
                    .saturating_add(len);
                end.saturating_sub(offset).max(1)
            }
            _ => 1,
        };
        let take = want.min(bytes.len() - offset);
        demux
            .feed(Mp4Input::Next(&bytes[offset..offset + take]), Instant::ZERO)
            .expect("4K MP4 demux");
        offset += take;
    }
    demux.finish().expect("4K MP4 finish");
    let mut events = Vec::new();
    while let Some(event) = demux.poll() {
        events.push(event);
    }
    media_from_events(events)
}

#[test]
fn embedded_ts_profile_demuxes_the_real_4k_fixture() {
    let Some(bytes) = test_fixtures::require_bytes(TS, "profile-4k") else {
        return;
    };
    let media = collect_ts(&bytes);
    let track = video(&media);
    assert!(
        track.samples.len() >= MIN_SAMPLES,
        "only {} 4K samples",
        track.samples.len()
    );
    assert!(track.spec.dovi.is_some(), "Dolby Vision record");
    assert_eq!(
        transmux::RtpStreamLimits::for_profile(Profile::Embedded).max_au_bytes,
        broadcast_core::units::UNIT_BYTES_4K
    );
}

#[test]
fn embedded_mp4_profile_demuxes_the_real_4k_fixture() {
    let Some(bytes) = test_fixtures::require_bytes(MP4, "profile-4k") else {
        return;
    };
    let media = collect_mp4(&bytes);
    let track = video(&media);
    assert!(
        track.samples.len() >= MIN_SAMPLES,
        "only {} 4K samples",
        track.samples.len()
    );
    assert!(track.spec.dovi.is_some(), "Dolby Vision record");
    assert_eq!(
        isobmff::Limits::for_profile(Profile::Embedded).max_sample_bytes as usize,
        broadcast_core::units::UNIT_BYTES_4K
    );
}

const SYNTHETIC_UNIT: usize = 20 * 1024 * 1024;

#[test]
fn embedded_fmp4_reader_accepts_a_fragment_over_16_mib() {
    use broadcast_core::ids::TrackId;
    use broadcast_core::timescale::Timescale;
    use isobmff::writer::{
        FragmentOptions, FragmentTrack, FragmentedWriter, SampleData, SampleEntry, SampleMeta,
        TrackSetup, Writer, fragmented_segment,
    };
    use isobmff::{Mode, Reader, ReaderConfig, SampleOrder, Step};

    let limits = isobmff::Limits::for_profile(Profile::Embedded);
    assert!(
        limits.max_sample_bytes as usize >= SYNTHETIC_UNIT,
        "Embedded sample cap must hold a 4K unit"
    );
    let setup = TrackSetup::new(
        TrackId::new(1),
        *b"vide",
        b"VideoHandler\0".to_vec(),
        Timescale::try_new(1000).expect("timescale"),
        SampleEntry::Raw {
            fourcc: *b"avc1",
            body: vec![0, 0, 0, 8, b'a', b'v', b'c', b'1'],
        },
    );
    let writer: FragmentedWriter = Writer::fragmented(
        vec![setup],
        Timescale::try_new(1000).expect("timescale"),
        limits,
    )
    .expect("writer");
    let mut bytes = writer.init().expect("init");
    let sample = vec![0xAA; SYNTHETIC_UNIT];
    let meta = SampleMeta {
        duration: 1,
        composition_offset: 0,
        sync: true,
        aux: None,
        description_index: 1,
    };
    let samples = [SampleData {
        meta: &meta,
        data: &sample,
    }];
    let tracks = [FragmentTrack {
        track_id: TrackId::new(1),
        base_decode_time: 0,
        samples: &samples,
        trex: Default::default(),
    }];
    let fragment = fragmented_segment(
        &tracks,
        &FragmentOptions {
            sequence_number: 1,
            styp: None,
            events: &[],
            layout: None,
            position: 0,
        },
    )
    .expect("fragment");
    bytes.extend_from_slice(&fragment.bytes);

    let mut reader = Reader::new(
        ReaderConfig::new(limits)
            .with_total_len(Some(bytes.len() as u64))
            .with_order(SampleOrder::DecodeTime)
            .with_mode(Mode::Permissive),
    );
    let mut largest = 0usize;
    loop {
        match reader.step().expect("reader step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Sample(sample) => largest = largest.max(sample.size as usize),
            Step::Done => break,
            other => eprintln!("STEP {other:?}"),
        }
    }
    assert!(
        largest >= SYNTHETIC_UNIT,
        "the 20 MiB MP4 sample was not read"
    );
}

fn rtp_avc_config() -> CodecConfig {
    use isobmff::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
    CodecConfig::Avc {
        config: AVCConfigurationBox::new(AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 0x42,
            profile_compatibility: 0,
            level_indication: 0x1E,
            length_size_minus_one: 3,
            sps: vec![],
            pps: vec![],
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: vec![],
        }),
        width: 0,
        height: 0,
    }
}

#[test]
fn embedded_rtp_depacketiser_accepts_an_access_unit_over_4_mib() {
    use broadcast_core::ids::TrackId;
    use transmux::RtpStreamLimits;
    use transmux::rtp::RtpMediaKind;
    use transmux::rtp_stream::{RtpStreamDepacketiser, RtpStreamTrack};

    let id = TrackId::new(1);
    let mut depacketiser = RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(
            id,
            RtpMediaKind::H264,
            rtp_avc_config(),
            test_harness::values::timescale(90_000),
        )],
        RtpStreamLimits::for_profile(Profile::Embedded),
    );
    let mut packet = vec![0x80u8, 0x80 | 96];
    packet.extend_from_slice(&0u16.to_be_bytes());
    packet.extend_from_slice(&1000u32.to_be_bytes());
    packet.extend_from_slice(&[0, 0, 0, 0]);
    packet.push(0x65);
    packet.resize(13 + 5 * 1024 * 1024, 0xAA);
    depacketiser
        .push(id, &packet)
        .expect("a 5 MiB AU is accepted");
}

#[test]
fn embedded_4k_dv_ts_segments_into_ts_hls_and_redemuxes_every_sample() {
    let Some(bytes) = test_fixtures::require_bytes(TS, "profile-4k") else {
        return;
    };
    let media = collect_ts(&bytes);
    let want = video(&media).samples.len();
    let output = segment_ts_hls_embedded(&media);
    assert!(
        output.segments.len() > 1,
        "one 7 s capture yields many segments"
    );
    assert!(output.playlist.contains("#EXT-X-ENDLIST"));

    let mut got = 0;
    for segment in &output.segments {
        let redemuxed = media_from_ts(segment).expect("TS-HLS segment re-demuxes");
        got += redemuxed
            .tracks
            .iter()
            .find(|track| matches!(track.spec.config, CodecConfig::Hevc { .. }))
            .expect("a HEVC track in every TS-HLS segment")
            .samples
            .len();
    }
    assert_eq!(got, want, "segmenting must carry every HEVC sample");

    let codec =
        transmux::rfc6381_codec_string(&video(&media).spec.config).expect("HEVC codec string");
    let CodecConfig::Hevc { config, .. } = &video(&media).spec.config else {
        panic!("a HEVC track");
    };
    let sps = config
        .config
        .arrays
        .iter()
        .find(|array| array.nal_unit_type == broadcast_bitstream::nal::HEVC_SPS_NUT)
        .and_then(|array| array.nalus.first())
        .expect("an SPS in hvcC")
        .get();
    let info = broadcast_bitstream::sps::decode_hevc_sps(sps).expect("decode SPS");
    assert_eq!(codec, broadcast_bitstream::rfc6381::rfc6381_hvc1(&info));
    assert!(
        codec.starts_with("hvc1."),
        "TS HLS CODECS uses hvc1: {codec}"
    );
}

#[test]
fn embedded_4k_dv_ts_hls_passes_mediastreamvalidator() {
    if !test_fixtures::process::msv::available() {
        eprintln!(
            "SKIP embedded_4k_dv_ts_hls_passes_mediastreamvalidator: mediastreamvalidator is not installed"
        );
        return;
    }
    let Some(bytes) = test_fixtures::require_bytes(TS, "profile-4k") else {
        return;
    };
    let media = collect_ts(&bytes);
    let output = segment_ts_hls_embedded(&media);
    let dir = test_fixtures::process::scratch_dir("profile-4k-ts-hls-msv");
    std::fs::write(dir.join("out.m3u8"), &output.playlist).expect("write playlist");
    for (index, segment) in output.segments.iter().enumerate() {
        std::fs::write(dir.join(format!("seg{index}.ts")), segment).expect("write segment");
    }
    let report = test_fixtures::process::msv::MsvRun::new(&dir, "out.m3u8")
        .timeout(std::time::Duration::from_secs(60))
        .deadline(std::time::Duration::from_secs(120))
        .run();
    let findings = test_fixtures::process::msv::findings(&report);
    assert!(findings.is_empty(), "mediastreamvalidator: {findings:?}");
}
