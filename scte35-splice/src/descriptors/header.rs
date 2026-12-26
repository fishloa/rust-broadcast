//! Shared splice_descriptor() header handling — ANSI/SCTE 35 2023r1 §10.2,
//! Table 17.
//!
//! Every splice descriptor begins with the same six bytes:
//! `splice_descriptor_tag` (1) + `descriptor_length` (1) + `identifier` (4).

use crate::error::{Error, Result};

/// The SCTE-registered `identifier` for descriptors defined in this spec:
/// ASCII "CUEI" (§10.2.1).
pub const CUEI: u32 = 0x4355_4549;

/// Bytes of the fixed header: tag + length + 4-byte identifier.
pub const HEADER_LEN: usize = 6;

const TAG_AND_LENGTH_LEN: usize = 2;
pub(crate) const IDENTIFIER_LEN: usize = core::mem::size_of::<u32>();

/// Largest `descriptor_length` this crate writes for a descriptor built from
/// typed fields: ANSI/SCTE 35 2023r1 §10.2.1 (Table 17) limits descriptors to
/// 256 bytes, so the length byte reaches one less than `u8::MAX` at most and a
/// leading 255 is outside the spec. Reading still accepts a 255, and
/// `AnySpliceDescriptor::Unknown` writes an opaque body of up to 255 bytes
/// back byte for byte.
pub const MAX_DESCRIPTOR_LENGTH: usize = u8::MAX as usize - 1;

/// Validate a splice_descriptor header and return `(identifier, body)` where
/// `body` is the bytes after the identifier, bounded by `descriptor_length`.
///
/// `descriptor_length` counts the bytes *following* it (so it includes the
/// 4-byte identifier); the returned body is `descriptor_length - 4` bytes.
pub fn descriptor_body<'a>(
    bytes: &'a [u8],
    expected_tag: u8,
    what: &'static str,
) -> Result<(u32, &'a [u8])> {
    if bytes.len() < TAG_AND_LENGTH_LEN {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(TAG_AND_LENGTH_LEN, bytes.len(), what),
        ));
    }
    if bytes[0] != expected_tag {
        return Err(Error::UnexpectedDescriptorTag {
            tag: bytes[0],
            what,
            expected: expected_tag,
        });
    }
    let declared = bytes[1] as usize; // bytes following descriptor_length
    let total = TAG_AND_LENGTH_LEN + declared;
    if bytes.len() < total {
        return Err(Error::LengthOverflow {
            declared,
            available: bytes.len().saturating_sub(TAG_AND_LENGTH_LEN),
            what,
        });
    }
    if declared < IDENTIFIER_LEN {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(HEADER_LEN, total, what),
        ));
    }
    // bytes[0..2] are tag + descriptor_length; bytes[2..6] are the identifier.
    let (id_bytes, _) = bytes[2..total]
        .split_first_chunk::<IDENTIFIER_LEN>()
        .ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(HEADER_LEN, total, what),
        ))?;
    let identifier = u32::from_be_bytes(*id_bytes);
    Ok((identifier, &bytes[HEADER_LEN..total]))
}

/// Write a splice_descriptor header into `buf`. `body_len` is the length of the
/// bytes following the identifier; `descriptor_length` is `4 + body_len`.
///
/// Checks `4 + body_len` fits the 8-bit `descriptor_length` field and within
/// its limit of [`MAX_DESCRIPTOR_LENGTH`] (§10.2.1, Table 17) before
/// narrowing, rather than silently wrapping or writing a value the spec
/// forbids (#1129) — a defense-in-depth check even where a caller already
/// validates its own body length.
pub fn write_header(buf: &mut [u8], tag: u8, identifier: u32, body_len: usize) -> Result<()> {
    let declared = IDENTIFIER_LEN + body_len;
    if declared > MAX_DESCRIPTOR_LENGTH {
        return Err(Error::FieldOverflow(
            broadcast_core::error::FieldOverflow::new(
                "splice_descriptor.descriptor_length",
                declared as u64,
                MAX_DESCRIPTOR_LENGTH as u64,
            ),
        ));
    }
    buf[0] = tag;
    buf[1] = broadcast_core::len::fit_u8(declared, "splice_descriptor.descriptor_length")?;
    buf[2..6].copy_from_slice(&identifier.to_be_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_length_253_and_254_fit_and_255_is_refused() {
        let mut buf = [0u8; HEADER_LEN];
        write_header(&mut buf, 0xEE, 0x4142_4344, 249).unwrap();
        assert_eq!(buf[1], 253);
        write_header(&mut buf, 0xEE, 0x4142_4344, 250).unwrap();
        assert_eq!(buf[1], 254);
        assert_eq!(
            write_header(&mut buf, 0xEE, 0x4142_4344, 251),
            Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "splice_descriptor.descriptor_length",
                    255,
                    254
                )
            ))
        );
    }
}
