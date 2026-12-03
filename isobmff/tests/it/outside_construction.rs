//! Every writable type can be built by a crate outside `isobmff`, serialised and read back
//! equal: a writer can emit a fresh `chpl`, `keys` table, `dca3`, temporal-layer entry,
//! `loci` box or user-data text atom, not only re-emit what it parsed.

use broadcast_core::{Parse, Serialize};
use isobmff::avs3_audio::{Avs3AudioGaConfig, Avs3AudioGhConfig, Avs3AudioLlConfig};
use isobmff::metadata::{Chapter, Chpl, KeyEntry, Keys, Loci, UdtaText, UdtaTextTranslation};
use isobmff::{Avs3AudioContent, Ca3Config, Ca3SpecificBox, TemporalLayerEntry};

fn bytes_of(value: &impl Serialize<Error = isobmff::Error>) -> Vec<u8> {
    let mut buf = vec![0u8; value.serialized_len()];
    let written = value.serialize_into(&mut buf).expect("serialize");
    assert_eq!(written, buf.len());
    buf
}

#[test]
fn a_chapter_list_is_built_written_and_read_back() {
    let chapters = vec![
        Chapter::new(0, "Intro").expect("short title"),
        Chapter::new(90_000_000, "Second").expect("short title"),
    ];
    let chpl = Chpl::new(chapters);
    let back = Chpl::parse(&bytes_of(&chpl)).expect("parse");
    assert_eq!(back, chpl);
    assert!(
        Chapter::new(0, "x".repeat(256)).is_err(),
        "title longer than its length byte"
    );
}

#[test]
fn a_keys_table_is_built_written_and_read_back() {
    let mut keys = Keys::new();
    keys.entries
        .push(KeyEntry::new(*b"mdta", "com.apple.quicktime.title"));
    keys.entries.push(KeyEntry::new(*b"udta", "name"));
    assert_eq!(Keys::parse(&bytes_of(&keys)).expect("parse"), keys);
}

#[test]
fn every_dca3_configuration_is_built_written_and_read_back() {
    let ga = Avs3AudioGaConfig::new(
        3,
        1,
        Avs3AudioContent::Channel {
            channel_number_index: 5,
            reserved: 0,
        },
        256,
        1,
    )
    .expect("ga");
    let gh = Avs3AudioGhConfig::new(3, 2, 7, 4, 1024, 1, vec![1, 2, 3]).expect("gh");
    let ll = Avs3AudioLlConfig::new(0xF, Some(44_100), false, 1, 2, 1, Vec::new()).expect("ll");
    for config in [
        Ca3Config::GeneralBitrate(ga),
        Ca3Config::GeneralHigh(gh),
        Ca3Config::Lossless(ll),
    ] {
        let dca3 = Ca3SpecificBox::new(config);
        assert_eq!(
            Ca3SpecificBox::parse(&bytes_of(&dca3)).expect("parse"),
            dca3
        );
    }
}

#[test]
fn a_dca3_field_wider_than_its_bits_is_refused_at_construction() {
    let channel = Avs3AudioContent::Channel {
        channel_number_index: 1,
        reserved: 0,
    };
    assert!(Avs3AudioGaConfig::new(16, 0, channel.clone(), 0, 0).is_err());
    assert!(Avs3AudioGaConfig::new(0, 8, channel.clone(), 0, 0).is_err());
    assert!(Avs3AudioGaConfig::new(0, 0, channel, 0, 4).is_err());
    assert!(Avs3AudioLlConfig::new(0xF, None, false, 0, 0, 0, Vec::new()).is_err());
    assert!(Avs3AudioLlConfig::new(1, Some(48_000), false, 0, 0, 0, Vec::new()).is_err());
    assert!(Avs3AudioGhConfig::new(0, 0, 128, 0, 0, 0, Vec::new()).is_err());
}

#[test]
fn a_temporal_layer_entry_and_a_loci_box_round_trip() {
    let entry = TemporalLayerEntry::new(3);
    assert_eq!(
        TemporalLayerEntry::parse(&bytes_of(&entry)).expect("parse"),
        entry
    );
    let loci = Loci::new(
        0x15C7,
        b"Lighthouse".to_vec(),
        0,
        (0x000A_0000, 0x0032_0000, 0),
        b"Earth".to_vec(),
        b"calm".to_vec(),
    );
    assert_eq!(Loci::parse(&bytes_of(&loci)).expect("parse"), loci);
}

#[test]
fn a_user_data_text_atom_is_built_and_written_in_both_forms() {
    let international = UdtaText::new(
        [0xA9, b'n', b'a', b'm'],
        vec![UdtaTextTranslation::new(0x15C7, b"Title".to_vec())],
        Vec::new(),
    );
    let bytes = bytes_of(&international);
    assert_eq!(&bytes[4..8], &[0xA9, b'n', b'a', b'm']);
    assert_eq!(&bytes[8..10], &5u16.to_be_bytes());
    assert_eq!(&bytes[10..12], &0x15C7u16.to_be_bytes());
    assert_eq!(&bytes[12..], b"Title");
    assert_eq!(international.text(), Some("Title"));
    let plain = UdtaText::new(
        *b"titl",
        vec![UdtaTextTranslation::new(0, b"Plain".to_vec())],
        vec![0],
    );
    assert_eq!(&bytes_of(&plain)[8..], b"Plain\0");
}

#[test]
fn the_remaining_writable_types_are_constructible_outside_the_crate() {
    use isobmff::alac::AlacWave;
    use isobmff::gpmf::{GpmfStructure, GpmfStructureField, GpmfType};
    use isobmff::jp2::{Jp2Box, Jp2File, SignatureBox};
    use isobmff::metadata::{CoverArt, FreeformValue};
    use isobmff::quicktime::timecode::Timecode;

    let file = Jp2File::new(vec![Jp2Box::Signature(SignatureBox::new())]);
    assert_eq!(Jp2File::parse(&bytes_of(&file)).expect("parse"), file);

    let value = FreeformValue::new(1, 0, b"x".to_vec());
    assert_eq!(value.text(), Some("x"));
    assert_eq!(CoverArt::new(14, b"png").data_type, 14);

    let structure = GpmfStructure::new(vec![GpmfStructureField::new(GpmfType::Float, 3)]);
    assert_eq!(structure.fields[0].count, 3);

    assert_eq!(Timecode::new(1, 2, 3, 4, false, true).frames, 4);
    let wave = AlacWave::new(Vec::new());
    assert!(wave.children().is_empty());
}
