//! JPEG 2000 in HEIF and ISOBMFF — Rec. ITU-T T.815 (06/2021) |
//! ISO/IEC 15444-16:2021, `private/specs-verified/itu/isobmff/itu-t-t815-2021-06.md`.
//!
//! This is the 2021 edition (the second). The third edition (03/2025) is in
//! force, is available only for payment and is not held; its differences are
//! unknown.
//!
//! | Type | FourCC | Clause |
//! |---|---|---|
//! | [`J2kHeaderBox`] | `j2kH` | 6.3 (item property) and 7.5 (sample-entry child) |
//! | [`J2kLayersBox`] | `j2kL` | 6.4 |
//! | [`J2kPrefixBox`] | `j2kP` | 7.4 |
//! | [`J2kSampleEntry`] | `j2ki` | 7.3 |
//! | item type | `j2k1` | 6.2 ([`crate::item::ItemType::J2k1`]) |
//!
//! The `j2kH` box carries the Channel Definition (`cdef`), Component Mapping
//! (`cmap`) and Palette (`pclr`) boxes of T.800 Annex I, which are the types of
//! [`crate::jp2`]; the layers field is the `j2kL` box (6.3.5 prints "a Palette
//! box", which 6.3.1 and 6.4 contradict). 6.7.2 names the item type `j2ki`
//! where 6.2 defines `j2k1`; `j2k1` is what files carry. A field the 2021
//! edition does not define, an unknown child and bytes after the last child
//! are carried as read, and a child that would not write back to its own
//! bytes stays opaque.
//!
//! The rules T.815 6.3.2 to 6.3.4 put on the children of `j2kH` (which boxes a
//! header may hold, how often, and how they relate to the codestream) are not
//! checked: a header that breaks them is read and written back as it is, and
//! no finding is reported.
//!
//! The item data and each sample are one Contiguous Codestream box
//! ([`crate::jp2::ContiguousCodestreamBox`]) by 6.2 and 7.2, but libheif
//! writes the bare codestream; this module types neither.

use alloc::vec::Vec;

use broadcast_core::len::{fit_u16, need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{
    OpaqueBox, capture_children, full_box_body, put, same_bytes, typed_child,
};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, typed_body as body_of,
    write_full_box_header,
};
use crate::error::{Error, Result};
use crate::jp2::{ChannelDefinitionBox, ComponentMappingBox, PaletteBox, emit};
use crate::sample_entries::VisualSampleEntryFields;

/// `j2kH`, the JPEG 2000 header.
pub const J2KH: [u8; BOX_TYPE_SIZE] = *b"j2kH";
/// `j2kL`, the JPEG 2000 layers box.
pub const J2KL: [u8; BOX_TYPE_SIZE] = *b"j2kL";
/// `j2kP`, the JPEG 2000 codestream prefix.
pub const J2KP: [u8; BOX_TYPE_SIZE] = *b"j2kP";
/// `j2ki`, the JPEG 2000 visual sample entry.
pub const J2KI: [u8; BOX_TYPE_SIZE] = *b"j2ki";
/// `j2k1`, the item type of a JPEG 2000 coded image item.
pub const J2K1: [u8; BOX_TYPE_SIZE] = *b"j2k1";

const U8_LEN: usize = core::mem::size_of::<u8>();
const U16_LEN: usize = core::mem::size_of::<u16>();
const LAYER_ENTRY_LEN: usize = U16_LEN + U8_LEN + U16_LEN;

/// One layer a `j2kL` box declares (6.4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct J2kLayer {
    layer_id: u16,
    discard_levels: u8,
    decode_layers: u16,
}

impl J2kLayer {
    /// A layer.
    #[must_use]
    pub const fn new(layer_id: u16, discard_levels: u8, decode_layers: u16) -> Self {
        Self {
            layer_id,
            discard_levels,
            decode_layers,
        }
    }

    /// `layer_id`, the value an `lsel` property names.
    #[must_use]
    pub const fn layer_id(&self) -> u16 {
        self.layer_id
    }

    /// `discard_levels`: the resolution levels that can be discarded.
    #[must_use]
    pub const fn discard_levels(&self) -> u8 {
        self.discard_levels
    }

    /// `decode_layers`: the minimum number of quality layers to decode.
    #[must_use]
    pub const fn decode_layers(&self) -> u16 {
        self.decode_layers
    }
}

/// `j2kL`, the JPEG 2000 layers box (6.4). A FullBox whose version and flags
/// are carried as read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct J2kLayersBox {
    version: u8,
    flags: u32,
    layers: Vec<J2kLayer>,
    trailing: Vec<u8>,
}

impl J2kLayersBox {
    /// A box of version 0 and no flags.
    #[must_use]
    pub fn new(layers: Vec<J2kLayer>) -> Self {
        Self {
            version: 0,
            flags: 0,
            layers,
            trailing: Vec::new(),
        }
    }

    /// The FullBox version, as read.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags, as read.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// The declared layers, in wire order.
    #[must_use]
    pub fn layers(&self) -> &[J2kLayer] {
        &self.layers
    }

    /// The first layer with `layer_id`.
    #[must_use]
    pub fn layer(&self, layer_id: u16) -> Option<&J2kLayer> {
        self.layers.iter().find(|l| l.layer_id == layer_id)
    }

    /// Bytes after the declared layers, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for J2kLayersBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "j2kL";
        let (version, flags, body) = full_box_body(bytes, &J2KL, what)?;
        let mut reader = Reader::new(body);
        let count = usize::from(reader.u16(what)?);
        let table = reader.bytes(count.saturating_mul(LAYER_ENTRY_LEN), what)?;
        let layers = table
            .chunks_exact(LAYER_ENTRY_LEN)
            .map(|chunk| {
                let mut fields = Reader::new(chunk);
                Ok(J2kLayer {
                    layer_id: fields.u16("j2kL layer_id")?,
                    discard_levels: fields.u8("j2kL discard_levels")?,
                    decode_layers: fields.u16("j2kL decode_layers")?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            version,
            flags,
            layers,
            trailing: reader.rest().to_vec(),
        })
    }
}

impl Serialize for J2kLayersBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + U16_LEN
                + self.layers.len() * LAYER_ENTRY_LEN
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let count = fit_u16(self.layers.len(), "j2kL num_layers")?;
        let need = self.serialized_len();
        need_out(buf, need, "j2kL")?;
        let mut cursor = write_full_box_header(buf, &J2KL, need, self.version, self.flags, true)?;
        put(buf, &mut cursor, &count.to_be_bytes());
        for layer in &self.layers {
            put(buf, &mut cursor, &layer.layer_id.to_be_bytes());
            put(buf, &mut cursor, &[layer.discard_levels]);
            put(buf, &mut cursor, &layer.decode_layers.to_be_bytes());
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// One child of a `j2kH` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum J2kHeaderChild {
    /// `cdef`, the channels field (6.3.2).
    Channels(ChannelDefinitionBox),
    /// `cmap`, the components field (6.3.3).
    Components(ComponentMappingBox),
    /// `pclr`, the palette field (6.3.4).
    Palette(PaletteBox),
    /// `j2kL`, the layers field (6.3.5).
    Layers(J2kLayersBox),
    /// Any other box, as read.
    Other(OpaqueBox),
}

impl J2kHeaderChild {
    /// The label of the child.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Channels(_) => "channels",
            Self::Components(_) => "components",
            Self::Palette(_) => "palette",
            Self::Layers(_) => "layers",
            Self::Other(_) => "other",
        }
    }

    fn read(child: OpaqueBox) -> Self {
        let typed = match child.box_type {
            crate::jp2::CDEF => typed_child(&child).map(Self::Channels),
            crate::jp2::CMAP => typed_child(&child).map(Self::Components),
            crate::jp2::PCLR => typed_child(&child).map(Self::Palette),
            J2KL => typed_child(&child).map(Self::Layers),
            _ => None,
        };
        typed.unwrap_or(Self::Other(child))
    }
}

broadcast_core::impl_spec_display!(J2kHeaderChild);

impl Serialize for J2kHeaderChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Channels(b) => b.serialized_len(),
            Self::Components(b) => b.serialized_len(),
            Self::Palette(b) => b.serialized_len(),
            Self::Layers(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.write_child(buf, true)
    }
}

impl J2kHeaderChild {
    fn write_child(&self, buf: &mut [u8], is_last: bool) -> Result<usize> {
        match self {
            Self::Channels(b) => b.serialize_into(buf),
            Self::Components(b) => b.serialize_into(buf),
            Self::Palette(b) => b.serialize_into(buf),
            Self::Layers(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_child_into(buf, is_last),
        }
    }
}

/// `j2kH`, the JPEG 2000 header: an item property (6.3) and a sample-entry
/// child (7.5), identical in both.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct J2kHeaderBox {
    children: Vec<J2kHeaderChild>,
    trailing: Vec<u8>,
}

impl J2kHeaderBox {
    /// A header with `children`.
    #[must_use]
    pub fn new(children: Vec<J2kHeaderChild>) -> Self {
        Self {
            children,
            trailing: Vec::new(),
        }
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[J2kHeaderChild] {
        &self.children
    }

    /// The first channel definition (6.3.2 requires one).
    #[must_use]
    pub fn channels(&self) -> Option<&ChannelDefinitionBox> {
        self.children.iter().find_map(|c| match c {
            J2kHeaderChild::Channels(b) => Some(b),
            _ => None,
        })
    }

    /// The first component mapping.
    #[must_use]
    pub fn components(&self) -> Option<&ComponentMappingBox> {
        self.children.iter().find_map(|c| match c {
            J2kHeaderChild::Components(b) => Some(b),
            _ => None,
        })
    }

    /// The first palette.
    #[must_use]
    pub fn palette(&self) -> Option<&PaletteBox> {
        self.children.iter().find_map(|c| match c {
            J2kHeaderChild::Palette(b) => Some(b),
            _ => None,
        })
    }

    /// The first layers box.
    #[must_use]
    pub fn layers(&self) -> Option<&J2kLayersBox> {
        self.children.iter().find_map(|c| match c {
            J2kHeaderChild::Layers(b) => Some(b),
            _ => None,
        })
    }

    /// Bytes after the last child box, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for J2kHeaderBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = body_of(bytes, &J2KH, "j2kH")?;
        let (boxes, trailing) = capture_children(body).into_parts();
        Ok(Self {
            children: boxes.into_iter().map(J2kHeaderChild::read).collect(),
            trailing,
        })
    }
}

impl Serialize for J2kHeaderBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + self
                    .children
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &J2KH, self.serialized_len(), |buf, cursor| {
            let last = self.children.len().saturating_sub(1);
            for (i, child) in self.children.iter().enumerate() {
                let is_last = i == last && self.trailing.is_empty();
                *cursor += child.write_child(&mut buf[*cursor..], is_last)?;
            }
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

/// `j2kP`, the bytes to prepend to every codestream of the sample entry (7.4).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct J2kPrefixBox {
    data: Vec<u8>,
}

impl J2kPrefixBox {
    /// A prefix of `data`.
    #[must_use]
    pub fn new(data: Vec<u8>) -> Self {
        Self { data }
    }

    /// The prefix bytes: opaque codestream bytes.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

impl<'a> Parse<'a> for J2kPrefixBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Ok(Self {
            data: body_of(bytes, &J2KP, "j2kP")?.to_vec(),
        })
    }
}

impl Serialize for J2kPrefixBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.data.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &J2KP, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &self.data);
            Ok(())
        })
    }
}

/// One child of a `j2ki` sample entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum J2kEntryChild {
    /// `j2kH` (7.5).
    Header(J2kHeaderBox),
    /// `j2kP` (7.4).
    Prefix(J2kPrefixBox),
    /// Any other box (a `ccst`, a `colr`), as read.
    Other(OpaqueBox),
}

impl J2kEntryChild {
    /// The label of the child.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Header(_) => "header",
            Self::Prefix(_) => "prefix",
            Self::Other(_) => "other",
        }
    }

    fn read(child: OpaqueBox) -> Self {
        let typed = match child.box_type {
            J2KH => typed_child(&child).map(Self::Header),
            J2KP => typed_child(&child).map(Self::Prefix),
            _ => None,
        };
        typed.unwrap_or(Self::Other(child))
    }
}

broadcast_core::impl_spec_display!(J2kEntryChild);

impl Serialize for J2kEntryChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Header(b) => b.serialized_len(),
            Self::Prefix(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.write_child(buf, true)
    }
}

impl J2kEntryChild {
    fn write_child(&self, buf: &mut [u8], is_last: bool) -> Result<usize> {
        match self {
            Self::Header(b) => b.serialize_into(buf),
            Self::Prefix(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_child_into(buf, is_last),
        }
    }
}

/// `j2ki`, the JPEG 2000 visual sample entry (7.3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct J2kSampleEntry {
    visual: VisualSampleEntryFields,
    children: Vec<J2kEntryChild>,
}

impl J2kSampleEntry {
    /// An entry with the default visual fields and `children`.
    #[must_use]
    pub fn new(children: Vec<J2kEntryChild>) -> Self {
        Self {
            visual: VisualSampleEntryFields::default(),
            children,
        }
    }

    /// Set the coded dimensions.
    #[must_use]
    pub fn with_dimensions(mut self, width: u16, height: u16) -> Self {
        self.visual.width = width;
        self.visual.height = height;
        self
    }

    /// The fixed visual sample entry fields.
    #[must_use]
    pub const fn visual(&self) -> &VisualSampleEntryFields {
        &self.visual
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[J2kEntryChild] {
        &self.children
    }

    /// The first `j2kH` child.
    #[must_use]
    pub fn header(&self) -> Option<&J2kHeaderBox> {
        self.children.iter().find_map(|c| match c {
            J2kEntryChild::Header(b) => Some(b),
            _ => None,
        })
    }

    /// The first `j2kP` child.
    #[must_use]
    pub fn prefix(&self) -> Option<&J2kPrefixBox> {
        self.children.iter().find_map(|c| match c {
            J2kEntryChild::Prefix(b) => Some(b),
            _ => None,
        })
    }

    /// Parse a whole `j2ki` box.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let compact = crate::box_types::compact_form(bytes)?;
        let bytes: &[u8] = &compact;
        let item = crate::box_types::parse_box(bytes)?.0;
        if !item.header.box_type.is(&J2KI) {
            return Err(Error::UnexpectedBox { expected: "j2ki" });
        }
        let mut visual = VisualSampleEntryFields::parse_body(bytes, "j2ki")?;
        let region = VisualSampleEntryFields::children_region(bytes, "j2ki")?;
        let (boxes, trailing) = capture_children(region).into_parts();
        visual.trailing = trailing.into_boxed_slice();
        Ok(Self {
            visual,
            children: boxes.into_iter().map(J2kEntryChild::read).collect(),
        })
    }
}

impl<'a> Parse<'a> for J2kSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for J2kSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + VisualSampleEntryFields::serialized_len()
                + self
                    .children
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>()
                + self.visual.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "J2kSampleEntry")?;
        let mut cursor = crate::box_types::write_box_header(buf, &J2KI, need)?;
        cursor += self.visual.serialize_body_into(&mut buf[cursor..])?;
        let last = self.children.len().saturating_sub(1);
        for (i, child) in self.children.iter().enumerate() {
            let is_last = i == last && self.visual.trailing.is_empty();
            cursor += child.write_child(&mut buf[cursor..], is_last)?;
        }
        put(buf, &mut cursor, &self.visual.trailing);
        Ok(cursor)
    }
}

pub(crate) fn typed_property(bytes: &[u8]) -> Option<J2kHeaderBox> {
    need_in(bytes, BOX_HEADER_MIN_SIZE, "j2kH").ok()?;
    let value = J2kHeaderBox::parse(bytes).ok()?;
    same_bytes(&value, bytes).then_some(value)
}
