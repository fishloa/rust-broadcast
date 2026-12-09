//! ITU-T G.719 Annex A.3 sample entry `g719` and its `d719` configuration
//! box. Transcription:
//! `private/specs-verified/itu/isobmff/mp4ra-boxes-2026-12-08.md`.
//!
//! Table A.4 lists the pre-ISO audio sample entry layout; the numeric
//! suffix of each `Reserved_N` is inferred to be its byte count (6, 8, 2,
//! 4), which makes the layout the standard 28-byte AudioSampleEntry. The
//! inference is not stated in G.719 and needs a real file to confirm it.
//! Every G.719 reserved word is read and written as its own table field:
//! a non-zero `reserved_8` is never reinterpreted as a QuickTime v1/v2
//! sound-description extension.
//!
//! Spec-only: implemented from ITU-T G.719 (06/2008), not yet verified
//! against a real file.

use alloc::vec::Vec;

use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, capture_children};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, parse_box, write_box_header};
use crate::error::{Error, Result};

/// `g719`, the G719SampleEntry (Table A.4).
pub const G719: [u8; BOX_TYPE_SIZE] = *b"g719";
/// `d719`, the G719SpecificBox (Table A.5).
pub const D719: [u8; BOX_TYPE_SIZE] = *b"d719";

const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
const D719_BODY_LEN: usize = U32_LEN + 1;
const RESERVED_6_LEN: usize = 6;
const RESERVED_8_LEN: usize = 8;
const RESERVED_4_LEN: usize = 4;
const FIXED_LEN: usize = RESERVED_6_LEN
    + U16_LEN
    + RESERVED_8_LEN
    + U16_LEN
    + U16_LEN
    + RESERVED_4_LEN
    + U16_LEN
    + U16_LEN;

/// `G719SpecificBox` — the body of `d719` (Table A.5). The `vendor`
/// four-CC and `decoder_version` are informative.
///
/// Spec-only: implemented from ITU-T G.719 (06/2008), not yet verified against a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct G719SpecificBox {
    vendor: u32,
    decoder_version: u8,
}

impl G719SpecificBox {
    /// Build a `d719` from its two Table A.5 fields.
    #[must_use]
    pub const fn new(vendor: u32, decoder_version: u8) -> Self {
        Self {
            vendor,
            decoder_version,
        }
    }

    /// `vendor`, a four-character code of the codec manufacturer.
    #[must_use]
    pub const fn vendor(&self) -> u32 {
        self.vendor
    }

    /// `decoder_version`; zero when of no importance.
    #[must_use]
    pub const fn decoder_version(&self) -> u8 {
        self.decoder_version
    }

    /// Parse the body of a `d719` (the bytes after its box header).
    pub fn parse_body(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != D719_BODY_LEN {
            return Err(Error::InvalidInput("d719 body must be five bytes"));
        }
        let mut reader = Reader::at(bytes, 0);
        Ok(Self {
            vendor: reader.u32("vendor")?,
            decoder_version: reader.u8("decoder_version")?,
        })
    }
}

impl<'a> Parse<'a> for G719SpecificBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != D719 {
            return Err(Error::UnexpectedBox { expected: "d719" });
        }
        Self::parse_body(item.body)
    }
}

impl Serialize for G719SpecificBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + D719_BODY_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "G719SpecificBox")?;
        let mut cursor = write_box_header(buf, &D719, need)?;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.vendor.to_be_bytes());
        cursor += U32_LEN;
        buf[cursor] = self.decoder_version;
        cursor += 1;
        Ok(cursor)
    }
}

/// `G719SampleEntry` — Table A.4. Every field is its own typed value, so a
/// non-zero reserved word cannot be mistaken for a QuickTime extension.
///
/// Spec-only: implemented from ITU-T G.719 (06/2008), not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct G719SampleEntry {
    reserved_6: [u8; RESERVED_6_LEN],
    data_reference_index: u16,
    reserved_8: [u8; RESERVED_8_LEN],
    channelcount: u16,
    samplesize: u16,
    reserved_4: [u8; RESERVED_4_LEN],
    samplerate: u16,
    samplerate_fraction: u16,
    config_boxes: Vec<OpaqueBox>,
    trailing: Vec<u8>,
}

impl G719SampleEntry {
    /// Build a `g719` from its data reference, channel count and sampling
    /// rate. The reserved words, sample size, child boxes and trailing bytes
    /// use the table's documented defaults and have `with_*` setters.
    #[must_use]
    pub const fn new(data_reference_index: u16, channelcount: u16, samplerate: u16) -> Self {
        Self {
            reserved_6: [0; RESERVED_6_LEN],
            data_reference_index,
            reserved_8: [0; RESERVED_8_LEN],
            channelcount,
            samplesize: 0,
            reserved_4: [0; RESERVED_4_LEN],
            samplerate,
            samplerate_fraction: 0,
            config_boxes: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// Set `Reserved_6`.
    #[must_use]
    pub fn with_reserved_6(mut self, reserved_6: [u8; RESERVED_6_LEN]) -> Self {
        self.reserved_6 = reserved_6;
        self
    }

    /// Set `Reserved_8`, which is never a QuickTime version hint.
    #[must_use]
    pub fn with_reserved_8(mut self, reserved_8: [u8; RESERVED_8_LEN]) -> Self {
        self.reserved_8 = reserved_8;
        self
    }

    /// Set the 16-bit `Reserved_2` sample size.
    #[must_use]
    pub fn with_samplesize(mut self, samplesize: u16) -> Self {
        self.samplesize = samplesize;
        self
    }

    /// Set `Reserved_4`.
    #[must_use]
    pub fn with_reserved_4(mut self, reserved_4: [u8; RESERVED_4_LEN]) -> Self {
        self.reserved_4 = reserved_4;
        self
    }

    /// Set the low half of the 16.16 sampling rate.
    #[must_use]
    pub fn with_samplerate_fraction(mut self, samplerate_fraction: u16) -> Self {
        self.samplerate_fraction = samplerate_fraction;
        self
    }

    /// Set the child boxes after the fixed part.
    #[must_use]
    pub fn with_config_boxes(mut self, config_boxes: Vec<OpaqueBox>) -> Self {
        self.config_boxes = config_boxes;
        self
    }

    /// Set the bytes after the last framed child.
    #[must_use]
    pub fn with_trailing(mut self, trailing: Vec<u8>) -> Self {
        self.trailing = trailing;
        self
    }

    /// `Reserved_6` (six bytes).
    #[must_use]
    pub const fn reserved_6(&self) -> &[u8; RESERVED_6_LEN] {
        &self.reserved_6
    }

    /// `Data-reference-index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// `Reserved_8` (eight bytes), never a QuickTime version hint.
    #[must_use]
    pub const fn reserved_8(&self) -> &[u8; RESERVED_8_LEN] {
        &self.reserved_8
    }

    /// `NumberOfChannels`.
    #[must_use]
    pub const fn channelcount(&self) -> u16 {
        self.channelcount
    }

    /// `Reserved_2`, the 16-bit sample size.
    #[must_use]
    pub const fn samplesize(&self) -> u16 {
        self.samplesize
    }

    /// `Reserved_4` (four bytes).
    #[must_use]
    pub const fn reserved_4(&self) -> &[u8; RESERVED_4_LEN] {
        &self.reserved_4
    }

    /// `SamplingRate`, the high half of the 16.16 rate.
    #[must_use]
    pub const fn samplerate(&self) -> u16 {
        self.samplerate
    }

    /// `Reserved_2` after `SamplingRate`, the low half of the 16.16 rate.
    #[must_use]
    pub const fn samplerate_fraction(&self) -> u16 {
        self.samplerate_fraction
    }

    /// Child boxes after the fixed part, verbatim.
    #[must_use]
    pub fn config_boxes(&self) -> &[OpaqueBox] {
        &self.config_boxes
    }

    /// Bytes after the last framed child, kept for a byte-exact rewrite.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Bytes of the fixed part before the children.
    pub(crate) const fn fixed_len(&self) -> usize {
        FIXED_LEN
    }

    /// The typed `d719` child, or an error when its body is malformed.
    pub fn specific_box(&self) -> Result<Option<G719SpecificBox>> {
        self.config_boxes
            .iter()
            .find(|child| child.box_type == D719)
            .map(|child| G719SpecificBox::parse_body(&child.data))
            .transpose()
    }

    /// Parse a complete `g719` entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != G719 {
            return Err(Error::UnexpectedBox { expected: "g719" });
        }
        need_in(item.body, FIXED_LEN, "g719 fixed fields")?;
        let body = item.body;
        let mut reserved_6 = [0u8; RESERVED_6_LEN];
        reserved_6.copy_from_slice(&body[..RESERVED_6_LEN]);
        let mut cursor = RESERVED_6_LEN;
        let data_reference_index = Reader::at(body, cursor).u16("data-reference-index")?;
        cursor += U16_LEN;
        let mut reserved_8 = [0u8; RESERVED_8_LEN];
        reserved_8.copy_from_slice(&body[cursor..cursor + RESERVED_8_LEN]);
        cursor += RESERVED_8_LEN;
        let channelcount = Reader::at(body, cursor).u16("NumberOfChannels")?;
        cursor += U16_LEN;
        let samplesize = Reader::at(body, cursor).u16("Reserved_2 (samplesize)")?;
        cursor += U16_LEN;
        let mut reserved_4 = [0u8; RESERVED_4_LEN];
        reserved_4.copy_from_slice(&body[cursor..cursor + RESERVED_4_LEN]);
        cursor += RESERVED_4_LEN;
        let samplerate = Reader::at(body, cursor).u16("SamplingRate")?;
        cursor += U16_LEN;
        let samplerate_fraction =
            Reader::at(body, cursor).u16("Reserved_2 (samplerate fraction)")?;
        cursor += U16_LEN;
        let captured = capture_children(&body[cursor..]).into_parts();
        Ok(Self {
            reserved_6,
            data_reference_index,
            reserved_8,
            channelcount,
            samplesize,
            reserved_4,
            samplerate,
            samplerate_fraction,
            config_boxes: captured.0,
            trailing: captured.1,
        })
    }
}

impl<'a> Parse<'a> for G719SampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for G719SampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let children: usize = self
            .config_boxes
            .iter()
            .map(Serialize::serialized_len)
            .sum();
        box_len(BOX_HEADER_MIN_SIZE + FIXED_LEN + children + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "G719SampleEntry")?;
        let mut cursor = write_box_header(buf, &G719, need)?;
        buf[cursor..cursor + RESERVED_6_LEN].copy_from_slice(&self.reserved_6);
        cursor += RESERVED_6_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.data_reference_index.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + RESERVED_8_LEN].copy_from_slice(&self.reserved_8);
        cursor += RESERVED_8_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.channelcount.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.samplesize.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + RESERVED_4_LEN].copy_from_slice(&self.reserved_4);
        cursor += RESERVED_4_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.samplerate.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.samplerate_fraction.to_be_bytes());
        cursor += U16_LEN;
        for child in &self.config_boxes {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        buf[cursor..cursor + self.trailing.len()].copy_from_slice(&self.trailing);
        cursor += self.trailing.len();
        Ok(cursor)
    }
}
