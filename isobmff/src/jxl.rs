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
//! ([`BrotliBox`]) and `Exif` ([`ExifBox`]). The `jbrd` payload, the Brotli
//! stream and the codestream are opaque: this crate decodes none of them and
//! takes no new dependency for it. `jhgm` (the gain map), `jumb` and `jxpl`
//! stay untyped: `jhgm` rests on one source and no real file, which
//! `docs/API-CONVENTIONS.md` does not allow, and the others have no evidence.
//! Every other box, and a box that would not write back to its own bytes (an
//! over-long `jxli` varint, say), is kept as read.
//!
//! A box may state its length as `size` 0 or in the 64-bit form; `djxl` reads
//! both, and libjxl's writer uses the 64-bit form when its size estimate is
//! large. The typed boxes keep that choice in
//! [`BoxForm`] so the file writes back as it was.
//!
//! JPEG XL as a whole is a recorded exception to the two-source rule: the
//! owner asked for it knowing the ISO text is not held and the layouts rest on
//! one project (see `docs/API-CONVENTIONS.md`).
//!
//! [`JxlFile`] reads a container into its boxes in file order and
//! [`JxlFile::assemble_codestream`] joins the `jxlp` parts into the one
//! codestream, reporting each fault as a [`CodestreamIssue`] and carrying on.
//!
//! `jxli` carries `TNUM`, `TDEN` and `Ti` as read and derives no timing from
//! them. The evidence note records that the encoder's
//! comment (the time to the next indexed frame) and what it writes (a running
//! total, one entry late) disagree, so no timing is derived from it.

use alloc::vec::Vec;
use core::cell::Cell;

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::len::fit_bits;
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

/// The `ftyp` version that lets `jxlp` parts come in any order.
const FILE_TYPE_VERSION_PARTS_ANY_ORDER: u32 = 1;
/// `ftyp` follows the signature box.
const FILE_TYPE_POSITION: usize = 1;
/// The major brand of a JPEG XL container.
const JXL_BRAND: [u8; BOX_TYPE_SIZE] = *b"jxl ";
const U8_LEN: usize = 1;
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

/// `jxli`, the frame index: `TNUM`, `TDEN` and one entry per indexed frame.
///
/// All of it is carried as read and no timing is derived from `TNUM`, `TDEN`
/// or `Ti`: libjxl leaves `TNUM`/`TDEN` at 1 and 1000 whatever the animation
/// runs at, and writes `Ti` as a running total one entry late, against its
/// own comment. A varint with a trailing zero group or over 63 bits makes the
/// whole box opaque in a [`JxlFile`] (a rewrite would shorten it), and
/// [`FrameIndexBox::parse`] refuses it.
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
        if byte == 0 && shift > 0 {
            return Err(Error::InvalidInput(
                "jxli varint with a trailing zero group",
            ));
        }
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
            Self::Exif(_) => "Exif",
            Self::Other(_) => "other",
        }
    }

    fn read(child: OpaqueBox) -> (Self, BoxForm) {
        let form = BoxForm {
            to_end: child.to_end,
            largesize: child.largesize,
        };
        let plain = OpaqueBox::new(child.box_type, child.data);
        let typed = match plain.box_type {
            SIGNATURE => typed_child(&plain).map(Self::Signature),
            FTYP => {
                let mut whole = alloc::vec![0u8; plain.serialized_len()];
                plain
                    .serialize_into(&mut whole)
                    .ok()
                    .and_then(|_| FileTypeBox::parse_box(&whole).ok())
                    .filter(|f| same_bytes(f, &whole))
                    .map(Self::FileType)
            }
            JXLL => typed_child(&plain).map(Self::Level),
            JXLC => typed_child(&plain).map(Self::Codestream),
            JXLP => typed_child(&plain).map(Self::Part),
            JXLI => typed_child(&plain).map(Self::FrameIndex),
            JBRD => typed_child(&plain).map(Self::Reconstruction),
            BROB => typed_child(&plain).map(Self::Brotli),
            EXIF => typed_child(&plain).map(Self::Exif),
            _ => None,
        };
        match typed {
            Some(typed) => (typed, form),
            None => (
                Self::Other(OpaqueBox {
                    box_type: plain.box_type,
                    data: plain.data,
                    to_end: form.to_end,
                    largesize: form.largesize,
                }),
                BoxForm::compact(),
            ),
        }
    }

    fn child_len(&self, form: BoxForm) -> usize {
        match self {
            Self::Other(b) => b.serialized_len(),
            typed => {
                let len = typed.serialized_len();
                if form.largesize && len <= u32::MAX as usize {
                    len + core::mem::size_of::<u64>()
                } else {
                    len
                }
            }
        }
    }

    fn write_child(&self, buf: &mut [u8], form: BoxForm, is_last: bool) -> Result<usize> {
        match self {
            Self::Other(b) => b.serialize_child_into(buf, is_last),
            typed if form == BoxForm::compact() => typed.serialize_into(buf),
            typed => {
                let mut whole = alloc::vec![0u8; typed.serialized_len()];
                let written = typed.serialize_into(&mut whole)?;
                let payload = whole.get(BOX_HEADER_MIN_SIZE..written).unwrap_or_default();
                OpaqueBox {
                    box_type: typed.fourcc(),
                    data: payload.to_vec(),
                    to_end: form.to_end,
                    largesize: form.largesize,
                }
                .serialize_child_into(buf, is_last)
            }
        }
    }

    fn fourcc(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Signature(_) => SIGNATURE,
            Self::FileType(_) => FTYP,
            Self::Level(_) => JXLL,
            Self::Codestream(_) => JXLC,
            Self::Part(_) => JXLP,
            Self::FrameIndex(_) => JXLI,
            Self::Reconstruction(_) => JBRD,
            Self::Brotli(_) => BROB,
            Self::Exif(_) => EXIF,
            Self::Other(b) => b.box_type,
        }
    }
}

/// How a top-level box states its length: `size` of 0 (to the end of the
/// file, only for the last box) or the 64-bit `largesize` form. `djxl` reads
/// both and libjxl writes the second, so a file's choice is kept for the
/// rewrite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct BoxForm {
    to_end: bool,
    largesize: bool,
}

impl BoxForm {
    /// The ordinary 32-bit `size`.
    #[must_use]
    pub const fn compact() -> Self {
        Self {
            to_end: false,
            largesize: false,
        }
    }

    /// `size == 0`: the box runs to the end of the file. Written as such only
    /// for the file's last box.
    #[must_use]
    pub const fn to_end() -> Self {
        Self {
            to_end: true,
            largesize: false,
        }
    }

    /// `size == 1` and a 64-bit `largesize`.
    #[must_use]
    pub const fn largesize() -> Self {
        Self {
            to_end: false,
            largesize: true,
        }
    }

    /// Whether the box ran to the end of the file.
    #[must_use]
    pub const fn is_to_end(&self) -> bool {
        self.to_end
    }

    /// Whether the box used the 64-bit size.
    #[must_use]
    pub const fn is_largesize(&self) -> bool {
        self.largesize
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
    forms: Vec<BoxForm>,
    trailing: Vec<u8>,
}

impl JxlFile {
    /// A file of `boxes` in order, with nothing after the last box.
    #[must_use]
    pub fn new(boxes: Vec<JxlBox>) -> Self {
        let forms = alloc::vec![BoxForm::compact(); boxes.len()];
        Self {
            boxes,
            forms,
            trailing: Vec::new(),
        }
    }

    /// Write box `index` in `form`. An index past the last box changes nothing.
    #[must_use]
    pub fn with_form(mut self, index: usize, form: BoxForm) -> Self {
        match self.boxes.get_mut(index) {
            Some(JxlBox::Other(o)) => {
                o.to_end = form.to_end;
                o.largesize = form.largesize;
            }
            _ => {
                if let Some(slot) = self.forms.get_mut(index) {
                    *slot = form;
                }
            }
        }
        self
    }

    /// How box `index` states its length.
    #[must_use]
    pub fn form(&self, index: usize) -> Option<BoxForm> {
        match self.boxes.get(index)? {
            JxlBox::Other(o) => Some(BoxForm {
                to_end: o.to_end,
                largesize: o.largesize,
            }),
            _ => self.forms.get(index).copied(),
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

    /// Join the codestream. A `jxlc` ends it: the parts before it join in
    /// front of it when none is flagged last (`djxl` reads that as one stream),
    /// and nothing after it is joined. A `jxlc` after a part flagged last wins
    /// alone. Without a `jxlc`, the `jxlp` parts join in index order up to the
    /// part flagged last. Every payload left out is named by an issue
    /// ([`CodestreamIssue::MultipleCodestreams`], [`CodestreamIssue::CodestreamAndParts`],
    /// [`CodestreamIssue::DuplicatePart`], [`CodestreamIssue::PartAfterLast`],
    /// [`CodestreamIssue::UnreadablePart`]). Parts out of order are a fault only
    /// under a version 0 `ftyp`; version 1 allows them.
    #[must_use]
    pub fn assemble_codestream(&self) -> AssembledCodestream {
        self.assemble_counted(&Cell::new(0))
    }

    /// Every fault in the container around the codestream: the signature
    /// content and the `ftyp` (missing, repeated, not second, not brand `jxl `,
    /// version above 1).
    #[must_use]
    pub fn container_issues(&self) -> Vec<ContainerIssue> {
        let mut issues = Vec::new();
        match self.boxes.first() {
            Some(JxlBox::Signature(s)) if !s.is_valid() => {
                issues.push(ContainerIssue::BadSignature)
            }
            Some(JxlBox::Other(o)) if o.box_type == SIGNATURE => {
                issues.push(ContainerIssue::BadSignature);
            }
            _ => {}
        }
        let positions: Vec<usize> = self
            .boxes
            .iter()
            .enumerate()
            .filter(|(_, b)| b.fourcc() == FTYP)
            .map(|(i, _)| i)
            .collect();
        if positions.len() > 1 {
            issues.push(ContainerIssue::RepeatedFileType);
        }
        if positions.first().is_some_and(|&i| i != FILE_TYPE_POSITION) {
            issues.push(ContainerIssue::FileTypeNotSecond);
        }
        match self.file_type() {
            None => issues.push(ContainerIssue::MissingFileType),
            Some(f) => {
                if f.major_brand != JXL_BRAND {
                    issues.push(ContainerIssue::WrongMajorBrand {
                        brand: f.major_brand,
                    });
                }
                if f.minor_version > FILE_TYPE_VERSION_PARTS_ANY_ORDER {
                    issues.push(ContainerIssue::UnsupportedVersion {
                        version: f.minor_version,
                    });
                }
            }
        }
        issues
    }

    fn assemble_counted(&self, work: &Cell<u64>) -> AssembledCodestream {
        let parts_any_order = self
            .file_type()
            .is_some_and(|f| f.minor_version == FILE_TYPE_VERSION_PARTS_ANY_ORDER);
        let mut issues = Vec::new();
        let mut whole: Option<&[u8]> = None;
        let mut before: Vec<&PartBox> = Vec::new();
        let mut after: Vec<&PartBox> = Vec::new();
        for item in &self.boxes {
            match item {
                JxlBox::Codestream(c) if whole.is_none() => whole = Some(c.codestream()),
                JxlBox::Codestream(_) => issues.push(CodestreamIssue::MultipleCodestreams),
                JxlBox::Part(p) if whole.is_none() => before.push(p),
                JxlBox::Part(p) => after.push(p),
                JxlBox::Other(o) if o.box_type == JXLP => {
                    issues.push(CodestreamIssue::UnreadablePart)
                }
                _ => {}
            }
        }
        let Some(whole) = whole else {
            if before.is_empty() {
                if issues.is_empty() {
                    issues.push(CodestreamIssue::NoCodestream);
                }
                return AssembledCodestream {
                    bytes: Vec::new(),
                    issues,
                };
            }
            let bytes = join_parts(&before, parts_any_order, true, work, &mut issues);
            return AssembledCodestream { bytes, issues };
        };
        let mut bytes = Vec::new();
        let ended = before.iter().any(|p| p.last);
        if !before.is_empty() && !ended {
            bytes = join_parts(&before, parts_any_order, false, work, &mut issues);
        }
        bytes.extend_from_slice(whole);
        if (!before.is_empty() && ended) || !after.is_empty() {
            issues.push(CodestreamIssue::CodestreamAndParts);
        }
        AssembledCodestream { bytes, issues }
    }
}

fn join_parts(
    parts: &[&PartBox],
    parts_any_order: bool,
    expect_last: bool,
    work: &Cell<u64>,
    issues: &mut Vec<CodestreamIssue>,
) -> Vec<u8> {
    if !parts_any_order {
        let mut highest: Option<u32> = None;
        for part in parts {
            if highest.is_some_and(|h| part.index < h) {
                issues.push(CodestreamIssue::OutOfOrderPart { index: part.index });
            }
            highest = Some(highest.map_or(part.index, |h| h.max(part.index)));
        }
    }
    let (ordered, duplicates) = order_parts(parts, work);
    for index in duplicates {
        issues.push(CodestreamIssue::DuplicatePart { index });
    }
    let mut last = None;
    for part in ordered.iter().filter(|p| p.last) {
        match last {
            None => last = Some(part.index),
            Some(_) => issues.push(CodestreamIssue::MultipleLastParts { index: part.index }),
        }
    }
    if last.is_none() && expect_last {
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
    bytes
}

/// The parts in index order (the first of an index in file order kept) and
/// the repeated indices in file order, in `O(n log n)` comparisons counted in
/// `work`.
fn order_parts<'a>(parts: &[&'a PartBox], work: &Cell<u64>) -> (Vec<&'a PartBox>, Vec<u32>) {
    let mut by_index: Vec<(usize, &'a PartBox)> = parts.iter().copied().enumerate().collect();
    by_index.sort_by(|a, b| {
        work.set(work.get() + 1);
        a.1.index.cmp(&b.1.index)
    });
    let mut ordered: Vec<&'a PartBox> = Vec::new();
    let mut repeated: Vec<(usize, u32)> = Vec::new();
    for (position, part) in by_index {
        work.set(work.get() + 1);
        match ordered.last() {
            Some(previous) if previous.index == part.index => {
                repeated.push((position, part.index));
            }
            _ => ordered.push(part),
        }
    }
    repeated.sort_unstable_by_key(|(position, _)| *position);
    (
        ordered,
        repeated.into_iter().map(|(_, index)| index).collect(),
    )
}

/// A fault in the container around the codestream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ContainerIssue {
    /// The signature box does not hold `0D 0A 87 0A` (or is not four bytes).
    BadSignature,
    /// No readable `ftyp` box.
    MissingFileType,
    /// More than one `ftyp` box.
    RepeatedFileType,
    /// The `ftyp` is not the second box.
    FileTypeNotSecond,
    /// The major brand is not `jxl `.
    WrongMajorBrand {
        /// The brand read.
        brand: [u8; BOX_TYPE_SIZE],
    },
    /// An `ftyp` version above 1, which the reference reader refuses.
    UnsupportedVersion {
        /// The version read.
        version: u32,
    },
}

impl ContainerIssue {
    /// The issue as a stable token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::BadSignature => "bad-signature",
            Self::MissingFileType => "missing-file-type",
            Self::RepeatedFileType => "repeated-file-type",
            Self::FileTypeNotSecond => "file-type-not-second",
            Self::WrongMajorBrand { .. } => "wrong-major-brand",
            Self::UnsupportedVersion { .. } => "unsupported-version",
        }
    }

    /// The issue as the workspace's one report.
    #[must_use]
    pub fn to_damage(self) -> Damage {
        let fourcc = match self {
            Self::BadSignature => SIGNATURE,
            Self::MissingFileType
            | Self::RepeatedFileType
            | Self::FileTypeNotSecond
            | Self::WrongMajorBrand { .. }
            | Self::UnsupportedVersion { .. } => FTYP,
        };
        Damage::new(
            DamageKind::MetadataUninterpreted,
            Severity::Informational,
            self.name(),
        )
        .with_fourcc(fourcc)
    }
}

broadcast_core::impl_spec_display!(ContainerIssue);

impl From<ContainerIssue> for Damage {
    fn from(issue: ContainerIssue) -> Self {
        issue.to_damage()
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
        let (boxes, forms): (Vec<JxlBox>, Vec<BoxForm>) =
            boxes.into_iter().map(JxlBox::read).unzip();
        Ok(Self {
            boxes,
            forms,
            trailing,
        })
    }
}

impl Serialize for JxlFile {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.boxes
            .iter()
            .zip(&self.forms)
            .map(|(b, form)| b.child_len(*form))
            .sum::<usize>()
            + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        broadcast_core::len::need_out(buf, self.serialized_len(), "JxlFile")?;
        let last = self.boxes.len().saturating_sub(1);
        let mut cursor = 0usize;
        for (i, (item, form)) in self.boxes.iter().zip(&self.forms).enumerate() {
            let is_last = i == last && self.trailing.is_empty();
            cursor += item.write_child(&mut buf[cursor..], *form, is_last)?;
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(code: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + BOX_HEADER_MIN_SIZE) as u32)
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(code);
        out.extend_from_slice(body);
        out
    }

    fn empty_parts(n: u32) -> JxlFile {
        let mut bytes = raw(b"JXL ", &SIGNATURE_CONTENT);
        for _ in 0..n {
            bytes.extend(raw(b"jxlp", &0u32.to_be_bytes()));
        }
        JxlFile::parse(&bytes).expect("parse")
    }

    fn work(n: u32) -> u64 {
        let counter = Cell::new(0);
        let assembled = empty_parts(n).assemble_counted(&counter);
        let duplicates = assembled
            .issues()
            .iter()
            .filter(|i| matches!(i, CodestreamIssue::DuplicatePart { .. }))
            .count();
        assert_eq!(duplicates as u32, n - 1);
        counter.get()
    }

    #[test]
    fn duplicate_detection_does_work_that_grows_n_log_n() {
        let small = work(1000);
        let large = work(8000);
        assert!(
            large < small * 8 * 2,
            "work grew faster than n log n: {small} -> {large}"
        );
    }
}
