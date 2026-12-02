//! Short Event Descriptor — ETSI EN 300 468 §6.2.37 (tag 0x4D).
//!
//! Carried inside EIT. Gives the event's title and brief description in a
//! single language.

use super::descriptor_body;
use crate::descriptors::lang_text::LANG_LEN;
use crate::error::{Error, Result};
use crate::text::{DvbText, LangCode};
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for short_event_descriptor.
pub const TAG: u8 = 0x4D;
const HEADER_LEN: usize = 2;
/// Smallest body: language code plus the two 1-byte length prefixes.
const MIN_BODY_LEN: usize = LANG_LEN + 2;
/// Offset of `event_name_length` in the body.
const NAME_LENGTH_OFFSET: usize = LANG_LEN;
/// Offset of `event_name_char`s in the body.
const NAME_START: usize = NAME_LENGTH_OFFSET + 1;

/// Short Event Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct ShortEventDescriptor<'a> {
    /// ISO 639-2 language code of the event name / text.
    pub language_code: LangCode,
    /// DVB Annex-A encoded event name.
    pub event_name: DvbText<'a>,
    /// DVB Annex-A encoded brief description.
    pub text: DvbText<'a>,
    /// Bytes after `text` inside the declared descriptor length. EN 300 468
    /// Table 87 defines none (a non-conformant sender appended them); parse is
    /// tolerant and keeps them here so the descriptor re-serializes
    /// byte-identically. Empty for a conformant descriptor.
    pub trailing: Vec<u8>,
}

impl<'a> Parse<'a> for ShortEventDescriptor<'a> {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "ShortEventDescriptor",
            "unexpected tag for short_event_descriptor",
        )?;
        if body.len() < MIN_BODY_LEN {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "short_event_descriptor body shorter than minimum 5 bytes",
            });
        }
        let language_code = LangCode::new(body[..LANG_LEN].try_into().unwrap_or_default());
        let name_len = body[NAME_LENGTH_OFFSET] as usize;
        let name_start = NAME_START;
        let name_end = name_start + name_len;
        if name_end + 1 > body.len() {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "event_name_length runs past descriptor end",
            });
        }
        let event_name = DvbText::new(&body[name_start..name_end]);
        let text_len = body[name_end] as usize;
        let text_start = name_end + 1;
        let text_end = text_start + text_len;
        if text_end > body.len() {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "text_length runs past descriptor end",
            });
        }
        let text = DvbText::new(&body[text_start..text_end]);
        Ok(Self {
            language_code,
            event_name,
            text,
            trailing: body[text_end..].to_vec(),
        })
    }
}

impl Serialize for ShortEventDescriptor<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN
            + LANG_LEN
            + 1
            + self.event_name.len()
            + 1
            + self.text.len()
            + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ShortEventDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, len - HEADER_LEN)?;
        buf[HEADER_LEN..HEADER_LEN + LANG_LEN].copy_from_slice(&self.language_code.get());
        buf[HEADER_LEN + NAME_LENGTH_OFFSET] =
            broadcast_core::len::fit_u8(self.event_name.len(), "event_name_length")?;
        let n_start = HEADER_LEN + NAME_START;
        let n_end = n_start + self.event_name.len();
        buf[n_start..n_end].copy_from_slice(self.event_name.raw());
        buf[n_end] = broadcast_core::len::fit_u8(self.text.len(), "text_length")?;
        let t_start = n_end + 1;
        buf[t_start..t_start + self.text.len()].copy_from_slice(self.text.raw());
        let tr_start = t_start + self.text.len();
        buf[tr_start..tr_start + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(len)
    }
}
impl<'a> crate::traits::DescriptorDef<'a> for ShortEventDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "SHORT_EVENT";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_extracts_all_fields() {
        let bytes = [
            TAG, 0x0C, b'e', b'n', b'g', 4, b'N', b'e', b'w', b's', 3, b'L', b'i', b'v',
        ];
        let d = ShortEventDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.language_code, LangCode::new(*b"eng"));
        assert_eq!(d.event_name.raw(), b"News");
        assert_eq!(d.text.raw(), b"Liv");
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = ShortEventDescriptor::parse(&[0x4E, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x4E, .. }));
    }

    #[test]
    fn parse_rejects_short_buffer() {
        let err = ShortEventDescriptor::parse(&[TAG]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn parse_rejects_body_too_short_for_minimum() {
        // Body of length 3 has language code but no event_name length field.
        let err = ShortEventDescriptor::parse(&[TAG, 3, b'e', b'n', b'g']).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { .. }));
    }

    #[test]
    fn parse_rejects_name_length_overrun() {
        // body length 5 = lang(3) + name_len(1) + 1 byte of name/text.
        // Set name_len = 100 — bigger than the remaining body.
        let bytes = [TAG, 5, b'e', b'n', b'g', 100, 0];
        let err = ShortEventDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { .. }));
    }

    #[test]
    fn empty_event_name_and_text_valid() {
        let bytes = [TAG, 5, b'e', b'n', b'g', 0, 0];
        let d = ShortEventDescriptor::parse(&bytes).unwrap();
        assert!(d.event_name.raw().is_empty());
        assert!(d.text.raw().is_empty());
    }

    #[test]
    fn serialize_round_trip() {
        let d = ShortEventDescriptor {
            language_code: LangCode::new(*b"fra"),
            event_name: DvbText::new(b"Journal"),
            text: DvbText::new(b"20h"),
            trailing: Vec::new(),
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = ShortEventDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }

    #[test]
    fn descriptor_length_matches_payload() {
        let d = ShortEventDescriptor {
            language_code: LangCode::new(*b"eng"),
            event_name: DvbText::new(b"ABC"),
            text: DvbText::new(b"DE"),
            trailing: Vec::new(),
        };
        // 3 lang + 1 name_len + 3 name + 1 text_len + 2 text = 10
        assert_eq!(d.serialized_len() - 2, 10);
    }
}
