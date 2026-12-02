//! Component Descriptor — ETSI EN 300 468 §6.2.8 (tag 0x50).
//!
//! Describes one elementary component (audio/video/data/teletext/subtitle)
//! with a language code and free-text label. Carried inside EIT event
//! descriptor loops.

use super::descriptor_body;
use crate::error::{Error, Result};
use crate::text::{DvbText, LANG_CODE_LEN, LangCode};
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for component_descriptor.
pub const TAG: u8 = 0x50;
const HEADER_LEN: usize = 2;
/// stream_content(1) + component_type(1) + component_tag(1) + language_code(3) = 6
const PRE_TEXT_LEN: usize = 6;
const STREAM_CONTENT_MASK: u8 = 0x0F;
/// Shift of `stream_content_ext` in the first body byte.
const STREAM_CONTENT_EXT_SHIFT: u8 = 4;
/// `ISO_639_language_code` width.
/// Offset of `component_tag` in the descriptor body.
const COMPONENT_TAG_OFFSET: usize = 2;
/// Offset of `ISO_639_language_code` in the descriptor body.
const LANGUAGE_CODE_OFFSET: usize = PRE_TEXT_LEN - LANG_CODE_LEN;

/// Component Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct ComponentDescriptor<'a> {
    /// 4-bit stream_content_ext (high nibble) — combines with `stream_content`
    /// to identify the component (EN 300 468 §6.2.8 Table 25).
    pub stream_content_ext: u8,
    /// 4-bit stream_content (0x01 video, 0x02 audio, 0x03 teletext, …).
    pub stream_content: u8,
    /// component_type byte (sub-classification inside the stream_content).
    pub component_type: u8,
    /// component_tag for cross-reference with stream_identifier_descriptor.
    pub component_tag: u8,
    /// ISO 639-2 language code.
    pub language_code: LangCode,
    /// DVB Annex-A encoded text label for this component.
    pub text: DvbText<'a>,
}

impl<'a> Parse<'a> for ComponentDescriptor<'a> {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "ComponentDescriptor",
            "unexpected tag for component_descriptor",
        )?;
        if body.len() < PRE_TEXT_LEN {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "component_descriptor body shorter than minimum 6 bytes",
            });
        }
        let stream_content_ext = body[0] >> STREAM_CONTENT_EXT_SHIFT;
        let stream_content = body[0] & STREAM_CONTENT_MASK;
        let component_type = body[1];
        let component_tag = body[COMPONENT_TAG_OFFSET];
        let mut language_bytes = [0u8; LANG_CODE_LEN];
        language_bytes
            .copy_from_slice(&body[LANGUAGE_CODE_OFFSET..LANGUAGE_CODE_OFFSET + LANG_CODE_LEN]);
        let language_code = LangCode::new(language_bytes);
        let text = DvbText::new(&body[PRE_TEXT_LEN..]);
        Ok(Self {
            stream_content_ext,
            stream_content,
            component_type,
            component_tag,
            language_code,
            text,
        })
    }
}

impl Serialize for ComponentDescriptor<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + PRE_TEXT_LEN + self.text.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ComponentDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, len - HEADER_LEN)?;
        // High nibble = stream_content_ext, low nibble = stream_content (§6.2.8).
        // Both are public u8 fields; mask at the shift so a caller-constructed
        // value wider than its nibble cannot bleed into the neighbour (r03-W2).
        buf[HEADER_LEN] = (broadcast_core::len::fit_mask(
            self.stream_content_ext,
            STREAM_CONTENT_MASK,
            "stream_content_ext",
        )? << STREAM_CONTENT_EXT_SHIFT)
            | broadcast_core::len::fit_mask(
                self.stream_content,
                STREAM_CONTENT_MASK,
                "stream_content",
            )?;
        buf[HEADER_LEN + 1] = self.component_type;
        buf[HEADER_LEN + COMPONENT_TAG_OFFSET] = self.component_tag;
        buf[HEADER_LEN + LANGUAGE_CODE_OFFSET..HEADER_LEN + PRE_TEXT_LEN]
            .copy_from_slice(&self.language_code.get());
        buf[HEADER_LEN + PRE_TEXT_LEN..len].copy_from_slice(self.text.raw());
        Ok(len)
    }
}
impl<'a> crate::traits::DescriptorDef<'a> for ComponentDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "COMPONENT";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_extracts_all_fields() {
        let bytes = [
            TAG, 12, 0x02, 0x01, 0x42, b'e', b'n', b'g', b'S', b'T', b'E', b'R', b'E', b'O',
        ];
        let d = ComponentDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.stream_content, 2);
        assert_eq!(d.component_type, 0x01);
        assert_eq!(d.component_tag, 0x42);
        assert_eq!(d.language_code, LangCode::new(*b"eng"));
        assert_eq!(d.text.raw(), b"STEREO");
    }

    /// EN 300 468 v1.20.1 Table 26 / Annex O Table O.1 (informative): AVS3-P3
    /// audio component_types are stream_content 0x9 / stream_content_ext 0x1 /
    /// component_type 0x20 (NGA), 0x21 (broadcast-mix accessibility) and 0x22
    /// (receiver-mix accessibility); T/UWA 005 DMI is 0xB / 0xF / 0x0A.
    /// The descriptor must carry each verbatim and round-trip byte-exact.
    #[test]
    fn v1_20_1_new_component_types_round_trip() {
        for (ext, sc, ct) in [
            (0x1u8, 0x9u8, 0x20u8),
            (0x1, 0x9, 0x21),
            (0x1, 0x9, 0x22),
            (0xF, 0xB, 0x0A),
        ] {
            let bytes = [
                TAG,
                9,
                (ext << 4) | sc,
                ct,
                0x01,
                b'e',
                b'n',
                b'g',
                b'A',
                b'V',
                b'S',
            ];
            let d = ComponentDescriptor::parse(&bytes).unwrap();
            assert_eq!(
                (d.stream_content_ext, d.stream_content, d.component_type),
                (ext, sc, ct)
            );
            let mut out = vec![0u8; d.serialized_len()];
            d.serialize_into(&mut out).unwrap();
            assert_eq!(out, bytes);
        }
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        assert!(matches!(
            ComponentDescriptor::parse(&[0x51, 6, 0, 0, 0, b'e', b'n', b'g']).unwrap_err(),
            Error::InvalidDescriptor { tag: 0x51, .. }
        ));
    }

    #[test]
    fn parse_rejects_short_body() {
        let bytes = [TAG, 5, 0x01, 0x00, 0x00, b'e', b'n'];
        assert!(matches!(
            ComponentDescriptor::parse(&bytes).unwrap_err(),
            Error::InvalidDescriptor { .. }
        ));
    }

    #[test]
    fn parse_rejects_truncated_buffer() {
        let bytes = [TAG, 6, 0x01];
        assert!(matches!(
            ComponentDescriptor::parse(&bytes).unwrap_err(),
            Error::BufferTooShort(..)
        ));
    }

    #[test]
    fn parse_with_empty_text_valid() {
        let bytes = [TAG, 6, 0x01, 0x01, 0x01, b'e', b'n', b'g'];
        let d = ComponentDescriptor::parse(&bytes).unwrap();
        assert!(d.text.raw().is_empty());
    }

    #[test]
    fn serialize_round_trip() {
        let d = ComponentDescriptor {
            stream_content_ext: 0x0F,
            stream_content: 0x03,
            component_type: 0x10,
            component_tag: 0x05,
            language_code: LangCode::new(*b"fra"),
            text: DvbText::new(b"Sous-titres"),
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(ComponentDescriptor::parse(&buf).unwrap(), d);
    }

    #[test]
    fn stream_content_masked_to_low_nibble() {
        // Byte = 0xF2 → high nibble is stream_content_ext (0xF), low nibble is stream_content=2.
        let bytes = [TAG, 6, 0xF2, 0x00, 0x00, b'e', b'n', b'g'];
        let d = ComponentDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.stream_content, 2);
    }
}
