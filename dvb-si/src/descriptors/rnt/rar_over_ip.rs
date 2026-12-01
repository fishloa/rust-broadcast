//! RAR over IP descriptor — ETSI TS 102 323 V1.4.1 §5.3.6 Table 13 (RNT tag
//! 0x41).
//!
//! Encapsulates a RAR for a CRID authority whose data can be found via an IP
//! network. Permitted in the CRID authority descriptor loop of an RNT section
//! (Table 4); tag 0x41 here overrides the SI meaning of that tag
//! (`service_list_descriptor`) inside an RNT. The 1-bit `reserved` "shall be
//! set to '1'" (clause 5.3.6): parse is tolerant, the parsed bit is preserved
//! on serialize, a hand-built descriptor uses `1`.

use crate::descriptors::mjd_time::{MJD_BCD_LEN, MjdBcdTime};
use crate::descriptors::{descriptor_body, write_descriptor_header};
use crate::error::{Error, Result};
use crate::text::DvbText;
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for RAR_over_IP_descriptor (RNT namespace).
pub const TAG: u8 = 0x41;
const HEADER_LEN: usize = 2;
/// first/last valid date, weighting+flags byte, url_length.
const FIXED_LEN: usize = 2 * MJD_BCD_LEN + 2;
/// Offset of the weighting+flags byte in the body.
const FLAGS_OFFSET: usize = 2 * MJD_BCD_LEN;
/// Offset of `url_length` in the body.
const URL_LENGTH_OFFSET: usize = FLAGS_OFFSET + 1;
const WEIGHTING_SHIFT: u8 = 2;
const WEIGHTING_MASK: u8 = 0x3F;
const COMPLETE_FLAG: u8 = 0x02;
const RESERVED_MASK: u8 = 0x01;
/// Default of the 1-bit `reserved`: `1` (TS 102 323 §5.3.6 "Reserved bits shall
/// be set to '1'").
pub const RESERVED_DEFAULT: ReservedOnes<1> = ReservedOnes::<1>::FILL;

/// RAR over IP descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct RarOverIpDescriptor<'a> {
    /// `first_valid_date` — first date the reference can be used (40-bit
    /// MJD+BCD).
    pub first_valid_date: MjdBcdTime,
    /// `last_valid_date` — first date the reference can no longer be used.
    pub last_valid_date: MjdBcdTime,
    /// `weighting` (6 bits) — order hint; the largest is tried first.
    pub weighting: u8,
    /// `complete_flag` — the referenced CRI data is complete.
    pub complete_flag: bool,
    /// `reserved` (1 bit, right-aligned). Captured on parse and re-emitted
    /// verbatim; [`Self::new`] defaults to [`RESERVED_DEFAULT`].
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedOnes<1>,
    /// `url_char`s — where CRIDs of this authority can be resolved.
    pub url: DvbText<'a>,
    /// Bytes after the URL inside `descriptor_length`; the spec defines none
    /// (kept for byte-identical re-serialization).
    pub trailing: &'a [u8],
}

impl<'a> RarOverIpDescriptor<'a> {
    /// Build a descriptor with the spec-default reserved bit.
    #[must_use]
    pub fn new(
        first_valid_date: MjdBcdTime,
        last_valid_date: MjdBcdTime,
        weighting: u8,
        complete_flag: bool,
        url: DvbText<'a>,
    ) -> Self {
        Self {
            first_valid_date,
            last_valid_date,
            weighting,
            complete_flag,
            reserved: ReservedOnes::FILL,
            url,
            trailing: &[],
        }
    }
}

impl<'a> Parse<'a> for RarOverIpDescriptor<'a> {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "RarOverIpDescriptor",
            "unexpected tag for RAR_over_IP_descriptor",
        )?;
        if body.len() < FIXED_LEN {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "RAR_over_IP_descriptor body shorter than 12 bytes",
            });
        }
        let flags = body[FLAGS_OFFSET];
        let url_len = usize::from(body[URL_LENGTH_OFFSET]);
        let url_end = FIXED_LEN + url_len;
        if url_end > body.len() {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "url_length runs past descriptor end",
            });
        }
        Ok(Self {
            first_valid_date: MjdBcdTime::read(body, 0, "first_valid_date")?,
            last_valid_date: MjdBcdTime::read(body, MJD_BCD_LEN, "last_valid_date")?,
            weighting: flags >> WEIGHTING_SHIFT,
            complete_flag: flags & COMPLETE_FLAG != 0,
            reserved: ReservedOnes::from_bits(u64::from(flags & RESERVED_MASK)),
            url: DvbText::new(&body[FIXED_LEN..url_end]),
            trailing: &body[url_end..],
        })
    }
}

impl Serialize for RarOverIpDescriptor<'_> {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + FIXED_LEN + self.url.len() + self.trailing.len()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "RarOverIpDescriptor")?;
        let weighting = broadcast_core::len::fit_mask(self.weighting, WEIGHTING_MASK, "weighting")?;
        let reserved = self.reserved.get() as u8;
        let url_len = broadcast_core::len::fit_u8(self.url.len(), "url_length")?;
        write_descriptor_header(buf, TAG, len - HEADER_LEN)?;
        let b = &mut buf[HEADER_LEN..];
        self.first_valid_date.write(b, 0);
        self.last_valid_date.write(b, MJD_BCD_LEN);
        let mut flags = (weighting << WEIGHTING_SHIFT) | reserved;
        if self.complete_flag {
            flags |= COMPLETE_FLAG;
        }
        b[FLAGS_OFFSET] = flags;
        b[URL_LENGTH_OFFSET] = url_len;
        let url_end = FIXED_LEN + self.url.len();
        b[FIXED_LEN..url_end].copy_from_slice(self.url.raw());
        b[url_end..url_end + self.trailing.len()].copy_from_slice(self.trailing);
        Ok(len)
    }
}

impl<'a> crate::traits::DescriptorDef<'a> for RarOverIpDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "RAR_OVER_IP";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    fn sample(flags: u8) -> Vec<u8> {
        let mut v = vec![TAG, 0];
        v.extend_from_slice(&[0xC0, 0x79, 0x12, 0x00, 0x00]);
        v.extend_from_slice(&[0xC0, 0x80, 0x23, 0x59, 0x59]);
        v.push(flags);
        let url = b"http://crid.example/rar";
        v.push(url.len() as u8);
        v.extend_from_slice(url);
        v[1] = (v.len() - 2) as u8;
        v
    }

    #[test]
    fn parse_and_round_trip() {
        // weighting 9, complete, reserved 1.
        let bytes = sample((9 << 2) | 0x02 | 0x01);
        let d = RarOverIpDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.weighting, 9);
        assert!(d.complete_flag);
        assert_eq!(d.reserved, ReservedOnes::from_bits(1));
        assert_eq!(d.url.raw(), b"http://crid.example/rar");
        let mut out = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut out).unwrap();
        assert_eq!(out, bytes);
    }

    #[test]
    fn off_spec_reserved_zero_is_preserved() {
        let bytes = sample(9 << 2);
        let d = RarOverIpDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.reserved, ReservedOnes::from_bits(0));
        let mut out = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut out).unwrap();
        assert_eq!(out, bytes);
        let built = RarOverIpDescriptor::new(
            d.first_valid_date,
            d.last_valid_date,
            1,
            false,
            DvbText::new(b"u"),
        );
        assert_eq!(built.reserved, RESERVED_DEFAULT);
    }

    #[test]
    fn trailing_and_errors() {
        let mut bytes = sample(0x01);
        bytes.push(0xEE);
        bytes[1] += 1;
        let d = RarOverIpDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.trailing, &[0xEE]);
        let mut out = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut out).unwrap();
        assert_eq!(out, bytes);
        let mut over = sample(0x01);
        over[2 + 11] = 200;
        assert!(matches!(
            &(RarOverIpDescriptor::parse(&over)),
            Err(crate::error::Error::InvalidDescriptor { .. })
        ));
        assert!(matches!(
            &(RarOverIpDescriptor::parse(&[TAG, 2, 0, 0])),
            Err(crate::error::Error::InvalidDescriptor { .. })
        ));
        assert!(matches!(
            &(RarOverIpDescriptor::parse(&[0x40, 0])),
            Err(crate::error::Error::InvalidDescriptor { .. })
        ));
    }

    /// The field is 1 bit wide, so a wider value is unrepresentable and cannot
    /// spill into the weighting/flag bits below it.
    #[test]
    fn reserved_cannot_hold_more_than_one_bit() {
        let bytes = sample(0);
        let mut d = RarOverIpDescriptor::parse(&bytes).unwrap();
        d.reserved = ReservedOnes::from_bits(0xFF);
        assert_eq!(d.reserved.get(), 0x01);
    }
}
