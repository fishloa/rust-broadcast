//! NVOD Reference Descriptor — ETSI EN 300 468 V1.20.1 §6.2.26 (tag 0x4B).
//!
//! Table 80 (PDF p. 96). Carried in the SDT for an NVOD reference service.
//! Body is a loop of (transport_stream_id, original_network_id, service_id)
//! triples, each identifying one of the time-shifted NVOD services.

use super::descriptor_body;
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for NVOD_reference_descriptor.
pub const TAG: u8 = 0x4B;
const HEADER_LEN: usize = 2;
const ENTRY_LEN: usize = 6;
/// Maximum body length expressible in the 8-bit `descriptor_length` field.
const MAX_BODY_LEN: usize = u8::MAX as usize;
/// Offset of `original_network_id` in an entry.
const ORIGINAL_NETWORK_ID_OFFSET: usize = size_of::<u16>();
/// Offset of `service_id` in an entry.
const SERVICE_ID_OFFSET: usize = 2 * size_of::<u16>();

/// One NVOD reference triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct NvodReferenceEntry {
    /// transport_stream_id carrying the referenced service.
    pub transport_stream_id: u16,
    /// original_network_id of the referenced service.
    pub original_network_id: u16,
    /// service_id of the referenced NVOD time-shifted service.
    pub service_id: u16,
}

/// NVOD Reference Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct NvodReferenceDescriptor {
    /// Reference triples in wire order.
    pub entries: Vec<NvodReferenceEntry>,
}

impl<'a> Parse<'a> for NvodReferenceDescriptor {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "NvodReferenceDescriptor",
            "unexpected tag for NVOD_reference_descriptor",
        )?;
        if body.len() % ENTRY_LEN != 0 {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "descriptor_length must be a multiple of 6",
            });
        }
        let mut entries = Vec::with_capacity(body.len() / ENTRY_LEN);
        for chunk in body.chunks_exact(ENTRY_LEN) {
            entries.push(NvodReferenceEntry {
                transport_stream_id: crate::wire::be_u16(chunk, 0, "nvod_reference")?,
                original_network_id: crate::wire::be_u16(
                    chunk,
                    ORIGINAL_NETWORK_ID_OFFSET,
                    "nvod_reference",
                )?,
                service_id: crate::wire::be_u16(chunk, SERVICE_ID_OFFSET, "nvod_reference")?,
            });
        }
        Ok(Self { entries })
    }
}

impl Serialize for NvodReferenceDescriptor {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + ENTRY_LEN * self.entries.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "NvodReferenceDescriptor")?;
        let body_len = ENTRY_LEN * self.entries.len();
        // 8-bit descriptor_length field: error rather than silently truncate.
        if body_len > MAX_BODY_LEN {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "NVOD_reference_descriptor body exceeds 255 bytes",
            });
        }
        crate::descriptors::write_descriptor_header(buf, TAG, body_len)?;
        let mut pos = HEADER_LEN;
        for e in &self.entries {
            buf[pos..pos + ORIGINAL_NETWORK_ID_OFFSET]
                .copy_from_slice(&e.transport_stream_id.to_be_bytes());
            buf[pos + ORIGINAL_NETWORK_ID_OFFSET..pos + SERVICE_ID_OFFSET]
                .copy_from_slice(&e.original_network_id.to_be_bytes());
            buf[pos + SERVICE_ID_OFFSET..pos + ENTRY_LEN]
                .copy_from_slice(&e.service_id.to_be_bytes());
            pos += ENTRY_LEN;
        }
        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for NvodReferenceDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "NVOD_REFERENCE";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_single_triple() {
        let bytes = [TAG, 6, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03];
        let d = NvodReferenceDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.entries.len(), 1);
        assert_eq!(d.entries[0].transport_stream_id, 1);
        assert_eq!(d.entries[0].original_network_id, 2);
        assert_eq!(d.entries[0].service_id, 3);
    }

    #[test]
    fn parse_multiple_triples_preserves_order() {
        let bytes = [
            TAG, 12, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x04, 0x00, 0x05, 0x00, 0x06,
        ];
        let d = NvodReferenceDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.entries.len(), 2);
        assert_eq!(d.entries[1].transport_stream_id, 4);
        assert_eq!(d.entries[1].original_network_id, 5);
        assert_eq!(d.entries[1].service_id, 6);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        assert!(matches!(
            NvodReferenceDescriptor::parse(&[0x4C, 6, 0, 0, 0, 0, 0, 0]).unwrap_err(),
            Error::InvalidDescriptor { tag: 0x4C, .. }
        ));
    }

    #[test]
    fn parse_rejects_short_buffer() {
        let bytes = [TAG, 12, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03];
        assert!(matches!(
            NvodReferenceDescriptor::parse(&bytes).unwrap_err(),
            Error::BufferTooShort(..)
        ));
    }

    #[test]
    fn parse_rejects_length_not_multiple_of_6() {
        let bytes = [TAG, 5, 0x00, 0x01, 0x00, 0x02, 0x00];
        assert!(matches!(
            NvodReferenceDescriptor::parse(&bytes).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
    }

    #[test]
    fn empty_descriptor_valid() {
        let d = NvodReferenceDescriptor::parse(&[TAG, 0]).unwrap();
        assert!(d.entries.is_empty());
    }

    #[test]
    fn serialize_round_trip() {
        let d = NvodReferenceDescriptor {
            entries: vec![
                NvodReferenceEntry {
                    transport_stream_id: 0x1234,
                    original_network_id: 0x5678,
                    service_id: 0x9ABC,
                },
                NvodReferenceEntry {
                    transport_stream_id: 0x0001,
                    original_network_id: 0x0002,
                    service_id: 0x0003,
                },
            ],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(NvodReferenceDescriptor::parse(&buf).unwrap(), d);
    }

    #[test]
    fn serialize_rejects_over_range_body() {
        // 43 triples = 258 body bytes, past the u8 length field.
        let d = NvodReferenceDescriptor {
            entries: vec![
                NvodReferenceEntry {
                    transport_stream_id: 1,
                    original_network_id: 2,
                    service_id: 3,
                };
                43
            ],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        assert!(matches!(
            d.serialize_into(&mut buf).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
    }
}
