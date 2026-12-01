//! Cable Delivery System Descriptor — ETSI EN 300 468 §6.2.13.1 (tag 0x44).
//!
//! Carried inside NIT transport_stream_loop second descriptor loop for
//! DVB-C transponders.

use super::descriptor_body;
use crate::error::{Error, Result};
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for cable_delivery_system_descriptor.
pub const TAG: u8 = 0x44;
const HEADER_LEN: usize = 2;
const BODY_LEN: u8 = 11;
/// Hz/symbols per unit of the BCD frequency and symbol-rate fields.
const BCD_UNIT: u64 = 100;
/// BCD digits in the 32-bit `frequency` field.
const FREQUENCY_BCD_DIGITS: u8 = 8;
/// BCD digits in the 28-bit `symbol_rate` field.
const SYMBOL_RATE_BCD_DIGITS: u8 = 7;
/// Offset of `frequency` in the descriptor body.
const FREQUENCY_BCD_OFFSET: usize = 0;
/// Width of the BCD `frequency` field, bytes.
const FREQUENCY_BCD_LEN: usize = core::mem::size_of::<u32>();
/// Offset of the reserved/fec_outer word in the descriptor body.
const RESERVED_FU_OFFSET: usize = FREQUENCY_BCD_LEN;
/// Offset of `modulation` in the descriptor body.
const MODULATION_OFFSET: usize = RESERVED_FU_OFFSET + core::mem::size_of::<u16>();
/// Offset of the first byte of the BCD `symbol_rate` field.
const SYMBOL_RATE_BCD_OFFSET: usize = MODULATION_OFFSET + 1;
/// Bytes of the BCD `symbol_rate` field that precede `fec_inner`.
const SYMBOL_RATE_BCD_BYTES: usize = 3;
/// Offset of `fec_inner` in the descriptor body.
const FEC_INNER_OFFSET: usize = SYMBOL_RATE_BCD_OFFSET + SYMBOL_RATE_BCD_BYTES;
/// Shift of the reserved bits within the reserved/fec_outer word.
const RESERVED_FU_SHIFT: u16 = 4;
/// Mask of `fec_outer` within its word.
const FEC_OUTER_MASK: u8 = 0x0F;
/// Shift of the `symbol_rate` low nibble in the packed 28-bit field.
const SYMBOL_RATE_LOW_NIBBLE_SHIFT: u32 = 4;
/// Mask of the `symbol_rate` low nibble.
const SYMBOL_RATE_LOW_NIBBLE_MASK: u32 = 0x0F;
/// Mask of the 28-bit BCD `symbol_rate` field.
const SYMBOL_RATE_MASK: u32 = 0x0FFF_FFFF;

/// Width of `reserved_future_use` (12 bits, top of body bytes 4-5).
pub const RESERVED_FU_BITS: u32 = 12;

/// Spec default of the 12-bit `reserved_future_use` ahead of `FEC_outer`:
/// all ones (EN 300 468 Table 33, V1.3.1-V1.20.1, audit §6.1 class A).
pub const RESERVED_FUTURE_USE_DEFAULT: ReservedOnes<RESERVED_FU_BITS> =
    ReservedOnes::<RESERVED_FU_BITS>::FILL;

/// FEC outer coding scheme — ETSI EN 300 468 Table 34.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum FecOuter {
    /// Not defined.
    NotDefined,
    /// No outer FEC coding.
    NoOuterFec,
    /// Reed-Solomon (204, 188).
    ReedSolomon204_188,
    /// Reserved / future use.
    Reserved(u8),
}

impl FecOuter {
    /// Human-readable spec label (ETSI EN 300 468 Table 34).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::NotDefined => "not defined",
            Self::NoOuterFec => "no outer FEC coding",
            Self::ReedSolomon204_188 => "Reed-Solomon (204, 188)",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(FecOuter, Reserved);

/// Modulation scheme — ETSI EN 300 468 Table 35.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Modulation {
    /// Not defined.
    NotDefined,
    /// 16-QAM.
    Qam16,
    /// 32-QAM.
    Qam32,
    /// 64-QAM.
    Qam64,
    /// 128-QAM.
    Qam128,
    /// 256-QAM.
    Qam256,
    /// Reserved / future use.
    Reserved(u8),
}

impl Modulation {
    /// Human-readable spec label (ETSI EN 300 468 Table 35).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::NotDefined => "not defined",
            Self::Qam16 => "16-QAM",
            Self::Qam32 => "32-QAM",
            Self::Qam64 => "64-QAM",
            Self::Qam128 => "128-QAM",
            Self::Qam256 => "256-QAM",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(Modulation, Reserved);

/// FEC inner convolutional code rate — ETSI EN 300 468 Table 36.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum FecInner {
    /// Not defined.
    NotDefined,
    /// Code rate 1/2.
    Rate1_2,
    /// Code rate 2/3.
    Rate2_3,
    /// Code rate 3/4.
    Rate3_4,
    /// Code rate 5/6.
    Rate5_6,
    /// Code rate 7/8.
    Rate7_8,
    /// Code rate 8/9.
    Rate8_9,
    /// Code rate 3/5.
    Rate3_5,
    /// Code rate 4/5.
    Rate4_5,
    /// Code rate 9/10.
    Rate9_10,
    /// No convolutional coding.
    NoConvCoding,
    /// Reserved / future use.
    Reserved(u8),
}

impl FecInner {
    /// Every 4-bit value maps to a variant (lossless).
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x00 => FecInner::NotDefined,
            0x01 => FecInner::Rate1_2,
            0x02 => FecInner::Rate2_3,
            0x03 => FecInner::Rate3_4,
            0x04 => FecInner::Rate5_6,
            0x05 => FecInner::Rate7_8,
            0x06 => FecInner::Rate8_9,
            0x07 => FecInner::Rate3_5,
            0x08 => FecInner::Rate4_5,
            0x09 => FecInner::Rate9_10,
            0x0F => FecInner::NoConvCoding,
            other => FecInner::Reserved(other),
        }
    }

    /// Inverse of `from_u8`; `FecInner::Reserved(v)` emits `v`.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            FecInner::NotDefined => 0x00,
            FecInner::Rate1_2 => 0x01,
            FecInner::Rate2_3 => 0x02,
            FecInner::Rate3_4 => 0x03,
            FecInner::Rate5_6 => 0x04,
            FecInner::Rate7_8 => 0x05,
            FecInner::Rate8_9 => 0x06,
            FecInner::Rate3_5 => 0x07,
            FecInner::Rate4_5 => 0x08,
            FecInner::Rate9_10 => 0x09,
            FecInner::NoConvCoding => 0x0F,
            FecInner::Reserved(v) => v,
        }
    }

    /// Human-readable name per Table 36.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            FecInner::NotDefined => "not defined",
            FecInner::Rate1_2 => "1/2",
            FecInner::Rate2_3 => "2/3",
            FecInner::Rate3_4 => "3/4",
            FecInner::Rate5_6 => "5/6",
            FecInner::Rate7_8 => "7/8",
            FecInner::Rate8_9 => "8/9",
            FecInner::Rate3_5 => "3/5",
            FecInner::Rate4_5 => "4/5",
            FecInner::Rate9_10 => "9/10",
            FecInner::NoConvCoding => "no convolutional coding",
            FecInner::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(FecInner, Reserved);

/// Cable Delivery System Descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CableDeliverySystemDescriptor {
    /// 32-bit BCD frequency in 100 kHz (e.g. 0x03460000 = 346.0000 MHz).
    pub frequency_bcd: u32,
    /// `reserved_future_use(12)` ahead of `FEC_outer` (12 bits, right-aligned).
    /// Captured on parse and re-emitted verbatim;
    /// [`CableDeliverySystemDescriptor::new`] defaults to
    /// [`RESERVED_FUTURE_USE_DEFAULT`] (`0xFFF`).
    pub reserved_future_use: ReservedOnes<RESERVED_FU_BITS>,
    /// FEC outer coding scheme.
    pub fec_outer: FecOuter,
    /// Modulation scheme.
    pub modulation: Modulation,
    /// 28-bit BCD symbol rate in Msym/s (value stored in low 28 bits of u32).
    pub symbol_rate_bcd: u32,
    /// FEC inner code rate.
    pub fec_inner: FecInner,
}

impl CableDeliverySystemDescriptor {
    /// Build a descriptor with the spec-default reserved bits.
    #[must_use]
    pub const fn new(
        frequency_bcd: u32,
        fec_outer: FecOuter,
        modulation: Modulation,
        symbol_rate_bcd: u32,
        fec_inner: FecInner,
    ) -> Self {
        Self {
            frequency_bcd,
            reserved_future_use: RESERVED_FUTURE_USE_DEFAULT,
            fec_outer,
            modulation,
            symbol_rate_bcd,
            fec_inner,
        }
    }

    /// Decode the 32-bit BCD `frequency` to Hz (100 Hz field resolution).
    /// `None` if the BCD nibbles are out of range.
    ///
    /// e.g. `0x0346_0000` → `346_000_000` Hz (346.0000 MHz).
    #[must_use]
    pub fn frequency_hz(&self) -> Option<u64> {
        broadcast_common::bcd::bcd_to_decimal(u64::from(self.frequency_bcd), FREQUENCY_BCD_DIGITS)
            .map(|v| v * BCD_UNIT)
    }

    /// Set `frequency` from Hz, encoding to the 8-digit BCD field at the field's
    /// 100 Hz resolution (finer precision is truncated).
    ///
    /// # Errors
    /// [`ValueOutOfRange`](crate::Error::ValueOutOfRange) on overflow of
    /// the 8-digit BCD field.
    pub fn set_frequency_hz(&mut self, hz: u64) -> crate::Result<()> {
        self.frequency_bcd = super::encode_bcd_field(
            hz / BCD_UNIT,
            FREQUENCY_BCD_DIGITS,
            "CableDeliverySystemDescriptor::frequency",
        )? as u32;
        Ok(())
    }

    /// Decode the 28-bit BCD `symbol_rate` to symbols/second (100 sym/s
    /// resolution). `None` if the BCD nibbles are out of range.
    #[must_use]
    pub fn symbol_rate_sps(&self) -> Option<u64> {
        broadcast_common::bcd::bcd_to_decimal(
            u64::from(self.symbol_rate_bcd),
            SYMBOL_RATE_BCD_DIGITS,
        )
        .map(|v| v * BCD_UNIT)
    }

    /// Set `symbol_rate` from symbols/second (100 sym/s field resolution).
    ///
    /// # Errors
    /// [`ValueOutOfRange`](crate::Error::ValueOutOfRange) on overflow of
    /// the 7-digit BCD field.
    pub fn set_symbol_rate_sps(&mut self, sps: u64) -> crate::Result<()> {
        self.symbol_rate_bcd = super::encode_bcd_field(
            sps / BCD_UNIT,
            SYMBOL_RATE_BCD_DIGITS,
            "CableDeliverySystemDescriptor::symbol_rate",
        )? as u32;
        Ok(())
    }
}

fn parse_fec_outer(raw: u8) -> FecOuter {
    match raw {
        0x00 => FecOuter::NotDefined,
        0x01 => FecOuter::NoOuterFec,
        0x02 => FecOuter::ReedSolomon204_188,
        other => FecOuter::Reserved(other),
    }
}

fn parse_modulation(raw: u8) -> Modulation {
    match raw {
        0x00 => Modulation::NotDefined,
        0x01 => Modulation::Qam16,
        0x02 => Modulation::Qam32,
        0x03 => Modulation::Qam64,
        0x04 => Modulation::Qam128,
        0x05 => Modulation::Qam256,
        other => Modulation::Reserved(other),
    }
}

fn parse_fec_inner(raw: u8) -> FecInner {
    FecInner::from_u8(raw)
}

fn serialize_fec_outer(fec: FecOuter) -> u8 {
    match fec {
        FecOuter::NotDefined => 0x00,
        FecOuter::NoOuterFec => 0x01,
        FecOuter::ReedSolomon204_188 => 0x02,
        FecOuter::Reserved(v) => v,
    }
}

fn serialize_modulation(m: Modulation) -> u8 {
    match m {
        Modulation::NotDefined => 0x00,
        Modulation::Qam16 => 0x01,
        Modulation::Qam32 => 0x02,
        Modulation::Qam64 => 0x03,
        Modulation::Qam128 => 0x04,
        Modulation::Qam256 => 0x05,
        Modulation::Reserved(v) => v,
    }
}

fn serialize_fec_inner(fec: FecInner) -> Result<u8> {
    // `Reserved(v)` carries a raw byte; the wire field is 4 bits, so mask at
    // the shift — a value like 0x3F must not bleed into
    // `symbol_rate_bcd`'s low nibble (r03-W2).
    Ok(broadcast_core::len::fit_mask(
        fec.to_u8(),
        FEC_INNER_MASK,
        "fec_inner",
    )?)
}

/// The 4-bit `fec_inner` field mask (ISO/IEC 13818-1 Table 2-39, low nibble
/// of byte 12); also bounds what `FecInner::Reserved(v)` may emit without
/// bleeding into `symbol_rate_bcd`'s low nibble.
const FEC_INNER_MASK: u8 = 0x0F;

impl<'a> Parse<'a> for CableDeliverySystemDescriptor {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "CableDeliverySystemDescriptor",
            "unexpected tag for cable_delivery_system_descriptor",
        )?;
        if body.len() != BODY_LEN as usize {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "body length must equal 11",
            });
        }

        let (hdr, _) =
            body.split_first_chunk::<{ BODY_LEN as usize }>()
                .ok_or(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "body length must equal 11",
                })?;

        let mut frequency_bytes = [0u8; FREQUENCY_BCD_LEN];
        frequency_bytes.copy_from_slice(&hdr[FREQUENCY_BCD_OFFSET..RESERVED_FU_OFFSET]);
        let frequency_bcd = u32::from_be_bytes(frequency_bytes);

        let bytes_4_5 = crate::wire::be_u16(hdr, RESERVED_FU_OFFSET, "reserved_future_use")?;
        let reserved_future_use =
            ReservedOnes::from_bits(u64::from(bytes_4_5 >> RESERVED_FU_SHIFT));
        let fec_outer_raw = (bytes_4_5 & u16::from(FEC_OUTER_MASK)) as u8;

        let modulation_byte = hdr[MODULATION_OFFSET];

        let mut spec_bytes = [0u8; FREQUENCY_BCD_LEN];
        spec_bytes[1..].copy_from_slice(&hdr[SYMBOL_RATE_BCD_OFFSET..FEC_INNER_OFFSET]);
        let spec_value = u32::from_be_bytes(spec_bytes);
        let symbol_rate_bcd = (spec_value << SYMBOL_RATE_LOW_NIBBLE_SHIFT)
            | u32::from((hdr[FEC_INNER_OFFSET] >> SYMBOL_RATE_LOW_NIBBLE_SHIFT) & FEC_INNER_MASK);

        let fec_inner_raw = hdr[FEC_INNER_OFFSET] & FEC_INNER_MASK;

        Ok(Self {
            frequency_bcd,
            reserved_future_use,
            fec_outer: parse_fec_outer(fec_outer_raw),
            modulation: parse_modulation(modulation_byte),
            symbol_rate_bcd,
            fec_inner: parse_fec_inner(fec_inner_raw),
        })
    }
}

impl Serialize for CableDeliverySystemDescriptor {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + BODY_LEN as usize
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "CableDeliverySystemDescriptor")?;

        buf[0] = TAG;
        buf[1] = BODY_LEN;

        buf[HEADER_LEN..HEADER_LEN + FREQUENCY_BCD_LEN]
            .copy_from_slice(&self.frequency_bcd.to_be_bytes());

        let reserved_fu = (self.reserved_future_use.get() as u16) << RESERVED_FU_SHIFT;
        let fec_outer_byte = reserved_fu
            | (broadcast_core::len::fit_mask(
                serialize_fec_outer(self.fec_outer),
                FEC_OUTER_MASK,
                "fec_outer",
            )? as u16);
        let [fu_hi, fec_lo] = fec_outer_byte.to_be_bytes();
        buf[HEADER_LEN + RESERVED_FU_OFFSET] = fu_hi;
        buf[HEADER_LEN + RESERVED_FU_OFFSET + 1] = fec_lo;

        buf[HEADER_LEN + MODULATION_OFFSET] = serialize_modulation(self.modulation);

        let symbol_rate =
            broadcast_core::len::fit_mask(self.symbol_rate_bcd, SYMBOL_RATE_MASK, "symbol_rate")?;
        let spec_value = symbol_rate >> SYMBOL_RATE_LOW_NIBBLE_SHIFT;
        let spec_bytes = spec_value.to_be_bytes();
        buf[HEADER_LEN + SYMBOL_RATE_BCD_OFFSET..HEADER_LEN + FEC_INNER_OFFSET]
            .copy_from_slice(&spec_bytes[FREQUENCY_BCD_LEN - SYMBOL_RATE_BCD_BYTES..]);

        buf[HEADER_LEN + FEC_INNER_OFFSET] = (((symbol_rate & SYMBOL_RATE_LOW_NIBBLE_MASK) as u8)
            << SYMBOL_RATE_LOW_NIBBLE_SHIFT)
            | serialize_fec_inner(self.fec_inner)?;

        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for CableDeliverySystemDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "CABLE_DELIVERY_SYSTEM";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    #[test]
    fn fec_inner_from_u8_to_u8_roundtrip() {
        for b in 0..=0xFFu8 {
            assert_eq!(
                FecInner::from_u8(b).to_u8(),
                b,
                "round-trip fail for {b:#04x}"
            );
        }
    }

    #[test]
    fn parse_extracts_frequency_bcd() {
        let raw: [u8; 13] = [
            TAG, BODY_LEN, 0x03, 0x46, 0x00, 0x00, 0xFF, 0xF1, 0x05, 0x00, 0x00, 0x00, 0x03,
        ];
        let d = CableDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.frequency_bcd, 0x03460000);
    }

    #[test]
    fn parse_extracts_modulation_qam256() {
        let raw: [u8; 13] = [
            TAG, BODY_LEN, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xF0, 0x05, 0x00, 0x00, 0x00, 0x00,
        ];
        let d = CableDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.modulation, Modulation::Qam256);
    }

    #[test]
    fn parse_extracts_fec_outer_reed_solomon() {
        let raw: [u8; 13] = [
            TAG, BODY_LEN, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xF2, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let d = CableDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.fec_outer, FecOuter::ReedSolomon204_188);
    }

    #[test]
    fn parse_extracts_fec_inner_rate_3_4() {
        let raw: [u8; 13] = [
            TAG, BODY_LEN, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xF0, 0x00, 0x00, 0x00, 0x00, 0x03,
        ];
        let d = CableDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.fec_inner, FecInner::Rate3_4);
    }

    #[test]
    fn parse_extracts_symbol_rate_bcd() {
        let raw: [u8; 13] = [
            TAG, BODY_LEN, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xF0, 0x00, 0x06, 0x87, 0x50, 0x00,
        ];
        let d = CableDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.symbol_rate_bcd, 0x0687500);
    }

    #[test]
    fn parse_preserves_reserved_modulation_in_reserved_variant() {
        let raw: [u8; 13] = [
            TAG, BODY_LEN, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xF0, 0x0A, 0x00, 0x00, 0x00, 0x00,
        ];
        let d = CableDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.modulation, Modulation::Reserved(0x0A));
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let raw: [u8; 13] = [
            0x5B, BODY_LEN, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xF0, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert!(matches!(
            CableDeliverySystemDescriptor::parse(&raw).unwrap_err(),
            Error::InvalidDescriptor { tag: 0x5B, .. }
        ));
    }

    #[test]
    fn parse_rejects_wrong_length() {
        // Declared length (12) exceeds available bytes → descriptor_body floors first.
        let raw: [u8; 13] = [
            TAG, 12, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xF0, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let err = CableDeliverySystemDescriptor::parse(&raw).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));

        // Declared length fits the buffer but is not 11 → the body-length check bites.
        let raw: [u8; 12] = [TAG, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let err = CableDeliverySystemDescriptor::parse(&raw).unwrap_err();
        assert!(matches!(
            err,
            Error::InvalidDescriptor {
                tag: TAG,
                reason: "body length must equal 11"
            }
        ));
    }

    #[test]
    fn serialize_round_trip() {
        let d = CableDeliverySystemDescriptor::new(
            0x03460000,
            FecOuter::ReedSolomon204_188,
            Modulation::Qam256,
            0x0687500,
            FecInner::Rate3_4,
        );
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let parsed = CableDeliverySystemDescriptor::parse(&buf).unwrap();
        assert_eq!(parsed, d);
    }

    #[test]
    fn enum_round_trip_covers_every_defined_variant() {
        for fec_outer in [
            FecOuter::NotDefined,
            FecOuter::NoOuterFec,
            FecOuter::ReedSolomon204_188,
        ] {
            let v = serialize_fec_outer(fec_outer);
            assert_eq!(parse_fec_outer(v), fec_outer);
        }

        for mod_ in [
            Modulation::NotDefined,
            Modulation::Qam16,
            Modulation::Qam32,
            Modulation::Qam64,
            Modulation::Qam128,
            Modulation::Qam256,
        ] {
            let v = serialize_modulation(mod_);
            assert_eq!(parse_modulation(v), mod_);
        }

        for fec_inner in [
            FecInner::NotDefined,
            FecInner::Rate1_2,
            FecInner::Rate2_3,
            FecInner::Rate3_4,
            FecInner::Rate5_6,
            FecInner::Rate7_8,
            FecInner::Rate8_9,
            FecInner::Rate3_5,
            FecInner::Rate4_5,
            FecInner::Rate9_10,
            FecInner::NoConvCoding,
        ] {
            let v = serialize_fec_inner(fec_inner).unwrap();
            assert_eq!(parse_fec_inner(v), fec_inner);
        }
    }
    #[test]
    fn wide_reserved_fec_inner_does_not_bleed_into_symbol_rate() {
        // `FecInner::Reserved` stores a raw `u8` but the wire field is the low
        // nibble of the last body byte; pre-fix the high nibble of e.g. 0x3F
        // bled into `symbol_rate_bcd`'s low nibble (r03-W2).
        // Superseded by the checked-serializer rule (#1129 class): a payload
        // wider than the 4-bit field is now an error, never masked (r03-W2
        // masked it so it could not bleed; erroring cannot bleed either).
        let wide = CableDeliverySystemDescriptor::new(
            0x0001_2345,
            FecOuter::NoOuterFec,
            Modulation::Qam256,
            0x0069_0000,
            FecInner::Reserved(0x3E),
        );
        let mut buf = vec![0u8; wide.serialized_len()];
        assert!(matches!(
            wide.serialize_into(&mut buf),
            Err(Error::FieldOverflow(_))
        ));
        // The widest in-range payload round-trips and stays in its nibble.
        let d = CableDeliverySystemDescriptor::new(
            0x0001_2345,
            FecOuter::NoOuterFec,
            Modulation::Qam256,
            0x0069_0000,
            FecInner::Reserved(0x0E),
        );
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf[buf.len() - 1], 0x0E);
        let parsed = CableDeliverySystemDescriptor::parse(&buf).unwrap();
        assert_eq!(parsed.symbol_rate_bcd, d.symbol_rate_bcd);
        assert_eq!(parsed.fec_inner, FecInner::Reserved(0x0E));
    }

    /// `reserved_future_use(12)` of every shape (all-zeros, all-ones, mixed,
    /// each single bit) re-serializes byte-identically; real senders write
    /// non-`0xFFF` here, the spec value is all ones.
    #[test]
    fn reserved_future_use_preserved() {
        let mut values: Vec<u16> = vec![0x000, 0xFFF, 0xAAA, 0x555, 0x123];
        values.extend((0..12).map(|b| 1u16 << b));
        for r in values {
            let w = (r << 4) | 0x0002;
            let raw: [u8; 13] = [
                TAG,
                BODY_LEN,
                0x03,
                0x46,
                0x00,
                0x00,
                (w >> 8) as u8,
                w as u8,
                0x05,
                0x06,
                0x87,
                0x50,
                0x03,
            ];
            let d = CableDeliverySystemDescriptor::parse(&raw).unwrap();
            assert_eq!(d.reserved_future_use.get(), u64::from(r));
            assert_eq!(d.fec_outer, FecOuter::ReedSolomon204_188);
            let mut buf = vec![0u8; d.serialized_len()];
            d.serialize_into(&mut buf).unwrap();
            assert_eq!(buf, raw, "reserved_future_use {r:#05x}");
        }
    }

    /// `new()` carries the spec value (all ones) in the 12-bit region.
    #[test]
    fn default_reserved_is_spec_value() {
        let d = CableDeliverySystemDescriptor::new(
            0x03460000,
            FecOuter::NoOuterFec,
            Modulation::Qam64,
            0x0687500,
            FecInner::Rate3_4,
        );
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(&buf[6..8], &[0xFF, 0xF1]);
    }

    #[test]
    fn symbol_rate_sps_uses_the_100_sym_per_s_field_resolution() {
        let mut d = CableDeliverySystemDescriptor::new(
            0x03460000,
            FecOuter::NoOuterFec,
            Modulation::Qam64,
            0,
            FecInner::Rate3_4,
        );
        d.set_symbol_rate_sps(6_875_000).unwrap();
        assert_eq!(d.symbol_rate_bcd, 0x0068750);
        assert_eq!(d.symbol_rate_sps(), Some(6_875_000));
        assert!(matches!(
            d.set_symbol_rate_sps(100_000_000_000),
            Err(Error::ValueOutOfRange { .. })
        ));
    }

    #[test]
    fn symbol_rate_sps_rejects_non_decimal_bcd_nibbles() {
        let d = CableDeliverySystemDescriptor::new(
            0,
            FecOuter::NotDefined,
            Modulation::NotDefined,
            0x000_00AA,
            FecInner::NotDefined,
        );
        assert_eq!(d.symbol_rate_sps(), None);
    }
}
