//! FFV1 in ISO BMFF: the `FFV1` sample entry and its `glbl` box carrying the
//! RFC 9043 version 3 Configuration Record.
//!
//! De facto; no published definition of the entry or the box. RFC 9043
//! section 4.3.3.2 (`private/specs-verified/ietf/isobmff/rfc9043-ffv1-glbl.md`)
//! names a `glbl` box appended to the sample description; the entry layout
//! and the box contents are recorded in
//! `private/specs-verified/de-facto/isobmff/undocumented-boxes-4258.md`
//! section 5 and checked against real files written by
//! `ffmpeg -c:v ffv1 -level 3` in MP4 and QuickTime. The entry is a plain
//! `VisualSampleEntry` (ISO/IEC 14496-12:2026 §12.1.3).
//!
//! The record's `Parameters()` are range coded (RFC 9043 section 4.2); they
//! are carried as the coded bytes, not decoded. The trailing
//! `configuration_record_crc_parity` (section 4.3.2) is typed and the record's
//! CRC is reported by [`Ffv1ConfigurationBox::crc_is_valid`], never refused:
//! a record that fails the check still reads and writes back as read.
//!
//! These boxes are written in the 32-bit size header form: a box read with a
//! 64-bit `largesize` header is written back 8 bytes shorter. Inside a sample
//! entry the reader's byte comparison keeps such a box opaque, so a rewrite
//! still reproduces it; only a direct `Parse`/`Serialize` caller sees the
//! shorter form.

use alloc::vec::Vec;

use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, put};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, parse_box, write_box_header};
use crate::codec_entry::{VisualCodecEntry, codec_entry_parse, entry_child_impls};
use crate::error::{Error, Result};

/// `FFV1`, the FFV1 sample entry.
pub const FFV1: [u8; BOX_TYPE_SIZE] = *b"FFV1";
/// `glbl`, the box carrying the Configuration Record.
pub const GLBL: [u8; BOX_TYPE_SIZE] = *b"glbl";

/// `configuration_record_crc_parity` is 32 bits.
const CRC_PARITY_LEN: usize = core::mem::size_of::<u32>();
/// The IEEE CRC polynomial RFC 9043 section 4.9.3 names, without its x^32 term.
const CRC_POLYNOMIAL: u32 = 0x04C1_1DB7;
/// The bit a byte's top bit lands on when shifted into the register.
const CRC_TOP_BIT: u32 = 1 << (u32::BITS - 1);
/// Bits a byte shifts into the register.
const CRC_BYTE_SHIFT: u32 = u32::BITS - u8::BITS;

/// The CRC RFC 9043 section 4.9.3 defines: polynomial 0x104C11DB7, MSB first,
/// initial value 0, no pre- or post-inversion.
#[must_use]
pub fn ffv1_crc(bytes: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &byte in bytes {
        crc ^= u32::from(byte) << CRC_BYTE_SHIFT;
        for _ in 0..u8::BITS {
            crc = if crc & CRC_TOP_BIT != 0 {
                (crc << 1) ^ CRC_POLYNOMIAL
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// `glbl`, the FFV1 version 3 Configuration Record.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ffv1ConfigurationBox {
    parameters: Vec<u8>,
    crc_parity: u32,
}

impl Ffv1ConfigurationBox {
    /// A record over the range-coded `parameters`, with the parity chosen so
    /// the record's CRC remainder is zero.
    #[must_use]
    pub fn new(parameters: Vec<u8>) -> Self {
        let crc_parity = ffv1_crc(&parameters);
        Self {
            parameters,
            crc_parity,
        }
    }

    /// The range-coded `Parameters()` and any `reserved_for_future_use`, as
    /// read.
    #[must_use]
    pub fn parameters(&self) -> &[u8] {
        &self.parameters
    }

    /// `configuration_record_crc_parity`.
    #[must_use]
    pub const fn crc_parity(&self) -> u32 {
        self.crc_parity
    }

    /// Whether the whole record has a CRC remainder of zero, as RFC 9043
    /// section 4.3.2 requires.
    #[must_use]
    pub fn crc_is_valid(&self) -> bool {
        let mut record = self.parameters.clone();
        record.extend_from_slice(&self.crc_parity.to_be_bytes());
        ffv1_crc(&record) == 0
    }
}

impl<'a> Parse<'a> for Ffv1ConfigurationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "glbl";
        let item = parse_box(bytes)?.0;
        if item.four_cc() != GLBL {
            return Err(Error::UnexpectedBox { expected: what });
        }
        let body = item.body;
        let split = body
            .len()
            .checked_sub(CRC_PARITY_LEN)
            .ok_or(Error::InvalidInput(what))?;
        Ok(Self {
            parameters: body[..split].to_vec(),
            crc_parity: broadcast_core::wire::be_u32(body, split, what)?,
        })
    }
}

impl Serialize for Ffv1ConfigurationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.parameters.len() + CRC_PARITY_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need)?;
        let mut c = write_box_header(buf, &GLBL, need)?;
        put(buf, &mut c, &self.parameters);
        put(buf, &mut c, &self.crc_parity.to_be_bytes());
        Ok(c)
    }
}

/// One child of an `FFV1` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ffv1Child {
    /// `glbl`.
    Config(Ffv1ConfigurationBox),
    /// Any other child (`fiel`, `pasp`, `btrt`, ...), kept as read.
    Other(OpaqueBox),
}

entry_child_impls!(Ffv1Child {
    Config(Ffv1ConfigurationBox) = GLBL, "glbl";
});
broadcast_core::impl_spec_display!(Ffv1Child);

/// The `FFV1` sample entry.
pub type Ffv1SampleEntry = VisualCodecEntry<Ffv1Child>;

codec_entry_parse!(VisualCodecEntry, Ffv1Child, [FFV1], "FFV1");

impl VisualCodecEntry<Ffv1Child> {
    /// The `glbl` child (present for FFV1 version 3 only).
    #[must_use]
    pub fn config(&self) -> Option<&Ffv1ConfigurationBox> {
        self.children().iter().find_map(|c| match c {
            Ffv1Child::Config(b) => Some(b),
            Ffv1Child::Other(_) => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_built_record_has_a_zero_remainder() {
        let glbl = Ffv1ConfigurationBox::new(alloc::vec![0x56, 0x19, 0xE8, 0x33]);
        assert!(glbl.crc_is_valid());
        let bytes = glbl.try_to_bytes().unwrap();
        let parsed = Ffv1ConfigurationBox::parse(&bytes).unwrap();
        assert_eq!(parsed, glbl);
        let mut broken = bytes.clone();
        broken[8] ^= 1;
        let damaged = Ffv1ConfigurationBox::parse(&broken).unwrap();
        assert!(!damaged.crc_is_valid());
        assert_eq!(damaged.try_to_bytes().unwrap(), broken);
    }
}
