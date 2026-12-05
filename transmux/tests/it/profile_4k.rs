//! Real 4K Dolby Vision media demuxes end to end under the smallest profile
//! (`private/fixtures/video/dolby-vision/`, PROVENANCE.md): per-unit caps are
//! ceilings, not allocations (#4809).

#![cfg(feature = "std")]

use broadcast_core::Profile;
use broadcast_core::stage::{Demand, Instant, Stage};
use test_harness::collect::{Collected, CollectedTrack, media_from_events};
use transmux::ir::CodecConfig;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};
use transmux::{StreamingTsDemux, TsDemuxLimits};

const TS: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.ts";
const MP4: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4";
const MIN_SAMPLES: usize = 200;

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

fn synthetic_ts() -> Vec<u8> {
    let fixture = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&fixture).expect("fixture demux");
    let track = media.tracks[0].spec.clone();
    let mut stage = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    Stage::feed(
        &mut stage,
        MuxInput::Track(Box::new(track.clone())),
        Instant::ZERO,
    )
    .expect("announce track");
    let mut data = vec![0xAA; SYNTHETIC_UNIT];
    data[..4].copy_from_slice(&((SYNTHETIC_UNIT - 4) as u32).to_be_bytes());
    data[4] = 0x41;
    let sample = transmux::Sample::new(
        data,
        Some(0),
        Some(0),
        Some(90_000),
        true,
    )
    .expect("sample");
    Stage::feed(
        &mut stage,
        MuxInput::Sample {
            track: track.track_id,
            sample,
        },
        Instant::ZERO,
    )
    .expect("mux 4K unit");
    Stage::finish(&mut stage).expect("mux finish");
    let mut bytes = Vec::new();
    while let Some(MuxOutput::Bytes(chunk)) = stage.poll() {
        bytes.extend_from_slice(&chunk);
    }
    bytes
}

#[test]
fn embedded_ts_demux_accepts_a_synthetic_4k_unit_over_16_mib() {
    let bytes = synthetic_ts();
    let media = collect_ts(&bytes);
    assert!(
        media
            .tracks
            .iter()
            .flat_map(|track| &track.samples)
            .any(|sample| sample.data.len() >= SYNTHETIC_UNIT),
        "the 20 MiB unit was not recovered"
    );
}

#[test]
fn embedded_fmp4_reader_accepts_a_fragment_over_16_mib() {
    use broadcast_core::ids::TrackId;
    use broadcast_core::timescale::Timescale;
    use isobmff::writer::{
        FragmentTrack, FragmentedWriter, FragmentOptions, SampleData, SampleMeta, SampleEntry,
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
    assert!(largest >= SYNTHETIC_UNIT, "the 20 MiB MP4 sample was not read");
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
    use transmux::rtp_stream::{RtpStreamDepacketiser, RtpStreamTrack};
    use transmux::rtp::RtpMediaKind;
    use transmux::RtpStreamLimits;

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
    depacketiser.push(id, &packet).expect("a 5 MiB AU is accepted");
}
