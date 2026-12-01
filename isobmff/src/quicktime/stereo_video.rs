//! Apple stereo video signalling: the video extended usage box (`vexu`) with
//! its required box types (`must`), stereo view (`eyes`), stereo view
//! information (`stri`) and hero eye (`hero`) boxes — read and written.
//!
//! Source: Apple "Stereo Video ISOBMFF Extensions" 1.9.8 (beta, 2025-06-09),
//! `private/specs-verified/apple/isobmff/apple-stereo-video-vexu.md`, clauses
//! 1.1-1.3 (`vexu`), 1.2 (`must`), 1.3 (`eyes`), 1.4 (`stri`) and 1.5
//! (`hero`). The Apple `stri` here is a child of `eyes` and is not the ISO
//! sub-track information box of the same code (`crate::track_desc`).
//!
//! The containers keep every child in wire order; a child this module does not
//! type (`cams`, `pack`, `proj`, `free`, a future box) or one that does not
//! follow its syntax is carried verbatim. The reader's `must` processing
//! (clause 1.2.4) is the caller's: [`RequiredBoxTypesBox::required_box_types`]
//! lists the types and [`VideoExtendedUsageBox::unrecognised_required_types`]
//! names those this module cannot interpret.

use alloc::vec::Vec;
use broadcast_core::bits::{BitError, BitReader, BitWriter};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::OpaqueBox;
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, write_box_header};
use crate::error::{Error, Result};

/// Four-CC of the video extended usage box.
pub const VEXU: [u8; BOX_TYPE_SIZE] = *b"vexu";
/// Four-CC of the required box types box.
pub const MUST: [u8; BOX_TYPE_SIZE] = *b"must";
/// Four-CC of the stereo view box.
pub const EYES: [u8; BOX_TYPE_SIZE] = *b"eyes";
/// Four-CC of the stereo view information box.
pub const STRI: [u8; BOX_TYPE_SIZE] = *b"stri";
/// Four-CC of the hero stereo eye description box.
pub const HERO: [u8; BOX_TYPE_SIZE] = *b"hero";

/// Offset of the FullBox flags after the version byte.
const FLAGS_OFFSET: usize = 1;
/// Bits of the `stri` reserved field.
const STRI_RESERVED_BITS: u32 = 4;
/// Bytes of the `stri` flag byte.
const STRI_FLAGS_LEN: usize = 1;
/// Bytes of the `hero` indicator.
const HERO_LEN: usize = 1;
/// `hero_eye_indicator` value for the left eye.
const HERO_LEFT: u8 = 1;
/// `hero_eye_indicator` value for the right eye.
const HERO_RIGHT: u8 = 2;

fn stri_bits(_: BitError) -> Error {
    Error::InvalidInput("stri flag byte")
}

fn full_box_fields(body: &[u8], what: &'static str) -> Result<(u8, u32)> {
    need_in(body, FULLBOX_EXTRA_SIZE, what)?;
    Ok((body[0], Reader::at(body, FLAGS_OFFSET).u24("flags")?))
}

fn write_full_box_fields(
    buf: &mut [u8],
    version: u8,
    flags: u32,
    what: &'static str,
) -> Result<()> {
    let flags = broadcast_core::len::fit_u24(usize::try_from(flags).unwrap_or(usize::MAX), what)?;
    buf[0] = version;
    buf[FLAGS_OFFSET..FULLBOX_EXTRA_SIZE].copy_from_slice(&flags.to_be_bytes()[FLAGS_OFFSET..]);
    Ok(())
}

/// Whether a child's header can be rewritten exactly from its type and body.
fn plain_header(child: &OpaqueBox) -> bool {
    !child.largesize && !child.to_end
}

fn write_child(
    buf: &mut [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    body: &impl Serialize<Error = Error>,
) -> Result<usize> {
    let need = BOX_HEADER_MIN_SIZE + body.serialized_len();
    need_out(buf, need, "write_child")?;
    let at = write_box_header(buf, fourcc, need)?;
    body.serialize_into(&mut buf[at..need])?;
    Ok(need)
}

/// The required box types box (`must`): sibling box types a reader must
/// understand for the parent to be interpreted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RequiredBoxTypesBox {
    version: u8,
    flags: u32,
    required_box_types: Vec<[u8; BOX_TYPE_SIZE]>,
    trailing: Vec<u8>,
}

impl RequiredBoxTypesBox {
    /// A version-0 box listing `required_box_types`.
    #[must_use]
    pub fn new(required_box_types: Vec<[u8; BOX_TYPE_SIZE]>) -> Self {
        Self {
            version: 0,
            flags: 0,
            required_box_types,
            trailing: Vec::new(),
        }
    }

    /// The box version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The box flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `required_box_types[]`, zero entries (reserved space) included.
    #[must_use]
    pub fn required_box_types(&self) -> &[[u8; BOX_TYPE_SIZE]] {
        &self.required_box_types
    }

    /// The non-zero entries, the ones a reader must recognise.
    pub fn required(&self) -> impl Iterator<Item = [u8; BOX_TYPE_SIZE]> + '_ {
        self.required_box_types
            .iter()
            .copied()
            .filter(|code| *code != [0; BOX_TYPE_SIZE])
    }

    /// Bytes after the last whole entry, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for RequiredBoxTypesBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        let (version, flags) = full_box_fields(body, "must body")?;
        let table = &body[FULLBOX_EXTRA_SIZE..];
        let mut entries = table.chunks_exact(BOX_TYPE_SIZE);
        let mut required_box_types = Vec::new();
        for entry in entries.by_ref() {
            let mut code = [0u8; BOX_TYPE_SIZE];
            code.copy_from_slice(entry);
            required_box_types.push(code);
        }
        Ok(Self {
            version,
            flags,
            required_box_types,
            trailing: entries.remainder().to_vec(),
        })
    }
}

impl Serialize for RequiredBoxTypesBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + self.required_box_types.len() * BOX_TYPE_SIZE + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "RequiredBoxTypesBox")?;
        write_full_box_fields(buf, self.version, self.flags, "must.flags")?;
        let mut at = FULLBOX_EXTRA_SIZE;
        for code in &self.required_box_types {
            buf[at..at + BOX_TYPE_SIZE].copy_from_slice(code);
            at += BOX_TYPE_SIZE;
        }
        buf[at..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

/// The stereo view information box (`stri` inside `eyes`): which stereo eye
/// views the frames carry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StereoViewInformationBox {
    version: u8,
    flags: u32,
    reserved: u8,
    eye_views_reversed: bool,
    has_additional_views: bool,
    has_right_eye_view: bool,
    has_left_eye_view: bool,
    trailing: Vec<u8>,
}

impl StereoViewInformationBox {
    /// A version-0 box with the reserved bits zero.
    #[must_use]
    pub fn new(
        has_left_eye_view: bool,
        has_right_eye_view: bool,
        has_additional_views: bool,
        eye_views_reversed: bool,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            reserved: 0,
            eye_views_reversed,
            has_additional_views,
            has_right_eye_view,
            has_left_eye_view,
            trailing: Vec::new(),
        }
    }

    /// The box version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The box flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// The four reserved bits; a reader should treat a non-zero value as an
    /// invalid box (clause 1.4.3).
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// `eye_views_reversed`.
    #[must_use]
    pub const fn eye_views_reversed(&self) -> bool {
        self.eye_views_reversed
    }

    /// `has_additional_views`.
    #[must_use]
    pub const fn has_additional_views(&self) -> bool {
        self.has_additional_views
    }

    /// `has_right_eye_view`.
    #[must_use]
    pub const fn has_right_eye_view(&self) -> bool {
        self.has_right_eye_view
    }

    /// `has_left_eye_view`.
    #[must_use]
    pub const fn has_left_eye_view(&self) -> bool {
        self.has_left_eye_view
    }

    /// Bytes after the flag byte, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for StereoViewInformationBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        let (version, flags) = full_box_fields(body, "stri body")?;
        let fixed = FULLBOX_EXTRA_SIZE + STRI_FLAGS_LEN;
        need_in(body, fixed, "stri flag byte")?;
        let mut bits = BitReader::new(&body[FULLBOX_EXTRA_SIZE..fixed]);
        let reserved = u8::try_from(
            bits.read_bits(STRI_RESERVED_BITS, "reserved")
                .map_err(stri_bits)?,
        )
        .map_err(|_| Error::InvalidInput("stri reserved bits"))?;
        Ok(Self {
            version,
            flags,
            reserved,
            eye_views_reversed: bits.read_bool("eye_views_reversed").map_err(stri_bits)?,
            has_additional_views: bits.read_bool("has_additional_views").map_err(stri_bits)?,
            has_right_eye_view: bits.read_bool("has_right_eye_view").map_err(stri_bits)?,
            has_left_eye_view: bits.read_bool("has_left_eye_view").map_err(stri_bits)?,
            trailing: body[fixed..].to_vec(),
        })
    }
}

impl Serialize for StereoViewInformationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + STRI_FLAGS_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "StereoViewInformationBox")?;
        write_full_box_fields(buf, self.version, self.flags, "stri.flags")?;
        let fixed = FULLBOX_EXTRA_SIZE + STRI_FLAGS_LEN;
        let mut bits = BitWriter::new(&mut buf[FULLBOX_EXTRA_SIZE..fixed]);
        bits.write_bits(u64::from(self.reserved), STRI_RESERVED_BITS, "reserved")
            .map_err(stri_bits)?;
        bits.write_bool(self.eye_views_reversed, "eye_views_reversed")
            .map_err(stri_bits)?;
        bits.write_bool(self.has_additional_views, "has_additional_views")
            .map_err(stri_bits)?;
        bits.write_bool(self.has_right_eye_view, "has_right_eye_view")
            .map_err(stri_bits)?;
        bits.write_bool(self.has_left_eye_view, "has_left_eye_view")
            .map_err(stri_bits)?;
        buf[fixed..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

/// `hero_eye_indicator`: which stereo eye, if any, is the hero eye.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum HeroEye {
    /// 0: not specified.
    NotSpecified,
    /// 1: the left eye.
    Left,
    /// 2: the right eye.
    Right,
    /// 3 and above: reserved, read as if no hero eye were specified.
    Reserved(u8),
}

impl HeroEye {
    /// The eye a `hero_eye_indicator` value names.
    #[must_use]
    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::NotSpecified,
            HERO_LEFT => Self::Left,
            HERO_RIGHT => Self::Right,
            other => Self::Reserved(other),
        }
    }

    /// The `hero_eye_indicator` value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::NotSpecified => 0,
            Self::Left => HERO_LEFT,
            Self::Right => HERO_RIGHT,
            Self::Reserved(value) => value,
        }
    }

    /// The indicator's meaning in clause 1.5.3.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NotSpecified => "none",
            Self::Left => "left",
            Self::Right => "right",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(HeroEye, Reserved);

/// The hero stereo eye description box (`hero`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct HeroStereoEyeDescriptionBox {
    version: u8,
    flags: u32,
    hero_eye: HeroEye,
    trailing: Vec<u8>,
}

impl HeroStereoEyeDescriptionBox {
    /// A version-0 box naming `hero_eye`.
    #[must_use]
    pub fn new(hero_eye: HeroEye) -> Self {
        Self {
            version: 0,
            flags: 0,
            hero_eye,
            trailing: Vec::new(),
        }
    }

    /// The box version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The box flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `hero_eye_indicator`.
    #[must_use]
    pub const fn hero_eye(&self) -> HeroEye {
        self.hero_eye
    }

    /// Bytes after the indicator, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for HeroStereoEyeDescriptionBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        let (version, flags) = full_box_fields(body, "hero body")?;
        let fixed = FULLBOX_EXTRA_SIZE + HERO_LEN;
        need_in(body, fixed, "hero_eye_indicator")?;
        Ok(Self {
            version,
            flags,
            hero_eye: HeroEye::from_u8(body[FULLBOX_EXTRA_SIZE]),
            trailing: body[fixed..].to_vec(),
        })
    }
}

impl Serialize for HeroStereoEyeDescriptionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + HERO_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "HeroStereoEyeDescriptionBox")?;
        write_full_box_fields(buf, self.version, self.flags, "hero.flags")?;
        buf[FULLBOX_EXTRA_SIZE] = self.hero_eye.value();
        buf[FULLBOX_EXTRA_SIZE + HERO_LEN..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

/// One child of a stereo view box, in wire order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum StereoViewChild {
    /// `must`.
    Must(RequiredBoxTypesBox),
    /// `stri`.
    Stri(StereoViewInformationBox),
    /// `hero`.
    Hero(HeroStereoEyeDescriptionBox),
    /// Any other child (`cams`, `free`, ...) or one that did not parse,
    /// verbatim.
    Other(OpaqueBox),
}

impl StereoViewChild {
    /// The child's box type as text (`"other"` for a verbatim child).
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Must(_) => "must",
            Self::Stri(_) => "stri",
            Self::Hero(_) => "hero",
            Self::Other(_) => "other",
        }
    }

    fn from_child(child: OpaqueBox) -> Self {
        if !plain_header(&child) {
            return Self::Other(child);
        }
        let typed = match child.box_type {
            MUST => RequiredBoxTypesBox::parse(&child.data).map(Self::Must),
            STRI => StereoViewInformationBox::parse(&child.data).map(Self::Stri),
            HERO => HeroStereoEyeDescriptionBox::parse(&child.data).map(Self::Hero),
            _ => return Self::Other(child),
        };
        typed.unwrap_or(Self::Other(child))
    }

    fn serialized_len(&self) -> usize {
        match self {
            Self::Must(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Stri(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Hero(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Must(b) => write_child(buf, &MUST, b),
            Self::Stri(b) => write_child(buf, &STRI, b),
            Self::Hero(b) => write_child(buf, &HERO, b),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

broadcast_core::impl_spec_display!(StereoViewChild);

/// The stereo view box (`eyes`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StereoViewBox {
    children: Vec<StereoViewChild>,
    trailing: Vec<u8>,
}

impl StereoViewBox {
    /// A box holding `children` in order.
    #[must_use]
    pub fn new(children: Vec<StereoViewChild>) -> Self {
        Self {
            children,
            trailing: Vec::new(),
        }
    }

    /// Every child in wire order.
    #[must_use]
    pub fn children(&self) -> &[StereoViewChild] {
        &self.children
    }

    /// The required `stri`, when present and well formed.
    #[must_use]
    pub fn information(&self) -> Option<&StereoViewInformationBox> {
        self.children.iter().find_map(|child| match child {
            StereoViewChild::Stri(b) => Some(b),
            _ => None,
        })
    }

    /// The `hero`, when present and well formed.
    #[must_use]
    pub fn hero(&self) -> Option<&HeroStereoEyeDescriptionBox> {
        self.children.iter().find_map(|child| match child {
            StereoViewChild::Hero(b) => Some(b),
            _ => None,
        })
    }

    /// The `must`, when present and well formed.
    #[must_use]
    pub fn required(&self) -> Option<&RequiredBoxTypesBox> {
        self.children.iter().find_map(|child| match child {
            StereoViewChild::Must(b) => Some(b),
            _ => None,
        })
    }

    /// Bytes after the last whole child, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for StereoViewBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        let (children, trailing) = crate::box_support::capture_children(body).into_parts();
        Ok(Self {
            children: children
                .into_iter()
                .map(StereoViewChild::from_child)
                .collect(),
            trailing,
        })
    }
}

impl Serialize for StereoViewBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.children
            .iter()
            .map(StereoViewChild::serialized_len)
            .sum::<usize>()
            + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "StereoViewBox")?;
        let mut at = 0usize;
        for child in &self.children {
            at += child.serialize_into(&mut buf[at..])?;
        }
        buf[at..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

/// One child of a video extended usage box, in wire order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum VideoExtendedUsageChild {
    /// `must`.
    Must(RequiredBoxTypesBox),
    /// `eyes`.
    Eyes(StereoViewBox),
    /// Any other child (`pack`, `proj`, `lnsc`, `free`, ...) or one that did
    /// not parse, verbatim.
    Other(OpaqueBox),
}

impl VideoExtendedUsageChild {
    /// The child's box type as text (`"other"` for a verbatim child).
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Must(_) => "must",
            Self::Eyes(_) => "eyes",
            Self::Other(_) => "other",
        }
    }

    fn from_child(child: OpaqueBox) -> Self {
        if !plain_header(&child) {
            return Self::Other(child);
        }
        let typed = match child.box_type {
            MUST => RequiredBoxTypesBox::parse(&child.data).map(Self::Must),
            EYES => StereoViewBox::parse(&child.data).map(Self::Eyes),
            _ => return Self::Other(child),
        };
        typed.unwrap_or(Self::Other(child))
    }

    fn serialized_len(&self) -> usize {
        match self {
            Self::Must(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Eyes(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Must(b) => write_child(buf, &MUST, b),
            Self::Eyes(b) => write_child(buf, &EYES, b),
            Self::Other(b) => b.serialize_into(buf),
        }
    }

    fn fourcc(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Must(_) => MUST,
            Self::Eyes(_) => EYES,
            Self::Other(b) => b.box_type,
        }
    }
}

broadcast_core::impl_spec_display!(VideoExtendedUsageChild);

/// The video extended usage box (`vexu`), a visual sample entry extension.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VideoExtendedUsageBox {
    children: Vec<VideoExtendedUsageChild>,
    trailing: Vec<u8>,
}

impl VideoExtendedUsageBox {
    /// A box holding `children` in order.
    #[must_use]
    pub fn new(children: Vec<VideoExtendedUsageChild>) -> Self {
        Self {
            children,
            trailing: Vec::new(),
        }
    }

    /// The typed form of a sample entry child, when it is a `vexu`.
    pub fn from_child(child: &OpaqueBox) -> Option<Result<Self>> {
        (child.box_type == VEXU).then(|| Self::parse(&child.data))
    }

    /// Every child in wire order.
    #[must_use]
    pub fn children(&self) -> &[VideoExtendedUsageChild] {
        &self.children
    }

    /// The `eyes` stereo view box, when present and well formed.
    #[must_use]
    pub fn stereo_view(&self) -> Option<&StereoViewBox> {
        self.children.iter().find_map(|child| match child {
            VideoExtendedUsageChild::Eyes(b) => Some(b),
            _ => None,
        })
    }

    /// The `must`, when present and well formed.
    #[must_use]
    pub fn required(&self) -> Option<&RequiredBoxTypesBox> {
        self.children.iter().find_map(|child| match child {
            VideoExtendedUsageChild::Must(b) => Some(b),
            _ => None,
        })
    }

    /// The non-zero types the top-level `must` requires that this module does
    /// not interpret, or that name a child that did not parse. A non-empty
    /// list means the reader should treat the box as failed (clause 1.2.4).
    #[must_use]
    pub fn unrecognised_required_types(&self) -> Vec<[u8; BOX_TYPE_SIZE]> {
        let Some(must) = self.required() else {
            return Vec::new();
        };
        must.required()
            .filter(|code| {
                !self.children.iter().any(|child| {
                    child.fourcc() == *code && !matches!(child, VideoExtendedUsageChild::Other(_))
                })
            })
            .collect()
    }

    /// Bytes after the last whole child, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for VideoExtendedUsageBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        let (children, trailing) = crate::box_support::capture_children(body).into_parts();
        Ok(Self {
            children: children
                .into_iter()
                .map(VideoExtendedUsageChild::from_child)
                .collect(),
            trailing,
        })
    }
}

impl Serialize for VideoExtendedUsageBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.children
            .iter()
            .map(VideoExtendedUsageChild::serialized_len)
            .sum::<usize>()
            + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "VideoExtendedUsageBox")?;
        let mut at = 0usize;
        for child in &self.children {
            at += child.serialize_into(&mut buf[at..])?;
        }
        buf[at..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// The `vexu` body ffmpeg writes for a side-by-side stereo track
    /// (`MP4Box -diso`: `<StriBox ... has_right_eye_view="1"
    /// has_left_eye_view="1">` inside `<EyesBox Size="21">`).
    const FFMPEG_VEXU_BODY: [u8; 21] = [
        0, 0, 0, 21, b'e', b'y', b'e', b's', 0, 0, 0, 13, b's', b't', b'r', b'i', 0, 0, 0, 0, 0x03,
    ];

    #[test]
    fn ffmpeg_vexu_reads_both_eyes_and_round_trips() {
        let vexu = VideoExtendedUsageBox::parse(&FFMPEG_VEXU_BODY).unwrap();
        let stri = vexu.stereo_view().unwrap().information().unwrap();
        assert!(stri.has_left_eye_view());
        assert!(stri.has_right_eye_view());
        assert!(!stri.has_additional_views());
        assert!(!stri.eye_views_reversed());
        assert_eq!(stri.reserved(), 0);
        assert_eq!(vexu.try_to_bytes().unwrap(), FFMPEG_VEXU_BODY);
    }

    fn boxed(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(8 + body.len())
            .unwrap()
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(fourcc);
        out.extend_from_slice(body);
        out
    }

    /// Constructed from clauses 1.2-1.5 (no installed tool writes `must` or
    /// `hero`): `vexu{must[eyes, 0], eyes{must[stri], stri(reversed, left),
    /// hero(right)}, abcd, free}`.
    #[test]
    fn must_hero_and_unknown_children_round_trip() {
        let must_top = boxed(b"must", &[0, 0, 0, 0, b'e', b'y', b'e', b's', 0, 0, 0, 0]);
        let must_eyes = boxed(b"must", &[0, 0, 0, 0, b's', b't', b'r', b'i']);
        let stri = boxed(b"stri", &[0, 0, 0, 0, 0b0000_1001]);
        let hero = boxed(b"hero", &[0, 0, 0, 0, 2]);
        let eyes = boxed(b"eyes", &[must_eyes, stri, hero].concat());
        let abcd = boxed(b"abcd", &[1, 2, 3]);
        let free = boxed(b"free", &[0, 0]);
        let body = [must_top, eyes, abcd, free].concat();
        let vexu = VideoExtendedUsageBox::parse(&body).unwrap();
        assert_eq!(
            vexu.required().unwrap().required_box_types(),
            &[*b"eyes", [0; 4]]
        );
        assert!(vexu.unrecognised_required_types().is_empty());
        let eyes = vexu.stereo_view().unwrap();
        assert_eq!(eyes.required().unwrap().required_box_types(), &[*b"stri"]);
        let stri = eyes.information().unwrap();
        assert!(stri.eye_views_reversed());
        assert!(stri.has_left_eye_view());
        assert!(!stri.has_right_eye_view());
        assert_eq!(eyes.hero().unwrap().hero_eye(), HeroEye::Right);
        assert_eq!(vexu.children().len(), 4);
        assert_eq!(vexu.try_to_bytes().unwrap(), body);
    }

    #[test]
    fn a_required_unknown_box_is_reported() {
        let must = boxed(b"must", &[0, 0, 0, 0, b'a', b'b', b'c', b'd']);
        let abcd = boxed(b"abcd", &[]);
        let vexu = VideoExtendedUsageBox::parse(&[must, abcd].concat()).unwrap();
        assert_eq!(vexu.unrecognised_required_types(), vec![*b"abcd"]);
    }

    #[test]
    fn a_broken_child_stays_verbatim_and_reserved_values_survive() {
        let short_stri = boxed(b"stri", &[0, 0, 0, 0]);
        let eyes = boxed(b"eyes", &short_stri);
        let vexu = VideoExtendedUsageBox::parse(&eyes).unwrap();
        assert!(vexu.stereo_view().unwrap().information().is_none());
        assert_eq!(vexu.try_to_bytes().unwrap(), eyes);
        let stri = StereoViewInformationBox::parse(&[0, 0, 0, 0, 0xF2, 9]).unwrap();
        assert_eq!(stri.reserved(), 0xF);
        assert!(stri.has_right_eye_view());
        assert_eq!(stri.trailing(), &[9]);
        assert_eq!(stri.try_to_bytes().unwrap(), vec![0, 0, 0, 0, 0xF2, 9]);
        let hero = HeroStereoEyeDescriptionBox::parse(&[0, 0, 0, 0, 7]).unwrap();
        assert_eq!(hero.hero_eye(), HeroEye::Reserved(7));
        assert_eq!(hero.hero_eye().to_string(), "reserved(0x07)");
        assert_eq!(hero.try_to_bytes().unwrap(), vec![0, 0, 0, 0, 7]);
    }
}
