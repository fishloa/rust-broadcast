//! ATSC A/337:2026-04 application event delivery: `evti` and its Table 4.5
//! delivery wrapper. Transcription:
//! `private/specs-verified/atsc/isobmff/mp4ra-boxes-2026-12-08.md`.
//!
//! [`EventInformationBox`] is the version 0 FullBox of Table 4.2. The two
//! `string` fields are read as ISOBMFF NUL-terminated strings: A/337 does
//! not restate their terminator, and the transcription records this as the
//! convention the standard's "usual form of specification for a box"
//! sentence implies. Nothing else is inferred: `event_data` is the
//! remainder of the box and may be empty. [`EventDeliveryEnvelope`] is the
//! WebSocket/HTTP wrapper of Table 4.5, which prefixes the box with an
//! asset id and an MPU sequence number.
//!
//! Spec-only: implemented from ATSC A/337:2026-04, not yet verified against
//! a real file.

use alloc::vec::Vec;

use broadcast_core::len::{fit_u32, need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, parse_box,
    write_full_box_header,
};
use crate::error::{Error, Result};

/// `evti`, the EventInformationBox (Table 4.2).
pub const EVTI: [u8; BOX_TYPE_SIZE] = *b"evti";

const U32_LEN: usize = core::mem::size_of::<u32>();
const EVENT_FIXED_LEN: usize = U32_LEN * 4;
const NULL_FORMAT: u8 = 0;

fn take_string(bytes: &[u8], cursor: &mut usize, what: &'static str) -> Result<Vec<u8>> {
    let rest = bytes
        .get(*cursor..)
        .ok_or(Error::InvalidInput("string past end"))?;
    let end = rest
        .iter()
        .position(|byte| *byte == NULL_FORMAT)
        .ok_or_else(|| {
            Error::BufferTooShort(broadcast_core::error::BufferTooShort::new(
                rest.len() + 1,
                rest.len(),
                what,
            ))
        })?;
    *cursor += end + 1;
    Ok(rest[..end].to_vec())
}

fn string_len(value: &[u8]) -> usize {
    value.len() + 1
}

/// Every field of ATSC A/337 Table 4.2, for the checked constructor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventInformationFields {
    /// FullBox version.
    pub version: u8,
    /// FullBox flags.
    pub flags: u32,
    /// `scheme_id_uri`.
    pub scheme_id_uri: Vec<u8>,
    /// `value`.
    pub value: Vec<u8>,
    /// `timescale`.
    pub timescale: u32,
    /// `event_id`.
    pub event_id: u32,
    /// `event_presentation_time_delta`.
    pub presentation_time_delta: u32,
    /// `event_duration`.
    pub duration: u32,
    /// `event_data`.
    pub event_data: Vec<u8>,
}

/// `EventInformationBox` — ATSC A/337 Table 4.2.
///
/// Spec-only: implemented from ATSC A/337:2026-04, not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EventInformationBox {
    /// FullBox version, zero per the standard.
    pub version: u8,
    /// FullBox flags, zero per the standard.
    pub flags: u32,
    /// `scheme_id_uri`, a URN or URL.
    pub scheme_id_uri: Vec<u8>,
    /// `value`, interpreted within the scheme.
    pub value: Vec<u8>,
    /// `timescale`, in units per second. The standard says it shall not be
    /// zero; a zero value is semantic damage, not a framing failure, so the
    /// parser preserves it.
    pub timescale: u32,
    /// `event_id`.
    pub event_id: u32,
    /// `event_presentation_time_delta`, relative to the first MPU access unit.
    pub presentation_time_delta: u32,
    /// `event_duration`.
    pub duration: u32,
    /// `event_data`, owned by the scheme and possibly empty.
    pub event_data: Vec<u8>,
}

impl EventInformationBox {
    fn body_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE
            + string_len(&self.scheme_id_uri)
            + string_len(&self.value)
            + EVENT_FIXED_LEN
            + self.event_data.len()
    }

    /// Build an `evti` from every Table 4.2 field. A NUL byte in either
    /// string would be a second, unintended terminator, so it is refused here.
    /// A zero `timescale` is kept: the parser preserves semantic damage.
    ///
    /// # Errors
    /// A NUL byte in `scheme_id_uri` or `value`, or a string longer than the
    /// wire can carry.
    pub fn new(fields: EventInformationFields) -> Result<Self> {
        let EventInformationFields {
            version,
            flags,
            scheme_id_uri,
            value,
            timescale,
            event_id,
            presentation_time_delta,
            duration,
            event_data,
        } = fields;
        if scheme_id_uri.contains(&NULL_FORMAT) || value.contains(&NULL_FORMAT) {
            return Err(Error::InvalidInput("ATSC string contains a NUL byte"));
        }
        fit_u32(scheme_id_uri.len().saturating_add(1), "scheme_id_uri")?;
        fit_u32(value.len().saturating_add(1), "value")?;
        Ok(Self {
            version,
            flags,
            scheme_id_uri,
            value,
            timescale,
            event_id,
            presentation_time_delta,
            duration,
            event_data,
        })
    }

    /// Parse the body of an `evti` (the bytes after its box header).
    pub fn parse_body(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, FULLBOX_EXTRA_SIZE, "evti header")?;
        let version = bytes[0];
        let flags = Reader::at(bytes, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("evti flags")?;
        let mut cursor = FULLBOX_EXTRA_SIZE;
        let scheme_id_uri = take_string(bytes, &mut cursor, "scheme_id_uri")?;
        let value = take_string(bytes, &mut cursor, "value")?;
        need_in(bytes, cursor + EVENT_FIXED_LEN, "evti fixed fields")?;
        let mut reader = Reader::at(bytes, cursor);
        let timescale = reader.u32("timescale")?;
        let event_id = reader.u32("event_id")?;
        let presentation_time_delta = reader.u32("event_presentation_time_delta")?;
        let duration = reader.u32("event_duration")?;
        cursor += EVENT_FIXED_LEN;
        Ok(Self {
            version,
            flags,
            scheme_id_uri,
            value,
            timescale,
            event_id,
            presentation_time_delta,
            duration,
            event_data: bytes[cursor..].to_vec(),
        })
    }
}

impl<'a> Parse<'a> for EventInformationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != EVTI {
            return Err(Error::UnexpectedBox { expected: "evti" });
        }
        let parsed = Self::parse_body(item.body)?;
        if parsed.version != 0 || parsed.flags != 0 {
            return Err(Error::InvalidInput("evti requires version 0, flags 0"));
        }
        Ok(parsed)
    }
}

impl Serialize for EventInformationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body = self.body_len();
        let need = box_len(BOX_HEADER_MIN_SIZE + body);
        need_out(buf, need, "EventInformationBox")?;
        let mut cursor = write_full_box_header(buf, &EVTI, need, self.version, self.flags, false)?;
        for value in [&self.scheme_id_uri, &self.value] {
            buf[cursor..cursor + value.len()].copy_from_slice(value);
            cursor += value.len();
            buf[cursor] = NULL_FORMAT;
            cursor += 1;
        }
        for field in [
            self.timescale,
            self.event_id,
            self.presentation_time_delta,
            self.duration,
        ] {
            buf[cursor..cursor + U32_LEN].copy_from_slice(&field.to_be_bytes());
            cursor += U32_LEN;
        }
        buf[cursor..cursor + self.event_data.len()].copy_from_slice(&self.event_data);
        cursor += self.event_data.len();
        Ok(cursor)
    }
}

/// The A/337 Table 4.5 WebSocket/HTTP delivery wrapper: `asset_id_length`
/// (32 bits), `asset_id`, `mpu_sequence_number` (32 bits), then one `evti`.
///
/// Spec-only: implemented from ATSC A/337:2026-04, not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EventDeliveryEnvelope {
    /// `asset_id` bytes, `asset_id_length` long on the wire.
    pub asset_id: Vec<u8>,
    /// `mpu_sequence_number`.
    pub mpu_sequence_number: u32,
    /// The wrapped event box.
    pub event: EventInformationBox,
}

impl EventDeliveryEnvelope {
    /// Build a Table 4.5 delivery wrapper around `event`.
    ///
    /// # Errors
    /// An `asset_id` longer than its 32-bit length field.
    pub fn new(
        asset_id: Vec<u8>,
        mpu_sequence_number: u32,
        event: EventInformationBox,
    ) -> Result<Self> {
        fit_u32(asset_id.len(), "asset_id_length")?;
        Ok(Self {
            asset_id,
            mpu_sequence_number,
            event,
        })
    }
}

impl<'a> Parse<'a> for EventDeliveryEnvelope {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, U32_LEN, "asset_id_length")?;
        let len = Reader::at(bytes, 0).u32("asset_id_length")? as usize;
        let end = U32_LEN
            .checked_add(len)
            .ok_or(Error::InvalidInput("asset_id_length overflow"))?;
        need_in(bytes, end + U32_LEN, "mpu_sequence_number")?;
        let asset_id = bytes[U32_LEN..end].to_vec();
        let mpu_sequence_number = Reader::at(bytes, end).u32("mpu_sequence_number")?;
        let event = EventInformationBox::parse(&bytes[end + U32_LEN..])?;
        Ok(Self {
            asset_id,
            mpu_sequence_number,
            event,
        })
    }
}

impl Serialize for EventDeliveryEnvelope {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        U32_LEN + self.asset_id.len() + U32_LEN + self.event.serialized_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "EventDeliveryEnvelope")?;
        let len = fit_u32(self.asset_id.len(), "asset_id_length")?;
        buf[..U32_LEN].copy_from_slice(&len.to_be_bytes());
        buf[U32_LEN..U32_LEN + self.asset_id.len()].copy_from_slice(&self.asset_id);
        let cursor = U32_LEN + self.asset_id.len();
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.mpu_sequence_number.to_be_bytes());
        Ok(cursor + U32_LEN + self.event.serialize_into(&mut buf[cursor + U32_LEN..])?)
    }
}
