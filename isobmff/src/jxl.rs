//! The JPEG XL container boxes — ISO/IEC 18181-2 (the file format part of
//! JPEG XL), read from its implementation evidence.
//!
//! ISO/IEC 18181-2 is not held. The layout rests on the libjxl reader and
//! writer (BSD-3-Clause, `private/specs/mp4-registered/jpeg-xl/libjxl-src`)
//! and on files `cjxl` 0.12.0 wrote, recorded in
//! `private/specs-verified/jpeg-xl/isobmff/jxl-container-evidence.md`. Both
//! sources come from one project; no second implementation was consulted.
//!
//! Typed here: the signature box `JXL ` ([`SignatureBox`]), `jxll`
//! ([`LevelBox`]), `jxlc` ([`CodestreamBox`]), `jxlp` ([`PartBox`]), `jxli`
//! ([`FrameIndexBox`]), `jbrd` ([`ReconstructionBox`]), `brob`
//! ([`BrotliBox`]), `jhgm` ([`GainMapBox`]) and `Exif` ([`ExifBox`]). The
//! `jbrd` payload, the Brotli stream, the codestream, the gain-map metadata
//! and the ICC profile are opaque: this crate decodes none of them and takes
//! no new dependency for it. `jumb` and `jxpl` have no evidence and stay
//! untyped, as does every box this module does not list, and a child that
//! would not write back to its own bytes is kept as read.
//!
//! [`JxlFile`] reads a container into its boxes in file order and
//! [`JxlFile::assemble_codestream`] joins the `jxlp` parts into the one
//! codestream, reporting each fault as a [`CodestreamIssue`] and carrying on.
//!
//! `jxli` carries `Ti` as read. The evidence note records that the encoder's
//! comment (the time to the next indexed frame) and what it writes (a running
//! total, one entry late) disagree, so no timing is derived from it.

use alloc::vec::Vec;

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::len::{fit_bits, fit_u8, fit_u16, fit_u32};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{
    OpaqueBox, capture_children, check_entry_count, put, same_bytes, typed_child,
};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, typed_body as body_of};
use crate::error::{Error, Result};
use crate::jp2::emit;
use crate::segments::FileTypeBox;

/// `JXL `, the signature box.
pub const SIGNATURE: [u8; BOX_TYPE_SIZE] = *b"JXL ";
/// `jxll`, the codestream level box.
pub const JXLL: [u8; BOX_TYPE_SIZE] = *b"jxll";
/// `jxlc`, the whole codestream.
pub const JXLC: [u8; BOX_TYPE_SIZE] = *b"jxlc";
/// `jxlp`, one part of the codestream.
pub const JXLP: [u8; BOX_TYPE_SIZE] = *b"jxlp";
/// `jxli`, the frame index.
pub const JXLI: [u8; BOX_TYPE_SIZE] = *b"jxli";
/// `jbrd`, the JPEG reconstruction data.
pub const JBRD: [u8; BOX_TYPE_SIZE] = *b"jbrd";
/// `brob`, a Brotli-compressed box.
pub const BROB: [u8; BOX_TYPE_SIZE] = *b"brob";
/// `jhgm`, the gain map.
pub const JHGM: [u8; BOX_TYPE_SIZE] = *b"jhgm";
/// `Exif`, the Exif metadata box.
pub const EXIF: [u8; BOX_TYPE_SIZE] = *b"Exif";
/// `ftyp`.
const FTYP: [u8; BOX_TYPE_SIZE] = *b"ftyp";
/// The brand `jxl `, the file's major and compatible brand.
pub const BRAND: [u8; BOX_TYPE_SIZE] = *b"jxl ";
/// The content of the signature box.
pub const SIGNATURE_CONTENT: [u8; BOX_TYPE_SIZE] = [0x0D, 0x0A, 0x87, 0x0A];
/// The codestream level a file with no `jxll` box has (evidence note: the
/// writer states the level only when it is not 5).
pub const DEFAULT_LEVEL: u8 = 5;

const U8_LEN: usize = 1;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
/// Bit 31 of a `jxlp` counter: the last part.
const PART_LAST_FLAG: u32 = 1 << (u32::BITS - 1);
/// The width of the part index in a `jxlp` counter.
const PART_INDEX_BITS: u32 = u32::BITS - 1;
/// The largest part index a `jxlp` counter holds.
pub const PART_INDEX_MAX: u32 = !PART_LAST_FLAG;
const VARINT_VALUE_BITS: u32 = 7;
const VARINT_VALUE_MASK: u8 = 0x7F;
const VARINT_MORE: u8 = 0x80;
/// A varint holds at most 63 bits of value.
const VARINT_MAX_BITS: u32 = 63;
/// One `jxli` entry is three varints of at least one byte each.
const FRAME_ENTRY_MIN_LEN: usize = 3;

// ---------------------------------------------------------------------------
// JXL — the signature
// ---------------------------------------------------------------------------

/// `JXL `, the signature box: four bytes, `0D 0A 87 0A`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SignatureBox {
    content: [u8; BOX_TYPE_SIZE],
}

impl SignatureBox {
    /// The signature the format requires.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            content: SIGNATURE_CONTENT,
        }
    }

    /// The four bytes, as read.
    #[must_use]
    pub const fn content(&self) -> [u8; BOX_TYPE_SIZE] {
        self.content
    }

    /// Whether the content is `0D 0A 87 0A`.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.content == SIGNATURE_CONTENT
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
        let body = body_of(bytes, &SIGNATURE, "JXL ")?;
        let content = Reader::new(body).fourcc("JXL  signature")?;
        if body.len() != BOX_TYPE_SIZE {
            return Err(Error::InvalidInput("JXL  signature length"));
        }
        Ok(Self { content })
    }
}

impl Serialize for SignatureBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + BOX_TYPE_SIZE)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &SIGNATURE, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &self.content);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// jxll — the codestream level
// ---------------------------------------------------------------------------

/// `jxll`, the codestream level: one byte.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct LevelBox {
    level: u8,
    trailing: Vec<u8>,
}

impl LevelBox {
    /// A level box.
    #[must_use]
    pub const fn new(level: u8) -> Self {
        Self {
            level,
            trailing: Vec::new(),
        }
    }

    /// The codestream level.
    #[must_use]
    pub const fn level(&self) -> u8 {
        self.level
    }

    /// Bytes after the level, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for LevelBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut reader = Reader::new(body_of(bytes, &JXLL, "jxll")?);
        let level = reader.u8("jxll level")?;
        Ok(Self {
            level,
            trailing: reader.rest().to_vec(),
        })
    }
}

impl Serialize for LevelBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + U8_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &JXLL, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &[self.level]);
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// jxlc, jxlp, jbrd
// ---------------------------------------------------------------------------

/// `jxlc`, the whole codestream, opaque.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CodestreamBox {
    codestream: Vec<u8>,
}

impl CodestreamBox {
    /// A codestream box.
    #[must_use]
    pub fn new(codestream: Vec<u8>) -> Self {
        Self { codestream }
    }

    /// The codestream bytes.
    #[must_use]
    pub fn codestream(&self) -> &[u8] {
        &self.codestream
    }
}

impl<'a> Parse<'a> for CodestreamBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Ok(Self {
            codestream: body_of(bytes, &JXLC, "jxlc")?.to_vec(),
        })
    }
}

impl Serialize for CodestreamBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.codestream.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &JXLC, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &self.codestream);
            Ok(())
        })
    }
}

/// `jxlp`, one part of the codestream: a counter (bit 31 the last-part flag,
/// the low 31 bits the part index from 0) and the part's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PartBox {
    index: u32,
    last: bool,
    data: Vec<u8>,
}

impl PartBox {
    /// A part; an index above [`PART_INDEX_MAX`] is a typed error.
    pub fn new(index: u32, last: bool, data: Vec<u8>) -> Result<Self> {
        fit_bits(u64::from(index), PART_INDEX_BITS, "jxlp index")?;
        Ok(Self { index, last, data })
    }

    /// The part index.
    #[must_use]
    pub const fn index(&self) -> u32 {
        self.index
    }

    /// Whether this is the last part.
    #[must_use]
    pub const fn is_last(&self) -> bool {
        self.last
    }

    /// The codestream bytes of this part.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

impl<'a> Parse<'a> for PartBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut reader = Reader::new(body_of(bytes, &JXLP, "jxlp")?);
        let counter = reader.u32("jxlp counter")?;
        Ok(Self {
            index: counter & PART_INDEX_MAX,
            last: counter & PART_LAST_FLAG != 0,
            data: reader.rest().to_vec(),
        })
    }
}

impl Serialize for PartBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + U32_LEN + self.data.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        fit_bits(u64::from(self.index), PART_INDEX_BITS, "jxlp index")?;
        let counter = self.index | if self.last { PART_LAST_FLAG } else { 0 };
        emit(buf, &JXLP, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &counter.to_be_bytes());
            put(buf, cursor, &self.data);
            Ok(())
        })
    }
}

/// `jbrd`, the JPEG reconstruction data: its own bitstream, opaque here.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ReconstructionBox {
    data: Vec<u8>,
}

impl ReconstructionBox {
    /// A reconstruction box over these bytes.
    #[must_use]
    pub fn new(data: Vec<u8>) -> Self {
        Self { data }
    }

    /// The reconstruction data.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

impl<'a> Parse<'a> for ReconstructionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Ok(Self {
            data: body_of(bytes, &JBRD, "jbrd")?.to_vec(),
        })
    }
}

impl Serialize for ReconstructionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.data.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &JBRD, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &self.data);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// brob, Exif
// ---------------------------------------------------------------------------

/// `brob`, a box whose payload is a Brotli stream: the wrapped box type, then
/// the stream. The stream is not decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct BrotliBox {
    inner_type: [u8; BOX_TYPE_SIZE],
    compressed: Vec<u8>,
}

impl BrotliBox {
    /// A box wrapping `inner_type`'s payload as this Brotli stream.
    #[must_use]
    pub fn new(inner_type: [u8; BOX_TYPE_SIZE], compressed: Vec<u8>) -> Self {
        Self {
            inner_type,
            compressed,
        }
    }

    /// The box type the stream decompresses to the payload of.
    #[must_use]
    pub const fn inner_type(&self) -> [u8; BOX_TYPE_SIZE] {
        self.inner_type
    }

    /// The Brotli stream.
    #[must_use]
    pub fn compressed(&self) -> &[u8] {
        &self.compressed
    }
}

impl<'a> Parse<'a> for BrotliBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut reader = Reader::new(body_of(bytes, &BROB, "brob")?);
        let inner_type = reader.fourcc("brob type")?;
        Ok(Self {
            inner_type,
            compressed: reader.rest().to_vec(),
        })
    }
}

impl Serialize for BrotliBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + BOX_TYPE_SIZE + self.compressed.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &BROB, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &self.inner_type);
            put(buf, cursor, &self.compressed);
            Ok(())
        })
    }
}

/// `Exif`, the Exif metadata box: the offset of the TIFF header inside the
/// payload, then the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ExifBox {
    tiff_header_offset: u32,
    data: Vec<u8>,
}

impl ExifBox {
    /// An Exif box.
    #[must_use]
    pub fn new(tiff_header_offset: u32, data: Vec<u8>) -> Self {
        Self {
            tiff_header_offset,
            data,
        }
    }

    /// The offset of the TIFF header within [`ExifBox::data`].
    #[must_use]
    pub const fn tiff_header_offset(&self) -> u32 {
        self.tiff_header_offset
    }

    /// The Exif payload.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

impl<'a> Parse<'a> for ExifBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut reader = Reader::new(body_of(bytes, &EXIF, "Exif")?);
        let tiff_header_offset = reader.u32("Exif tiff header offset")?;
        Ok(Self {
            tiff_header_offset,
            data: reader.rest().to_vec(),
        })
    }
}

impl Serialize for ExifBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + U32_LEN + self.data.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &EXIF, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &self.tiff_header_offset.to_be_bytes());
            put(buf, cursor, &self.data);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// jxli — the frame index
// ---------------------------------------------------------------------------

/// One indexed frame of a `jxli` box. The three numbers are as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FrameIndexEntry {
    offset: u64,
    ticks: u64,
    frames: u64,
}

impl FrameIndexEntry {
    /// An entry; every value is at most 63 bits on the wire.
    pub fn new(offset: u64, ticks: u64, frames: u64) -> Result<Self> {
        for value in [offset, ticks, frames] {
            fit_bits(value, VARINT_MAX_BITS, "jxli entry")?;
        }
        Ok(Self {
            offset,
            ticks,
            frames,
        })
    }

    /// `OFFi`: the byte offset of the frame from the previous indexed frame
    /// (the first: from the codestream start), in the joined codestream.
    #[must_use]
    pub const fn offset(&self) -> u64 {
        self.offset
    }

    /// `Ti`, as read; see the module note on what it means.
    #[must_use]
    pub const fn ticks(&self) -> u64 {
        self.ticks
    }

    /// `Fi`: displayed frames to the next indexed frame.
    #[must_use]
    pub const fn frames(&self) -> u64 {
        self.frames
    }
}

/// `jxli`, the frame index: a tick of `tnum / tden` seconds and one entry per
/// indexed frame.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FrameIndexBox {
    tnum: u32,
    tden: u32,
    entries: Vec<FrameIndexEntry>,
    trailing: Vec<u8>,
}

impl FrameIndexBox {
    /// An index of `entries` with the tick ratio `tnum / tden`.
    #[must_use]
    pub fn new(tnum: u32, tden: u32, entries: Vec<FrameIndexEntry>) -> Self {
        Self {
            tnum,
            tden,
            entries,
            trailing: Vec::new(),
        }
    }

    /// `TNUM`.
    #[must_use]
    pub const fn tnum(&self) -> u32 {
        self.tnum
    }

    /// `TDEN`; zero is ill-formed and is carried as read.
    #[must_use]
    pub const fn tden(&self) -> u32 {
        self.tden
    }

    /// The indexed frames, in order.
    #[must_use]
    pub fn entries(&self) -> &[FrameIndexEntry] {
        &self.entries
    }

    /// Bytes after the last entry, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn body_len(&self) -> usize {
        varint_len(self.entries.len() as u64)
            + U32_LEN
            + U32_LEN
            + self
                .entries
                .iter()
                .map(|e| varint_len(e.offset) + varint_len(e.ticks) + varint_len(e.frames))
                .sum::<usize>()
            + self.trailing.len()
    }
}

fn read_varint(reader: &mut Reader<'_>, what: &'static str) -> Result<u64> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        if shift >= VARINT_MAX_BITS {
            return Err(Error::InvalidInput("jxli varint wider than 63 bits"));
        }
        let byte = reader.u8(what)?;
        value |= u64::from(byte & VARINT_VALUE_MASK) << shift;
        shift += VARINT_VALUE_BITS;
        if byte & VARINT_MORE == 0 {
            return Ok(value);
        }
    }
}

fn varint_len(mut value: u64) -> usize {
    let mut len = 1;
    while value >> VARINT_VALUE_BITS != 0 {
        value >>= VARINT_VALUE_BITS;
        len += 1;
    }
    len
}

fn put_varint(buf: &mut [u8], cursor: &mut usize, mut value: u64) {
    loop {
        let low = (value as u8) & VARINT_VALUE_MASK;
        value >>= VARINT_VALUE_BITS;
        if value == 0 {
            put(buf, cursor, &[low]);
            return;
        }
        put(buf, cursor, &[low | VARINT_MORE]);
    }
}

impl<'a> Parse<'a> for FrameIndexBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut reader = Reader::new(body_of(bytes, &JXLI, "jxli")?);
        let count = read_varint(&mut reader, "jxli frame count")?;
        let tnum = reader.u32("jxli TNUM")?;
        let tden = reader.u32("jxli TDEN")?;
        let count = usize::try_from(count).map_err(|_| Error::InvalidInput("jxli frame count"))?;
        check_entry_count(
            reader.remaining(),
            FRAME_ENTRY_MIN_LEN,
            count,
            "jxli entries",
        )?;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let offset = read_varint(&mut reader, "jxli OFF")?;
            let ticks = read_varint(&mut reader, "jxli T")?;
            let frames = read_varint(&mut reader, "jxli F")?;
            entries.push(FrameIndexEntry {
                offset,
                ticks,
                frames,
            });
        }
        Ok(Self {
            tnum,
            tden,
            entries,
            trailing: reader.rest().to_vec(),
        })
    }
}

impl Serialize for FrameIndexBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        emit(buf, &JXLI, self.serialized_len(), |buf, cursor| {
            put_varint(buf, cursor, self.entries.len() as u64);
            put(buf, cursor, &self.tnum.to_be_bytes());
            put(buf, cursor, &self.tden.to_be_bytes());
            for entry in &self.entries {
                put_varint(buf, cursor, entry.offset);
                put_varint(buf, cursor, entry.ticks);
                put_varint(buf, cursor, entry.frames);
            }
            put(buf, cursor, &self.trailing);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// jhgm — the gain map
// ---------------------------------------------------------------------------

/// `jhgm`, the gain map: a version, the gain-map metadata bundle (ISO 21496-1,
/// not held, opaque), an optional JPEG XL colour encoding (opaque), a
/// compressed ICC profile (opaque) and the gain map as a naked JPEG XL
/// codestream.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GainMapBox {
    version: u8,
    metadata: Vec<u8>,
    colour_encoding: Vec<u8>,
    icc: Vec<u8>,
    codestream: Vec<u8>,
}

impl GainMapBox {
    /// A gain-map box; an empty `colour_encoding` is "absent".
    #[must_use]
    pub fn new(
        version: u8,
        metadata: Vec<u8>,
        colour_encoding: Vec<u8>,
        icc: Vec<u8>,
        codestream: Vec<u8>,
    ) -> Self {
        Self {
            version,
            metadata,
            colour_encoding,
            icc,
            codestream,
        }
    }

    /// The bundle version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The gain-map metadata, opaque.
    #[must_use]
    pub fn metadata(&self) -> &[u8] {
        &self.metadata
    }

    /// The JPEG XL colour encoding, empty when absent.
    #[must_use]
    pub fn colour_encoding(&self) -> &[u8] {
        &self.colour_encoding
    }

    /// The compressed ICC profile, opaque.
    #[must_use]
    pub fn icc(&self) -> &[u8] {
        &self.icc
    }

    /// The gain map's naked codestream.
    #[must_use]
    pub fn codestream(&self) -> &[u8] {
        &self.codestream
    }
}

impl<'a> Parse<'a> for GainMapBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut reader = Reader::new(body_of(bytes, &JHGM, "jhgm")?);
        let version = reader.u8("jhgm version")?;
        let metadata_len = usize::from(reader.u16("jhgm metadata length")?);
        let metadata = reader.bytes(metadata_len, "jhgm metadata")?.to_vec();
        let colour_len = usize::from(reader.u8("jhgm colour encoding length")?);
        let colour_encoding = reader.bytes(colour_len, "jhgm colour encoding")?.to_vec();
        let icc_len = usize::try_from(reader.u32("jhgm icc length")?)
            .map_err(|_| Error::InvalidInput("jhgm icc length"))?;
        let icc = reader.bytes(icc_len, "jhgm icc")?.to_vec();
        Ok(Self {
            version,
            metadata,
            colour_encoding,
            icc,
            codestream: reader.rest().to_vec(),
        })
    }
}

impl Serialize for GainMapBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + U8_LEN
                + U16_LEN
                + self.metadata.len()
                + U8_LEN
                + self.colour_encoding.len()
                + U32_LEN
                + self.icc.len()
                + self.codestream.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let metadata_len = fit_u16(self.metadata.len(), "jhgm metadata length")?;
        let colour_len = fit_u8(self.colour_encoding.len(), "jhgm colour encoding length")?;
        let icc_len = fit_u32(self.icc.len(), "jhgm icc length")?;
        emit(buf, &JHGM, self.serialized_len(), |buf, cursor| {
            put(buf, cursor, &[self.version]);
            put(buf, cursor, &metadata_len.to_be_bytes());
            put(buf, cursor, &self.metadata);
            put(buf, cursor, &[colour_len]);
            put(buf, cursor, &self.colour_encoding);
            put(buf, cursor, &icc_len.to_be_bytes());
            put(buf, cursor, &self.icc);
            put(buf, cursor, &self.codestream);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// The file
// ---------------------------------------------------------------------------

/// One top-level box of a JPEG XL container.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum JxlBox {
    /// `JXL `.
    Signature(SignatureBox),
    /// `ftyp`.
    FileType(FileTypeBox),
    /// `jxll`.
    Level(LevelBox),
    /// `jxlc`.
    Codestream(CodestreamBox),
    /// `jxlp`.
    Part(PartBox),
    /// `jxli`.
    FrameIndex(FrameIndexBox),
    /// `jbrd`.
    Reconstruction(ReconstructionBox),
    /// `brob`.
    Brotli(BrotliBox),
    /// `jhgm`.
    GainMap(GainMapBox),
    /// `Exif`.
    Exif(ExifBox),
    /// Any other box (`xml `, `jumb`, `jxpl`, a box that would not write
    /// back to its own bytes), kept as read.
    Other(OpaqueBox),
}

impl JxlBox {
    /// The box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Signature(_) => "JXL",
            Self::FileType(_) => "ftyp",
            Self::Level(_) => "jxll",
            Self::Codestream(_) => "jxlc",
            Self::Part(_) => "jxlp",
            Self::FrameIndex(_) => "jxli",
            Self::Reconstruction(_) => "jbrd",
            Self::Brotli(_) => "brob",
            Self::GainMap(_) => "jhgm",
            Self::Exif(_) => "Exif",
            Self::Other(_) => "other",
        }
    }

    fn read(child: OpaqueBox) -> Self {
        let typed = match child.box_type {
            SIGNATURE => typed_child(&child).map(Self::Signature),
            FTYP => {
                let mut whole = alloc::vec![0u8; child.serialized_len()];
                child
                    .serialize_into(&mut whole)
                    .ok()
                    .and_then(|_| FileTypeBox::parse_box(&whole).ok())
                    .filter(|f| same_bytes(f, &whole))
                    .map(Self::FileType)
            }
            JXLL => typed_child(&child).map(Self::Level),
            JXLC => typed_child(&child).map(Self::Codestream),
            JXLP => typed_child(&child).map(Self::Part),
            JXLI => typed_child(&child).map(Self::FrameIndex),
            JBRD => typed_child(&child).map(Self::Reconstruction),
            BROB => typed_child(&child).map(Self::Brotli),
            JHGM => typed_child(&child).map(Self::GainMap),
            EXIF => typed_child(&child).map(Self::Exif),
            _ => None,
        };
        typed.unwrap_or(Self::Other(child))
    }
}

broadcast_core::impl_spec_display!(JxlBox);

impl Serialize for JxlBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Signature(b) => b.serialized_len(),
            Self::FileType(b) => b.serialized_len(),
            Self::Level(b) => b.serialized_len(),
            Self::Codestream(b) => b.serialized_len(),
            Self::Part(b) => b.serialized_len(),
            Self::FrameIndex(b) => b.serialized_len(),
            Self::Reconstruction(b) => b.serialized_len(),
            Self::Brotli(b) => b.serialized_len(),
            Self::GainMap(b) => b.serialized_len(),
            Self::Exif(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Signature(b) => b.serialize_into(buf),
            Self::FileType(b) => b.serialize_into(buf),
            Self::Level(b) => b.serialize_into(buf),
            Self::Codestream(b) => b.serialize_into(buf),
            Self::Part(b) => b.serialize_into(buf),
            Self::FrameIndex(b) => b.serialize_into(buf),
            Self::Reconstruction(b) => b.serialize_into(buf),
            Self::Brotli(b) => b.serialize_into(buf),
            Self::GainMap(b) => b.serialize_into(buf),
            Self::Exif(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

/// A fault found while joining a container's codestream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CodestreamIssue {
    /// The container has neither a `jxlc` nor a `jxlp` box.
    NoCodestream,
    /// Both a `jxlc` and `jxlp` parts are present; the `jxlc` is used.
    CodestreamAndParts,
    /// More than one `jxlc`; the first is used.
    MultipleCodestreams,
    /// A `jxlp` box too short to hold its counter, left out.
    UnreadablePart,
    /// `count` part indices from `first` have no part; the parts present are
    /// still joined.
    MissingParts {
        /// The first missing index.
        first: u32,
        /// How many consecutive indices are missing.
        count: u32,
    },
    /// A second part with an index already seen; it is left out.
    DuplicatePart {
        /// The repeated index.
        index: u32,
    },
    /// A part that follows a part of a higher index; the parts are joined in
    /// index order. Only a version 1 `ftyp` allows this.
    OutOfOrderPart {
        /// The index of the late part.
        index: u32,
    },
    /// No part carries the last-part flag.
    NoLastPart,
    /// A second part flagged last; the one of the lowest index ends the
    /// codestream.
    MultipleLastParts {
        /// The index of the extra flagged part.
        index: u32,
    },
    /// A part of an index above the last part; it is left out.
    PartAfterLast {
        /// The index of the part left out.
        index: u32,
    },
}

impl CodestreamIssue {
    /// The issue as a stable token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NoCodestream => "no-codestream",
            Self::CodestreamAndParts => "codestream-and-parts",
            Self::MultipleCodestreams => "multiple-codestreams",
            Self::UnreadablePart => "unreadable-part",
            Self::MissingParts { .. } => "missing-parts",
            Self::DuplicatePart { .. } => "duplicate-part",
            Self::OutOfOrderPart { .. } => "out-of-order-part",
            Self::NoLastPart => "no-last-part",
            Self::MultipleLastParts { .. } => "multiple-last-parts",
            Self::PartAfterLast { .. } => "part-after-last",
        }
    }

    /// The issue as the workspace's one report.
    #[must_use]
    pub fn to_damage(self) -> Damage {
        let (kind, severity, fourcc) = match self {
            Self::NoCodestream => (DamageKind::TrackDropped, Severity::Degraded, JXLC),
            Self::MissingParts { .. } | Self::NoLastPart | Self::UnreadablePart => {
                (DamageKind::MediaUnitDamaged, Severity::Degraded, JXLP)
            }
            Self::CodestreamAndParts => {
                (DamageKind::MediaUnitDropped, Severity::Informational, JXLP)
            }
            Self::MultipleCodestreams => {
                (DamageKind::MediaUnitDropped, Severity::Informational, JXLC)
            }
            Self::DuplicatePart { .. }
            | Self::MultipleLastParts { .. }
            | Self::PartAfterLast { .. } => {
                (DamageKind::MediaUnitDropped, Severity::Degraded, JXLP)
            }
            Self::OutOfOrderPart { .. } => {
                (DamageKind::TimelineRepaired, Severity::Informational, JXLP)
            }
        };
        Damage::new(kind, severity, self.name()).with_fourcc(fourcc)
    }
}

broadcast_core::impl_spec_display!(CodestreamIssue);

impl From<CodestreamIssue> for Damage {
    fn from(issue: CodestreamIssue) -> Self {
        issue.to_damage()
    }
}

/// The codestream a container carries and what was wrong with how it was
/// carried.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AssembledCodestream {
    bytes: Vec<u8>,
    issues: Vec<CodestreamIssue>,
}

impl AssembledCodestream {
    /// The codestream: the `jxlc` payload or the `jxlp` parts joined by index.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Every fault found, in the order found.
    #[must_use]
    pub fn issues(&self) -> &[CodestreamIssue] {
        &self.issues
    }
}

/// A whole JPEG XL container: its top-level boxes in file order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct JxlFile {
    boxes: Vec<JxlBox>,
    trailing: Vec<u8>,
}

impl JxlFile {
    /// A file of `boxes` in order, with nothing after the last box.
    #[must_use]
    pub fn new(boxes: Vec<JxlBox>) -> Self {
        Self {
            boxes,
            trailing: Vec::new(),
        }
    }

    /// The top-level boxes, in file order.
    #[must_use]
    pub fn boxes(&self) -> &[JxlBox] {
        &self.boxes
    }

    /// Bytes after the last complete box, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The `ftyp` box.
    #[must_use]
    pub fn file_type(&self) -> Option<&FileTypeBox> {
        self.boxes.iter().find_map(|b| match b {
            JxlBox::FileType(f) => Some(f),
            _ => None,
        })
    }

    /// The codestream level: the `jxll` box's, else [`DEFAULT_LEVEL`].
    #[must_use]
    pub fn level(&self) -> u8 {
        self.boxes
            .iter()
            .find_map(|b| match b {
                JxlBox::Level(l) => Some(l.level()),
                _ => None,
            })
            .unwrap_or(DEFAULT_LEVEL)
    }

    /// The frame index.
    #[must_use]
    pub fn frame_index(&self) -> Option<&FrameIndexBox> {
        self.boxes.iter().find_map(|b| match b {
            JxlBox::FrameIndex(f) => Some(f),
            _ => None,
        })
    }

    /// Join the codestream: the `jxlc` payload, else the `jxlp` parts in index
    /// order up to the part flagged last. Every fault is reported and the
    /// parts that can be joined are.
    #[must_use]
    pub fn assemble_codestream(&self) -> AssembledCodestream {
        let mut issues = Vec::new();
        let mut whole = None;
        let mut parts: Vec<&PartBox> = Vec::new();
        for item in &self.boxes {
            match item {
                JxlBox::Codestream(c) if whole.is_none() => whole = Some(c.codestream()),
                JxlBox::Codestream(_) => issues.push(CodestreamIssue::MultipleCodestreams),
                JxlBox::Part(p) => parts.push(p),
                JxlBox::Other(o) if o.box_type == JXLP => {
                    issues.push(CodestreamIssue::UnreadablePart)
                }
                _ => {}
            }
        }
        if let Some(bytes) = whole {
            if !parts.is_empty() {
                issues.push(CodestreamIssue::CodestreamAndParts);
            }
            return AssembledCodestream {
                bytes: bytes.to_vec(),
                issues,
            };
        }
        if parts.is_empty() {
            if issues.is_empty() {
                issues.push(CodestreamIssue::NoCodestream);
            }
            return AssembledCodestream {
                bytes: Vec::new(),
                issues,
            };
        }
        let mut highest: Option<u32> = None;
        for part in &parts {
            if highest.is_some_and(|h| part.index < h) {
                issues.push(CodestreamIssue::OutOfOrderPart { index: part.index });
            }
            highest = Some(highest.map_or(part.index, |h| h.max(part.index)));
        }
        let mut ordered: Vec<&PartBox> = Vec::new();
        for part in &parts {
            if ordered.iter().any(|p| p.index == part.index) {
                issues.push(CodestreamIssue::DuplicatePart { index: part.index });
            } else {
                ordered.push(part);
            }
        }
        ordered.sort_by_key(|p| p.index);
        let mut last = None;
        for part in ordered.iter().filter(|p| p.last) {
            match last {
                None => last = Some(part.index),
                Some(_) => issues.push(CodestreamIssue::MultipleLastParts { index: part.index }),
            }
        }
        if last.is_none() {
            issues.push(CodestreamIssue::NoLastPart);
        }
        let mut bytes = Vec::new();
        let mut expected = 0u32;
        for part in ordered {
            if last.is_some_and(|l| part.index > l) {
                issues.push(CodestreamIssue::PartAfterLast { index: part.index });
                continue;
            }
            if part.index > expected {
                issues.push(CodestreamIssue::MissingParts {
                    first: expected,
                    count: part.index - expected,
                });
            }
            expected = part.index.saturating_add(1);
            bytes.extend_from_slice(&part.data);
        }
        AssembledCodestream { bytes, issues }
    }
}

impl<'a> Parse<'a> for JxlFile {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (boxes, trailing) = capture_children(bytes).into_parts();
        if boxes.first().map(|b| b.box_type) != Some(SIGNATURE) {
            return Err(Error::InvalidInput(
                "a JPEG XL container starts with its signature box",
            ));
        }
        let last = boxes.len().saturating_sub(1);
        Ok(Self {
            boxes: boxes
                .into_iter()
                .enumerate()
                .map(|(i, b)| {
                    if b.to_end && i == last {
                        JxlBox::Other(b)
                    } else {
                        JxlBox::read(b)
                    }
                })
                .collect(),
            trailing,
        })
    }
}

impl Serialize for JxlFile {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.boxes
            .iter()
            .map(Serialize::serialized_len)
            .sum::<usize>()
            + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        broadcast_core::len::need_out(buf, self.serialized_len(), "JxlFile")?;
        let mut cursor = 0usize;
        for item in &self.boxes {
            cursor += item.serialize_into(&mut buf[cursor..])?;
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}
