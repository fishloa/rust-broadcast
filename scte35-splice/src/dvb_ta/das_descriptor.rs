//! DVB_DAS_descriptor() — ETSI TS 103 752-1 V1.2.1 §5.3.5.16, Table 1 + Table 2
//! (tag 0xF0, identifier "DVB_").
//!
//! **NEW binary syntax** (DVB Targeted Advertising Part 1). A DVB-private SCTE 35
//! *splice descriptor*: it rides in the `splice_descriptor()` loop of a base
//! SCTE 35 `splice_info_section()` exactly like any other splice descriptor, and
//! it lets a `splice_insert()` command optionally carry the placement-opportunity
//! typing and UPID that a `segmentation_descriptor()` would otherwise convey
//! ("for full equivalence between `splice_insert()` and `segmentation_descriptor()`
//! methods", §5.3.5.16).
//!
//! It shares the standard SCTE 35 private-descriptor framing handled by
//! [`crate::descriptors::header`] (tag + length + 32-bit identifier), then adds
//! `break_num` (8), `breaks_expected` (8), a reserved nibble + 4-bit
//! [`EquivalentSegmentationType`], and a trailing variable-length `upid`.

use crate::NIBBLE_MASK;
use crate::descriptors::header::{self, HEADER_LEN};
use crate::error::{Error, Result};
use crate::traits::SpliceDescriptorDef;
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Width in bits of the `reserved` nibble beside `equivalent_segmentation_type`.
const DAS_RESERVED_WIDTH: u32 = NIBBLE_MASK.count_ones();

/// `splice_descriptor_tag` for `DVB_DAS_descriptor()` (§5.3.5.16). Shall be
/// `0xF0` (the SCTE 35 private/DVB tag).
pub const TAG: u8 = 0xF0;

/// `identifier` for `DVB_DAS_descriptor()` (§5.3.5.16). Shall be `0x4456425F`
/// (ASCII `"DVB_"`).
pub const DVB_IDENTIFIER: u32 = 0x4456_425F;

/// Bytes of the fixed body between the header and the variable `upid`:
/// `break_num` (1) + `breaks_expected` (1) + reserved/equivalent_segmentation_type (1).
const FIXED_BODY_LEN: usize = 3;

/// `equivalent_segmentation_type` — §5.3.5.16, Table 2 (4 bits).
///
/// Identifies the `segmentation_type` that would be used for the equivalent
/// `segmentation_descriptor` in a `time_signal()` command. Unrecognised /
/// reserved values (0x5–0xF) are carried as [`EquivalentSegmentationType::Reserved`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum EquivalentSegmentationType {
    /// `0x0` — no equivalent.
    NoEquivalent,
    /// `0x1` — Distributor Placement Opportunity (DPO).
    DistributorPlacementOpportunity,
    /// `0x2` — Provider Placement Opportunity (PPO).
    ProviderPlacementOpportunity,
    /// `0x3` — Distributor Advertisement (DA).
    DistributorAdvertisement,
    /// `0x4` — Provider Advertisement (PA).
    ProviderAdvertisement,
    /// Any reserved value (`0x5`–`0xF`), carried verbatim.
    Reserved(u8),
}

const NIBBLE_SHIFT: u32 = 4;
const DAS_TYPE_NIBBLE_OFFSET: usize = 2;
const MAX_DAS_BODY_LEN: usize =
    crate::descriptors::header::MAX_DESCRIPTOR_LENGTH - core::mem::size_of::<u32>();

impl EquivalentSegmentationType {
    /// Decode the 4-bit `equivalent_segmentation_type` field (only the low
    /// nibble is used).
    #[must_use]
    pub fn from_bits(v: u8) -> Self {
        match v & NIBBLE_MASK {
            0x0 => Self::NoEquivalent,
            0x1 => Self::DistributorPlacementOpportunity,
            0x2 => Self::ProviderPlacementOpportunity,
            0x3 => Self::DistributorAdvertisement,
            0x4 => Self::ProviderAdvertisement,
            other => Self::Reserved(other),
        }
    }

    /// The wire value. A [`EquivalentSegmentationType::Reserved`] value is
    /// returned verbatim, *not* masked: the serializers reject one above `0xF`
    /// rather than writing it as a different (valid-looking) type.
    #[must_use]
    pub const fn bits(self) -> u8 {
        match self {
            Self::NoEquivalent => 0x0,
            Self::DistributorPlacementOpportunity => 0x1,
            Self::ProviderPlacementOpportunity => 0x2,
            Self::DistributorAdvertisement => 0x3,
            Self::ProviderAdvertisement => 0x4,
            Self::Reserved(v) => v,
        }
    }

    /// Human-readable spec label (ETSI TS 103 752-1 Table 2).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::NoEquivalent => "no equivalent",
            Self::DistributorPlacementOpportunity => "Distributor Placement Opportunity (DPO)",
            Self::ProviderPlacementOpportunity => "Provider Placement Opportunity (PPO)",
            Self::DistributorAdvertisement => "Distributor Advertisement (DA)",
            Self::ProviderAdvertisement => "Provider Advertisement (PA)",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(EquivalentSegmentationType, Reserved);

/// Which nibble of the byte after `breaks_expected` carries
/// `equivalent_segmentation_type` (the other carries `reserved`).
///
/// # AMBIGUITY (ETSI TS 103 752-1 V1.2.1 - unresolved, evidence recorded)
///
/// The specification disagrees with itself about the nibble order of this
/// byte, in the stand-alone and the inline form of the same DAS body (verified
/// on the page images, not just the text layer):
///
/// * **Table 1** (`DVB_DAS_descriptor()`, p.17): row order `reserved`,
///   `equivalent_segmentation_type`, widths `4, 4`, mnemonics `uimsbf, bslbf`
///   => `reserved` high nibble, type LOW nibble ([`DasNibbleOrder::TABLE_1`]).
/// * **Table 8** (`compact_splice_insert()`, p.28): row order
///   `equivalent_segmentation_type`, `reserved`, widths `4, 4`, mnemonics
///   `uimsbf, bslbf` => type HIGH nibble, `reserved` low
///   ([`DasNibbleOrder::TABLE_8`]).
///
/// The mnemonic pair `uimsbf, bslbf` is the same in both tables, which fits
/// "type = unsigned integer, reserved = bit string" only for the Table 8 order;
/// that favours Table 8 but does not prove it (Table 1 has existed unchanged
/// since V1.1.1, Table 8 is new in V1.2.1). No newer edition or corrigendum
/// exists (the ETSI deliver listing has only V1.1.1 and V1.2.1 of Part 1;
/// TR 103 752-2 and the DVB A178-1r1 V&V stream list carry no byte examples),
/// no worked byte example appears in the text, no independent implementation
/// (TSDuck, GPAC, ffmpeg) knows the descriptor, and no real capture was found
/// in `private/fixtures` or the committed fixtures. Until a
/// DAS-carrying stream decides, the defaults follow each table's own order
/// (this stand-alone descriptor: Table 1; `compact_splice_insert()`: Table 8)
/// and the `*_with_order` entry points let a caller select the other reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DasNibbleOrder {
    /// `equivalent_segmentation_type` in the HIGH nibble, `reserved` in the
    /// low nibble (compact `splice_insert`, Table 8).
    TypeHigh,
    /// `reserved` in the HIGH nibble, `equivalent_segmentation_type` in the
    /// low nibble (stand-alone descriptor, Table 1).
    TypeLow,
}

impl DasNibbleOrder {
    /// The order Table 1 (`DVB_DAS_descriptor()`) prints.
    pub const TABLE_1: Self = Self::TypeLow;
    /// The order Table 8 (`compact_splice_insert()`) prints.
    pub const TABLE_8: Self = Self::TypeHigh;

    /// Split the type/reserved byte into `(equivalent_segmentation_type,
    /// reserved)` nibbles.
    #[must_use]
    pub const fn split(self, byte: u8) -> (u8, u8) {
        match self {
            Self::TypeHigh => (byte >> 4, byte & 0x0F),
            Self::TypeLow => (byte & 0x0F, byte >> 4),
        }
    }

    /// Join `equivalent_segmentation_type` and `reserved` (both 4-bit, masked)
    /// into the wire byte.
    #[must_use]
    pub const fn join(self, equivalent_segmentation_type: u8, reserved: u8) -> u8 {
        let (t, r) = (equivalent_segmentation_type & 0x0F, reserved & 0x0F);
        match self {
            Self::TypeHigh => (t << NIBBLE_SHIFT) | r,
            Self::TypeLow => (r << NIBBLE_SHIFT) | t,
        }
    }

    /// Spec label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::TypeHigh => "type high / reserved low (Table 8)",
            Self::TypeLow => "reserved high / type low (Table 1)",
        }
    }
}
broadcast_core::impl_spec_display!(DasNibbleOrder);

/// `DVB_DAS_descriptor()` — §5.3.5.16, Table 1.
///
/// The `upid` is the trailing variable-length field; it borrows from the parsed
/// buffer (the crate's zero-copy posture). Per §5.3.5.11 it is a URI in the
/// `urn:<reverse-domain>:<identifier>` form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DvbDasDescriptor<'a> {
    /// 32-bit `identifier`; shall be [`DVB_IDENTIFIER`] (`"DVB_"`).
    pub identifier: u32,
    /// `break_num` (8) — position of the break within the programme; `0` if
    /// unused.
    pub break_num: u8,
    /// `breaks_expected` (8) — number of breaks expected within the programme;
    /// `0` if unused.
    pub breaks_expected: u8,
    /// `equivalent_segmentation_type` (4) — Table 2.
    pub equivalent_segmentation_type: EquivalentSegmentationType,
    /// The 4 `reserved` bits beside `equivalent_segmentation_type`, written
    /// back as parsed.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedOnes<DAS_RESERVED_WIDTH>,
    /// `upid` (`N*8`) — variable-length UPID (URI per §5.3.5.11), borrowed.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub upid: &'a [u8],
}

impl<'a> DvbDasDescriptor<'a> {
    /// Build a `DVB_DAS_descriptor()` with the mandated `"DVB_"` identifier.
    #[must_use]
    pub fn new(
        break_num: u8,
        breaks_expected: u8,
        equivalent_segmentation_type: EquivalentSegmentationType,
        upid: &'a [u8],
    ) -> Self {
        Self {
            identifier: DVB_IDENTIFIER,
            break_num,
            breaks_expected,
            equivalent_segmentation_type,
            reserved: ReservedOnes::FILL,
            upid,
        }
    }
}

impl<'a> Parse<'a> for DvbDasDescriptor<'a> {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_with_order(bytes, DasNibbleOrder::TABLE_1)
    }
}

impl<'a> DvbDasDescriptor<'a> {
    /// [`Parse::parse`] with an explicit [`DasNibbleOrder`] (see its
    /// AMBIGUITY note; `parse` uses [`DasNibbleOrder::TABLE_1`]).
    ///
    /// # Errors
    /// As [`Parse::parse`].
    pub fn parse_with_order(bytes: &'a [u8], order: DasNibbleOrder) -> Result<Self> {
        let (identifier, body) = header::descriptor_body(bytes, TAG, "DVB_DAS_descriptor")?;
        if body.len() < FIXED_BODY_LEN {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    HEADER_LEN + FIXED_BODY_LEN,
                    bytes.len(),
                    "DVB_DAS_descriptor body",
                ),
            ));
        }
        let break_num = body[0];
        let breaks_expected = body[1];
        // body[2]: the type/reserved byte; nibble order per `order`.
        let (type_nibble, reserved) = order.split(body[DAS_TYPE_NIBBLE_OFFSET]);
        let equivalent_segmentation_type = EquivalentSegmentationType::from_bits(type_nibble);
        let upid = &body[FIXED_BODY_LEN..];
        Ok(Self {
            identifier,
            break_num,
            breaks_expected,
            equivalent_segmentation_type,
            reserved: ReservedOnes::from_bits(u64::from(reserved)),
            upid,
        })
    }
}

impl Serialize for DvbDasDescriptor<'_> {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + FIXED_BODY_LEN + self.upid.len()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.serialize_into_with_order(buf, DasNibbleOrder::TABLE_1)
    }
}

impl DvbDasDescriptor<'_> {
    /// [`Serialize::serialize_into`] with an explicit [`DasNibbleOrder`]
    /// (`reserved` is written as parsed, all-ones when built).
    ///
    /// # Errors
    /// As [`Serialize::serialize_into`].
    pub fn serialize_into_with_order(
        &self,
        buf: &mut [u8],
        order: DasNibbleOrder,
    ) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DvbDasDescriptor")?;
        let body_len = FIXED_BODY_LEN + self.upid.len();
        if body_len > MAX_DAS_BODY_LEN {
            return Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "DVB_DAS_descriptor.descriptor_length",
                    (core::mem::size_of::<u32>() + body_len) as u64,
                    crate::descriptors::header::MAX_DESCRIPTOR_LENGTH as u64,
                ),
            ));
        }
        header::write_header(buf, TAG, self.identifier, body_len)?;
        buf[HEADER_LEN] = self.break_num;
        buf[HEADER_LEN + 1] = self.breaks_expected;
        // the reserved nibble as parsed and the 4-bit
        // equivalent_segmentation_type, in the order `order` selects.
        let das_type = broadcast_core::len::fit_mask(
            self.equivalent_segmentation_type.bits(),
            NIBBLE_MASK,
            "equivalent_segmentation_type",
        )?;
        buf[HEADER_LEN + DAS_TYPE_NIBBLE_OFFSET] = order.join(das_type, self.reserved.get() as u8);
        buf[HEADER_LEN + FIXED_BODY_LEN..need].copy_from_slice(self.upid);
        Ok(need)
    }
}

impl<'a> crate::traits::sealed::Sealed for DvbDasDescriptor<'a> {}

impl<'a> SpliceDescriptorDef<'a> for DvbDasDescriptor<'a> {
    const TAG: u8 = TAG;
    const IDENTIFIER: u32 = DVB_IDENTIFIER;
    const NAME: &'static str = "DVB_DAS";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn round_trip_hand_computed_wire() {
        let upid = b"urn:com.broadcaster:112210F47DE98115";
        let d = DvbDasDescriptor::new(
            0x01,
            0x03,
            EquivalentSegmentationType::ProviderPlacementOpportunity,
            upid,
        );
        let bytes = d.try_to_bytes().unwrap();

        // Hand-computed wire layout:
        //   tag = 0xF0
        //   descriptor_length = 4 (identifier) + 3 (fixed) + upid.len()
        //   identifier = 0x44 0x56 0x42 0x5F  ("DVB_")
        //   break_num = 0x01
        //   breaks_expected = 0x03
        //   reserved|eqseg = 0xF2  (reserved nibble 0xF + PPO 0x2)
        //   upid...
        assert_eq!(bytes[0], 0xF0);
        assert_eq!(bytes[1] as usize, 4 + FIXED_BODY_LEN + upid.len());
        assert_eq!(&bytes[2..6], &[0x44, 0x56, 0x42, 0x5F]);
        assert_eq!(bytes[6], 0x01);
        assert_eq!(bytes[7], 0x03);
        assert_eq!(bytes[8], 0xF2);
        assert_eq!(&bytes[9..], &upid[..]);

        let back = DvbDasDescriptor::parse(&bytes).unwrap();
        assert_eq!(d, back);
        assert_eq!(back.try_to_bytes().unwrap(), bytes);
        assert_eq!(back.identifier, DVB_IDENTIFIER);
    }

    #[test]
    fn field_mutation_bites() {
        let upid = b"urn:tv.acme:abc";
        let a = DvbDasDescriptor::new(0, 0, EquivalentSegmentationType::NoEquivalent, upid);
        let b = DvbDasDescriptor::new(1, 0, EquivalentSegmentationType::NoEquivalent, upid);
        assert_ne!(a.try_to_bytes().unwrap(), b.try_to_bytes().unwrap());
        let c = DvbDasDescriptor::new(
            0,
            0,
            EquivalentSegmentationType::DistributorAdvertisement,
            upid,
        );
        assert_ne!(a.try_to_bytes().unwrap(), c.try_to_bytes().unwrap());
        // A different UPID changes the wire too.
        let d = DvbDasDescriptor::new(0, 0, EquivalentSegmentationType::NoEquivalent, b"urn:x:y");
        assert_ne!(a.try_to_bytes().unwrap(), d.try_to_bytes().unwrap());
    }

    #[test]
    fn empty_upid_round_trips() {
        let d = DvbDasDescriptor::new(0, 0, EquivalentSegmentationType::NoEquivalent, &[]);
        let bytes = d.try_to_bytes().unwrap();
        assert_eq!(bytes[1] as usize, 4 + FIXED_BODY_LEN);
        let back = DvbDasDescriptor::parse(&bytes).unwrap();
        assert_eq!(d, back);
    }

    #[test]
    fn equivalent_type_all_nibbles_round_trip() {
        for v in 0u8..=0x0F {
            assert_eq!(EquivalentSegmentationType::from_bits(v).bits(), v);
        }
    }

    #[test]
    fn rejects_wrong_tag() {
        let bytes = [0x01, 0x07, 0x44, 0x56, 0x42, 0x5F, 0x00, 0x00, 0xF0];
        assert!(matches!(
            DvbDasDescriptor::parse(&bytes).unwrap_err(),
            Error::UnexpectedDescriptorTag { tag: 0x01, .. }
        ));
    }

    /// A UPID of 252 bytes would make `descriptor_length = 4 + 3 + 252 = 259`.
    /// The serializer must reject this.
    #[test]
    fn serialize_rejects_upid_too_long() {
        let long_upid = vec![0u8; 252];
        let d = DvbDasDescriptor::new(0, 0, EquivalentSegmentationType::NoEquivalent, &long_upid);
        let err = d
            .serialize_into(&mut vec![0u8; d.serialized_len()])
            .unwrap_err();
        assert_eq!(
            err,
            Error::FieldOverflow(broadcast_core::error::FieldOverflow::new(
                "DVB_DAS_descriptor.descriptor_length",
                259,
                254
            ))
        );
    }

    /// `descriptor_length` 254 is the largest the spec allows (§10.2.1,
    /// Table 17): `4 + 3 + 247`. 255 is refused at every boundary.
    #[test]
    fn serialize_accepts_descriptor_length_254_and_refuses_255() {
        let max_upid = vec![b'x'; 247];
        let d = DvbDasDescriptor::new(0, 0, EquivalentSegmentationType::NoEquivalent, &max_upid);
        let bytes = d.try_to_bytes().unwrap();
        assert_eq!(bytes[1], 254u8); // descriptor_length = 4 (identifier) + 3 (fixed) + 247 (upid)
        let back = DvbDasDescriptor::parse(&bytes).unwrap();
        assert_eq!(back.upid, max_upid.as_slice());

        let over_upid = vec![b'x'; 248];
        let over =
            DvbDasDescriptor::new(0, 0, EquivalentSegmentationType::NoEquivalent, &over_upid);
        assert_eq!(
            over.serialize_into(&mut vec![0u8; over.serialized_len()]),
            Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "DVB_DAS_descriptor.descriptor_length",
                    255,
                    254
                )
            ))
        );
        assert_eq!(
            over.try_to_bytes(),
            Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "DVB_DAS_descriptor.descriptor_length",
                    255,
                    254
                )
            ))
        );
    }

    #[test]
    fn serialize_accepts_descriptor_length_253() {
        let upid = vec![b'x'; 246];
        let d = DvbDasDescriptor::new(0, 0, EquivalentSegmentationType::NoEquivalent, &upid);
        let bytes = d.try_to_bytes().unwrap();
        assert_eq!(bytes[1], 253u8);
        let back = DvbDasDescriptor::parse(&bytes).unwrap();
        assert_eq!(back.upid, upid.as_slice());
    }

    /// Reading still accepts a wire descriptor whose `descriptor_length` is
    /// the out-of-spec 255, and re-writing it is refused (§10.2.1).
    #[test]
    fn a_wire_descriptor_with_length_255_still_parses_but_does_not_write() {
        let mut bytes =
            DvbDasDescriptor::new(0, 0, EquivalentSegmentationType::NoEquivalent, &[b'x'; 247])
                .try_to_bytes()
                .unwrap();
        bytes[1] = 255;
        bytes.push(b'y');
        let parsed = DvbDasDescriptor::parse(&bytes).unwrap();
        assert_eq!(parsed.upid.len(), 248);
        assert_eq!(
            parsed.try_to_bytes(),
            Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "DVB_DAS_descriptor.descriptor_length",
                    255,
                    254
                )
            ))
        );
    }

    /// R12-10: a reserved nibble of zero is written back as parsed (Table 1
    /// puts `reserved` in the high nibble).
    #[test]
    fn zero_reserved_nibble_round_trips() {
        let d = DvbDasDescriptor::new(1, 2, EquivalentSegmentationType::from_bits(2), b"urn:x:y");
        let mut bytes = d.try_to_bytes().unwrap();
        bytes[HEADER_LEN + DAS_TYPE_NIBBLE_OFFSET] &= NIBBLE_MASK;
        let parsed = DvbDasDescriptor::parse(&bytes).unwrap();
        assert_eq!(parsed.reserved.get(), 0);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }
}
