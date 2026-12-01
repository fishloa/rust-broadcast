//! The ISO/IEC 23001-18 event message track: the `evte` sample entry, its
//! `silb` scheme list, and the `emib`/`emeb` boxes its samples carry.
//!
//! Source: `private/specs-verified/mpeg/isobmff/iso-23001-18-event-message-track.md`
//! (ISO/IEC 23001-18:2022: 6.1 EventMessageInstanceBox, 6.2
//! EventMessageEmptyBox, 7.2 EventMessageSampleEntry, 7.3 SchemeIdListBox, 7.4
//! sample format). The entry extends `MetaDataSampleEntry` (ISO/IEC
//! 14496-12:2026 §12.3.3), so its fixed part is the plain `SampleEntry`.
//!
//! The `silb` loop is read as printed: `for (i = 1; i < number_of_schemes;
//! i++)` gives `number_of_schemes - 1` entries. Whether the printed start is
//! the intent is not settled by any real file (no installed writer emits
//! `silb`; `private/specs-verified/de-facto/isobmff/undocumented-boxes-4258.md`
//! 12(c)). Each per-scheme and final flag byte keeps its reserved bits.

use alloc::vec::Vec;

use broadcast_core::len::need_out;
use broadcast_core::wire::{read_u8, read_u32};
use broadcast_core::{Parse, Serialize};

use crate::box_support::{
    OpaqueBox, capture_children, full_box_body, put, take_c_string_terminated,
    write_c_string_terminated,
};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, parse_box, write_box_header,
    write_full_box_header,
};
use crate::codec_entry::{PlainCodecEntry, codec_entry_parse, entry_child_impls};
use crate::error::{Error, Result};

/// `evte`, the event message sample entry.
pub const EVTE: [u8; BOX_TYPE_SIZE] = *b"evte";
/// `silb`, the scheme identifier list box.
pub const SILB: [u8; BOX_TYPE_SIZE] = *b"silb";
/// `emib`, the event message instance box.
pub const EMIB: [u8; BOX_TYPE_SIZE] = *b"emib";
/// `emeb`, the event message empty box.
pub const EMEB: [u8; BOX_TYPE_SIZE] = *b"emeb";

/// The flag bit in a `silb` flag byte (`atleast_once_flag`,
/// `other_schemes_flag`); the seven bits above it are reserved.
const FLAG_BIT: u8 = 0x01;
const U32_LEN: usize = core::mem::size_of::<u32>();
const I64_LEN: usize = core::mem::size_of::<i64>();
/// `reserved`, `presentation_time_delta`, `event_duration` and `id`.
const EMIB_FIXED_LEN: usize = U32_LEN + I64_LEN + U32_LEN + U32_LEN;

/// A NUL-terminated string as read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EventString {
    value: Vec<u8>,
    terminated: bool,
}

impl EventString {
    /// A NUL-terminated string.
    #[must_use]
    pub fn new(value: &[u8]) -> Self {
        Self {
            value: value.to_vec(),
            terminated: true,
        }
    }

    /// The bytes, without the terminator.
    #[must_use]
    pub fn value(&self) -> &[u8] {
        &self.value
    }

    /// Whether a NUL ended the string on the wire.
    #[must_use]
    pub const fn terminated(&self) -> bool {
        self.terminated
    }

    fn read(bytes: &[u8], c: &mut usize, what: &'static str) -> Result<Self> {
        let (value, terminated) = take_c_string_terminated(bytes, c, what)?;
        Ok(Self { value, terminated })
    }

    fn len(&self) -> usize {
        self.value.len() + usize::from(self.terminated)
    }

    fn write(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
        *c += write_c_string_terminated(buf, *c, &self.value, self.terminated)?;
        Ok(())
    }
}

/// One scheme a `silb` lists.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SchemeIdEntry {
    scheme_id_uri: EventString,
    value: EventString,
    flags: u8,
}

impl SchemeIdEntry {
    /// An entry with zero reserved bits.
    #[must_use]
    pub fn new(scheme_id_uri: &[u8], value: &[u8], atleast_once: bool) -> Self {
        Self {
            scheme_id_uri: EventString::new(scheme_id_uri),
            value: EventString::new(value),
            flags: u8::from(atleast_once),
        }
    }

    /// `scheme_id_uri`.
    #[must_use]
    pub const fn scheme_id_uri(&self) -> &EventString {
        &self.scheme_id_uri
    }

    /// `value`.
    #[must_use]
    pub const fn value(&self) -> &EventString {
        &self.value
    }

    /// `atleast_once_flag`.
    #[must_use]
    pub const fn atleast_once(&self) -> bool {
        self.flags & FLAG_BIT != 0
    }

    /// The flag byte as read, reserved bits included.
    #[must_use]
    pub const fn flag_byte(&self) -> u8 {
        self.flags
    }
}

/// `silb`, the scheme identifier list box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SchemeIdListBox {
    version: u8,
    flags: u32,
    number_of_schemes: u32,
    schemes: Vec<SchemeIdEntry>,
    final_flags: u8,
    trailing: Vec<u8>,
}

impl SchemeIdListBox {
    /// A version 0 box: `number_of_schemes` is written as the printed loop
    /// reads it, one more than the entries listed.
    #[must_use]
    pub fn new(schemes: Vec<SchemeIdEntry>, other_schemes: bool) -> Self {
        Self {
            version: 0,
            flags: 0,
            number_of_schemes: u32::try_from(schemes.len())
                .unwrap_or(u32::MAX)
                .saturating_add(1),
            schemes,
            final_flags: u8::from(other_schemes),
            trailing: Vec::new(),
        }
    }

    /// The full box `version`.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The full box `flags`.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `number_of_schemes` as read.
    #[must_use]
    pub const fn number_of_schemes(&self) -> u32 {
        self.number_of_schemes
    }

    /// The listed schemes.
    #[must_use]
    pub fn schemes(&self) -> &[SchemeIdEntry] {
        &self.schemes
    }

    /// `other_schemes_flag`.
    #[must_use]
    pub const fn other_schemes(&self) -> bool {
        self.final_flags & FLAG_BIT != 0
    }

    /// The final flag byte as read, reserved bits included.
    #[must_use]
    pub const fn final_flag_byte(&self) -> u8 {
        self.final_flags
    }

    /// Bytes after the final flag byte, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for SchemeIdListBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "silb";
        let (version, flags, body) = full_box_body(bytes, &SILB, what)?;
        let mut c = 0usize;
        let number_of_schemes = read_u32(body, &mut c, what)?;
        let mut schemes = Vec::new();
        for _ in 1..number_of_schemes {
            schemes.push(SchemeIdEntry {
                scheme_id_uri: EventString::read(body, &mut c, what)?,
                value: EventString::read(body, &mut c, what)?,
                flags: read_u8(body, &mut c, what)?,
            });
        }
        let final_flags = read_u8(body, &mut c, what)?;
        Ok(Self {
            version,
            flags,
            number_of_schemes,
            schemes,
            final_flags,
            trailing: body[c..].to_vec(),
        })
    }
}

impl Serialize for SchemeIdListBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let schemes = self
            .schemes
            .iter()
            .map(|s| s.scheme_id_uri.len() + s.value.len() + 1)
            .sum::<usize>();
        box_len(
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U32_LEN + schemes + 1 + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let listed = u32::try_from(self.schemes.len()).map_err(|_| Error::InvalidInput("silb"))?;
        if self.number_of_schemes.saturating_sub(1) != listed {
            return Err(Error::InvalidInput(
                "silb number_of_schemes disagrees with the schemes listed",
            ));
        }
        let need = self.serialized_len();
        need_out(buf, need, "SchemeIdListBox")?;
        let mut c = write_full_box_header(buf, &SILB, need, self.version, self.flags, false)?;
        put(buf, &mut c, &self.number_of_schemes.to_be_bytes());
        for scheme in &self.schemes {
            scheme.scheme_id_uri.write(buf, &mut c)?;
            scheme.value.write(buf, &mut c)?;
            put(buf, &mut c, &[scheme.flags]);
        }
        put(buf, &mut c, &[self.final_flags]);
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// `emib`, the event message instance box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EventMessageInstanceBox {
    version: u8,
    flags: u32,
    reserved: u32,
    presentation_time_delta: i64,
    event_duration: u32,
    id: u32,
    scheme_id_uri: EventString,
    value: EventString,
    message_data: Vec<u8>,
}

impl EventMessageInstanceBox {
    /// A version 0 instance with zero reserved field.
    #[must_use]
    pub fn new(
        presentation_time_delta: i64,
        event_duration: u32,
        id: u32,
        scheme_id_uri: &[u8],
        value: &[u8],
        message_data: Vec<u8>,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            reserved: 0,
            presentation_time_delta,
            event_duration,
            id,
            scheme_id_uri: EventString::new(scheme_id_uri),
            value: EventString::new(value),
            message_data,
        }
    }

    /// The full box `version`.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The full box `flags`.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// The reserved word.
    #[must_use]
    pub const fn reserved(&self) -> u32 {
        self.reserved
    }

    /// `presentation_time_delta`, relative to the enclosing sample, in the
    /// track's media timescale.
    #[must_use]
    pub const fn presentation_time_delta(&self) -> i64 {
        self.presentation_time_delta
    }

    /// `event_duration`, in the track's media timescale.
    #[must_use]
    pub const fn event_duration(&self) -> u32 {
        self.event_duration
    }

    /// `id`.
    #[must_use]
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// `scheme_id_uri`.
    #[must_use]
    pub const fn scheme_id_uri(&self) -> &EventString {
        &self.scheme_id_uri
    }

    /// `value`.
    #[must_use]
    pub const fn value(&self) -> &EventString {
        &self.value
    }

    /// `message_data`.
    #[must_use]
    pub fn message_data(&self) -> &[u8] {
        &self.message_data
    }
}

impl<'a> Parse<'a> for EventMessageInstanceBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "emib";
        let (version, flags, body) = full_box_body(bytes, &EMIB, what)?;
        let mut c = 0usize;
        let reserved = read_u32(body, &mut c, what)?;
        let presentation_time_delta = broadcast_core::wire::Reader::at(body, c).u64(what)?;
        c += I64_LEN;
        Ok(Self {
            version,
            flags,
            reserved,
            presentation_time_delta: i64::from_be_bytes(presentation_time_delta.to_be_bytes()),
            event_duration: read_u32(body, &mut c, what)?,
            id: read_u32(body, &mut c, what)?,
            scheme_id_uri: EventString::read(body, &mut c, what)?,
            value: EventString::read(body, &mut c, what)?,
            message_data: body[c..].to_vec(),
        })
    }
}

impl Serialize for EventMessageInstanceBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + EMIB_FIXED_LEN
                + self.scheme_id_uri.len()
                + self.value.len()
                + self.message_data.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "EventMessageInstanceBox")?;
        let mut c = write_full_box_header(buf, &EMIB, need, self.version, self.flags, false)?;
        put(buf, &mut c, &self.reserved.to_be_bytes());
        put(buf, &mut c, &self.presentation_time_delta.to_be_bytes());
        put(buf, &mut c, &self.event_duration.to_be_bytes());
        put(buf, &mut c, &self.id.to_be_bytes());
        self.scheme_id_uri.write(buf, &mut c)?;
        self.value.write(buf, &mut c)?;
        put(buf, &mut c, &self.message_data);
        Ok(c)
    }
}

/// `emeb`, the event message empty box: no fields; any body bytes are kept as
/// read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EventMessageEmptyBox {
    trailing: Vec<u8>,
}

impl EventMessageEmptyBox {
    /// An empty box.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Body bytes, kept as read (none in a conforming box).
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for EventMessageEmptyBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != EMEB {
            return Err(Error::UnexpectedBox { expected: "emeb" });
        }
        Ok(Self {
            trailing: item.body.to_vec(),
        })
    }
}

impl Serialize for EventMessageEmptyBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "EventMessageEmptyBox")?;
        let mut c = write_box_header(buf, &EMEB, need)?;
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// One box an event message sample carries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum EventSampleBox {
    /// `emib`.
    Instance(EventMessageInstanceBox),
    /// `emeb`.
    Empty(EventMessageEmptyBox),
    /// Any other box, or one of the above that did not parse, kept as read.
    Other(OpaqueBox),
}

entry_child_impls!(EventSampleBox {
    Instance(EventMessageInstanceBox) = EMIB, "emib";
    Empty(EventMessageEmptyBox) = EMEB, "emeb";
});
broadcast_core::impl_spec_display!(EventSampleBox);

/// One event message sample (7.4): its boxes in order and any bytes after the
/// last complete one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EventMessageSample {
    boxes: Vec<EventSampleBox>,
    trailing: Vec<u8>,
}

impl EventMessageSample {
    /// A sample of `boxes`.
    #[must_use]
    pub fn new(boxes: Vec<EventSampleBox>) -> Self {
        Self {
            boxes,
            trailing: Vec::new(),
        }
    }

    /// The sample's boxes, in order.
    #[must_use]
    pub fn boxes(&self) -> &[EventSampleBox] {
        &self.boxes
    }

    /// The event instances the sample carries.
    pub fn instances(&self) -> impl Iterator<Item = &EventMessageInstanceBox> {
        self.boxes.iter().filter_map(|b| match b {
            EventSampleBox::Instance(i) => Some(i),
            _ => None,
        })
    }

    /// Whether the sample is the empty form (a single `emeb`).
    #[must_use]
    pub fn is_empty_sample(&self) -> bool {
        matches!(self.boxes.as_slice(), [EventSampleBox::Empty(_)])
    }

    /// Bytes after the last complete box, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for EventMessageSample {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        use crate::codec_entry::EntryChild;
        let (boxes, trailing) = capture_children(bytes).into_parts();
        Ok(Self {
            boxes: boxes.into_iter().map(EventSampleBox::from_opaque).collect(),
            trailing,
        })
    }
}

impl Serialize for EventMessageSample {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.boxes
            .iter()
            .map(Serialize::serialized_len)
            .sum::<usize>()
            + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "EventMessageSample")?;
        let mut c = 0usize;
        for b in &self.boxes {
            c += b.serialize_into(&mut buf[c..])?;
        }
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// One child of an `evte` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum EventTrackChild {
    /// `silb`.
    SchemeList(SchemeIdListBox),
    /// Any other child (`btrt`, ...), kept as read.
    Other(OpaqueBox),
}

entry_child_impls!(EventTrackChild {
    SchemeList(SchemeIdListBox) = SILB, "silb";
});
broadcast_core::impl_spec_display!(EventTrackChild);

/// The `evte` sample entry.
pub type EventMessageSampleEntry = PlainCodecEntry<EventTrackChild>;

codec_entry_parse!(PlainCodecEntry, EventTrackChild, [EVTE], "evte");

impl PlainCodecEntry<EventTrackChild> {
    /// The `silb` child.
    #[must_use]
    pub fn scheme_list(&self) -> Option<&SchemeIdListBox> {
        self.children().iter().find_map(|c| match c {
            EventTrackChild::SchemeList(b) => Some(b),
            EventTrackChild::Other(_) => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silb_reads_the_printed_loop() {
        let mut body = alloc::vec![0, 0, 0, 0, 0, 0, 0, 2];
        body.extend_from_slice(b"urn:a:one\0v1\0\x01");
        body.push(0x81);
        let mut bytes = alloc::vec![0, 0, 0, 0, b's', b'i', b'l', b'b'];
        bytes.extend_from_slice(&body);
        bytes[3] = u8::try_from(bytes.len()).unwrap();
        let silb = SchemeIdListBox::parse(&bytes).unwrap();
        assert_eq!(silb.number_of_schemes(), 2);
        assert_eq!(silb.schemes().len(), 1);
        assert_eq!(silb.schemes()[0].scheme_id_uri().value(), b"urn:a:one");
        assert!(silb.schemes()[0].atleast_once());
        assert!(silb.other_schemes());
        assert_eq!(silb.final_flag_byte(), 0x81);
        assert_eq!(silb.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn a_sample_of_instances_round_trips() {
        let sample = EventMessageSample::new(alloc::vec![
            EventSampleBox::Instance(EventMessageInstanceBox::new(
                -5,
                90,
                7,
                b"urn:scte:scte35:2013:bin",
                b"",
                alloc::vec![0xFC, 0x30]
            )),
            EventSampleBox::Empty(EventMessageEmptyBox::new()),
        ]);
        let bytes = sample.try_to_bytes().unwrap();
        let parsed = EventMessageSample::parse(&bytes).unwrap();
        assert_eq!(parsed, sample);
        assert_eq!(
            parsed.instances().next().unwrap().presentation_time_delta(),
            -5
        );
    }
}
