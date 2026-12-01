//! Logical Channel Descriptor — EACEM/NorDig/D-Book private (tag 0x83).
//!
//! Carried inside NIT transport_stream_loop second descriptor loop.
//! Assigns an LCN (Logical Channel Number) to each service, plus a
//! `visible_service` flag for hiding services from the channel list.
//!
//! Provenance of the layout: EACEM TR-030 / the D-Book are **not vendored**, so
//! this 10-bit-LCN layout (`visible_service_flag` + `reserved(5)` + 10-bit LCN,
//! PDS 0x28) rests on real captures only (France TNT, TSDuck test streams; see
//! `tests/it/downloaded_lcn.rs`). The vendored NorDig Unified Requirements v3.2.2
//! define the descriptors that share tag 0x83 / 0x87 under PDS 0x29 in §12.2.9
//! (LCD v1: `reserved(1)` + 14-bit LCN; LCD v2); both are typed in
//! [`super::nordig`] and are a different layout from this one.

use super::descriptor_body;
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for logical_channel_descriptor.
pub const TAG: u8 = 0x83;
const HEADER_LEN: usize = 2;
const ENTRY_LEN: usize = 4;
/// Offset of the flags/LCN-high byte in an entry.
const FLAGS_OFFSET: usize = core::mem::size_of::<u16>();
/// Offset of the LCN-low byte in an entry.
const LCN_LO_OFFSET: usize = FLAGS_OFFSET + 1;
/// Mask of the low byte of `logical_channel_number`.
const LCN_LO_MASK: u16 = 0xFF;
const LCN_HI_SHIFT: u8 = 8;
const VISIBLE_MASK: u8 = 0x80;
const RESERVED_BITS_MASK: u8 = 0x7C;
const RESERVED_SHIFT: u8 = 2;
const LCN_HI_MASK: u8 = 0x03;
/// Width of the per-entry `reserved` (5 bits).
pub const RESERVED_BITS: u32 = 5;

/// Default of the 5-bit per-entry `reserved` between `visible_service_flag`
/// and the LCN: all ones (`0x1F`). EACEM/D-Book private layout (PDS 0x28; the
/// NorDig v1 layout on the same tag has `reserved(1)` + a 14-bit LCN, see
/// `nordig.rs`). Real-capture evidence: the run is `11111` in all 2456 entries
/// of the PDS-0x28 captures in the private real-capture corpus (France TNT mux, TSDuck
/// test-059/092/124/184; `tests/it/local_archive_reserved_defaults.rs`). The bits
/// are preserved on parse.
pub const RESERVED_DEFAULT: ReservedOnes<RESERVED_BITS> = ReservedOnes::<RESERVED_BITS>::FILL;
/// `logical_channel_number` is 10 bits (0..=1023).
const LCN_BITS: u32 = 10;

/// One LCN assignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct LogicalChannelEntry {
    /// Service being numbered.
    pub service_id: u16,
    /// Visible in the viewer's channel list.
    pub visible_service: bool,
    /// `reserved(5)` between the visible flag and the LCN (5 bits,
    /// right-aligned). Captured on parse and re-emitted verbatim;
    /// [`LogicalChannelEntry::new`] defaults to [`RESERVED_DEFAULT`] (`0x1F`).
    pub reserved: ReservedOnes<RESERVED_BITS>,
    /// 10-bit logical channel number (0..=1023).
    pub logical_channel_number: u16,
}

impl LogicalChannelEntry {
    /// Build an entry with the default reserved bits.
    #[must_use]
    pub const fn new(service_id: u16, visible_service: bool, logical_channel_number: u16) -> Self {
        Self {
            service_id,
            visible_service,
            reserved: RESERVED_DEFAULT,
            logical_channel_number,
        }
    }
}

/// Logical Channel Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct LogicalChannelDescriptor {
    /// Entries in wire order.
    pub entries: Vec<LogicalChannelEntry>,
}

impl<'a> Parse<'a> for LogicalChannelDescriptor {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "LogicalChannelDescriptor",
            "unexpected tag for logical_channel_descriptor",
        )?;
        if body.len() % ENTRY_LEN != 0 {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "descriptor_length must be a multiple of 4",
            });
        }
        let mut entries = Vec::with_capacity(body.len() / ENTRY_LEN);
        for chunk in body.chunks_exact(ENTRY_LEN) {
            let service_id = crate::wire::be_u16(chunk, 0, "logical_channel")?;
            let flags = chunk[FLAGS_OFFSET];
            let visible_service = flags & VISIBLE_MASK != 0;
            let reserved =
                ReservedOnes::from_bits(u64::from((flags & RESERVED_BITS_MASK) >> RESERVED_SHIFT));
            let lcn =
                (u16::from(flags & LCN_HI_MASK) << LCN_HI_SHIFT) | u16::from(chunk[LCN_LO_OFFSET]);
            entries.push(LogicalChannelEntry {
                service_id,
                visible_service,
                reserved,
                logical_channel_number: lcn,
            });
        }
        Ok(Self { entries })
    }
}

impl Serialize for LogicalChannelDescriptor {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + ENTRY_LEN * self.entries.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "LogicalChannelDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, len - HEADER_LEN)?;
        let mut offset = HEADER_LEN;
        for entry in &self.entries {
            buf[offset..offset + FLAGS_OFFSET].copy_from_slice(&entry.service_id.to_be_bytes());
            let visible_byte = if entry.visible_service {
                VISIBLE_MASK
            } else {
                0
            };
            let lcn = broadcast_core::len::fit_bits(
                u64::from(entry.logical_channel_number),
                LCN_BITS,
                "logical_channel_number",
            )? as u16;
            let flags = visible_byte
                | ((entry.reserved.get() as u8) << RESERVED_SHIFT)
                | ((lcn >> LCN_HI_SHIFT) as u8 & LCN_HI_MASK);
            buf[offset + FLAGS_OFFSET] = flags;
            buf[offset + LCN_LO_OFFSET] = (lcn & LCN_LO_MASK) as u8;
            offset += ENTRY_LEN;
        }
        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for LogicalChannelDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "LOGICAL_CHANNEL";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_single_entry() {
        let bytes = [TAG, 4, 0x00, 0x01, 0xFC, 0x05];
        let d = LogicalChannelDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.entries.len(), 1);
        assert_eq!(d.entries[0].service_id, 1);
        assert!(d.entries[0].visible_service);
        assert_eq!(d.entries[0].logical_channel_number, 5);
    }

    #[test]
    fn parse_extracts_visible_service_false() {
        let bytes = [TAG, 4, 0x00, 0x02, 0x7C, 0x0A];
        let d = LogicalChannelDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.entries.len(), 1);
        assert!(!d.entries[0].visible_service);
        assert_eq!(d.entries[0].service_id, 2);
        assert_eq!(d.entries[0].logical_channel_number, 10);
    }

    #[test]
    fn parse_extracts_logical_channel_number_full_10_bit_range() {
        let bytes = [TAG, 4, 0x00, 0x03, 0xFF, 0xFF];
        let d = LogicalChannelDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.entries.len(), 1);
        assert_eq!(d.entries[0].logical_channel_number, 1023);
        assert!(d.entries[0].visible_service);
    }

    #[test]
    fn parse_multiple_entries_preserves_order() {
        let bytes = [
            TAG, 12, 0x00, 0x01, 0xFC, 0x01, 0x00, 0x02, 0xFC, 0x02, 0x00, 0x03, 0xFC, 0x03,
        ];
        let d = LogicalChannelDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.entries.len(), 3);
        assert_eq!(d.entries[0].service_id, 1);
        assert_eq!(d.entries[0].logical_channel_number, 1);
        assert_eq!(d.entries[1].service_id, 2);
        assert_eq!(d.entries[1].logical_channel_number, 2);
        assert_eq!(d.entries[2].service_id, 3);
        assert_eq!(d.entries[2].logical_channel_number, 3);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = LogicalChannelDescriptor::parse(&[0x84, 4, 0x00, 0x01, 0xFC, 0x05]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x84, .. }));
    }

    #[test]
    fn parse_rejects_length_not_multiple_of_4() {
        let bytes = [TAG, 5, 0x00, 0x01, 0xFC, 0x05, 0xFF];
        let err = LogicalChannelDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: TAG, .. }));
    }

    #[test]
    fn parse_tolerates_cleared_reserved_bits() {
        // Real-world broadcasts (TNTSat / ORF Digital) emit
        // logical_channel_descriptors where the reserved bits aren't all
        // set. ETSI EN 300 468 §5.1 says "decoders shall ignore reserved
        // bits" — so we MUST accept the descriptor and just decode the
        // documented fields.
        //
        // The flags byte 0x00 here has visible_service=0, reserved=0,
        // LCN-hi=0. Combined with byte 0x05 (LCN-lo) the LCN is 5.
        let bytes = [TAG, 4, 0x00, 0x01, 0x00, 0x05];
        let d = LogicalChannelDescriptor::parse(&bytes).expect("tolerant parse");
        assert_eq!(d.entries.len(), 1);
        assert_eq!(d.entries[0].service_id, 1);
        assert_eq!(d.entries[0].logical_channel_number, 5);
        assert!(!d.entries[0].visible_service);
    }

    #[test]
    fn empty_descriptor_valid() {
        let bytes = [TAG, 0];
        let d = LogicalChannelDescriptor::parse(&bytes).unwrap();
        assert!(d.entries.is_empty());
    }

    #[test]
    fn serialize_round_trip() {
        let d = LogicalChannelDescriptor {
            entries: vec![
                LogicalChannelEntry::new(1, true, 5),
                LogicalChannelEntry::new(0x0102, false, 1023),
            ],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = LogicalChannelDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }

    #[test]
    fn serialize_rejects_over_10bit_lcn() {
        // Pre-fix `>> 8 as u8 & 0x03` silently clipped bits 10..16 (r03-W3).
        let d = LogicalChannelDescriptor {
            entries: alloc::vec![LogicalChannelEntry::new(1, true, 1024)],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        assert!(matches!(
            d.serialize_into(&mut buf).unwrap_err(),
            Error::FieldOverflow(_)
        ));
    }

    /// Every `reserved(5)` value re-serializes byte-identically (real senders
    /// such as TNTSat / ORF write `0`; default `0x1F` is kept for new values).
    #[test]
    fn reserved_preserved() {
        for r in 0u8..=0x1F {
            let flags = 0x80 | (r << 2) | 0x02;
            let bytes = [TAG, 4, 0x00, 0x01, flags, 0x05];
            let d = LogicalChannelDescriptor::parse(&bytes).unwrap();
            assert_eq!(d.entries[0].reserved.get(), u64::from(r));
            let mut buf = vec![0u8; d.serialized_len()];
            d.serialize_into(&mut buf).unwrap();
            assert_eq!(buf, bytes, "r {r:#x}");
        }
    }

    /// `new()` carries the documented default (`0x1F`).
    #[test]
    fn default_reserved_is_documented_value() {
        let d = LogicalChannelDescriptor {
            entries: vec![LogicalChannelEntry::new(1, true, 5)],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, [TAG, 4, 0x00, 0x01, 0xFC, 0x05]);
    }
}
