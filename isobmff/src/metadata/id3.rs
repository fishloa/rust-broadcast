//! ID3v2 metadata in ISOBMFF: 3GPP TS 26.244 V19.1.0 clause 8.3,
//! Table 8.13. Transcription:
//! `private/specs-verified/3gpp/isobmff/mp4ra-boxes-2026-12-08.md`.
//!
//! The `ID32` FullBox lives in a `meta` with an `ID32` handler. Its
//! `Pad` bit is zero, its `Language` is three packed 5-bit ISO-639-2/T
//! characters (each an ASCII lower-case letter minus 0x60), and `ID3v2data`
//! is a complete ID3v2.x tag whose format belongs to ID3, not to ISOBMFF.
//! The payload is therefore carried as the typed [`Id3v2Data`] slice
//! newtype and never interpreted here.
//!
//! Spec-only: implemented from 3GPP TS 26.244 V19.1.0, not yet verified
//! against a real file.

use alloc::vec::Vec;

use broadcast_core::len::{fit_mask, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, parse_box,
    write_full_box_header,
};
use crate::error::{Error, Result};

/// `ID32`, the ID3v2 box (Table 8.13).
pub const ID32: [u8; BOX_TYPE_SIZE] = *b"ID32";

const LANGUAGE_LEN: usize = core::mem::size_of::<u16>();
const LANGUAGE_CHAR_COUNT: usize = 3;
const LANGUAGE_BITS: u64 = 5;
const LANGUAGE_MASK: u16 = 0x1F;
const PAD_MASK: u16 = 0x8000;
const PAD_SHIFT: u32 = 15;
const FIRST_LANGUAGE_SHIFT: u32 = 10;
const SECOND_LANGUAGE_SHIFT: u32 = 5;
const LANGUAGE_LETTER_BASE: u8 = 0x60;

/// An opaque ID3v2 tag payload, borrowed from the file.
///
/// Spec-only: implemented from 3GPP TS 26.244 V19.1.0, not yet verified against a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Id3v2Data<'a> {
    bytes: &'a [u8],
}

impl<'a> Id3v2Data<'a> {
    /// Wrap ID3v2 tag bytes without interpreting them.
    #[must_use]
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    /// The tag bytes as read.
    #[must_use]
    pub const fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }
}

impl<'a> Parse<'a> for Id3v2Data<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Ok(Self::new(bytes))
    }
}

impl Serialize for Id3v2Data<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.bytes.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Id3v2Data")?;
        buf[..need].copy_from_slice(self.bytes);
        Ok(need)
    }
}

/// `ID32`, the ID3v2 box (3GPP TS 26.244 Table 8.13).
///
/// Spec-only: implemented from 3GPP TS 26.244 V19.1.0, not yet verified against a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Id3v2Box<'a> {
    /// FullBox version, zero per the standard.
    pub version: u8,
    /// FullBox flags, zero per the standard.
    pub flags: u32,
    /// The `Pad` bit, carried as read.
    pub pad: u8,
    /// `Language` as three packed 5-bit values.
    pub language: [u8; LANGUAGE_CHAR_COUNT],
    /// A complete ID3 version 2.x.x tag.
    pub data: Id3v2Data<'a>,
}

impl<'a> Id3v2Box<'a> {
    /// The three ISO-639-2/T lower-case letters `Language` encodes.
    #[must_use]
    pub const fn language_code(&self) -> [u8; LANGUAGE_CHAR_COUNT] {
        [
            self.language[0] + LANGUAGE_LETTER_BASE,
            self.language[1] + LANGUAGE_LETTER_BASE,
            self.language[2] + LANGUAGE_LETTER_BASE,
        ]
    }

    /// Parse the body of an `ID32` (the bytes after its box header).
    pub fn parse_body(bytes: &'a [u8]) -> Result<Self> {
        if bytes.len() < FULLBOX_EXTRA_SIZE + LANGUAGE_LEN {
            return Err(Error::InvalidInput("ID32 body too short"));
        }
        let packed = Reader::at(bytes, FULLBOX_EXTRA_SIZE).u16("Pad + Language")?;
        Ok(Self {
            version: bytes[0],
            flags: Reader::at(bytes, 1).u24("flags")?,
            pad: u8::from(packed & PAD_MASK != 0),
            language: [
                ((packed >> FIRST_LANGUAGE_SHIFT) & LANGUAGE_MASK) as u8,
                ((packed >> SECOND_LANGUAGE_SHIFT) & LANGUAGE_MASK) as u8,
                (packed & LANGUAGE_MASK) as u8,
            ],
            data: Id3v2Data::new(&bytes[FULLBOX_EXTRA_SIZE + LANGUAGE_LEN..]),
        })
    }
}

impl<'a> Parse<'a> for Id3v2Box<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != ID32 {
            return Err(Error::UnexpectedBox { expected: "ID32" });
        }
        let parsed = Self::parse_body(item.body)?;
        if parsed.version != 0 || parsed.flags != 0 {
            return Err(Error::InvalidInput("ID32 requires version 0, flags 0"));
        }
        Ok(parsed)
    }
}

impl Serialize for Id3v2Box<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + LANGUAGE_LEN + self.data.serialized_len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Id3v2Box")?;
        let mut cursor = write_full_box_header(buf, &ID32, need, self.version, self.flags, false)?;
        let mut packed = (fit_mask(u64::from(self.pad), 1, "Pad")? as u16) << PAD_SHIFT;
        for (index, value) in self.language.iter().enumerate() {
            let shift = (LANGUAGE_CHAR_COUNT - 1 - index) as u32 * LANGUAGE_BITS as u32;
            packed |=
                (fit_mask(u64::from(*value), LANGUAGE_MASK as u64, "Language")? as u16) << shift;
        }
        buf[cursor..cursor + LANGUAGE_LEN].copy_from_slice(&packed.to_be_bytes());
        cursor += LANGUAGE_LEN;
        cursor += self.data.serialize_into(&mut buf[cursor..])?;
        Ok(cursor)
    }
}

/// An owned ID3v2 tag payload, for containers that own their children.
///
/// Spec-only: implemented from 3GPP TS 26.244 V19.1.0, not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Id3v2DataOwned {
    bytes: Vec<u8>,
}

impl Id3v2DataOwned {
    /// Wrap ID3v2 tag bytes without interpreting them.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// The tag bytes as read.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl Serialize for Id3v2DataOwned {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.bytes.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Id3v2DataOwned")?;
        buf[..need].copy_from_slice(&self.bytes);
        Ok(need)
    }
}

/// An owned `ID32` for a `meta` that owns its child list.
///
/// Spec-only: implemented from 3GPP TS 26.244 V19.1.0, not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OwnedId3v2Box {
    /// FullBox version.
    pub version: u8,
    /// FullBox flags.
    pub flags: u32,
    /// The `Pad` bit.
    pub pad: u8,
    /// `Language` as three packed 5-bit values.
    pub language: [u8; LANGUAGE_CHAR_COUNT],
    /// A complete ID3 version 2.x.x tag.
    pub data: Id3v2DataOwned,
}

impl<'a> From<Id3v2Box<'a>> for OwnedId3v2Box {
    fn from(value: Id3v2Box<'a>) -> Self {
        Self {
            version: value.version,
            flags: value.flags,
            pad: value.pad,
            language: value.language,
            data: Id3v2DataOwned::new(value.data.as_bytes().to_vec()),
        }
    }
}

impl OwnedId3v2Box {
    /// Parse a whole `ID32`, copying its opaque ID3 payload.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Ok(Id3v2Box::parse(bytes)?.into())
    }

    /// Parse the body of an `ID32`, copying its opaque ID3 payload.
    pub fn parse_body(bytes: &[u8]) -> Result<Self> {
        Ok(Id3v2Box::parse_body(bytes)?.into())
    }

    /// The three ISO-639-2/T lower-case letters `Language` encodes.
    #[must_use]
    pub const fn language_code(&self) -> [u8; LANGUAGE_CHAR_COUNT] {
        [
            self.language[0] + LANGUAGE_LETTER_BASE,
            self.language[1] + LANGUAGE_LETTER_BASE,
            self.language[2] + LANGUAGE_LETTER_BASE,
        ]
    }
}

impl Serialize for OwnedId3v2Box {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + LANGUAGE_LEN + self.data.serialized_len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let view = Id3v2Box {
            version: self.version,
            flags: self.flags,
            pad: self.pad,
            language: self.language,
            data: Id3v2Data::new(self.data.as_bytes()),
        };
        view.serialize_into(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn id32_language_round_trip() {
        let payload = b"ID3\x04\0\0\0\0\0\0";
        let mut body = vec![0u8; FULLBOX_EXTRA_SIZE];
        body.extend_from_slice(&0x15C7_u16.to_be_bytes());
        body.extend_from_slice(payload);
        let mut bytes = ((BOX_HEADER_MIN_SIZE + body.len()) as u32)
            .to_be_bytes()
            .to_vec();
        bytes.extend_from_slice(&ID32);
        bytes.extend_from_slice(&body);
        let parsed = Id3v2Box::parse(&bytes).unwrap();
        assert_eq!(parsed.language_code(), *b"eng");
        let mut out = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut out).unwrap();
        assert_eq!(out, bytes);
    }
}
