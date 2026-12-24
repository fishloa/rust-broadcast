//! NPT Reference Descriptor — ISO/IEC 13818-6 stream descriptor (tag 0x17),
//! the relation between Normal Play Time and the System Time Clock.
//!
//! ISO/IEC 13818-6 is not held. The layout rests on two agreeing sources: the
//! ARIB STD-B24 v6.2 vol. 3 Table 7-2
//! (`private/specs-verified/arib/dsm-cc/std-b24-v6.2-vol3-6.5-7-event-message.md`)
//! and the BSD-2-Clause TSDuck source at commit `9b064e6a`
//! (`private/specs/tsduck-dsmcc/tsNPTReferenceDescriptor.cpp`); semantics and
//! value ranges from ETSI TS 102 727 V1.1.1 B.2.4.2.1 / B.2.4.2.4
//! (`private/specs-verified/dvb/dvb-si/ts-102-727-b.2.4-stream-descriptors.md`).
//! No capture carries one; the fixture is built with `tstabcomp`
//! (`fixtures/si/dsmcc-stream/PROVENANCE.md`). Evidence note:
//! `private/specs-verified/dvb/dvb-si/dsm-cc-stream-descriptors-evidence.md`.
//!
//! Signedness: ARIB types `NPT_Reference`, `scaleNumerator` and
//! `scaleDenominator` as `tcimsbf`, TS 102 727 calls 13818-6 ambiguous
//! (`tcimsbf` or `uimsbf`) and restricts use to `0..=0xFFFFFFFF` for the NPT
//! and `0..=0x7FFF` for the denominator, where both readings agree. The fields
//! therefore hold the unsigned wire bit pattern, so every value round-trips,
//! and `*_signed` accessors give the two's-complement reading.

use crate::bit_io::{BitReader, BitWriter, impl_h222_descriptor, sign_extend};
use crate::error::Result;
use broadcast_core::reserved::ReservedOnes;

/// Descriptor tag for NPTReferenceDescriptor.
pub const TAG: u8 = 0x17;
/// Width of `dsm_contentId`.
pub const CONTENT_ID_BITS: usize = 7;
/// Width of `STC_Reference` and `NPT_Reference`.
pub const CLOCK_BITS: usize = 33;
/// Width of the `reserved` run before `STC_Reference`.
pub const RESERVED_BEFORE_STC_BITS: u32 = 7;
/// Width of the `reserved` run before `NPT_Reference`.
pub const RESERVED_BEFORE_NPT_BITS: u32 = 31;
/// Width of `scaleNumerator` and `scaleDenominator`.
pub const SCALE_BITS: usize = 16;
/// Largest `dsm_contentId`.
pub const CONTENT_ID_MAX: u8 = 0x7F;

/// NPT Reference Descriptor (tag 0x17).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct NptReferenceDescriptor {
    /// `postDiscontinuityIndicator`: valid at the next time base discontinuity.
    pub post_discontinuity: bool,
    /// `dsm_contentId` (7 bits): the NPT time base this descriptor describes.
    pub content_id: u8,
    /// `STC_Reference` (33 bits): the STC, in 90 kHz units, at `npt_reference`.
    pub stc_reference: u64,
    /// `NPT_Reference` (33 bits), as the unsigned wire bit pattern.
    pub npt_reference: u64,
    /// `scaleNumerator`, as the unsigned wire bit pattern.
    pub scale_numerator: u16,
    /// `scaleDenominator`, as the unsigned wire bit pattern.
    pub scale_denominator: u16,
    /// `reserved(7)` before `STC_Reference`, kept as read.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_before_stc: ReservedOnes<RESERVED_BEFORE_STC_BITS>,
    /// `reserved(31)` before `NPT_Reference`, kept as read.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_before_npt: ReservedOnes<RESERVED_BEFORE_NPT_BITS>,
}

impl NptReferenceDescriptor {
    /// Build a descriptor with the spec `reserved` fill (all ones).
    #[must_use]
    pub const fn new(
        post_discontinuity: bool,
        content_id: u8,
        stc_reference: u64,
        npt_reference: u64,
        scale_numerator: u16,
        scale_denominator: u16,
    ) -> Self {
        Self {
            post_discontinuity,
            content_id,
            stc_reference,
            npt_reference,
            scale_numerator,
            scale_denominator,
            reserved_before_stc: ReservedOnes::FILL,
            reserved_before_npt: ReservedOnes::FILL,
        }
    }

    /// `NPT_Reference` read as a 33-bit two's-complement value.
    #[must_use]
    pub fn npt_reference_signed(&self) -> i64 {
        sign_extend(self.npt_reference, CLOCK_BITS)
    }

    /// `scaleNumerator` read as a 16-bit two's-complement value.
    #[must_use]
    pub fn scale_numerator_signed(&self) -> i16 {
        i16::from_be_bytes(self.scale_numerator.to_be_bytes())
    }

    /// `scaleDenominator` read as a 16-bit two's-complement value.
    #[must_use]
    pub fn scale_denominator_signed(&self) -> i16 {
        i16::from_be_bytes(self.scale_denominator.to_be_bytes())
    }

    pub(super) fn parse_body(body: &[u8]) -> Result<Self> {
        let mut r = BitReader::new(body, "NptReferenceDescriptor");
        let post_discontinuity = r.flag()?;
        let content_id = r.u8(CONTENT_ID_BITS)?;
        let reserved_before_stc = ReservedOnes::from_bits(r.bits64(RESERVED_BEFORE_STC_BITS)?);
        let stc_reference = r.bits64(CLOCK_BITS)?;
        let reserved_before_npt = ReservedOnes::from_bits(r.bits64(RESERVED_BEFORE_NPT_BITS)?);
        let npt_reference = r.bits64(CLOCK_BITS)?;
        let scale_numerator = r.u16(SCALE_BITS)?;
        let scale_denominator = r.u16(SCALE_BITS)?;
        if r.remaining_bits() != 0 {
            return Err(crate::bit_io::invalid(
                TAG,
                "NPT_reference_descriptor body must be 18 bytes",
            ));
        }
        Ok(Self {
            post_discontinuity,
            content_id,
            stc_reference,
            npt_reference,
            scale_numerator,
            scale_denominator,
            reserved_before_stc,
            reserved_before_npt,
        })
    }

    pub(super) fn write_body(&self) -> Result<alloc::vec::Vec<u8>> {
        let mut w = BitWriter::new();
        w.flag(self.post_discontinuity, "postDiscontinuityIndicator")?;
        w.put(u64::from(self.content_id), CONTENT_ID_BITS, "dsm_contentId")?;
        w.put(
            self.reserved_before_stc.get(),
            RESERVED_BEFORE_STC_BITS as usize,
            "reserved",
        )?;
        w.put(self.stc_reference, CLOCK_BITS, "STC_Reference")?;
        w.put(
            self.reserved_before_npt.get(),
            RESERVED_BEFORE_NPT_BITS as usize,
            "reserved",
        )?;
        w.put(self.npt_reference, CLOCK_BITS, "NPT_Reference")?;
        w.put(
            u64::from(self.scale_numerator),
            SCALE_BITS,
            "scaleNumerator",
        )?;
        w.put(
            u64::from(self.scale_denominator),
            SCALE_BITS,
            "scaleDenominator",
        )?;
        Ok(w.into_vec())
    }
}

impl_h222_descriptor!(
    NptReferenceDescriptor,
    TAG,
    "NptReferenceDescriptor",
    "NPT_REFERENCE"
);

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use broadcast_core::{Parse, Serialize};

    fn sample() -> NptReferenceDescriptor {
        NptReferenceDescriptor::new(true, 0x2A, 0x1_2345_6789, 0x0_8765_4321, 0x0102, 0x0304)
    }

    fn bytes_of(d: &NptReferenceDescriptor) -> alloc::vec::Vec<u8> {
        let mut b = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut b).unwrap();
        b
    }

    const WIRE: [u8; 20] = [
        0x17, 0x12, 0xAA, 0xFF, 0x23, 0x45, 0x67, 0x89, 0xFF, 0xFF, 0xFF, 0xFE, 0x87, 0x65, 0x43,
        0x21, 0x01, 0x02, 0x03, 0x04,
    ];

    #[test]
    fn layout_round_trip_and_values() {
        assert_eq!(bytes_of(&sample()), WIRE);
        let d = NptReferenceDescriptor::parse(&WIRE).unwrap();
        assert_eq!(d, sample());
        assert_eq!(bytes_of(&d), WIRE);
    }

    #[test]
    fn nonstandard_reserved_bits_round_trip() {
        let mut wire = WIRE;
        wire[3] &= 0x81;
        wire[8] = 0;
        let d = NptReferenceDescriptor::parse(&wire).unwrap();
        assert_eq!(bytes_of(&d), wire);
    }

    #[test]
    fn every_field_changes_the_bytes() {
        let base = bytes_of(&sample());
        let mutations: [fn(&mut NptReferenceDescriptor); 8] = [
            |d| d.post_discontinuity = false,
            |d| d.content_id ^= 1,
            |d| d.stc_reference ^= 1,
            |d| d.npt_reference ^= 1,
            |d| d.scale_numerator ^= 1,
            |d| d.scale_denominator ^= 1,
            |d| d.reserved_before_stc = ReservedOnes::from_bits(0),
            |d| d.reserved_before_npt = ReservedOnes::from_bits(0),
        ];
        for m in mutations {
            let mut d = sample();
            m(&mut d);
            assert_ne!(bytes_of(&d), base);
        }
    }

    #[test]
    fn signed_views() {
        let mut d = sample();
        d.npt_reference = 1 << (CLOCK_BITS - 1);
        d.scale_numerator = u16::MAX;
        assert_eq!(d.npt_reference_signed(), -(1i64 << (CLOCK_BITS - 1)));
        assert_eq!(d.scale_numerator_signed(), -1);
        assert_eq!(d.scale_denominator_signed(), 0x0304);
    }

    #[test]
    fn truncated_or_oversized_bodies_are_typed_errors() {
        for body_len in 0..WIRE.len() - 2 {
            let mut b = WIRE[..2 + body_len].to_vec();
            b[1] = body_len as u8;
            assert!(NptReferenceDescriptor::parse(&b).is_err(), "{body_len}");
        }
        let mut longer = WIRE.to_vec();
        longer[1] += 1;
        longer.push(0);
        assert!(NptReferenceDescriptor::parse(&longer).is_err());
        assert!(NptReferenceDescriptor::parse(&WIRE[..WIRE.len() - 1]).is_err());
    }

    #[test]
    fn over_wide_fields_are_refused() {
        let mut d = sample();
        d.stc_reference = 1 << CLOCK_BITS;
        let mut b = vec![0u8; 20];
        assert!(d.serialize_into(&mut b).is_err());
        let mut d = sample();
        d.content_id = CONTENT_ID_MAX + 1;
        assert!(d.serialize_into(&mut b).is_err());
    }
}
