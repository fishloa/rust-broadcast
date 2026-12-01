//! Private Data Indicator Descriptor — ISO/IEC 13818-1 §2.6.28 (tag 0x0F).
//!
//! Carries a 4-byte `private_data_indicator` field whose semantics are
//! defined by the user (§2.6.28 gives it no registry of its own — unlike
//! DVB's own `private_data_specifier_descriptor`, tag 0x5F, whose value
//! space [`crate::descriptors::private_data_specifier::private_data_specifier_name`]
//! resolves. This module used to re-export that lookup for this field too
//! (r03-W16), which is semantically wrong: a 13818-1 `private_data_indicator`
//! is not drawn from the DVB PDS registry).

use super::descriptor_body;
use crate::error::{Error, Result};
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for private_data_indicator_descriptor.
pub const TAG: u8 = 0x0F;
const HEADER_LEN: usize = 2;
const BODY_LEN: u8 = 4;

/// Private Data Indicator Descriptor.
///
/// The `private_data_specifier` is a 32-bit value assigned by a standards body
/// or industry consortium to identify the organization that defined the private
/// data format used in the associated elementary stream.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PrivateDataIndicatorDescriptor {
    /// 32-bit registered private_data_specifier (ETSI Table 85, PDF p. 98).
    pub private_data_specifier: u32,
}

impl<'a> Parse<'a> for PrivateDataIndicatorDescriptor {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "PrivateDataIndicatorDescriptor",
            "unexpected tag for private_data_indicator_descriptor",
        )?;
        if body.len() != BODY_LEN as usize {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "private_data_indicator_descriptor length must equal 4",
            });
        }
        let (hdr, _) =
            body.split_first_chunk::<{ size_of::<u32>() }>()
                .ok_or(Error::InvalidDescriptor {
                    tag: TAG,
                    reason: "private_data_indicator_descriptor length must equal 4",
                })?;
        let private_data_specifier = u32::from_be_bytes(*hdr);
        Ok(Self {
            private_data_specifier,
        })
    }
}

impl Serialize for PrivateDataIndicatorDescriptor {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN + BODY_LEN as usize
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "PrivateDataIndicatorDescriptor")?;
        buf[0] = TAG;
        buf[1] = BODY_LEN;
        buf[HEADER_LEN..HEADER_LEN + usize::from(BODY_LEN)]
            .copy_from_slice(&self.private_data_specifier.to_be_bytes());
        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for PrivateDataIndicatorDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "PRIVATE_DATA_INDICATOR";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_private_data_specifier() {
        let bytes = [TAG, 4, 0x00, 0x00, 0x00, 0x01];
        let d = PrivateDataIndicatorDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.private_data_specifier, 0x0000_0001);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = PrivateDataIndicatorDescriptor::parse(&[0x10, 4, 0, 0, 0, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x10, .. }));
    }

    #[test]
    fn parse_rejects_wrong_length() {
        let bytes = [TAG, 3, 0, 0, 0, 0];
        let err = PrivateDataIndicatorDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { .. }));
    }

    #[test]
    fn parse_rejects_short_buffer() {
        let err = PrivateDataIndicatorDescriptor::parse(&[TAG]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn serialize_round_trip() {
        let d = PrivateDataIndicatorDescriptor {
            private_data_specifier: 0xAABB_CCDD,
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let reparsed = PrivateDataIndicatorDescriptor::parse(&buf).unwrap();
        assert_eq!(d, reparsed);
    }

    #[test]
    fn descriptor_length_matches_payload() {
        let d = PrivateDataIndicatorDescriptor {
            private_data_specifier: 0x0000_0001,
        };
        assert_eq!(d.serialized_len() - 2, 4);
    }
}
