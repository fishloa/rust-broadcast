//! Stream Event Descriptor — ISO/IEC 13818-6 stream descriptor (tag 0x1A):
//! the trigger HbbTV and MHP broadcasters use to make an application event
//! fire.
//!
//! ISO/IEC 13818-6 is not held. The layout rests on the BSD-2-Clause TSDuck
//! source at commit `9b064e6a`
//! (`private/specs/tsduck-dsmcc/tsStreamEventDescriptor.cpp`) and on real
//! `table_id` 0x3D sections in the RAI, ORF III and TSDuck captures listed in
//! `private/specs-verified/dvb/dvb-si/dsm-cc-stream-descriptors-evidence.md`;
//! the semantics (event id, "do it now" events ignoring `eventNPT`, private
//! data) are ETSI TS 102 727 V1.1.1 B.2.4.2.2
//! (`private/specs-verified/dvb/dvb-si/ts-102-727-b.2.4-stream-descriptors.md`).
//!
//! The 33-bit `eventNPT` is held as the unsigned wire bit pattern; see
//! [`super::npt_reference`] for the signedness note, and
//! [`StreamEventDescriptor::event_npt_signed`] for the two's-complement view.

use crate::bit_io::{BitReader, BitWriter, DESCRIPTOR_HEADER_LEN, sign_extend};
use crate::error::Result;
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for StreamEventDescriptor.
pub const TAG: u8 = 0x1A;
/// Width of `eventId`.
pub const EVENT_ID_BITS: usize = 16;
/// Width of the `reserved` run before `eventNPT`.
pub const RESERVED_BITS: u32 = 31;
/// Width of `eventNPT`.
pub const EVENT_NPT_BITS: usize = 33;

/// Stream Event Descriptor (tag 0x1A).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct StreamEventDescriptor<'a> {
    /// `eventId` (16 bits).
    pub event_id: u16,
    /// `eventNPT` (33 bits), as the unsigned wire bit pattern. Ignored by a
    /// receiver for a "do it now" event.
    pub event_npt: u64,
    /// `privateDataByte` run to the end of the descriptor.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub private_data: &'a [u8],
    /// `reserved(31)` before `eventNPT`, kept as read.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedOnes<RESERVED_BITS>,
}

impl<'a> StreamEventDescriptor<'a> {
    /// Build a descriptor with the spec `reserved` fill (all ones).
    #[must_use]
    pub const fn new(event_id: u16, event_npt: u64, private_data: &'a [u8]) -> Self {
        Self {
            event_id,
            event_npt,
            private_data,
            reserved: ReservedOnes::FILL,
        }
    }

    /// `eventNPT` read as a 33-bit two's-complement value.
    #[must_use]
    pub fn event_npt_signed(&self) -> i64 {
        sign_extend(self.event_npt, EVENT_NPT_BITS)
    }

    fn write_body(&self) -> Result<alloc::vec::Vec<u8>> {
        let mut w = BitWriter::new();
        w.put(u64::from(self.event_id), EVENT_ID_BITS, "eventId")?;
        w.put(self.reserved.get(), RESERVED_BITS as usize, "reserved")?;
        w.put(self.event_npt, EVENT_NPT_BITS, "eventNPT")?;
        w.bytes(self.private_data)?;
        Ok(w.into_vec())
    }
}

impl<'a> Parse<'a> for StreamEventDescriptor<'a> {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = super::super::descriptor_body(
            bytes,
            TAG,
            "StreamEventDescriptor",
            "unexpected tag for stream_event_descriptor",
        )?;
        let mut r = BitReader::new(body, "StreamEventDescriptor");
        let event_id = r.u16(EVENT_ID_BITS)?;
        let reserved = ReservedOnes::from_bits(r.bits64(RESERVED_BITS)?);
        let event_npt = r.bits64(EVENT_NPT_BITS)?;
        let private_data = r.rest()?;
        Ok(Self {
            event_id,
            event_npt,
            private_data,
            reserved,
        })
    }
}

impl Serialize for StreamEventDescriptor<'_> {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        self.write_body()
            .map_or(0, |b| DESCRIPTOR_HEADER_LEN + b.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body = self.write_body()?;
        let len = DESCRIPTOR_HEADER_LEN + body.len();
        need_out(buf, len, "StreamEventDescriptor")?;
        super::super::write_descriptor_header(buf, TAG, body.len())?;
        buf[DESCRIPTOR_HEADER_LEN..len].copy_from_slice(&body);
        Ok(len)
    }
}

impl<'a> crate::traits::DescriptorDef<'a> for StreamEventDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "STREAM_EVENT";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const WIRE: [u8; 14] = [
        0x1A, 0x0C, 0x00, 0x2A, 0xFF, 0xFF, 0xFF, 0xFF, 0x12, 0x34, 0x56, 0x78, 0xDE, 0xAD,
    ];

    fn bytes_of(d: &StreamEventDescriptor<'_>) -> alloc::vec::Vec<u8> {
        let mut b = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut b).unwrap();
        b
    }

    #[test]
    fn parse_round_trip_and_values() {
        let d = StreamEventDescriptor::parse(&WIRE).unwrap();
        assert_eq!(d.event_id, 0x002A);
        assert_eq!(d.event_npt, 0x1_1234_5678);
        assert_eq!(d.private_data, [0xDE, 0xAD]);
        assert_eq!(bytes_of(&d), WIRE);
        assert_eq!(
            bytes_of(&StreamEventDescriptor::new(
                0x2A,
                d.event_npt,
                &[0xDE, 0xAD]
            )),
            WIRE
        );
    }

    #[test]
    fn all_33_bits_round_trip_and_empty_private_data() {
        let max = (1u64 << EVENT_NPT_BITS) - 1;
        let d = StreamEventDescriptor::new(1, max, &[]);
        let b = bytes_of(&d);
        assert_eq!(b.len(), 12);
        let back = StreamEventDescriptor::parse(&b).unwrap();
        assert_eq!(back, d);
        assert_eq!(back.event_npt_signed(), -1);
    }

    #[test]
    fn every_field_changes_the_bytes() {
        let base = bytes_of(&StreamEventDescriptor::new(7, 9, &[1]));
        for d in [
            StreamEventDescriptor::new(8, 9, &[1]),
            StreamEventDescriptor::new(7, 10, &[1]),
            StreamEventDescriptor::new(7, 9, &[2]),
            StreamEventDescriptor::new(7, 9, &[1, 1]),
            {
                let mut d = StreamEventDescriptor::new(7, 9, &[1]);
                d.reserved = ReservedOnes::from_bits(0);
                d
            },
        ] {
            assert_ne!(bytes_of(&d), base);
        }
    }

    #[test]
    fn nonstandard_reserved_bits_round_trip() {
        let mut wire = WIRE;
        wire[4] = 0;
        let d = StreamEventDescriptor::parse(&wire).unwrap();
        assert_eq!(bytes_of(&d), wire);
    }

    #[test]
    fn truncated_bodies_are_typed_errors() {
        for body_len in 0..10 {
            let mut b = WIRE[..2 + body_len].to_vec();
            b[1] = body_len as u8;
            assert!(StreamEventDescriptor::parse(&b).is_err(), "{body_len}");
        }
        assert!(StreamEventDescriptor::parse(&WIRE[..WIRE.len() - 1]).is_err());
        assert!(StreamEventDescriptor::parse(&[]).is_err());
    }

    #[test]
    fn over_wide_npt_and_private_data_are_refused() {
        let d = StreamEventDescriptor::new(1, 1 << EVENT_NPT_BITS, &[]);
        assert!(d.serialize_into(&mut [0u8; 16]).is_err());
        let big = [0u8; 256];
        let d = StreamEventDescriptor::new(1, 0, &big);
        assert!(d.serialize_into(&mut [0u8; 300]).is_err());
    }
}
