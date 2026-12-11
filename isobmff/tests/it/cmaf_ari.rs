//! CMAF Addressable Resource Index (ISO/IEC 23009-1:2026 Annex M.2): the
//! `cari` sample entry, its `carc` configuration box and the
//! `CmafAriFormatStruct` sample. Hand-built from the M.2.2 syntax: no public
//! ARI track, encoder or player exists (`private/fixtures/dash/alt-mpd/PROVENANCE.md`).

use broadcast_core::{Parse, ParseWith, Serialize};
use isobmff::cmaf_ari::{
    AriPredictionPair, AriTrackChunk, CmafAriConfigurationBox, CmafAriMetaDataSampleEntry,
    CmafAriSample,
};

/// `carc`: switching_set_identifier 7, two tracks (ids 1 and 2), one quality
/// identifier `qlin`, edrap_allowed_flag 1.
const CARC: &[u8] = &[
    0x00, 0x00, 0x00, 0x21, b'c', b'a', b'r', b'c', 0, 0, 0, 0, // FullBox v0
    0x00, 0x00, 0x00, 0x07, // switching_set_identifier
    0x00, 0x80, 0x18, 0x00, // num_tracks=2 | num_quality_indicators=1 | edrap=1 | reserved
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02, // track_id x2
    b'q', b'l', b'i', b'n', 0x00, // quality_identifier
];

fn cari() -> Vec<u8> {
    let mut v = vec![
        0x00, 0x00, 0x00, 0x31, b'c', b'a', b'r', b'i', 0, 0, 0, 0, 0, 0, 0, 1,
    ];
    v.extend_from_slice(CARC);
    v
}

/// Two per-track records: track 1 starts a segment with SAP type 1 and an
/// `emsg`, one prediction pair; track 2 carries a `prft` and is lost.
const SAMPLE: &[u8] = &[
    0x8C, 0x00, 0x00, 0x00, // 1 0 001 1 0 0 + reserved(24)
    0x00, 0x00, 0x00, 0x00, // offset 0
    0x00, 0x00, 0x10, 0x00, // size 4096
    0x00, 0x00, 0x00, 0x2A, // quality 42
    0x00, 0x00, // loss 0 + reserved(15)
    0x01, // num_prediction_pairs
    0x00, 0x00, 0x07, 0xD0, 0x00, 0x2D, 0xC6, 0xC0, // 2000, 3000000
    0x02, 0x00, 0x00, 0x00, // 0 0 000 0 1 0 + reserved(24)
    0x00, 0x00, 0x02, 0x00, // offset 512
    0x00, 0x00, 0x08, 0x00, // size 2048
    0x00, 0x00, 0x00, 0x15, // quality 21
    0x80, 0x00, // loss 1
    0x00, // num_prediction_pairs
];

#[test]
fn the_configuration_box_reads_every_field_and_round_trips() {
    let carc = CmafAriConfigurationBox::parse(CARC).unwrap();
    assert_eq!(carc.switching_set_identifier(), 7);
    assert_eq!(carc.track_ids(), [1, 2]);
    assert_eq!(carc.quality_identifiers(), ["qlin"]);
    assert!(carc.edrap_allowed());
    let mut out = vec![0; carc.serialized_len()];
    carc.serialize_into(&mut out).unwrap();
    assert_eq!(out, CARC);
}

#[test]
fn a_built_configuration_box_equals_the_hand_written_bytes() {
    let built = CmafAriConfigurationBox::new(7, vec![1, 2])
        .with_quality_identifiers(vec!["qlin".to_owned()])
        .with_edrap_allowed(true);
    assert_eq!(built, CmafAriConfigurationBox::parse(CARC).unwrap());
}

#[test]
fn the_cari_sample_entry_carries_its_carc_and_round_trips() {
    let bytes = cari();
    let entry = CmafAriMetaDataSampleEntry::parse(&bytes).unwrap();
    assert_eq!(entry.data_reference_index(), 1);
    assert_eq!(entry.configuration().switching_set_identifier(), 7);
    let mut out = vec![0; entry.serialized_len()];
    entry.serialize_into(&mut out).unwrap();
    assert_eq!(out, bytes);
}

#[test]
fn a_cari_without_its_carc_is_refused() {
    let entry = [
        0x00, 0x00, 0x00, 0x10, b'c', b'a', b'r', b'i', 0, 0, 0, 0, 0, 0, 0, 1,
    ];
    assert!(CmafAriMetaDataSampleEntry::parse(&entry).is_err());
}

#[test]
fn the_sample_entry_type_is_cari_not_carc() {
    let mut bytes = cari();
    bytes[4..8].copy_from_slice(b"carc");
    assert!(CmafAriMetaDataSampleEntry::parse(&bytes).is_err());
}

#[test]
fn a_sample_reads_every_per_track_field_in_track_order() {
    let carc = CmafAriConfigurationBox::parse(CARC).unwrap();
    let sample = CmafAriSample::parse_with(SAMPLE, &carc).unwrap();
    let [a, b] = sample.chunks() else {
        panic!("{sample:?}")
    };
    assert!(a.segment_start() && !a.marker() && a.emsg() && !a.prft() && !a.sap_is_edrap());
    assert_eq!(a.sap_type(), 1);
    assert_eq!((a.offset(), a.size()), (0, 4096));
    assert_eq!(a.qualities(), [42]);
    assert!(!a.loss());
    assert_eq!(
        a.prediction_pairs(),
        [AriPredictionPair::new(2000, 3_000_000)]
    );
    assert!(!b.segment_start() && b.prft() && b.loss());
    assert_eq!(b.sap_type(), 0);
    assert_eq!((b.offset(), b.size()), (512, 2048));
    assert_eq!(b.qualities(), [21]);
    assert!(b.prediction_pairs().is_empty());
}

#[test]
fn a_sample_round_trips_byte_for_byte_and_rebuilds_from_parts() {
    let carc = CmafAriConfigurationBox::parse(CARC).unwrap();
    let sample = CmafAriSample::parse_with(SAMPLE, &carc).unwrap();
    let mut out = vec![0; sample.serialized_len()];
    sample.serialize_into(&mut out).unwrap();
    assert_eq!(out, SAMPLE);
    let built = CmafAriSample::new(vec![
        AriTrackChunk::new(0, 4096)
            .with_segment_start(true)
            .with_sap_type(1)
            .with_emsg(true)
            .with_qualities(vec![42])
            .with_prediction_pairs(vec![AriPredictionPair::new(2000, 3_000_000)]),
        AriTrackChunk::new(512, 2048)
            .with_prft(true)
            .with_qualities(vec![21])
            .with_loss(true),
    ]);
    assert_eq!(built, sample);
}

#[test]
fn a_truncated_or_overlong_sample_is_refused() {
    let carc = CmafAriConfigurationBox::parse(CARC).unwrap();
    assert!(CmafAriSample::parse_with(&SAMPLE[..SAMPLE.len() - 1], &carc).is_err());
    let mut long = SAMPLE.to_vec();
    long.push(0);
    assert!(CmafAriSample::parse_with(&long, &carc).is_err());
}

#[test]
fn a_sample_whose_record_count_or_quality_count_differs_from_the_configuration_is_not_serialized() {
    let carc = CmafAriConfigurationBox::parse(CARC).unwrap();
    let one = CmafAriSample::new(vec![AriTrackChunk::new(0, 1).with_qualities(vec![1])]);
    assert!(one.check_against(&carc).is_err());
    let sample = CmafAriSample::parse_with(SAMPLE, &carc).unwrap();
    assert!(sample.check_against(&carc).is_ok());
}

#[test]
fn a_sap_type_wider_than_three_bits_is_refused_on_write() {
    let sample = CmafAriSample::new(vec![AriTrackChunk::new(0, 1).with_sap_type(8)]);
    let mut out = vec![0; sample.serialized_len()];
    assert!(sample.serialize_into(&mut out).is_err());
}

#[test]
fn a_built_sample_entry_equals_the_hand_written_bytes() {
    let built = CmafAriMetaDataSampleEntry::new(CmafAriConfigurationBox::parse(CARC).unwrap());
    assert_eq!(built, CmafAriMetaDataSampleEntry::parse(&cari()).unwrap());
}

/// Fuzz finding: a quality count read from the packed word with no string
/// bytes behind it parsed as that many empty identifiers, which rewrite as
/// NUL bytes the input never had.
#[test]
fn a_quality_identifier_without_its_nul_is_refused() {
    let bytes = [
        0x00, 0x00, 0x00, 0x15, b'c', b'a', b'r', b'c', 0, 0, 0, 0, 0x85, 0, 0, 0, 0x00, 0x25,
        0x00, 0x00, 0x00,
    ];
    assert!(CmafAriConfigurationBox::parse(&bytes).is_err());
    let mut unterminated = CARC.to_vec();
    unterminated.pop();
    unterminated[3] -= 1;
    assert!(CmafAriConfigurationBox::parse(&unterminated).is_err());
}

/// A `carc` of another version is refused rather than rewritten as version
/// 0 (M.2.2 defines version 0 only).
#[test]
fn a_carc_of_another_version_is_refused() {
    let mut v1 = CARC.to_vec();
    v1[8] = 1;
    assert!(CmafAriConfigurationBox::parse(&v1).is_err());
    let mut flagged = CARC.to_vec();
    flagged[11] = 1;
    assert!(CmafAriConfigurationBox::parse(&flagged).is_err());
}

#[test]
fn a_sample_is_parsed_against_its_configuration() {
    let carc = CmafAriConfigurationBox::parse(CARC).unwrap();
    let sample = CmafAriSample::parse_sample(SAMPLE, &carc).unwrap();
    assert_eq!(sample.chunks().len(), 2);
}
