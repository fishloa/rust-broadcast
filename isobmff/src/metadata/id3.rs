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
const LANGUAGE_MASK: u16 = 0x1F;
const PAD_MASK: u16 = 0x8000;
const PAD_SHIFT: u32 = 15;
const FIRST_LANGUAGE_SHIFT: u32 = 10;
const SECOND_LANGUAGE_SHIFT: u32 = 5;
const LANGUAGE_LETTER_BASE: u8 = 0x60;
const LANGUAGE_LETTER_MIN: u8 = 1;
const LANGUAGE_LETTER_MAX: u8 = 26;

/// Three 5-bit ISO-639-2/T characters from 3GPP TS 26.244 Table 8.13.
///
/// The private values cannot exceed the 5 bits each character occupies, so
/// [`Self::code`] cannot overflow when adding the ASCII lower-case base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Id3Language {
    values: [u8; LANGUAGE_CHAR_COUNT],
}

impl Id3Language {
    /// Check that each character encodes an ISO-639-2/T lower-case letter.
    /// Values 0 and 27..=31 are reserved by Table 8.13 and are refused;
    /// only 1..=26 (`a`..=`z`) are accepted. This also keeps
    /// [`Self::code`] checked-safe by construction.
    ///
    /// # Errors
    /// A character outside 1..=26.
    pub fn new(values: [u8; LANGUAGE_CHAR_COUNT]) -> Result<Self> {
        for value in values {
            if !(LANGUAGE_LETTER_MIN..=LANGUAGE_LETTER_MAX).contains(&value) {
                return Err(Error::InvalidInput(
                    "ISO-639-2/T language character out of range",
                ));
            }
        }
        Ok(Self { values })
    }

    /// Wrap the three 5-bit language values as read. Reserved values are
    /// preserved so a reader can report the bytes verbatim; the checked
    /// [`Self::new`] is the public construction path.
    pub(crate) const fn from_raw(values: [u8; LANGUAGE_CHAR_COUNT]) -> Self {
        Self { values }
    }

    /// The packed `Pad`-free 15-bit language word.
    #[must_use]
    pub const fn packed(&self) -> u16 {
        (self.values[0] as u16) << FIRST_LANGUAGE_SHIFT
            | (self.values[1] as u16) << SECOND_LANGUAGE_SHIFT
            | self.values[2] as u16
    }

    /// The three ISO-639-2/T lower-case letters this field encodes.
    #[must_use]
    pub const fn code(&self) -> [u8; LANGUAGE_CHAR_COUNT] {
        [
            self.values[0] + LANGUAGE_LETTER_BASE,
            self.values[1] + LANGUAGE_LETTER_BASE,
            self.values[2] + LANGUAGE_LETTER_BASE,
        ]
    }
}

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
/// Only version 0 with flags 0 is modelled and accepted by [`Parse`].
/// Standalone `parse_body` applies the same check.
///
/// Spec-only: implemented from 3GPP TS 26.244 V19.1.0, not yet verified against a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Id3v2Box<'a> {
    version: u8,
    flags: u32,
    pad: u8,
    language: Id3Language,
    data: Id3v2Data<'a>,
}

impl<'a> Id3v2Box<'a> {
    /// Build a version 0, flags 0 `ID32` from its language and ID3 payload.
    /// `Pad` defaults to zero and has a checked setter.
    ///
    /// # Errors
    /// A `Pad` value above 1.
    pub fn new(language: Id3Language, data: Id3v2Data<'a>) -> Result<Self> {
        Ok(Self {
            version: 0,
            flags: 0,
            pad: 0,
            language,
            data,
        })
    }

    /// Set the `Pad` bit.
    ///
    /// # Errors
    /// A `Pad` value above 1.
    pub fn with_pad(mut self, pad: u8) -> Result<Self> {
        fit_mask(pad, 1, "Pad")?;
        self.pad = pad;
        Ok(self)
    }

    /// FullBox version, always zero.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// FullBox flags, always zero.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// The `Pad` bit, carried as read.
    #[must_use]
    pub const fn pad(&self) -> u8 {
        self.pad
    }

    /// `Language` as three checked 5-bit values.
    #[must_use]
    pub const fn language(&self) -> Id3Language {
        self.language
    }

    /// A complete ID3 version 2.x.x tag.
    #[must_use]
    pub const fn data(&self) -> Id3v2Data<'a> {
        self.data
    }

    /// The three ISO-639-2/T lower-case letters `Language` encodes.
    #[must_use]
    pub const fn language_code(&self) -> [u8; LANGUAGE_CHAR_COUNT] {
        self.language.code()
    }

    /// Parse the body of an `ID32` (the bytes after its box header).
    pub fn parse_body(bytes: &'a [u8]) -> Result<Self> {
        if bytes.len() < FULLBOX_EXTRA_SIZE + LANGUAGE_LEN {
            return Err(Error::InvalidInput("ID32 body too short"));
        }
        let version = bytes[0];
        let flags = Reader::at(bytes, 1).u24("flags")?;
        if version != 0 || flags != 0 {
            return Err(Error::InvalidInput("ID32 requires version 0, flags 0"));
        }
        let packed = Reader::at(bytes, FULLBOX_EXTRA_SIZE).u16("Pad + Language")?;
        Ok(Self {
            version,
            flags,
            pad: u8::from(packed & PAD_MASK != 0),
            language: Id3Language::from_raw([
                ((packed >> FIRST_LANGUAGE_SHIFT) & LANGUAGE_MASK) as u8,
                ((packed >> SECOND_LANGUAGE_SHIFT) & LANGUAGE_MASK) as u8,
                (packed & LANGUAGE_MASK) as u8,
            ]),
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
        Self::parse_body(item.body)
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
        let packed =
            (fit_mask(u64::from(self.pad), 1, "Pad")? as u16) << PAD_SHIFT | self.language.packed();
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
/// Only version 0 with flags 0 is modelled and accepted by parse.
///
/// Spec-only: implemented from 3GPP TS 26.244 V19.1.0, not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OwnedId3v2Box {
    version: u8,
    flags: u32,
    pad: u8,
    language: Id3Language,
    data: Id3v2DataOwned,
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

    /// Build a version 0, flags 0 owned `ID32` from its language and ID3
    /// payload. `Pad` defaults to zero and has a checked setter.
    ///
    /// # Errors
    /// A `Pad` value above 1.
    pub fn new(language: Id3Language, data: Id3v2DataOwned) -> Result<Self> {
        Ok(Self {
            version: 0,
            flags: 0,
            pad: 0,
            language,
            data,
        })
    }

    /// Set the `Pad` bit.
    ///
    /// # Errors
    /// A `Pad` value above 1.
    pub fn with_pad(mut self, pad: u8) -> Result<Self> {
        fit_mask(pad, 1, "Pad")?;
        self.pad = pad;
        Ok(self)
    }

    /// FullBox version, always zero.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// FullBox flags, always zero.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// The `Pad` bit.
    #[must_use]
    pub const fn pad(&self) -> u8 {
        self.pad
    }

    /// `Language` as three checked 5-bit values.
    #[must_use]
    pub const fn language(&self) -> Id3Language {
        self.language
    }

    /// A complete ID3 version 2.x.x tag.
    #[must_use]
    pub const fn data(&self) -> &Id3v2DataOwned {
        &self.data
    }

    /// The three ISO-639-2/T lower-case letters `Language` encodes.
    #[must_use]
    pub const fn language_code(&self) -> [u8; LANGUAGE_CHAR_COUNT] {
        self.language.code()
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
