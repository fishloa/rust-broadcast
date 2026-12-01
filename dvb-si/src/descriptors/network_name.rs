//! Network Name Descriptor — ETSI EN 300 468 V1.20.1 §6.2.27 (tag 0x40).

use crate::error::Result;
use crate::text::DvbText;
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

use super::descriptor_body;

/// Wire tag for the Network Name Descriptor.
pub const TAG: u8 = 0x40;

/// Header length (tag byte + length byte, no payload).
pub const HEADER_LEN: usize = 2;

/// Network Name Descriptor (tag 0x40). Carries the human-readable name of
/// a DVB network in its NIT's `network_descriptors_loop`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct NetworkNameDescriptor<'a> {
    /// DVB Annex-A encoded network name (EN 300 468 §6.2.27).
    pub network_name: DvbText<'a>,
}

impl<'a> Parse<'a> for NetworkNameDescriptor<'a> {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "NetworkNameDescriptor",
            "unexpected tag for network_name_descriptor",
        )?;
        Ok(NetworkNameDescriptor {
            network_name: DvbText::new(body),
        })
    }
}

impl Serialize for NetworkNameDescriptor<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + self.network_name.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "NetworkNameDescriptor")?;

        crate::descriptors::write_descriptor_header(buf, TAG, self.network_name.len())?;
        buf[HEADER_LEN..need].copy_from_slice(self.network_name.raw());

        Ok(need)
    }
}
impl<'a> crate::traits::DescriptorDef<'a> for NetworkNameDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "NETWORK_NAME";
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use alloc::{vec, vec::Vec};

    /// Encode a 4-byte name, confirm parse extracts it.
    #[test]
    fn parse_extracts_network_name() {
        let raw: Vec<u8> = vec![
            TAG, 0x04, // length = 4
            b'E', b'U', b'T', b'E',
        ];
        let desc = NetworkNameDescriptor::parse(&raw).unwrap();
        assert_eq!(desc.network_name.raw(), b"EUTE");
    }

    /// Wrong tag byte should return InvalidDescriptor.
    #[test]
    fn parse_rejects_wrong_tag() {
        let raw: Vec<u8> = vec![
            0x41, // wrong tag
            0x04, b'E', b'U', b'T', b'E',
        ];
        let err = NetworkNameDescriptor::parse(&raw).unwrap_err();
        assert!(
            matches!(err, Error::InvalidDescriptor { tag: 0x41, .. }),
            "expected InvalidDescriptor(tag=0x41), got {err:?}"
        );
    }

    /// Only the tag byte — too short for the 2-byte header.
    #[test]
    fn parse_rejects_buffer_shorter_than_header() {
        let raw: &[u8] = &[0x40];
        let err = NetworkNameDescriptor::parse(raw).unwrap_err();
        assert!(
            matches!(
                err,
                Error::BufferTooShort(broadcast_core::error::BufferTooShort { need: 2, .. })
            ),
            "expected BufferTooShort(need=2), got {err:?}"
        );
    }

    /// Length byte says 5 but only 2 bytes follow — mismatch.
    #[test]
    fn parse_rejects_length_byte_overflowing_buffer() {
        let raw: Vec<u8> = vec![
            0x40, 0x05, // claims 5 bytes follow
            0xAA, 0xBB, // only 2 bytes available
        ];
        let err = NetworkNameDescriptor::parse(&raw).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    /// Parse → serialize → re-parse should yield an equal struct and
    /// identical bytes.
    #[test]
    fn serialize_round_trip_preserves_bytes() {
        let raw: Vec<u8> = vec![TAG, 0x04, b'E', b'U', b'T', b'E'];
        let parsed = NetworkNameDescriptor::parse(&raw).unwrap();
        let mut buf = vec![0u8; parsed.serialized_len()];
        let written = parsed.serialize_into(&mut buf).unwrap();
        assert_eq!(written, parsed.serialized_len());

        let reparsed = NetworkNameDescriptor::parse(&buf).unwrap();
        assert_eq!(parsed, reparsed);
        assert_eq!(&raw, &buf[..]);
    }

    /// Serialise into a buffer smaller than `serialized_len()` must fail.
    #[test]
    fn serialize_rejects_too_small_buffer() {
        let raw: Vec<u8> = vec![TAG, 0x04, b'E', b'U', b'T', b'E'];
        let parsed = NetworkNameDescriptor::parse(&raw).unwrap();
        let mut tiny = vec![0u8; 1];
        let err = parsed.serialize_into(&mut tiny).unwrap_err();
        assert!(
            matches!(err, Error::OutputBufferTooSmall(broadcast_core::error::OutputBufferTooSmall { need, .. }) if need == parsed.serialized_len()),
            "expected OutputBufferTooSmall(need={}), got {err:?}",
            parsed.serialized_len()
        );
    }

    /// Descriptor with no network name bytes is valid: `[0x40, 0x00]`.
    #[test]
    fn empty_network_name_is_valid() {
        let raw: &[u8] = &[TAG, 0x00];
        let desc = NetworkNameDescriptor::parse(raw).unwrap();
        assert!(desc.network_name.raw().is_empty());
    }

    /// `serialized_len() - 2` must equal `network_name.len()` cast to u8.
    #[test]
    fn descriptor_length_getter_matches_payload() {
        let raw: Vec<u8> = vec![TAG, 0x07, b'F', b'R', b'A', b'N', b'C', b'E', b'2'];
        let desc = NetworkNameDescriptor::parse(&raw).unwrap();
        assert_eq!(desc.serialized_len() - 2, { desc.network_name.raw().len() });
    }

    /// The `descriptor_length` header is an 8-bit field (#1129): a network
    /// name at exactly the 255-byte boundary still serializes and round-trips.
    #[test]
    fn serialize_at_max_descriptor_length_round_trips() {
        let name = vec![b'X'; 255];
        let desc = NetworkNameDescriptor {
            network_name: DvbText::new(&name),
        };
        let mut buf = vec![0u8; desc.serialized_len()];
        let written = desc.serialize_into(&mut buf).unwrap();
        assert_eq!(written, buf.len());
        assert_eq!(buf[1], 255);
        let reparsed = NetworkNameDescriptor::parse(&buf).unwrap();
        assert_eq!(desc, reparsed);
    }

    /// A network name one byte over the 8-bit `descriptor_length` field must
    /// return `Err`, never silently wrap `256 as u8 == 0` into a misframed
    /// descriptor (the pre-fix behaviour for #1129).
    #[test]
    fn serialize_rejects_descriptor_length_overflow() {
        let name = vec![b'X'; 256];
        let desc = NetworkNameDescriptor {
            network_name: DvbText::new(&name),
        };
        let mut buf = vec![0u8; desc.serialized_len()];
        let err = desc.serialize_into(&mut buf).unwrap_err();
        assert!(
            matches!(err, Error::FieldOverflow(_)),
            "expected FieldOverflow, got {err:?}"
        );
    }
}
