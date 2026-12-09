//! ATSC A/337:2026-04 application event delivery: `evti` and its Table 4.5
//! delivery wrapper. Transcription:
//! `private/specs-verified/atsc/isobmff/mp4ra-boxes-2026-12-08.md`.
//!
//! [`EventInformationBox`] is the version 0 FullBox of Table 4.2: only
//! version 0 with flags 0 is modelled, and the constructor and standalone
//! [`Parse`] implementation accept no other version or flags. The two
//! `string` fields are read as ISOBMFF NUL-terminated strings: A/337 does
//! not restate their terminator, and the transcription records this as the
//! convention the standard's "usual form of specification for a box"
//! sentence implies. Nothing else is inferred: `event_data` is the
//! remainder of the box and may be empty. [`EventDeliveryEnvelope`] is the
//! WebSocket/HTTP wrapper of Table 4.5, which prefixes the box with an
//! asset id and an MPU sequence number. A/337 states no field after the
//! `evti`, so an envelope with trailing bytes is a typed error.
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

/// `EventInformationBox` — ATSC A/337 Table 4.2.
///
/// Only version 0 with flags 0 is modelled; this is what the specification
/// fixes and what [`Parse`] accepts. `timescale` zero is semantic damage
/// that the parser preserves, so it is accepted by the constructor too.
///
/// Spec-only: implemented from ATSC A/337:2026-04, not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EventInformationBox {
    version: u8,
    flags: u32,
    scheme_id_uri: Vec<u8>,
    value: Vec<u8>,
    timescale: u32,
    event_id: u32,
    presentation_time_delta: u32,
    duration: u32,
    event_data: Vec<u8>,
}

impl EventInformationBox {
    fn body_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE
            + string_len(&self.scheme_id_uri)
            + string_len(&self.value)
            + EVENT_FIXED_LEN
            + self.event_data.len()
    }

    /// Build a version 0, flags 0 `evti` from its Table 4.2 identity values.
    /// A NUL byte in either string would be a second, unintended terminator,
    /// so it is refused here, as is a zero `timescale`, which Table 4.2
    /// forbids (the parser still keeps one a file carries). Remaining fields
    /// default to zero/empty and
    /// have `with_*` setters.
    ///
    /// # Errors
    /// A NUL byte in `scheme_id_uri` or `value`, a zero `timescale`, or a
    /// string longer than the wire can carry.
    pub fn new(
        scheme_id_uri: Vec<u8>,
        value: Vec<u8>,
        timescale: u32,
        event_id: u32,
    ) -> Result<Self> {
        if scheme_id_uri.contains(&NULL_FORMAT) || value.contains(&NULL_FORMAT) {
            return Err(Error::InvalidInput("ATSC string contains a NUL byte"));
        }
        if timescale == 0 {
            return Err(Error::InvalidInput(
                "evti timescale shall not be 0 (A/337 Table 4.2)",
            ));
        }
        fit_u32(scheme_id_uri.len().saturating_add(1), "scheme_id_uri")?;
        fit_u32(value.len().saturating_add(1), "value")?;
        Ok(Self {
            version: 0,
            flags: 0,
            scheme_id_uri,
            value,
            timescale,
            event_id,
            presentation_time_delta: 0,
            duration: 0,
            event_data: Vec::new(),
        })
    }

    /// Set the FullBox version. Only version 0 is parseable, so any other
    /// value is refused.
    ///
    /// # Errors
    /// A version other than zero.
    pub fn with_version(mut self, version: u8) -> Result<Self> {
        if version != 0 {
            return Err(Error::InvalidInput("evti requires version 0"));
        }
        self.version = version;
        Ok(self)
    }

    /// Set the FullBox flags. Only flags 0 is parseable, so any other value
    /// is refused.
    ///
    /// # Errors
    /// Flags above the 24-bit FullBox width or nonzero.
    pub fn with_flags(mut self, flags: u32) -> Result<Self> {
        if flags != 0 {
            return Err(Error::InvalidInput("evti requires flags 0"));
        }
        self.flags = flags;
        Ok(self)
    }

    /// Set `event_presentation_time_delta`.
    #[must_use]
    pub fn with_presentation_time_delta(mut self, presentation_time_delta: u32) -> Self {
        self.presentation_time_delta = presentation_time_delta;
        self
    }

    /// Set `event_duration`.
    #[must_use]
    pub fn with_duration(mut self, duration: u32) -> Self {
        self.duration = duration;
        self
    }

    /// Set `event_data`, the scheme-owned remainder of the box.
    #[must_use]
    pub fn with_event_data(mut self, event_data: Vec<u8>) -> Self {
        self.event_data = event_data;
        self
    }

    /// FullBox version, always zero.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// FullBox flags, always zero.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `scheme_id_uri`, a URN or URL.
    #[must_use]
    pub fn scheme_id_uri(&self) -> &[u8] {
        &self.scheme_id_uri
    }

    /// `value`, interpreted within the scheme.
    #[must_use]
    pub fn value(&self) -> &[u8] {
        &self.value
    }

    /// `timescale`, in units per second. The standard says it shall not be
    /// zero; a zero value is semantic damage, not a framing failure, so the
    /// parser preserves it.
    #[must_use]
    pub const fn timescale(&self) -> u32 {
        self.timescale
    }

    /// `event_id`.
    #[must_use]
    pub const fn event_id(&self) -> u32 {
        self.event_id
    }

    /// `event_presentation_time_delta`, relative to the first MPU access unit.
    #[must_use]
    pub const fn presentation_time_delta(&self) -> u32 {
        self.presentation_time_delta
    }

    /// `event_duration`.
    #[must_use]
    pub const fn duration(&self) -> u32 {
        self.duration
    }

    /// `event_data`, owned by the scheme and possibly empty.
    #[must_use]
    pub fn event_data(&self) -> &[u8] {
        &self.event_data
    }

    /// Parse the body of an `evti` (the bytes after its box header).
    pub fn parse_body(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, FULLBOX_EXTRA_SIZE, "evti header")?;
        let version = bytes[0];
        let flags = Reader::at(bytes, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("evti flags")?;
        if version != 0 || flags != 0 {
            return Err(Error::InvalidInput("evti requires version 0, flags 0"));
        }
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
        Self::parse_body(item.body)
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
/// The standard lists no other field, so trailing bytes after the `evti` are
/// a typed error.
///
/// Spec-only: implemented from ATSC A/337:2026-04, not yet verified against a real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EventDeliveryEnvelope {
    asset_id: Vec<u8>,
    mpu_sequence_number: u32,
    event: EventInformationBox,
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

    /// `asset_id` bytes, `asset_id_length` long on the wire.
    #[must_use]
    pub fn asset_id(&self) -> &[u8] {
        &self.asset_id
    }

    /// `mpu_sequence_number`.
    #[must_use]
    pub const fn mpu_sequence_number(&self) -> u32 {
        self.mpu_sequence_number
    }

    /// The wrapped event box.
    #[must_use]
    pub const fn event(&self) -> &EventInformationBox {
        &self.event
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
        let event_start = end
            .checked_add(U32_LEN)
            .ok_or(Error::InvalidInput("mpu_sequence_number offset overflow"))?;
        need_in(bytes, event_start, "mpu_sequence_number")?;
        let asset_id = bytes[U32_LEN..end].to_vec();
        let mpu_sequence_number = Reader::at(bytes, end).u32("mpu_sequence_number")?;
        let event = EventInformationBox::parse(&bytes[event_start..])?;
        if event_start.checked_add(event.serialized_len()) != Some(bytes.len()) {
            return Err(Error::InvalidInput("envelope has bytes past evti"));
        }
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
