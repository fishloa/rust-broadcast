//! ISO 639 Language Descriptor — MPEG-2 ISO/IEC 13818-1 (H.222.0 08/2023) §2.6.18 (tag 0x0A).

use super::descriptor_body;
use crate::error::{Error, Result};
use crate::text::{LANG_CODE_LEN, LangCode};
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for iso_639_language_descriptor.
pub const TAG: u8 = 0x0A;
const HEADER_LEN: usize = 2;
const ENTRY_LEN: usize = 4;
broadcast_core::spec_enum! {
    /// Audio type — ISO/IEC 13818-1 §2.6.18 Table 2-63.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum AudioType: u8, name(self) {
        0x00 => Undefined "undefined",
        0x01 => CleanEffects "clean effects",
        0x02 => HearingImpaired "hearing impaired",
        0x03 => VisualImpairedCommentary "visual impaired commentary",
        0x04..=0x7F => UserPrivate "user private",
        0x80 => Primary "primary",
        0x81 => Native "native",
        0x82 => Emergency "emergency",
        0x83 => PrimaryCommentary "primary commentary",
        0x84 => AlternateCommentary "alternate commentary",
        _ => Reserved,
    }
}

/// One (language code, audio type) pair.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct LanguageEntry {
    /// Three-character ISO 639-2 language code (e.g. `LangCode::new(*b"eng")`).
    pub language_code: LangCode,
    /// Audio type (ETSI EN 300 468 §6.2.22).
    pub audio_type: AudioType,
}

/// ISO 639 Language Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Iso639LanguageDescriptor {
    /// One or more language entries.
    pub entries: Vec<LanguageEntry>,
}

impl<'a> Parse<'a> for Iso639LanguageDescriptor {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "Iso639LanguageDescriptor",
            "unexpected tag for iso_639_language_descriptor",
        )?;
        if body.len() % ENTRY_LEN != 0 {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "iso_639_language_descriptor length not a multiple of 4",
            });
        }
        let mut entries = Vec::with_capacity(body.len() / ENTRY_LEN);
        for chunk in body.chunks_exact(ENTRY_LEN) {
            let mut language_bytes = [0u8; LANG_CODE_LEN];
            language_bytes.copy_from_slice(&chunk[..LANG_CODE_LEN]);
            entries.push(LanguageEntry {
                language_code: LangCode::new(language_bytes),
                audio_type: AudioType::from_u8(chunk[LANG_CODE_LEN]),
            });
        }
        Ok(Self { entries })
    }
}

impl Serialize for Iso639LanguageDescriptor {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + self.entries.len() * ENTRY_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "Iso639LanguageDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, self.entries.len() * ENTRY_LEN)?;
        let mut pos = HEADER_LEN;
        for e in &self.entries {
            buf[pos..pos + LANG_CODE_LEN].copy_from_slice(&e.language_code.get());
            buf[pos + LANG_CODE_LEN] = e.audio_type.to_u8();
            pos += ENTRY_LEN;
        }
        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for Iso639LanguageDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "ISO_639_LANGUAGE";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_single_language_entry() {
        let bytes = [TAG, 4, b'e', b'n', b'g', 0x00];
        let d = Iso639LanguageDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.entries.len(), 1);
        assert_eq!(d.entries[0].language_code, LangCode::new(*b"eng"));
        assert_eq!(d.entries[0].audio_type, AudioType::Undefined);
    }

    #[test]
    fn parse_multiple_entries() {
        let bytes = [TAG, 8, b'e', b'n', b'g', 1, b'f', b'r', b'a', 2];
        let d = Iso639LanguageDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.entries.len(), 2);
        assert_eq!(d.entries[1].language_code, LangCode::new(*b"fra"));
        assert_eq!(d.entries[1].audio_type, AudioType::HearingImpaired);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = Iso639LanguageDescriptor::parse(&[0x0B, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x0B, .. }));
    }

    #[test]
    fn parse_rejects_short_header() {
        let err = Iso639LanguageDescriptor::parse(&[TAG]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn parse_rejects_length_not_multiple_of_4() {
        let bytes = [TAG, 5, b'e', b'n', b'g', 0, 0];
        let err = Iso639LanguageDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { .. }));
    }

    #[test]
    fn serialize_round_trip() {
        let d = Iso639LanguageDescriptor {
            entries: vec![
                LanguageEntry {
                    language_code: LangCode::new(*b"eng"),
                    audio_type: AudioType::Undefined,
                },
                LanguageEntry {
                    language_code: LangCode::new(*b"fra"),
                    audio_type: AudioType::CleanEffects,
                },
            ],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = Iso639LanguageDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }

    #[test]
    fn descriptor_length_matches_payload() {
        let d = Iso639LanguageDescriptor {
            entries: vec![LanguageEntry {
                language_code: LangCode::new(*b"eng"),
                audio_type: AudioType::Undefined,
            }],
        };
        assert_eq!(d.serialized_len() - 2, 4);
    }

    #[test]
    fn audio_type_full_range_round_trip() {
        for b in 0..=0xFF_u8 {
            let at = AudioType::from_u8(b);
            assert_eq!(at.to_u8(), b, "round-trip failed for byte 0x{b:02X}");
        }
    }

    #[test]
    fn audio_type_name_for_known() {
        assert_eq!(AudioType::Undefined.name(), "undefined");
        assert_eq!(AudioType::CleanEffects.name(), "clean effects");
        assert_eq!(AudioType::HearingImpaired.name(), "hearing impaired");
        assert_eq!(
            AudioType::VisualImpairedCommentary.name(),
            "visual impaired commentary"
        );
        assert_eq!(AudioType::Reserved(0x55).name(), "reserved");
    }

    #[test]
    fn audio_type_round_trip_known_values() {
        for b in [0x00u8, 0x03, 0x40, 0x80, 0x84, 0x85, 0xFF] {
            assert_eq!(
                AudioType::from_u8(b).to_u8(),
                b,
                "round-trip failed for byte 0x{b:02X}"
            );
        }
    }

    #[test]
    fn audio_type_primary_name() {
        assert_eq!(AudioType::from_u8(0x80).name(), "primary");
    }
}
