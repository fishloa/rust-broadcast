//! V3C configuration box `v3cC` and its `V3CDecoderConfigurationRecord` —
//! ISO/IEC 23090-10:2022 as corrected by Cor 1:2023, clauses 7.2.1.2, 7.2.1.3,
//! 7.2.2.2 and 7.2.2.3.
//!
//! Transcription: `private/specs-verified/mpeg/isobmff/iso-23090-10-2022-cor1-v3cc.md`
//! (source `private/specs/ISO-IEC-23090-10-2022-Cor-1-2023.pdf`, a free
//! preview of the corrigendum).
//!
//! **Spec-only, never validated.** This layout is transcribed from the
//! corrigendum and has not been checked against a real file or a second
//! implementation: no V3C file and no other reader of these boxes were
//! available. Its tests use hand-built vectors derived from the syntax.
//!
//! The box is a FullBox (`version` 0) holding one record. The record carries
//! no version byte of its own: it is parameterised by the box's `version`, so a
//! box of another version has no defined record and is refused with
//! [`Error::UnsupportedVersion`]. The record is
//! `unit_size_precision_bytes_minus1`(3) `num_of_v3c_parameter_sets`(5), the
//! parameter sets (16-bit length + bytes, each a whole `v3c_unit`),
//! `num_of_setup_unit_arrays`(8), and per array `array_completeness`(1), one
//! reserved bit (0), `nal_unit_type`(6), `num_nal_units`(8) and the setup units
//! (16-bit length + bytes, each a whole NAL unit). Every count and length is
//! computed from the data on write.
//!
//! The payload bytes are carried, not decoded: the V3C unit and NAL unit
//! syntax is ISO/IEC 23090-5. The corrigendum states a zero
//! `v3c_parameter_set_length` or `setup_unit_length` shall not be signalled;
//! a reader accepts one, the writer writes what it holds.
//!
//! Bytes after the record inside the box are kept as read in
//! [`V3cConfigurationBox::trailing`]. The reserved bit is read tolerantly and
//! written back as read ([`ReservedZero`]); a hand-built array holds zero.

use alloc::vec::Vec;

use broadcast_core::error::UnsupportedVersion;
use broadcast_core::len::{fit_bits, fit_u8, fit_u16, need_out};
use broadcast_core::reserved::{FieldValue, ReservedZero};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, ParsePrefix, Serialize};

use crate::box_support::{full_box_body, put};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, write_full_box_header,
};
use crate::error::{Error, Result};

/// `v3cC`, the V3C configuration box.
pub const V3CC: [u8; BOX_TYPE_SIZE] = *b"v3cC";
/// The only `version` the corrigendum defines a record for.
const VERSION_0: u8 = 0;
const PRECISION_BITS: u32 = 3;
const PARAMETER_SET_COUNT_BITS: u32 = 5;
const NAL_UNIT_TYPE_BITS: u32 = 6;
const ARRAY_COMPLETENESS_SHIFT: u32 = 7;
const RESERVED_SHIFT: u32 = 6;
const RESERVED_BITS: u32 = 1;
const PARAMETER_SET_COUNT_MASK: u8 = (1 << PARAMETER_SET_COUNT_BITS) - 1;
const LENGTH_FIELD_LEN: usize = core::mem::size_of::<u16>();
/// The byte holding `unit_size_precision_bytes_minus1` and `num_of_v3c_parameter_sets`.
const COUNTS_LEN: usize = 1;
/// `num_of_setup_unit_arrays`.
const ARRAY_COUNT_LEN: usize = 1;
/// The byte holding `array_completeness`, the reserved bit and `nal_unit_type`, and `num_nal_units`.
const ARRAY_HEADER_LEN: usize = 2;

/// One `array_completeness` / `nal_unit_type` group of setup units.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct V3cSetupUnitArray {
    array_completeness: bool,
    #[cfg_attr(feature = "serde", serde(skip))]
    reserved: ReservedZero<RESERVED_BITS>,
    nal_unit_type: FieldValue<NAL_UNIT_TYPE_BITS>,
    setup_units: Vec<Vec<u8>>,
}

impl V3cSetupUnitArray {
    /// An array of `setup_units`, each a whole NAL unit, of `nal_unit_type`.
    ///
    /// # Errors
    /// `FieldOverflow` when `nal_unit_type` does not fit 6 bits.
    pub fn new(
        array_completeness: bool,
        nal_unit_type: u8,
        setup_units: Vec<Vec<u8>>,
    ) -> Result<Self> {
        Ok(Self {
            array_completeness,
            reserved: ReservedZero::FILL,
            nal_unit_type: FieldValue::try_new(nal_unit_type, "nal_unit_type")?,
            setup_units,
        })
    }

    /// `array_completeness`.
    #[must_use]
    pub const fn array_completeness(&self) -> bool {
        self.array_completeness
    }

    /// `nal_unit_type` (6 bits).
    #[must_use]
    pub const fn nal_unit_type(&self) -> u8 {
        self.nal_unit_type.get()
    }

    /// The `setup_unit` arrays, each a whole NAL unit.
    #[must_use]
    pub fn setup_units(&self) -> &[Vec<u8>] {
        &self.setup_units
    }

    fn serialized_len(&self) -> usize {
        ARRAY_HEADER_LEN
            + self
                .setup_units
                .iter()
                .map(|u| LENGTH_FIELD_LEN + u.len())
                .sum::<usize>()
    }
}

/// `V3CDecoderConfigurationRecord`, version 0 (clause 7.2.1.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct V3cDecoderConfigurationRecord {
    unit_size_precision_bytes_minus1: FieldValue<PRECISION_BITS>,
    parameter_sets: Vec<Vec<u8>>,
    arrays: Vec<V3cSetupUnitArray>,
}

impl V3cDecoderConfigurationRecord {
    /// A record from its fields; every count and length is derived on write.
    ///
    /// # Errors
    /// `FieldOverflow` when `unit_size_precision_bytes_minus1` does not fit 3
    /// bits.
    pub fn new(
        unit_size_precision_bytes_minus1: u8,
        parameter_sets: Vec<Vec<u8>>,
        arrays: Vec<V3cSetupUnitArray>,
    ) -> Result<Self> {
        Ok(Self {
            unit_size_precision_bytes_minus1: FieldValue::try_new(
                unit_size_precision_bytes_minus1,
                "unit_size_precision_bytes_minus1",
            )?,
            parameter_sets,
            arrays,
        })
    }

    /// `unit_size_precision_bytes_minus1` (3 bits): the byte width of a sample's
    /// `nal_size` field, minus one.
    #[must_use]
    pub const fn unit_size_precision_bytes_minus1(&self) -> u8 {
        self.unit_size_precision_bytes_minus1.get()
    }

    /// The `v3c_parameter_set` arrays, each a whole `v3c_unit`.
    #[must_use]
    pub fn parameter_sets(&self) -> &[Vec<u8>] {
        &self.parameter_sets
    }

    /// The setup unit arrays.
    #[must_use]
    pub fn arrays(&self) -> &[V3cSetupUnitArray] {
        &self.arrays
    }
}

fn read_length_prefixed(r: &mut Reader<'_>, what: &'static str) -> Result<Vec<u8>> {
    let len = usize::from(r.u16(what)?);
    Ok(r.bytes(len, what)?.to_vec())
}

fn write_length_prefixed(
    buf: &mut [u8],
    cursor: &mut usize,
    bytes: &[u8],
    what: &'static str,
) -> Result<()> {
    let len = fit_u16(bytes.len(), what)?;
    put(buf, cursor, &len.to_be_bytes());
    put(buf, cursor, bytes);
    Ok(())
}

impl<'a> ParsePrefix<'a> for V3cDecoderConfigurationRecord {
    type Error = Error;

    fn parse_prefix(bytes: &'a [u8]) -> Result<(Self, usize)> {
        let mut r = Reader::new(bytes);
        let counts = r.u8("V3CDecoderConfigurationRecord")?;
        let precision = counts >> PARAMETER_SET_COUNT_BITS;
        let set_count = counts & PARAMETER_SET_COUNT_MASK;
        let mut parameter_sets = Vec::new();
        for _ in 0..set_count {
            parameter_sets.push(read_length_prefixed(&mut r, "v3c_parameter_set")?);
        }
        let array_count = r.u8("num_of_setup_unit_arrays")?;
        let mut arrays = Vec::new();
        for _ in 0..array_count {
            let head = r.u8("V3C setup unit array")?;
            let nal_count = r.u8("num_nal_units")?;
            let mut setup_units = Vec::new();
            for _ in 0..nal_count {
                setup_units.push(read_length_prefixed(&mut r, "setup_unit")?);
            }
            arrays.push(V3cSetupUnitArray {
                array_completeness: head >> ARRAY_COMPLETENESS_SHIFT != 0,
                reserved: ReservedZero::from_bits(u64::from(head >> RESERVED_SHIFT)),
                nal_unit_type: FieldValue::from_bits(head),
                setup_units,
            });
        }
        Ok((
            Self {
                unit_size_precision_bytes_minus1: FieldValue::from_bits(precision),
                parameter_sets,
                arrays,
            },
            r.position(),
        ))
    }
}

impl<'a> Parse<'a> for V3cDecoderConfigurationRecord {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (record, used) = Self::parse_prefix(bytes)?;
        if used != bytes.len() {
            return Err(Error::InvalidInput(
                "V3CDecoderConfigurationRecord: bytes after the record",
            ));
        }
        Ok(record)
    }
}

impl Serialize for V3cDecoderConfigurationRecord {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        COUNTS_LEN
            + self
                .parameter_sets
                .iter()
                .map(|p| LENGTH_FIELD_LEN + p.len())
                .sum::<usize>()
            + ARRAY_COUNT_LEN
            + self
                .arrays
                .iter()
                .map(V3cSetupUnitArray::serialized_len)
                .sum::<usize>()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "V3cDecoderConfigurationRecord")?;
        let set_count = fit_bits(
            self.parameter_sets.len() as u64,
            PARAMETER_SET_COUNT_BITS,
            "num_of_v3c_parameter_sets",
        )? as u8;
        let array_count = fit_u8(self.arrays.len(), "num_of_setup_unit_arrays")?;
        let mut c = 0;
        let counts =
            (self.unit_size_precision_bytes_minus1.get() << PARAMETER_SET_COUNT_BITS) | set_count;
        put(buf, &mut c, &[counts]);
        for set in &self.parameter_sets {
            write_length_prefixed(buf, &mut c, set, "v3c_parameter_set_length")?;
        }
        put(buf, &mut c, &[array_count]);
        for array in &self.arrays {
            let nal_count = fit_u8(array.setup_units.len(), "num_nal_units")?;
            let head = (u8::from(array.array_completeness) << ARRAY_COMPLETENESS_SHIFT)
                | ((array.reserved.get() as u8) << RESERVED_SHIFT)
                | array.nal_unit_type.get();
            put(buf, &mut c, &[head, nal_count]);
            for unit in &array.setup_units {
                write_length_prefixed(buf, &mut c, unit, "setup_unit_length")?;
            }
        }
        Ok(c)
    }
}

/// `V3CConfigurationBox` (`v3cC`, clause 7.2.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct V3cConfigurationBox {
    flags: u32,
    v3c_config: V3cDecoderConfigurationRecord,
    trailing: Vec<u8>,
}

impl V3cConfigurationBox {
    /// A version 0 box holding `v3c_config`.
    #[must_use]
    pub fn new(v3c_config: V3cDecoderConfigurationRecord) -> Self {
        Self {
            flags: 0,
            v3c_config,
            trailing: Vec::new(),
        }
    }

    /// The full box `flags` (0 in the corrigendum), as read.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `v3c_config`, the record.
    #[must_use]
    pub const fn v3c_config(&self) -> &V3cDecoderConfigurationRecord {
        &self.v3c_config
    }

    /// Bytes after the record inside the box, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for V3cConfigurationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, body) = full_box_body(bytes, &V3CC, "v3cC")?;
        if version != VERSION_0 {
            return Err(Error::UnsupportedVersion(UnsupportedVersion::new(
                "v3cC",
                u32::from(version),
            )));
        }
        let (v3c_config, used) = V3cDecoderConfigurationRecord::parse_prefix(body)?;
        Ok(Self {
            flags,
            v3c_config,
            trailing: body[used..].to_vec(),
        })
    }
}

impl Serialize for V3cConfigurationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + self.v3c_config.serialized_len()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "V3cConfigurationBox")?;
        let mut c = write_full_box_header(buf, &V3CC, need, VERSION_0, self.flags, false)?;
        c += self.v3c_config.serialize_into(&mut buf[c..])?;
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    //! The vectors are derived by hand from the Cor 1 syntax (see the module
    //! doc): no captured V3C file exists, so nothing here is real-file
    //! validation, only symmetry and boundary behaviour against the transcribed
    //! layout.

    use super::*;
    use alloc::vec;

    const RECORD: [u8; 31] = [
        0x62, // precision_minus1 = 3, num_of_v3c_parameter_sets = 2
        0x00, 0x03, 0x10, 0x20, 0x30, // parameter set 0
        0x00, 0x02, 0xAA, 0xBB, // parameter set 1
        0x02, // num_of_setup_unit_arrays
        0xA4, 0x02, // complete, reserved 0, nal_unit_type 0x24, 2 units
        0x00, 0x02, 0x01, 0x02, //
        0x00, 0x03, 0x03, 0x04, 0x05, //
        0x25, 0x02, // incomplete, nal_unit_type 0x25, 2 units
        0x00, 0x01, 0x09, //
        0x00, 0x02, 0x0A, 0x0B,
    ];

    fn boxed(record: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(
            &((BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + record.len()) as u32).to_be_bytes(),
        );
        out.extend_from_slice(b"v3cC");
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(record);
        out
    }

    fn built() -> V3cDecoderConfigurationRecord {
        V3cDecoderConfigurationRecord::new(
            3,
            vec![vec![0x10, 0x20, 0x30], vec![0xAA, 0xBB]],
            vec![
                V3cSetupUnitArray::new(true, 0x24, vec![vec![1, 2], vec![3, 4, 5]]).unwrap(),
                V3cSetupUnitArray::new(false, 0x25, vec![vec![9], vec![0x0A, 0x0B]]).unwrap(),
            ],
        )
        .unwrap()
    }

    fn to_bytes<T: Serialize<Error = Error>>(v: &T) -> Vec<u8> {
        let mut out = vec![0u8; v.serialized_len()];
        assert_eq!(v.serialize_into(&mut out).unwrap(), out.len());
        out
    }

    #[test]
    fn record_parses_to_the_fields_and_reserializes_identically() {
        let r = V3cDecoderConfigurationRecord::parse(&RECORD).unwrap();
        assert_eq!(r.unit_size_precision_bytes_minus1(), 3);
        assert_eq!(
            r.parameter_sets(),
            [vec![0x10, 0x20, 0x30], vec![0xAA, 0xBB]]
        );
        assert_eq!(r.arrays().len(), 2);
        assert!(r.arrays()[0].array_completeness());
        assert_eq!(r.arrays()[0].nal_unit_type(), 0x24);
        assert_eq!(r.arrays()[0].setup_units(), [vec![1, 2], vec![3, 4, 5]]);
        assert!(!r.arrays()[1].array_completeness());
        assert_eq!(r.arrays()[1].nal_unit_type(), 0x25);
        assert_eq!(r.arrays()[1].setup_units(), [vec![9], vec![0x0A, 0x0B]]);
        assert_eq!(to_bytes(&r), RECORD);
    }

    #[test]
    fn built_record_serializes_to_the_vector_and_parses_back_equal() {
        let bytes = to_bytes(&built());
        assert_eq!(bytes, RECORD);
        assert_eq!(
            V3cDecoderConfigurationRecord::parse(&bytes).unwrap(),
            built()
        );
    }

    #[test]
    fn box_round_trips_both_ways() {
        let wire = boxed(&RECORD);
        let b = V3cConfigurationBox::parse(&wire).unwrap();
        assert_eq!(b.v3c_config(), &built());
        assert_eq!(b.flags(), 0);
        assert!(b.trailing().is_empty());
        assert_eq!(to_bytes(&b), wire);
        let fresh = V3cConfigurationBox::new(built());
        assert_eq!(to_bytes(&fresh), wire);
        assert_eq!(
            V3cConfigurationBox::parse(&to_bytes(&fresh)).unwrap(),
            fresh
        );
    }

    #[test]
    fn changing_one_field_changes_the_bytes() {
        let base = to_bytes(&built());

        let other_type = V3cDecoderConfigurationRecord::new(
            3,
            built().parameter_sets,
            vec![
                V3cSetupUnitArray::new(true, 0x26, vec![vec![1, 2], vec![3, 4, 5]]).unwrap(),
                built().arrays[1].clone(),
            ],
        )
        .unwrap();
        let bytes = to_bytes(&other_type);
        assert_eq!(bytes.len(), base.len());
        assert_ne!(bytes, base);
        assert_eq!(bytes[11], 0xA6);

        let longer_unit = V3cDecoderConfigurationRecord::new(
            3,
            vec![vec![0x10, 0x20, 0x30, 0x40], vec![0xAA, 0xBB]],
            built().arrays,
        )
        .unwrap();
        let bytes = to_bytes(&longer_unit);
        assert_eq!(bytes.len(), base.len() + 1);
        assert_eq!(&bytes[1..3], [0x00, 0x04]);
    }

    #[test]
    fn counts_and_lengths_follow_the_data_not_a_stored_value() {
        let empty = V3cDecoderConfigurationRecord::new(0, vec![], vec![]).unwrap();
        assert_eq!(to_bytes(&empty), [0x00, 0x00]);
        let one = V3cDecoderConfigurationRecord::new(
            0,
            vec![vec![7]],
            vec![V3cSetupUnitArray::new(false, 0, vec![vec![1]]).unwrap()],
        )
        .unwrap();
        assert_eq!(
            to_bytes(&one),
            [0x01, 0x00, 0x01, 0x07, 0x01, 0x00, 0x01, 0x00, 0x01, 0x01]
        );
    }

    #[test]
    fn every_strict_prefix_of_the_record_is_a_typed_short_read() {
        for cut in 0..RECORD.len() {
            assert!(
                matches!(
                    V3cDecoderConfigurationRecord::parse_prefix(&RECORD[..cut]),
                    Err(Error::BufferTooShort(_))
                ),
                "prefix {cut}"
            );
        }
        assert!(V3cDecoderConfigurationRecord::parse_prefix(&RECORD).is_ok());
    }

    #[test]
    fn a_truncated_box_is_an_error_not_a_panic() {
        let wire = boxed(&RECORD);
        for cut in 0..wire.len() {
            assert!(
                V3cConfigurationBox::parse(&wire[..cut]).is_err(),
                "cut {cut}"
            );
        }
    }

    #[test]
    fn record_parse_refuses_trailing_bytes_the_prefix_parser_reports() {
        let mut bytes = RECORD.to_vec();
        bytes.push(0xEE);
        assert!(V3cDecoderConfigurationRecord::parse(&bytes).is_err());
        let (_, used) = V3cDecoderConfigurationRecord::parse_prefix(&bytes).unwrap();
        assert_eq!(used, RECORD.len());
    }

    #[test]
    fn box_keeps_bytes_after_the_record() {
        let mut body = RECORD.to_vec();
        body.extend_from_slice(&[0xDE, 0xAD]);
        let wire = boxed(&body);
        let b = V3cConfigurationBox::parse(&wire).unwrap();
        assert_eq!(b.trailing(), [0xDE, 0xAD]);
        assert_eq!(to_bytes(&b), wire);
    }

    #[test]
    fn nonzero_box_version_is_refused() {
        let mut wire = boxed(&RECORD);
        wire[BOX_HEADER_MIN_SIZE] = 1;
        assert!(matches!(
            V3cConfigurationBox::parse(&wire),
            Err(Error::UnsupportedVersion(_))
        ));
    }

    #[test]
    fn nonzero_reserved_bit_is_written_back_as_read() {
        let mut record = RECORD;
        record[11] |= 0x40;
        let r = V3cDecoderConfigurationRecord::parse(&record).unwrap();
        assert_eq!(r.arrays()[0].nal_unit_type(), 0x24);
        assert_eq!(to_bytes(&r), record);
    }

    #[test]
    fn out_of_range_fields_are_refused_not_masked() {
        assert!(matches!(
            V3cDecoderConfigurationRecord::new(8, vec![], vec![]),
            Err(Error::FieldOverflow(_))
        ));
        assert!(matches!(
            V3cSetupUnitArray::new(false, 64, vec![]),
            Err(Error::FieldOverflow(_))
        ));
        let too_many_sets =
            V3cDecoderConfigurationRecord::new(0, vec![vec![1]; 32], vec![]).unwrap();
        assert!(matches!(
            too_many_sets.serialize_into(&mut vec![0u8; too_many_sets.serialized_len()]),
            Err(Error::FieldOverflow(_))
        ));
        let too_long =
            V3cDecoderConfigurationRecord::new(0, vec![vec![0; 65_536]], vec![]).unwrap();
        assert!(matches!(
            too_long.serialize_into(&mut vec![0u8; too_long.serialized_len()]),
            Err(Error::FieldOverflow(_))
        ));
        let many_units = V3cDecoderConfigurationRecord::new(
            0,
            vec![],
            vec![V3cSetupUnitArray::new(false, 0, vec![vec![1]; 256]).unwrap()],
        )
        .unwrap();
        assert!(matches!(
            many_units.serialize_into(&mut vec![0u8; many_units.serialized_len()]),
            Err(Error::FieldOverflow(_))
        ));
    }
}
