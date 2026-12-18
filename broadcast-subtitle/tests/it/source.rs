//! Source selection from the PMT descriptors: ETSI EN 300 468 §6.2.41
//! (`subtitling_descriptor`, tag 0x59) and §6.2.43 (`teletext_descriptor`, tag
//! 0x56, Table 102 teletext_type).

use broadcast_core::Parse;
use broadcast_subtitle::{Error, SubtitleSource};
use dvb_si::descriptors::subtitling::{SubtitlingDescriptor, SubtitlingEntry, SubtitlingType};
use dvb_si::descriptors::teletext::{TeletextDescriptor, TeletextEntry, TeletextType};
use dvb_si::text::LangCode;

fn lang() -> LangCode {
    LangCode::new(*b"fre")
}

/// A subtitling descriptor entry (Table 26) as one would arrive from a PMT's
/// ES_info loop: built by serialising and parsing a `subtitling_descriptor`.
fn subtitling_entry(subtitling_type: u8, composition: u16, ancillary: u16) -> SubtitlingEntry {
    let descriptor = SubtitlingDescriptor {
        entries: vec![SubtitlingEntry {
            language_code: lang(),
            subtitling_type: SubtitlingType::from_u8(subtitling_type),
            composition_page_id: composition,
            ancillary_page_id: ancillary,
        }],
    };
    let bytes =
        broadcast_core::Serialize::try_to_bytes(&descriptor).expect("descriptor serializes");
    let parsed = SubtitlingDescriptor::parse(&bytes).expect("subtitling_descriptor parses");
    parsed.entries[0].clone()
}

/// A teletext descriptor entry (Table 102) built through its wire bytes.
fn teletext_entry(teletext_type: u8, magazine_number: u8, page_number: u8) -> TeletextEntry {
    let descriptor = TeletextDescriptor {
        entries: vec![TeletextEntry {
            language_code: lang(),
            teletext_type: TeletextType::from_u8(teletext_type),
            magazine_number,
            page_number,
        }],
    };
    let bytes =
        broadcast_core::Serialize::try_to_bytes(&descriptor).expect("descriptor serializes");
    let parsed = TeletextDescriptor::parse(&bytes).expect("teletext_descriptor parses");
    parsed.entries[0]
}

#[test]
fn subtitling_descriptor_entry_selects_the_dvb_source() {
    let entry = subtitling_entry(0x24, 0x0001, 0x0002);
    assert_eq!(
        SubtitleSource::from_subtitling_descriptor_entry(&entry),
        Ok(SubtitleSource::Dvb {
            composition_page_id: 0x0001,
            ancillary_page_id: 0x0002,
        })
    );
    // Every DVB subtitle type (Table 26, 0x10-0x16 and 0x20-0x26) is accepted.
    for kind in [
        0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26,
    ] {
        let entry = subtitling_entry(kind, 0x1234, 0x5678);
        assert_eq!(
            SubtitleSource::from_subtitling_descriptor_entry(&entry),
            Ok(SubtitleSource::Dvb {
                composition_page_id: 0x1234,
                ancillary_page_id: 0x5678,
            }),
            "subtitling_type {kind:#04x}"
        );
    }
    // Non-DVB-subtitle subtitling types are refused.
    for kind in [0x01, 0x02, 0x03, 0x30, 0x31, 0x40] {
        let entry = subtitling_entry(kind, 1, 1);
        assert_eq!(
            SubtitleSource::from_subtitling_descriptor_entry(&entry),
            Err(Error::NotSubtitles),
            "subtitling_type {kind:#04x}"
        );
    }
}

#[test]
fn teletext_descriptor_entry_selects_the_teletext_source() {
    let entry = teletext_entry(0x02, 7, 0x70);
    assert_eq!(
        SubtitleSource::from_teletext_descriptor_entry(&entry),
        Ok(SubtitleSource::Teletext {
            magazine: 7,
            page: 0x70,
        })
    );
    // Type 0x05 (for the hard of hearing) is also a subtitle page.
    let entry = teletext_entry(0x05, 1, 0x88);
    assert_eq!(
        SubtitleSource::from_teletext_descriptor_entry(&entry),
        Ok(SubtitleSource::Teletext {
            magazine: 1,
            page: 0x88,
        })
    );
    // Any other teletext_type is not subtitles.
    for kind in [0x00, 0x01, 0x03, 0x04, 0x06] {
        let entry = teletext_entry(kind, 7, 0x70);
        assert_eq!(
            SubtitleSource::from_teletext_descriptor_entry(&entry),
            Err(Error::NotSubtitles),
            "teletext_type {kind:#04x}"
        );
    }
}

#[test]
fn magazine_zero_means_magazine_eight() {
    // EN 300 468 §6.2.43: "magazine_number = 0 means magazine 8".
    let entry = teletext_entry(0x02, 0, 0x88);
    assert_eq!(
        SubtitleSource::from_teletext_descriptor_entry(&entry),
        Ok(SubtitleSource::Teletext {
            magazine: 8,
            page: 0x88,
        })
    );
}
