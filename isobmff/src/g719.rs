//! ITU-T G.719 Annex A.3 sample entry `g719` and its `d719` configuration
//! box. Transcription:
//! `private/specs-verified/itu/isobmff/mp4ra-boxes-2026-12-08.md`.
//!
//! Table A.4 lists the pre-ISO audio sample entry layout; the numeric
//! suffix of each `Reserved_N` is inferred to be its byte count (6, 8, 2,
//! 4), which makes the layout the standard 28-byte AudioSampleEntry. The
//! inference is not stated in G.719 and needs a real file to confirm it.
//! The `Reserved_2` field holding 16 is the sample size; the final `u16`
//! samplerate word is zero. All reserved bytes are carried as read.
//!
//! Spec-only: implemented from ITU-T G.719 (06/2008), not yet verified
//! against a real file.

use broadcast_core::len::need_out;
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, parse_box, write_box_header};
use crate::error::{Error, Result};
use crate::init_segment::{
    AudioSampleEntryFields, ParsedAudioSampleEntry, audio_sample_entry_serialized_len,
    parse_audio_sample_entry, serialize_audio_sample_entry,
};

/// `g719`, the G719SampleEntry (Table A.4).
pub const G719: [u8; BOX_TYPE_SIZE] = *b"g719";
/// `d719`, the G719SpecificBox (Table A.5).
pub const D719: [u8; BOX_TYPE_SIZE] = *b"d719";

const U32_LEN: usize = core::mem::size_of::<u32>();
const D719_BODY_LEN: usize = U32_LEN + 1;

/// `G719SpecificBox` — the body of `d719` (Table A.5). The `vendor`
/// four-CC and `decoder_version` are informative.
///
/// Spec-only: implemented from ITU-T G.719 (06/2008), not yet verified against a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct G719SpecificBox {
    /// `vendor`, a four-character code of the codec manufacturer.
    pub vendor: u32,
    /// `decoder_version`; zero when of no importance.
    pub decoder_version: u8,
}

impl G719SpecificBox {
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

/// `G719SampleEntry` — Table A.4. Every fixed field is kept as read; the
/// `d719` child is typed through [`Self::specific_box`].
///
/// Spec-only: implemented from ITU-T G.719 (06/2008), not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct G719SampleEntry {
    entry: ParsedAudioSampleEntry,
}

impl G719SampleEntry {
    /// Parse a complete `g719` entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != G719 {
            return Err(Error::UnexpectedBox { expected: "g719" });
        }
        Ok(Self {
            entry: parse_audio_sample_entry(bytes, "g719")?,
        })
    }

    /// The six `SampleEntry.reserved` bytes.
    #[must_use]
    pub fn reserved(&self) -> [u8; crate::sample_entries::SAMPLE_ENTRY_RESERVED_LEN] {
        self.entry.reserved
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.entry.data_reference_index
    }

    /// `NumberOfChannels`.
    #[must_use]
    pub const fn channelcount(&self) -> u16 {
        self.entry.channelcount
    }

    /// `Reserved_2`, the 16-bit sample size.
    #[must_use]
    pub const fn samplesize(&self) -> u16 {
        self.entry.samplesize
    }

    /// The 16.16 `SamplingRate` word; G.719 states 48000.0.
    #[must_use]
    pub const fn samplerate(&self) -> u32 {
        self.entry.samplerate
    }

    /// Bytes of the fixed part before the children.
    pub(crate) fn fixed_len(&self) -> usize {
        self.entry.fixed_len()
    }

    /// The typed `d719` child, when present.
    #[must_use]
    pub fn specific_box(&self) -> Option<G719SpecificBox> {
        self.entry
            .config_boxes
            .iter()
            .find(|child| child.box_type == D719)
            .and_then(|child| G719SpecificBox::parse_body(&child.data).ok())
    }

    /// Every child after the fixed audio fields, verbatim.
    #[must_use]
    pub fn config_boxes(&self) -> &[crate::box_support::OpaqueBox] {
        &self.entry.config_boxes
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
        audio_sample_entry_serialized_len(
            &self.entry.quicktime,
            &self.entry.config_boxes,
            &self.entry.trailing,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: &G719,
                reserved: self.entry.reserved,
                entry_version: self.entry.entry_version,
                reserved_1: self.entry.reserved_1,
                data_reference_index: self.entry.data_reference_index,
                channelcount: self.entry.channelcount,
                samplesize: self.entry.samplesize,
                compression_id_and_packet_size: self.entry.compression_id_and_packet_size,
                samplerate: self.entry.samplerate,
                quicktime: &self.entry.quicktime,
                config_boxes: &self.entry.config_boxes,
                trailing: &self.entry.trailing,
            },
        )
    }
}
