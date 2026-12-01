//! Conditional Access (CA) Descriptor — ISO/IEC 13818-1 §2.6.16 (tag 0x09).
//!
//! Identifies a conditional access system and the PID carrying ECM/EMM data
//! for that system. Optional private data may follow the standard fields.

use super::descriptor_body;
use crate::error::{Error, Result};
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};
use mpeg_ts::pid::Pid;

/// Descriptor tag for CA_descriptor.
pub const TAG: u8 = 0x09;
const HEADER_LEN: usize = 2;
const MIN_BODY_LEN: usize = 4; // ca_system_id (2) + ca_pid (2)
/// Offset of `CA_PID` in the descriptor body.
const CA_PID_OFFSET: usize = core::mem::size_of::<u16>();
/// Shift of the 3 reserved bits within the `CA_PID` word.
const CA_PID_RESERVED_SHIFT: u8 = 5;
/// Mask of the high bits of the 13-bit PID within the `CA_PID` word.
const CA_PID_HI_MASK: u8 = 0x1F;

/// Best-effort, non-exhaustive mapping from CA system ID to a human-readable
/// name.  Generated at build time from vendored TSDuck `.names` data
/// (`registries/tsCAS.names`); attribution in `registries/README.md`.
#[must_use]
pub fn ca_system_name(ca_system_id: u16) -> Option<&'static str> {
    crate::registry_names::ca_system_name_generated(ca_system_id)
}

/// Width of the `reserved` field ahead of `CA_PID` (3 bits).
pub const RESERVED_BITS: u32 = 3;
/// Default of the 3-bit `reserved` ahead of `CA_PID`: H.222.0 clause 2.1
/// "reserved" = `1` (all 9 editions 07/1995-08/2023, Table 2-46). Never given
/// a meaning; 2/715 real descriptors (test-128) write `000`, so parse keeps it.
pub const RESERVED_DEFAULT: ReservedOnes<RESERVED_BITS> = ReservedOnes::<RESERVED_BITS>::FILL;

/// Conditional Access Descriptor.
///
/// Carried in the program-level or ES-level descriptor loops of a PMT, or in
/// the CAT. Identifies the CA system and the PID where Entitlement Control
/// Messages (ECMs) or Entitlement Management Messages (EMMs) can be found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct CaDescriptor<'a> {
    /// `reserved(3)` ahead of `CA_PID` (3 bits, right-aligned). Captured on
    /// parse, re-emitted verbatim; [`CaDescriptor::new`] defaults to
    /// [`RESERVED_DEFAULT`] (`0b111`).
    pub reserved: ReservedOnes<RESERVED_BITS>,

    /// Conditional Access System ID.
    ///
    /// See [`ca_system_name`] for a best-effort human-readable name built
    /// from the TSDuck registry (`registries/tsCAS.names`).
    pub ca_system_id: u16,

    /// PID carrying ECM/EMM data for this CA system.
    /// Bits `[12:0]` of the 2-byte field; upper 3 bits are reserved.
    pub ca_pid: Pid,

    /// Optional private data following the standard CA descriptor fields.
    pub private_data: &'a [u8],
}

impl<'a> CaDescriptor<'a> {
    /// Build a descriptor with the spec-default reserved bits.
    #[must_use]
    pub const fn new(ca_system_id: u16, ca_pid: Pid, private_data: &'a [u8]) -> Self {
        Self {
            reserved: RESERVED_DEFAULT,
            ca_system_id,
            ca_pid,
            private_data,
        }
    }
}

impl<'a> CaDescriptor<'a> {
    /// Parse the descriptor from its body, the bytes after `descriptor_tag`
    /// and `descriptor_length` (what a structural walk of a descriptor loop,
    /// such as [`DescriptorLoop::raw_tags`](crate::descriptors::DescriptorLoop::raw_tags),
    /// yields).
    ///
    /// # Errors
    ///
    /// `InvalidDescriptor` when the body is shorter than `CA_system_id` and
    /// `CA_PID`.
    pub fn from_body(body: &'a [u8]) -> Result<Self> {
        let (fixed, private_data) =
            body.split_first_chunk::<MIN_BODY_LEN>()
                .ok_or(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "CA_descriptor length too short for mandatory fields",
                })?;
        let [ca_system_id_hi, ca_system_id_lo, ca_pid_hi, ca_pid_lo] = *fixed;
        let ca_system_id = u16::from_be_bytes([ca_system_id_hi, ca_system_id_lo]);
        // ca_pid: upper 3 bits are reserved (should be 0b111), lower 13 bits are the PID
        let ca_pid = Pid::from_wire_masked(u16::from_be_bytes([ca_pid_hi, ca_pid_lo]));
        Ok(Self {
            reserved: ReservedOnes::from_bits(u64::from(ca_pid_hi >> CA_PID_RESERVED_SHIFT)),
            ca_system_id,
            ca_pid,
            private_data,
        })
    }
}

impl<'a> Parse<'a> for CaDescriptor<'a> {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "CaDescriptor",
            "unexpected tag for CA_descriptor",
        )?;
        Self::from_body(body)
    }
}

impl Serialize for CaDescriptor<'_> {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN + MIN_BODY_LEN + self.private_data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "CaDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, len - HEADER_LEN)?;
        let system_id_bytes = self.ca_system_id.to_be_bytes();
        buf[HEADER_LEN..HEADER_LEN + CA_PID_OFFSET].copy_from_slice(&system_id_bytes);
        // ca_pid is a 13-bit field (upper 3 bits reserved); `Pid` is 13-bit by
        // construction, so no out-of-range value can reach the wire.
        let ca_pid = self.ca_pid.value().to_be_bytes();
        buf[HEADER_LEN + CA_PID_OFFSET] =
            ((self.reserved.get() as u8) << CA_PID_RESERVED_SHIFT) | (ca_pid[0] & CA_PID_HI_MASK);
        buf[HEADER_LEN + CA_PID_OFFSET + 1] = ca_pid[1];
        if !self.private_data.is_empty() {
            buf[HEADER_LEN + MIN_BODY_LEN..len].copy_from_slice(self.private_data);
        }
        Ok(len)
    }
}
impl<'a> crate::traits::DescriptorDef<'a> for CaDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "CA";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_viaccess_ecm_pid() {
        // tag=0x09, len=4, CAID=0x0500 (Viaccess), PID=0x0101
        let bytes = [TAG, 4, 0x05, 0x00, 0xE1, 0x01];
        let d = CaDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.ca_system_id, 0x0500);
        assert_eq!(d.ca_pid, Pid::from_const(0x0101));
        assert!(d.private_data.is_empty());
    }

    #[test]
    fn parse_with_private_data() {
        // tag=0x09, len=6, CAID=0x0500, PID=0x0101, private=[0xAA, 0xBB]
        let bytes = [TAG, 6, 0x05, 0x00, 0xE1, 0x01, 0xAA, 0xBB];
        let d = CaDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.ca_system_id, 0x0500);
        assert_eq!(d.ca_pid, Pid::from_const(0x0101));
        assert_eq!(d.private_data, &[0xAA, 0xBB]);
    }

    /// Regression for r03-W1 (the #972 class): a `ca_pid` over 13 bits must
    /// be rejected, not silently wrapped into a different, wrong PID. The
    /// field is now a `Pid`, so the bad value is unrepresentable: the only
    /// way to build one from a caller-supplied `u16` is `Pid::try_new`, which
    /// rejects it before a descriptor can exist.
    #[test]
    fn ca_pid_over_13_bits_is_unrepresentable() {
        let err = Pid::try_new(0x2101).unwrap_err();
        assert_eq!(err.value, 0x2101);
        assert!(Pid::try_new(0x1FFF).is_ok());
        assert!(matches!(
            Pid::try_new(0x2000),
            Err(mpeg_ts::pid::PidOutOfRange { .. })
        ));
        // The wire parse masks to the 13 PID bits and keeps the 3 reserved
        // bits separately, so a parsed descriptor re-serializes identically.
        let bytes = [TAG, 4, 0x05, 0x00, 0xE1, 0x01];
        let d = CaDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.ca_pid, Pid::from_const(0x0101));
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = CaDescriptor::parse(&[0x0A, 4, 0x05, 0x00, 0xE1, 0x01]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x0A, .. }));
    }

    #[test]
    fn parse_rejects_short_header() {
        let err = CaDescriptor::parse(&[TAG]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn parse_rejects_length_too_short() {
        let bytes = [TAG, 3, 0x05, 0x00, 0xE1];
        let err = CaDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: TAG, .. }));
    }

    #[test]
    fn parse_rejects_length_overflow() {
        let bytes = [TAG, 10, 0x05, 0x00, 0xE1, 0x01];
        let err = CaDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn serialize_round_trip() {
        let d = CaDescriptor::new(0x1800, Pid::from_const(0x0200), &[0xDE, 0xAD]);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let reparsed = CaDescriptor::parse(&buf).unwrap();
        assert_eq!(d, reparsed);
    }

    #[test]
    fn serialize_round_trip_no_private_data() {
        let d = CaDescriptor::new(0x0500, Pid::from_const(0x0101), &[]);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let reparsed = CaDescriptor::parse(&buf).unwrap();
        assert_eq!(d, reparsed);
    }

    #[test]
    fn serialize_rejects_small_buffer() {
        let d = CaDescriptor::new(0x0500, Pid::from_const(0x0101), &[]);
        let mut tiny = vec![0u8; 3];
        let err = d.serialize_into(&mut tiny).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(..)));
    }

    #[test]
    fn descriptor_length_matches_payload() {
        let d = CaDescriptor::new(0x0500, Pid::from_const(0x0101), &[0xAA]);
        assert_eq!(d.serialized_len() - 2, 5);
    }

    #[test]
    fn ca_system_name_exact_entry() {
        // Exact entry from tsCAS.names [CASystemId].
        assert_eq!(
            ca_system_name(0x0001),
            Some("IPDC SPP Open Security Framework Generic Roaming")
        );
        assert_eq!(ca_system_name(0x004E), None);
    }

    #[test]
    fn ca_system_name_range_entry() {
        // Range entry 0x0100..=0x01FF => "MediaGuard" from tsCAS.names.
        assert_eq!(ca_system_name(0x0100), Some("MediaGuard"));
        assert_eq!(ca_system_name(0x01FF), Some("MediaGuard"));
    }

    #[test]
    fn ca_system_name_unknown() {
        assert_eq!(ca_system_name(0x0000), None);
        assert_eq!(ca_system_name(0x0003), None);
        assert_eq!(ca_system_name(0xDEAD), None);
    }

    /// Every reserved(3) value a real sender writes re-serializes identically
    /// (test-128 writes `000`, the spec value is `111`).
    #[test]
    fn reserved_preserved_for_every_value() {
        for r in 0u8..=7 {
            let bytes = [TAG, 6, 0x05, 0x00, (r << 5) | 0x01, 0x01, 0xAA, 0xBB];
            let d = CaDescriptor::parse(&bytes).unwrap();
            assert_eq!(d.reserved.get(), u64::from(r));
            let mut buf = vec![0u8; d.serialized_len()];
            d.serialize_into(&mut buf).unwrap();
            assert_eq!(buf, bytes);
        }
    }

    #[test]
    fn default_reserved_is_ones() {
        let d = CaDescriptor::new(0x0500, Pid::from_const(0x0101), &[]);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, [TAG, 4, 0x05, 0x00, 0xE1, 0x01]);
    }
}
