//! The VP8 sample entry (`vp08`) and the VP codec HDR boxes `SmDm` and `CoLL`.
//!
//! Source: `private/specs-verified/webm/isobmff/vp-codec-isobmff-binding.md`
//! (VP Codec ISO Media File Format Binding v1.0): "VP Codec Sample Entry Box"
//! for `vp08`, "SMPTE-2086 Mastering Display Metadata Box" for `SmDm` and
//! "Content Light Level Box" for `CoLL`. The `vp09` entry and the shared
//! `vpcC` record live in [`crate::vp9`]; `vp08` reuses both.
//!
//! `SmDm` and `CoLL` may sit in any `vpxx` entry; the binding writes them as
//! full boxes of version 0. Bytes after their last field are kept as read.

use alloc::vec::Vec;

use broadcast_core::len::need_out;
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{full_box_body, put};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, write_full_box_header,
};
use crate::error::{Error, Result};
use crate::sample_entries::{SampleEntryChild, VisualSampleEntryFields};
use crate::vp9::Vp9ConfigurationBox;

/// `vp08`, the VP8 sample entry.
pub const VP08: [u8; BOX_TYPE_SIZE] = *b"vp08";
/// `SmDm`, the SMPTE-2086 Mastering Display Metadata Box.
pub const SMDM: [u8; BOX_TYPE_SIZE] = *b"SmDm";
/// `CoLL`, the Content Light Level Box.
pub const COLL: [u8; BOX_TYPE_SIZE] = *b"CoLL";

/// The red, green and blue primaries.
const PRIMARY_COUNT: usize = 3;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
/// Eight 16-bit chromaticity coordinates, then two 32-bit luminances.
const SMDM_FIELDS_LEN: usize = 8 * U16_LEN + 2 * U32_LEN;
/// `maxCLL` and `maxFALL`.
const COLL_FIELDS_LEN: usize = 2 * U16_LEN;

/// A CIE 1931 chromaticity coordinate pair, each 0.16 fixed point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Chromaticity {
    x: u16,
    y: u16,
}

impl Chromaticity {
    /// A pair from its two 0.16 fixed-point coordinates.
    #[must_use]
    pub const fn new(x: u16, y: u16) -> Self {
        Self { x, y }
    }

    /// The x coordinate.
    #[must_use]
    pub const fn x(&self) -> u16 {
        self.x
    }

    /// The y coordinate.
    #[must_use]
    pub const fn y(&self) -> u16 {
        self.y
    }

    fn read(c: &mut Reader<'_>, what: &'static str) -> Result<Self> {
        Ok(Self {
            x: c.u16(what)?,
            y: c.u16(what)?,
        })
    }

    fn write(&self, buf: &mut [u8], c: &mut usize) {
        put(buf, c, &self.x.to_be_bytes());
        put(buf, c, &self.y.to_be_bytes());
    }
}

/// `SmDm`, the SMPTE-2086 Mastering Display Metadata Box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VpMasteringDisplayMetadataBox {
    version: u8,
    flags: u32,
    primary_r: Chromaticity,
    primary_g: Chromaticity,
    primary_b: Chromaticity,
    white_point: Chromaticity,
    luminance_max: u32,
    luminance_min: u32,
    trailing: Vec<u8>,
}

impl VpMasteringDisplayMetadataBox {
    /// A version 0 box: the red, green and blue primaries, the white point,
    /// and the luminance range (24.8 and 18.14 fixed point, cd/m²).
    #[must_use]
    pub fn new(
        primaries: [Chromaticity; PRIMARY_COUNT],
        white_point: Chromaticity,
        luminance_max: u32,
        luminance_min: u32,
    ) -> Self {
        let [primary_r, primary_g, primary_b] = primaries;
        Self {
            version: 0,
            flags: 0,
            primary_r,
            primary_g,
            primary_b,
            white_point,
            luminance_max,
            luminance_min,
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

    /// `primaryRChromaticity_x` / `_y`.
    #[must_use]
    pub const fn primary_r(&self) -> Chromaticity {
        self.primary_r
    }

    /// `primaryGChromaticity_x` / `_y`.
    #[must_use]
    pub const fn primary_g(&self) -> Chromaticity {
        self.primary_g
    }

    /// `primaryBChromaticity_x` / `_y`.
    #[must_use]
    pub const fn primary_b(&self) -> Chromaticity {
        self.primary_b
    }

    /// `whitePointChromaticity_x` / `_y`.
    #[must_use]
    pub const fn white_point(&self) -> Chromaticity {
        self.white_point
    }

    /// `luminanceMax`, 24.8 fixed point cd/m².
    #[must_use]
    pub const fn luminance_max(&self) -> u32 {
        self.luminance_max
    }

    /// `luminanceMin`, 18.14 fixed point cd/m².
    #[must_use]
    pub const fn luminance_min(&self) -> u32 {
        self.luminance_min
    }

    /// Bytes after `luminanceMin`, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for VpMasteringDisplayMetadataBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "SmDm";
        let (version, flags, body) = full_box_body(bytes, &SMDM, what)?;
        let mut c = Reader::new(body);
        Ok(Self {
            version,
            flags,
            primary_r: Chromaticity::read(&mut c, what)?,
            primary_g: Chromaticity::read(&mut c, what)?,
            primary_b: Chromaticity::read(&mut c, what)?,
            white_point: Chromaticity::read(&mut c, what)?,
            luminance_max: c.u32(what)?,
            luminance_min: c.u32(what)?,
            trailing: c.rest().to_vec(),
        })
    }
}

impl Serialize for VpMasteringDisplayMetadataBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + SMDM_FIELDS_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "VpMasteringDisplayMetadataBox")?;
        let mut c = write_full_box_header(buf, &SMDM, need, self.version, self.flags, false)?;
        for point in [
            self.primary_r,
            self.primary_g,
            self.primary_b,
            self.white_point,
        ] {
            point.write(buf, &mut c);
        }
        put(buf, &mut c, &self.luminance_max.to_be_bytes());
        put(buf, &mut c, &self.luminance_min.to_be_bytes());
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// `CoLL`, the Content Light Level Box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VpContentLightLevelBox {
    version: u8,
    flags: u32,
    max_cll: u16,
    max_fall: u16,
    trailing: Vec<u8>,
}

impl VpContentLightLevelBox {
    /// A version 0 box with `maxCLL` and `maxFALL` in cd/m².
    #[must_use]
    pub fn new(max_cll: u16, max_fall: u16) -> Self {
        Self {
            version: 0,
            flags: 0,
            max_cll,
            max_fall,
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

    /// `maxCLL`.
    #[must_use]
    pub const fn max_cll(&self) -> u16 {
        self.max_cll
    }

    /// `maxFALL`.
    #[must_use]
    pub const fn max_fall(&self) -> u16 {
        self.max_fall
    }

    /// Bytes after `maxFALL`, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for VpContentLightLevelBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "CoLL";
        let (version, flags, body) = full_box_body(bytes, &COLL, what)?;
        let mut r = Reader::at(body, 0usize);
        Ok(Self {
            version,
            flags,
            max_cll: r.u16(what)?,
            max_fall: r.u16(what)?,
            trailing: body[r.position()..].to_vec(),
        })
    }
}

impl Serialize for VpContentLightLevelBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + COLL_FIELDS_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "VpContentLightLevelBox")?;
        let mut c = write_full_box_header(buf, &COLL, need, self.version, self.flags, false)?;
        put(buf, &mut c, &self.max_cll.to_be_bytes());
        put(buf, &mut c, &self.max_fall.to_be_bytes());
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// The first child of type `T` a VP entry carries that parses.
pub(crate) fn child_of<T>(children: &[SampleEntryChild]) -> Option<T>
where
    T: for<'a> Parse<'a, Error = Error>,
{
    children.iter().find_map(|child| match child {
        SampleEntryChild::Other(bytes) => T::parse(bytes).ok(),
        SampleEntryChild::Config => None,
        SampleEntryChild::Cuvv(_) => None,
    })
}

/// `vp08`, the VP8 sample entry: a visual sample entry carrying `vpcC`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Vp8SampleEntry {
    visual: VisualSampleEntryFields,
    config: Vp9ConfigurationBox,
    children: Vec<SampleEntryChild>,
}

impl Vp8SampleEntry {
    /// An entry from its fixed fields and `vpcC`, the config box its only child.
    #[must_use]
    pub fn new(visual: VisualSampleEntryFields, config: Vp9ConfigurationBox) -> Self {
        Self {
            visual,
            config,
            children: alloc::vec![SampleEntryChild::Config],
        }
    }

    /// The fixed visual sample entry fields.
    #[must_use]
    pub const fn visual(&self) -> &VisualSampleEntryFields {
        &self.visual
    }

    /// The `vpcC` record.
    #[must_use]
    pub const fn config(&self) -> &Vp9ConfigurationBox {
        &self.config
    }

    /// The children in wire order, with the config box's position marked.
    #[must_use]
    pub fn children(&self) -> &[SampleEntryChild] {
        &self.children
    }

    /// The RFC 6381 `codecs` string, `vp08.PP.LL.DD`.
    #[must_use]
    pub fn rfc6381(&self) -> alloc::string::String {
        self.config.rfc6381_for(VP08)
    }

    /// The `SmDm` child, when the entry carries one that parses.
    #[must_use]
    pub fn mastering_display(&self) -> Option<VpMasteringDisplayMetadataBox> {
        child_of(&self.children)
    }

    /// The `CoLL` child, when the entry carries one that parses.
    #[must_use]
    pub fn content_light_level(&self) -> Option<VpContentLightLevelBox> {
        child_of(&self.children)
    }

    /// Parse the whole entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        if crate::box_types::parse_box(bytes)?.0.four_cc() != VP08 {
            return Err(Error::UnexpectedBox { expected: "vp08" });
        }
        let (visual, config, children) = crate::vp9::parse_vp_entry(bytes, "vp08")?;
        Ok(Self {
            visual,
            config,
            children,
        })
    }
}

impl<'a> Parse<'a> for Vp8SampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for Vp8SampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        crate::vp9::vp_entry_len(&self.visual, &self.config, &self.children)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        crate::vp9::write_vp_entry(&VP08, &self.visual, &self.config, &self.children, buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
        let mut out = alloc::vec![0u8; value.serialized_len()];
        let n = value.serialize_into(&mut out).unwrap();
        out.truncate(n);
        out
    }

    #[test]
    fn smdm_round_trips_in_field_order() {
        let smdm = VpMasteringDisplayMetadataBox::new(
            [
                Chromaticity::new(1, 2),
                Chromaticity::new(3, 4),
                Chromaticity::new(5, 6),
            ],
            Chromaticity::new(7, 8),
            1000 << 8,
            50,
        );
        let bytes = bytes_of(&smdm);
        assert_eq!(bytes.len(), 36);
        assert_eq!(&bytes[12..16], &[0, 1, 0, 2]);
        assert_eq!(&bytes[28..32], &(1000u32 << 8).to_be_bytes());
        assert_eq!(VpMasteringDisplayMetadataBox::parse(&bytes).unwrap(), smdm);
    }

    #[test]
    fn coll_keeps_bytes_past_its_fields() {
        let bytes = [
            0, 0, 0, 17, b'C', b'o', b'L', b'L', 0, 0, 0, 0, 3, 0xE8, 1, 0x90, 9,
        ];
        let coll = VpContentLightLevelBox::parse(&bytes).unwrap();
        assert_eq!((coll.max_cll(), coll.max_fall()), (1000, 400));
        assert_eq!(coll.trailing(), &[9]);
        assert_eq!(bytes_of(&coll), bytes);
    }

    /// The entry the `isobmff_codecs_4258` fuzz target found: a second `vpcC`
    /// child differing from the first was written back as a copy of the first.
    #[test]
    fn a_second_vpcc_child_keeps_its_own_bytes() {
        let bytes = [
            0x00, 0x00, 0x00, 0xDD, 0x76, 0x70, 0x30, 0x38, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x30, 0x00, 0x48, 0x00, 0x00, 0x00, 0x48,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x29, 0x0A, 0x56, 0x50, 0x43, 0x20, 0x43,
            0x6F, 0x64, 0x69, 0x6E, 0x67, 0x00, 0x01, 0x00, 0x00, 0x53, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x18,
            0xFF, 0xFF, 0x00, 0x00, 0x00, 0x14, 0x76, 0x70, 0x63, 0x43, 0x01, 0x00, 0x00, 0x00,
            0x01, 0x0A, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x14, 0x62, 0x74,
            0x72, 0x74, 0xCE, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0xFF, 0xFF,
            0x00, 0x00, 0x00, 0x14, 0x76, 0x70, 0x63, 0x43, 0x01, 0x00, 0x63, 0x43, 0x01, 0x00,
            0x00, 0x00, 0x01, 0x0A, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x14, 0x62, 0x74,
            0x72, 0x74, 0x00, 0x00, 0x04, 0x55, 0x00, 0x00, 0x00, 0x8E, 0x30,
        ];
        let entry = Vp8SampleEntry::parse(&bytes).unwrap();
        assert_eq!(bytes_of(&entry), bytes);
        assert_eq!(
            entry
                .children()
                .iter()
                .filter(|child| matches!(child, SampleEntryChild::Config))
                .count(),
            1
        );
    }
}
