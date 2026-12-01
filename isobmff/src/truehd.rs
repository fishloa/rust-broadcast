//! Dolby TrueHD (MLP) in ISO BMFF: the `mlpa` sample entry and its `dmlp`
//! box.
//!
//! Source: `private/specs-verified/dolby/isobmff/dolby-truehd-mlp-isobmff.md`
//! (Dolby TrueHD (MLP) bitstreams within the ISO base media file format, 2.4
//! MLPSampleEntry Box and 2.5 MLPSpecificBox). The `mlpa` entry's
//! `SampleRate` is a plain 32-bit integer, not 16.16; it is carried as read.
//!
//! `format_info` is 32 bits wide. The document's syntax table prints it as
//! u(16) while its semantics give 32 bits; real files settle it at 32 bits (an
//! 18-byte `dmlp` copying the stream's 32-bit `format_info`), as recorded in
//! `private/specs-verified/de-facto/isobmff/undocumented-boxes-4258.md` 12(b)
//! and checked here against a file written by `ffmpeg -c:a truehd -strict -2`.

use alloc::vec::Vec;

use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::len::need_out;
use broadcast_core::wire::{read_u32, take};
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, put};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, parse_box, write_box_header};
use crate::codec_entry::{
    AudioCodecEntry, codec_entry_parse, entry_child_impls, read_field, write_field,
};
use crate::error::{Error, Result};

/// `mlpa`, the MLP sample entry.
pub const MLPA: [u8; BOX_TYPE_SIZE] = *b"mlpa";
/// `dmlp`, the MLP specific box.
pub const DMLP: [u8; BOX_TYPE_SIZE] = *b"dmlp";

const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
/// `format_info`, the rate word and the trailing reserved word.
const DMLP_BODY_LEN: usize = U32_LEN + U16_LEN + U32_LEN;
/// `peak_data_rate` is 15 bits.
const PEAK_DATA_RATE_BITS: u32 = 15;
/// The reserved bit after it.
const RATE_RESERVED_BITS: u32 = 1;

/// `dmlp`, the MLP specific box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MlpSpecificBox {
    format_info: u32,
    peak_data_rate: u16,
    reserved_bit: u8,
    reserved: u32,
    trailing: Vec<u8>,
}

impl MlpSpecificBox {
    /// A box copying the first access unit's `format_info` and
    /// `peak_data_rate`, with zero reserved fields.
    #[must_use]
    pub fn new(format_info: u32, peak_data_rate: u16) -> Self {
        Self {
            format_info,
            peak_data_rate,
            reserved_bit: 0,
            reserved: 0,
            trailing: Vec::new(),
        }
    }

    /// `format_info`.
    #[must_use]
    pub const fn format_info(&self) -> u32 {
        self.format_info
    }

    /// `peak_data_rate` (15 bits).
    #[must_use]
    pub const fn peak_data_rate(&self) -> u16 {
        self.peak_data_rate
    }

    /// The reserved bit after `peak_data_rate`.
    #[must_use]
    pub const fn reserved_bit(&self) -> u8 {
        self.reserved_bit
    }

    /// The trailing reserved 32 bits.
    #[must_use]
    pub const fn reserved(&self) -> u32 {
        self.reserved
    }

    /// Bytes after the reserved word, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for MlpSpecificBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "dmlp";
        let item = parse_box(bytes)?.0;
        if item.four_cc() != DMLP {
            return Err(Error::UnexpectedBox { expected: what });
        }
        let body = item.body;
        let mut c = 0usize;
        let format_info = read_u32(body, &mut c, what)?;
        let mut reader = BitReader::new(take(body, &mut c, U16_LEN, what)?);
        let peak_data_rate = read_field(&mut reader, PEAK_DATA_RATE_BITS, what)?;
        let reserved_bit = read_field(&mut reader, RATE_RESERVED_BITS, what)?;
        Ok(Self {
            format_info,
            peak_data_rate: u16::try_from(peak_data_rate).map_err(|_| Error::InvalidInput(what))?,
            reserved_bit: u8::try_from(reserved_bit).map_err(|_| Error::InvalidInput(what))?,
            reserved: read_u32(body, &mut c, what)?,
            trailing: body[c..].to_vec(),
        })
    }
}

impl Serialize for MlpSpecificBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + DMLP_BODY_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let what = "dmlp";
        let need = self.serialized_len();
        need_out(buf, need, "MlpSpecificBox")?;
        let mut c = write_box_header(buf, &DMLP, need)?;
        put(buf, &mut c, &self.format_info.to_be_bytes());
        let mut word = [0u8; U16_LEN];
        let mut writer = BitWriter::new(&mut word);
        write_field(
            &mut writer,
            u32::from(self.peak_data_rate),
            PEAK_DATA_RATE_BITS,
            what,
        )?;
        write_field(
            &mut writer,
            u32::from(self.reserved_bit),
            RATE_RESERVED_BITS,
            what,
        )?;
        put(buf, &mut c, &word);
        put(buf, &mut c, &self.reserved.to_be_bytes());
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// One child of an `mlpa` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum MlpChild {
    /// `dmlp`.
    Specific(MlpSpecificBox),
    /// Any other child, kept as read.
    Other(OpaqueBox),
}

entry_child_impls!(MlpChild {
    Specific(MlpSpecificBox) = DMLP, "dmlp";
});
broadcast_core::impl_spec_display!(MlpChild);

/// The `mlpa` sample entry.
pub type MlpSampleEntry = AudioCodecEntry<MlpChild>;

codec_entry_parse!(AudioCodecEntry, MlpChild, [MLPA], "mlpa");

impl AudioCodecEntry<MlpChild> {
    /// The `dmlp` child.
    #[must_use]
    pub fn specific(&self) -> Option<&MlpSpecificBox> {
        self.children().iter().find_map(|c| match c {
            MlpChild::Specific(b) => Some(b),
            MlpChild::Other(_) => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dmlp_reads_a_32_bit_format_info() {
        let bytes = [
            0, 0, 0, 18, b'd', b'm', b'l', b'p', 0x80, 0xF1, 0x60, 0x02, 0x1B, 0x34, 0, 0, 0, 0,
        ];
        let dmlp = MlpSpecificBox::parse(&bytes).unwrap();
        assert_eq!(dmlp.format_info(), 0x80F1_6002);
        assert_eq!(dmlp.peak_data_rate(), 0x0D9A);
        assert_eq!(dmlp.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn the_entry_keeps_its_integer_sample_rate() {
        let entry = MlpSampleEntry::new(
            MLPA,
            2,
            16,
            96_000,
            alloc::vec![MlpChild::Specific(MlpSpecificBox::new(1, 2))],
        );
        let bytes = entry.try_to_bytes().unwrap();
        assert_eq!(&bytes[32..36], &96_000u32.to_be_bytes());
        assert_eq!(MlpSampleEntry::parse(&bytes).unwrap(), entry);
    }
}
