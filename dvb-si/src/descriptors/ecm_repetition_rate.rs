//! ECM Repetition Rate Descriptor — ETSI EN 301 192 §9.7, Table 44 (tag 0x78).
//!
//! Carried in the PMT to advertise the maximum interval between ECMs for a
//! given CA system. Per private/specs-verified/dvb/dvb-si/descriptors/en_301_192/44-ecm-repetition-rate-descriptor.md "Table 44 — ECM repetition rate
//! descriptor" (PDF p. 56) the body is: CA_system_ID(16) +
//! ECM_repetition_rate(16) + trailing private_data_byte run.

pub use super::ca::ca_system_name;
use super::descriptor_body;
use crate::error::{Error, Result};
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for ECM_repetition_rate_descriptor.
pub const TAG: u8 = 0x78;
const HEADER_LEN: usize = 2;
const FIXED_LEN: usize = 4;

/// ECM Repetition Rate Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct EcmRepetitionRateDescriptor<'a> {
    /// 16-bit CA_system_ID this rate applies to.
    pub ca_system_id: u16,
    /// 16-bit ECM_repetition_rate (max ms between successive ECMs).
    pub ecm_repetition_rate: u16,
    /// Trailing private_data bytes.
    pub private_data: &'a [u8],
}

impl<'a> Parse<'a> for EcmRepetitionRateDescriptor<'a> {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "EcmRepetitionRateDescriptor",
            "unexpected tag for ECM_repetition_rate_descriptor",
        )?;
        let (fixed, private_data) =
            body.split_first_chunk::<FIXED_LEN>()
                .ok_or(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "ECM_repetition_rate_descriptor body shorter than 4 bytes",
                })?;
        let [
            ca_system_id_hi,
            ca_system_id_lo,
            ecm_repetition_rate_hi,
            ecm_repetition_rate_lo,
        ] = *fixed;
        let ca_system_id = u16::from_be_bytes([ca_system_id_hi, ca_system_id_lo]);
        let ecm_repetition_rate =
            u16::from_be_bytes([ecm_repetition_rate_hi, ecm_repetition_rate_lo]);
        Ok(Self {
            ca_system_id,
            ecm_repetition_rate,
            private_data,
        })
    }
}

impl Serialize for EcmRepetitionRateDescriptor<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + FIXED_LEN + self.private_data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        if FIXED_LEN + self.private_data.len() > u8::MAX as usize {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "ECM_repetition_rate_descriptor body exceeds 255 bytes",
            });
        }
        let len = self.serialized_len();
        need_out(buf, len, "EcmRepetitionRateDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, FIXED_LEN + self.private_data.len())?;
        buf[2..4].copy_from_slice(&self.ca_system_id.to_be_bytes());
        buf[4..6].copy_from_slice(&self.ecm_repetition_rate.to_be_bytes());
        buf[HEADER_LEN + FIXED_LEN..len].copy_from_slice(self.private_data);
        Ok(len)
    }
}
impl<'a> crate::traits::DescriptorDef<'a> for EcmRepetitionRateDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "ECM_REPETITION_RATE";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_no_private_data() {
        let bytes = [TAG, 4, 0x06, 0x48, 0x01, 0xF4];
        let d = EcmRepetitionRateDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.ca_system_id, 0x0648);
        assert_eq!(d.ecm_repetition_rate, 500);
        assert!(d.private_data.is_empty());
    }

    #[test]
    fn parse_with_private_data() {
        let bytes = [TAG, 6, 0x05, 0x00, 0x00, 0xC8, 0xAA, 0xBB];
        let d = EcmRepetitionRateDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.ca_system_id, 0x0500);
        assert_eq!(d.ecm_repetition_rate, 200);
        assert_eq!(d.private_data, &[0xAA, 0xBB]);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        assert!(matches!(
            EcmRepetitionRateDescriptor::parse(&[0x77, 4, 0, 0, 0, 0]).unwrap_err(),
            Error::InvalidDescriptor { tag: 0x77, .. }
        ));
    }

    #[test]
    fn parse_rejects_body_too_short() {
        let bytes = [TAG, 3, 0, 0, 0];
        assert!(matches!(
            EcmRepetitionRateDescriptor::parse(&bytes).unwrap_err(),
            Error::InvalidDescriptor { .. }
        ));
    }

    #[test]
    fn parse_rejects_length_overrunning_buffer() {
        let bytes = [TAG, 6, 0, 0, 0, 0];
        assert!(matches!(
            EcmRepetitionRateDescriptor::parse(&bytes).unwrap_err(),
            Error::BufferTooShort(..)
        ));
    }

    #[test]
    fn serialize_round_trip() {
        let d = EcmRepetitionRateDescriptor {
            ca_system_id: 0x0B00,
            ecm_repetition_rate: 1000,
            private_data: &[0x01, 0x02],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(EcmRepetitionRateDescriptor::parse(&buf).unwrap(), d);
    }

    #[test]
    fn serialize_rejects_too_small_buffer() {
        let d = EcmRepetitionRateDescriptor {
            ca_system_id: 0,
            ecm_repetition_rate: 0,
            private_data: &[],
        };
        let mut buf = vec![0u8; 3];
        assert!(matches!(
            d.serialize_into(&mut buf).unwrap_err(),
            Error::OutputBufferTooSmall(..)
        ));
    }

    #[test]
    fn serialize_accepts_the_255_byte_body_and_rejects_the_rest() {
        // FIXED_LEN(4) + 251 private bytes = 255.
        let private = vec![0x11u8; 251];
        let ok = EcmRepetitionRateDescriptor {
            ca_system_id: 0x1000,
            ecm_repetition_rate: 100,
            private_data: &private,
        };
        let mut out = vec![0u8; ok.serialized_len()];
        ok.serialize_into(&mut out).unwrap();
        assert_eq!(out[1], 255);
        assert_eq!(EcmRepetitionRateDescriptor::parse(&out).unwrap(), ok);

        // 256 and 257 both overrun the 8-bit length.
        for len in [252usize, 253] {
            let private = vec![0x11u8; len];
            let bad = EcmRepetitionRateDescriptor {
                ca_system_id: 0x1000,
                ecm_repetition_rate: 100,
                private_data: &private,
            };
            let mut out = vec![0u8; bad.serialized_len()];
            assert!(matches!(
                bad.serialize_into(&mut out),
                Err(Error::InvalidDescriptor { tag: TAG, .. })
            ));
        }
    }
}
