//! Subtitle sample entries — `stpp` (TTML/IMSC) and `wvtt` (WebVTT) — and the WebVTT cue boxes.
//!
//! Clause numbers are those of the published second edition (ISO/IEC 14496-30:2018: TTML is clause 5,
//! WebVTT clause 6), read from the publisher's previews
//! (`private/specs-verified/mpeg/isobmff/previews/iso_iec_14496-30_2018_preview.md`, and the complete
//! Amd 1:2022 transcription beside it, which restates the `wvtt` entry class). The layouts are grounded on
//! evidence, not on the standard's text: MPEG's file-format conformance files (`16_vtt.mp4`, `19_ttml.mp4` and
//! their GPAC box descriptions), GPAC 26.07 output and dumps, and Bento4 `mp4dump`. The field table and
//! per-field verdicts are `private/specs-verified/de-facto/isobmff/stpp-wvtt.md`.
//!
//! # Sample entry types
//!
//! | Box type | Spec class                  | Handler | Doc              |
//! |----------|-----------------------------|---------|------------------|
//! | `stpp`   | XMLSubtitleSampleEntry      | `subt`  | ISO/IEC 14496-30:2018 5.5 (number held; layout evidence-grounded) |
//! | `wvtt`   | WVTTSampleEntry             | `text`  | ISO/IEC 14496-30:2018 6.5 + Amd 1:2022 (number held; layout evidence-grounded) |
//! | `c608`   | ClosedCaptionSampleEntry    | `clcp`  | QuickTime File Format |
//!
//! Both follow the `SampleEntry` base (6 reserved bytes + `data_reference_index` u16,
//! ISO/IEC 14496-12:2026 §8.5.2) and carry no `VisualSampleEntry` or `AudioSampleEntry`
//! sub-base — they are plain subtitle sample entries.
//!
//! `stpp` appends three null-terminated strings directly after the SampleEntry header;
//! any remaining bytes are optional boxes preserved verbatim for round-trip.
//!
//! `wvtt` appends a mandatory `vttC` box (WebVTT header block string), the recommended `vlab` and the optional
//! `btrt`. Cue samples contain `vttc` boxes with `payl`/`sttg`/`iden` children
//! (plus `vtta` boxes for `NOTE` text), and gap samples contain `vtte` boxes — these are sample-payload types, not boxes
//! inside the sample entry, but they are provided here for completeness so callers can
//! build and parse cue sample payloads.

use crate::box_support::{OpaqueBox, capture_children};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_OFFSET, BOX_TYPE_SIZE};
use crate::error::{Error, Result};
use crate::sample_entries::SAMPLE_ENTRY_RESERVED_LEN;
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::error::{BufferTooShort, InvalidValue};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

const SAMPLE_ENTRY_FIXED_LEN: usize = SAMPLE_ENTRY_RESERVED_LEN + core::mem::size_of::<u16>();
const DATA_REFERENCE_INDEX_OFFSET: usize = SAMPLE_ENTRY_RESERVED_LEN;
const SUBTITLE_CSTRING_COUNT: usize = 3;
const DUPLICATE_CHILD_ORDINAL: u64 = 2;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Parse a null-terminated C string from `buf` starting at `pos`.
/// Returns `(string, new_pos)` where `new_pos` points past the NUL byte.
fn parse_cstring(buf: &[u8], pos: usize) -> Result<(String, usize)> {
    let rest = &buf[pos..];
    let nul = rest
        .iter()
        .position(|&b| b == 0)
        .ok_or(Error::BufferTooShort(BufferTooShort::new(
            pos + rest.len() + 1,
            buf.len(),
            "null-terminated string",
        )))?;
    let s = core::str::from_utf8(&rest[..nul]).map_err(|_| {
        Error::InvalidValue(InvalidValue::new(
            "utf8 string",
            0,
            "invalid UTF-8 in null-terminated string",
        ))
    })?;
    Ok((String::from(s), pos + nul + 1))
}

/// Serialized length of a null-terminated string (payload + NUL byte).
fn cstring_len(s: &str) -> usize {
    s.len() + 1
}

// ---------------------------------------------------------------------------
// XmlSubtitleSampleEntry — 'stpp' (ISO/IEC 14496-30:2018 5.5; layout evidence-grounded)
// ---------------------------------------------------------------------------

/// XML subtitle sample entry (`stpp`) — ISO/IEC 14496-30:2018 5.5, layout evidence-grounded
/// (`private/specs-verified/de-facto/isobmff/stpp-wvtt.md`).
///
/// Carries TTML/IMSC subtitle tracks. Samples are whole XML documents.
/// The sample entry follows `SampleEntry` (reserved `[6]` + `data_reference_index`)
/// then three null-terminated strings identifying the XML namespace family,
/// followed by optional boxes (`btrt`, etc.) preserved verbatim.
///
/// Wire layout (verified against the conformance file and GPAC; see the de-facto note):
/// ```text
/// class XMLSubtitleSampleEntry extends SampleEntry('stpp') {
///     string namespace;             // null-terminated
///     string schema_location;       // null-terminated (may be empty)
///     string auxiliary_mime_types;  // null-terminated (may be empty)
///     // optional: BitRateBox, …
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct XmlSubtitleSampleEntry {
    /// The SampleEntry `reserved[6]` bytes, written back verbatim.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// Data reference index (SampleEntry field `[6:7]`).
    pub data_reference_index: u16,
    /// Space-separated XML namespace URIs (null-terminated on wire).
    pub namespace: String,
    /// Namespace–schema location pairs, null-terminated (may be empty).
    pub schema_location: String,
    /// Auxiliary MIME types, null-terminated (may be empty).
    pub auxiliary_mime_types: String,
    /// The entry's four-CC: `stpp`, or `encu` for the protected subtitle entry.
    pub codec_type: [u8; BOX_TYPE_SIZE],
    /// Optional trailing boxes (e.g. `btrt`) preserved verbatim for round-trip.
    pub extra_boxes: Vec<crate::box_support::OpaqueBox>,
    /// Bytes after the last complete child box that no header accounts for.
    ///
    /// An entry is needed to locate its samples, so its left-over bytes are
    /// carried rather than refused: a child header cut short, or a region too
    /// small to frame one, is written back where it was.
    pub trailing: Vec<u8>,
}

impl XmlSubtitleSampleEntry {
    /// Bytes of the fixed part before the children: the SampleEntry base and
    /// the three null-terminated strings.
    pub(crate) fn fixed_len(&self) -> usize {
        SAMPLE_ENTRY_FIXED_LEN
            + cstring_len(&self.namespace)
            + cstring_len(&self.schema_location)
            + cstring_len(&self.auxiliary_mime_types)
    }

    /// Create a new `stpp` sample entry with the given namespace.
    pub fn new(namespace: impl Into<String>) -> Self {
        Self {
            reserved: [0u8; SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: 1,
            namespace: namespace.into(),
            schema_location: String::new(),
            auxiliary_mime_types: String::new(),
            codec_type: STPP,
            extra_boxes: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// Parse from full box bytes (including the 8-byte box header).
    pub fn bare_parse(bytes: &[u8]) -> Result<Self> {
        let mut codec_type = [0u8; BOX_TYPE_SIZE];
        codec_type.copy_from_slice(bytes.get(BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE).ok_or(
            Error::BufferTooShort(BufferTooShort::new(
                BOX_HEADER_MIN_SIZE,
                bytes.len(),
                "stpp header",
            )),
        )?);
        // Minimum body: SampleEntry reserved+dri (8) + 3 NUL bytes = 11
        let body = crate::box_types::box_body(
            bytes,
            SAMPLE_ENTRY_FIXED_LEN + SUBTITLE_CSTRING_COUNT,
            "stpp",
        )?;
        // SampleEntry: reserved(6) + data_reference_index(2)
        let mut reserved = [0u8; SAMPLE_ENTRY_RESERVED_LEN];
        reserved.copy_from_slice(&body[..SAMPLE_ENTRY_RESERVED_LEN]);
        let data_reference_index =
            Reader::at(body, DATA_REFERENCE_INDEX_OFFSET).u16("sample entry")?;
        let pos = SAMPLE_ENTRY_FIXED_LEN; // into body
        let (namespace, pos) = parse_cstring(body, pos)?;
        let (schema_location, pos) = parse_cstring(body, pos)?;
        let (auxiliary_mime_types, pos) = parse_cstring(body, pos)?;

        let (extra_boxes, trailing) =
            crate::box_support::capture_children(body.get(pos..).unwrap_or_default()).into_parts();

        Ok(Self {
            reserved,
            data_reference_index,
            namespace,
            schema_location,
            auxiliary_mime_types,
            codec_type,
            extra_boxes,
            trailing,
        })
    }
}

impl<'a> Parse<'a> for XmlSubtitleSampleEntry {
    type Error = Error;
    /// Parse from full box bytes (including the 8-byte box header).
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::bare_parse(bytes)
    }
}

impl Serialize for XmlSubtitleSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + self.fixed_len();
        for eb in &self.extra_boxes {
            n += eb.serialized_len();
        }
        n += self.trailing.len();
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "XmlSubtitleSampleEntry")?;
        let mut c = 0usize;
        // box header: size(32) + fourcc(32)
        c += crate::box_types::write_box_header(buf, &self.codec_type, need)?;
        // SampleEntry: reserved(6) + data_reference_index(16).
        buf[c..c + SAMPLE_ENTRY_RESERVED_LEN].copy_from_slice(&self.reserved);
        c += SAMPLE_ENTRY_RESERVED_LEN;
        buf[c..c + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.data_reference_index.to_be_bytes());
        c += core::mem::size_of::<u16>();
        // namespace (null-terminated)
        buf[c..c + self.namespace.len()].copy_from_slice(self.namespace.as_bytes());
        c += self.namespace.len();
        buf[c] = 0;
        c += 1;
        // schema_location (null-terminated)
        buf[c..c + self.schema_location.len()].copy_from_slice(self.schema_location.as_bytes());
        c += self.schema_location.len();
        buf[c] = 0;
        c += 1;
        // auxiliary_mime_types (null-terminated)
        buf[c..c + self.auxiliary_mime_types.len()]
            .copy_from_slice(self.auxiliary_mime_types.as_bytes());
        c += self.auxiliary_mime_types.len();
        buf[c] = 0;
        c += 1;
        // extra boxes
        for eb in &self.extra_boxes {
            c += eb.serialize_into(&mut buf[c..])?;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(c + self.trailing.len())
    }
}

// ---------------------------------------------------------------------------
// WebVTT boxes — vttC, vttc, vtte, payl, sttg, iden
// ---------------------------------------------------------------------------

/// Define a WebVTT box whose body is one UTF-8 string with no terminator
/// (`vttC`, `payl`, `sttg`, `iden`): the struct, `new`, `bare_parse`, `Parse`
/// and the symmetric `Serialize`, identical bar the four-CC and field name.
macro_rules! utf8_text_box {
    (
        $(#[$meta:meta])*
        $name:ident, $fourcc:literal, $cc:literal, $field:ident, $field_doc:literal
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize))]
        pub struct $name {
            #[doc = $field_doc]
            pub $field: String,
        }

        impl $name {
            #[doc = concat!("Construct a new `", $fourcc, "` box.")]
            pub fn new($field: impl Into<String>) -> Self {
                Self {
                    $field: $field.into(),
                }
            }

            /// Parse from full box bytes (including 8-byte header).
            pub fn bare_parse(bytes: &[u8]) -> Result<Self> {
                need_in(bytes, BOX_HEADER_MIN_SIZE, $fourcc)?;
                let body = crate::box_types::parse_box(bytes)?.0.body;
                let text = core::str::from_utf8(body).map_err(|_| Error::InvalidValue(InvalidValue::new(concat!($fourcc, " ", stringify!($field)), 0, concat!("invalid UTF-8 in ", $fourcc, " ", stringify!($field)))))?;
                Ok(Self {
                    $field: String::from(text),
                })
            }
        }

        impl<'a> Parse<'a> for $name {
            type Error = Error;
            fn parse(bytes: &'a [u8]) -> Result<Self> {
                Self::bare_parse(bytes)
            }
        }

        impl Serialize for $name {
            type Error = Error;

            fn serialized_len(&self) -> usize {
                crate::box_types::box_len(BOX_HEADER_MIN_SIZE + self.$field.len())
            }

            fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                let need = self.serialized_len();
                need_out(buf, need, stringify!($name))?;
                let mut c = 0usize;
                c += crate::box_types::write_box_header(buf, $cc, need)?;
                buf[c..c + self.$field.len()].copy_from_slice(self.$field.as_bytes());
                c += self.$field.len();
                Ok(c)
            }
        }
    };
}

utf8_text_box! {
    /// WebVTT Configuration Box (`vttC`) — ISO/IEC 14496-30:2018 6.5 (layout evidence-grounded; `stpp-wvtt.md`).
    ///
    /// Contains the WebVTT file header block (e.g. `"WEBVTT"`), stored as a raw
    /// byte string (no NUL terminator on wire).
    WebVttConfigurationBox, "vttC", b"vttC", config, "The WebVTT header block string (e.g. `\"WEBVTT\"`)."
}

utf8_text_box! {
    /// WebVTT Cue Payload Box (`payl`) — ISO/IEC 14496-30:2018 6.6 (layout evidence-grounded; `stpp-wvtt.md`).
    ///
    /// The cue text payload, stored without NUL terminator.
    CuePayloadBox, "payl", b"payl", cue_text, "The cue text."
}

utf8_text_box! {
    /// WebVTT Cue Settings Box (`sttg`) — ISO/IEC 14496-30:2018 6.6 (layout evidence-grounded; `stpp-wvtt.md`).
    ///
    /// WebVTT cue settings string (position, alignment, etc.).
    CueSettingsBox, "sttg", b"sttg", settings, "The cue settings string."
}

utf8_text_box! {
    /// WebVTT Cue ID Box (`iden`) — ISO/IEC 14496-30:2018 6.6 (layout evidence-grounded; `stpp-wvtt.md`).
    ///
    /// Optional cue identifier string.
    CueIdBox, "iden", b"iden", cue_id, "The cue identifier."
}

utf8_text_box! {
    /// WebVTT Additional Text Box (`vtta`) — ISO/IEC 14496-30:2018 6.6 (layout evidence-grounded; `stpp-wvtt.md`).
    ///
    /// A sample-level box carrying WebVTT text that is not a cue, such as a
    /// `NOTE` comment block, as one UTF-8 string with no terminator. MP4Box and
    /// gpac both write it ahead of the cue that follows the comment (observed in
    /// `fixtures/subtitles/`).
    VttAdditionalTextBox, "vtta", b"vtta", text, "The additional text (e.g. a `NOTE` block, without the trailing blank line)."
}

/// Which child of a `vttc` sits at one position of its wire order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CueChild {
    Iden,
    Sttg,
    Payl,
    /// Index into [`VttCueBox::extra_children`].
    Extra(usize),
}

/// WebVTT Cue Box (`vttc`) — ISO/IEC 14496-30:2018 6.6 (layout evidence-grounded; `stpp-wvtt.md`).
///
/// A single presented cue. Contains a mandatory `payl` (payload) and
/// optional `sttg` (settings) and `iden` (identifier) children, plus any child
/// this crate does not model (`vsid` cue source id, `ctim` cue time, ...) kept
/// verbatim in [`extra_children`](Self::extra_children).
///
/// The child order seen on the wire is remembered, so a parsed cue serializes
/// to the same bytes: MP4Box and gpac both write `iden`, `sttg`, `payl`, which
/// is also the order of the spec's class (the identifier and settings precede
/// the payload). A cue built with [`new`](Self::new) is written in that order
/// too, after any extra children.
/// Used in media sample payloads, not in the sample entry itself.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct VttCueBox {
    /// Required cue payload (`payl`).
    pub payload: CuePayloadBox,
    /// Optional cue settings string (`sttg`).
    pub settings: Option<CueSettingsBox>,
    /// Optional cue identifier string (`iden`).
    pub cue_id: Option<CueIdBox>,
    /// Children this crate has no typed model for, verbatim (box header
    /// preserved through [`OpaqueBox`]).
    pub extra_children: Vec<crate::box_support::OpaqueBox>,
    /// Wire order of the children of a parsed cue; empty for a built one.
    #[cfg_attr(feature = "serde", serde(skip))]
    child_order: Vec<CueChild>,
}

/// Two cues are equal when their content is: the remembered wire order of the
/// children does not take part (a cue read from the wire equals the same cue
/// built with [`VttCueBox::new`]).
impl PartialEq for VttCueBox {
    fn eq(&self, other: &Self) -> bool {
        self.payload == other.payload
            && self.settings == other.settings
            && self.cue_id == other.cue_id
            && self.extra_children == other.extra_children
    }
}

impl Eq for VttCueBox {}

impl VttCueBox {
    /// Construct a new `vttc` box with a payload.
    pub fn new(payload: impl Into<String>) -> Self {
        Self {
            payload: CuePayloadBox::new(payload),
            settings: None,
            cue_id: None,
            extra_children: Vec::new(),
            child_order: Vec::new(),
        }
    }

    /// Parse from full box bytes (including 8-byte header).
    pub fn bare_parse(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE, "vttc")?;
        let body = crate::box_types::parse_box(bytes)?.0.body;
        let mut payload: Option<CuePayloadBox> = None;
        let mut settings: Option<CueSettingsBox> = None;
        let mut cue_id: Option<CueIdBox> = None;
        let mut extra_children: Vec<crate::box_support::OpaqueBox> = Vec::new();
        let mut child_order: Vec<CueChild> = Vec::new();
        let mut pos = 0usize;
        while pos + BOX_HEADER_MIN_SIZE <= body.len() {
            let sz = Reader::at(body, pos).u32("child box size")? as usize;
            if sz < BOX_HEADER_MIN_SIZE {
                break;
            }
            let end = pos.saturating_add(sz).min(body.len());
            let child = &body[pos..end];
            let fourcc = &child[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE];
            // ISO/IEC 14496-30 `VTTCueBox` lists each of `iden`/`sttg`/`payl`
            // once (private/specs-verified/mpeg/transmux/codec/captions-14496-30.md): a repeat cannot be held
            // in the typed fields (the last would win while the order listed
            // both, so `serialized_len` and `serialize_into` disagreed), so
            // it is rejected.
            match fourcc {
                b"payl" => {
                    if payload.is_some() {
                        return Err(duplicate_cue_child("payl"));
                    }
                    payload = Some(CuePayloadBox::bare_parse(child)?);
                    child_order.push(CueChild::Payl);
                }
                b"sttg" => {
                    if settings.is_some() {
                        return Err(duplicate_cue_child("sttg"));
                    }
                    settings = Some(CueSettingsBox::bare_parse(child)?);
                    child_order.push(CueChild::Sttg);
                }
                b"iden" => {
                    if cue_id.is_some() {
                        return Err(duplicate_cue_child("iden"));
                    }
                    cue_id = Some(CueIdBox::bare_parse(child)?);
                    child_order.push(CueChild::Iden);
                }
                other => {
                    let mut bt = [0u8; BOX_TYPE_SIZE];
                    bt.copy_from_slice(other);
                    child_order.push(CueChild::Extra(extra_children.len()));
                    extra_children.push(crate::box_support::OpaqueBox::new(
                        bt,
                        child[BOX_HEADER_MIN_SIZE..].to_vec(),
                    ));
                }
            }
            pos = pos.saturating_add(sz);
        }
        let payload = payload.ok_or(Error::BufferTooShort(BufferTooShort::new(
            0,
            0,
            "vttc missing required payl child",
        )))?;
        Ok(Self {
            payload,
            settings,
            cue_id,
            extra_children,
            child_order,
        })
    }

    /// The children in the order they are written: the remembered wire order
    /// for the ones that are still present, then whatever was added since
    /// (extras, then `iden`, `sttg`, `payl`).
    fn write_order(&self) -> Vec<CueChild> {
        let present = |c: &CueChild| match c {
            CueChild::Iden => self.cue_id.is_some(),
            CueChild::Sttg => self.settings.is_some(),
            CueChild::Payl => true,
            CueChild::Extra(i) => *i < self.extra_children.len(),
        };
        let mut order: Vec<CueChild> = self.child_order.iter().copied().filter(present).collect();
        let mut add = |c: CueChild| {
            if present(&c) && !order.contains(&c) {
                order.push(c);
            }
        };
        for i in 0..self.extra_children.len() {
            add(CueChild::Extra(i));
        }
        add(CueChild::Iden);
        add(CueChild::Sttg);
        add(CueChild::Payl);
        order
    }
}

/// A `vttc` child that the class admits at most once appeared a second time.
fn duplicate_cue_child(field: &'static str) -> Error {
    Error::InvalidValue(InvalidValue::new(
        field,
        DUPLICATE_CHILD_ORDINAL,
        "vttc admits at most one such child (ISO/IEC 14496-30 VTTCueBox)",
    ))
}

impl<'a> Parse<'a> for VttCueBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::bare_parse(bytes)
    }
}

impl Serialize for VttCueBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + self.payload.serialized_len();
        if let Some(s) = &self.settings {
            n += s.serialized_len();
        }
        if let Some(i) = &self.cue_id {
            n += i.serialized_len();
        }
        for e in &self.extra_children {
            n += BOX_HEADER_MIN_SIZE + e.data.len();
        }
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "VttCueBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_box_header(buf, b"vttc", need)?;
        for child in self.write_order() {
            match child {
                CueChild::Iden => {
                    if let Some(i) = &self.cue_id {
                        c += i.serialize_into(&mut buf[c..])?;
                    }
                }
                CueChild::Sttg => {
                    if let Some(s) = &self.settings {
                        c += s.serialize_into(&mut buf[c..])?;
                    }
                }
                CueChild::Payl => c += self.payload.serialize_into(&mut buf[c..])?,
                CueChild::Extra(i) => {
                    let e = &self.extra_children[i];
                    let len = BOX_HEADER_MIN_SIZE + e.data.len();
                    c += crate::box_types::write_box_header(&mut buf[c..], &e.box_type, len)?;
                    buf[c..c + e.data.len()].copy_from_slice(&e.data);
                    c += e.data.len();
                }
            }
        }
        Ok(c)
    }
}

/// WebVTT Empty Cue Box (`vtte`) — ISO/IEC 14496-30:2018 6.6 (layout evidence-grounded; `stpp-wvtt.md`).
///
/// A gap sample with no active cue. Wire: 8-byte header only (size=8, type=`vtte`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct VttEmptyCueBox;

impl VttEmptyCueBox {
    /// Parse from full box bytes (including 8-byte header).
    pub fn bare_parse(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE, "vtte")?;
        Ok(Self)
    }
}

impl<'a> Parse<'a> for VttEmptyCueBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::bare_parse(bytes)
    }
}

impl Serialize for VttEmptyCueBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = BOX_HEADER_MIN_SIZE;
        need_out(buf, need, "VttEmptyCueBox")?;
        buf[..4].copy_from_slice(&(BOX_HEADER_MIN_SIZE as u32).to_be_bytes());
        buf[4..8].copy_from_slice(b"vtte");
        Ok(BOX_HEADER_MIN_SIZE)
    }
}

// ---------------------------------------------------------------------------
// WebVTT sample payloads — a sequence of vttc / vtte / vtta boxes
// ---------------------------------------------------------------------------

/// One box of a `wvtt` media sample (ISO/IEC 14496-30:2018 6.6; layout evidence-grounded).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum WvttSampleBox {
    /// `vttc`: a cue active during the sample.
    Cue(VttCueBox),
    /// `vtte`: no cue is active (a gap).
    Empty(VttEmptyCueBox),
    /// `vtta`: additional non-cue text such as a `NOTE` block.
    AdditionalText(VttAdditionalTextBox),
    /// Any other box, verbatim.
    Other(crate::box_support::OpaqueBox),
}

/// Split a `wvtt` media sample into its boxes.
///
/// A sample is a plain sequence of boxes (no wrapper): one or more `vttc` (a
/// cue each; overlapping cues give several), `vtta` (a `NOTE` comment) or a
/// single `vtte` (a gap). Unknown box types are kept as
/// [`WvttSampleBox::Other`]. A box whose size field runs past the sample, or is
/// smaller than its header, is an error, as is a trailing partial header.
pub fn parse_wvtt_sample(sample: &[u8]) -> Result<Vec<WvttSampleBox>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < sample.len() {
        let rest = &sample[pos..];
        need_in(rest, BOX_HEADER_MIN_SIZE, "wvtt sample box header")?;
        let size = Reader::at(rest, 0).u32("wvtt sample box header")? as usize;
        if size < BOX_HEADER_MIN_SIZE || size > rest.len() {
            return Err(Error::InvalidValue(InvalidValue::new(
                "wvtt sample box size",
                size as u64,
                "box size is below the 8-byte header or past the end of the sample",
            )));
        }
        let boxed = &rest[..size];
        out.push(match &boxed[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] {
            b"vttc" => WvttSampleBox::Cue(VttCueBox::bare_parse(boxed)?),
            b"vtte" => WvttSampleBox::Empty(VttEmptyCueBox::bare_parse(boxed)?),
            b"vtta" => WvttSampleBox::AdditionalText(VttAdditionalTextBox::bare_parse(boxed)?),
            other => {
                let mut bt = [0u8; BOX_TYPE_SIZE];
                bt.copy_from_slice(other);
                WvttSampleBox::Other(crate::box_support::OpaqueBox::new(
                    bt,
                    boxed[BOX_HEADER_MIN_SIZE..].to_vec(),
                ))
            }
        });
        pos = pos.saturating_add(size);
    }
    Ok(out)
}

impl Serialize for WvttSampleBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            WvttSampleBox::Cue(b) => b.serialized_len(),
            WvttSampleBox::Empty(b) => b.serialized_len(),
            WvttSampleBox::AdditionalText(b) => b.serialized_len(),
            WvttSampleBox::Other(b) => BOX_HEADER_MIN_SIZE + b.data.len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            WvttSampleBox::Cue(b) => b.serialize_into(buf),
            WvttSampleBox::Empty(b) => b.serialize_into(buf),
            WvttSampleBox::AdditionalText(b) => b.serialize_into(buf),
            WvttSampleBox::Other(b) => {
                let need = BOX_HEADER_MIN_SIZE + b.data.len();
                need_out(buf, need, "WvttSampleBox")?;
                let mut c = crate::box_types::write_box_header(buf, &b.box_type, need)?;
                buf[c..c + b.data.len()].copy_from_slice(&b.data);
                c += b.data.len();
                Ok(c)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// WVTTSampleEntry — 'wvtt' (ISO/IEC 14496-30:2018 6.5 + Amd 1:2022; layout evidence-grounded)
// ---------------------------------------------------------------------------

/// WebVTT sample entry (`wvtt`) — ISO/IEC 14496-30:2018 6.5 as amended by
/// Amd 1:2022 (a published final amendment; the amended class is held in
/// `private/specs-verified/mpeg/isobmff/previews/iso_iec_14496-30_2018_amd1_2022_preview.md`;
/// the layout is evidence-grounded in `private/specs-verified/de-facto/isobmff/stpp-wvtt.md`).
///
/// Carries WebVTT subtitle tracks. Samples contain `vttc` or `vtte` boxes.
/// The amended class derives from `PlainTextSampleEntry`, whose wire form is the
/// `SampleEntry` one (reserved `[6]` + `data_reference_index`). Its children
/// follow in this order: the mandatory `vttC` configuration box, the
/// recommended `vlab` source label, and the optional `btrt` bit rate box of
/// ISO/IEC 14496-12:2026. A file without the recommended or optional boxes still
/// parses, and any child after `vttC` is kept verbatim, in order, for a
/// byte-identical rewrite; the layout of `vlab` is not held, so it stays opaque.
///
/// Wire layout:
/// ```text
/// class WVTTSampleEntry extends PlainTextSampleEntry('wvtt') {
///     WebVTTConfigurationBox config;  // 'vttC'
///     WebVTTSourceLabelBox   label;   // 'vlab', recommended
///     BitRateBox             bitrate; // 'btrt', optional
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct WvttSampleEntry {
    /// The SampleEntry `reserved[6]` bytes, written back verbatim.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// Data reference index (SampleEntry field `[6:7]`).
    pub data_reference_index: u16,
    /// WebVTT configuration box (`vttC`), mandatory.
    pub config: WebVttConfigurationBox,
    /// The boxes after `vttC` (the recommended `vlab`, the optional `btrt`), preserved verbatim in wire order.
    pub extra_boxes: Vec<crate::box_support::OpaqueBox>,
}

impl WvttSampleEntry {
    /// Construct a new `wvtt` sample entry with the given WebVTT header config.
    pub fn new(config: impl Into<String>) -> Self {
        Self {
            reserved: [0u8; SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: 1,
            config: WebVttConfigurationBox::new(config),
            extra_boxes: Vec::new(),
        }
    }

    /// Parse from full box bytes (including 8-byte header).
    pub fn bare_parse(bytes: &[u8]) -> Result<Self> {
        // Minimum: box header (8) + SampleEntry reserved+dri (8) + vttC header (8) = 24
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + SAMPLE_ENTRY_FIXED_LEN + BOX_HEADER_MIN_SIZE,
            "wvtt",
        )?;
        let body = crate::box_types::parse_box(bytes)?.0.body;
        let mut reserved = [0u8; SAMPLE_ENTRY_RESERVED_LEN];
        reserved.copy_from_slice(&body[..SAMPLE_ENTRY_RESERVED_LEN]);
        let data_reference_index =
            Reader::at(body, DATA_REFERENCE_INDEX_OFFSET).u16("sample entry")?;

        let mut pos = SAMPLE_ENTRY_FIXED_LEN;
        let mut config: Option<WebVttConfigurationBox> = None;
        let mut extra_boxes: Vec<crate::box_support::OpaqueBox> = Vec::new();

        while pos + BOX_HEADER_MIN_SIZE <= body.len() {
            let sz = Reader::at(body, pos).u32("child box size")? as usize;
            if sz < BOX_HEADER_MIN_SIZE {
                break;
            }
            let end = pos.saturating_add(sz);
            if end > body.len() {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    end,
                    body.len(),
                    "wvtt child box",
                )));
            }
            let child = &body[pos..end];
            let fourcc = &child[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE];
            match fourcc {
                b"vttC" => config = Some(WebVttConfigurationBox::bare_parse(child)?),
                _ => {
                    let mut bt = [0u8; BOX_TYPE_SIZE];
                    bt.copy_from_slice(fourcc);
                    extra_boxes.push(crate::box_support::OpaqueBox::new(
                        bt,
                        crate::box_types::parse_box(child)?.0.payload().to_vec(),
                    ));
                }
            }
            pos = end;
        }

        let config = config.ok_or(Error::BufferTooShort(BufferTooShort::new(
            0,
            0,
            "wvtt missing required vttC child",
        )))?;

        Ok(Self {
            reserved,
            data_reference_index,
            config,
            extra_boxes,
        })
    }
}

impl<'a> Parse<'a> for WvttSampleEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::bare_parse(bytes)
    }
}

impl Serialize for WvttSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        // box header (8) + SampleEntry reserved+dri (8) + vttC + extra boxes
        let mut n = BOX_HEADER_MIN_SIZE + SAMPLE_ENTRY_FIXED_LEN + self.config.serialized_len();
        for eb in &self.extra_boxes {
            n += eb.serialized_len();
        }
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "WvttSampleEntry")?;
        let mut c = 0usize;
        c += crate::box_types::write_box_header(buf, b"wvtt", need)?;
        // SampleEntry: reserved(6) + data_reference_index(16).
        buf[c..c + SAMPLE_ENTRY_RESERVED_LEN].copy_from_slice(&self.reserved);
        c += SAMPLE_ENTRY_RESERVED_LEN;
        buf[c..c + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.data_reference_index.to_be_bytes());
        c += core::mem::size_of::<u16>();
        // vttC configuration box
        c += self.config.serialize_into(&mut buf[c..])?;
        // optional extra boxes
        for eb in &self.extra_boxes {
            c += eb.serialize_into(&mut buf[c..])?;
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use broadcast_core::error::InvalidValue;

    use super::*;
    use broadcast_core::Serialize;

    #[test]
    fn xml_subtitle_sample_entry_round_trip() {
        let entry = XmlSubtitleSampleEntry::new("http://www.w3.org/ns/ttml");
        let bytes = entry.try_to_bytes().unwrap();
        assert_eq!(&bytes[4..8], b"stpp");
        let parsed = XmlSubtitleSampleEntry::bare_parse(&bytes).unwrap();
        assert_eq!(parsed, entry);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn wvtt_sample_entry_round_trip() {
        let entry = WvttSampleEntry::new("WEBVTT");
        let bytes = entry.try_to_bytes().unwrap();
        assert_eq!(&bytes[4..8], b"wvtt");
        let parsed = WvttSampleEntry::bare_parse(&bytes).unwrap();
        assert_eq!(parsed, entry);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn vtt_cue_box_round_trip() {
        let cue = VttCueBox::new("Hello World");
        let bytes = cue.try_to_bytes().unwrap();
        assert_eq!(&bytes[4..8], b"vttc");
        let parsed = VttCueBox::bare_parse(&bytes).unwrap();
        assert_eq!(parsed.payload.cue_text, "Hello World");
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    /// A `vttc` with children this crate does not model (`vsid`, `ctim`) and in
    /// an order other than iden/sttg/payl keeps every child and its position
    /// through parse -> serialize (spec-vector: no producer on hand writes
    /// `vsid`/`ctim`), and a cue built from scratch is written iden, sttg, payl.
    #[test]
    fn vttc_keeps_unmodelled_children_in_wire_order() {
        fn child(ty: &[u8; 4], body: &[u8]) -> Vec<u8> {
            let mut v = ((8 + body.len()) as u32).to_be_bytes().to_vec();
            v.extend_from_slice(ty);
            v.extend_from_slice(body);
            v
        }
        let mut body = Vec::new();
        body.extend(child(b"vsid", &[0, 0, 0, 7]));
        body.extend(child(b"payl", b"text"));
        body.extend(child(b"ctim", b"00:00:01.000"));
        body.extend(child(b"iden", b"id1"));
        let wire = child(b"vttc", &body);
        let cue = VttCueBox::bare_parse(&wire).unwrap();
        assert_eq!(cue.payload.cue_text, "text");
        assert_eq!(cue.cue_id.as_ref().unwrap().cue_id, "id1");
        assert_eq!(cue.extra_children.len(), 2);
        assert_eq!(&cue.extra_children[0].box_type, b"vsid");
        assert_eq!(cue.try_to_bytes().unwrap(), wire, "wire order preserved");

        let mut built = VttCueBox::new("p");
        built.settings = Some(CueSettingsBox::new("align:end"));
        built.cue_id = Some(CueIdBox::new("i"));
        let bytes = built.try_to_bytes().unwrap();
        let pos = |needle: &[u8]| bytes.windows(4).position(|w| w == needle).unwrap();
        assert!(pos(b"iden") < pos(b"sttg") && pos(b"sttg") < pos(b"payl"));
        assert_eq!(VttCueBox::bare_parse(&bytes).unwrap(), built);
    }

    #[test]
    fn vtta_round_trips_a_note_block() {
        let b = VttAdditionalTextBox::new("NOTE hello");
        let bytes = b.try_to_bytes().unwrap();
        assert_eq!(&bytes[4..8], b"vtta");
        assert_eq!(VttAdditionalTextBox::bare_parse(&bytes).unwrap(), b);
        let sample = [bytes.clone(), VttEmptyCueBox.try_to_bytes().unwrap()].concat();
        let parsed = parse_wvtt_sample(&sample).unwrap();
        assert!(matches!(parsed[0], WvttSampleBox::AdditionalText(_)));
        assert!(matches!(parsed[1], WvttSampleBox::Empty(_)));
        // A box that runs past the sample is an error, not a silent truncation.
        assert!(matches!(
            parse_wvtt_sample(&bytes[..bytes.len() - 1]),
            Err(Error::InvalidValue(InvalidValue {
                field: "wvtt sample box size",
                ..
            }))
        ));
        assert!(matches!(
            parse_wvtt_sample(&[0, 0, 0, 4, b'v', b't', b't', b'e']),
            Err(Error::InvalidValue(InvalidValue {
                field: "wvtt sample box size",
                value: 4,
                ..
            }))
        ));
    }

    #[test]
    fn vtte_round_trip() {
        let vtte = VttEmptyCueBox;
        let bytes = vtte.try_to_bytes().unwrap();
        assert_eq!(bytes.len(), 8);
        assert_eq!(&bytes[4..8], b"vtte");
        let parsed = VttEmptyCueBox::bare_parse(&bytes).unwrap();
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    /// r04-W45: the `stpp`/`wvtt` SampleEntry reserved 6 bytes must be written
    /// as zeros, not skipped — `Serialize` accepts any `&mut [u8]`, so a dirty
    /// caller buffer would otherwise leak garbage into a reserved field.
    /// Serializing into a 0xFF-filled buffer must equal `to_bytes()`.
    #[test]
    fn reserved_bytes_written_as_zeros_into_a_dirty_buffer() {
        fn check<T: Serialize>(value: &T, what: &str)
        where
            <T as Serialize>::Error: core::fmt::Debug,
        {
            let clean = value.try_to_bytes().unwrap();
            let mut dirty = alloc::vec![0xFFu8; clean.len()];
            value
                .serialize_into(&mut dirty)
                .expect("serialize into a correctly-sized buffer");
            assert_eq!(dirty, clean, "{what}: dirty-buffer bytes must match");
            // The six reserved bytes sit right after the 8-byte box header.
            assert_eq!(&clean[8..14], &[0u8; 6], "{what}: 6 reserved bytes");
        }
        check(
            &XmlSubtitleSampleEntry::new("http://www.w3.org/ns/ttml"),
            "stpp",
        );
        check(&WvttSampleEntry::new("WEBVTT"), "wvtt");
    }

    /// `PartialEq` compares every field that reaches the wire: a cue whose
    /// payload, settings, id or extras differ is not equal. The remembered wire
    /// order is deliberately excluded.
    #[test]
    fn vtt_cue_equality_observes_each_field_but_not_wire_order() {
        let base = VttCueBox::new("text");
        let mut with_settings = base.clone();
        with_settings.settings = Some(CueSettingsBox::new("align:end"));
        let mut with_id = base.clone();
        with_id.cue_id = Some(CueIdBox::new("id1"));
        let mut with_extra = base.clone();
        with_extra.extra_children = alloc::vec![crate::box_support::OpaqueBox::new(
            *b"vsid",
            alloc::vec![0, 0, 0, 7],
        )];
        let mut other_payload = base.clone();
        other_payload.payload = CuePayloadBox::new("other");

        assert_ne!(base, with_settings);
        assert_ne!(base, with_id);
        assert_ne!(base, with_extra);
        assert_ne!(base, other_payload);

        let mut same_content_other_order = base.clone();
        same_content_other_order.child_order = alloc::vec![CueChild::Payl];
        assert_eq!(base, same_content_other_order);
    }
}

// ---------------------------------------------------------------------------
// ClosedCaptionSampleEntry — 'c608' (QuickTime File Format)
// ---------------------------------------------------------------------------

/// Four-CC of the QuickTime closed-caption sample entry (`c608`).
pub const C608: [u8; BOX_TYPE_SIZE] = *b"c608";
/// Four-CC of the QuickTime CEA-708 closed-caption sample entry (`c708`).
pub const C708: [u8; BOX_TYPE_SIZE] = *b"c708";

/// QuickTime closed-caption sample entry (`c608`) — QuickTime File Format,
/// "Closed captioning sample description".
///
/// The entry adds no fields to the `SampleEntry` base; any child boxes after
/// the fixed part are preserved verbatim so a track round-trips.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ClosedCaptionSampleEntry {
    codec_type: [u8; BOX_TYPE_SIZE],
    reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    config_boxes: Vec<OpaqueBox>,
    trailing: Vec<u8>,
}

impl ClosedCaptionSampleEntry {
    /// Build a version-0 entry with `data_reference_index` 1 and no children.
    #[must_use]
    pub fn new() -> Self {
        Self {
            codec_type: C608,
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: 1,
            config_boxes: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// Select the CEA-708 data format (`c708`) instead of the default `c608`.
    #[must_use]
    pub fn with_codec_type(mut self, codec_type: [u8; BOX_TYPE_SIZE]) -> Self {
        self.codec_type = codec_type;
        self
    }

    /// The entry's four-CC: `c608` or `c708`.
    #[must_use]
    pub const fn codec_type(&self) -> [u8; BOX_TYPE_SIZE] {
        self.codec_type
    }

    /// Set `data_reference_index`.
    #[must_use]
    pub fn with_data_reference_index(mut self, index: u16) -> Self {
        self.data_reference_index = index;
        self
    }

    /// The SampleEntry `reserved[6]` bytes, carried verbatim.
    #[must_use]
    pub fn reserved(&self) -> &[u8; SAMPLE_ENTRY_RESERVED_LEN] {
        &self.reserved
    }

    /// The `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// The complete child boxes after the fixed part, verbatim.
    #[must_use]
    pub fn config_boxes(&self) -> &[OpaqueBox] {
        &self.config_boxes
    }

    /// Bytes after the last complete child.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the whole entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + SAMPLE_ENTRY_FIXED_LEN,
            "c608 sample entry",
        )?;
        let mut codec_type = [0u8; BOX_TYPE_SIZE];
        codec_type.copy_from_slice(&bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
        if codec_type != C608 && codec_type != C708 {
            return Err(Error::UnexpectedBox {
                expected: "c608 or c708",
            });
        }
        let mut reserved = [0u8; SAMPLE_ENTRY_RESERVED_LEN];
        reserved.copy_from_slice(
            bytes
                .get(BOX_HEADER_MIN_SIZE..BOX_HEADER_MIN_SIZE + SAMPLE_ENTRY_RESERVED_LEN)
                .ok_or(Error::BufferTooShort(BufferTooShort::new(
                    BOX_HEADER_MIN_SIZE + SAMPLE_ENTRY_RESERVED_LEN,
                    bytes.len(),
                    "c608 reserved",
                )))?,
        );
        let data_reference_index =
            Reader::at(bytes, BOX_HEADER_MIN_SIZE + DATA_REFERENCE_INDEX_OFFSET)
                .u16("c608 data_reference_index")?;
        let region = bytes
            .get(BOX_HEADER_MIN_SIZE + SAMPLE_ENTRY_FIXED_LEN..)
            .unwrap_or_default();
        let (config_boxes, trailing) = capture_children(region).into_parts();
        Ok(Self {
            codec_type,
            reserved,
            data_reference_index,
            config_boxes,
            trailing,
        })
    }
}

impl Default for ClosedCaptionSampleEntry {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> Parse<'a> for ClosedCaptionSampleEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for ClosedCaptionSampleEntry {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let children: usize = self
            .config_boxes
            .iter()
            .map(Serialize::serialized_len)
            .sum();
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE + SAMPLE_ENTRY_FIXED_LEN + children + self.trailing.len(),
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ClosedCaptionSampleEntry")?;
        let mut c = crate::box_types::write_box_header(buf, &self.codec_type, need)?;
        buf[c..c + SAMPLE_ENTRY_RESERVED_LEN].copy_from_slice(&self.reserved);
        c += SAMPLE_ENTRY_RESERVED_LEN;
        buf[c..c + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.data_reference_index.to_be_bytes());
        c += core::mem::size_of::<u16>();
        for child in &self.config_boxes {
            c += child.serialize_into(&mut buf[c..])?;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        c += self.trailing.len();
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// TextSubtitleSampleEntry — 'sbtt' (§12.6.3)
// ---------------------------------------------------------------------------

/// Four-CC of the XML subtitle sample entry (`stpp`).
pub const STPP: [u8; BOX_TYPE_SIZE] = *b"stpp";
/// Four-CC of the protected XML subtitle entry (`encu`, §13.4.2 Table 13).
pub const ENCU: [u8; BOX_TYPE_SIZE] = *b"encu";
/// Four-CC of the text subtitle sample entry (`sbtt`).
pub const SBTT: [u8; BOX_TYPE_SIZE] = *b"sbtt";

/// The text subtitle sample entry (`sbtt`) — ISO/IEC 14496-12:2026 §12.6.3.
///
/// `TextSubtitleSampleEntry extends SubtitleSampleEntry('sbtt')` with two
/// null-terminated strings (`content_encoding`, `mime_format`) and an optional
/// `TextConfigBox`; every later box is kept verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TextSubtitleSampleEntry {
    reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    content_encoding: Vec<u8>,
    mime_format: Vec<u8>,
    config_boxes: Vec<OpaqueBox>,
    trailing: Vec<u8>,
}

impl TextSubtitleSampleEntry {
    /// Bytes of the fixed part before the children: the SampleEntry base and
    /// the two null-terminated strings.
    pub(crate) fn fixed_len(&self) -> usize {
        SAMPLE_ENTRY_FIXED_LEN + self.content_encoding.len() + 1 + self.mime_format.len() + 1
    }

    /// Build one from its two MIME strings.
    #[must_use]
    pub fn new(content_encoding: &[u8], mime_format: &[u8]) -> Self {
        Self {
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: 1,
            content_encoding: content_encoding.to_vec(),
            mime_format: mime_format.to_vec(),
            config_boxes: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// The `content_encoding` string (empty when the samples are not encoded).
    #[must_use]
    pub fn content_encoding(&self) -> &[u8] {
        &self.content_encoding
    }

    /// The `mime_format` string.
    #[must_use]
    pub fn mime_format(&self) -> &[u8] {
        &self.mime_format
    }

    /// The `TextConfigBox` and any later box, verbatim.
    #[must_use]
    pub fn config_boxes(&self) -> &[OpaqueBox] {
        &self.config_boxes
    }

    /// Parse a whole entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE + SAMPLE_ENTRY_FIXED_LEN, "sbtt")?;
        if bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != SBTT {
            return Err(Error::UnexpectedBox { expected: "sbtt" });
        }
        let body = &bytes[BOX_HEADER_MIN_SIZE..];
        let mut reserved = [0u8; SAMPLE_ENTRY_RESERVED_LEN];
        reserved.copy_from_slice(&body[..SAMPLE_ENTRY_RESERVED_LEN]);
        let data_reference_index = Reader::at(body, DATA_REFERENCE_INDEX_OFFSET).u16("sbtt")?;
        let (content_encoding, at) = parse_cstring(body, SAMPLE_ENTRY_FIXED_LEN)?;
        let (mime_format, at) = parse_cstring(body, at)?;
        let (config_boxes, trailing) = capture_children(&body[at..]).into_parts();
        Ok(Self {
            reserved,
            data_reference_index,
            content_encoding: content_encoding.into_bytes(),
            mime_format: mime_format.into_bytes(),
            config_boxes,
            trailing,
        })
    }
}

impl<'a> Parse<'a> for TextSubtitleSampleEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for TextSubtitleSampleEntry {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let children: usize = self
            .config_boxes
            .iter()
            .map(Serialize::serialized_len)
            .sum();
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE + self.fixed_len() + children + self.trailing.len(),
        )
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "TextSubtitleSampleEntry")?;
        let mut c = crate::box_types::write_box_header(buf, &SBTT, need)?;
        buf[c..c + SAMPLE_ENTRY_RESERVED_LEN].copy_from_slice(&self.reserved);
        c += SAMPLE_ENTRY_RESERVED_LEN;
        buf[c..c + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.data_reference_index.to_be_bytes());
        c += core::mem::size_of::<u16>();
        for text in [&self.content_encoding, &self.mime_format] {
            buf[c..c + text.len()].copy_from_slice(text);
            c += text.len();
            buf[c] = 0;
            c += 1;
        }
        for child in &self.config_boxes {
            c += child.serialize_into(&mut buf[c..])?;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        c += self.trailing.len();
        Ok(c)
    }
}
