//! Immersive Audio Model and Formats in ISO BMFF: the `iamf` sample entry and
//! its `iacb` configuration box.
//!
//! Source: `private/specs-verified/aomedia/isobmff/iamf-isobmff-encapsulation.md`
//! (AOMedia IAMF v2.0.0, "ISO-BMFF IAMF Encapsulation": IA Sample Entry and IA
//! Configuration Box). `configOBUs` holds the IA Descriptor OBUs, whose own
//! syntax is not an ISO BMFF structure and is carried verbatim. The size is a
//! LEB128 integer; its encoded width is kept so a padded encoding writes back
//! as read.

use alloc::vec::Vec;

use broadcast_core::len::need_out;
use broadcast_core::wire::read_u8;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, put};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, parse_box, write_box_header};
use crate::codec_entry::{AudioCodecEntry, codec_entry_parse, entry_child_impls};
use crate::error::{Error, Result};

/// `iamf`, the IA sample entry.
pub const IAMF: [u8; BOX_TYPE_SIZE] = *b"iamf";
/// `iacb`, the IA configuration box.
pub const IACB: [u8; BOX_TYPE_SIZE] = *b"iacb";
/// The `configurationVersion` this version of the specification defines.
pub const CONFIGURATION_VERSION_1: u8 = 1;

/// `configurationVersion` is one byte.
const CONFIGURATION_VERSION_LEN: usize = 1;
/// LEB128 carries seven value bits per byte.
const LEB128_VALUE_BITS: u32 = 7;
/// The continuation bit of a LEB128 byte.
const LEB128_MORE: u8 = 0x80;
/// The value bits of a LEB128 byte.
const LEB128_VALUE_MASK: u8 = 0x7F;
/// The longest `leb128()` encoding IAMF allows: 8 bytes
/// (`private/specs/mp4-registered/iamf/iamf-index.bs`, `leb128()`).
const LEB128_MAX_LEN: usize = 8;

fn read_leb128(bytes: &[u8], c: &mut usize, what: &'static str) -> Result<(u64, usize)> {
    let mut value = 0u64;
    for i in 0..LEB128_MAX_LEN {
        let byte = read_u8(bytes, c, what)?;
        let shift = LEB128_VALUE_BITS * u32::try_from(i).map_err(|_| Error::InvalidInput(what))?;
        value |= u64::from(byte & LEB128_VALUE_MASK) << shift;
        if byte & LEB128_MORE == 0 {
            return Ok((value, i + 1));
        }
    }
    Err(Error::InvalidInput(what))
}

fn write_leb128(
    buf: &mut [u8],
    c: &mut usize,
    value: u64,
    width: usize,
    what: &'static str,
) -> Result<()> {
    if width == 0 || width > LEB128_MAX_LEN {
        return Err(Error::InvalidInput(what));
    }
    let mut rest = value;
    for i in 0..width {
        let mut byte = u8::try_from(rest & u64::from(LEB128_VALUE_MASK))
            .map_err(|_| Error::InvalidInput(what))?;
        rest >>= LEB128_VALUE_BITS;
        if i + 1 < width {
            byte |= LEB128_MORE;
        }
        put(buf, c, &[byte]);
    }
    if rest != 0 {
        return Err(Error::InvalidInput(what));
    }
    Ok(())
}

fn leb128_width(value: u64) -> usize {
    let bits = u64::BITS - value.leading_zeros();
    usize::try_from(bits.div_ceil(LEB128_VALUE_BITS).max(1)).unwrap_or(LEB128_MAX_LEN)
}

/// `iacb`, the IA configuration box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IaConfigurationBox {
    configuration_version: u8,
    size_width: usize,
    config_obus: Vec<u8>,
    trailing: Vec<u8>,
}

impl IaConfigurationBox {
    /// A version 1 box holding `config_obus`, its size in the shortest LEB128.
    #[must_use]
    pub fn new(config_obus: Vec<u8>) -> Self {
        Self {
            configuration_version: CONFIGURATION_VERSION_1,
            size_width: leb128_width(u64::try_from(config_obus.len()).unwrap_or(u64::MAX)),
            config_obus,
            trailing: Vec::new(),
        }
    }

    /// `configurationVersion`.
    #[must_use]
    pub const fn configuration_version(&self) -> u8 {
        self.configuration_version
    }

    /// The width, in bytes, of the `configOBUs_size` LEB128 as read.
    #[must_use]
    pub const fn size_width(&self) -> usize {
        self.size_width
    }

    /// `configOBUs`, the IA Descriptor OBUs.
    #[must_use]
    pub fn config_obus(&self) -> &[u8] {
        &self.config_obus
    }

    /// Bytes after `configOBUs`, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for IaConfigurationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "iacb";
        let item = parse_box(bytes)?.0;
        if item.four_cc() != IACB {
            return Err(Error::UnexpectedBox { expected: what });
        }
        let body = item.body;
        let mut c = 0usize;
        let configuration_version = read_u8(body, &mut c, what)?;
        let (size, size_width) = read_leb128(body, &mut c, what)?;
        let size = usize::try_from(size).map_err(|_| Error::InvalidInput(what))?;
        let config_obus = broadcast_core::wire::take(body, &mut c, size, what)?.to_vec();
        Ok(Self {
            configuration_version,
            size_width,
            config_obus,
            trailing: body[c..].to_vec(),
        })
    }
}

impl Serialize for IaConfigurationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + CONFIGURATION_VERSION_LEN
                + self.size_width
                + self.config_obus.len()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let what = "iacb";
        let need = self.serialized_len();
        need_out(buf, need, "IaConfigurationBox")?;
        let mut c = write_box_header(buf, &IACB, need)?;
        put(buf, &mut c, &[self.configuration_version]);
        let size = u64::try_from(self.config_obus.len()).map_err(|_| Error::InvalidInput(what))?;
        write_leb128(buf, &mut c, size, self.size_width, what)?;
        put(buf, &mut c, &self.config_obus);
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// One child of an `iamf` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum IamfChild {
    /// `iacb`.
    Config(IaConfigurationBox),
    /// Any other child (`btrt`, ...), kept as read.
    Other(OpaqueBox),
}

entry_child_impls!(IamfChild {
    Config(IaConfigurationBox) = IACB, "iacb";
});
broadcast_core::impl_spec_display!(IamfChild);

/// The `iamf` sample entry.
pub type IaSampleEntry = AudioCodecEntry<IamfChild>;

codec_entry_parse!(AudioCodecEntry, IamfChild, [IAMF], "iamf");

impl AudioCodecEntry<IamfChild> {
    /// The `iacb` child.
    #[must_use]
    pub fn config(&self) -> Option<&IaConfigurationBox> {
        self.children().iter().find_map(|c| match c {
            IamfChild::Config(b) => Some(b),
            IamfChild::Other(_) => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_padded_size_writes_back_as_read() {
        let bytes = [
            0, 0, 0, 13, b'i', b'a', b'c', b'b', 1, 0x82, 0x00, 0xAA, 0xBB,
        ];
        let iacb = IaConfigurationBox::parse(&bytes).unwrap();
        assert_eq!(iacb.size_width(), 2);
        assert_eq!(iacb.config_obus(), &[0xAA, 0xBB]);
        assert_eq!(iacb.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn an_overrunning_size_is_refused() {
        let bytes = [0, 0, 0, 11, b'i', b'a', b'c', b'b', 1, 0x05, 0xAA];
        assert!(IaConfigurationBox::parse(&bytes).is_err());
    }

    #[test]
    fn a_built_entry_round_trips() {
        let entry = IaSampleEntry::new(
            IAMF,
            0,
            16,
            0,
            alloc::vec![IamfChild::Config(IaConfigurationBox::new(alloc::vec![
                0xF8;
                200
            ]))],
        );
        let bytes = entry.try_to_bytes().unwrap();
        let parsed = IaSampleEntry::parse(&bytes).unwrap();
        assert_eq!(parsed.config().unwrap().size_width(), 2);
        assert_eq!(parsed, entry);
    }
}
