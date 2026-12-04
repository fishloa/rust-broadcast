//! `annexb::parameter_sets` and `codec_config_ext::config_from_annexb_au` on the
//! first IDR access unit of a real H.264 and a real HEVC transport stream.

#![cfg(all(feature = "isobmff", feature = "hevc"))]

use std::collections::BTreeMap;

use broadcast_bitstream::annexb::{iter_annexb_nals, parameter_sets};
use broadcast_bitstream::codec_config_ext::{AnnexBConfig, config_from_annexb_au};
use broadcast_bitstream::nal::{NalCodec, is_idr_nal};
use mpeg_pes::PesAssembler;
use mpeg_ts::ts::TsPacket;

const TS_PACKET_SIZE: usize = 188;

fn first_idr_access_unit(file: &[u8], codec: NalCodec) -> Vec<u8> {
    let mut assemblers: BTreeMap<u16, PesAssembler> = BTreeMap::new();
    for packet in file.chunks_exact(TS_PACKET_SIZE) {
        let Ok(ts) = TsPacket::parse(packet) else {
            continue;
        };
        let Some(payload) = ts.payload else {
            continue;
        };
        let assembler = assemblers
            .entry(ts.header.pid.value())
            .or_insert_with(|| PesAssembler::new(1 << 24));
        let Some(pes) = assembler.feed(ts.header.pusi, payload) else {
            continue;
        };
        if iter_annexb_nals(&pes).any(|nal| is_idr_nal(codec, nal)) {
            return pes.to_vec();
        }
    }
    panic!("the capture carries no IDR access unit");
}

#[test]
fn the_h264_idr_access_unit_yields_its_parameter_sets_and_an_avcc() {
    let au = first_idr_access_unit(&test_fixtures::read("ts/h264-aac.ts"), NalCodec::Avc);
    let sets = parameter_sets(NalCodec::Avc, &au);
    assert_eq!(sets.sps().len(), 1);
    assert_eq!(sets.pps().len(), 1);
    assert!(sets.vps().is_empty());
    assert!(!sets.is_empty());

    let Some(AnnexBConfig::Avc(config)) = config_from_annexb_au(NalCodec::Avc, &au) else {
        panic!("an avcC from an access unit that carries its sets");
    };
    assert_eq!(config.config.sps.len(), 1);
    assert_eq!(config.config.sps[0].get(), sets.sps()[0]);
    assert_eq!(config.config.pps[0].get(), sets.pps()[0]);
}

#[test]
fn the_hevc_idr_access_unit_yields_its_parameter_sets_and_an_hvcc() {
    let au = first_idr_access_unit(&test_fixtures::read("ts/hevc/main.ts"), NalCodec::Hevc);
    let sets = parameter_sets(NalCodec::Hevc, &au);
    assert_eq!(sets.vps().len(), 1);
    assert_eq!(sets.sps().len(), 1);
    assert_eq!(sets.pps().len(), 1);

    let Some(AnnexBConfig::Hevc(config)) = config_from_annexb_au(NalCodec::Hevc, &au) else {
        panic!("an hvcC from an access unit that carries its sets");
    };
    assert_eq!(config.config.arrays.len(), 3);
}

#[test]
fn an_access_unit_without_parameter_sets_yields_nothing() {
    let au = [0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00];
    for codec in [NalCodec::Avc, NalCodec::Hevc, NalCodec::Vvc] {
        assert!(parameter_sets(codec, &au).is_empty(), "{codec}");
        assert_eq!(config_from_annexb_au(codec, &au), None, "{codec}");
    }
    assert!(parameter_sets(NalCodec::Avc, &[]).is_empty());
}

#[test]
fn a_damaged_set_is_skipped_and_the_rest_kept() {
    let au = first_idr_access_unit(&test_fixtures::read("ts/h264-aac.ts"), NalCodec::Avc);
    let sets = parameter_sets(NalCodec::Avc, &au);
    let mut damaged = vec![0, 0, 0, 1, 0x67, 0xFF, 0x00];
    damaged.extend_from_slice(&au);
    let after = parameter_sets(NalCodec::Avc, &damaged);
    assert_eq!(after.sps(), sets.sps(), "the garbage SPS adds nothing");
    assert_eq!(after.pps(), sets.pps());
    assert_eq!(after.invalid_count(), 1, "the garbage SPS is counted");
    assert_eq!(sets.invalid_count(), 0);
}

#[test]
fn an_avc_access_unit_with_an_sps_but_no_pps_builds_no_avcc() {
    let au = first_idr_access_unit(&test_fixtures::read("ts/h264-aac.ts"), NalCodec::Avc);
    let sets = parameter_sets(NalCodec::Avc, &au);
    let only_sps = broadcast_bitstream::annexb::annexb_from_nals([sets.sps()[0]]);
    assert_eq!(config_from_annexb_au(NalCodec::Avc, &only_sps), None);
}
