//! The JP2 file format boxes — Rec. ITU-T T.800 (06/2019) | ISO/IEC
//! 15444-1:2019, Annex I.
//!
//! The JPEG 2000 Signature box `jP\040\040` (I.5.1), the JP2 Header superbox
//! `jp2h` (I.5.3) with the Image Header `ihdr`, Bits Per Component `bpcc`,
//! Colour Specification `colr`, Palette `pclr`, Component Mapping `cmap`,
//! Channel Definition `cdef` and Resolution `res\040` (`resc`/`resd`) boxes,
//! the Contiguous Codestream box `jp2c` (I.5.4), and the UUID Info superbox
//! `uinf` with its UUID List `ulst` (I.7.3). [`Jp2File`] reads a whole JP2
//! file into those boxes.
//!
//! Source: `private/specs/mp4-registered/jpeg2000/itu_t_t800_2019_ed6_15444-1.pdf`.
//!
//! The codestream (Annex A) is carried as its bytes. Every reserved value,
//! unknown box and trailing byte is carried as read, and a child that would
//! not write back to its own bytes stays opaque, so a rewritten file is
//! byte-identical.

use alloc::vec::Vec;

use broadcast_core::len::{fit_u16, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, capture_children, put, same_bytes, typed_child};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, UUID_TYPE_SIZE, box_len, parse_box, write_box_header,
};
use crate::error::{Error, Result};

/// `jP\040\040`, the JPEG 2000 Signature box (I.5.1).
pub const JP_SIGNATURE: [u8; BOX_TYPE_SIZE] = *b"jP  ";
/// `jp2h`, the JP2 Header box (I.5.3).
pub const JP2H: [u8; BOX_TYPE_SIZE] = *b"jp2h";
/// `ihdr`, the Image Header box (I.5.3.1).
pub const IHDR: [u8; BOX_TYPE_SIZE] = *b"ihdr";
/// `bpcc`, the Bits Per Component box (I.5.3.2).
pub const BPCC: [u8; BOX_TYPE_SIZE] = *b"bpcc";
/// `colr`, the Colour Specification box (I.5.3.3).
pub const COLR: [u8; BOX_TYPE_SIZE] = *b"colr";
/// `pclr`, the Palette box (I.5.3.4).
pub const PCLR: [u8; BOX_TYPE_SIZE] = *b"pclr";
/// `cmap`, the Component Mapping box (I.5.3.5).
pub const CMAP: [u8; BOX_TYPE_SIZE] = *b"cmap";
/// `cdef`, the Channel Definition box (I.5.3.6).
pub const CDEF: [u8; BOX_TYPE_SIZE] = *b"cdef";
/// `res\040`, the Resolution box (I.5.3.7).
pub const RES: [u8; BOX_TYPE_SIZE] = *b"res ";
/// `resc`, the Capture Resolution box (I.5.3.7.1).
pub const RESC: [u8; BOX_TYPE_SIZE] = *b"resc";
/// `resd`, the Default Display Resolution box (I.5.3.7.2).
pub const RESD: [u8; BOX_TYPE_SIZE] = *b"resd";
/// `jp2c`, the Contiguous Codestream box (I.5.4).
pub const JP2C: [u8; BOX_TYPE_SIZE] = *b"jp2c";
/// `uinf`, the UUID Info box (I.7.3).
pub const UINF: [u8; BOX_TYPE_SIZE] = *b"uinf";
/// `ulst`, the UUID List box (I.7.3.1).
pub const ULST: [u8; BOX_TYPE_SIZE] = *b"ulst";
/// `url\040`, the Data Entry URL box (I.7.3.2).
const URL: [u8; BOX_TYPE_SIZE] = *b"url ";
/// `ftyp`, the File Type box (I.5.2).
const FTYP: [u8; BOX_TYPE_SIZE] = *b"ftyp";
/// The contents of the signature box: `<CR><LF><0x87><LF>` (I.5.1).
pub const SIGNATURE: [u8; BOX_TYPE_SIZE] = [0x0D, 0x0A, 0x87, 0x0A];

const U8_LEN: usize = 1;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
const U64_LEN: usize = core::mem::size_of::<u64>();
/// `ihdr`: HEIGHT, WIDTH, NC, BPC, C, UnkC, IPR.
const IHDR_LEN: usize = U32_LEN + U32_LEN + U16_LEN + U8_LEN + U8_LEN + U8_LEN + U8_LEN;
/// `colr`: METH, PREC, APPROX.
const COLR_HEAD_LEN: usize = U8_LEN + U8_LEN + U8_LEN;
/// One `cmap` channel: CMP, MTYP, PCOL.
const CMAP_ENTRY_LEN: usize = U16_LEN + U8_LEN + U8_LEN;
/// One `cdef` description: Cn, Typ, Asoc.
const CDEF_ENTRY_LEN: usize = U16_LEN + U16_LEN + U16_LEN;
/// `resc`/`resd`: four `u16` and two `i8`.
const RESOLUTION_U16_FIELDS: usize = 4;
const RESOLUTION_LEN: usize = U16_LEN * RESOLUTION_U16_FIELDS + U8_LEN + U8_LEN;
/// `pclr`'s NE and NPC.
const PCLR_HEAD_LEN: usize = U16_LEN + U8_LEN;
/// The sign bit of a bit-depth byte (tables I.6, I.8, I.13).
const SIGN_BIT: u8 = 0x80;
/// The low seven bits: depth minus one.
const DEPTH_MASK: u8 = 0x7F;
/// The BPC value that says the components vary (table I.6).
const BPC_VARIES: u8 = 0xFF;
/// The widest palette value: 38 bits, five bytes.
const PALETTE_VALUE_MAX_LEN: usize = 5;
const BITS_PER_BYTE: usize = 8;
const METH_ENUMERATED: u8 = 1;
const METH_RESTRICTED_ICC: u8 = 2;
const ENUM_SRGB: u32 = 16;
const ENUM_GREYSCALE: u32 = 17;
const ENUM_SYCC: u32 = 18;
const MTYP_DIRECT: u8 = 0;
const MTYP_PALETTE: u8 = 1;
const TYP_COLOUR: u16 = 0;
const TYP_OPACITY: u16 = 1;
const TYP_PREMULTIPLIED: u16 = 2;
const TYP_UNSPECIFIED: u16 = u16::MAX;

fn body_of<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    what: &'static str,
) -> Result<&'a [u8]> {
    let item = parse_box(bytes)?.0;
    if item.four_cc() != *fourcc || item.to_end() {
        return Err(Error::InvalidInput(what));
    }
    Ok(item.body)
}

fn emit(
    buf: &mut [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    need: usize,
    body: impl FnOnce(&mut [u8], &mut usize) -> Result<()>,
) -> Result<usize> {
    need_out(buf, need, "box")?;
    let mut cursor = write_box_header(buf, fourcc, need)?;
    body(buf, &mut cursor)?;
    Ok(cursor)
}

fn boxes_len<T: Serialize<Error = Error>>(boxes: &[T]) -> usize {
    boxes.iter().map(Serialize::serialized_len).sum()
}

fn write_boxes<T: Serialize<Error = Error>>(
    buf: &mut [u8],
    cursor: &mut usize,
    boxes: &[T],
) -> Result<()> {
    for b in boxes {
        *cursor += b.serialize_into(&mut buf[*cursor..])?;
    }
    Ok(())
}

/// A bit-depth byte (tables I.6, I.8, I.13): a sign bit over the depth minus
/// one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ComponentPrecision(u8);

impl ComponentPrecision {
    /// Build one from its wire byte.
    #[must_use]
    pub const fn from_byte(value: u8) -> Self {
        Self(value)
    }

    /// Build one from a sign and a bit depth (1 to 38); `None` out of range.
    #[must_use]
    pub fn new(signed: bool, bit_depth: u8) -> Option<Self> {
        let minus_one = bit_depth.checked_sub(1).filter(|d| *d <= DEPTH_MASK)?;
        Some(Self(minus_one | if signed { SIGN_BIT } else { 0 }))
    }

    /// The wire byte.
    #[must_use]
    pub const fn byte(self) -> u8 {
        self.0
    }

    /// Whether the values are signed.
    #[must_use]
    pub const fn signed(self) -> bool {
        self.0 & SIGN_BIT != 0
    }

    /// The bit depth, sign bit included.
    #[must_use]
    pub const fn bit_depth(self) -> u8 {
        (self.0 & DEPTH_MASK) + 1
    }
}

// ---------------------------------------------------------------------------
// ihdr — I.5.3.1
// ---------------------------------------------------------------------------

/// `ihdr`, the Image Header box (I.5.3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ImageHeaderBox {
    height: u32,
    width: u32,
    components: u16,
    bits_per_component: u8,
    compression: u8,
    colourspace_unknown: u8,
    intellectual_property: u8,
    trailing: Vec<u8>,
}

impl ImageHeaderBox {
    /// The compression type the format defines (`C`, I.5.3.1).
    pub const COMPRESSION_JPEG2000: u8 = 7;

    /// Build one with JPEG 2000 compression and a known colourspace.
    #[must_use]
    pub fn new(
        height: u32,
        width: u32,
        components: u16,
        precision: Option<ComponentPrecision>,
    ) -> Self {
        Self {
            height,
            width,
            components,
            bits_per_component: precision.map_or(BPC_VARIES, ComponentPrecision::byte),
            compression: Self::COMPRESSION_JPEG2000,
            colourspace_unknown: 0,
            intellectual_property: 0,
            trailing: Vec::new(),
        }
    }

    /// `HEIGHT`.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// `WIDTH`.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// `NC`.
    #[must_use]
    pub const fn components(&self) -> u16 {
        self.components
    }

    /// `BPC` as read.
    #[must_use]
    pub const fn bits_per_component(&self) -> u8 {
        self.bits_per_component
    }

    /// The common precision, or `None` when `BPC` is 255 and a `bpcc` box
    /// gives each component's.
    #[must_use]
    pub const fn precision(&self) -> Option<ComponentPrecision> {
        if self.bits_per_component == BPC_VARIES {
            None
        } else {
            Some(ComponentPrecision(self.bits_per_component))
        }
    }

    /// `C`.
    #[must_use]
    pub const fn compression(&self) -> u8 {
        self.compression
    }

    /// `UnkC`: 1 when the colourspace is not known.
    #[must_use]
    pub const fn colourspace_unknown(&self) -> u8 {
        self.colourspace_unknown
    }

    /// `IPR`: 1 when the file has an IPR box.
    #[must_use]
    pub const fn intellectual_property(&self) -> u8 {
        self.intellectual_property
    }

    /// Bytes past the fixed fields, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ImageHeaderBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "ihdr";
        let body = body_of(bytes, &IHDR, what)?;
        let mut r = Reader::at(body, 0usize);
        let head = r.bytes(IHDR_LEN, what)?;
        let mut at = 0usize;
        let height = Reader::at(head, at).u32(what)?;
        at += U32_LEN;
        let width = Reader::at(head, at).u32(what)?;
        at += U32_LEN;
        let components = Reader::at(head, at).u16(what)?;
        at += U16_LEN;
        let tail = &head[at..];
        Ok(Self {
            height,
            width,
            components,
            bits_per_component: tail[0],
            compression: tail[1],
            colourspace_unknown: tail[U16_LEN],
            intellectual_property: tail[U16_LEN + 1],
            trailing: body[r.position()..].to_vec(),
        })
    }
}

impl Serialize for ImageHeaderBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + IHDR_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &IHDR, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &self.height.to_be_bytes());
            put(buf, cursor, &self.width.to_be_bytes());
            put(buf, cursor, &self.components.to_be_bytes());
            put(
                buf,
                cursor,
                &[
                    self.bits_per_component,
                    self.compression,
                    self.colourspace_unknown,
                    self.intellectual_property,
                ],
            );
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// bpcc — I.5.3.2
// ---------------------------------------------------------------------------

/// `bpcc`, the Bits Per Component box (I.5.3.2): one precision per
/// component, in codestream order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct BitsPerComponentBox {
    precisions: Vec<ComponentPrecision>,
}

impl BitsPerComponentBox {
    /// Build one.
    #[must_use]
    pub fn new(precisions: Vec<ComponentPrecision>) -> Self {
        Self { precisions }
    }

    /// `BPCi`, in component order.
    #[must_use]
    pub fn precisions(&self) -> &[ComponentPrecision] {
        &self.precisions
    }
}

impl<'a> Parse<'a> for BitsPerComponentBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = body_of(bytes, &BPCC, "bpcc")?;
        Ok(Self {
            precisions: body.iter().map(|b| ComponentPrecision(*b)).collect(),
        })
    }
}

impl Serialize for BitsPerComponentBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.precisions.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &BPCC, self.serialized_len(), |buf, cursor| {
            for p in &self.precisions {
                put(buf, cursor, &[p.0]);
            }
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// colr — I.5.3.3
// ---------------------------------------------------------------------------

/// An enumerated colourspace, `EnumCS` (table I.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum EnumeratedColourspace {
    /// `16`: sRGB.
    Srgb,
    /// `17`: greyscale with the sRGB non-linearity.
    Greyscale,
    /// `18`: sYCC.
    Sycc,
    /// A value table I.10 reserves.
    Reserved(u32),
}

impl EnumeratedColourspace {
    /// The colourspace a wire value names.
    #[must_use]
    pub const fn from_value(value: u32) -> Self {
        match value {
            ENUM_SRGB => Self::Srgb,
            ENUM_GREYSCALE => Self::Greyscale,
            ENUM_SYCC => Self::Sycc,
            other => Self::Reserved(other),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u32 {
        match self {
            Self::Srgb => ENUM_SRGB,
            Self::Greyscale => ENUM_GREYSCALE,
            Self::Sycc => ENUM_SYCC,
            Self::Reserved(v) => v,
        }
    }

    /// The table I.10 name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Srgb => "sRGB",
            Self::Greyscale => "greyscale",
            Self::Sycc => "sYCC",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(EnumeratedColourspace);

/// What a Colour Specification box specifies, by `METH` (table I.9).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ColourMethod {
    /// `METH = 1`: an enumerated colourspace.
    Enumerated(EnumeratedColourspace),
    /// `METH = 2`: a restricted ICC profile.
    RestrictedIcc(Vec<u8>),
    /// A reserved `METH`, with the fields that follow `APPROX` as read.
    Reserved {
        /// `METH`.
        method: u8,
        /// The rest of the box.
        data: Vec<u8>,
    },
}

impl ColourMethod {
    /// The table I.9 method.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Enumerated(_) => "enumerated colourspace",
            Self::RestrictedIcc(_) => "restricted ICC profile",
            Self::Reserved { .. } => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(ColourMethod);

/// `colr` in a JP2 Header box: the JP2 Colour Specification box (I.5.3.3),
/// whose layout differs from the ISO base media `colr`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Jp2ColourBox {
    method: ColourMethod,
    precedence: i8,
    approximation: u8,
    trailing: Vec<u8>,
}

impl Jp2ColourBox {
    /// Build one with zero precedence and approximation.
    #[must_use]
    pub fn new(method: ColourMethod) -> Self {
        Self {
            method,
            precedence: 0,
            approximation: 0,
            trailing: Vec::new(),
        }
    }

    /// The method and its data.
    #[must_use]
    pub const fn method(&self) -> &ColourMethod {
        &self.method
    }

    /// `PREC`.
    #[must_use]
    pub const fn precedence(&self) -> i8 {
        self.precedence
    }

    /// `APPROX`.
    #[must_use]
    pub const fn approximation(&self) -> u8 {
        self.approximation
    }

    /// Bytes after `EnumCS`, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn method_len(&self) -> usize {
        match &self.method {
            ColourMethod::Enumerated(_) => U32_LEN,
            ColourMethod::RestrictedIcc(p) => p.len(),
            ColourMethod::Reserved { data, .. } => data.len(),
        }
    }
}

impl<'a> Parse<'a> for Jp2ColourBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "colr";
        let body = body_of(bytes, &COLR, what)?;
        let mut r = Reader::at(body, 0usize);
        let head = r.bytes(COLR_HEAD_LEN, what)?;
        let rest = &body[r.position()..];
        let (method, trailing) = match head[0] {
            METH_ENUMERATED => (
                ColourMethod::Enumerated(EnumeratedColourspace::from_value(
                    Reader::at(rest, 0).u32(what)?,
                )),
                rest[U32_LEN..].to_vec(),
            ),
            METH_RESTRICTED_ICC => (ColourMethod::RestrictedIcc(rest.to_vec()), Vec::new()),
            method => (
                ColourMethod::Reserved {
                    method,
                    data: rest.to_vec(),
                },
                Vec::new(),
            ),
        };
        Ok(Self {
            method,
            precedence: i8::from_be_bytes([head[1]]),
            approximation: head[U16_LEN],
            trailing,
        })
    }
}

impl Serialize for Jp2ColourBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + COLR_HEAD_LEN + self.method_len() + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &COLR, self.serialized_len(), |buf, cursor| {
            let meth = match &self.method {
                ColourMethod::Enumerated(_) => METH_ENUMERATED,
                ColourMethod::RestrictedIcc(_) => METH_RESTRICTED_ICC,
                ColourMethod::Reserved { method, .. } => *method,
            };
            put(
                buf,
                cursor,
                &[meth, self.precedence.to_be_bytes()[0], self.approximation],
            );
            match &self.method {
                ColourMethod::Enumerated(cs) => put(buf, cursor, &cs.value().to_be_bytes()),
                ColourMethod::RestrictedIcc(p) => put(buf, cursor, p),
                ColourMethod::Reserved { data, .. } => put(buf, cursor, data),
            }
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// pclr — I.5.3.4
// ---------------------------------------------------------------------------

/// `pclr`, the Palette box (I.5.3.4).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PaletteBox {
    depths: Vec<ComponentPrecision>,
    entries: Vec<Vec<u64>>,
    trailing: Vec<u8>,
}

fn value_len(precision: ComponentPrecision) -> usize {
    usize::from(precision.bit_depth()).div_ceil(BITS_PER_BYTE)
}

impl PaletteBox {
    /// Build one: a bit depth per column and one row of column values per
    /// entry.
    #[must_use]
    pub fn new(depths: Vec<ComponentPrecision>, entries: Vec<Vec<u64>>) -> Self {
        Self {
            depths,
            entries,
            trailing: Vec::new(),
        }
    }

    /// `Bi`, one per palette column.
    #[must_use]
    pub fn depths(&self) -> &[ComponentPrecision] {
        &self.depths
    }

    /// `Cji`: one row per entry, one value per column.
    #[must_use]
    pub fn entries(&self) -> &[Vec<u64>] {
        &self.entries
    }

    /// Bytes past the table, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn row_len(&self) -> usize {
        self.depths.iter().map(|d| value_len(*d)).sum()
    }
}

impl<'a> Parse<'a> for PaletteBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "pclr";
        let body = body_of(bytes, &PCLR, what)?;
        let entry_count = usize::from(Reader::at(body, 0).u16(what)?);
        let mut r = Reader::at(body, U16_LEN);
        let columns = usize::from(r.u8(what)?);
        let depths: Vec<ComponentPrecision> = r
            .bytes(columns, what)?
            .iter()
            .map(|b| ComponentPrecision(*b))
            .collect();
        if depths.iter().any(|d| value_len(*d) > PALETTE_VALUE_MAX_LEN) {
            return Err(Error::InvalidInput("pclr column wider than 38 bits"));
        }
        let row_len: usize = depths.iter().map(|d| value_len(*d)).sum();
        let table = r.bytes(entry_count.saturating_mul(row_len), what)?;
        let entries = (0..entry_count)
            .map(|row| {
                let mut at = row * row_len;
                depths
                    .iter()
                    .map(|d| {
                        let n = value_len(*d);
                        let v = table[at..at + n]
                            .iter()
                            .fold(0u64, |acc, b| (acc << u8::BITS) | u64::from(*b));
                        at += n;
                        v
                    })
                    .collect()
            })
            .collect();
        Ok(Self {
            depths,
            entries,
            trailing: body[r.position()..].to_vec(),
        })
    }
}

impl Serialize for PaletteBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + PCLR_HEAD_LEN
                + self.depths.len()
                + self.entries.len() * self.row_len()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &PCLR, self.serialized_len(), |buf, cursor| {
            put(
                buf,
                cursor,
                &fit_u16(self.entries.len(), "NE")?.to_be_bytes(),
            );
            put(
                buf,
                cursor,
                &[broadcast_core::len::fit_u8(self.depths.len(), "NPC")?],
            );
            for d in &self.depths {
                put(buf, cursor, &[d.0]);
            }
            for row in &self.entries {
                if row.len() != self.depths.len() {
                    return Err(Error::InvalidInput("pclr row is not NPC values"));
                }
                for (value, depth) in row.iter().zip(&self.depths) {
                    let n = value_len(*depth);
                    let bits = u32::try_from(n * BITS_PER_BYTE)
                        .map_err(|_| Error::InvalidInput("pclr"))?;
                    broadcast_core::len::fit_bits(*value, bits, "Cji")?;
                    put(buf, cursor, &value.to_be_bytes()[U64_LEN - n..]);
                }
            }
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// cmap — I.5.3.5
// ---------------------------------------------------------------------------

/// `MTYPi` (table I.14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum MappingType {
    /// `0`: the channel is a codestream component.
    Direct,
    /// `1`: the channel is a palette column applied to a component.
    Palette,
    /// A reserved value.
    Reserved(u8),
}

impl MappingType {
    /// The type a wire value names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value {
            MTYP_DIRECT => Self::Direct,
            MTYP_PALETTE => Self::Palette,
            other => Self::Reserved(other),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::Direct => MTYP_DIRECT,
            Self::Palette => MTYP_PALETTE,
            Self::Reserved(v) => v,
        }
    }

    /// The table I.14 meaning.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Direct => "direct use",
            Self::Palette => "palette mapping",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(MappingType, Reserved);

/// One channel of a `cmap` box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ComponentMapping {
    /// `CMPi`: the codestream component.
    pub component: u16,
    /// `MTYPi`.
    pub mapping_type: MappingType,
    /// `PCOLi`: the palette column.
    pub palette_column: u8,
}

impl ComponentMapping {
    /// Build one.
    #[must_use]
    pub const fn new(component: u16, mapping_type: MappingType, palette_column: u8) -> Self {
        Self {
            component,
            mapping_type,
            palette_column,
        }
    }
}

/// `cmap`, the Component Mapping box (I.5.3.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ComponentMappingBox {
    channels: Vec<ComponentMapping>,
    trailing: Vec<u8>,
}

impl ComponentMappingBox {
    /// Build one.
    #[must_use]
    pub fn new(channels: Vec<ComponentMapping>) -> Self {
        Self {
            channels,
            trailing: Vec::new(),
        }
    }

    /// The channels, in channel order.
    #[must_use]
    pub fn channels(&self) -> &[ComponentMapping] {
        &self.channels
    }

    /// Bytes that do not fill a whole channel, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ComponentMappingBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = body_of(bytes, &CMAP, "cmap")?;
        let chunks = body.chunks_exact(CMAP_ENTRY_LEN);
        let trailing = chunks.remainder().to_vec();
        Ok(Self {
            channels: chunks
                .map(|c| {
                    Ok(ComponentMapping {
                        component: Reader::new(c).u16("cmap component")?,
                        mapping_type: MappingType::from_value(c[U16_LEN]),
                        palette_column: c[U16_LEN + 1],
                    })
                })
                .collect::<Result<_>>()?,
            trailing,
        })
    }
}

impl Serialize for ComponentMappingBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.channels.len() * CMAP_ENTRY_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &CMAP, self.serialized_len(), |buf, cursor| {
            for c in &self.channels {
                put(buf, cursor, &c.component.to_be_bytes());
                put(buf, cursor, &[c.mapping_type.value(), c.palette_column]);
            }
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// cdef — I.5.3.6
// ---------------------------------------------------------------------------

/// `Typi` (table I.16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ChannelType {
    /// `0`: colour image data.
    Colour,
    /// `1`: opacity.
    Opacity,
    /// `2`: premultiplied opacity.
    PremultipliedOpacity,
    /// `2^16 - 1`: not specified.
    Unspecified,
    /// A reserved value.
    Reserved(u16),
}

impl ChannelType {
    /// The type a wire value names.
    #[must_use]
    pub const fn from_value(value: u16) -> Self {
        match value {
            TYP_COLOUR => Self::Colour,
            TYP_OPACITY => Self::Opacity,
            TYP_PREMULTIPLIED => Self::PremultipliedOpacity,
            TYP_UNSPECIFIED => Self::Unspecified,
            other => Self::Reserved(other),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u16 {
        match self {
            Self::Colour => TYP_COLOUR,
            Self::Opacity => TYP_OPACITY,
            Self::PremultipliedOpacity => TYP_PREMULTIPLIED,
            Self::Unspecified => TYP_UNSPECIFIED,
            Self::Reserved(v) => v,
        }
    }

    /// The table I.16 meaning.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Colour => "colour",
            Self::Opacity => "opacity",
            Self::PremultipliedOpacity => "premultiplied opacity",
            Self::Unspecified => "unspecified",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(ChannelType);

/// One description of a `cdef` box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ChannelDefinition {
    /// `Cni`.
    pub channel: u16,
    /// `Typi`.
    pub channel_type: ChannelType,
    /// `Asoci`: 0 the whole image, 1 to 2^16-2 a colour (table I.18),
    /// 2^16-1 none.
    pub association: u16,
}

impl ChannelDefinition {
    /// Build one.
    #[must_use]
    pub const fn new(channel: u16, channel_type: ChannelType, association: u16) -> Self {
        Self {
            channel,
            channel_type,
            association,
        }
    }
}

/// `cdef`, the Channel Definition box (I.5.3.6).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ChannelDefinitionBox {
    definitions: Vec<ChannelDefinition>,
    trailing: Vec<u8>,
}

impl ChannelDefinitionBox {
    /// Build one.
    #[must_use]
    pub fn new(definitions: Vec<ChannelDefinition>) -> Self {
        Self {
            definitions,
            trailing: Vec::new(),
        }
    }

    /// The descriptions, in wire order.
    #[must_use]
    pub fn definitions(&self) -> &[ChannelDefinition] {
        &self.definitions
    }

    /// Bytes past the `N` descriptions, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ChannelDefinitionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "cdef";
        let body = body_of(bytes, &CDEF, what)?;
        let count = usize::from(Reader::at(body, 0).u16(what)?);
        let mut r = Reader::at(body, U16_LEN);
        let table = r.bytes(count.saturating_mul(CDEF_ENTRY_LEN), what)?;
        Ok(Self {
            definitions: table
                .chunks_exact(CDEF_ENTRY_LEN)
                .map(|c| {
                    let mut fields = Reader::new(c);
                    Ok(ChannelDefinition {
                        channel: fields.u16("cdef channel")?,
                        channel_type: ChannelType::from_value(fields.u16("cdef type")?),
                        association: fields.u16("cdef association")?,
                    })
                })
                .collect::<Result<_>>()?,
            trailing: body[r.position()..].to_vec(),
        })
    }
}

impl Serialize for ChannelDefinitionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + U16_LEN
                + self.definitions.len() * CDEF_ENTRY_LEN
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &CDEF, self.serialized_len(), |buf, cursor| {
            put(
                buf,
                cursor,
                &fit_u16(self.definitions.len(), "cdef N")?.to_be_bytes(),
            );
            for d in &self.definitions {
                put(buf, cursor, &d.channel.to_be_bytes());
                put(buf, cursor, &d.channel_type.value().to_be_bytes());
                put(buf, cursor, &d.association.to_be_bytes());
            }
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// res / resc / resd — I.5.3.7
// ---------------------------------------------------------------------------

/// Which grid resolution a [`GridResolutionBox`] gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ResolutionKind {
    /// `resc`: the capture grid resolution.
    Capture,
    /// `resd`: the default display grid resolution.
    DefaultDisplay,
}

impl ResolutionKind {
    /// The box type.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Capture => RESC,
            Self::DefaultDisplay => RESD,
        }
    }

    /// The box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Capture => "resc",
            Self::DefaultDisplay => "resd",
        }
    }
}

broadcast_core::impl_spec_display!(ResolutionKind);

/// `resc` (I.5.3.7.1) or `resd` (I.5.3.7.2): a vertical and horizontal grid
/// resolution in grid points per metre, each `N / D * 10^E`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GridResolutionBox {
    kind: ResolutionKind,
    vertical_numerator: u16,
    vertical_denominator: u16,
    horizontal_numerator: u16,
    horizontal_denominator: u16,
    vertical_exponent: i8,
    horizontal_exponent: i8,
    trailing: Vec<u8>,
}

impl GridResolutionBox {
    /// Build one from `(N, D, E)` for each direction.
    #[must_use]
    pub fn new(kind: ResolutionKind, vertical: (u16, u16, i8), horizontal: (u16, u16, i8)) -> Self {
        Self {
            kind,
            vertical_numerator: vertical.0,
            vertical_denominator: vertical.1,
            vertical_exponent: vertical.2,
            horizontal_numerator: horizontal.0,
            horizontal_denominator: horizontal.1,
            horizontal_exponent: horizontal.2,
            trailing: Vec::new(),
        }
    }

    /// Capture or default display.
    #[must_use]
    pub const fn kind(&self) -> ResolutionKind {
        self.kind
    }

    /// The vertical `(N, D, E)`.
    #[must_use]
    pub const fn vertical(&self) -> (u16, u16, i8) {
        (
            self.vertical_numerator,
            self.vertical_denominator,
            self.vertical_exponent,
        )
    }

    /// The horizontal `(N, D, E)`.
    #[must_use]
    pub const fn horizontal(&self) -> (u16, u16, i8) {
        (
            self.horizontal_numerator,
            self.horizontal_denominator,
            self.horizontal_exponent,
        )
    }

    /// Bytes past the six fields, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for GridResolutionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "resc/resd";
        let item = parse_box(bytes)?.0;
        let kind = match &item.four_cc() {
            b"resc" => ResolutionKind::Capture,
            b"resd" => ResolutionKind::DefaultDisplay,
            _ => return Err(Error::InvalidInput(what)),
        };
        let body = item.body;
        let mut r = Reader::at(body, 0usize);
        let f = r.bytes(RESOLUTION_LEN, what)?;
        let mut fields = Reader::new(f);
        let (vn, vd, hn, hd) = (
            fields.u16(what)?,
            fields.u16(what)?,
            fields.u16(what)?,
            fields.u16(what)?,
        );
        let exponents = &f[U16_LEN * RESOLUTION_U16_FIELDS..];
        Ok(Self {
            kind,
            vertical_numerator: vn,
            vertical_denominator: vd,
            horizontal_numerator: hn,
            horizontal_denominator: hd,
            vertical_exponent: i8::from_be_bytes([exponents[0]]),
            horizontal_exponent: i8::from_be_bytes([exponents[1]]),
            trailing: body[r.position()..].to_vec(),
        })
    }
}

impl Serialize for GridResolutionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + RESOLUTION_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(
            buf,
            &self.kind.fourcc(),
            self.serialized_len(),
            |buf, cursor| {
                for v in [
                    self.vertical_numerator,
                    self.vertical_denominator,
                    self.horizontal_numerator,
                    self.horizontal_denominator,
                ] {
                    put(buf, cursor, &v.to_be_bytes());
                }
                put(
                    buf,
                    cursor,
                    &[
                        self.vertical_exponent.to_be_bytes()[0],
                        self.horizontal_exponent.to_be_bytes()[0],
                    ],
                );
                put(buf, cursor, &self.trailing);
                Ok(())
            },
        )
    }
}

/// One child of a `res\040` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ResolutionChild {
    /// `resc` or `resd`.
    Grid(GridResolutionBox),
    /// Any other box, kept as read.
    Other(OpaqueBox),
}

impl ResolutionChild {
    /// The child's kind.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Grid(g) => g.kind.name(),
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(ResolutionChild);

impl Serialize for ResolutionChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Grid(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Grid(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

/// `res\040`, the Resolution superbox (I.5.3.7).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ResolutionBox {
    children: Vec<ResolutionChild>,
    trailing: Vec<u8>,
}

impl ResolutionBox {
    /// Build one.
    #[must_use]
    pub fn new(children: Vec<ResolutionChild>) -> Self {
        Self {
            children,
            trailing: Vec::new(),
        }
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[ResolutionChild] {
        &self.children
    }

    /// The first grid resolution of the given kind.
    #[must_use]
    pub fn grid(&self, kind: ResolutionKind) -> Option<&GridResolutionBox> {
        self.children.iter().find_map(|c| match c {
            ResolutionChild::Grid(g) if g.kind == kind => Some(g),
            _ => None,
        })
    }

    /// Bytes after the children that are not a complete box.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ResolutionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = body_of(bytes, &RES, "res ")?;
        let (boxes, trailing) = capture_children(body).into_parts();
        let children = boxes
            .into_iter()
            .map(|child| match child.box_type {
                RESC | RESD => typed_child::<GridResolutionBox>(&child)
                    .map_or(ResolutionChild::Other(child), ResolutionChild::Grid),
                _ => ResolutionChild::Other(child),
            })
            .collect();
        Ok(Self { children, trailing })
    }
}

impl Serialize for ResolutionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + boxes_len(&self.children) + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &RES, self.serialized_len(), |buf, cursor| {
            write_boxes(buf, cursor, &self.children)?;
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// jp2h — I.5.3
// ---------------------------------------------------------------------------

/// One child of a JP2 Header box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Jp2HeaderChild {
    /// `ihdr`.
    ImageHeader(ImageHeaderBox),
    /// `bpcc`.
    BitsPerComponent(BitsPerComponentBox),
    /// `colr`.
    Colour(Jp2ColourBox),
    /// `pclr`.
    Palette(PaletteBox),
    /// `cmap`.
    ComponentMapping(ComponentMappingBox),
    /// `cdef`.
    ChannelDefinition(ChannelDefinitionBox),
    /// `res\040`.
    Resolution(ResolutionBox),
    /// Any other box, kept as read.
    Other(OpaqueBox),
}

impl Jp2HeaderChild {
    /// The child's box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ImageHeader(_) => "ihdr",
            Self::BitsPerComponent(_) => "bpcc",
            Self::Colour(_) => "colr",
            Self::Palette(_) => "pclr",
            Self::ComponentMapping(_) => "cmap",
            Self::ChannelDefinition(_) => "cdef",
            Self::Resolution(_) => "res",
            Self::Other(_) => "other",
        }
    }

    fn read(child: OpaqueBox) -> Self {
        let typed = match child.box_type {
            IHDR => typed_child(&child).map(Self::ImageHeader),
            BPCC => typed_child(&child).map(Self::BitsPerComponent),
            COLR => typed_child(&child).map(Self::Colour),
            PCLR => typed_child(&child).map(Self::Palette),
            CMAP => typed_child(&child).map(Self::ComponentMapping),
            CDEF => typed_child(&child).map(Self::ChannelDefinition),
            RES => typed_child(&child).map(Self::Resolution),
            _ => None,
        };
        typed.unwrap_or(Self::Other(child))
    }
}

broadcast_core::impl_spec_display!(Jp2HeaderChild);

impl Serialize for Jp2HeaderChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::ImageHeader(b) => b.serialized_len(),
            Self::BitsPerComponent(b) => b.serialized_len(),
            Self::Colour(b) => b.serialized_len(),
            Self::Palette(b) => b.serialized_len(),
            Self::ComponentMapping(b) => b.serialized_len(),
            Self::ChannelDefinition(b) => b.serialized_len(),
            Self::Resolution(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::ImageHeader(b) => b.serialize_into(buf),
            Self::BitsPerComponent(b) => b.serialize_into(buf),
            Self::Colour(b) => b.serialize_into(buf),
            Self::Palette(b) => b.serialize_into(buf),
            Self::ComponentMapping(b) => b.serialize_into(buf),
            Self::ChannelDefinition(b) => b.serialize_into(buf),
            Self::Resolution(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

/// `jp2h`, the JP2 Header superbox (I.5.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Jp2HeaderBox {
    children: Vec<Jp2HeaderChild>,
    trailing: Vec<u8>,
}

impl Jp2HeaderBox {
    /// Build one.
    #[must_use]
    pub fn new(children: Vec<Jp2HeaderChild>) -> Self {
        Self {
            children,
            trailing: Vec::new(),
        }
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[Jp2HeaderChild] {
        &self.children
    }

    /// The image header: the first child, when it is one (I.5.3.1).
    #[must_use]
    pub fn image_header(&self) -> Option<&ImageHeaderBox> {
        match self.children.first() {
            Some(Jp2HeaderChild::ImageHeader(h)) => Some(h),
            _ => None,
        }
    }

    /// Bytes after the children that are not a complete box.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for Jp2HeaderBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = body_of(bytes, &JP2H, "jp2h")?;
        let (boxes, trailing) = capture_children(body).into_parts();
        Ok(Self {
            children: boxes.into_iter().map(Jp2HeaderChild::read).collect(),
            trailing,
        })
    }
}

impl Serialize for Jp2HeaderBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + boxes_len(&self.children) + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &JP2H, self.serialized_len(), |buf, cursor| {
            write_boxes(buf, cursor, &self.children)?;
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// jP / jp2c / ulst / uinf — I.5.1, I.5.4, I.7.3
// ---------------------------------------------------------------------------

/// `jP\040\040`, the JPEG 2000 Signature box (I.5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SignatureBox {
    contents: Vec<u8>,
}

impl SignatureBox {
    /// The signature the clause requires.
    #[must_use]
    pub fn new() -> Self {
        Self {
            contents: SIGNATURE.to_vec(),
        }
    }

    /// The contents, as read.
    #[must_use]
    pub fn contents(&self) -> &[u8] {
        &self.contents
    }

    /// Whether the contents are `0x0D0A870A`.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.contents == SIGNATURE
    }
}

impl Default for SignatureBox {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> Parse<'a> for SignatureBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Ok(Self {
            contents: body_of(bytes, &JP_SIGNATURE, "jP")?.to_vec(),
        })
    }
}

impl Serialize for SignatureBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.contents.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &JP_SIGNATURE, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &self.contents);
            Ok(())
        })
    }
}

/// `jp2c`, the Contiguous Codestream box (I.5.4): an Annex A codestream.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ContiguousCodestreamBox {
    codestream: Vec<u8>,
}

impl ContiguousCodestreamBox {
    /// Build one.
    #[must_use]
    pub fn new(codestream: Vec<u8>) -> Self {
        Self { codestream }
    }

    /// The codestream.
    #[must_use]
    pub fn codestream(&self) -> &[u8] {
        &self.codestream
    }
}

impl<'a> Parse<'a> for ContiguousCodestreamBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Ok(Self {
            codestream: body_of(bytes, &JP2C, "jp2c")?.to_vec(),
        })
    }
}

impl Serialize for ContiguousCodestreamBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.codestream.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &JP2C, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &self.codestream);
            Ok(())
        })
    }
}

/// `ulst`, the UUID List box (I.7.3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UuidListBox {
    ids: Vec<[u8; UUID_TYPE_SIZE]>,
    trailing: Vec<u8>,
}

impl UuidListBox {
    /// Build one.
    #[must_use]
    pub fn new(ids: Vec<[u8; UUID_TYPE_SIZE]>) -> Self {
        Self {
            ids,
            trailing: Vec::new(),
        }
    }

    /// The UUIDs, in wire order.
    #[must_use]
    pub fn ids(&self) -> &[[u8; UUID_TYPE_SIZE]] {
        &self.ids
    }

    /// Bytes past the `NU` UUIDs, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for UuidListBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "ulst";
        let body = body_of(bytes, &ULST, what)?;
        let count = usize::from(Reader::at(body, 0).u16(what)?);
        let mut r = Reader::at(body, U16_LEN);
        let table = r.bytes(count.saturating_mul(UUID_TYPE_SIZE), what)?;
        Ok(Self {
            ids: table
                .chunks_exact(UUID_TYPE_SIZE)
                .map(|c| {
                    let mut id = [0u8; UUID_TYPE_SIZE];
                    id.copy_from_slice(c);
                    id
                })
                .collect(),
            trailing: body[r.position()..].to_vec(),
        })
    }
}

impl Serialize for UuidListBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE + U16_LEN + self.ids.len() * UUID_TYPE_SIZE + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &ULST, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &fit_u16(self.ids.len(), "NU")?.to_be_bytes());
            for id in &self.ids {
                put(buf, cursor, id);
            }
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

/// One child of a `uinf` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UuidInfoChild {
    /// The UUID List box.
    List(UuidListBox),
    /// The Data Entry URL box (I.7.3.2), the same syntax as ISO/IEC
    /// 14496-12:2026's `url `.
    Url(crate::init_segment::DataEntryUrlBox),
    /// Any other box, kept as read.
    Other(OpaqueBox),
}

impl UuidInfoChild {
    /// The child's box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::List(_) => "ulst",
            Self::Url(_) => "url",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(UuidInfoChild);

impl Serialize for UuidInfoChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::List(b) => b.serialized_len(),
            Self::Url(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::List(b) => b.serialize_into(buf),
            Self::Url(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

/// `uinf`, the UUID Info superbox (I.7.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UuidInfoBox {
    children: Vec<UuidInfoChild>,
    trailing: Vec<u8>,
}

impl UuidInfoBox {
    /// Build one.
    #[must_use]
    pub fn new(children: Vec<UuidInfoChild>) -> Self {
        Self {
            children,
            trailing: Vec::new(),
        }
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[UuidInfoChild] {
        &self.children
    }

    /// Bytes after the children that are not a complete box.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for UuidInfoBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = body_of(bytes, &UINF, "uinf")?;
        let (boxes, trailing) = capture_children(body).into_parts();
        let children = boxes
            .into_iter()
            .map(|child| match child.box_type {
                ULST => {
                    typed_child(&child).map_or(UuidInfoChild::Other(child), UuidInfoChild::List)
                }
                URL => typed_child(&child).map_or(UuidInfoChild::Other(child), UuidInfoChild::Url),
                _ => UuidInfoChild::Other(child),
            })
            .collect();
        Ok(Self { children, trailing })
    }
}

impl Serialize for UuidInfoBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + boxes_len(&self.children) + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &UINF, self.serialized_len(), |buf, cursor| {
            write_boxes(buf, cursor, &self.children)?;
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// The file
// ---------------------------------------------------------------------------

/// One top-level box of a JP2 file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Jp2Box {
    /// `jP\040\040`.
    Signature(SignatureBox),
    /// `ftyp` (I.5.2).
    FileType(crate::segments::FileTypeBox),
    /// `jp2h`.
    Header(Jp2HeaderBox),
    /// `jp2c`.
    Codestream(ContiguousCodestreamBox),
    /// `uinf`.
    UuidInfo(UuidInfoBox),
    /// Any other box (`xml `, `uuid`, `jp2i`, a box another standard
    /// defines), kept as read.
    Other(OpaqueBox),
}

impl Jp2Box {
    /// The box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Signature(_) => "jP",
            Self::FileType(_) => "ftyp",
            Self::Header(_) => "jp2h",
            Self::Codestream(_) => "jp2c",
            Self::UuidInfo(_) => "uinf",
            Self::Other(_) => "other",
        }
    }

    fn read(child: OpaqueBox) -> Self {
        let typed = match child.box_type {
            JP_SIGNATURE => typed_child(&child).map(Self::Signature),
            FTYP => {
                let mut whole = alloc::vec![0u8; child.serialized_len()];
                child
                    .serialize_into(&mut whole)
                    .ok()
                    .and_then(|_| crate::segments::FileTypeBox::parse_box(&whole).ok())
                    .filter(|f| same_bytes(f, &whole))
                    .map(Self::FileType)
            }
            JP2H => typed_child(&child).map(Self::Header),
            JP2C => typed_child(&child).map(Self::Codestream),
            UINF => typed_child(&child).map(Self::UuidInfo),
            _ => None,
        };
        typed.unwrap_or(Self::Other(child))
    }
}

broadcast_core::impl_spec_display!(Jp2Box);

impl Serialize for Jp2Box {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Signature(b) => b.serialized_len(),
            Self::FileType(b) => b.serialized_len(),
            Self::Header(b) => b.serialized_len(),
            Self::Codestream(b) => b.serialized_len(),
            Self::UuidInfo(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Signature(b) => b.serialize_into(buf),
            Self::FileType(b) => b.serialize_into(buf),
            Self::Header(b) => b.serialize_into(buf),
            Self::Codestream(b) => b.serialize_into(buf),
            Self::UuidInfo(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

/// A whole JP2 file (Annex I): its top-level boxes in file order. A box that
/// would not write back to its own bytes (a `jp2c` running to the end of the
/// file, say) is kept opaque.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Jp2File {
    boxes: Vec<Jp2Box>,
    trailing: Vec<u8>,
}

impl Jp2File {
    /// The top-level boxes, in file order.
    #[must_use]
    pub fn boxes(&self) -> &[Jp2Box] {
        &self.boxes
    }

    /// The JP2 Header box.
    #[must_use]
    pub fn header(&self) -> Option<&Jp2HeaderBox> {
        self.boxes.iter().find_map(|b| match b {
            Jp2Box::Header(h) => Some(h),
            _ => None,
        })
    }

    /// The first Contiguous Codestream box.
    #[must_use]
    pub fn codestream(&self) -> Option<&ContiguousCodestreamBox> {
        self.boxes.iter().find_map(|b| match b {
            Jp2Box::Codestream(c) => Some(c),
            _ => None,
        })
    }

    /// Bytes after the last complete box, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for Jp2File {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (boxes, trailing) = capture_children(bytes).into_parts();
        if boxes.first().map(|b| b.box_type) != Some(JP_SIGNATURE) {
            return Err(Error::InvalidInput(
                "a JP2 file starts with its signature box",
            ));
        }
        let last = boxes.len().saturating_sub(1);
        Ok(Self {
            boxes: boxes
                .into_iter()
                .enumerate()
                .map(|(i, b)| {
                    if b.to_end && i == last {
                        Jp2Box::Other(b)
                    } else {
                        Jp2Box::read(b)
                    }
                })
                .collect(),
            trailing,
        })
    }
}

impl Serialize for Jp2File {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        boxes_len(&self.boxes) + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "Jp2File")?;
        let mut cursor = 0usize;
        write_boxes(buf, &mut cursor, &self.boxes)?;
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

impl Jp2File {
    /// A file of `boxes` in order, with nothing after the last box.
    #[must_use]
    pub fn new(boxes: Vec<Jp2Box>) -> Self {
        Self {
            boxes,
            trailing: Vec::new(),
        }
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
    fn palette_values_take_their_padded_width() {
        let depths = alloc::vec![
            ComponentPrecision::new(false, 8).unwrap(),
            ComponentPrecision::new(true, 10).unwrap(),
        ];
        let value = PaletteBox::new(
            depths,
            alloc::vec![alloc::vec![0xAB, 0x3FF], alloc::vec![1, 2]],
        );
        let bytes = bytes_of(&value);
        assert_eq!(&bytes[8..], &[0, 2, 2, 7, 0x89, 0xAB, 0x03, 0xFF, 1, 0, 2]);
        assert_eq!(PaletteBox::parse(&bytes).unwrap(), value);
    }

    #[test]
    fn a_reserved_colour_method_keeps_its_bytes() {
        let value = Jp2ColourBox::new(ColourMethod::Reserved {
            method: 3,
            data: alloc::vec![1, 2, 3],
        });
        let bytes = bytes_of(&value);
        assert_eq!(Jp2ColourBox::parse(&bytes).unwrap(), value);
        let icc = Jp2ColourBox::new(ColourMethod::RestrictedIcc(alloc::vec![9; 12]));
        assert_eq!(Jp2ColourBox::parse(&bytes_of(&icc)).unwrap(), icc);
    }

    #[test]
    fn cmap_keeps_a_partial_channel() {
        let mut bytes = bytes_of(&ComponentMappingBox::new(alloc::vec![
            ComponentMapping::new(0, MappingType::Reserved(9), 0)
        ]));
        bytes.push(0xEE);
        bytes[3] += 1;
        let parsed = ComponentMappingBox::parse(&bytes).unwrap();
        assert_eq!(parsed.trailing(), &[0xEE]);
        assert_eq!(bytes_of(&parsed), bytes);
    }

    #[test]
    fn resolution_exponents_are_signed() {
        let value = ResolutionBox::new(alloc::vec![ResolutionChild::Grid(GridResolutionBox::new(
            ResolutionKind::DefaultDisplay,
            (72, 254, -2),
            (1, 1, 127),
        ))]);
        let parsed = ResolutionBox::parse(&bytes_of(&value)).unwrap();
        assert_eq!(
            parsed
                .grid(ResolutionKind::DefaultDisplay)
                .unwrap()
                .vertical(),
            (72, 254, -2)
        );
        assert_eq!(parsed, value);
    }
}
