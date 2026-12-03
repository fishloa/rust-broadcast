//! DTMF_descriptor() — ANSI/SCTE 35 2023r1 §10.3.2, Table 19 (tag 0x01).
//!
//! Lets a receiver generate a legacy analog DTMF sequence on a splice. Carries
//! a `preroll` (tenths of a second) and `dtmf_count` ASCII DTMF characters.

use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;

use super::header::{self, CUEI, HEADER_LEN};
use crate::error::{Error, Result};
use crate::traits::SpliceDescriptorDef;
use broadcast_core::{Parse, Serialize};

/// Width in bits of the `reserved` run after `dtmf_count`.
const DTMF_RESERVED_WIDTH: u32 = DTMF_RESERVED_BITS.count_ones();

/// `splice_descriptor_tag` for DTMF_descriptor (§10.1, Table 16).
pub const TAG: u8 = 0x01;

/// DTMF_descriptor() — §10.3.2, Table 19.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DtmfDescriptor {
    /// 32-bit `identifier` (shall be "CUEI").
    pub identifier: u32,
    /// `preroll` in tenths of a second (0..=25.5 s).
    pub preroll: u8,
    /// The DTMF characters ('0'..='9', '*', '#'); `dtmf_count` is its length.
    pub dtmf_chars: Vec<u8>,
    /// The 5 `reserved` bits after `dtmf_count`, written back as parsed.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedOnes<DTMF_RESERVED_WIDTH>,
}

impl Default for DtmfDescriptor {
    fn default() -> Self {
        Self {
            identifier: CUEI,
            preroll: 0,
            dtmf_chars: Vec::new(),
            reserved: ReservedOnes::FILL,
        }
    }
}

/// `preroll` is expressed in tenths of a second (§10.3.2.1).
const PREROLL_UNIT_MILLIS: u64 = 100;

impl DtmfDescriptor {
    /// `preroll` as a [`Duration`](core::time::Duration) (0 to 25.5 s).
    #[must_use]
    pub fn preroll_duration(&self) -> core::time::Duration {
        core::time::Duration::from_millis(u64::from(self.preroll) * PREROLL_UNIT_MILLIS)
    }
}

const DTMF_COUNT_OFFSET: usize = 1;
const DTMF_HEADER_LEN: usize = 2;
const DTMF_COUNT_SHIFT: u32 = 5;
const DTMF_COUNT_MAX: usize = 7;
const DTMF_RESERVED_BITS: u8 = 0x1F;

impl<'a> Parse<'a> for DtmfDescriptor {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (identifier, body) = header::descriptor_body(bytes, TAG, "DTMF_descriptor")?;
        if body.len() < DTMF_HEADER_LEN {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    HEADER_LEN + DTMF_HEADER_LEN,
                    bytes.len(),
                    "DTMF_descriptor preroll/count",
                ),
            ));
        }
        let preroll = body[0];
        let dtmf_count = (body[DTMF_COUNT_OFFSET] >> DTMF_COUNT_SHIFT) as usize; // 3-bit count, 5 reserved
        if body.len() < DTMF_HEADER_LEN + dtmf_count {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    HEADER_LEN + DTMF_HEADER_LEN + dtmf_count,
                    bytes.len(),
                    "DTMF_descriptor chars",
                ),
            ));
        }
        Ok(Self {
            identifier,
            preroll,
            dtmf_chars: body[2..2 + dtmf_count].to_vec(),
            reserved: ReservedOnes::from_bits(u64::from(
                body[DTMF_COUNT_OFFSET] & DTMF_RESERVED_BITS,
            )),
        })
    }
}

impl Serialize for DtmfDescriptor {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + DTMF_HEADER_LEN + self.dtmf_chars.len()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DtmfDescriptor")?;
        if self.dtmf_chars.len() > DTMF_COUNT_MAX {
            return Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "DTMF_descriptor.dtmf_count",
                    self.dtmf_chars.len() as u64,
                    DTMF_COUNT_MAX as u64,
                ),
            ));
        }
        header::write_header(
            buf,
            TAG,
            self.identifier,
            DTMF_HEADER_LEN + self.dtmf_chars.len(),
        )?;
        buf[HEADER_LEN] = self.preroll;
        // 3-bit dtmf_count, then the 5 reserved bits as parsed.
        buf[HEADER_LEN + DTMF_COUNT_OFFSET] =
            ((self.dtmf_chars.len() as u8) << DTMF_COUNT_SHIFT) | self.reserved.get() as u8;
        buf[HEADER_LEN + 2..need].copy_from_slice(&self.dtmf_chars);
        Ok(need)
    }
}

impl crate::traits::sealed::Sealed for DtmfDescriptor {}

impl SpliceDescriptorDef<'_> for DtmfDescriptor {
    const TAG: u8 = TAG;
    const IDENTIFIER: u32 = CUEI;
    const NAME: &'static str = "DTMF";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn round_trip() {
        let d = DtmfDescriptor {
            identifier: CUEI,
            preroll: 40,
            dtmf_chars: vec![b'1', b'2', b'3', b'*'],
            ..DtmfDescriptor::default()
        };
        let bytes = d.try_to_bytes().unwrap();
        assert_eq!(bytes[0], TAG);
        let back = DtmfDescriptor::parse(&bytes).unwrap();
        assert_eq!(d, back);
        assert_eq!(back.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn preroll_duration_is_in_tenths_of_a_second() {
        use core::time::Duration;
        let at = |preroll| DtmfDescriptor {
            preroll,
            ..DtmfDescriptor::default()
        };
        assert_eq!(at(0).preroll_duration(), Duration::ZERO);
        assert_eq!(at(40).preroll_duration(), Duration::from_secs(4));
        assert_eq!(at(255).preroll_duration(), Duration::from_millis(25_500));
    }

    #[test]
    fn round_trip_empty_chars() {
        let d = DtmfDescriptor::default();
        let back = DtmfDescriptor::parse(&d.try_to_bytes().unwrap()).unwrap();
        assert_eq!(d, back);
    }

    /// R12-10: reserved bits written as zero survive a round trip.
    #[test]
    fn zero_reserved_bits_round_trip() {
        let mut bytes = DtmfDescriptor {
            dtmf_chars: b"12".to_vec(),
            ..DtmfDescriptor::default()
        }
        .try_to_bytes()
        .unwrap();
        bytes[HEADER_LEN + DTMF_COUNT_OFFSET] &= !DTMF_RESERVED_BITS;
        let parsed = DtmfDescriptor::parse(&bytes).unwrap();
        assert_eq!(parsed.reserved.get(), 0);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }
}
