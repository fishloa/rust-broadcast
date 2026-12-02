//! CA Info objects — ETSI EN 50221 §8.4.3.1-8.4.3.2, Tables 23-24 (PDF p. 29).
//!
//! - `ca_info_enq` (`9F 80 30`, Table 23) — header-only enquiry.
//! - `ca_info` (`9F 80 31`, Table 24) — list of supported `CA_system_id`s.

use crate::error::{Error, Result};
use crate::tag::{self, ApduTag};
use crate::traits::ApduDef;
use alloc::vec::Vec;
use broadcast_core::{Parse, Serialize};

/// Bytes of one `CA_system_id` (Table 24).
const CA_SYSTEM_ID_LEN: usize = core::mem::size_of::<u16>();

/// `ca_info_enq()` — header-only enquiry (Table 23).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct CaInfoEnq {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`](crate::length::LengthForm::Minimal) for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,
}

/// `ca_info()` reply — the `CA_system_id`s this application supports (Table 24).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct CaInfo {
    /// How the `length_field` was coded on the wire: a non-minimal long form
    /// (e.g. `82 00 09`) is preserved so the object re-serializes
    /// byte-for-byte; [`LengthForm::Minimal`](crate::length::LengthForm::Minimal) for a hand-built value.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub length_form: crate::length::LengthForm,

    /// Supported `CA_system_id` values (ETSI TS 101 162), in wire order.
    pub ca_system_ids: Vec<u16>,
}

impl<'a> Parse<'a> for CaInfoEnq {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let length_form = super::parse_empty_apdu(bytes, tag::CA_INFO_ENQ, "ca_info_enq")?;
        Ok(Self { length_form })
    }
}
impl Serialize for CaInfoEnq {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        super::empty_apdu_len(self.length_form)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        super::serialize_empty_apdu(tag::CA_INFO_ENQ, self.length_form, buf)
    }
}
impl crate::traits::sealed::Sealed for CaInfoEnq {}
impl ApduDef<'_> for CaInfoEnq {
    const TAG: ApduTag = tag::CA_INFO_ENQ;
    const NAME: &'static str = "CA_INFO_ENQ";
}

impl<'a> Parse<'a> for CaInfo {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (length_form, body) = super::parse_apdu_header(bytes, tag::CA_INFO, "ca_info")?;
        if !body.len().is_multiple_of(CA_SYSTEM_ID_LEN) {
            return Err(Error::InvalidObject {
                what: "ca_info",
                reason: "body length is not a multiple of 2",
            });
        }
        let ca_system_ids = body
            .chunks_exact(CA_SYSTEM_ID_LEN)
            .map(|c| broadcast_core::wire::Reader::at(c, 0).u16("CA_system_id"))
            .collect::<core::result::Result<_, broadcast_core::error::BufferTooShort>>()?;
        Ok(Self {
            length_form,
            ca_system_ids,
        })
    }
}

impl Serialize for CaInfo {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        super::apdu_len(
            self.ca_system_ids.len() * CA_SYSTEM_ID_LEN,
            self.length_form,
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body_len = self.ca_system_ids.len() * CA_SYSTEM_ID_LEN;
        let mut pos = super::write_apdu_header(tag::CA_INFO, body_len, self.length_form, buf)?;
        for id in &self.ca_system_ids {
            buf[pos..pos + CA_SYSTEM_ID_LEN].copy_from_slice(&id.to_be_bytes());
            pos += CA_SYSTEM_ID_LEN;
        }
        Ok(pos)
    }
}

impl crate::traits::sealed::Sealed for CaInfo {}

impl ApduDef<'_> for CaInfo {
    const TAG: ApduTag = tag::CA_INFO;
    const NAME: &'static str = "CA_INFO";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enq_round_trip() {
        let bytes = CaInfoEnq::default().try_to_bytes().unwrap();
        assert_eq!(bytes, [0x9F, 0x80, 0x30, 0x00]);
        assert_eq!(CaInfoEnq::parse(&bytes).unwrap(), CaInfoEnq::default());
    }

    #[test]
    fn ca_info_multi_round_trips() {
        let info = CaInfo {
            length_form: crate::length::LengthForm::Minimal,
            ca_system_ids: alloc::vec![0x0500, 0x0B00, 0x1801],
        };
        let bytes = info.try_to_bytes().unwrap();
        assert_eq!(&bytes[..4], &[0x9F, 0x80, 0x31, 0x06]); // len 6
        let parsed = CaInfo::parse(&bytes).unwrap();
        assert_eq!(parsed, info);
        assert_eq!(parsed.ca_system_ids.len(), 3);
    }

    #[test]
    fn mutating_id_changes_bytes() {
        let info = CaInfo {
            length_form: crate::length::LengthForm::Minimal,
            ca_system_ids: alloc::vec![0x0500],
        };
        let a = info.try_to_bytes().unwrap();
        let mut other = info.clone();
        other.ca_system_ids[0] = 0x0B00;
        assert_ne!(a, other.try_to_bytes().unwrap());
    }
}
