//! Application-layer APDU objects (resource APDUs) — ETSI EN 50221 §8.4-§8.6.
//!
//! Each object implements [`broadcast_core::Parse`] / [`broadcast_core::Serialize`] over
//! the **whole** APDU including its `apdu_tag` (3 bytes) + `length_field`
//! header, so dispatch routes on the header and round-trips are byte-symmetric.
//! The shared header helpers here keep every object's length field computed from
//! its content.

use crate::error::{Error, Result};
use crate::length::{self, LengthForm};
use crate::tag::ApduTag;
use broadcast_core::len::need_out;

pub mod application_info;
pub mod ca_info;
pub mod ca_pmt;
pub mod ca_pmt_reply;
pub mod date_time;
pub mod host_control;
pub mod low_speed_comms;
pub mod mmi_close;
pub mod mmi_display;
pub mod mmi_high;
pub mod resource_manager;

/// Bytes of the `apdu_tag` header field (EN 50221 §8.2.1).
pub(crate) const APDU_TAG_LEN: usize = 3;
/// Offset of `length_field` within an APDU header.
pub(crate) const LENGTH_FIELD_OFFSET: usize = APDU_TAG_LEN;

/// Reject bytes after a fixed-layout APDU body: the `length_field` declared
/// more than the object's fixed shape holds, so the extra bytes would be
/// silently dropped and the parse -> serialize round trip would not be
/// byte-identical (audit r10-O-1).
pub(crate) fn reject_trailing_body(body: &[u8], expected: usize, what: &'static str) -> Result<()> {
    if body.len() > expected {
        return Err(Error::InvalidObject {
            what,
            reason: "trailing bytes after the fixed body",
        });
    }
    Ok(())
}

/// Parse an APDU header: verify the 3-byte `apdu_tag` matches `expected`, decode
/// the `length_field`, and return the body slice (exactly `length_value` bytes).
pub(crate) fn parse_apdu_header<'a>(
    bytes: &'a [u8],
    expected: ApduTag,
    what: &'static str,
) -> Result<(LengthForm, &'a [u8])> {
    if bytes.len() < APDU_TAG_LEN {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(APDU_TAG_LEN, bytes.len(), what),
        ));
    }
    let got = ApduTag::from_bytes(bytes[0], bytes[1], bytes[APDU_TAG_LEN - 1]);
    if got != expected {
        return Err(Error::UnexpectedApduTag {
            got: got.as_u24(),
            expected: expected.as_u24(),
            what,
        });
    }
    let (len_value, len_hdr, form) = length::decode_form(&bytes[LENGTH_FIELD_OFFSET..])?;
    let body_start = LENGTH_FIELD_OFFSET + len_hdr;
    let body_end = body_start + len_value;
    if bytes.len() < body_end {
        return Err(Error::LengthMismatch(
            broadcast_core::error::LengthMismatch::new(
                what,
                len_value,
                bytes.len().saturating_sub(body_start),
            ),
        ));
    }
    Ok((form, &bytes[body_start..body_end]))
}

/// Parse a header-only (empty-body) APDU, erroring if the body is non-empty.
pub(crate) fn parse_empty_apdu(
    bytes: &[u8],
    expected: ApduTag,
    what: &'static str,
) -> Result<LengthForm> {
    let (form, body) = parse_apdu_header(bytes, expected, what)?;
    if !body.is_empty() {
        return Err(Error::InvalidObject {
            what,
            reason: "expected empty body",
        });
    }
    Ok(form)
}

/// Serialized length of an APDU with a `body_len`-byte body.
pub(crate) fn apdu_len(body_len: usize, form: LengthForm) -> usize {
    LENGTH_FIELD_OFFSET + length::encoded_len_with(body_len, form) + body_len
}

/// Serialized length of a header-only (empty-body) APDU.
pub(crate) fn empty_apdu_len(form: LengthForm) -> usize {
    apdu_len(0, form)
}

/// Write an APDU header (tag + `length_field`) into `buf`, returning the number
/// of header bytes written (the body starts at that offset). Checks the buffer
/// can hold the whole APDU (`apdu_len(body_len, form)`) up front.
pub(crate) fn write_apdu_header(
    tag: ApduTag,
    body_len: usize,
    form: LengthForm,
    buf: &mut [u8],
) -> Result<usize> {
    let total = apdu_len(body_len, form);
    need_out(buf, total, "write_apdu_header")?;
    buf[..APDU_TAG_LEN].copy_from_slice(&tag.to_bytes());
    let n = length::encode_with(body_len, form, &mut buf[LENGTH_FIELD_OFFSET..])?;
    Ok(LENGTH_FIELD_OFFSET + n)
}

/// Serialize a header-only (empty-body) APDU into `buf`.
pub(crate) fn serialize_empty_apdu(
    tag: ApduTag,
    form: LengthForm,
    buf: &mut [u8],
) -> Result<usize> {
    write_apdu_header(tag, 0, form, buf)
}

/// Range-check `value` against a `bits`-wide wire field before it is narrowed
/// and written, mapping the shared [`broadcast_core::error::FieldOverflow`]
/// (which compares before narrowing) into this crate's [`Error::InvalidObject`]
/// so a length/count/PID that does not fit is rejected instead of silently
/// wrapped. `what` names the object and field (e.g. `"ca_pmt ES elementary_PID"`)
/// for both the `FieldOverflow` and the resulting error.
pub(crate) fn fit_bits(value: u64, bits: u32, what: &'static str) -> Result<u64> {
    broadcast_core::len::fit_bits(value, bits, what).map_err(|_| Error::InvalidObject {
        what,
        reason: overflow_reason(bits),
    })
}

/// `value` when it lies within `mask`, else [`Error::InvalidObject`] naming
/// `what`: the checked form of `value & mask` for a packed bit-field.
pub(crate) fn fit_mask(value: u8, mask: u8, what: &'static str) -> Result<u8> {
    broadcast_core::len::fit_mask(value, mask, what).map_err(|_| Error::InvalidObject {
        what,
        reason: "exceeds the field's bit width",
    })
}

/// Static "why" text for [`fit_bits`], keyed by field width — every width this
/// crate's wire fields actually use.
const fn overflow_reason(bits: u32) -> &'static str {
    match bits {
        4 => "exceeds 4-bit range (0x0F)",
        5 => "exceeds 5-bit range (0x1F)",
        7 => "exceeds 7-bit range (0x7F)",
        8 => "exceeds 8-bit range (0xFF)",
        12 => "exceeds 12-bit range (0x0FFF)",
        13 => "exceeds 13-bit PID range (0x1FFF)",
        14 => "exceeds 14-bit range (0x3FFF)",
        16 => "exceeds 16-bit range (0xFFFF)",
        24 => "exceeds 24-bit range (0xFFFFFF)",
        _ => "exceeds field width",
    }
}

/// `Debug` stand-in for secret bytes: prints only the length, never the
/// content, so an APDU logged with `{:?}` cannot leak a PIN, licence or DRM
/// blob (audit #1142). The bytes stay available on the field itself.
pub(crate) struct Redacted(pub(crate) usize);

impl core::fmt::Debug for Redacted {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "<{} bytes redacted>", self.0)
    }
}

/// serde helper: serialize a borrowed `&[u8]` field as a byte sequence.
#[cfg(feature = "serde")]
pub(crate) mod bytes_serde {
    pub fn serialize<S: serde::Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apdu_header_accepts_an_empty_body_and_the_exact_end() {
        let (_, body) =
            parse_apdu_header(&[0x9F, 0x80, 0x31, 0x00], crate::tag::CA_INFO, "ca_info").unwrap();
        assert!(body.is_empty());
        let (_, body) = parse_apdu_header(
            &[0x9F, 0x80, 0x31, 0x02, 0xAA, 0xBB],
            crate::tag::CA_INFO,
            "ca_info",
        )
        .unwrap();
        assert_eq!(body, [0xAA, 0xBB]);
    }

    #[test]
    fn apdu_header_rejects_three_bytes_as_a_short_tag() {
        assert_eq!(
            parse_apdu_header(&[0x9F, 0x80, 0x31], crate::tag::CA_INFO, "ca_info"),
            Err(Error::InvalidLength("empty length_field"))
        );
    }

    #[test]
    fn apdu_header_rejects_a_body_one_byte_short() {
        match parse_apdu_header(
            &[0x9F, 0x80, 0x31, 0x02, 0xAA],
            crate::tag::CA_INFO,
            "ca_info",
        ) {
            Err(Error::LengthMismatch(broadcast_core::error::LengthMismatch {
                declared,
                actual,
                ..
            })) => assert_eq!((declared, actual), (2, 1)),
            other => panic!("expected LengthMismatch, got {other:?}"),
        }
    }

    #[test]
    fn overflow_reason_table_is_complete_and_distinct() {
        let table = [
            (4u32, "exceeds 4-bit range (0x0F)"),
            (5, "exceeds 5-bit range (0x1F)"),
            (7, "exceeds 7-bit range (0x7F)"),
            (8, "exceeds 8-bit range (0xFF)"),
            (12, "exceeds 12-bit range (0x0FFF)"),
            (13, "exceeds 13-bit PID range (0x1FFF)"),
            (14, "exceeds 14-bit range (0x3FFF)"),
            (16, "exceeds 16-bit range (0xFFFF)"),
            (24, "exceeds 24-bit range (0xFFFFFF)"),
            (3, "exceeds field width"),
        ];
        for (i, &(bits, reason)) in table.iter().enumerate() {
            assert_eq!(overflow_reason(bits), reason);
            for &(other_bits, other_reason) in &table[i + 1..] {
                assert_ne!(reason, other_reason, "{bits} vs {other_bits}");
            }
        }
    }
}
