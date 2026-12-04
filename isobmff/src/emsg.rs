//! `emsg` — MPEG-DASH Event Message Box.
//!
//! Field semantics: DASH-IF IOP Part 10 §6.1 / Table 6-2 (free). Box syntax
//! (the `DASHEventMessageBox` declaration, field ordering, the
//! null-terminated-string layout and the `flags` bits): ISO/IEC 23009-1:2026
//! §5.10.3.3, transcribed in
//! `private/specs-verified/dash/23009-1-2026/05-9_to_5-10.md`. Both the field
//! set/types and the v0/v1 ordering difference are also in
//! `private/specs-verified/mpeg/mp4-emsg/emsg.md`.
//!
//! Wire layout (ISOBMFF `FullBox`):
//!
//! ```text
//! size      u32      total box size in bytes (recomputed on serialize)
//! type      'emsg'   the 4-byte box type
//! version   u8       0 or 1
//! flags     u24      0
//! ── body (version 0, segment-relative) ──
//! scheme_id_uri          null-terminated UTF-8
//! value                  null-terminated UTF-8
//! timescale              u32
//! presentation_time_delta u32
//! event_duration         u32
//! id                     u32
//! message_data[]         remaining bytes
//! ── body (version 1, representation-relative) ──
//! timescale              u32
//! presentation_time      u64
//! event_duration         u32
//! id                     u32
//! scheme_id_uri          null-terminated UTF-8
//! value                  null-terminated UTF-8
//! message_data[]         remaining bytes
//! ```
//!
//! Note the **field ordering differs between v0 and v1** (strings first in v0;
//! integers first / strings last in v1) per `private/specs-verified/mpeg/mp4-emsg/emsg.md`.

use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::timescale::Timescale;
use broadcast_core::wire::{Reader, Writer};

use crate::error::{Error, Result};

mod version;
pub use version::{EmsgVersion, VERSION_0, VERSION_1};

/// The 4-byte ISOBMFF box type for an Event Message Box.
pub const EMSG_BOX_TYPE: [u8; 4] = *b"emsg";
/// Size in bytes of the `FullBox` header: `size`(4) + `type`(4) + `version`(1)
/// + `flags`(3).
pub const FULLBOX_HEADER_LEN: usize = 12;
/// `flags` of an `emsg` that is neither an update nor a repetition.
pub const EMSG_FLAGS: u32 = 0;
/// `flags & 1`: the box updates an earlier `emsg` with the same `scheme_id_uri`,
/// `value` and `id` (ISO/IEC 23009-1:2026 §5.10.3.3.4).
pub const EMSG_FLAG_UPDATE: u32 = 1;
/// `flags & 2`: the box repeats an earlier `emsg` with the same `scheme_id_uri`,
/// `value` and `id`, to be dispatched even if the first was (§5.10.3.3.4).
pub const EMSG_FLAG_REPETITION: u32 = 2;
/// The single string terminator byte for the null-terminated UTF-8 fields.
pub const STRING_TERMINATOR: u8 = 0x00;

const U32_LEN: usize = 4;
const U64_LEN: usize = 8;
/// Width of the `FullBox` `version` field (ISO/IEC 14496-12:2026 §4.2.2).
const VERSION_LEN: usize = 1;
/// Width of the `FullBox` `flags` field (a `u24`).
const FLAGS_LEN: usize = 3;
/// Width of the `Box` `type` field.
pub(crate) const BOX_TYPE_LEN: usize = 4;
/// Byte offset of the `FullBox` `size` field.
const SIZE_OFFSET: usize = 0;
/// Byte offset of the `FullBox` `type` field.
const BOX_TYPE_OFFSET: usize = SIZE_OFFSET + U32_LEN;
/// Byte offset of the `FullBox` `version` field.
const VERSION_OFFSET: usize = BOX_TYPE_OFFSET + BOX_TYPE_LEN;
/// Byte offset of the `FullBox` `flags` field.
const FLAGS_OFFSET: usize = VERSION_OFFSET + VERSION_LEN;
/// Number of `u32` fields in the version-0 body: `timescale`,
/// `presentation_time_delta`, `event_duration`, `id`.
const V0_U32_FIELDS: usize = 4;
/// Number of `u32` fields in the version-1 body: `timescale`,
/// `event_duration`, `id` (the `u64` `presentation_time` aside).
const V1_U32_FIELDS: usize = 3;
/// Byte offset of the version-0 `timescale` field.
const V0_TIMESCALE_OFFSET: usize = 0;
/// Byte offset of the version-0 `presentation_time_delta` field.
const V0_PRESENTATION_TIME_DELTA_OFFSET: usize = V0_TIMESCALE_OFFSET + U32_LEN;
/// Byte offset of the version-0 `event_duration` field.
const V0_EVENT_DURATION_OFFSET: usize = V0_PRESENTATION_TIME_DELTA_OFFSET + U32_LEN;
/// Byte offset of the version-0 `id` field.
const V0_ID_OFFSET: usize = V0_EVENT_DURATION_OFFSET + U32_LEN;
/// Byte length of the version-0 integer block.
const V0_INTS_LEN: usize = V0_ID_OFFSET + U32_LEN;
/// Byte offset of the version-1 `timescale` field.
const V1_TIMESCALE_OFFSET: usize = 0;
/// Byte offset of the version-1 `presentation_time` field.
const V1_PRESENTATION_TIME_OFFSET: usize = V1_TIMESCALE_OFFSET + U32_LEN;
/// Byte offset of the version-1 `event_duration` field.
const V1_EVENT_DURATION_OFFSET: usize = V1_PRESENTATION_TIME_OFFSET + U64_LEN;
/// Byte offset of the version-1 `id` field.
const V1_ID_OFFSET: usize = V1_EVENT_DURATION_OFFSET + U32_LEN;
/// Byte length of the version-1 integer block.
const V1_INTS_LEN: usize = V1_ID_OFFSET + U32_LEN;

/// The version-discriminated presentation-time field (DASH-IF Part 10 Table
/// 6-2): the *only* field whose type and reference point differ by version.
///
/// `version` is derived from this enum: [`PresentationTime::Delta`] ⇒ version 0
/// (segment-relative), [`PresentationTime::Absolute`] ⇒ version 1
/// (representation-relative).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PresentationTime {
    /// **version 0**: `presentation_time_delta` (u32), relative to the
    /// segment's earliest presentation time, in units of `timescale`.
    Delta(u32),
    /// **version 1**: `presentation_time` (u64), relative to `Period@start`
    /// (adjusted by `@presentationTimeOffset`), in units of `timescale`.
    Absolute(u64),
}

impl PresentationTime {
    /// The `emsg` version implied by this presentation-time variant.
    pub fn version(self) -> EmsgVersion {
        match self {
            PresentationTime::Delta(_) => EmsgVersion::SegmentRelative,
            PresentationTime::Absolute(_) => EmsgVersion::RepresentationRelative,
        }
    }

    /// Spec label for this presentation-time variant.
    pub fn name(&self) -> &'static str {
        match self {
            PresentationTime::Delta(_) => "presentation_time_delta",
            PresentationTime::Absolute(_) => "presentation_time",
        }
    }
}

broadcast_core::impl_spec_display!(PresentationTime, Delta, Absolute);

/// A parsed/owned MPEG-DASH Event Message Box (`emsg`).
///
/// Holds the typed `FullBox` body fields plus borrowed views of the two
/// null-terminated UTF-8 strings and the opaque `message_data`. The box `size`
/// and `version` are *not* stored: `size` is recomputed on serialize and
/// `version` is derived from [`PresentationTime`], so the round-trip is driven
/// entirely from the typed fields (no raw passthrough). The 24-bit `flags`
/// (bit 0 update, bit 1 repetition, the rest undefined) *is* stored so a box with
/// other bits set round-trips byte-exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct EmsgBox<'a> {
    /// The `FullBox` 24-bit `flags` ([`EMSG_FLAG_UPDATE`] and [`EMSG_FLAG_REPETITION`]
    /// are defined; preserved as parsed so a box with other bits round-trips,
    /// EM-W2 / #1104). Serialize rejects a value above 24 bits.
    pub flags: u32,
    /// `scheme_id_uri` (Table 6-2): the URI defining the event scheme. Stored
    /// without the wire `0x00` terminator.
    pub scheme_id_uri: &'a str,
    /// `value` (Table 6-2): scheme-specific value, or the empty string when the
    /// scheme defines none. Stored without the wire `0x00` terminator.
    pub value: &'a str,
    /// `timescale` (Table 6-2, u32): ticks per second for the time fields;
    /// equal to the `mdhd` timescale of the Representation. `None` when the
    /// box states 0, which no time in this timescale can mean (the box layer
    /// carries it; its users decide); [`Self::raw_timescale`] is the wire
    /// value.
    pub timescale: Option<Timescale>,
    /// The presentation-time field — selects the box `version` (v0 delta vs v1
    /// absolute).
    pub presentation_time: PresentationTime,
    /// `event_duration` (Table 6-2, u32): event duration in `timescale` units.
    pub event_duration: u32,
    /// `id` (Table 6-2, u32): unique identifier distinguishing events with the
    /// same `scheme_id_uri`/`value` and detecting repetitions.
    pub id: u32,
    /// `message_data[]` (Table 6-2): the opaque scheme-specific payload (the
    /// remaining bytes of the box). Empty when the scheme needs none.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub message_data: &'a [u8],
}

impl<'a> EmsgBox<'a> {
    /// The wire `timescale`, 0 included.
    #[must_use]
    pub fn raw_timescale(&self) -> u32 {
        self.timescale.map_or(0, Timescale::get)
    }

    /// Whether `flags` marks this box as an update of an earlier one
    /// ([`EMSG_FLAG_UPDATE`]).
    #[must_use]
    pub fn is_update(&self) -> bool {
        self.flags & EMSG_FLAG_UPDATE != 0
    }

    /// Whether `flags` marks this box as a repetition of an earlier one
    /// ([`EMSG_FLAG_REPETITION`]).
    #[must_use]
    pub fn is_repetition(&self) -> bool {
        self.flags & EMSG_FLAG_REPETITION != 0
    }

    /// The `version` of this box, derived from [`Self::presentation_time`].
    pub fn version(&self) -> EmsgVersion {
        self.presentation_time.version()
    }

    /// `true` if `scheme_id_uri` names a SCTE 35 scheme (`urn:scte:scte35...`),
    /// in which case [`Self::message_data`] carries a SCTE 35
    /// `splice_info_section` (ANSI/SCTE 214-1:2024 §7.7.3, `private/specs-verified/scte/dash/scte-214-1-2024.md`).
    pub fn is_scte35(&self) -> bool {
        // Match the prefix *with* its colon so an unrelated scheme that merely
        // starts with the same letters (`urn:scte:scte35x`) is not classified
        // as SCTE 35 (EM-O1 / #1104).
        self.scheme_id_uri
            .strip_prefix(SCTE35_SCHEME_PREFIX)
            .is_some_and(|rest| rest.starts_with(':'))
    }

    /// Total serialized size in bytes (the `size` field value).
    pub fn serialized_len(&self) -> usize {
        FULLBOX_HEADER_LEN + self.body_len()
    }

    /// Size in bytes of the version-specific body (everything after the
    /// `FullBox` header).
    fn body_len(&self) -> usize {
        let strings = self.scheme_id_uri.len()
            + 1 // scheme terminator
            + self.value.len()
            + 1; // value terminator
        let ints = match self.presentation_time {
            // timescale + delta + event_duration + id
            PresentationTime::Delta(_) => U32_LEN * V0_U32_FIELDS,
            // timescale + presentation_time(64) + event_duration + id
            PresentationTime::Absolute(_) => U32_LEN * V1_U32_FIELDS + U64_LEN,
        };
        strings + ints + self.message_data.len()
    }

    /// Parse an `emsg` box from the start of `data`. Requires the full box
    /// (`size` bytes) to be present; trailing bytes beyond `size` are ignored.
    ///
    /// The box's `flags` (parsed permissively) are kept in
    /// [`Self::flags`] so [`Self::serialize_into`] reproduces them (EM-W2 /
    /// #1104).
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        need_in(data, FULLBOX_HEADER_LEN, "emsg FullBox header")?;

        let size = Reader::at(data, SIZE_OFFSET).u32("u32 field")?;
        let invalid_size = Error::InvalidSize {
            size,
            reason: "size smaller than the FullBox header (0/1 large-size forms unsupported)",
        };
        let item = match crate::box_types::parse_box(data) {
            Ok((item, _)) => item,
            Err(Error::BufferTooShort(_)) if u64::from(size) > data.len() as u64 => {
                return Err(Error::InvalidSize {
                    size,
                    reason: "size exceeds available bytes",
                });
            }
            Err(_) if size == 1 || (size != 0 && u64::from(size) < FULLBOX_HEADER_LEN as u64) => {
                return Err(invalid_size);
            }
            Err(err) => return Err(err),
        };
        if !item.header.box_type.is(&EMSG_BOX_TYPE) {
            return Err(Error::NotEmsg {
                found: item.four_cc(),
            });
        }
        if item.header.size == 0
            || item.header.has_largesize()
            || item.header.size < FULLBOX_HEADER_LEN as u64
        {
            return Err(invalid_size);
        }

        let version = item.body[0];
        // flags live after version; mandated 0, but parsed permissively (some
        // muxers are sloppy) and kept in `Self::flags`.
        let flags = Reader::at(item.body, VERSION_LEN).u24("u24 field")?;

        let version = EmsgVersion::from_u8(version).ok_or(Error::UnsupportedVersion(
            broadcast_core::error::UnsupportedVersion::new("emsg", u32::from(version)),
        ))?;

        // The box body region is [FULLBOX_HEADER_LEN, size).
        let body = &item.body[VERSION_LEN + FLAGS_LEN..];

        let mut emsg = match version {
            EmsgVersion::SegmentRelative => Self::parse_v0(body),
            EmsgVersion::RepresentationRelative => Self::parse_v1(body),
        }?;
        emsg.flags = flags;
        Ok(emsg)
    }

    /// version 0 body: scheme\0 value\0 timescale u32 ptd u32 dur u32 id u32
    /// message_data[].
    fn parse_v0(body: &'a [u8]) -> Result<Self> {
        let (scheme_id_uri, rest) = parse_cstr(body, "scheme_id_uri")?;
        let (value, rest) = parse_cstr(rest, "value")?;

        need_in(rest, V0_INTS_LEN, "emsg v0 integer fields")?;
        let timescale =
            Timescale::try_new(Reader::at(rest, V0_TIMESCALE_OFFSET).u32("u32 field")?).ok();
        let delta = Reader::at(rest, V0_PRESENTATION_TIME_DELTA_OFFSET).u32("u32 field")?;
        let event_duration = Reader::at(rest, V0_EVENT_DURATION_OFFSET).u32("u32 field")?;
        let id = Reader::at(rest, V0_ID_OFFSET).u32("u32 field")?;
        let message_data = &rest[V0_INTS_LEN..];

        Ok(EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri,
            value,
            timescale,
            presentation_time: PresentationTime::Delta(delta),
            event_duration,
            id,
            message_data,
        })
    }

    /// version 1 body: timescale u32 presentation_time u64 dur u32 id u32
    /// scheme\0 value\0 message_data[].
    fn parse_v1(body: &'a [u8]) -> Result<Self> {
        need_in(body, V1_INTS_LEN, "emsg v1 integer fields")?;
        let timescale =
            Timescale::try_new(Reader::at(body, V1_TIMESCALE_OFFSET).u32("u32 field")?).ok();
        let presentation_time = Reader::at(body, V1_PRESENTATION_TIME_OFFSET).u64("u64 field")?;
        let event_duration = Reader::at(body, V1_EVENT_DURATION_OFFSET).u32("u32 field")?;
        let id = Reader::at(body, V1_ID_OFFSET).u32("u32 field")?;

        let (scheme_id_uri, rest) = parse_cstr(&body[V1_INTS_LEN..], "scheme_id_uri")?;
        let (value, message_data) = parse_cstr(rest, "value")?;

        Ok(EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri,
            value,
            timescale,
            presentation_time: PresentationTime::Absolute(presentation_time),
            event_duration,
            id,
            message_data,
        })
    }

    /// Serialize the box into `out`, recomputing the `size` field and writing
    /// [`Self::flags`]. Returns the number of bytes written.
    ///
    /// # Errors
    /// Returns [`Error::OutputBufferTooSmall`] if `out` is too small,
    /// [`Error::FieldOverflow`] if the total size does not fit in `u32` or
    /// `flags` does not fit in 24 bits, and [`Error::InvalidString`] if
    /// `scheme_id_uri` or `value` contains an embedded NUL byte (valid UTF-8,
    /// but it would silently misframe the null-terminated wire string on
    /// reparse — EM-W1, #1104).
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        const FLAGS_MAX: u32 = 0x00FF_FFFF;
        let flags = self.flags;
        broadcast_core::len::fit_mask(flags, FLAGS_MAX, "flags")?;
        reject_interior_nul(self.scheme_id_uri, "scheme_id_uri")?;
        reject_interior_nul(self.value, "value")?;

        let total = self.serialized_len();
        need_out(out, total, "EmsgBox")?;
        broadcast_core::len::fit_u32(total, "size")?;

        // size u32, type 'emsg', version u8, flags u24.
        out[SIZE_OFFSET..BOX_TYPE_OFFSET].copy_from_slice(&(total as u32).to_be_bytes());
        out[BOX_TYPE_OFFSET..VERSION_OFFSET].copy_from_slice(&EMSG_BOX_TYPE);
        out[VERSION_OFFSET] = self.version().to_u8();
        let flag_bytes = flags.to_be_bytes();
        out[FLAGS_OFFSET..FLAGS_OFFSET + FLAGS_LEN]
            .copy_from_slice(&flag_bytes[U32_LEN - FLAGS_LEN..]);

        let mut off = FULLBOX_HEADER_LEN;
        match self.presentation_time {
            PresentationTime::Delta(delta) => {
                // strings first.
                off = write_cstr(out, off, self.scheme_id_uri);
                off = write_cstr(out, off, self.value);
                let mut fields = Writer::at(out, off);
                fields.u32(self.raw_timescale(), "emsg timescale")?;
                fields.u32(delta, "emsg delta")?;
                fields.u32(self.event_duration, "emsg event duration")?;
                fields.u32(self.id, "emsg id")?;
                off = fields.position();
            }
            PresentationTime::Absolute(pt) => {
                // integers first, strings last.
                let mut fields = Writer::at(out, off);
                fields.u32(self.raw_timescale(), "emsg timescale")?;
                fields.u64(pt, "emsg pt")?;
                fields.u32(self.event_duration, "emsg event duration")?;
                fields.u32(self.id, "emsg id")?;
                off = fields.position();
                off = write_cstr(out, off, self.scheme_id_uri);
                off = write_cstr(out, off, self.value);
            }
        }
        out[off..off + self.message_data.len()].copy_from_slice(self.message_data);
        off += self.message_data.len();
        debug_assert_eq!(off, total);
        Ok(off)
    }

    /// Serialize into a freshly allocated `Vec`.
    pub fn to_vec(&self) -> Result<Vec<u8>> {
        let mut out = alloc::vec![0u8; self.serialized_len()];
        self.serialize_into(&mut out)?;
        Ok(out)
    }
}

impl<'a> broadcast_core::Parse<'a> for EmsgBox<'a> {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        EmsgBox::parse(bytes)
    }
}

impl broadcast_core::Serialize for EmsgBox<'_> {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        EmsgBox::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        EmsgBox::serialize_into(self, buf)
    }
}

/// The SCTE 35 scheme-URI prefix carried in `emsg.scheme_id_uri` (e.g.
/// `urn:scte:scte35:2013:bin`), per **ANSI/SCTE 214-1:2024 §7.7.3**
/// (`private/specs-verified/scte/dash/scte-214-1-2024.md`). The older 214-3
/// 2015 §7.3.2 held only the scheme identity; the rules now live in 214-1
/// 2024 (§7.7.1 bans version 0, §7.7.3 sets the time fields).
pub const SCTE35_SCHEME_PREFIX: &str = "urn:scte:scte35";

/// Parse a null-terminated UTF-8 string from the front of `data`, returning the
/// decoded `&str` (without the terminator) and the remaining bytes.
fn parse_cstr<'a>(data: &'a [u8], field: &'static str) -> Result<(&'a str, &'a [u8])> {
    let term = data
        .iter()
        .position(|&b| b == STRING_TERMINATOR)
        .ok_or(Error::InvalidString {
            field,
            reason: "missing null terminator",
        })?;
    let s = core::str::from_utf8(&data[..term]).map_err(|_| Error::InvalidString {
        field,
        reason: "invalid UTF-8",
    })?;
    Ok((s, &data[term + 1..]))
}

/// Reject a string carrying an embedded NUL byte (valid UTF-8, but not a
/// legal wire value for a null-terminated field: it would end the string
/// early on reparse and shift every field after it — EM-W1, #1104).
fn reject_interior_nul(s: &str, field: &'static str) -> Result<()> {
    if s.as_bytes().contains(&STRING_TERMINATOR) {
        return Err(Error::InvalidString {
            field,
            reason: "contains an embedded NUL byte, which would misframe the wire string",
        });
    }
    Ok(())
}

/// Write `s` followed by a null terminator at `off`; returns the new offset.
fn write_cstr(out: &mut [u8], off: usize, s: &str) -> usize {
    let bytes = s.as_bytes();
    out[off..off + bytes.len()].copy_from_slice(bytes);
    let term = off + bytes.len();
    out[term] = STRING_TERMINATOR;
    term + 1
}

#[cfg(test)]
mod tests {
    fn timescale(value: u32) -> Option<Timescale> {
        Some(Timescale::try_new(value).expect("a non-zero timescale"))
    }

    use super::*;
    use alloc::vec;

    #[test]
    fn the_update_and_repetition_flags_are_read_from_the_wire() {
        let mut b = EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: "urn:example:scheme",
            value: "",
            timescale: timescale(1000),
            presentation_time: PresentationTime::Delta(0),
            event_duration: 0,
            id: 7,
            message_data: &[],
        };
        assert!(!b.is_update() && !b.is_repetition());
        for (flags, update, repetition) in [(1, true, false), (2, false, true), (3, true, true)] {
            b.flags = flags;
            let wire = b.to_vec().unwrap();
            assert_eq!(&wire[9..12], &flags.to_be_bytes()[1..]);
            let back = EmsgBox::parse(&wire).unwrap();
            assert_eq!(
                (back.is_update(), back.is_repetition()),
                (update, repetition)
            );
            assert_eq!(back, b);
        }
    }

    // v0: construct → serialize → exact wire bytes → reparse → equal.
    #[test]
    fn v0_exact_wire_bytes_round_trip() {
        let msg = [0xDEu8, 0xAD, 0xBE, 0xEF];
        let b = EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: "urn:example:scheme",
            value: "",
            timescale: timescale(90_000),
            presentation_time: PresentationTime::Delta(0x0001_0203),
            event_duration: 0xFFFF_FFFF,
            id: 0x0000_002A,
            message_data: &msg,
        };
        assert_eq!(b.version(), EmsgVersion::SegmentRelative);

        let out = b.to_vec().unwrap();

        // Header.
        assert_eq!(&out[0..4], &(out.len() as u32).to_be_bytes());
        assert_eq!(&out[4..8], b"emsg");
        assert_eq!(out[8], 0); // version 0
        assert_eq!(&out[9..12], &[0, 0, 0]); // flags

        // Body: strings first.
        let scheme = b"urn:example:scheme\x00";
        assert_eq!(&out[12..12 + scheme.len()], scheme);
        let mut off = 12 + scheme.len();
        assert_eq!(out[off], 0x00); // empty value terminator
        off += 1;
        assert_eq!(&out[off..off + 4], &90_000u32.to_be_bytes());
        off += 4;
        assert_eq!(&out[off..off + 4], &0x0001_0203u32.to_be_bytes()); // delta
        off += 4;
        assert_eq!(&out[off..off + 4], &0xFFFF_FFFFu32.to_be_bytes());
        off += 4;
        assert_eq!(&out[off..off + 4], &0x0000_002Au32.to_be_bytes());
        off += 4;
        assert_eq!(&out[off..], &msg);

        assert_eq!(EmsgBox::parse(&out).unwrap(), b);
    }

    // v1: construct → serialize → exact wire bytes → reparse → equal.
    #[test]
    fn v1_exact_wire_bytes_round_trip() {
        let msg = [0x01u8, 0x02];
        let b = EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: "urn:scte:scte35:2013:bin",
            value: "1001",
            timescale: timescale(1000),
            presentation_time: PresentationTime::Absolute(0x0102_0304_0506_0708),
            event_duration: 250,
            id: 7,
            message_data: &msg,
        };
        assert_eq!(b.version(), EmsgVersion::RepresentationRelative);
        assert!(b.is_scte35());

        let out = b.to_vec().unwrap();

        assert_eq!(out[8], 1); // version 1
        // Body: integers first.
        let mut off = 12;
        assert_eq!(&out[off..off + 4], &1000u32.to_be_bytes());
        off += 4;
        assert_eq!(&out[off..off + 8], &0x0102_0304_0506_0708u64.to_be_bytes());
        off += 8;
        assert_eq!(&out[off..off + 4], &250u32.to_be_bytes());
        off += 4;
        assert_eq!(&out[off..off + 4], &7u32.to_be_bytes());
        off += 4;
        // Then strings.
        let scheme = b"urn:scte:scte35:2013:bin\x00";
        assert_eq!(&out[off..off + scheme.len()], scheme);
        off += scheme.len();
        let value = b"1001\x00";
        assert_eq!(&out[off..off + value.len()], value);
        off += value.len();
        assert_eq!(&out[off..], &msg);

        assert_eq!(EmsgBox::parse(&out).unwrap(), b);
    }

    // The v0/v1 field-order difference: the SAME logical fields produce
    // DIFFERENT body byte orderings, yet both round-trip.
    #[test]
    fn v0_v1_field_order_differs_but_both_round_trip() {
        let msg = [0xAAu8, 0xBB];
        let v0 = EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: "s",
            value: "v",
            timescale: timescale(0x1111_1111),
            presentation_time: PresentationTime::Delta(0x2222_2222),
            event_duration: 0x3333_3333,
            id: 0x4444_4444,
            message_data: &msg,
        };
        let v1 = EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: "s",
            value: "v",
            timescale: timescale(0x1111_1111),
            presentation_time: PresentationTime::Absolute(0x2222_2222),
            event_duration: 0x3333_3333,
            id: 0x4444_4444,
            message_data: &msg,
        };

        let o0 = v0.to_vec().unwrap();
        let o1 = v1.to_vec().unwrap();

        // v0 has the strings right after the header; v1 has the timescale.
        assert_eq!(&o0[12..14], b"s\x00");
        assert_eq!(&o1[12..16], &0x1111_1111u32.to_be_bytes());
        // The two encodings of "the same logical fields" are NOT byte-equal.
        assert_ne!(o0, o1);

        // Both round-trip to their originals.
        assert_eq!(EmsgBox::parse(&o0).unwrap(), v0);
        assert_eq!(EmsgBox::parse(&o1).unwrap(), v1);
    }

    // Mutation bite: changing a field changes the wire bytes.
    #[test]
    fn mutating_a_field_changes_wire_bytes() {
        let mk = |id: u32| EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: "urn:x",
            value: "",
            timescale: timescale(48_000),
            presentation_time: PresentationTime::Delta(10),
            event_duration: 20,
            id,
            message_data: &[],
        };
        let a = mk(1).to_vec().unwrap();
        let b = mk(2).to_vec().unwrap();
        assert_ne!(a, b);
        // Same length (id is a fixed field), but differing bytes.
        assert_eq!(a.len(), b.len());
    }

    #[test]
    fn rejects_non_emsg_type() {
        let mut data = vec![0u8; FULLBOX_HEADER_LEN];
        data[0..4].copy_from_slice(&(FULLBOX_HEADER_LEN as u32).to_be_bytes());
        data[4..8].copy_from_slice(b"moof");
        assert!(matches!(EmsgBox::parse(&data), Err(Error::NotEmsg { .. })));
    }

    #[test]
    fn rejects_unsupported_version() {
        let b = EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: "x",
            value: "",
            timescale: timescale(1),
            presentation_time: PresentationTime::Delta(0),
            event_duration: 0,
            id: 0,
            message_data: &[],
        };
        let mut out = b.to_vec().unwrap();
        out[8] = 9; // bad version
        assert!(matches!(
            EmsgBox::parse(&out),
            Err(Error::UnsupportedVersion(
                broadcast_core::error::UnsupportedVersion { found: 9, .. }
            ))
        ));
    }

    #[test]
    fn rejects_size_overrun() {
        let mut data = vec![0u8; FULLBOX_HEADER_LEN];
        data[0..4].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes()); // huge size
        data[4..8].copy_from_slice(b"emsg");
        assert!(matches!(
            EmsgBox::parse(&data),
            Err(Error::InvalidSize { .. })
        ));
    }

    #[test]
    fn rejects_missing_terminator() {
        // version 0, but the scheme string has no terminator before the box ends.
        let mut data = vec![0u8; 16];
        let size = data.len() as u32;
        data[0..4].copy_from_slice(&size.to_be_bytes());
        data[4..8].copy_from_slice(b"emsg");
        data[8] = 0; // version 0
        data[12..16].copy_from_slice(b"abcd"); // no 0x00
        assert!(matches!(
            EmsgBox::parse(&data),
            Err(Error::InvalidString { .. })
        ));
    }

    /// EM-W1 (audit issue #1104): pre-fix, `serialize_into` wrote an embedded
    /// NUL in `value` verbatim (it is valid UTF-8), producing a wire string
    /// that terminates early on reparse — observed pre-fix: `b.to_vec()`
    /// returned `Ok`, and reparsing gave `value == "a"`, silently dropping
    /// `"\0b"` and shifting every field after it. The fix rejects the value
    /// at serialize time instead.
    #[test]
    fn rejects_embedded_nul_in_value() {
        let b = EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: "urn:example:scheme",
            value: "a\0b",
            timescale: timescale(1),
            presentation_time: PresentationTime::Delta(0),
            event_duration: 0,
            id: 0,
            message_data: &[],
        };
        assert!(matches!(
            b.to_vec(),
            Err(Error::InvalidString { field: "value", .. })
        ));
    }

    #[test]
    fn rejects_embedded_nul_in_scheme_id_uri() {
        let b = EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: "urn:example:\0scheme",
            value: "",
            timescale: timescale(1),
            presentation_time: PresentationTime::Delta(0),
            event_duration: 0,
            id: 0,
            message_data: &[],
        };
        assert!(matches!(
            b.to_vec(),
            Err(Error::InvalidString {
                field: "scheme_id_uri",
                ..
            })
        ));
    }

    /// EM-W2 (audit issue #1104): a non-zero `flags` value round-trips
    /// byte-exactly through plain `parse` -> `serialize_into`.
    #[test]
    fn flags_round_trip_through_plain_parse_and_serialize() {
        let b = EmsgBox {
            flags: 0x00_A5_5A,
            scheme_id_uri: "urn:example:scheme",
            value: "v",
            timescale: timescale(1),
            presentation_time: PresentationTime::Delta(0),
            event_duration: 0,
            id: 0,
            message_data: &[],
        };
        let out = b.to_vec().unwrap();
        assert_eq!(&out[9..12], &[0x00, 0xA5, 0x5A]);
        let reparsed = EmsgBox::parse(&out).unwrap();
        assert_eq!(reparsed.flags, 0x00_A5_5A);
        assert_eq!(reparsed, b);
        assert_eq!(reparsed.to_vec().unwrap(), out);
    }

    #[test]
    fn flags_over_24_bits_rejected() {
        let b = EmsgBox {
            flags: 0x0100_0000,
            scheme_id_uri: "urn:example:scheme",
            value: "",
            timescale: timescale(1),
            presentation_time: PresentationTime::Delta(0),
            event_duration: 0,
            id: 0,
            message_data: &[],
        };
        assert!(matches!(
            b.to_vec(),
            Err(Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                field: "flags",
                ..
            }))
        ));
    }

    /// EM-O1 (#1104): the prefix is matched with its colon.
    #[test]
    fn is_scte35_requires_the_colon_after_the_prefix() {
        let mk = |uri| EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: uri,
            value: "",
            timescale: timescale(1),
            presentation_time: PresentationTime::Delta(0),
            event_duration: 0,
            id: 0,
            message_data: &[],
        };
        assert!(mk("urn:scte:scte35:2014:xml+bin").is_scte35());
        assert!(!mk("urn:scte:scte35x:other").is_scte35());
        assert!(!mk("urn:scte:scte35").is_scte35());
    }

    #[test]
    fn is_scte35_recognises_prefix() {
        let b = EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: "urn:scte:scte35:2013:bin",
            value: "",
            timescale: timescale(1),
            presentation_time: PresentationTime::Delta(0),
            event_duration: 0,
            id: 0,
            message_data: &[],
        };
        assert!(b.is_scte35());
        let nb = EmsgBox {
            scheme_id_uri: "urn:mpeg:dash:event:2012",
            ..b.clone()
        };
        assert!(!nb.is_scte35());
    }

    fn emsg_with(presentation_time: PresentationTime) -> EmsgBox<'static> {
        EmsgBox {
            flags: EMSG_FLAGS,
            scheme_id_uri: "s",
            value: "v",
            timescale: timescale(1),
            presentation_time,
            event_duration: 0,
            id: 0,
            message_data: &[],
        }
    }

    #[test]
    fn presentation_time_labels_and_display_match_the_spec_tokens() {
        assert_eq!(PresentationTime::Delta(0).name(), "presentation_time_delta");
        assert_eq!(PresentationTime::Absolute(0).name(), "presentation_time");
        assert_eq!(
            alloc::format!("{}", PresentationTime::Delta(0x1A)),
            "presentation_time_delta(0x1A)"
        );
        assert_eq!(
            alloc::format!("{}", PresentationTime::Absolute(7)),
            "presentation_time(0x07)"
        );
    }

    /// #4318 item 8: a `timescale` of 0 is carried by the box layer, in both
    /// versions, and written back byte for byte; its users decide what it
    /// means.
    #[test]
    fn a_zero_timescale_round_trips_in_both_versions() {
        for presentation_time in [PresentationTime::Delta(5), PresentationTime::Absolute(90)] {
            let boxed = emsg_with(presentation_time);
            let mut bytes = boxed.to_vec().expect("write");
            let at = match presentation_time {
                PresentationTime::Delta(_) => FULLBOX_HEADER_LEN + "s\0v\0".len(),
                PresentationTime::Absolute(_) => FULLBOX_HEADER_LEN,
            };
            bytes[at..at + U32_LEN].fill(0);
            let parsed = EmsgBox::parse(&bytes).expect("a zero timescale parses");
            assert_eq!((parsed.timescale, parsed.raw_timescale()), (None, 0));
            assert_eq!(parsed.to_vec().expect("write"), bytes);
        }
    }
}
