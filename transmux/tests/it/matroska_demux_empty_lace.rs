//! A laced Block whose lace holds a zero-length frame: the Matroska reader
//! delivers it as an empty frame (RFC 9559 does not forbid it), and
//! `MatroskaDemux`, which cannot make a sample of no bytes, skips it and
//! reports `Damage` while every other frame of the Block keeps its time.

use broadcast_core::Serialize;
use broadcast_core::damage::DamageKind;
use broadcast_matroska::ebml::document::{
    DOC_TYPE_ID, DOC_TYPE_READ_VERSION_ID, DOC_TYPE_VERSION_ID, EBML_ID, EBML_MAX_ID_LENGTH_ID,
    EBML_MAX_SIZE_LENGTH_ID, EBML_READ_VERSION_ID, EBML_VERSION_ID,
};
use broadcast_matroska::ebml::vint::VintSize;
use broadcast_matroska::ebml::{ElementHeader, ElementId};
use broadcast_matroska::matroska::block::{FLAG_KEYFRAME, FLAG_LACING_XIPH};
use broadcast_matroska::matroska::ids;
use broadcast_matroska::matroska::{Block, BlockHeader, Lacing};
use broadcast_matroska::writer::{InfoSpec, TrackSpec, info_element, tracks_element};
use test_harness::collect::{CollectMode, media_from_matroska};

const OPUS_HEAD: &[u8] = b"OpusHead\x01\x02\x38\x01\x80\xBB\x00\x00\x00\x00\x00";

fn element(id: u32, payload: &[u8]) -> Vec<u8> {
    let header = ElementHeader::new(
        ElementId::try_from_raw(id).unwrap(),
        VintSize::minimal(payload.len() as u64).unwrap(),
    );
    let mut out = vec![0u8; header.serialized_len()];
    header.write(&mut out).unwrap();
    out.extend_from_slice(payload);
    out
}

fn document(frames: &[&[u8]]) -> Vec<u8> {
    let info = info_element(&InfoSpec::new(1_000_000, 0.0)).unwrap();
    let specs = [TrackSpec {
        track_number: 1,
        track_uid: 1,
        track_type: 2,
        codec_id: "A_OPUS",
        codec_private: Some(OPUS_HEAD),
        default_duration_ns: Some(20_000_000),
        codec_delay_ns: None,
        seek_pre_roll_ns: None,
        video: None,
        audio: Some((2, 48_000.0)),
    }];
    let tracks = tracks_element(&specs).unwrap();
    let mut cluster = element(ids::TIMESTAMP, &[0]);
    for (index, lace) in frames.chunks(3).enumerate() {
        let header = BlockHeader::with_values(
            1,
            i16::try_from(index * 60).unwrap(),
            FLAG_KEYFRAME | FLAG_LACING_XIPH,
        )
        .unwrap();
        let lacing = Lacing::Xiph {
            frames: lace.to_vec(),
        };
        let payload = Block::from_parts(header, lacing).try_to_bytes().unwrap();
        cluster.extend_from_slice(&element(ids::SIMPLE_BLOCK, &payload));
    }
    let mut segment = info.try_to_bytes().unwrap();
    segment.extend_from_slice(&tracks.try_to_bytes().unwrap());
    segment.extend_from_slice(&element(ids::CLUSTER, &cluster));
    let mut ebml = Vec::new();
    for (id, value) in [
        (EBML_VERSION_ID, b"\x01".as_slice()),
        (EBML_READ_VERSION_ID, b"\x01"),
        (EBML_MAX_ID_LENGTH_ID, b"\x04"),
        (EBML_MAX_SIZE_LENGTH_ID, b"\x08"),
        (DOC_TYPE_ID, b"matroska"),
        (DOC_TYPE_VERSION_ID, b"\x04"),
        (DOC_TYPE_READ_VERSION_ID, b"\x02"),
    ] {
        ebml.extend_from_slice(&element(id, value));
    }
    let mut out = element(EBML_ID, &ebml);
    out.extend_from_slice(&element(ids::SEGMENT, &segment));
    out
}

#[test]
fn an_empty_laced_frame_is_skipped_and_reported_without_moving_its_neighbours() {
    let bytes = document(&[b"aa", b"", b"cc", b"dd", b"ee", b"ff"]);
    let media = media_from_matroska(&bytes, CollectMode::Seekable).expect("demux");
    let track = &media.tracks[0];
    let data: Vec<&[u8]> = track.samples.iter().map(|s| &s.data[..]).collect();
    assert_eq!(data, [b"aa".as_slice(), b"cc", b"dd", b"ee", b"ff"]);
    let dropped = media
        .damages
        .iter()
        .filter(|d| d.kind() == DamageKind::MediaUnitDropped)
        .count();
    assert_eq!(dropped, 1, "{:?}", media.damages);
    let times: Vec<i64> = track
        .samples
        .iter()
        .map(|s| s.timing.expect("timed").pts().expect("pts"))
        .collect();
    let step = times[2] - times[1];
    assert_eq!(
        times[1] - times[0],
        2 * step,
        "the skipped frame's slot stays empty"
    );
}
