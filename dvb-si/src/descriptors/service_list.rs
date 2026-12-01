//! Service List Descriptor — ETSI EN 300 468 V1.20.1 §6.2.35 (tag 0x41).
//!
//! Carried inside NIT/BAT transport_stream_loop second descriptor loop.
//! Enumerates the service_id/service_type pairs available on the TS.

use super::descriptor_body;
use super::service::ServiceType;
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for service_list_descriptor.
pub const TAG: u8 = 0x41;
const HEADER_LEN: usize = 2;
const ENTRY_LEN: usize = 3;
/// Offset of `service_type` in an entry.
const SERVICE_TYPE_OFFSET: usize = 2;

/// One (service_id, service_type) pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ServiceListEntry {
    /// DVB service_id (matches program_number in PAT).
    pub service_id: u16,
    /// service_type (ETSI Table 89).
    pub service_type: ServiceType,
}

/// Service List Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ServiceListDescriptor {
    /// Entries in wire order.
    pub entries: Vec<ServiceListEntry>,
}

impl<'a> Parse<'a> for ServiceListDescriptor {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "ServiceListDescriptor",
            "unexpected tag for service_list_descriptor",
        )?;
        if body.len() % ENTRY_LEN != 0 {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "descriptor_length must be a multiple of 3",
            });
        }
        let mut entries = Vec::with_capacity(body.len() / ENTRY_LEN);
        for chunk in body.chunks_exact(ENTRY_LEN) {
            let service_id = crate::wire::be_u16(chunk, 0, "service_list")?;
            let service_type = ServiceType::from_u8(chunk[SERVICE_TYPE_OFFSET]);
            entries.push(ServiceListEntry {
                service_id,
                service_type,
            });
        }
        Ok(Self { entries })
    }
}

impl Serialize for ServiceListDescriptor {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + ENTRY_LEN * self.entries.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ServiceListDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, len - HEADER_LEN)?;
        let mut offset = HEADER_LEN;
        for entry in &self.entries {
            buf[offset..offset + SERVICE_TYPE_OFFSET]
                .copy_from_slice(&entry.service_id.to_be_bytes());
            buf[offset + SERVICE_TYPE_OFFSET] = entry.service_type.to_u8();
            offset += ENTRY_LEN;
        }
        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for ServiceListDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "SERVICE_LIST";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_single_entry() {
        let bytes = [TAG, 3, 0x00, 0x01, 0x01];
        let d = ServiceListDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.entries.len(), 1);
        assert_eq!(d.entries[0].service_id, 1);
        assert_eq!(d.entries[0].service_type, ServiceType::DigitalTelevision);
    }

    #[test]
    fn parse_multiple_entries_preserves_order() {
        let bytes = [TAG, 9, 0x00, 0x01, 0x01, 0x00, 0x02, 0x02, 0x00, 0x03, 0x03];
        let d = ServiceListDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.entries.len(), 3);
        assert_eq!(d.entries[0].service_id, 1);
        assert_eq!(d.entries[0].service_type, ServiceType::DigitalTelevision);
        assert_eq!(d.entries[1].service_id, 2);
        assert_eq!(d.entries[1].service_type, ServiceType::DigitalRadioSound);
        assert_eq!(d.entries[2].service_id, 3);
        assert_eq!(d.entries[2].service_type, ServiceType::Teletext);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = ServiceListDescriptor::parse(&[0x42, 3, 0x00, 0x01, 0x01]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x42, .. }));
    }

    #[test]
    fn parse_rejects_length_not_multiple_of_3() {
        let bytes = [TAG, 4, 0x00, 0x01, 0x01, 0xFF];
        let err = ServiceListDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: TAG, .. }));
    }

    #[test]
    fn parse_rejects_truncated_body() {
        let bytes = [TAG, 6, 0x00, 0x01];
        let err = ServiceListDescriptor::parse(&bytes).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn empty_descriptor_valid() {
        let bytes = [TAG, 0];
        let d = ServiceListDescriptor::parse(&bytes).unwrap();
        assert!(d.entries.is_empty());
    }

    #[test]
    fn serialize_round_trip() {
        let d = ServiceListDescriptor {
            entries: vec![
                ServiceListEntry {
                    service_id: 1,
                    service_type: ServiceType::DigitalTelevision,
                },
                ServiceListEntry {
                    service_id: 0x0102,
                    service_type: ServiceType::NvodReference,
                },
            ],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let re = ServiceListDescriptor::parse(&buf).unwrap();
        assert_eq!(d, re);
    }
}
