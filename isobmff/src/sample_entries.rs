//! AVC/HEVC sample entries and their config boxes — ISO/IEC 14496-15:2017 §5.4.2.1, §8.4.1.1.
//!
//! Sample entries live inside `stsd` and extend `VisualSampleEntry`. Each carries
//! a configuration box (`avcC` or `hvcC`) containing the decoder configuration record
//! with parameter sets (SPS/PPS/VPS).
//!
//! # Types
//!
//! | Sample entry | Four-CC | Params in sample entry | Params in-band |
//! |---------------|---------|----------------------|----------------|
//! | `avc1`        | avc1    | yes                   | no             |
//! | `avc3`        | avc3    | yes                   | yes            |
//! | `avc2`        | avc2    | yes (extractors)      | no             |
//! | `avc4`        | avc4    | yes (extractors)      | yes            |
//! | `hvc1`        | hvc1    | yes (`array_completeness=1`) | no      |
//! | `hev1`        | hev1    | yes                   | yes            |

use crate::avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_OFFSET, BOX_TYPE_SIZE};
use crate::error::{Error, Result};
use crate::hevc_config::{HEVCConfigurationBox, HEVCDecoderConfigurationRecord};
use alloc::boxed::Box;
use alloc::vec::Vec;
use broadcast_core::error::BufferTooShort;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

/// Length of the VisualSampleEntry fixed fields (ISO/IEC 14496-12:2026 §12.1.3).
/// 6+2(data_ref_index)+8+2(width)+2(height)+4(horiz)+4(vert)+4(reserved)+2(frame_count)+
/// 32(compressorname)+2(depth)+2(predefined) = 78
pub(crate) const VISUAL_SAMPLE_ENTRY_SIZE: usize = 78;

/// Fewest bytes a bare `avc1`/`hvc1` entry can have: the 8-byte box header, the
/// fixed VisualSampleEntry fields, and the 8-byte header of its config box.
const BARE_ENTRY_MIN_LEN: usize = 8 + VISUAL_SAMPLE_ENTRY_SIZE + 8;
const COMPRESSOR_NAME_LEN: usize = 32;
/// `SampleEntry` `reserved[6]` (ISO/IEC 14496-12:2026 §8.5.2.2).
pub const SAMPLE_ENTRY_RESERVED_LEN: usize = 6;
const VISUAL_RESERVED_FIELDS_LEN: usize = 16;
const VISUAL_DATA_REFERENCE_INDEX_OFFSET: usize = 6;
const VISUAL_WIDTH_OFFSET: usize = 24;
const VISUAL_HEIGHT_OFFSET: usize = 26;
const VISUAL_HORIZONTAL_RESOLUTION_OFFSET: usize = 28;
const VISUAL_VERTICAL_RESOLUTION_OFFSET: usize = 32;
const VISUAL_DATA_SIZE_OFFSET: usize = 36;
const VISUAL_FRAME_COUNT_OFFSET: usize = 40;
const VISUAL_COMPRESSOR_NAME_OFFSET: usize = 42;
const VISUAL_DEPTH_OFFSET: usize = 74;
const VISUAL_PREDEFINED_OFFSET: usize = 76;
const DEFAULT_RESOLUTION_16_16: u32 = 0x0048_0000;
const DEFAULT_DEPTH: u16 = 0x0018;
const RESERVED_PREDEFINED: u16 = 0xFFFF;
const AVC_COMPRESSOR_NAME_FIELD_LEN: usize = 11;
const HEVC_COMPRESSOR_NAME_FIELD_LEN: usize = 12;
const VVC_COMPRESSOR_NAME_FIELD_LEN: usize = 10;

// ---------------------------------------------------------------------------
// VisualSampleEntry fields (common to all visual sample entries)
// ---------------------------------------------------------------------------

/// Fixed fields shared by all visual sample entries, per ISO/IEC 14496-12:2026 §12.1.3.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct VisualSampleEntryFields {
    /// The SampleEntry `reserved[6]` bytes (ISO/IEC 14496-12:2026 §8.5.2.2),
    /// kept verbatim: a QuickTime file carries its own values there.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// Data reference index (SampleEntry field at body offset 6-7).
    pub data_reference_index: u16,
    /// The `pre_defined(16) + reserved(16) + pre_defined[3]×32` block
    /// (§12.1.3), kept verbatim: QuickTime uses it for `revision_level`,
    /// `vendor` and the temporal/spatial quality fields.
    pub pre_defined_and_reserved: [u8; VISUAL_RESERVED_FIELDS_LEN],
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
    /// Horizontal resolution (fixed-point 16.16, default 0x00480000 = 72 dpi).
    pub horizontal_resolution: u32,
    /// Vertical resolution (fixed-point 16.16).
    pub vertical_resolution: u32,
    /// Data size (reserved, 0).
    pub data_size: u32,
    /// Frame count (typically 1).
    pub frame_count: u16,
    /// Compressor name (32 bytes, zero-padded).
    pub compressorname: [u8; COMPRESSOR_NAME_LEN],
    /// Depth (typically 0x0018 = 24).
    pub depth: u16,
    /// Pre-defined (reserved, -1 = 0xFFFF).
    pub predefined: u16,
    /// Bytes after the last complete child box, kept verbatim (a writer may pad
    /// a visual sample entry to a four-byte boundary).
    pub trailing: Box<[u8]>,
}

impl Default for VisualSampleEntryFields {
    fn default() -> Self {
        Self {
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: 1,
            pre_defined_and_reserved: [0; VISUAL_RESERVED_FIELDS_LEN],
            width: 0,
            height: 0,
            horizontal_resolution: DEFAULT_RESOLUTION_16_16,
            vertical_resolution: DEFAULT_RESOLUTION_16_16,
            data_size: 0,
            frame_count: 1,
            compressorname: [0u8; COMPRESSOR_NAME_LEN],
            depth: DEFAULT_DEPTH,
            predefined: RESERVED_PREDEFINED,
            trailing: Box::default(),
        }
    }
}

impl VisualSampleEntryFields {
    /// Number of bytes serialized (constant).
    pub const fn serialized_len() -> usize {
        VISUAL_SAMPLE_ENTRY_SIZE
    }

    /// Parse the VisualSampleEntry fixed fields from full box bytes (including the
    /// 8-byte box header). `what` names the box for error context.
    pub fn parse_body(bytes: &[u8], what: &'static str) -> Result<Self> {
        let body = crate::box_types::box_body(bytes, VISUAL_SAMPLE_ENTRY_SIZE, what)?;
        let mut reserved = [0u8; SAMPLE_ENTRY_RESERVED_LEN];
        reserved.copy_from_slice(&body[..SAMPLE_ENTRY_RESERVED_LEN]);
        let mut pre_defined_and_reserved = [0u8; VISUAL_RESERVED_FIELDS_LEN];
        pre_defined_and_reserved.copy_from_slice(
            &body[SAMPLE_ENTRY_RESERVED_LEN + core::mem::size_of::<u16>()
                ..SAMPLE_ENTRY_RESERVED_LEN
                    + core::mem::size_of::<u16>()
                    + VISUAL_RESERVED_FIELDS_LEN],
        );
        let region = body.get(VISUAL_SAMPLE_ENTRY_SIZE..).unwrap_or(&[]);
        let trailing = crate::box_support::capture_children(region)
            .into_parts()
            .1
            .into_boxed_slice();
        Ok(Self {
            trailing,
            reserved,
            data_reference_index: Reader::at(body, VISUAL_DATA_REFERENCE_INDEX_OFFSET).u16(what)?,
            pre_defined_and_reserved,
            width: Reader::at(body, VISUAL_WIDTH_OFFSET).u16(what)?,
            height: Reader::at(body, VISUAL_HEIGHT_OFFSET).u16(what)?,
            horizontal_resolution: Reader::at(body, VISUAL_HORIZONTAL_RESOLUTION_OFFSET)
                .u32(what)?,
            vertical_resolution: Reader::at(body, VISUAL_VERTICAL_RESOLUTION_OFFSET).u32(what)?,
            data_size: Reader::at(body, VISUAL_DATA_SIZE_OFFSET).u32(what)?,
            frame_count: Reader::at(body, VISUAL_FRAME_COUNT_OFFSET).u16(what)?,
            compressorname: {
                let mut c = [0u8; COMPRESSOR_NAME_LEN];
                c.copy_from_slice(
                    &body[VISUAL_COMPRESSOR_NAME_OFFSET
                        ..VISUAL_COMPRESSOR_NAME_OFFSET + COMPRESSOR_NAME_LEN],
                );
                c
            },
            depth: Reader::at(body, VISUAL_DEPTH_OFFSET).u16(what)?,
            predefined: Reader::at(body, VISUAL_PREDEFINED_OFFSET).u16(what)?,
        })
    }

    /// The child-box region of a whole visual sample-entry box `bytes`: the
    /// bytes after the header and the fixed fields, with the length checked
    /// against the box's real header size (8 or, for `largesize`, 16).
    pub(crate) fn children_region<'a>(bytes: &'a [u8], what: &'static str) -> Result<&'a [u8]> {
        Ok(
            &crate::box_types::box_body(bytes, VISUAL_SAMPLE_ENTRY_SIZE, what)?
                [VISUAL_SAMPLE_ENTRY_SIZE..],
        )
    }

    /// Serialize the fixed fields into a buffer (public for external sample entries).
    pub fn serialize_body_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.serialize_into(buf)
    }

    /// Serialize the fixed fields into a buffer.
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, VISUAL_SAMPLE_ENTRY_SIZE, "VisualSampleEntryFields")?;
        let mut cursor = 0usize;

        // The SampleEntry `reserved[6]`, written from the parsed value: a
        // QuickTime file keeps `revision_level`/`vendor` in this block.
        buf[cursor..cursor + SAMPLE_ENTRY_RESERVED_LEN].copy_from_slice(&self.reserved);
        cursor += SAMPLE_ENTRY_RESERVED_LEN;
        // data_reference_index (16)
        buf[cursor..cursor + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.data_reference_index.to_be_bytes());
        cursor += core::mem::size_of::<u16>();
        // pre_defined(16) + reserved(16) + pre_defined[3]×32 — §12.1.3; kept
        // verbatim because QuickTime stores `revision_level`, `vendor` and the
        // temporal/spatial quality fields here.
        buf[cursor..cursor + VISUAL_RESERVED_FIELDS_LEN]
            .copy_from_slice(&self.pre_defined_and_reserved);
        cursor += VISUAL_RESERVED_FIELDS_LEN;
        // width (16)
        buf[cursor..cursor + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.width.to_be_bytes());
        cursor += core::mem::size_of::<u16>();
        // height (16)
        buf[cursor..cursor + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.height.to_be_bytes());
        cursor += core::mem::size_of::<u16>();
        // horizontal resolution (32, fixed-16.16)
        buf[cursor..cursor + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.horizontal_resolution.to_be_bytes());
        cursor += core::mem::size_of::<u32>();
        // vertical resolution (32, fixed-16.16)
        buf[cursor..cursor + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.vertical_resolution.to_be_bytes());
        cursor += core::mem::size_of::<u32>();
        // data size (32, reserved = 0)
        buf[cursor..cursor + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.data_size.to_be_bytes());
        cursor += core::mem::size_of::<u32>();
        // frame count (16)
        buf[cursor..cursor + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.frame_count.to_be_bytes());
        cursor += core::mem::size_of::<u16>();
        // compressorname (32 bytes)
        buf[cursor..cursor + COMPRESSOR_NAME_LEN].copy_from_slice(&self.compressorname);
        cursor += COMPRESSOR_NAME_LEN;
        // depth (16)
        buf[cursor..cursor + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.depth.to_be_bytes());
        cursor += core::mem::size_of::<u16>();
        // predefined (16)
        buf[cursor..cursor + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.predefined.to_be_bytes());
        cursor += core::mem::size_of::<u16>();

        Ok(cursor)
    }
}

/// Write one visual sample entry: its box header, the fixed
/// `VisualSampleEntry` fields (ISO/IEC 14496-12:2026 §12.1.3), the codec
/// configuration box `config`, then every `extra_boxes` child. Shared by the
/// `avc1`/`hvc1`/`vvc1` entries (#2005).
pub(crate) fn serialize_visual_sample_entry(
    buf: &mut [u8],
    codec_type: &[u8; BOX_TYPE_SIZE],
    need: usize,
    visual: &VisualSampleEntryFields,
    config: &[u8],
    extra_boxes: &[crate::box_support::OpaqueBox],
    config_position: usize,
) -> Result<usize> {
    need_out(buf, need, "box")?;
    let mut cursor = crate::box_types::write_box_header(buf, codec_type, need)?;
    cursor += visual.serialize_into(&mut buf[cursor..])?;
    let split = config_position.min(extra_boxes.len());
    for eb in &extra_boxes[..split] {
        cursor += eb.serialize_child_into(&mut buf[cursor..], false)?;
    }
    let end = cursor + config.len();
    need_out(buf, end, "box")?;
    buf[cursor..end].copy_from_slice(config);
    cursor = end;
    let after = &extra_boxes[split..];
    for (index, eb) in after.iter().enumerate() {
        // A `size == 0` child may only use that form when nothing follows it
        // in the entry (§4.2), so the tail decides.
        let is_last = index + 1 == after.len() && visual.trailing.is_empty();
        cursor += eb.serialize_child_into(&mut buf[cursor..], is_last)?;
    }
    if !visual.trailing.is_empty() {
        let end = cursor + visual.trailing.len();
        need_out(buf, end, "box")?;
        buf[cursor..end].copy_from_slice(&visual.trailing);
        cursor = end;
    }
    Ok(cursor)
}

fn cuva_configuration_from_extra(
    extra_boxes: &[crate::box_support::OpaqueBox],
) -> Option<crate::hdr_vivid::CuvvConfigurationBox> {
    extra_boxes
        .iter()
        .find(|box_| box_.box_type == crate::hdr_vivid::CUVV)
        .and_then(|box_| box_.try_to_bytes().ok())
        .and_then(|bytes| crate::hdr_vivid::CuvvConfigurationBox::parse(&bytes).ok())
}

/// How many non-config boxes precede `config_fourcc` in a visual entry's
/// child region. Stops at the config box or the first malformed length.
fn extra_boxes_before(
    region: &[u8],
    skip: &[&[u8; BOX_TYPE_SIZE]],
    config_fourcc: &[u8; BOX_TYPE_SIZE],
) -> usize {
    crate::box_support::capture_children(region)
        .into_parts()
        .0
        .iter()
        .take_while(|box_| box_.box_type != *config_fourcc)
        .filter(|box_| !skip.iter().any(|k| **k == box_.box_type))
        .count()
}

/// Find a config box (e.g. `avcC`) inside the sample entry's config region.
/// Returns the full box bytes (including 8-byte header).
///
/// `size` is an untrusted wire `u32` (ISO/IEC 14496-12:2026 §4.2 `Box.size`),
/// so the walk reports a child that runs past `region` (an overrun is an
/// `Err`, never an out-of-bounds slice, audit finding #2). A damaged child is
/// therefore never handed back clamped and re-emitted at a length the file did
/// not state: the entry reports its config box missing instead.
pub(crate) fn find_config_box<'a>(
    region: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
) -> Option<&'a [u8]> {
    crate::box_types::BoxIter::new(region)
        .filter_map(|b| b.ok())
        .find(|b| b.header.box_type.is(fourcc))
        .map(|b| b.bytes)
}

/// Every child of a sample entry except the one named by `fourcc`, each as its
/// *whole* box bytes (header included) so a parse -> serialize re-emits it
/// verbatim.
///
/// A `vp09`/`av01` entry carries `pasp`, `btrt`, `colr` and friends alongside
/// its config box (ISO/IEC 14496-12:2026 §8.5.2.2, §12.1.5); modelling only
/// the config box dropped the rest (audit item 9).
/// One child of a `vp09`/`av01` sample entry, in wire order.
///
/// A sample entry's children (its config box plus `pasp`/`btrt`/`colr`/…) have
/// no order of their own in the struct, so the position of each is recorded
/// here: emitting the config box first unconditionally reordered a real entry
/// whose `pasp` preceded it (audit item 3, round 3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SampleEntryChild {
    /// The codec configuration box (`vpcC`/`av1C`) at its wire position.
    Config,
    /// The HDR Vivid `cuvv` configuration child.
    Cuvv(crate::hdr_vivid::CuvvConfigurationBox),
    /// Any other child, verbatim as its whole box bytes.
    Other(Vec<u8>),
}

/// Parse a sample entry's children in wire order, taking each child's bytes.
///
/// Errors on a truncated child rather than clamping it: the old code used
/// `min(len)` and kept a child whose declared size had fewer bytes behind it,
/// and `break`ed on a `size < 8` child, dropping every sibling after it (audit
/// item 3, round 3).
pub(crate) fn entry_children(
    region: &[u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
) -> Result<Vec<SampleEntryChild>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let mut config_seen = false;
    while off < region.len() {
        let Some(rest) = region.get(off..) else {
            break;
        };
        let (bx, consumed) = crate::box_types::parse_box(rest)?;
        if bx.header.box_type.is(fourcc) && !config_seen && !bx.to_end() && !bx.has_largesize() {
            config_seen = true;
            out.push(SampleEntryChild::Config);
        } else if bx.header.box_type.is(&crate::hdr_vivid::CUVV)
            && !bx.to_end()
            && !bx.has_largesize()
            && let Ok(typed) = crate::hdr_vivid::CuvvConfigurationBox::parse(&rest[..consumed])
        {
            out.push(SampleEntryChild::Cuvv(typed));
        } else {
            config_seen |= bx.header.box_type.is(fourcc);
            out.push(SampleEntryChild::Other(rest[..consumed].to_vec()));
        }
        // A `size == 0` child consumes the rest of the entry by definition
        // (§4.2), so the walk ends there.
        if bx.header.size == 0 || consumed == 0 {
            break;
        }
        off += consumed;
    }
    Ok(out)
}

/// Serialize a sample entry's children in wire order, calling `write_config`
/// where the config box sits. Returns the number of bytes written.
pub(crate) fn serialize_entry_children(
    children: &[SampleEntryChild],
    write_config: impl Fn(&mut [u8], &mut usize) -> Result<()>,
    buf: &mut [u8],
    c: &mut usize,
) -> Result<()> {
    for child in children {
        match child {
            SampleEntryChild::Config => write_config(buf, c)?,
            SampleEntryChild::Cuvv(config) => {
                let need = config.serialized_len();
                need_out(buf, *c + need, "cuvv")?;
                *c += config.serialize_into(&mut buf[*c..])?;
            }
            SampleEntryChild::Other(bytes) => {
                buf[*c..*c + bytes.len()].copy_from_slice(bytes);
                *c += bytes.len();
            }
        }
    }
    Ok(())
}

/// The serialized length of a sample entry's children, given the config box's
/// own length.
pub(crate) fn entry_children_len(children: &[SampleEntryChild], config_len: usize) -> usize {
    children
        .iter()
        .map(|c| match c {
            SampleEntryChild::Config => config_len,
            SampleEntryChild::Cuvv(config) => config.serialized_len(),
            SampleEntryChild::Other(bytes) => bytes.len(),
        })
        .sum()
}

// ---------------------------------------------------------------------------
// AVC Sample Entries: avc1 and avc3
// ---------------------------------------------------------------------------

/// H.264/AVC sample entry — ISO/IEC 14496-15:2017 §5.4.2.1.
///
/// Fields common to `avc1` and `avc3`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct AVCSampleEntry {
    /// The four-CC (avc1 or avc3).
    pub codec_type: [u8; BOX_TYPE_SIZE],
    /// Visual sample entry fields.
    pub visual: VisualSampleEntryFields,
    /// AVC configuration box (avcC).
    pub config: AVCConfigurationBox,
    /// Additional config boxes (e.g. `pasp`, `btrt`) preserved verbatim.
    pub extra_boxes: Vec<crate::box_support::OpaqueBox>,
    /// How many `extra_boxes` precede the `avcC` box on the wire.
    pub config_position: usize,
}

impl AVCSampleEntry {
    /// The HDR Vivid `cuvv` child, parsed from `extra_boxes` without changing
    /// its wire position.
    #[must_use]
    pub fn cuva_configuration(&self) -> Option<crate::hdr_vivid::CuvvConfigurationBox> {
        cuva_configuration_from_extra(&self.extra_boxes)
    }

    /// Parse an AVC sample entry from full box bytes (including 8-byte header).
    pub fn bare_parse(bytes: &[u8]) -> Result<Self> {
        use crate::avc_config::AVCConfigurationBox;
        need_in(bytes, BARE_ENTRY_MIN_LEN, "avc1 bare")?;
        let mut codec_type = [0u8; BOX_TYPE_SIZE];
        codec_type.copy_from_slice(&bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
        let body = crate::box_types::parse_box(bytes)?.0.body;
        let visual = VisualSampleEntryFields::parse_body(bytes, "avc1 bare")?;
        let config_region = &body[VISUAL_SAMPLE_ENTRY_SIZE..];
        if let Some(avcc) = find_config_box(config_region, b"avcC") {
            // avcc is the full box (header+body); parse_body expects only the body
            let config = if avcc.len() > BOX_HEADER_MIN_SIZE {
                AVCConfigurationBox::parse_body(crate::box_types::parse_box(avcc)?.0.body)?
            } else {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    BOX_HEADER_MIN_SIZE,
                    avcc.len(),
                    "avcC body",
                )));
            };
            // Every sibling box (colr/pasp/btrt/clli/mdcv/dvcC/dvvC …) — a
            // box *before* the config is kept too, not only the ones after it.
            let extra_boxes = capture_extra_boxes(config_region, &[b"avcC"]);
            Ok(Self {
                codec_type,
                visual,
                config,
                extra_boxes,
                config_position: extra_boxes_before(config_region, &[b"avcC"], b"avcC"),
            })
        } else {
            Err(Error::BufferTooShort(BufferTooShort::new(
                0,
                0,
                "avc1 missing avcC",
            )))
        }
    }

    /// Create a new avc1 sample entry.
    pub fn new_avc1(config: AVCDecoderConfigurationRecord) -> Self {
        let compressorname = {
            let mut c = [0u8; COMPRESSOR_NAME_LEN];
            c[0] = AVC_COMPRESSOR_NAME_FIELD_LEN as u8;
            c[1..AVC_COMPRESSOR_NAME_FIELD_LEN].copy_from_slice(b"AVC Coding");
            c
        };
        Self {
            codec_type: *b"avc1",
            visual: VisualSampleEntryFields {
                compressorname,
                ..VisualSampleEntryFields::default()
            },
            config: AVCConfigurationBox::new(config),
            extra_boxes: Vec::new(),
            config_position: 0,
        }
    }

    /// Create a new avc3 sample entry.
    #[cfg(test)]
    pub(crate) fn new_avc3(config: AVCDecoderConfigurationRecord) -> Self {
        let mut s = Self::new_avc1(config);
        s.codec_type = *b"avc3";
        s
    }
}

impl Serialize for AVCSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE
            + VisualSampleEntryFields::serialized_len()
            + self.visual.trailing.len()
            + self.config.serialized_len();
        for eb in &self.extra_boxes {
            n += eb.serialized_len();
        }
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut config = alloc::vec![0u8; self.config.serialized_len()];
        self.config.serialize_into(&mut config)?;
        serialize_visual_sample_entry(
            buf,
            &self.codec_type,
            need,
            &self.visual,
            &config,
            &self.extra_boxes,
            self.config_position,
        )
    }
}

// ---------------------------------------------------------------------------
// MPEG-4/MPEG-2 Visual Sample Entry: mp4v (esds-bearing)
// ---------------------------------------------------------------------------

/// MPEG visual sample entry (`mp4v`) — ISO/IEC 14496-12:2026 §12.1 /
/// ISO/IEC 14496-14 §5.6: a `VisualSampleEntry` followed by an `esds`
/// (`ES_Descriptor`) box and any extra child boxes (`pasp`, `fiel`, `btrt`).
///
/// Used to carry MPEG-2 video (H.262) with an `esds` whose ObjectTypeIndication
/// is 0x60–0x65 (ISO/IEC 14496-1 §7.2.6.6). Every trailing child box (starting
/// with `esds`) is preserved verbatim as an [`OpaqueBox`](crate::box_support::OpaqueBox) so the sample entry
/// round-trips byte-identically.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Mp4vSampleEntry {
    /// Visual sample entry fixed fields.
    pub visual: VisualSampleEntryFields,
    /// Trailing child boxes (the `esds` first, then any `pasp`/`fiel`/`btrt`),
    /// each preserved verbatim (box header + body) for byte-exact round-trip.
    pub config_boxes: Vec<crate::box_support::OpaqueBox>,
}

impl Mp4vSampleEntry {
    /// The four-CC of an MPEG visual sample entry.
    pub const FOURCC: [u8; 4] = *b"mp4v";

    /// Parse an `mp4v` sample entry from full box bytes (including 8-byte header).
    pub fn bare_parse(bytes: &[u8]) -> Result<Self> {
        let compact = crate::box_types::compact_form(bytes)?;
        let bytes: &[u8] = &compact;
        let visual = VisualSampleEntryFields::parse_body(bytes, "mp4v")?;
        // Child boxes start after the 8-byte box header + visual fixed fields.
        let region = &bytes[BOX_HEADER_MIN_SIZE + VISUAL_SAMPLE_ENTRY_SIZE..];
        let config_boxes = parse_trailing_boxes(region);
        Ok(Self {
            visual,
            config_boxes,
        })
    }
}

impl Serialize for Mp4vSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE
            + VisualSampleEntryFields::serialized_len()
            + self.visual.trailing.len();
        for b in &self.config_boxes {
            n += b.serialized_len();
        }
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Mp4vSampleEntry")?;
        let mut cursor = 0usize;
        cursor += crate::box_types::write_box_header(buf, &Self::FOURCC, need)?;
        cursor += self.visual.serialize_into(&mut buf[cursor..])?;
        for b in &self.config_boxes {
            cursor += b.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

/// Every child box of a visual sample entry's trailing region **except** the
/// config box(es) named in `skip`, in wire order.
///
/// A visual sample entry may carry `colr`, `pasp`, `btrt`, `clli`, `mdcv` and
/// Dolby Vision's `dvcC`/`dvvC` beside the codec config. Dropping them loses
/// HDR/DV signalling entirely: an HDR10 or Dolby Vision profile 8.1
/// (`hvc1` + `dvcC`) source comes out as SDR on an fMP4-to-fMP4 repackage
/// (r04-W37), so this is shared by the AVC, HEVC and VVC entries.
///
/// A malformed tail **ends the walk and is dropped**: a box whose declared size
/// is smaller than its own header, or runs past the region, cannot be sliced
/// safely, and everything already captured is kept. This is the same
/// stop-at-the-first-bad-length policy [`parse_trailing_boxes`] and
/// [`find_config_box`] use, so a truncated sample entry degrades to the boxes
/// before the damage rather than losing all of them or panicking. (The entry's
/// config box is located by [`find_config_box`] independently, so a truncated
/// tail never costs the codec config.)
fn capture_extra_boxes(
    region: &[u8],
    skip: &[&[u8; BOX_TYPE_SIZE]],
) -> Vec<crate::box_support::OpaqueBox> {
    crate::box_support::capture_children(region)
        .into_parts()
        .0
        .into_iter()
        .filter(|box_| !skip.iter().any(|k| **k == box_.box_type))
        .collect()
}

/// Split a sample entry's trailing child-box region into verbatim
/// [`init_segment::OpaqueBox`](crate::box_support::OpaqueBox) entries (each
/// carrying the box body after its 8-byte header). Stops at the first malformed
/// length so a truncated tail does not lose earlier boxes.
fn parse_trailing_boxes(region: &[u8]) -> Vec<crate::box_support::OpaqueBox> {
    crate::box_support::capture_children(region).into_parts().0
}

// ---------------------------------------------------------------------------
// HEVC Sample Entries: hvc1 and hev1
// ---------------------------------------------------------------------------

/// Sample entry name `hvc1`: parameter sets live in the entry, with the array
/// completeness values §8.4.1.1.1 mandates.
const HVC1_FOURCC: [u8; 4] = *b"hvc1";

/// H.265/HEVC sample entry — ISO/IEC 14496-15:2017 §8.4.1.1.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HEVCSampleEntry {
    /// The four-CC (hvc1 or hev1).
    pub codec_type: [u8; BOX_TYPE_SIZE],
    /// Visual sample entry fields.
    pub visual: VisualSampleEntryFields,
    /// HEVC configuration box (hvcC).
    pub config: HEVCConfigurationBox,
    /// Additional config boxes preserved verbatim.
    pub extra_boxes: Vec<crate::box_support::OpaqueBox>,
    /// How many `extra_boxes` precede the `hvcC` box on the wire.
    pub config_position: usize,
}

impl HEVCSampleEntry {
    /// The HDR Vivid `cuvv` child, parsed from `extra_boxes` without changing
    /// its wire position.
    #[must_use]
    pub fn cuva_configuration(&self) -> Option<crate::hdr_vivid::CuvvConfigurationBox> {
        cuva_configuration_from_extra(&self.extra_boxes)
    }

    /// Parse an HEVC sample entry from full box bytes (including 8-byte header).
    pub fn bare_parse(bytes: &[u8]) -> Result<Self> {
        use crate::hevc_config::HEVCConfigurationBox;
        need_in(bytes, BARE_ENTRY_MIN_LEN, "hvc1 bare")?;
        let mut codec_type = [0u8; BOX_TYPE_SIZE];
        codec_type.copy_from_slice(&bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
        let body = crate::box_types::parse_box(bytes)?.0.body;
        let visual = VisualSampleEntryFields::parse_body(bytes, "hvc1 bare")?;
        let config_region = &body[VISUAL_SAMPLE_ENTRY_SIZE..];
        if let Some(hvcc) = find_config_box(config_region, b"hvcC") {
            let config = if hvcc.len() > BOX_HEADER_MIN_SIZE {
                HEVCConfigurationBox::parse_body(crate::box_types::parse_box(hvcc)?.0.body)?
            } else {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    BOX_HEADER_MIN_SIZE,
                    hvcc.len(),
                    "hvcC body",
                )));
            };
            // Keep every sibling box (colr/pasp/btrt/clli/mdcv/dvcC/dvvC …):
            // dropping them loses HDR and Dolby Vision signalling on an
            // fMP4-to-fMP4 repackage (r04-W37).
            Ok(Self {
                codec_type,
                visual,
                config,
                extra_boxes: capture_extra_boxes(config_region, &[b"hvcC"]),
                config_position: extra_boxes_before(config_region, &[b"hvcC"], b"hvcC"),
            })
        } else {
            Err(Error::BufferTooShort(BufferTooShort::new(
                0,
                0,
                "hvc1 missing hvcC",
            )))
        }
    }

    /// Arrays whose `array_completeness` breaks the rule for this entry name.
    ///
    /// ISO/IEC 14496-15:2017 §8.4.1.1.1: for `hvc1` the "default and mandatory
    /// value" is 1 for the parameter-set arrays (VPS, SPS, PPS) and 0 for every
    /// other array; for `hev1` 0 is only the default, so nothing is reported.
    /// Parsing accepts either (real `hvc1` files carry 0 on the parameter sets),
    /// so a caller that wants the rule enforced asks here.
    pub fn array_completeness_violations(
        &self,
    ) -> impl Iterator<Item = &crate::nalu_types::HevcNalArray> {
        let is_hvc1 = self.codec_type == HVC1_FOURCC;
        self.config
            .config
            .arrays
            .iter()
            .filter(move |a| is_hvc1 && a.array_completeness != a.is_parameter_set())
    }

    /// Create a new hvc1 sample entry.
    pub fn new_hvc1(config: HEVCDecoderConfigurationRecord) -> Self {
        let compressorname = {
            let mut c = [0u8; COMPRESSOR_NAME_LEN];
            c[0] = HEVC_COMPRESSOR_NAME_FIELD_LEN as u8;
            c[1..HEVC_COMPRESSOR_NAME_FIELD_LEN].copy_from_slice(b"HEVC Coding");
            c
        };
        Self {
            codec_type: *b"hvc1",
            visual: VisualSampleEntryFields {
                compressorname,
                ..VisualSampleEntryFields::default()
            },
            config: HEVCConfigurationBox::new(config),
            extra_boxes: Vec::new(),
            config_position: 0,
        }
    }

    /// Create a new hev1 sample entry.
    #[cfg(test)]
    pub(crate) fn new_hev1(config: HEVCDecoderConfigurationRecord) -> Self {
        let mut s = Self::new_hvc1(config);
        s.codec_type = *b"hev1";
        s
    }
}

impl Serialize for HEVCSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE
            + VisualSampleEntryFields::serialized_len()
            + self.visual.trailing.len()
            + self.config.serialized_len();
        for eb in &self.extra_boxes {
            n += eb.serialized_len();
        }
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut config = alloc::vec![0u8; self.config.serialized_len()];
        self.config.serialize_into(&mut config)?;
        serialize_visual_sample_entry(
            buf,
            &self.codec_type,
            need,
            &self.visual,
            &config,
            &self.extra_boxes,
            self.config_position,
        )
    }
}

// ---------------------------------------------------------------------------
// VVC Sample Entry: vvc1 / vvi1
// ---------------------------------------------------------------------------

/// H.266/VVC sample entry — VVC sample entries, evidence-grounded (`private/specs-verified/de-facto/isobmff/nal-video-isobmff.md`).
///
/// `vvc1` carries the parameter sets in the sample entry's `vvcC`; `vvi1`
/// allows in-band parameter sets. The `codec_type` field records which FourCC
/// was parsed / is to be emitted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct VVCSampleEntry {
    /// The four-CC (`vvc1` or `vvi1`).
    pub codec_type: [u8; BOX_TYPE_SIZE],
    /// Visual sample entry fields.
    pub visual: VisualSampleEntryFields,
    /// VVC configuration box (`vvcC`).
    pub config: crate::vvc_config::VvcConfigurationBox,
    /// Additional config boxes preserved verbatim.
    pub extra_boxes: Vec<crate::box_support::OpaqueBox>,
    /// How many `extra_boxes` precede the `vvcC` box on the wire.
    pub config_position: usize,
}

impl VVCSampleEntry {
    /// The HDR Vivid `cuvv` child, parsed from `extra_boxes` without changing
    /// its wire position.
    #[must_use]
    pub fn cuva_configuration(&self) -> Option<crate::hdr_vivid::CuvvConfigurationBox> {
        cuva_configuration_from_extra(&self.extra_boxes)
    }

    /// Parse a VVC sample entry from full box bytes (including 8-byte header).
    pub fn bare_parse(bytes: &[u8]) -> Result<Self> {
        let compact = crate::box_types::compact_form(bytes)?;
        let bytes: &[u8] = &compact;
        use crate::vvc_config::VvcConfigurationBox;
        need_in(bytes, BARE_ENTRY_MIN_LEN, "vvc1 bare")?;
        let mut codec_type = [0u8; BOX_TYPE_SIZE];
        codec_type.copy_from_slice(&bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
        let visual = VisualSampleEntryFields::parse_body(bytes, "vvc1")?;
        let config_region = &bytes[BOX_HEADER_MIN_SIZE + VISUAL_SAMPLE_ENTRY_SIZE..];
        if let Some(vvcc) = find_config_box(config_region, b"vvcC") {
            let config = if vvcc.len() > BOX_HEADER_MIN_SIZE {
                VvcConfigurationBox::parse_body(crate::box_types::parse_box(vvcc)?.0.body)?
            } else {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    BOX_HEADER_MIN_SIZE,
                    vvcc.len(),
                    "vvcC body",
                )));
            };
            // As for HEVC: keep every sibling box (colr/pasp/btrt/clli/mdcv …),
            // not just the config (r04-W37).
            Ok(Self {
                codec_type,
                visual,
                config,
                extra_boxes: capture_extra_boxes(config_region, &[b"vvcC"]),
                config_position: extra_boxes_before(config_region, &[b"vvcC"], b"vvcC"),
            })
        } else {
            Err(Error::BufferTooShort(BufferTooShort::new(
                0,
                0,
                "vvc1 missing vvcC",
            )))
        }
    }

    /// Create a new `vvc1` sample entry.
    pub fn new_vvc1(config: crate::vvc_config::VvcConfigurationBox) -> Self {
        let compressorname = {
            let mut c = [0u8; COMPRESSOR_NAME_LEN];
            c[0] = VVC_COMPRESSOR_NAME_FIELD_LEN as u8;
            c[1..1 + VVC_COMPRESSOR_NAME_FIELD_LEN].copy_from_slice(b"VVC Coding");
            c
        };
        Self {
            codec_type: *b"vvc1",
            visual: VisualSampleEntryFields {
                compressorname,
                ..VisualSampleEntryFields::default()
            },
            config,
            extra_boxes: Vec::new(),
            config_position: 0,
        }
    }
}

impl Serialize for VVCSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE
            + VisualSampleEntryFields::serialized_len()
            + self.visual.trailing.len()
            + self.config.serialized_len();
        for eb in &self.extra_boxes {
            n += eb.serialized_len();
        }
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut config = alloc::vec![0u8; self.config.serialized_len()];
        self.config.serialize_into(&mut config)?;
        serialize_visual_sample_entry(
            buf,
            &self.codec_type,
            need,
            &self.visual,
            &config,
            &self.extra_boxes,
            self.config_position,
        )
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::avc_config::AVCDecoderConfigurationRecord;
    use crate::hevc_config::HEVCDecoderConfigurationRecord;
    use alloc::vec;
    use broadcast_core::Serialize;

    fn make_avc_config() -> AVCDecoderConfigurationRecord {
        AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 100,
            profile_compatibility: 0,
            level_indication: 30,
            length_size_minus_one: 3,
            sps: alloc::vec![crate::nalu_types::AvcSps::new(vec![0x67, 0x64, 0x00, 0x1E])],
            pps: alloc::vec![crate::nalu_types::AvcPps::new(vec![0x68, 0xEE, 0x3C])],
            chroma_format: Some(1),
            bit_depth_luma_minus8: Some(0),
            bit_depth_chroma_minus8: Some(0),
            sps_ext: alloc::vec![],
        }
    }

    fn make_hevc_config() -> HEVCDecoderConfigurationRecord {
        HEVCDecoderConfigurationRecord {
            reserved: crate::HvcCReserved::default(),
            configuration_version: 1,
            general_profile_space: 0,
            general_tier_flag: false,
            general_profile_idc: 1,
            general_profile_compatibility_flags: 0,
            general_constraint_indicator_flags: 0,
            general_level_idc: 93,
            min_spatial_segmentation_idc: 0,
            parallelism_type: 0,
            chroma_format_idc: 1,
            bit_depth_luma_minus8: 0,
            bit_depth_chroma_minus8: 0,
            avg_frame_rate: 0,
            constant_frame_rate: 0,
            num_temporal_layers: 1,
            temporal_id_nested: false,
            length_size_minus_one: 3,
            arrays: alloc::vec![crate::nalu_types::HevcNalArray {
                array_completeness: true,
                reserved: false,
                nal_unit_type: 32,
                nalus: alloc::vec![crate::nalu_types::HevcNalUnit::new(vec![
                    0x40, 0x01, 0x0C, 0x01, 0xFF
                ])],
            }],
        }
    }

    /// Audit finding #2: a config-region child box declaring a wire `size`
    /// (ISO/IEC 14496-12:2026 §4.2 `Box.size`) far larger than the region
    /// actually holding it used to panic slicing `&region[off..off + size]`.
    /// Must clamp to what the region can hold, not panic — same discipline
    /// `init_segment::parse_stbl_children` already applies to its own child
    /// walk.
    /// r04-W37: `hvc1`/`hev1`/`vvc1` parsing must keep every sibling box, not
    /// just the codec config — `colr`, `pasp`, `clli`, `mdcv` and Dolby Vision's
    /// `dvcC`/`dvvC`. Unfixed, an HDR10 or Dolby Vision profile 8.1
    /// (`hvc1` + `dvcC`) source lost its colour signalling on an fMP4-to-fMP4
    /// repackage and played as SDR.
    #[test]
    fn hevc_entry_keeps_every_sibling_box() {
        let entry = HEVCSampleEntry::new_hvc1(make_hevc_config());
        let mut bytes = entry.try_to_bytes().unwrap();
        // Append a `colr` (nclx) and a `dvcC` box after the entry's hvcC.
        let colr: [u8; 19] = [
            0x00, 0x00, 0x00, 0x13, b'c', b'o', b'l', b'r', b'n', b'c', b'l', b'x', 0x00, 0x09,
            0x00, 0x10, 0x00, 0x09, 0x80,
        ];
        let dvc_cfg: [u8; 12] = [
            0x00, 0x00, 0x00, 0x0C, b'd', b'v', b'c', b'C', 0x01, 0x00, 0x00, 0x00,
        ];
        bytes.extend_from_slice(&colr);
        bytes.extend_from_slice(&dvc_cfg);
        let total = bytes.len() as u32;
        bytes[0..4].copy_from_slice(&total.to_be_bytes());

        let parsed = HEVCSampleEntry::bare_parse(&bytes).unwrap();
        let types: alloc::vec::Vec<[u8; 4]> =
            parsed.extra_boxes.iter().map(|b| b.box_type).collect();
        assert!(
            types.contains(b"colr") && types.contains(b"dvcC"),
            "colr and dvcC must be captured, got {types:?}"
        );
        // And the whole entry re-serializes byte-for-byte.
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    /// The same for the VVC sample entry.
    #[test]
    fn vvc_entry_keeps_every_sibling_box() {
        use crate::vvc_config::VvcConfigurationBox;
        use crate::vvc_config::VvcDecoderConfigurationRecord;
        let entry =
            VVCSampleEntry::new_vvc1(VvcConfigurationBox::new(VvcDecoderConfigurationRecord {
                length_size_minus_one: 3,
                ptl_present: false,
                ols_idx: 0,
                num_sublayers: 1,
                constant_frame_rate: 0,
                chroma_format_idc: 1,
                bit_depth_minus8: 0,
                ptl: None,
                max_picture_width: 0,
                max_picture_height: 0,
                avg_frame_rate: 0,
                arrays: alloc::vec![],
            }));
        let mut bytes = entry.try_to_bytes().unwrap();
        let colr: [u8; 19] = [
            0x00, 0x00, 0x00, 0x13, b'c', b'o', b'l', b'r', b'n', b'c', b'l', b'x', 0x00, 0x09,
            0x00, 0x10, 0x00, 0x09, 0x80,
        ];
        bytes.extend_from_slice(&colr);
        let total = bytes.len() as u32;
        bytes[0..4].copy_from_slice(&total.to_be_bytes());

        let parsed = VVCSampleEntry::bare_parse(&bytes).unwrap();
        assert!(
            parsed.extra_boxes.iter().any(|b| b.box_type == *b"colr"),
            "vvc1 must capture colr"
        );
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    /// A malformed trailing child box ends the walk and is dropped, keeping
    /// everything captured before it: `capture_extra_boxes` cannot slice a box
    /// whose declared size is under its own header length or past the region.
    /// The entry's config box is located independently, so it is never lost.
    #[test]
    fn capture_extra_boxes_stops_at_a_truncated_tail() {
        // A well-formed `colr`, then a box declaring a 0xFFFF size it cannot
        // possibly have.
        let mut region = alloc::vec::Vec::new();
        region.extend_from_slice(&[
            0x00, 0x00, 0x00, 0x0C, b'c', b'o', b'l', b'r', 0x01, 0x02, 0x03, 0x04,
        ]);
        let after = region.len();
        region.extend_from_slice(&[0x00, 0x00, 0xFF, 0xFF, b'b', b't', b'r', b't']);
        // A box after the damage is not reachable either — the walk stopped.
        region.extend_from_slice(&[0x00, 0x00, 0x00, 0x0C, b'c', b'l', b'l', b'i', 9, 9, 9, 9]);
        let boxes = capture_extra_boxes(&region, &[]);
        assert_eq!(boxes.len(), 1, "only the box before the damage is kept");
        assert_eq!(boxes[0].box_type, *b"colr");
        assert_eq!(boxes[0].data, vec![0x01, 0x02, 0x03, 0x04]);
        assert_eq!(after, 12);
        // A size below the 8-byte header is likewise rejected.
        let mut under = alloc::vec::Vec::new();
        under.extend_from_slice(&[0x00, 0x00, 0x00, 0x04, b'z', b'z', b'z', b'z']);
        assert!(capture_extra_boxes(&under, &[]).is_empty());
        // An exact-fit box is accepted (the boundary is `size >= 8 && off+size <= len`).
        let mut exact = alloc::vec::Vec::new();
        exact.extend_from_slice(&[0x00, 0x00, 0x00, 0x08, b'p', b'a', b's', b'p']);
        assert_eq!(capture_extra_boxes(&exact, &[]).len(), 1);
    }

    /// A sibling box placed *before* the config is captured too (the pre-fix
    /// AVC path only walked forward from `avcC`). The entry serializer writes
    /// the config box first, so the assertion is on capture, not on order.
    #[test]
    fn avc_entry_keeps_boxes_before_the_config() {
        let entry = AVCSampleEntry::new_avc1(make_avc_config());
        let bytes = entry.try_to_bytes().unwrap();
        // Rebuild with a `pasp` box inserted before the avcC.
        let avcc_at = bytes.windows(4).position(|w| w == b"avcC").unwrap() - 4;
        let pasp: [u8; 16] = [
            0x00, 0x00, 0x00, 0x10, b'p', b'a', b's', b'p', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
            0x00, 0x01,
        ];
        let mut with_pasp = alloc::vec::Vec::new();
        with_pasp.extend_from_slice(&bytes[..avcc_at]);
        with_pasp.extend_from_slice(&pasp);
        with_pasp.extend_from_slice(&bytes[avcc_at..]);
        let total = with_pasp.len() as u32;
        with_pasp[0..4].copy_from_slice(&total.to_be_bytes());

        let parsed = AVCSampleEntry::bare_parse(&with_pasp).unwrap();
        assert!(
            parsed.extra_boxes.iter().any(|b| b.box_type == *b"pasp"),
            "pasp before avcC must be captured"
        );
        // The re-serialized entry still carries exactly one `pasp`, with the
        // same body, and parses back to the same struct.
        let re = parsed.try_to_bytes().unwrap();
        let pasp_at = re.windows(4).position(|w| w == b"pasp").unwrap();
        assert_eq!(&re[pasp_at..pasp_at + 12], &pasp[4..]);
        assert_eq!(AVCSampleEntry::bare_parse(&re).unwrap(), parsed);
        assert_eq!(re.len(), with_pasp.len(), "same total length");
    }

    /// A hostile (`0xFFFF_FFFF`) declared size must not panic the config-box
    /// search, and must not hand back a clamped slice either: re-emitting one
    /// would rewrite a wire length the entry never stated, so the box is
    /// reported missing instead.
    #[test]
    fn find_config_box_hostile_size_is_not_returned_clamped() {
        let mut region = alloc::vec![0u8; 8];
        region[0..4].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        region[4..8].copy_from_slice(b"avcC");

        assert!(find_config_box(&region, b"avcC").is_none());
    }

    /// A hostile size on a box whose fourcc does *not* match the one being
    /// searched for must not panic either (the `off += size` advance uses
    /// the raw, unclamped size, which is fine as long as nothing slices with
    /// it — this pins that nothing does).
    #[test]
    fn find_config_box_hostile_size_non_matching_fourcc_does_not_panic() {
        let mut region = alloc::vec![0u8; 8];
        region[0..4].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        region[4..8].copy_from_slice(b"zzzz");

        assert!(find_config_box(&region, b"avcC").is_none());
    }

    #[test]
    fn test_avc1_serialize() {
        let config = make_avc_config();
        let entry = AVCSampleEntry::new_avc1(config);
        let bytes = entry.try_to_bytes().unwrap();
        assert!(bytes.len() > 8);
        assert_eq!(&bytes[4..8], b"avc1");
        assert!(bytes.windows(4).any(|w| w == b"avcC"));
    }

    #[test]
    fn test_avc3_serialize() {
        let config = make_avc_config();
        let entry = AVCSampleEntry::new_avc3(config);
        let bytes = entry.try_to_bytes().unwrap();
        assert_eq!(&bytes[4..8], b"avc3");
    }

    #[test]
    fn test_hvc1_serialize() {
        let config = make_hevc_config();
        let entry = HEVCSampleEntry::new_hvc1(config);
        let bytes = entry.try_to_bytes().unwrap();
        assert_eq!(&bytes[4..8], b"hvc1");
        assert!(bytes.windows(4).any(|w| w == b"hvcC"));
    }

    #[test]
    fn test_hev1_serialize() {
        let config = make_hevc_config();
        let entry = HEVCSampleEntry::new_hev1(config);
        let bytes = entry.try_to_bytes().unwrap();
        assert_eq!(&bytes[4..8], b"hev1");
    }

    /// r04-W45: the `VisualSampleEntry` reserved fields (6 bytes after the box
    /// header, then `pre_defined(16) + reserved(16) + pre_defined[3]×32`) must be
    /// written as zeros, not skipped — `Serialize` accepts any `&mut [u8]`, so a
    /// dirty caller buffer would otherwise leak garbage into a conformance-gated
    /// field. Serializing into a 0xFF-filled buffer must equal `to_bytes()`.
    #[test]
    fn reserved_fields_written_as_zeros_into_a_dirty_buffer() {
        let entry = AVCSampleEntry::new_avc1(make_avc_config());
        let clean = entry.try_to_bytes().unwrap();
        let mut dirty = vec![0xFFu8; clean.len()];
        let written = entry
            .serialize_into(&mut dirty)
            .expect("serialize into a correctly-sized buffer");
        assert_eq!(written, clean.len());
        assert_eq!(
            dirty, clean,
            "a 0xFF-filled buffer must yield the same bytes as to_bytes()"
        );
        // The reserved bytes are literally zero in the output.
        assert_eq!(
            &clean[8..14],
            &[0u8; 6],
            "6 reserved bytes after the header"
        );
        assert_eq!(
            &clean[16..32],
            &[0u8; 16],
            "pre_defined(16)+reserved(16) after data_reference_index"
        );
    }

    fn make_vvc_config() -> crate::vvc_config::VvcConfigurationBox {
        use crate::vvc_config::VvcConfigurationBox;
        use crate::vvc_config::VvcDecoderConfigurationRecord;
        VvcConfigurationBox::new(VvcDecoderConfigurationRecord {
            length_size_minus_one: 3,
            ptl_present: false,
            ols_idx: 0,
            num_sublayers: 1,
            constant_frame_rate: 0,
            chroma_format_idc: 1,
            bit_depth_minus8: 0,
            ptl: None,
            max_picture_width: 0,
            max_picture_height: 0,
            avg_frame_rate: 0,
            arrays: alloc::vec![],
        })
    }

    /// A bare sample entry: an 8-byte box header (type = `fourcc`) followed by
    /// the 78 fixed `VisualSampleEntry` fields.
    fn visual_entry_prefix(fourcc: [u8; 4]) -> alloc::vec::Vec<u8> {
        let mut fields = alloc::vec![0u8; VISUAL_SAMPLE_ENTRY_SIZE];
        VisualSampleEntryFields::default()
            .serialize_body_into(&mut fields)
            .expect("78-byte field buffer");
        let mut bytes =
            alloc::vec![0u8; crate::box_types::BOX_HEADER_MIN_SIZE + VISUAL_SAMPLE_ENTRY_SIZE];
        bytes[4..8].copy_from_slice(&fourcc);
        bytes[8..].copy_from_slice(&fields);
        bytes
    }

    fn expect_buffer_too_short(err: Error, need: usize, have: usize, what: &str) {
        match err {
            Error::BufferTooShort(b) => {
                assert_eq!(b.need, need, "need for {what}");
                assert_eq!(b.have, have, "have for {what}");
                assert_eq!(b.what, what);
            }
            other => panic!("expected BufferTooShort for {what}, got {other:?}"),
        }
    }

    /// Audit #3573: one byte below the 8+78+8 minimum, and a config box that is
    /// exactly its own 8-byte header, must both report the precise shortfall for
    /// each of avc1/hvc1/vvc1 — the boundary between the minimum-length guard
    /// and the config-box-body guard.
    #[test]
    fn bare_entry_config_box_length_boundaries() {
        for fourcc in [*b"avc1", *b"hvc1", *b"vvc1"] {
            let mut short = visual_entry_prefix(fourcc);
            short.extend_from_slice(&[0, 0, 0, 9, b'x', b'x', b'x', b'x']);
            short.truncate(BARE_ENTRY_MIN_LEN - 1);
            assert_eq!(short.len(), 93);
            let err = match fourcc {
                [b'a', ..] => AVCSampleEntry::bare_parse(&short).unwrap_err(),
                [b'h', ..] => HEVCSampleEntry::bare_parse(&short).unwrap_err(),
                _ => VVCSampleEntry::bare_parse(&short).unwrap_err(),
            };
            let what = match fourcc {
                [b'a', ..] => "avc1 bare",
                [b'h', ..] => "hvc1 bare",
                _ => "vvc1 bare",
            };
            expect_buffer_too_short(err, 94, 93, what);
        }

        for (fourcc, config_type, what) in [
            (*b"avc1", *b"avcC", "avcC body"),
            (*b"hvc1", *b"hvcC", "hvcC body"),
            (*b"vvc1", *b"vvcC", "vvcC body"),
        ] {
            let mut header_only = visual_entry_prefix(fourcc);
            header_only.extend_from_slice(&8u32.to_be_bytes());
            header_only.extend_from_slice(&config_type);
            assert_eq!(header_only.len(), BARE_ENTRY_MIN_LEN);
            let err = match fourcc {
                [b'a', ..] => AVCSampleEntry::bare_parse(&header_only).unwrap_err(),
                [b'h', ..] => HEVCSampleEntry::bare_parse(&header_only).unwrap_err(),
                _ => VVCSampleEntry::bare_parse(&header_only).unwrap_err(),
            };
            expect_buffer_too_short(err, 8, 8, what);
        }

        // A config box carrying a real body parses.
        assert!(
            AVCSampleEntry::bare_parse(
                &AVCSampleEntry::new_avc1(make_avc_config())
                    .try_to_bytes()
                    .expect("avc1")
            )
            .is_ok()
        );
        assert!(
            HEVCSampleEntry::bare_parse(
                &HEVCSampleEntry::new_hvc1(make_hevc_config())
                    .try_to_bytes()
                    .expect("hvc1")
            )
            .is_ok()
        );
        assert!(
            VVCSampleEntry::bare_parse(
                &VVCSampleEntry::new_vvc1(make_vvc_config())
                    .try_to_bytes()
                    .expect("vvc1")
            )
            .is_ok()
        );
    }

    /// Audit #3575: the default `compressorname` every constructor stamps into a
    /// produced init segment must survive serialization and re-parse.
    #[test]
    fn constructors_write_the_compressor_name() {
        let avc = AVCSampleEntry::new_avc1(make_avc_config());
        assert_eq!(avc.visual.compressorname[0], 11);
        assert_eq!(&avc.visual.compressorname[1..11], b"AVC Coding");
        let reparsed =
            AVCSampleEntry::bare_parse(&avc.try_to_bytes().expect("avc1")).expect("parse");
        assert_eq!(reparsed.visual.compressorname, avc.visual.compressorname);

        let hevc = HEVCSampleEntry::new_hvc1(make_hevc_config());
        assert_eq!(hevc.visual.compressorname[0], 12);
        assert_eq!(&hevc.visual.compressorname[1..12], b"HEVC Coding");
        let reparsed =
            HEVCSampleEntry::bare_parse(&hevc.try_to_bytes().expect("hvc1")).expect("parse");
        assert_eq!(reparsed.visual.compressorname, hevc.visual.compressorname);

        let vvc = VVCSampleEntry::new_vvc1(make_vvc_config());
        assert_eq!(vvc.visual.compressorname[0], 10);
        assert_eq!(&vvc.visual.compressorname[1..11], b"VVC Coding");
        let reparsed =
            VVCSampleEntry::bare_parse(&vvc.try_to_bytes().expect("vvc1")).expect("parse");
        assert_eq!(reparsed.visual.compressorname, vvc.visual.compressorname);
    }

    /// Audit #3576: a trailing child declaring one byte more than the region
    /// holds must end the walk (keeping earlier boxes), never slice out of
    /// bounds.
    #[test]
    fn parse_trailing_boxes_stops_at_a_past_region_tail() {
        let mut bytes = visual_entry_prefix(*b"mp4v");
        // A well-formed 20-byte `btrt`.
        bytes.extend_from_slice(&[
            0, 0, 0, 20, b'b', b't', b'r', b't', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ]);
        let region_remaining = 8;
        // Its declared size is one more than what is actually left.
        bytes.extend_from_slice(&((region_remaining + 1) as u32).to_be_bytes());
        bytes.extend_from_slice(b"free");
        assert_eq!(bytes.len(), 8 + VISUAL_SAMPLE_ENTRY_SIZE + 20 + 8);

        let parsed = Mp4vSampleEntry::bare_parse(&bytes).expect("a truncated tail must not fail");
        assert_eq!(parsed.config_boxes.len(), 1, "only the btrt is kept");
        assert_eq!(parsed.config_boxes[0].box_type, *b"btrt");
        assert_eq!(parsed.config_boxes[0].data.len(), 12);
    }
}

// ---------------------------------------------------------------------------
// btrt — Bit Rate Box (§8.5.2.2)
// ---------------------------------------------------------------------------

/// Four-CC of the Bit Rate Box (`btrt`, ISO/IEC 14496-12:2026 §8.5.2).
pub const BTRT: [u8; BOX_TYPE_SIZE] = *b"btrt";
const BTRT_BODY_LEN: usize = 3 * core::mem::size_of::<u32>();
/// Offset of `avgBitrate`, after `bufferSizeDB` and `maxBitrate`.
const BTRT_AVG_BITRATE_AT: usize = 2 * core::mem::size_of::<u32>();
/// Offset of `maxBitrate`, after `bufferSizeDB`.
const BTRT_MAX_BITRATE_AT: usize = core::mem::size_of::<u32>();

/// The Bit Rate Box (`btrt`) — ISO/IEC 14496-12:2026 §8.5.2.
///
/// Any sample entry may carry it to signal the decoding buffer size and the
/// maximum and average bit rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct BitRateBox {
    buffer_size_db: u32,
    max_bitrate: u32,
    avg_bitrate: u32,
}

impl BitRateBox {
    /// Build one from its three rates.
    #[must_use]
    pub const fn new(buffer_size_db: u32, max_bitrate: u32, avg_bitrate: u32) -> Self {
        Self {
            buffer_size_db,
            max_bitrate,
            avg_bitrate,
        }
    }

    /// `bufferSizeDB`, the decoding buffer size in bytes.
    #[must_use]
    pub const fn buffer_size_db(&self) -> u32 {
        self.buffer_size_db
    }

    /// `maxBitrate`, in bits per second.
    #[must_use]
    pub const fn max_bitrate(&self) -> u32 {
        self.max_bitrate
    }

    /// `avgBitrate`, in bits per second.
    #[must_use]
    pub const fn avg_bitrate(&self) -> u32 {
        self.avg_bitrate
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        crate::box_support::reject_past_fields(body, BTRT_BODY_LEN, "btrt extra bytes")?;
        Ok(Self {
            buffer_size_db: Reader::at(body, 0).u32("btrt bufferSizeDB")?,
            max_bitrate: Reader::at(body, BTRT_MAX_BITRATE_AT).u32("btrt maxBitrate")?,
            avg_bitrate: Reader::at(body, BTRT_AVG_BITRATE_AT).u32("btrt avgBitrate")?,
        })
    }
}

impl<'a> Parse<'a> for BitRateBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = crate::box_types::parse_box(bytes)?.0;
        if item.four_cc() != BTRT {
            return Err(Error::InvalidInput("expected btrt"));
        }
        Self::parse_body(item.payload())
    }
}

impl Serialize for BitRateBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(BOX_HEADER_MIN_SIZE + BTRT_BODY_LEN)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "BitRateBox")?;
        let mut cursor = crate::box_types::write_box_header(buf, &BTRT, need)?;
        for value in [self.buffer_size_db, self.max_bitrate, self.avg_bitrate] {
            buf[cursor..cursor + core::mem::size_of::<u32>()].copy_from_slice(&value.to_be_bytes());
            cursor += core::mem::size_of::<u32>();
        }
        Ok(cursor)
    }
}
