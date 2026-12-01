//! MultiplexBuffer Descriptor — ISO/IEC 13818-1 §2.6.52, Table 2-81 (tag 0x23).
//!
//! Two 24-bit uimsbf fields: MB_buffer_size and TB_leak_rate.

use super::descriptor_body;
use crate::error::{Error, Result};
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for MultiplexBuffer_descriptor.
pub const TAG: u8 = 0x23;
/// `MB_buffer_size` / `TB_leak_rate` are 24-bit uimsbf.
const MB_BUFFER_BITS: u32 = 24;
const TB_LEAK_BITS: u32 = 24;
const HEADER_LEN: usize = 2;
const BODY_LEN: u8 = 6;
/// Wire width of one 24-bit field.
const FIELD_LEN: usize = 3;
/// Offset of `TB_leak_rate` in the body.
const TB_LEAK_RATE_OFFSET: usize = FIELD_LEN;

/// MultiplexBuffer Descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MultiplexBufferDescriptor {
    /// MB_buffer_size, 24-bit uimsbf, in bytes.
    pub mb_buffer_size: u32,
    /// TB_leak_rate, 24-bit uimsbf, in units of 400 bits/s.
    pub tb_leak_rate: u32,
}

/// Decode a 24-bit big-endian field from its three wire bytes.
fn read_u24(bytes: &[u8]) -> u32 {
    let mut raw = [0u8; size_of::<u32>()];
    raw[1..].copy_from_slice(bytes);
    u32::from_be_bytes(raw)
}

impl<'a> Parse<'a> for MultiplexBufferDescriptor {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "MultiplexBufferDescriptor",
            "unexpected tag for MultiplexBuffer_descriptor",
        )?;
        if body.len() != BODY_LEN as usize {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "MultiplexBuffer_descriptor length must equal 6",
            });
        }
        let mb_buffer_size = read_u24(&body[..FIELD_LEN]);
        let tb_leak_rate = read_u24(&body[TB_LEAK_RATE_OFFSET..TB_LEAK_RATE_OFFSET + FIELD_LEN]);
        Ok(Self {
            mb_buffer_size,
            tb_leak_rate,
        })
    }
}

impl Serialize for MultiplexBufferDescriptor {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN + BODY_LEN as usize
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "MultiplexBufferDescriptor")?;
        let mb = broadcast_core::len::fit_bits(
            u64::from(self.mb_buffer_size),
            MB_BUFFER_BITS,
            "MB_buffer_size",
        )?;
        let tb = broadcast_core::len::fit_bits(
            u64::from(self.tb_leak_rate),
            TB_LEAK_BITS,
            "TB_leak_rate",
        )?;
        buf[0] = TAG;
        buf[1] = BODY_LEN;
        buf[HEADER_LEN..HEADER_LEN + FIELD_LEN].copy_from_slice(&(mb as u32).to_be_bytes()[1..]);
        buf[HEADER_LEN + TB_LEAK_RATE_OFFSET..HEADER_LEN + TB_LEAK_RATE_OFFSET + FIELD_LEN]
            .copy_from_slice(&(tb as u32).to_be_bytes()[1..]);
        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for MultiplexBufferDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "MULTIPLEX_BUFFER";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_extracts_fields() {
        let bytes = [TAG, 6, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC];
        let d = MultiplexBufferDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.mb_buffer_size, 0x00123456);
        assert_eq!(d.tb_leak_rate, 0x00789ABC);
    }

    #[test]
    fn parse_max_values() {
        let bytes = [TAG, 6, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        let d = MultiplexBufferDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.mb_buffer_size, 0x00FF_FFFF);
        assert_eq!(d.tb_leak_rate, 0x00FF_FFFF);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = MultiplexBufferDescriptor::parse(&[0x02, 6, 0, 0, 0, 0, 0, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x02, .. }));
    }

    #[test]
    fn parse_rejects_wrong_length() {
        let err = MultiplexBufferDescriptor::parse(&[TAG, 5, 0, 0, 0, 0, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { .. }));
    }

    #[test]
    fn parse_rejects_short_buffer() {
        let err = MultiplexBufferDescriptor::parse(&[TAG, 7, 0, 0]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn serialize_round_trip() {
        let d = MultiplexBufferDescriptor {
            mb_buffer_size: 0x00ABCDEF,
            tb_leak_rate: 0x00123456,
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let reparsed = MultiplexBufferDescriptor::parse(&buf).unwrap();
        assert_eq!(d, reparsed);
    }

    #[test]
    fn serialize_rejects_small_buffer() {
        let d = MultiplexBufferDescriptor {
            mb_buffer_size: 0,
            tb_leak_rate: 0,
        };
        let mut tiny = vec![0u8; 5];
        let err = d.serialize_into(&mut tiny).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(..)));
    }

    #[test]
    fn serialize_rejects_over_24bit_fields() {
        // Pre-fix the top byte was silently dropped by the [1..] slice
        // (r03-W3).
        let d = MultiplexBufferDescriptor {
            mb_buffer_size: 1 << 24,
            tb_leak_rate: 0,
        };
        let mut buf = vec![0u8; d.serialized_len()];
        assert!(matches!(
            d.serialize_into(&mut buf).unwrap_err(),
            Error::FieldOverflow(_)
        ));
        let d = MultiplexBufferDescriptor {
            mb_buffer_size: 0,
            tb_leak_rate: 1 << 24,
        };
        let mut buf = vec![0u8; d.serialized_len()];
        assert!(matches!(
            d.serialize_into(&mut buf).unwrap_err(),
            Error::FieldOverflow(_)
        ));
        // In-range boundary still serializes.
        let d = MultiplexBufferDescriptor {
            mb_buffer_size: 0xFF_FFFF,
            tb_leak_rate: 0xFF_FFFF,
        };
        let mut buf = vec![0u8; d.serialized_len()];
        assert!(d.serialize_into(&mut buf).is_ok());
    }
}
