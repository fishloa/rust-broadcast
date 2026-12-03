//! The TS and Program Stream demuxers build an `avcC` through the one owner
//! (`broadcast_bitstream::codec_config_ext`): the same High 4:2:2 10-bit SPS
//! from either gives the same record and the same RFC 6381 codec string
//! (#4416). The PS path used to drop the chroma format and bit depths.

use broadcast_core::Serialize;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use test_harness::collect::{Collected, CollectedTrack, drive, media_from_ps, media_from_ts};
use transmux::pipeline::{CodecConfig, Sample, TrackSpec};

const SPS: [u8; 10] = [0x67, 0x7A, 0x00, 0x1F, 0xB6, 0xCE, 0x80, 0x50, 0x05, 0xB9];
const PPS: [u8; 4] = [0x68, 0xCE, 0x3C, 0x80];
const IDR: [u8; 5] = [0x65, 0x88, 0x84, 0x00, 0x10];
const START_CODE: [u8; 4] = [0, 0, 0, 1];
const PES_HEADER_LEN: u8 = 5;
const HELD_LIMIT: u64 = u64::MAX;
const TICKS: i64 = 3_000;

fn annexb(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(nal);
    }
    out
}

fn pts_field(pts: u64) -> [u8; 5] {
    [
        0x21 | (((pts >> 29) & 0x0E) as u8),
        (pts >> 22) as u8,
        (((pts >> 14) & 0xFE) as u8) | 1,
        (pts >> 7) as u8,
        (((pts << 1) & 0xFE) as u8) | 1,
    ]
}

fn ps_pack(pts: u64, payload: &[u8]) -> Vec<u8> {
    const PACK_HEADER: [u8; 14] = [
        0x00, 0x00, 0x01, 0xBA, 0x44, 0x00, 0x04, 0x00, 0x04, 0x01, 0x43, 0x37, 0x8B, 0xF8,
    ];
    let mut out = PACK_HEADER.to_vec();
    out.extend_from_slice(&[0x00, 0x00, 0x01, 0xE0]);
    let len = u16::try_from(payload.len() + 3 + usize::from(PES_HEADER_LEN)).expect("fits");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&[0x80, 0x80, PES_HEADER_LEN]);
    out.extend_from_slice(&pts_field(pts));
    out.extend_from_slice(payload);
    out
}

fn avc_of(media: &Collected) -> (Vec<u8>, String) {
    let config = &media.tracks[0].spec.config;
    let CodecConfig::Avc { config: avcc, .. } = config else {
        panic!("not an AVC track: {config:?}");
    };
    let mut bytes = vec![0u8; avcc.serialized_len()];
    avcc.serialize_into(&mut bytes).expect("serialise avcC");
    (
        bytes,
        transmux::dash::rfc6381_codec_string(config).expect("codec string"),
    )
}

#[test]
fn a_high_422_10_bit_sps_gives_the_same_avcc_from_ts_and_ps() {
    let picture = annexb(&[&SPS, &PPS, &IDR]);

    let mut ps = Vec::new();
    for index in 0..3u64 {
        ps.extend(ps_pack(index * 3_000, &picture));
    }
    let from_ps = media_from_ps(&ps, ps.len()).expect("demux the program stream");

    let avcc = broadcast_bitstream::codec_config_ext::avc_config_from_sps_pps(
        vec![isobmff::AvcSps::new(SPS.to_vec())],
        vec![isobmff::AvcPps::new(PPS.to_vec())],
    )
    .expect("owner avcC");
    let spec = TrackSpec::new(
        TrackId::new(1),
        transmux::rtp::VIDEO_CLOCK_TIMESCALE,
        CodecConfig::Avc {
            config: avcc,
            width: 1280,
            height: 720,
        },
    );
    let mut length_prefixed = Vec::new();
    for nal in [&SPS[..], &PPS[..], &IDR[..]] {
        length_prefixed.extend_from_slice(&u32::try_from(nal.len()).expect("fits").to_be_bytes());
        length_prefixed.extend_from_slice(nal);
    }
    let samples: Vec<Sample> = (0..3)
        .map(|index| {
            Sample::new(
                length_prefixed.clone(),
                Some(index * TICKS),
                Some(index * TICKS),
                Some(u32::try_from(TICKS).expect("fits")),
                index == 0,
            )
            .expect("sample")
        })
        .collect();
    let source = Collected::new(
        vec![CollectedTrack::new(spec, samples)],
        transmux::rtp::VIDEO_CLOCK_TIMESCALE,
    );
    let mut mux = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        HELD_LIMIT,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let mut ts = Vec::new();
    for output in drive(&mut mux, &source, Instant::ZERO).expect("mux TS") {
        if let transmux::mux_stage::MuxOutput::Bytes(bytes) = output {
            ts.extend_from_slice(&bytes);
        }
    }
    let from_ts = media_from_ts(&ts).expect("demux the transport stream");

    let (ts_avcc, ts_codec) = avc_of(&from_ts);
    let (ps_avcc, ps_codec) = avc_of(&from_ps);
    assert_eq!(ts_avcc, ps_avcc, "one avcC for one SPS");
    assert_eq!(ts_codec, ps_codec, "one codec string for one SPS");
    assert!(
        ts_codec.starts_with("avc1.7A"),
        "High 4:2:2 profile: {ts_codec}"
    );
}
