//! AVS2 video in ISOBMFF — GY/T 420-2025 Annex A.2.
//!
//! | Type | FourCC | Spec |
//! |------|--------|------|
//! | [`Avs2ConfigurationBox`] | `av2c` | A.2.2.2 / A.2.2.4 `Avs2DecoderConfigurationRecord` |
//! | [`crate::avs3::LAvsConfigurationBox`] | `la2c` | A.2.2.3 / A.2.2.5 (same layout as AVS3's `lavc`) |
//!
//! The record is `configurationVersion(8)=1 sequence_header_length(16)
//! sequence_header[]`; the `sequence_header()` of GY/T 299.1-2016 is preserved
//! verbatim. The temporal-layer types are shared with [`crate::avs3`], the
//! box layouts being identical field for field.
//!
//! The `avst` / `lav2` sample entry stays in `transmux`. Source note: A.2.3.1.1
//! prints the AVS2 sample entry type as `avsv` while its syntax and the rest of
//! the document use `avst`.

use crate::avs3::parse_sequence_header_record;
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, parse_box, write_box_header};
use crate::error::{Error, Result};
use crate::sample_entries::{SampleEntryChild, VisualSampleEntryFields};
use alloc::vec::Vec;
use broadcast_core::error::BufferTooShort;
use broadcast_core::len::{fit_u16, fit_u32, need_out};
use broadcast_core::{Parse, Serialize};

/// FourCC of the AVS2 configuration box.
pub const AV2C_FOURCC: [u8; 4] = *b"av2c";
/// FourCC of the LAVS2 (temporal layer) configuration box.
pub const LA2C_FOURCC: [u8; 4] = *b"la2c";
/// FourCC of the AVS2 sample entry.
pub const AVST_FOURCC: [u8; 4] = *b"avst";
/// FourCC of the LAVS2 sample entry.
pub const LAV2_FOURCC: [u8; 4] = *b"lav2";
const CONFIGURATION_VERSION: u8 = 1;
/// `configurationVersion`(1) plus `sequence_header_length`(2)
/// (GY/T 299.1-2016).
const CONFIG_HEADER_LEN: usize = 3;

/// `Avs2DecoderConfigurationRecord` — the body of the `av2c` box (A.2.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Avs2ConfigurationBox {
    /// `configurationVersion` (8 bits; 1).
    pub configuration_version: u8,
    /// `sequence_header`: the `sequence_header()` of GY/T 299.1-2016, verbatim.
    pub sequence_header: Vec<u8>,
}

impl Avs2ConfigurationBox {
    /// Build a record (version 1).
    #[must_use]
    pub fn new(sequence_header: Vec<u8>) -> Self {
        Self {
            configuration_version: CONFIGURATION_VERSION,
            sequence_header,
        }
    }
}

impl<'a> Parse<'a> for Avs2ConfigurationBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, header) = parse_sequence_header_record(bytes, "av2c body", 0)?;
        Ok(Self {
            configuration_version: version,
            sequence_header: header,
        })
    }
}

impl Serialize for Avs2ConfigurationBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        CONFIG_HEADER_LEN + self.sequence_header.len()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Avs2ConfigurationBox")?;
        let len = fit_u16(self.sequence_header.len(), "sequence_header_length")?;
        buf[0] = self.configuration_version;
        buf[1..CONFIG_HEADER_LEN].copy_from_slice(&len.to_be_bytes());
        buf[CONFIG_HEADER_LEN..need].copy_from_slice(&self.sequence_header);
        Ok(need)
    }
}

/// `avst`, the AVS2 video sample entry (GY/T 420-2025 A.2.3.1).
///
/// The spec's definition line prints `avsv`, while the syntax block and
/// the rest of the document use `avst`; the latter is used here. The
/// standard allows an optional `la2c` and an optional MPEG-4 extension
/// descriptors box, which are kept verbatim among the children. The
/// mandatory `av2c` is typed.
///
/// Spec-only: implemented from GY/T 420-2025, not yet verified against a
/// real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Avs2SampleEntry {
    /// The `VisualSampleEntry` fixed fields.
    pub visual: VisualSampleEntryFields,
    /// The mandatory `av2c` configuration.
    pub config: Avs2ConfigurationBox,
    /// All children in wire order, including the config box.
    pub children: Vec<SampleEntryChild>,
}

impl Avs2SampleEntry {
    /// Parse a complete `avst` entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != AVST_FOURCC {
            return Err(Error::UnexpectedBox { expected: "avst" });
        }
        let visual = VisualSampleEntryFields::parse_body(bytes, "avst")?;
        let region = VisualSampleEntryFields::children_region(bytes, "avst")?;
        let av2c = crate::sample_entries::find_config_box(region, &AV2C_FOURCC)
            .ok_or_else(|| Error::BufferTooShort(BufferTooShort::new(0, 0, "avst missing av2c")))?;
        let config = Avs2ConfigurationBox::parse(parse_box(av2c)?.0.body)?;
        let children = crate::sample_entries::entry_children(region, &AV2C_FOURCC)?;
        Ok(Self {
            visual,
            config,
            children,
        })
    }
}

impl<'a> Parse<'a> for Avs2SampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for Avs2SampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let config_len = BOX_HEADER_MIN_SIZE + self.config.serialized_len();
        box_len(
            BOX_HEADER_MIN_SIZE
                + VisualSampleEntryFields::serialized_len()
                + self.visual.trailing.len()
                + crate::sample_entries::entry_children_len(&self.children, config_len),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Avs2SampleEntry")?;
        let mut cursor = write_box_header(buf, &AVST_FOURCC, need)?;
        cursor += self.visual.serialize_body_into(&mut buf[cursor..])?;
        let write_config = |buf: &mut [u8], cursor: &mut usize| -> Result<()> {
            let len = fit_u32(
                BOX_HEADER_MIN_SIZE + self.config.serialized_len(),
                "av2c size",
            )?;
            buf[*cursor..*cursor + BOX_TYPE_SIZE].copy_from_slice(&len.to_be_bytes());
            *cursor += BOX_TYPE_SIZE;
            buf[*cursor..*cursor + BOX_TYPE_SIZE].copy_from_slice(&AV2C_FOURCC);
            *cursor += BOX_TYPE_SIZE;
            *cursor += self.config.serialize_into(&mut buf[*cursor..])?;
            Ok(())
        };
        crate::sample_entries::serialize_entry_children(
            &self.children,
            write_config,
            buf,
            &mut cursor,
        )?;
        if cursor != need {
            return Err(Error::InvalidInput(
                "avst child layout does not fill the box",
            ));
        }
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// A.2.2.2: version 1, 3-byte sequence header.
    #[test]
    fn av2c_record_vector() {
        let bytes = [1, 0, 3, 0x00, 0x00, 0xB0];
        let c = Avs2ConfigurationBox::parse(&bytes).unwrap();
        assert_eq!(c.configuration_version, 1);
        assert_eq!(c.sequence_header, [0x00, 0x00, 0xB0]);
        let mut out = vec![0u8; c.serialized_len()];
        c.serialize_into(&mut out).unwrap();
        assert_eq!(out, bytes);
    }

    #[test]
    fn av2c_rejects_truncation_and_overlong_header() {
        assert!(matches!(
            Avs2ConfigurationBox::parse(&[1, 0]),
            Err(crate::error::Error::BufferTooShort(..))
        ));
        assert!(matches!(
            Avs2ConfigurationBox::parse(&[1, 0, 3, 0, 0]),
            Err(crate::error::Error::BufferTooShort(..))
        ));
        let c = Avs2ConfigurationBox::new(vec![0; 70_000]);
        assert!(matches!(
            c.serialize_into(&mut vec![0u8; c.serialized_len()]),
            Err(crate::error::Error::FieldOverflow(..))
        ));
    }
}
