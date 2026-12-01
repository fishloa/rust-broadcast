//! Google Spherical Video V2 boxes: `st3d`, `sv3d`, `svhd`, `proj`, `prhd`,
//! `equi`, `cbmp` and `mshp`.
//!
//! Source: `private/specs-verified/google/isobmff/spherical-video-v2.md`
//! (Spherical Video V2 RFC, "Metadata Format / MP4 (ISOBMFF)"): the
//! Stereoscopic 3D Video Box, Spherical Video Box, Spherical Video Header,
//! Projection Box, Projection Header Box, Cubemap, Equirectangular and Mesh
//! Projection Boxes. `st3d` and `sv3d` are children of any visual sample entry.
//!
//! The RFC lets a box grow fields at its end without a version change and
//! tells parsers to ignore extra bytes, so every box keeps the bytes after its
//! last field as read. The Mesh Projection Box's body after
//! `encoding_four_cc` is the (possibly deflate-compressed) `mesh` box run; it
//! is carried verbatim, not decoded into vertices.

use alloc::vec::Vec;
use broadcast_core::wire::Reader;

use broadcast_core::len::need_out;
use broadcast_core::wire::read_u32;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{
    OpaqueBox, capture_children, full_box_body, put, take_c_string_terminated, typed_child,
    write_c_string_terminated,
};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, parse_box, write_box_header,
    write_full_box_header,
};
use crate::error::{Error, Result};

/// `st3d`, the Stereoscopic 3D Video Box.
pub const ST3D: [u8; BOX_TYPE_SIZE] = *b"st3d";
/// `sv3d`, the Spherical Video Box.
pub const SV3D: [u8; BOX_TYPE_SIZE] = *b"sv3d";
/// `svhd`, the Spherical Video Header.
pub const SVHD: [u8; BOX_TYPE_SIZE] = *b"svhd";
/// `proj`, the Projection Box.
pub const PROJ: [u8; BOX_TYPE_SIZE] = *b"proj";
/// `prhd`, the Projection Header Box.
pub const PRHD: [u8; BOX_TYPE_SIZE] = *b"prhd";
/// `equi`, the Equirectangular Projection Box.
pub const EQUI: [u8; BOX_TYPE_SIZE] = *b"equi";
/// `cbmp`, the Cubemap Projection Box.
pub const CBMP: [u8; BOX_TYPE_SIZE] = *b"cbmp";
/// `mshp`, the Mesh Projection Box.
pub const MSHP: [u8; BOX_TYPE_SIZE] = *b"mshp";

/// `encoding_four_cc` for an uncompressed mesh: `'raw '`.
const MESH_RAW: u32 = u32::from_be_bytes(*b"raw ");
/// `encoding_four_cc` for raw deflate: `'dfl8'`.
const MESH_DEFLATE: u32 = u32::from_be_bytes(*b"dfl8");

const STEREO_MONO: u8 = 0;
const STEREO_TOP_BOTTOM: u8 = 1;
const STEREO_LEFT_RIGHT: u8 = 2;
const STEREO_CUSTOM: u8 = 3;
const STEREO_RIGHT_LEFT: u8 = 4;
const CUBEMAP_GRID_3X2: u32 = 0;
const I32_LEN: usize = core::mem::size_of::<i32>();
const U32_LEN: usize = core::mem::size_of::<u32>();
/// `prhd` carries three 32-bit poses.
const PRHD_FIELDS_LEN: usize = 3 * I32_LEN;
/// `pose_roll_degrees` follows yaw and pitch.
const PRHD_ROLL_OFFSET: usize = 2 * I32_LEN;
/// `equi` carries four 32-bit bounds.
const EQUI_FIELDS_LEN: usize = 4 * U32_LEN;
/// `cbmp` carries `layout` and `padding`.
const CBMP_FIELDS_LEN: usize = 2 * U32_LEN;
/// `mshp` carries `crc` and `encoding_four_cc` before its payload.
const MSHP_FIELDS_LEN: usize = 2 * U32_LEN;

/// `stereo_mode`, the stereo frame layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum StereoMode {
    /// 0: a single monoscopic view.
    Monoscopic,
    /// 1: left eye on the top half, right eye on the bottom half.
    TopBottom,
    /// 2: left eye on the left half, right eye on the right half.
    LeftRight,
    /// 3: an application-dependent layout (for example one mesh per eye).
    StereoCustom,
    /// 4: right eye on the left half, left eye on the right half.
    RightLeft,
    /// A value the RFC reserves, carried as read.
    Reserved(u8),
}

impl StereoMode {
    /// The mode a `stereo_mode` value names.
    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match code {
            STEREO_MONO => Self::Monoscopic,
            STEREO_TOP_BOTTOM => Self::TopBottom,
            STEREO_LEFT_RIGHT => Self::LeftRight,
            STEREO_CUSTOM => Self::StereoCustom,
            STEREO_RIGHT_LEFT => Self::RightLeft,
            other => Self::Reserved(other),
        }
    }

    /// The `stereo_mode` value.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Monoscopic => STEREO_MONO,
            Self::TopBottom => STEREO_TOP_BOTTOM,
            Self::LeftRight => STEREO_LEFT_RIGHT,
            Self::StereoCustom => STEREO_CUSTOM,
            Self::RightLeft => STEREO_RIGHT_LEFT,
            Self::Reserved(code) => code,
        }
    }

    /// The RFC's name for the mode.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Monoscopic => "Monoscopic",
            Self::TopBottom => "Stereoscopic Top-Bottom",
            Self::LeftRight => "Stereoscopic Left-Right",
            Self::StereoCustom => "Stereoscopic Stereo-Custom",
            Self::RightLeft => "Stereoscopic Right-Left",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(StereoMode, Reserved);

/// `layout`, the cube face arrangement of a Cubemap Projection Box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CubemapLayout {
    /// 0: three columns by two rows (right, left, up / down, front, back).
    Grid3x2,
    /// A value the RFC reserves, carried as read.
    Reserved(u32),
}

impl CubemapLayout {
    /// The layout a `layout` value names.
    #[must_use]
    pub const fn from_code(code: u32) -> Self {
        match code {
            CUBEMAP_GRID_3X2 => Self::Grid3x2,
            other => Self::Reserved(other),
        }
    }

    /// The `layout` value.
    #[must_use]
    pub const fn code(self) -> u32 {
        match self {
            Self::Grid3x2 => CUBEMAP_GRID_3X2,
            Self::Reserved(code) => code,
        }
    }

    /// The layout's name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Grid3x2 => "3x2 grid",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(CubemapLayout, Reserved);

/// `encoding_four_cc`, how a Mesh Projection Box's payload is coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum MeshEncoding {
    /// `'raw '`: no compression.
    Raw,
    /// `'dfl8'`: raw deflate (RFC 1951) without zlib or gzip framing.
    Deflate,
    /// Another four-CC, carried as read.
    Other(u32),
}

impl MeshEncoding {
    /// The encoding a four-CC value names.
    #[must_use]
    pub const fn from_code(code: u32) -> Self {
        match code {
            MESH_RAW => Self::Raw,
            MESH_DEFLATE => Self::Deflate,
            other => Self::Other(other),
        }
    }

    /// The four-CC value.
    #[must_use]
    pub const fn code(self) -> u32 {
        match self {
            Self::Raw => MESH_RAW,
            Self::Deflate => MESH_DEFLATE,
            Self::Other(code) => code,
        }
    }

    /// The four-CC's name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Raw => "raw ",
            Self::Deflate => "dfl8",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(MeshEncoding, Other);

/// The version, flags and bytes after the last field every full box here keeps.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
struct FullBoxTail {
    version: u8,
    flags: u32,
    trailing: Vec<u8>,
}

fn full_len(fields: usize, tail: &FullBoxTail) -> usize {
    box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + fields + tail.trailing.len())
}

fn start_full(
    buf: &mut [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    need: usize,
    tail: &FullBoxTail,
) -> Result<usize> {
    need_out(buf, need, "box")?;
    write_full_box_header(buf, fourcc, need, tail.version, tail.flags, false)
}

/// Split a full box of type `fourcc` into its tail (version, flags, bytes past
/// `fields`) and the `fields`-byte field run.
fn split_full<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    fields: usize,
    what: &'static str,
) -> Result<(FullBoxTail, &'a [u8])> {
    let (version, flags, body) = full_box_body(bytes, fourcc, what)?;
    broadcast_core::len::need_in(body, fields, what)?;
    Ok((
        FullBoxTail {
            version,
            flags,
            trailing: body[fields..].to_vec(),
        },
        &body[..fields],
    ))
}

/// `st3d`, the Stereoscopic 3D Video Box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Stereoscopic3dBox {
    tail: FullBoxTail,
    stereo_mode: StereoMode,
}

impl Stereoscopic3dBox {
    /// A version 0 box with `stereo_mode`.
    #[must_use]
    pub fn new(stereo_mode: StereoMode) -> Self {
        Self {
            tail: FullBoxTail::default(),
            stereo_mode,
        }
    }

    /// The full box `version`.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.tail.version
    }

    /// The full box `flags`.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.tail.flags
    }

    /// `stereo_mode`.
    #[must_use]
    pub const fn stereo_mode(&self) -> StereoMode {
        self.stereo_mode
    }

    /// Bytes after `stereo_mode`, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.tail.trailing
    }
}

impl<'a> Parse<'a> for Stereoscopic3dBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (tail, fields) = split_full(bytes, &ST3D, 1, "st3d")?;
        Ok(Self {
            tail,
            stereo_mode: StereoMode::from_code(fields[0]),
        })
    }
}

impl Serialize for Stereoscopic3dBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        full_len(1, &self.tail)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut c = start_full(buf, &ST3D, need, &self.tail)?;
        put(buf, &mut c, &[self.stereo_mode.code()]);
        put(buf, &mut c, &self.tail.trailing);
        Ok(c)
    }
}

/// `svhd`, the Spherical Video Header.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SphericalVideoHeaderBox {
    tail: FullBoxTail,
    metadata_source: Vec<u8>,
    terminated: bool,
}

impl SphericalVideoHeaderBox {
    /// A version 0 header naming the tool that wrote the metadata.
    #[must_use]
    pub fn new(metadata_source: &[u8]) -> Self {
        Self {
            tail: FullBoxTail::default(),
            metadata_source: metadata_source.to_vec(),
            terminated: true,
        }
    }

    /// The full box `version`.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.tail.version
    }

    /// The full box `flags`.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.tail.flags
    }

    /// `metadata_source`, without its terminator.
    #[must_use]
    pub fn metadata_source(&self) -> &[u8] {
        &self.metadata_source
    }

    /// Whether a NUL ended `metadata_source` on the wire.
    #[must_use]
    pub const fn terminated(&self) -> bool {
        self.terminated
    }

    /// Bytes after the string, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.tail.trailing
    }
}

impl<'a> Parse<'a> for SphericalVideoHeaderBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, body) = full_box_body(bytes, &SVHD, "svhd")?;
        let mut c = 0usize;
        let (metadata_source, terminated) = take_c_string_terminated(body, &mut c, "svhd")?;
        Ok(Self {
            tail: FullBoxTail {
                version,
                flags,
                trailing: body[c..].to_vec(),
            },
            metadata_source,
            terminated,
        })
    }
}

impl Serialize for SphericalVideoHeaderBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        full_len(
            self.metadata_source.len() + usize::from(self.terminated),
            &self.tail,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut c = start_full(buf, &SVHD, need, &self.tail)?;
        c += write_c_string_terminated(buf, c, &self.metadata_source, self.terminated)?;
        put(buf, &mut c, &self.tail.trailing);
        Ok(c)
    }
}

/// `prhd`, the Projection Header Box: the pose as 16.16 fixed-point degrees.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ProjectionHeaderBox {
    tail: FullBoxTail,
    pose_yaw_degrees: i32,
    pose_pitch_degrees: i32,
    pose_roll_degrees: i32,
}

impl ProjectionHeaderBox {
    /// A version 0 header with the three 16.16 fixed-point poses.
    #[must_use]
    pub fn new(pose_yaw_degrees: i32, pose_pitch_degrees: i32, pose_roll_degrees: i32) -> Self {
        Self {
            tail: FullBoxTail::default(),
            pose_yaw_degrees,
            pose_pitch_degrees,
            pose_roll_degrees,
        }
    }

    /// The full box `version`.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.tail.version
    }

    /// The full box `flags`.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.tail.flags
    }

    /// `pose_yaw_degrees`, 16.16 fixed point.
    #[must_use]
    pub const fn pose_yaw_degrees(&self) -> i32 {
        self.pose_yaw_degrees
    }

    /// `pose_pitch_degrees`, 16.16 fixed point.
    #[must_use]
    pub const fn pose_pitch_degrees(&self) -> i32 {
        self.pose_pitch_degrees
    }

    /// `pose_roll_degrees`, 16.16 fixed point.
    #[must_use]
    pub const fn pose_roll_degrees(&self) -> i32 {
        self.pose_roll_degrees
    }

    /// Bytes after the poses, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.tail.trailing
    }
}

impl<'a> Parse<'a> for ProjectionHeaderBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (tail, f) = split_full(bytes, &PRHD, PRHD_FIELDS_LEN, "prhd")?;
        Ok(Self {
            tail,
            pose_yaw_degrees: Reader::at(f, 0).i32("i32 field")?,
            pose_pitch_degrees: Reader::at(f, I32_LEN).i32("i32 field")?,
            pose_roll_degrees: Reader::at(f, PRHD_ROLL_OFFSET).i32("i32 field")?,
        })
    }
}

impl Serialize for ProjectionHeaderBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        full_len(PRHD_FIELDS_LEN, &self.tail)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut c = start_full(buf, &PRHD, need, &self.tail)?;
        for pose in [
            self.pose_yaw_degrees,
            self.pose_pitch_degrees,
            self.pose_roll_degrees,
        ] {
            put(buf, &mut c, &pose.to_be_bytes());
        }
        put(buf, &mut c, &self.tail.trailing);
        Ok(c)
    }
}

/// `equi`, the Equirectangular Projection Box: the cropped share of each edge
/// as 0.32 fixed point.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EquirectangularProjectionBox {
    tail: FullBoxTail,
    projection_bounds_top: u32,
    projection_bounds_bottom: u32,
    projection_bounds_left: u32,
    projection_bounds_right: u32,
}

impl EquirectangularProjectionBox {
    /// A version 0 box with the four bounds (top, bottom, left, right).
    #[must_use]
    pub fn new(top: u32, bottom: u32, left: u32, right: u32) -> Self {
        Self {
            tail: FullBoxTail::default(),
            projection_bounds_top: top,
            projection_bounds_bottom: bottom,
            projection_bounds_left: left,
            projection_bounds_right: right,
        }
    }

    /// The full box `version`.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.tail.version
    }

    /// The full box `flags`.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.tail.flags
    }

    /// `projection_bounds_top`.
    #[must_use]
    pub const fn projection_bounds_top(&self) -> u32 {
        self.projection_bounds_top
    }

    /// `projection_bounds_bottom`.
    #[must_use]
    pub const fn projection_bounds_bottom(&self) -> u32 {
        self.projection_bounds_bottom
    }

    /// `projection_bounds_left`.
    #[must_use]
    pub const fn projection_bounds_left(&self) -> u32 {
        self.projection_bounds_left
    }

    /// `projection_bounds_right`.
    #[must_use]
    pub const fn projection_bounds_right(&self) -> u32 {
        self.projection_bounds_right
    }

    /// Bytes after the bounds, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.tail.trailing
    }
}

impl<'a> Parse<'a> for EquirectangularProjectionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (tail, f) = split_full(bytes, &EQUI, EQUI_FIELDS_LEN, "equi")?;
        let mut c = 0usize;
        Ok(Self {
            tail,
            projection_bounds_top: read_u32(f, &mut c, "equi")?,
            projection_bounds_bottom: read_u32(f, &mut c, "equi")?,
            projection_bounds_left: read_u32(f, &mut c, "equi")?,
            projection_bounds_right: read_u32(f, &mut c, "equi")?,
        })
    }
}

impl Serialize for EquirectangularProjectionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        full_len(EQUI_FIELDS_LEN, &self.tail)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut c = start_full(buf, &EQUI, need, &self.tail)?;
        for bound in [
            self.projection_bounds_top,
            self.projection_bounds_bottom,
            self.projection_bounds_left,
            self.projection_bounds_right,
        ] {
            put(buf, &mut c, &bound.to_be_bytes());
        }
        put(buf, &mut c, &self.tail.trailing);
        Ok(c)
    }
}

/// `cbmp`, the Cubemap Projection Box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CubemapProjectionBox {
    tail: FullBoxTail,
    layout: CubemapLayout,
    padding: u32,
}

impl CubemapProjectionBox {
    /// A version 0 box with `layout` and `padding` pixels per face edge.
    #[must_use]
    pub fn new(layout: CubemapLayout, padding: u32) -> Self {
        Self {
            tail: FullBoxTail::default(),
            layout,
            padding,
        }
    }

    /// The full box `version`.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.tail.version
    }

    /// The full box `flags`.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.tail.flags
    }

    /// `layout`.
    #[must_use]
    pub const fn layout(&self) -> CubemapLayout {
        self.layout
    }

    /// `padding`, in pixels from the edge of each face.
    #[must_use]
    pub const fn padding(&self) -> u32 {
        self.padding
    }

    /// Bytes after `padding`, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.tail.trailing
    }
}

impl<'a> Parse<'a> for CubemapProjectionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (tail, f) = split_full(bytes, &CBMP, CBMP_FIELDS_LEN, "cbmp")?;
        let mut c = 0usize;
        Ok(Self {
            tail,
            layout: CubemapLayout::from_code(read_u32(f, &mut c, "cbmp")?),
            padding: read_u32(f, &mut c, "cbmp")?,
        })
    }
}

impl Serialize for CubemapProjectionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        full_len(CBMP_FIELDS_LEN, &self.tail)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut c = start_full(buf, &CBMP, need, &self.tail)?;
        put(buf, &mut c, &self.layout.code().to_be_bytes());
        put(buf, &mut c, &self.padding.to_be_bytes());
        put(buf, &mut c, &self.tail.trailing);
        Ok(c)
    }
}

/// `mshp`, the Mesh Projection Box: `crc`, `encoding_four_cc` and the coded
/// mesh payload, carried verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MeshProjectionBox {
    version: u8,
    flags: u32,
    crc: u32,
    encoding: MeshEncoding,
    payload: Vec<u8>,
}

impl MeshProjectionBox {
    /// A version 0 box carrying `payload` coded as `encoding`.
    #[must_use]
    pub fn new(crc: u32, encoding: MeshEncoding, payload: Vec<u8>) -> Self {
        Self {
            version: 0,
            flags: 0,
            crc,
            encoding,
            payload,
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

    /// `crc`, the CRC32 of every byte after it.
    #[must_use]
    pub const fn crc(&self) -> u32 {
        self.crc
    }

    /// `encoding_four_cc`.
    #[must_use]
    pub const fn encoding(&self) -> MeshEncoding {
        self.encoding
    }

    /// The coded `mesh` boxes and any further boxes, as read.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }
}

impl<'a> Parse<'a> for MeshProjectionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (tail, f) = split_full(bytes, &MSHP, MSHP_FIELDS_LEN, "mshp")?;
        let mut c = 0usize;
        Ok(Self {
            version: tail.version,
            flags: tail.flags,
            crc: read_u32(f, &mut c, "mshp")?,
            encoding: MeshEncoding::from_code(read_u32(f, &mut c, "mshp")?),
            payload: tail.trailing,
        })
    }
}

impl Serialize for MeshProjectionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + MSHP_FIELDS_LEN + self.payload.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "MeshProjectionBox")?;
        let mut c = write_full_box_header(buf, &MSHP, need, self.version, self.flags, false)?;
        put(buf, &mut c, &self.crc.to_be_bytes());
        put(buf, &mut c, &self.encoding.code().to_be_bytes());
        put(buf, &mut c, &self.payload);
        Ok(c)
    }
}

/// One child of a Projection Box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ProjectionChild {
    /// `prhd`.
    Header(ProjectionHeaderBox),
    /// `equi`.
    Equirectangular(EquirectangularProjectionBox),
    /// `cbmp`.
    Cubemap(CubemapProjectionBox),
    /// `mshp`.
    Mesh(MeshProjectionBox),
    /// Any other box, or one of the above that did not parse, kept as read.
    Other(OpaqueBox),
}

impl ProjectionChild {
    /// The child's kind.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Header(_) => "prhd",
            Self::Equirectangular(_) => "equi",
            Self::Cubemap(_) => "cbmp",
            Self::Mesh(_) => "mshp",
            Self::Other(_) => "other",
        }
    }

    fn from_opaque(child: OpaqueBox) -> Self {
        let typed = match child.box_type {
            PRHD => typed_child(&child).map(Self::Header),
            EQUI => typed_child(&child).map(Self::Equirectangular),
            CBMP => typed_child(&child).map(Self::Cubemap),
            MSHP => typed_child(&child).map(Self::Mesh),
            _ => None,
        };
        typed.unwrap_or(Self::Other(child))
    }
}

broadcast_core::impl_spec_display!(ProjectionChild);

impl Serialize for ProjectionChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Header(b) => b.serialized_len(),
            Self::Equirectangular(b) => b.serialized_len(),
            Self::Cubemap(b) => b.serialized_len(),
            Self::Mesh(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Header(b) => b.serialize_into(buf),
            Self::Equirectangular(b) => b.serialize_into(buf),
            Self::Cubemap(b) => b.serialize_into(buf),
            Self::Mesh(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

/// The projection data a Projection Box declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProjectionData<'a> {
    /// `equi`.
    Equirectangular(&'a EquirectangularProjectionBox),
    /// `cbmp`.
    Cubemap(&'a CubemapProjectionBox),
    /// `mshp`.
    Mesh(&'a MeshProjectionBox),
}

impl ProjectionData<'_> {
    /// The projection's box type.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Equirectangular(_) => "equi",
            Self::Cubemap(_) => "cbmp",
            Self::Mesh(_) => "mshp",
        }
    }
}

broadcast_core::impl_spec_display!(ProjectionData<'_>);

/// A container's children and the bytes after the last complete one.
fn read_children<T>(body: &[u8], map: impl Fn(OpaqueBox) -> T) -> (Vec<T>, Vec<u8>) {
    let (boxes, trailing) = capture_children(body).into_parts();
    (boxes.into_iter().map(map).collect(), trailing)
}

fn children_len<T: Serialize>(children: &[T], trailing: &[u8]) -> usize {
    children.iter().map(T::serialized_len).sum::<usize>() + trailing.len()
}

fn write_container<T: Serialize<Error = Error>>(
    buf: &mut [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    need: usize,
    children: &[T],
    trailing: &[u8],
) -> Result<usize> {
    need_out(buf, need, "box")?;
    let mut c = write_box_header(buf, fourcc, need)?;
    for child in children {
        c += child.serialize_into(&mut buf[c..])?;
    }
    put(buf, &mut c, trailing);
    Ok(c)
}

fn container_body<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    what: &'static str,
) -> Result<&'a [u8]> {
    let item = parse_box(bytes)?.0;
    if item.four_cc() != *fourcc {
        return Err(Error::UnexpectedBox { expected: what });
    }
    Ok(item.body)
}

/// `proj`, the Projection Box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ProjectionBox {
    children: Vec<ProjectionChild>,
    trailing: Vec<u8>,
}

impl ProjectionBox {
    /// A box holding `children` in order.
    #[must_use]
    pub fn new(children: Vec<ProjectionChild>) -> Self {
        Self {
            children,
            trailing: Vec::new(),
        }
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[ProjectionChild] {
        &self.children
    }

    /// Bytes after the last complete child, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The `prhd` child.
    #[must_use]
    pub fn header(&self) -> Option<&ProjectionHeaderBox> {
        self.children.iter().find_map(|c| match c {
            ProjectionChild::Header(h) => Some(h),
            _ => None,
        })
    }

    /// The first projection data child.
    #[must_use]
    pub fn data(&self) -> Option<ProjectionData<'_>> {
        self.children.iter().find_map(|c| match c {
            ProjectionChild::Equirectangular(b) => Some(ProjectionData::Equirectangular(b)),
            ProjectionChild::Cubemap(b) => Some(ProjectionData::Cubemap(b)),
            ProjectionChild::Mesh(b) => Some(ProjectionData::Mesh(b)),
            _ => None,
        })
    }
}

impl<'a> Parse<'a> for ProjectionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = container_body(bytes, &PROJ, "proj")?;
        let (children, trailing) = read_children(body, ProjectionChild::from_opaque);
        Ok(Self { children, trailing })
    }
}

impl Serialize for ProjectionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + children_len(&self.children, &self.trailing))
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        write_container(
            buf,
            &PROJ,
            self.serialized_len(),
            &self.children,
            &self.trailing,
        )
    }
}

/// One child of a Spherical Video Box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SphericalChild {
    /// `svhd`.
    Header(SphericalVideoHeaderBox),
    /// `proj`.
    Projection(ProjectionBox),
    /// Any other box, or one of the above that did not parse, kept as read.
    Other(OpaqueBox),
}

impl SphericalChild {
    /// The child's kind.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Header(_) => "svhd",
            Self::Projection(_) => "proj",
            Self::Other(_) => "other",
        }
    }

    fn from_opaque(child: OpaqueBox) -> Self {
        let typed = match child.box_type {
            SVHD => typed_child(&child).map(Self::Header),
            PROJ => typed_child(&child).map(Self::Projection),
            _ => None,
        };
        typed.unwrap_or(Self::Other(child))
    }
}

broadcast_core::impl_spec_display!(SphericalChild);

impl Serialize for SphericalChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Header(b) => b.serialized_len(),
            Self::Projection(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Header(b) => b.serialize_into(buf),
            Self::Projection(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

/// `sv3d`, the Spherical Video Box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SphericalVideoBox {
    children: Vec<SphericalChild>,
    trailing: Vec<u8>,
}

impl SphericalVideoBox {
    /// A box holding `children` in order.
    #[must_use]
    pub fn new(children: Vec<SphericalChild>) -> Self {
        Self {
            children,
            trailing: Vec::new(),
        }
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[SphericalChild] {
        &self.children
    }

    /// Bytes after the last complete child, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The `svhd` child.
    #[must_use]
    pub fn header(&self) -> Option<&SphericalVideoHeaderBox> {
        self.children.iter().find_map(|c| match c {
            SphericalChild::Header(h) => Some(h),
            _ => None,
        })
    }

    /// The `proj` child.
    #[must_use]
    pub fn projection(&self) -> Option<&ProjectionBox> {
        self.children.iter().find_map(|c| match c {
            SphericalChild::Projection(p) => Some(p),
            _ => None,
        })
    }
}

impl<'a> Parse<'a> for SphericalVideoBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = container_body(bytes, &SV3D, "sv3d")?;
        let (children, trailing) = read_children(body, SphericalChild::from_opaque);
        Ok(Self { children, trailing })
    }
}

impl Serialize for SphericalVideoBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + children_len(&self.children, &self.trailing))
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        write_container(
            buf,
            &SV3D,
            self.serialized_len(),
            &self.children,
            &self.trailing,
        )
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
    fn a_built_sv3d_round_trips() {
        let sv3d = SphericalVideoBox::new(alloc::vec![
            SphericalChild::Header(SphericalVideoHeaderBox::new(b"tool")),
            SphericalChild::Projection(ProjectionBox::new(alloc::vec![
                ProjectionChild::Header(ProjectionHeaderBox::new(90 << 16, -(30 << 16), 0)),
                ProjectionChild::Cubemap(CubemapProjectionBox::new(CubemapLayout::Grid3x2, 4)),
            ])),
        ]);
        let bytes = bytes_of(&sv3d);
        assert_eq!(&bytes[4..8], b"sv3d");
        let parsed = SphericalVideoBox::parse(&bytes).unwrap();
        assert_eq!(parsed, sv3d);
        let proj = parsed.projection().unwrap();
        assert_eq!(proj.header().unwrap().pose_pitch_degrees(), -(30 << 16));
        assert!(matches!(proj.data(), Some(ProjectionData::Cubemap(c)) if c.padding() == 4));
    }

    #[test]
    fn extra_bytes_after_fields_are_kept() {
        let bytes = [
            0, 0, 0, 15, b's', b't', b'3', b'd', 0, 0, 0, 0, 7, 0xAB, 0xCD,
        ];
        let st3d = Stereoscopic3dBox::parse(&bytes).unwrap();
        assert_eq!(st3d.stereo_mode(), StereoMode::Reserved(7));
        assert_eq!(st3d.trailing(), &[0xAB, 0xCD]);
        assert_eq!(bytes_of(&st3d), bytes);
        assert_eq!(st3d.stereo_mode().to_string(), "reserved(0x07)");
    }

    #[test]
    fn a_mesh_payload_is_carried_verbatim() {
        let mshp = MeshProjectionBox::new(0x1234_5678, MeshEncoding::Deflate, alloc::vec![1, 2, 3]);
        let bytes = bytes_of(&mshp);
        assert_eq!(&bytes[16..20], b"dfl8");
        assert_eq!(MeshProjectionBox::parse(&bytes).unwrap(), mshp);
    }

    #[test]
    fn a_short_child_is_kept_opaque() {
        let mut bytes = bytes_of(&ProjectionBox::new(alloc::vec![ProjectionChild::Header(
            ProjectionHeaderBox::new(0, 0, 0)
        )]));
        bytes[11] = 12;
        bytes.truncate(20);
        bytes[3] = 20;
        let proj = ProjectionBox::parse(&bytes).unwrap();
        assert!(matches!(proj.children(), [ProjectionChild::Other(_)]));
        assert_eq!(bytes_of(&proj), bytes);
    }
}
