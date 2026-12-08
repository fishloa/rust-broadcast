//! Apple stereo video signalling: the video extended usage box (`vexu`) with
//! its required box types (`must`), stereo view (`eyes`), stereo view
//! information (`stri`), hero eye (`hero`), stereo camera system (`cams`) and
//! baseline (`blin`), stereo comfort (`cmfy`) and disparity adjustment
//! (`dadj`), projection (`proj`), projection information (`prji`) and
//! rectilinear projection (`rect`) boxes, plus the horizontal field of view
//! visual sample entry box (`hfov`) — read and written.
//!
//! Source: Apple "ISO Base Media File Format and Apple HEVC Stereo Video
//! Format additions" Version 1.0 (2025-06-09),
//! `private/specs-verified/apple/isobmff/apple-stereo-video-1-0.md`: Table 1
//! (the box hierarchy, PDF p.7), clauses 1.1-1.3 (`vexu`), 1.2 (`must`), 1.3
//! (`eyes`), 1.4 (`stri`), 1.5 (`hero`), "Stereo Camera-System Box" (`cams`),
//! "Stereo Camera-System Baseline Box" (`blin`), "Stereo-Comfort Box"
//! (`cmfy`), "Stereo-Comfort Disparity Adjustment Box" (`dadj`), "Video
//! projection signaling" (`proj`, `prji`, `rect`) and "Horizontal field-of-view
//! box" (`hfov`). The Apple `stri` here is a child of `eyes` and is not the ISO
//! sub-track information box of the same code (`crate::track_desc`), the Apple
//! `dadj` is a child of `cmfy` and is not the HEIF disparity adjustment item
//! property of `crate::image_props`, and the Apple `proj` is a child of `vexu`
//! and is not the Spherical Video V2 projection box of `crate::spherical`.
//!
//! Where the source disagrees with itself the reader is lenient and the writer
//! follows Table 1: `proj` is placed by Table 1 and the `vexu` syntax under
//! `vexu` (the `proj` definition names `eyes`), and `blin` is placed by Table 1
//! under `cams` (the `eyes` syntax lists it directly); a `blin` read as a
//! child of `eyes` is typed too.
//!
//! The containers keep every child in wire order; a child this module does not
//! type (`free`, a per-projection-kind box, a future box) or one that does not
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

/// Four-CC of the stereo camera system box.
pub const CAMS: [u8; BOX_TYPE_SIZE] = *b"cams";
/// Four-CC of the stereo camera system baseline box.
pub const BLIN: [u8; BOX_TYPE_SIZE] = *b"blin";
/// Four-CC of the stereo comfort box.
pub const CMFY: [u8; BOX_TYPE_SIZE] = *b"cmfy";
/// Four-CC of the stereo comfort disparity adjustment box.
pub const DADJ: [u8; BOX_TYPE_SIZE] = *b"dadj";
/// Four-CC of the projection box.
pub const PROJ: [u8; BOX_TYPE_SIZE] = *b"proj";
/// Four-CC of the projection information box.
pub const PRJI: [u8; BOX_TYPE_SIZE] = *b"prji";
/// Four-CC of the rectilinear projection box.
pub const RECT: [u8; BOX_TYPE_SIZE] = *b"rect";
/// Four-CC of the horizontal field of view box.
pub const HFOV: [u8; BOX_TYPE_SIZE] = *b"hfov";

/// `projection_kind` for a rectilinear projection.
pub const PROJECTION_RECTILINEAR: [u8; BOX_TYPE_SIZE] = *b"rect";
/// `projection_kind` for an equirectangular projection.
pub const PROJECTION_EQUIRECTANGULAR: [u8; BOX_TYPE_SIZE] = *b"equi";
/// `projection_kind` for a half-equirectangular projection.
pub const PROJECTION_HEQU: [u8; BOX_TYPE_SIZE] = *b"hequ";
/// `projection_kind` for a primitive projection.
pub const PROJECTION_PRIMITIVE: [u8; BOX_TYPE_SIZE] = *b"prim";
/// `projection_kind` for the reserved fisheye projection.
pub const PROJECTION_FISHEYE: [u8; BOX_TYPE_SIZE] = *b"fish";

/// Largest magnitude of `disparity_adjustment`, the value that maps to 1.0
/// (`private/specs-verified/apple/isobmff/apple-stereo-video-1-0.md`, "Stereo-Comfort Disparity Adjustment Box").
pub const DISPARITY_ADJUSTMENT_LIMIT: i32 = 10_000;

/// Bytes of a 32-bit field.
const WORD_LEN: usize = 4;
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
    /// `cams`.
    Cams(StereoCameraSystemBox),
    /// `blin` held directly by `eyes`, as the `eyes` syntax lists it.
    Blin(StereoCameraSystemBaselineBox),
    /// `cmfy`.
    Cmfy(StereoComfortBox),
    /// Any other child (`free`, ...) or one that did not parse, verbatim.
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
            Self::Cams(_) => "cams",
            Self::Blin(_) => "blin",
            Self::Cmfy(_) => "cmfy",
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
            CAMS => StereoCameraSystemBox::parse(&child.data).map(Self::Cams),
            BLIN => StereoCameraSystemBaselineBox::parse(&child.data).map(Self::Blin),
            CMFY => StereoComfortBox::parse(&child.data).map(Self::Cmfy),
            _ => return Self::Other(child),
        };
        typed.unwrap_or(Self::Other(child))
    }

    fn serialized_len(&self) -> usize {
        match self {
            Self::Must(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Stri(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Hero(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Cams(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Blin(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Cmfy(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Must(b) => write_child(buf, &MUST, b),
            Self::Stri(b) => write_child(buf, &STRI, b),
            Self::Hero(b) => write_child(buf, &HERO, b),
            Self::Cams(b) => write_child(buf, &CAMS, b),
            Self::Blin(b) => write_child(buf, &BLIN, b),
            Self::Cmfy(b) => write_child(buf, &CMFY, b),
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

    /// The `cams` camera system box, when present and well formed.
    #[must_use]
    pub fn camera_system(&self) -> Option<&StereoCameraSystemBox> {
        self.children.iter().find_map(|child| match child {
            StereoViewChild::Cams(b) => Some(b),
            _ => None,
        })
    }

    /// The `cmfy` stereo comfort box, when present and well formed.
    #[must_use]
    pub fn comfort(&self) -> Option<&StereoComfortBox> {
        self.children.iter().find_map(|child| match child {
            StereoViewChild::Cmfy(b) => Some(b),
            _ => None,
        })
    }

    /// The baseline, from `cams` or, when `eyes` holds it directly, from `eyes`.
    #[must_use]
    pub fn baseline(&self) -> Option<&StereoCameraSystemBaselineBox> {
        self.camera_system()
            .and_then(StereoCameraSystemBox::baseline)
            .or_else(|| {
                self.children.iter().find_map(|child| match child {
                    StereoViewChild::Blin(b) => Some(b),
                    _ => None,
                })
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
    /// `proj`.
    Proj(ProjectionBox),
    /// Any other child (`free`, a future box) or one that did not parse,
    /// verbatim.
    Other(OpaqueBox),
}

impl VideoExtendedUsageChild {
    /// The child's box type as text (`"other"` for a verbatim child).
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Must(_) => "must",
            Self::Eyes(_) => "eyes",
            Self::Proj(_) => "proj",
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
            PROJ => ProjectionBox::parse(&child.data).map(Self::Proj),
            _ => return Self::Other(child),
        };
        typed.unwrap_or(Self::Other(child))
    }

    fn serialized_len(&self) -> usize {
        match self {
            Self::Must(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Eyes(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Proj(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Must(b) => write_child(buf, &MUST, b),
            Self::Eyes(b) => write_child(buf, &EYES, b),
            Self::Proj(b) => write_child(buf, &PROJ, b),
            Self::Other(b) => b.serialize_into(buf),
        }
    }

    fn fourcc(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Must(_) => MUST,
            Self::Eyes(_) => EYES,
            Self::Proj(_) => PROJ,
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

    /// The `proj` projection box, when present and well formed.
    #[must_use]
    pub fn projection(&self) -> Option<&ProjectionBox> {
        self.children.iter().find_map(|child| match child {
            VideoExtendedUsageChild::Proj(b) => Some(b),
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

fn full_word<'a>(
    body: &'a [u8],
    what: &'static str,
) -> Result<(u8, u32, [u8; WORD_LEN], &'a [u8])> {
    let (version, flags) = full_box_fields(body, what)?;
    let fixed = FULLBOX_EXTRA_SIZE + WORD_LEN;
    need_in(body, fixed, what)?;
    let mut word = [0u8; WORD_LEN];
    word.copy_from_slice(&body[FULLBOX_EXTRA_SIZE..fixed]);
    Ok((version, flags, word, &body[fixed..]))
}

fn write_full_word(
    buf: &mut [u8],
    head: (u8, u32),
    word: [u8; WORD_LEN],
    trailing: &[u8],
    what: &'static str,
) -> Result<usize> {
    let fixed = FULLBOX_EXTRA_SIZE + WORD_LEN;
    let need = fixed + trailing.len();
    need_out(buf, need, what)?;
    write_full_box_fields(buf, head.0, head.1, what)?;
    buf[FULLBOX_EXTRA_SIZE..fixed].copy_from_slice(&word);
    buf[fixed..need].copy_from_slice(trailing);
    Ok(need)
}

macro_rules! child_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident($ty:ty) = $code:ident, $label:literal;)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize))]
        #[non_exhaustive]
        pub enum $name {
            $(#[doc = concat!("`", $label, "`.")] $variant($ty),)+
            /// Any other child (`free`, a future box) or one that did not
            /// parse, verbatim.
            Other(OpaqueBox),
        }

        impl $name {
            /// The child's box type as text (`"other"` for a verbatim child).
            #[must_use]
            pub const fn name(&self) -> &'static str {
                match self {
                    $(Self::$variant(_) => $label,)+
                    Self::Other(_) => "other",
                }
            }

            fn from_child(child: OpaqueBox) -> Self {
                if !plain_header(&child) {
                    return Self::Other(child);
                }
                let typed = match child.box_type {
                    $($code => <$ty>::parse(&child.data).map(Self::$variant),)+
                    _ => return Self::Other(child),
                };
                typed.unwrap_or(Self::Other(child))
            }

            fn serialized_len(&self) -> usize {
                match self {
                    $(Self::$variant(b) => BOX_HEADER_MIN_SIZE + b.serialized_len(),)+
                    Self::Other(b) => b.serialized_len(),
                }
            }

            fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                match self {
                    $(Self::$variant(b) => write_child(buf, &$code, b),)+
                    Self::Other(b) => b.serialize_into(buf),
                }
            }
        }

        broadcast_core::impl_spec_display!($name);
    };
}

macro_rules! child_container {
    ($(#[$meta:meta])* $name:ident of $child:ident, $what:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Default)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize))]
        #[non_exhaustive]
        pub struct $name {
            children: Vec<$child>,
            trailing: Vec<u8>,
        }

        impl $name {
            /// A box holding `children` in order.
            #[must_use]
            pub fn new(children: Vec<$child>) -> Self {
                Self {
                    children,
                    trailing: Vec::new(),
                }
            }

            /// Every child in wire order.
            #[must_use]
            pub fn children(&self) -> &[$child] {
                &self.children
            }

            /// The `must`, when present and well formed.
            #[must_use]
            pub fn required(&self) -> Option<&RequiredBoxTypesBox> {
                self.children.iter().find_map(|child| match child {
                    $child::Must(b) => Some(b),
                    _ => None,
                })
            }

            /// Bytes after the last whole child, kept as read.
            #[must_use]
            pub fn trailing(&self) -> &[u8] {
                &self.trailing
            }
        }

        impl<'a> Parse<'a> for $name {
            type Error = Error;

            fn parse(body: &'a [u8]) -> Result<Self> {
                let (children, trailing) = crate::box_support::capture_children(body).into_parts();
                Ok(Self {
                    children: children.into_iter().map($child::from_child).collect(),
                    trailing,
                })
            }
        }

        impl Serialize for $name {
            type Error = Error;

            fn serialized_len(&self) -> usize {
                self.children
                    .iter()
                    .map($child::serialized_len)
                    .sum::<usize>()
                    + self.trailing.len()
            }

            fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                let need = self.serialized_len();
                need_out(buf, need, $what)?;
                let mut at = 0usize;
                for child in &self.children {
                    at += child.serialize_into(&mut buf[at..])?;
                }
                buf[at..need].copy_from_slice(&self.trailing);
                Ok(need)
            }
        }
    };
}

/// The stereo camera system baseline box (`blin` inside `cams`): the distance
/// between the optical centres of the stereo lenses.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StereoCameraSystemBaselineBox {
    version: u8,
    flags: u32,
    baseline_value: u32,
    trailing: Vec<u8>,
}

impl StereoCameraSystemBaselineBox {
    /// A version-0 box with a baseline of `baseline_value` micrometres.
    #[must_use]
    pub fn new(baseline_value: u32) -> Self {
        Self {
            version: 0,
            flags: 0,
            baseline_value,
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

    /// `baseline_value`, in micrometres (63123 is 63.123 mm).
    #[must_use]
    pub const fn baseline_value(&self) -> u32 {
        self.baseline_value
    }

    /// Bytes after the baseline, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for StereoCameraSystemBaselineBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        let (version, flags, word, trailing) = full_word(body, "blin body")?;
        Ok(Self {
            version,
            flags,
            baseline_value: u32::from_be_bytes(word),
            trailing: trailing.to_vec(),
        })
    }
}

impl Serialize for StereoCameraSystemBaselineBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + WORD_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        write_full_word(
            buf,
            (self.version, self.flags),
            self.baseline_value.to_be_bytes(),
            &self.trailing,
            "StereoCameraSystemBaselineBox",
        )
    }
}

child_enum! {
    /// One child of a stereo camera system box, in wire order.
    StereoCameraSystemChild {
        Must(RequiredBoxTypesBox) = MUST, "must";
        Baseline(StereoCameraSystemBaselineBox) = BLIN, "blin";
    }
}

child_container! {
    /// The stereo camera system box (`cams`).
    StereoCameraSystemBox of StereoCameraSystemChild, "StereoCameraSystemBox"
}

impl StereoCameraSystemBox {
    /// The `blin` baseline, when present and well formed.
    #[must_use]
    pub fn baseline(&self) -> Option<&StereoCameraSystemBaselineBox> {
        self.children.iter().find_map(|child| match child {
            StereoCameraSystemChild::Baseline(b) => Some(b),
            _ => None,
        })
    }
}

/// The stereo comfort disparity adjustment box (`dadj` inside `cmfy`): the
/// disparity applied to the stereo views.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StereoComfortDisparityAdjustmentBox {
    version: u8,
    flags: u32,
    disparity_adjustment: i32,
    trailing: Vec<u8>,
}

impl StereoComfortDisparityAdjustmentBox {
    /// A version-0 box with `disparity_adjustment`.
    #[must_use]
    pub fn new(disparity_adjustment: i32) -> Self {
        Self {
            version: 0,
            flags: 0,
            disparity_adjustment,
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

    /// `disparity_adjustment`: -10000 to 10000 map to the uniform range -1.0
    /// to 1.0 of one eye view's image width; 0 is no adjustment.
    #[must_use]
    pub const fn disparity_adjustment(&self) -> i32 {
        self.disparity_adjustment
    }

    /// Whether the value is within the valid range of
    /// [`DISPARITY_ADJUSTMENT_LIMIT`].
    #[must_use]
    pub const fn in_range(&self) -> bool {
        self.disparity_adjustment >= -DISPARITY_ADJUSTMENT_LIMIT
            && self.disparity_adjustment <= DISPARITY_ADJUSTMENT_LIMIT
    }

    /// Bytes after the value, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for StereoComfortDisparityAdjustmentBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        let (version, flags, word, trailing) = full_word(body, "dadj body")?;
        Ok(Self {
            version,
            flags,
            disparity_adjustment: i32::from_be_bytes(word),
            trailing: trailing.to_vec(),
        })
    }
}

impl Serialize for StereoComfortDisparityAdjustmentBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + WORD_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        write_full_word(
            buf,
            (self.version, self.flags),
            self.disparity_adjustment.to_be_bytes(),
            &self.trailing,
            "StereoComfortDisparityAdjustmentBox",
        )
    }
}

child_enum! {
    /// One child of a stereo comfort box, in wire order.
    StereoComfortChild {
        Must(RequiredBoxTypesBox) = MUST, "must";
        DisparityAdjustment(StereoComfortDisparityAdjustmentBox) = DADJ, "dadj";
    }
}

child_container! {
    /// The stereo comfort box (`cmfy`).
    StereoComfortBox of StereoComfortChild, "StereoComfortBox"
}

impl StereoComfortBox {
    /// The `dadj` disparity adjustment, when present and well formed.
    #[must_use]
    pub fn disparity_adjustment(&self) -> Option<&StereoComfortDisparityAdjustmentBox> {
        self.children.iter().find_map(|child| match child {
            StereoComfortChild::DisparityAdjustment(b) => Some(b),
            _ => None,
        })
    }
}

/// `projection_kind`: the kind of projection a `proj` box describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ProjectionKind {
    /// `rect`: no projection, the default.
    Rectilinear,
    /// `equi`: equirectangular.
    Equirectangular,
    /// `hequ`: half equirectangular.
    HalfEquirectangular,
    /// `prim`: primitive.
    Primitive,
    /// `fish`: fisheye, reserved by this version of the specification.
    Fisheye,
    /// Any other four-CC, as the big-endian value of its bytes.
    Other(u32),
}

impl ProjectionKind {
    /// The kind a `projection_kind` four-CC names.
    #[must_use]
    pub const fn from_fourcc(code: [u8; BOX_TYPE_SIZE]) -> Self {
        match code {
            PROJECTION_RECTILINEAR => Self::Rectilinear,
            PROJECTION_EQUIRECTANGULAR => Self::Equirectangular,
            PROJECTION_HEQU => Self::HalfEquirectangular,
            PROJECTION_PRIMITIVE => Self::Primitive,
            PROJECTION_FISHEYE => Self::Fisheye,
            other => Self::Other(u32::from_be_bytes(other)),
        }
    }

    /// The `projection_kind` four-CC.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Rectilinear => PROJECTION_RECTILINEAR,
            Self::Equirectangular => PROJECTION_EQUIRECTANGULAR,
            Self::HalfEquirectangular => PROJECTION_HEQU,
            Self::Primitive => PROJECTION_PRIMITIVE,
            Self::Fisheye => PROJECTION_FISHEYE,
            Self::Other(code) => code.to_be_bytes(),
        }
    }

    /// The kind's four-CC as text, `"other"` for an unlisted one.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Rectilinear => "rect",
            Self::Equirectangular => "equi",
            Self::HalfEquirectangular => "hequ",
            Self::Primitive => "prim",
            Self::Fisheye => "fish",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(ProjectionKind, Other);

/// The projection information box (`prji` inside `proj`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ProjectionInformationBox {
    version: u8,
    flags: u32,
    projection_kind: ProjectionKind,
    trailing: Vec<u8>,
}

impl ProjectionInformationBox {
    /// A version-0 box naming `projection_kind`.
    #[must_use]
    pub fn new(projection_kind: ProjectionKind) -> Self {
        Self {
            version: 0,
            flags: 0,
            projection_kind,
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

    /// `projection_kind`.
    #[must_use]
    pub const fn projection_kind(&self) -> ProjectionKind {
        self.projection_kind
    }

    /// Bytes after the kind, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ProjectionInformationBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        let (version, flags, word, trailing) = full_word(body, "prji body")?;
        Ok(Self {
            version,
            flags,
            projection_kind: ProjectionKind::from_fourcc(word),
            trailing: trailing.to_vec(),
        })
    }
}

impl Serialize for ProjectionInformationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + WORD_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        write_full_word(
            buf,
            (self.version, self.flags),
            self.projection_kind.fourcc(),
            &self.trailing,
            "ProjectionInformationBox",
        )
    }
}

/// The rectilinear projection box (`rect` inside `proj`): no fields are
/// defined, bytes after the version and flags are kept as read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RectilinearProjectionBox {
    version: u8,
    flags: u32,
    trailing: Vec<u8>,
}

impl RectilinearProjectionBox {
    /// A version-0 box with no fields.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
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

    /// Bytes after the version and flags, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for RectilinearProjectionBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        let (version, flags) = full_box_fields(body, "rect body")?;
        Ok(Self {
            version,
            flags,
            trailing: body[FULLBOX_EXTRA_SIZE..].to_vec(),
        })
    }
}

impl Serialize for RectilinearProjectionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "RectilinearProjectionBox")?;
        write_full_box_fields(buf, self.version, self.flags, "rect.flags")?;
        buf[FULLBOX_EXTRA_SIZE..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

child_enum! {
    /// One child of a projection box, in wire order.
    ProjectionChild {
        Must(RequiredBoxTypesBox) = MUST, "must";
        Information(ProjectionInformationBox) = PRJI, "prji";
        Rectilinear(RectilinearProjectionBox) = RECT, "rect";
    }
}

child_container! {
    /// The projection box (`proj` inside `vexu`).
    ProjectionBox of ProjectionChild, "ProjectionBox"
}

impl ProjectionBox {
    /// The `prji` projection information, when present and well formed.
    #[must_use]
    pub fn information(&self) -> Option<&ProjectionInformationBox> {
        self.children.iter().find_map(|child| match child {
            ProjectionChild::Information(b) => Some(b),
            _ => None,
        })
    }

    /// The `rect` rectilinear projection, when present and well formed.
    #[must_use]
    pub fn rectilinear(&self) -> Option<&RectilinearProjectionBox> {
        self.children.iter().find_map(|child| match child {
            ProjectionChild::Rectilinear(b) => Some(b),
            _ => None,
        })
    }
}

/// The horizontal field of view box (`hfov`), a visual sample entry extension
/// parallel to `vexu`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct HorizontalFieldOfViewBox {
    field_of_view: u32,
    trailing: Vec<u8>,
}

impl HorizontalFieldOfViewBox {
    /// A box with a field of view of `field_of_view` thousandths of a degree.
    #[must_use]
    pub fn new(field_of_view: u32) -> Self {
        Self {
            field_of_view,
            trailing: Vec::new(),
        }
    }

    /// The typed form of a sample entry child, when it is an `hfov`.
    pub fn from_child(child: &OpaqueBox) -> Option<Result<Self>> {
        (child.box_type == HFOV && plain_header(child)).then(|| Self::parse(&child.data))
    }

    /// `field_of_view`, in thousandths of a degree (104000 is 104 degrees).
    #[must_use]
    pub const fn field_of_view(&self) -> u32 {
        self.field_of_view
    }

    /// Bytes after the field of view, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for HorizontalFieldOfViewBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        need_in(body, WORD_LEN, "hfov body")?;
        Ok(Self {
            field_of_view: Reader::at(body, 0).u32("field_of_view")?,
            trailing: body[WORD_LEN..].to_vec(),
        })
    }
}

impl Serialize for HorizontalFieldOfViewBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        WORD_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "HorizontalFieldOfViewBox")?;
        buf[..WORD_LEN].copy_from_slice(&self.field_of_view.to_be_bytes());
        buf[WORD_LEN..need].copy_from_slice(&self.trailing);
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

    const BLIN_63123: [u8; 8] = [0, 0, 0, 0, 0, 0, 0xF6, 0x93];

    fn round_trips<T>(bytes: &[u8]) -> T
    where
        T: for<'a> Parse<'a, Error = Error>
            + Serialize<Error = Error>
            + PartialEq
            + core::fmt::Debug,
    {
        let parsed = T::parse(bytes).unwrap();
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
        assert_eq!(T::parse(&parsed.try_to_bytes().unwrap()).unwrap(), parsed);
        parsed
    }

    #[test]
    fn baseline_reads_micrometres_and_round_trips() {
        let blin = round_trips::<StereoCameraSystemBaselineBox>(&BLIN_63123);
        assert_eq!(blin.baseline_value(), 63_123);
        assert_eq!((blin.version(), blin.flags()), (0, 0));
        assert_eq!(
            StereoCameraSystemBaselineBox::new(63_123)
                .try_to_bytes()
                .unwrap(),
            BLIN_63123
        );
        let kept = round_trips::<StereoCameraSystemBaselineBox>(&[1, 0, 0, 7, 0, 0, 0, 5, 9, 9]);
        assert_eq!(
            (kept.version(), kept.flags(), kept.trailing()),
            (1, 7, &[9, 9][..])
        );
    }

    #[test]
    fn short_baseline_and_adjustment_are_rejected() {
        assert!(StereoCameraSystemBaselineBox::parse(&BLIN_63123[..7]).is_err());
        assert!(StereoCameraSystemBaselineBox::parse(&[0, 0, 0]).is_err());
        assert!(StereoComfortDisparityAdjustmentBox::parse(&[0, 0, 0, 0, 0, 0, 1]).is_err());
        assert!(RectilinearProjectionBox::parse(&[0, 0, 0]).is_err());
        assert!(ProjectionInformationBox::parse(&[0, 0, 0, 0, b'r', b'e', b'c']).is_err());
        assert!(HorizontalFieldOfViewBox::parse(&[0, 1, 2]).is_err());
        let blin = StereoCameraSystemBaselineBox::new(1);
        assert!(blin.serialize_into(&mut [0u8; 7]).is_err());
        assert!(
            HorizontalFieldOfViewBox::new(1)
                .serialize_into(&mut [0u8; 3])
                .is_err()
        );
    }

    #[test]
    fn disparity_adjustment_is_signed_and_range_checked() {
        let negative = [0, 0, 0, 0, 0xFF, 0xFF, 0xD8, 0xF0];
        let dadj = round_trips::<StereoComfortDisparityAdjustmentBox>(&negative);
        assert_eq!(dadj.disparity_adjustment(), -10_000);
        assert!(dadj.in_range());
        let over =
            round_trips::<StereoComfortDisparityAdjustmentBox>(&[0, 0, 0, 0, 0, 0, 0x27, 0x11]);
        assert_eq!(over.disparity_adjustment(), 10_001);
        assert!(!over.in_range());
        let zero = StereoComfortDisparityAdjustmentBox::new(0);
        assert_eq!(zero.try_to_bytes().unwrap(), vec![0; 8]);
        assert_eq!(
            StereoComfortDisparityAdjustmentBox::new(i32::MIN).disparity_adjustment(),
            i32::MIN
        );
    }

    #[test]
    fn every_projection_kind_maps_and_round_trips() {
        for (code, kind, label) in [
            (*b"rect", ProjectionKind::Rectilinear, "rect"),
            (*b"equi", ProjectionKind::Equirectangular, "equi"),
            (*b"hequ", ProjectionKind::HalfEquirectangular, "hequ"),
            (*b"prim", ProjectionKind::Primitive, "prim"),
            (*b"fish", ProjectionKind::Fisheye, "fish"),
        ] {
            assert_eq!(ProjectionKind::from_fourcc(code), kind);
            assert_eq!(kind.fourcc(), code);
            assert_eq!(kind.to_string(), label);
            let mut bytes = vec![0, 0, 0, 0];
            bytes.extend_from_slice(&code);
            let prji = round_trips::<ProjectionInformationBox>(&bytes);
            assert_eq!(prji.projection_kind(), kind);
            assert_eq!(
                ProjectionInformationBox::new(kind).try_to_bytes().unwrap(),
                bytes
            );
        }
        let other = ProjectionKind::from_fourcc(*b"abcd");
        assert_eq!(other, ProjectionKind::Other(0x6162_6364));
        assert_eq!(other.fourcc(), *b"abcd");
        assert_eq!(other.to_string(), "other(0x61626364)");
    }

    #[test]
    fn rectilinear_has_no_fields_and_keeps_extra_bytes() {
        let empty = round_trips::<RectilinearProjectionBox>(&[0, 0, 0, 0]);
        assert_eq!(empty, RectilinearProjectionBox::new());
        let extra = round_trips::<RectilinearProjectionBox>(&[2, 0, 0, 1, 7]);
        assert_eq!(
            (extra.version(), extra.flags(), extra.trailing()),
            (2, 1, &[7][..])
        );
    }

    #[test]
    fn horizontal_field_of_view_reads_thousandths_of_a_degree() {
        let bytes = 104_000u32.to_be_bytes();
        let hfov = round_trips::<HorizontalFieldOfViewBox>(&bytes);
        assert_eq!(hfov.field_of_view(), 104_000);
        let child = OpaqueBox {
            box_type: HFOV,
            data: [bytes.as_slice(), &[1]].concat(),
            to_end: false,
            largesize: false,
        };
        let typed = HorizontalFieldOfViewBox::from_child(&child)
            .unwrap()
            .unwrap();
        assert_eq!(typed.trailing(), &[1]);
        assert_eq!(typed.try_to_bytes().unwrap(), child.data);
        let other = OpaqueBox {
            box_type: *b"free",
            ..child.clone()
        };
        assert!(HorizontalFieldOfViewBox::from_child(&other).is_none());
        let sized_to_end = OpaqueBox {
            to_end: true,
            ..child
        };
        assert!(HorizontalFieldOfViewBox::from_child(&sized_to_end).is_none());
    }

    /// Built from Table 1 and the syntax blocks of the 1.0 specification:
    /// `vexu{must[eyes, proj], eyes{must[stri], stri, hero, cams{blin}, cmfy{dadj}},
    /// proj{must[prji], prji(rect), rect}, free}`.
    fn full_hierarchy() -> Vec<u8> {
        let must_top = boxed(
            b"must",
            &[0, 0, 0, 0, b'e', b'y', b'e', b's', b'p', b'r', b'o', b'j'],
        );
        let must_eyes = boxed(b"must", &[0, 0, 0, 0, b's', b't', b'r', b'i']);
        let stri = boxed(b"stri", &[0, 0, 0, 0, 0b0000_0011]);
        let hero = boxed(b"hero", &[0, 0, 0, 0, 1]);
        let cams = boxed(b"cams", &boxed(b"blin", &BLIN_63123));
        let cmfy = boxed(
            b"cmfy",
            &boxed(b"dadj", &[0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0x38]),
        );
        let eyes = boxed(b"eyes", &[must_eyes, stri, hero, cams, cmfy].concat());
        let must_proj = boxed(b"must", &[0, 0, 0, 0, b'p', b'r', b'j', b'i']);
        let prji = boxed(b"prji", &[0, 0, 0, 0, b'r', b'e', b'c', b't']);
        let rect = boxed(b"rect", &[0, 0, 0, 0]);
        let proj = boxed(b"proj", &[must_proj, prji, rect].concat());
        let free = boxed(b"free", &[0, 0]);
        [must_top, eyes, proj, free].concat()
    }

    #[test]
    fn the_full_hierarchy_is_typed_and_round_trips() {
        let body = full_hierarchy();
        let vexu = round_trips::<VideoExtendedUsageBox>(&body);
        assert!(vexu.unrecognised_required_types().is_empty());
        let eyes = vexu.stereo_view().unwrap();
        assert_eq!(eyes.baseline().unwrap().baseline_value(), 63_123);
        assert_eq!(
            eyes.camera_system()
                .unwrap()
                .baseline()
                .unwrap()
                .baseline_value(),
            63_123
        );
        assert_eq!(
            eyes.comfort()
                .unwrap()
                .disparity_adjustment()
                .unwrap()
                .disparity_adjustment(),
            -200
        );
        assert_eq!(eyes.hero().unwrap().hero_eye(), HeroEye::Left);
        let proj = vexu.projection().unwrap();
        assert_eq!(
            proj.information().unwrap().projection_kind(),
            ProjectionKind::Rectilinear
        );
        assert!(proj.rectilinear().is_some());
        assert_eq!(proj.required().unwrap().required_box_types(), &[*b"prji"]);
        let names: Vec<_> = vexu.children().iter().map(|c| c.name()).collect();
        assert_eq!(names, ["must", "eyes", "proj", "other"]);
    }

    #[test]
    fn a_projection_that_does_not_parse_stays_verbatim() {
        let broken = boxed(b"proj", &boxed(b"prji", &[0, 0, 0, 0, b'r']));
        let vexu = VideoExtendedUsageBox::parse(&broken).unwrap();
        let proj = vexu.projection().unwrap();
        assert!(proj.information().is_none());
        assert_eq!(proj.children()[0].name(), "other");
        assert_eq!(vexu.try_to_bytes().unwrap(), broken);
    }

    #[test]
    fn a_broken_camera_system_stays_verbatim() {
        let cams = boxed(b"cams", &boxed(b"blin", &[0, 0, 0]));
        let eyes = boxed(b"eyes", &cams);
        let vexu = VideoExtendedUsageBox::parse(&eyes).unwrap();
        let view = vexu.stereo_view().unwrap();
        assert!(view.baseline().is_none());
        assert!(view.camera_system().unwrap().baseline().is_none());
        assert_eq!(vexu.try_to_bytes().unwrap(), eyes);
        let tail = [cams.as_slice(), &[1, 2, 3]].concat();
        let eyes = boxed(b"eyes", &tail);
        let vexu = VideoExtendedUsageBox::parse(&eyes).unwrap();
        assert_eq!(vexu.stereo_view().unwrap().trailing(), &[1, 2, 3]);
        assert_eq!(vexu.try_to_bytes().unwrap(), eyes);
    }

    #[test]
    fn blin_directly_in_eyes_is_typed() {
        let eyes = boxed(b"eyes", &boxed(b"blin", &BLIN_63123));
        let vexu = VideoExtendedUsageBox::parse(&eyes).unwrap();
        let view = vexu.stereo_view().unwrap();
        assert!(view.camera_system().is_none());
        assert_eq!(view.baseline().unwrap().baseline_value(), 63_123);
        assert_eq!(vexu.try_to_bytes().unwrap(), eyes);
    }

    #[test]
    fn built_boxes_parse_back_equal() {
        let vexu = VideoExtendedUsageBox::new(vec![
            VideoExtendedUsageChild::Eyes(StereoViewBox::new(vec![
                StereoViewChild::Stri(StereoViewInformationBox::new(true, true, false, false)),
                StereoViewChild::Cams(StereoCameraSystemBox::new(vec![
                    StereoCameraSystemChild::Baseline(StereoCameraSystemBaselineBox::new(65_000)),
                ])),
                StereoViewChild::Cmfy(StereoComfortBox::new(vec![
                    StereoComfortChild::DisparityAdjustment(
                        StereoComfortDisparityAdjustmentBox::new(-150),
                    ),
                ])),
            ])),
            VideoExtendedUsageChild::Proj(ProjectionBox::new(vec![ProjectionChild::Information(
                ProjectionInformationBox::new(ProjectionKind::Equirectangular),
            )])),
        ]);
        let bytes = vexu.try_to_bytes().unwrap();
        assert_eq!(VideoExtendedUsageBox::parse(&bytes).unwrap(), vexu);
        assert!(vexu.serialize_into(&mut vec![0; bytes.len() - 1]).is_err());
    }
}
