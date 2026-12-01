//! MPEG-4 elementary-stream descriptor chain (`esds` box) — ISO/IEC 14496-1:2010 §7.2.6
//! / ISO/IEC 14496-14:2003 §5.6.
//!
//! MPEG-4 uses self-describing expandable descriptors: tag(8) + varint size + body.
//! Unknown tags are skipped by their size (§8.3.3 L3988).
//!
//! # Size encoding (§8.3.3 L3996)
//!
//! 7-bit-per-byte varint:
//!
//! ```text
//! bit(1) nextByte; bit(7) sizeByte; sizeOfInstance = sizeByte;
//! while (nextByte) { bit(1) nextByte; bit(7) sizeByte; sizeOfInstance = (sizeOfInstance<<7)|sizeByte; }
//! ```
//! Common writers emit a fixed 4-byte form (`0x80 0x80 0x80 NN`). The parser accepts
//! 1-4 bytes. The serializer **computes** the varint from the body length and preserves
//! the same byte width as parsed, so round-trips are byte-identical.
//!
//! # Descriptor tags (§7.2.6 Table 1, L948 / 14496-14 §3.1.3)
//!
//! | Tag  | Name                       | Section        |
//! |------|----------------------------|----------------|
//! | 0x03 | `ES_DescrTag`              | §7.2.6.5       |
//! | 0x04 | `DecoderConfigDescrTag`    | §7.2.6.6       |
//! | 0x05 | `DecSpecificInfoTag`       | §7.2.6.7       |
//! | 0x06 | `SLConfigDescrTag`         | §7.2.6.8       |
//!
//! # Box type
//! The `esds` box (ISO/IEC 14496-14 §5.6) is a `FullBox('esds', 0, 0)` wrapping an
//! `ES_Descriptor`. It lives inside a sample entry (e.g. `mp4a` for AAC audio).
//!
//! # Value-verified
//! The field layout is cross-checked against the vendored ISO/IEC 14496-1 §7.2.6
//! (`private/specs-verified/mpeg/transmux/codec/es-descriptor-14496-1.md`) and byte-exact round-tripped
//! against a real ffmpeg-authored `esds` (see `real_esds_box_round_trips_byte_exact`).

use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, BoxHeader, FULLBOX_EXTRA_SIZE, box_len, compact_form,
    parse_box, write_box_header, write_full_box_header,
};
use crate::error::{Error, Result};
use crate::sample_entries::SAMPLE_ENTRY_RESERVED_LEN;
use alloc::vec::Vec;
use broadcast_core::error::{BufferTooShort, InvalidValue};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::{Reader, U24_LEN, Writer, read_u16, read_u32};
use broadcast_core::{Parse, Serialize};
use core::fmt;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// `esds` `objectTypeIndication` for MPEG-4 Audio (ISO/IEC 14496-3) —
/// ISO/IEC 14496-1 §7.2.6.6 Table 5.
pub const OTI_MPEG4_AUDIO: u8 = 0x40;
/// `esds` `objectTypeIndication` for MPEG-2 Audio (ISO/IEC 13818-3) — Table 5.
pub const OTI_MPEG2_AUDIO: u8 = 0x69;
/// `esds` `objectTypeIndication` for MPEG-1 Audio (ISO/IEC 11172-3) — Table 5.
pub const OTI_MPEG1_AUDIO: u8 = 0x6B;
/// `esds` `streamType` for an AudioStream — ISO/IEC 14496-1 §7.2.6.6.2 Table 6.
pub const STREAM_TYPE_AUDIO: u8 = 5;

/// Tag for `ES_Descriptor` (§7.2.6.5).
const TAG_ES_DESCRIPTOR: u8 = 0x03;
/// Tag for `DecoderConfigDescriptor` (§7.2.6.6).
const TAG_DECODER_CONFIG: u8 = 0x04;
/// Tag for `DecoderSpecificInfo` (§7.2.6.7).
const TAG_DECODER_SPECIFIC_INFO: u8 = 0x05;
/// Tag for `SLConfigDescriptor` (§7.2.6.8).
const TAG_SL_CONFIG: u8 = 0x06;

/// Maximum size for an MPEG-4 descriptor body (2^28-1).
const MAX_DESCRIPTOR_SIZE: usize = 268_435_455;

/// Maximum varint encoding bytes (4 bytes = 28 bits).
const MAX_VARINT_BYTES: usize = 4;

/// Fixed varint byte width for descriptor serialization (matches ffmpeg/real muxers).
const VARINT_WIDTH_FIXED: usize = 4;

/// Size of the DecoderConfigDescriptor fixed fields
/// (OTI 1 + streamType/upStream/reserved 1 + bufferSizeDB 3 + maxBitrate 4 + avgBitrate 4 = 13).
const DECODER_CONFIG_FIXED: usize = 13;
const ES_FLAGS_LEN: usize = 1;
const VARINT_BITS_PER_BYTE: u32 = 7;
const VARINT_VALUE_MASK: u8 = 0x7F;
const VARINT_CONTINUATION_BIT: u8 = 0x80;
const STREAM_TYPE_SHIFT: u32 = 2;
const STREAM_TYPE_MASK: u8 = 0x3F;
const UP_STREAM_SHIFT: u32 = 1;
const UP_STREAM_MASK: u8 = 0x01;
const RESERVED_FLAG: u8 = 0x01;
const STREAM_PRIORITY_MASK: u8 = 0x1F;
const STREAM_DEPENDENCE_FLAG: u8 = 0x80;
const URL_FLAG: u8 = 0x40;
const OCR_STREAM_FLAG: u8 = 0x20;
const SL_PREDEFINED_FORM: u8 = 2;

/// Bits per sample an MPEG-4 audio sample entry states (§5.6 semantics:
/// `samplesize` is the PCM width the decoder emits).
const SAMPLE_SIZE_16: u16 = 16;
/// The 16.16 `samplerate` field carries its integer hertz in the high half.
const SAMPLERATE_INTEGER_SHIFT: u32 = 16;
/// `data_reference_index` naming the entry's own file (§8.5.2).
const DATA_REFERENCE_INDEX_SELF: u16 = 1;

/// `ObjectDescrTag` (ISO/IEC 14496-1:2010 Table 1).
const TAG_OBJECT_DESCRIPTOR: u8 = 0x01;
/// `InitialObjectDescrTag` (Table 1).
const TAG_INITIAL_OBJECT_DESCRIPTOR: u8 = 0x02;
/// `ContentIdentDescrTag` (Table 1).
const TAG_CONTENT_IDENTIFICATION: u8 = 0x07;
/// `SupplContentIdentDescrTag` (Table 1).
const TAG_SUPPL_CONTENT_IDENTIFICATION: u8 = 0x08;
/// `IPI_DescrPointerTag` (Table 1).
const TAG_IPI_POINTER: u8 = 0x09;
/// `IPMP_DescrPointerTag` (Table 1).
const TAG_IPMP_POINTER: u8 = 0x0A;
/// `IPMP_DescrTag` (Table 1).
const TAG_IPMP: u8 = 0x0B;
/// `QoS_DescrTag` (Table 1).
const TAG_QOS: u8 = 0x0C;
/// `RegistrationDescrTag` (Table 1).
const TAG_REGISTRATION: u8 = 0x0D;
/// `ES_ID_IncTag` (Table 1).
const TAG_ES_ID_INC: u8 = 0x0E;
/// `ES_ID_RefTag` (Table 1).
const TAG_ES_ID_REF: u8 = 0x0F;
/// `MP4_IOD_Tag` (Table 1).
const TAG_MP4_INITIAL_OBJECT_DESCRIPTOR: u8 = 0x10;
/// `MP4_OD_Tag` (Table 1).
const TAG_MP4_OBJECT_DESCRIPTOR: u8 = 0x11;
/// `IPL_DescrPointerRefTag` (Table 1).
const TAG_IPL_POINTER_REF: u8 = 0x12;
/// `ExtensionProfileLevelDescrTag` (Table 1).
const TAG_EXTENSION_PROFILE_LEVEL: u8 = 0x13;
/// `profileLevelIndicationIndexDescrTag` (Table 1).
const TAG_PROFILE_LEVEL_INDICATION_INDEX: u8 = 0x14;
/// `ContentClassificationDescrTag` (Table 1).
const TAG_CONTENT_CLASSIFICATION: u8 = 0x40;
/// `KeyWordDescrTag` (Table 1).
const TAG_KEYWORD: u8 = 0x41;
/// `RatingDescrTag` (Table 1).
const TAG_RATING: u8 = 0x42;
/// `LanguageDescrTag` (Table 1).
const TAG_LANGUAGE: u8 = 0x43;
/// `ShortTextualDescrTag` (Table 1).
const TAG_SHORT_TEXTUAL: u8 = 0x44;
/// `ExpandedTextualDescrTag` (Table 1).
const TAG_EXPANDED_TEXTUAL: u8 = 0x45;
/// `ContentCreatorNameDescrTag` (Table 1).
const TAG_CONTENT_CREATOR_NAME: u8 = 0x46;
/// `ContentCreationDateDescrTag` (Table 1).
const TAG_CONTENT_CREATION_DATE: u8 = 0x47;
/// `OCICreatorNameDescrTag` (Table 1).
const TAG_OCI_CREATOR_NAME: u8 = 0x48;
/// `OCICreationDateDescrTag` (Table 1).
const TAG_OCI_CREATION_DATE: u8 = 0x49;
/// `SmpteCameraPositionDescrTag` (Table 1).
const TAG_SMPTE_CAMERA_POSITION: u8 = 0x4A;
/// `SegmentDescrTag` (Table 1).
const TAG_SEGMENT: u8 = 0x4B;
/// `MediaTimeDescrTag` (Table 1).
const TAG_MEDIA_TIME: u8 = 0x4C;
/// `IPMP_ToolsListDescrTag` (Table 1).
const TAG_IPMP_TOOLS_LIST: u8 = 0x60;
/// `IPMP_ToolTag` (Table 1).
const TAG_IPMP_TOOL: u8 = 0x61;
/// `M4MuxTimingDescrTag` (Table 1).
const TAG_M4MUX_TIMING: u8 = 0x62;
/// `M4MuxCodeTableDescrTag` (Table 1).
const TAG_M4MUX_CODE_TABLE: u8 = 0x63;
/// `ExtSLConfigDescrTag` (Table 1).
const TAG_EXTENDED_SL_CONFIG: u8 = 0x64;
/// `M4MuxBufferSizeDescrTag` (Table 1).
const TAG_M4MUX_BUFFER_SIZE: u8 = 0x65;
/// `M4MuxIdentDescrTag` (Table 1).
const TAG_M4MUX_IDENTIFICATION: u8 = 0x66;
/// `DependencyPointerTag` (Table 1).
const TAG_DEPENDENCY_POINTER: u8 = 0x67;
/// `DependencyMarkerTag` (Table 1).
const TAG_DEPENDENCY_MARKER: u8 = 0x68;
/// `M4MuxChannelDescrTag` (Table 1).
const TAG_M4MUX_CHANNEL: u8 = 0x69;

/// Width of the `ObjectDescriptorID`/flags pair (§7.2.6.3, §7.2.6.4).
const OD_ID_LEN: usize = core::mem::size_of::<u16>();
/// Bytes before the descriptors of an object descriptor's body.
const OBJECT_DESCRIPTOR_FIXED_LEN: usize = OD_ID_LEN;
/// The 10-bit `ObjectDescriptorID` sits in the high ten bits of the packed
/// pair: bits 15..6.
const ID_HIGH_BITS: u32 = 6;
/// `URL_Flag` sits in the fifth bit from the top: the ten id bits address
/// `ObjectDescriptorID` `0`-`1023`, so bit 14 can hold one of them.
const OD_URL_FLAG_BIT: u16 = 1 << OD_URL_FLAG_SHIFT;
/// `URL_Flag`'s position in the packed pair.
const OD_URL_FLAG_SHIFT: u32 = 5;
/// `includeInlineProfileLevelFlag` is the next bit down (§7.2.6.4).
const IOD_INLINE_PROFILE_LEVEL_BIT: u16 = 1 << OD_INLINE_PROFILE_LEVEL_SHIFT;
/// The inline flag's position in the packed pair.
const OD_INLINE_PROFILE_LEVEL_SHIFT: u32 = OD_URL_FLAG_SHIFT - 1;

// ---------------------------------------------------------------------------
// Helper: read big-endian integers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Varint: parse/serialize MPEG-4 descriptor size (7-bit-per-byte)
// ---------------------------------------------------------------------------

/// Parse an MPEG-4 descriptor size varint (7-bit-per-byte, max 4 bytes).
///
/// Returns `(value, bytes_consumed)`. High bit = "more bytes follow".
fn parse_varint(bytes: &[u8], cursor: &mut usize) -> Result<(usize, usize)> {
    let start = *cursor;
    let mut value: usize = 0;
    loop {
        if *cursor >= bytes.len() {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: *cursor + 1,
                have: bytes.len(),
                what: "descriptor size varint",
            }));
        }
        let b = bytes[*cursor];
        *cursor += 1;
        value = (value << VARINT_BITS_PER_BYTE) | usize::from(b & VARINT_VALUE_MASK);
        let bytes_so_far = *cursor - start;
        if bytes_so_far > MAX_VARINT_BYTES {
            return Err(Error::InvalidValue(InvalidValue {
                field: "descriptor size varint",
                value: bytes_so_far as u64,
                reason: "varint longer than 4 bytes",
            }));
        }
        if (b & VARINT_CONTINUATION_BIT) == 0 {
            break;
        }
    }
    if value > MAX_DESCRIPTOR_SIZE {
        return Err(Error::InvalidValue(InvalidValue {
            field: "descriptor size",
            value: value as u64,
            reason: "exceeds maximum descriptor size (2^28-1)",
        }));
    }
    Ok((value, *cursor - start))
}

/// Number of bytes an `unused`-free varint needs for `value`: the minimal width
/// is what makes `serialized_len` exact, since the width is stored with each
/// descriptor.
fn varint_width(value: usize) -> usize {
    let mut w = 1;
    let mut v = value >> VARINT_BITS_PER_BYTE;
    while v != 0 {
        w += 1;
        v >>= VARINT_BITS_PER_BYTE;
    }
    w
}

/// Encode a varint in exactly `width` bytes, zero-extended with leading `0x80`
/// continuation bytes when needed — the fixed 4-byte expanded form ffmpeg and
/// other muxers emit, and the minimal 1-byte form GPAC/Apple/Bento4 emit.
///
/// The width is carried in [`DescriptorSize`] as parsed, so a minimal-width
/// `esds` re-serializes at the same width instead of always growing to 4
/// (r04-W24).
fn write_varint_width(
    buf: &mut [u8],
    cursor: &mut usize,
    value: usize,
    width: usize,
) -> Result<()> {
    if !(1..=MAX_VARINT_BYTES).contains(&width) {
        return Err(Error::InvalidValue(InvalidValue {
            field: "descriptor size varint width",
            value: width as u64,
            reason: "varint width must be 1..=4 bytes",
        }));
    }
    if value > MAX_DESCRIPTOR_SIZE {
        return Err(Error::FieldOverflow(broadcast_core::error::FieldOverflow {
            field: "descriptor size",
            value: value as u64,
            max: MAX_DESCRIPTOR_SIZE as u64,
        }));
    }
    if varint_width(value) > width {
        return Err(Error::InvalidValue(InvalidValue {
            field: "descriptor size varint width",
            value: width as u64,
            reason: "value does not fit the recorded varint width",
        }));
    }
    need_out(buf, *cursor + width, "write_varint_width")?;
    for i in 0..width {
        let shift = VARINT_BITS_PER_BYTE as usize * (width - 1 - i);
        let mut b = ((value >> shift) & usize::from(VARINT_VALUE_MASK)) as u8;
        if i + 1 < width {
            b |= VARINT_CONTINUATION_BIT;
        }
        buf[*cursor + i] = b;
    }
    *cursor += width;
    Ok(())
}

/// A sub-descriptor the crate does not model (a `tag(8)`/`size`/body triple kept
/// verbatim), so an `esds` carrying one — e.g. the
/// `ProfileLevelIndicationIndexDescriptor` (0x14) or an
/// `IPI_DescrPointer`/language descriptor — is not dropped (r04-W24).
///
/// The descriptor's position relative to the modelled ones is preserved too:
/// [`UnknownDescriptor::position`] records how many modelled descriptors had
/// already been parsed, and serialization emits it after that many — so an
/// `esds` that interleaved an unmodelled descriptor keeps it in place.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct UnknownDescriptor {
    /// The descriptor's `tag` byte.
    pub tag: u8,
    /// Width in bytes of the size varint as it appeared on the wire.
    pub size_width: usize,
    /// The descriptor body (after the size varint).
    pub data: Vec<u8>,
    /// How many modelled descriptors had already been seen when this one was
    /// parsed. Serialization emits this descriptor after that many of them, so
    /// an `esds` that interleaves unmodelled descriptors keeps them in place
    /// rather than collecting them at the end.
    pub position: usize,
}

impl UnknownDescriptor {
    /// Total encoded length: tag + size varint + body.
    pub fn serialized_len(&self) -> usize {
        1 + self.size_width + self.data.len()
    }

    /// Serialize tag + width-preserved size varint + body.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "UnknownDescriptor")?;
        let mut cursor = 0usize;
        buf[cursor] = self.tag;
        cursor += 1;
        write_varint_width(buf, &mut cursor, self.data.len(), self.size_width)?;
        buf[cursor..cursor + self.data.len()].copy_from_slice(&self.data);
        cursor += self.data.len();
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// ObjectTypeIndication — ISO/IEC 14496-1 §7.2.6.6 Table 5 (L1584)
// ---------------------------------------------------------------------------

/// MPEG-4 object type indication — ISO/IEC 14496-1 §7.2.6.6 Table 5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ObjectTypeIndication(pub u8);

impl ObjectTypeIndication {
    /// Label for the object type.
    pub fn name(&self) -> &'static str {
        match self.0 {
            0x20 => "MPEG-4 Visual",
            0x21 => "AVC / H.264",
            0x22 => "AVC parameter sets",
            0x40 => "MPEG-4 Audio / AAC",
            0x60 => "MPEG-2 Video Simple",
            0x61 => "MPEG-2 Video Main",
            0x62 => "MPEG-2 Video SNR",
            0x63 => "MPEG-2 Video Spatial",
            0x64 => "MPEG-2 Video High",
            0x65 => "MPEG-2 Video 422",
            0x66 => "MPEG-2 AAC LC",
            0x67 => "MPEG-2 AAC Main",
            0x68 => "MPEG-2 AAC SSR",
            0x69 => "MPEG-2 Audio (13818-3)",
            0x6A => "MPEG-1 Visual (11172-2)",
            0x6B => "MPEG-1 Audio (11172-3)",
            0x6C => "JPEG",
            0x6E => "JPEG 2000",
            0xFF => "no object type",
            _ => "user-private",
        }
    }
}

impl fmt::Display for ObjectTypeIndication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (0x{:02X})", self.name(), self.0)
    }
}

// ---------------------------------------------------------------------------
// StreamType — ISO/IEC 14496-1 §7.2.6.6 Table 6 (L1664)
// ---------------------------------------------------------------------------

/// MPEG-4 stream type — ISO/IEC 14496-1 §7.2.6.6 Table 6.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct StreamType(pub u8);

impl StreamType {
    /// Label for the stream type.
    pub fn name(&self) -> &'static str {
        match self.0 {
            0x01 => "ObjectDescriptorStream",
            0x02 => "ClockReferenceStream",
            0x03 => "SceneDescriptionStream",
            0x04 => "VisualStream",
            0x05 => "AudioStream",
            0x06 => "MPEG7Stream",
            0x07 => "IPMPStream",
            0x08 => "ObjectContentInfoStream",
            0x09 => "MPEGJStream",
            0x0A..=0x1F => "reserved",
            0x20..=0x3F => "user-private",
            _ => "forbidden",
        }
    }
}

impl fmt::Display for StreamType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (0x{:02X})", self.name(), self.0)
    }
}

// ---------------------------------------------------------------------------
// DecoderSpecificInfo — opaque bytes (§7.2.6.7)
// ---------------------------------------------------------------------------

/// Decoder-specific configuration bytes — ISO/IEC 14496-1 §7.2.6.7.
///
/// The byte payload is opaque to this layer; its meaning depends on
/// `objectTypeIndication` + `streamType`. For AAC (OTI 0x40) this is the
/// `AudioSpecificConfig` per ISO/IEC 14496-3 §1.6. Build it with
/// [`DecoderSpecificInfo::new`] or by parsing; the size varint width is never
/// a caller's to choose.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DecoderSpecificInfo {
    /// Opaque codec-configuration bytes.
    pub data: Vec<u8>,
    /// Width in bytes of the size varint as it appeared on the wire (1..=4), so
    /// a minimal-width `esds` re-serializes at the same width (r04-W24).
    pub size_width: usize,
}

impl DecoderSpecificInfo {
    const TAG: u8 = TAG_DECODER_SPECIFIC_INFO;

    /// Wrap `data` as a `DecSpecificInfoTag` descriptor, using the fixed
    /// 4-byte varint width every real MP4 muxer emits.
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            data,
            size_width: VARINT_WIDTH_FIXED,
        }
    }

    fn with_size_width(data: Vec<u8>, size_width: usize) -> Self {
        Self { data, size_width }
    }
}

impl<'a> Parse<'a> for DecoderSpecificInfo {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        Ok(Self::with_size_width(body.to_vec(), VARINT_WIDTH_FIXED))
    }
}

impl Serialize for DecoderSpecificInfo {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        1 + self.size_width + self.data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DecoderSpecificInfo")?;
        let mut cursor = 0usize;
        buf[cursor] = Self::TAG;
        cursor += 1;
        write_varint_width(buf, &mut cursor, self.data.len(), self.size_width)?;
        buf[cursor..cursor + self.data.len()].copy_from_slice(&self.data);
        cursor += self.data.len();
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// SLConfigDescriptor (§7.2.6.8)
// ---------------------------------------------------------------------------

/// SLConfigDescriptor — ISO/IEC 14496-1 §7.2.6.8.
///
/// For MP4 file storage, this is typically `predefined = 2` (1 byte: `0x02`)
/// per 14496-14 §3.1.2.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SLConfigDescriptor {
    /// Body bytes (opaque — depends on predefined value).
    pub body: Vec<u8>,
    /// Width in bytes of the size varint as it appeared on the wire (1..=4).
    pub size_width: usize,
}

impl SLConfigDescriptor {
    const TAG: u8 = TAG_SL_CONFIG;

    /// Wrap `body` as an `SLConfigDescrTag` descriptor, using the fixed 4-byte
    /// varint width every real MP4 muxer emits.
    pub fn new(body: Vec<u8>) -> Self {
        Self {
            body,
            size_width: VARINT_WIDTH_FIXED,
        }
    }

    /// The MP4-storage `predefined = 2` form (ISO/IEC 14496-14 §3.1.2).
    pub fn predefined_two() -> Self {
        Self::new(alloc::vec![SL_PREDEFINED_FORM])
    }
}

impl<'a> Parse<'a> for SLConfigDescriptor {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        Ok(Self {
            body: body.to_vec(),
            size_width: VARINT_WIDTH_FIXED,
        })
    }
}

impl Serialize for SLConfigDescriptor {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        1 + self.size_width + self.body.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SLConfigDescriptor")?;
        let mut cursor = 0usize;
        buf[cursor] = Self::TAG;
        cursor += 1;
        write_varint_width(buf, &mut cursor, self.body.len(), self.size_width)?;
        buf[cursor..cursor + self.body.len()].copy_from_slice(&self.body);
        cursor += self.body.len();
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// DecoderConfigDescriptor — ISO/IEC 14496-1 §7.2.6.6 (L1570)
// ---------------------------------------------------------------------------

/// Decoder configuration descriptor — ISO/IEC 14496-1 §7.2.6.6.
///
/// Carries the codec identifier (`objectTypeIndication`), stream type,
/// buffer/bitrate fields, and an optional `DecoderSpecificInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DecoderConfigDescriptor {
    /// Object type indication — the codec id (Table 5).
    pub object_type_indication: ObjectTypeIndication,
    /// Stream type (Table 6); e.g. 5 = audio, 4 = visual.
    pub stream_type: StreamType,
    /// `upStream` flag.
    pub up_stream: bool,
    /// `bufferSizeDB` — buffer size (24 bits).
    pub buffer_size_db: u32,
    /// Maximum bitrate (bits/sec) over any 1-second window.
    pub max_bitrate: u32,
    /// Average bitrate (bits/sec); 0 for VBR.
    pub avg_bitrate: u32,
    /// Optional decoder-specific configuration (e.g. AAC AudioSpecificConfig).
    pub decoder_specific_info: Option<DecoderSpecificInfo>,
    /// Sub-descriptors this crate does not model (e.g. the
    /// `ProfileLevelIndicationIndexDescriptor` 0x14), kept verbatim in wire
    /// order so they are not silently dropped on a round trip (r04-W24).
    pub unknown_descriptors: Vec<UnknownDescriptor>,
    /// Width in bytes of the size varint as it appeared on the wire (1..=4).
    pub size_width: usize,
}

impl DecoderConfigDescriptor {
    const TAG: u8 = TAG_DECODER_CONFIG;

    /// Build a decoder-config descriptor with no opaque sub-descriptors and the
    /// fixed 4-byte varint width.
    pub fn new(
        object_type_indication: u8,
        stream_type: u8,
        up_stream: bool,
        buffer_size_db: u32,
        max_bitrate: u32,
        avg_bitrate: u32,
        decoder_specific_info: Option<DecoderSpecificInfo>,
    ) -> Self {
        Self {
            object_type_indication: ObjectTypeIndication(object_type_indication),
            stream_type: StreamType(stream_type),
            up_stream,
            buffer_size_db,
            max_bitrate,
            avg_bitrate,
            decoder_specific_info,
            unknown_descriptors: Vec::new(),
            size_width: VARINT_WIDTH_FIXED,
        }
    }
}

impl<'a> Parse<'a> for DecoderConfigDescriptor {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        let mut cursor = 0usize;

        // objectTypeIndication (8)
        if cursor >= body.len() {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: 1,
                have: body.len(),
                what: "objectTypeIndication",
            }));
        }
        let oti = ObjectTypeIndication(body[cursor]);
        cursor += 1;

        // streamType(6) + upStream(1) + reserved(1) — a single byte (14496-1 §7.2.6.6)
        if cursor >= body.len() {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: cursor + 1,
                have: body.len(),
                what: "streamType/upStream",
            }));
        }
        let st_byte = body[cursor];
        let stream_type_val = (st_byte >> STREAM_TYPE_SHIFT) & STREAM_TYPE_MASK;
        let up_stream = ((st_byte >> UP_STREAM_SHIFT) & UP_STREAM_MASK) != 0;
        let _reserved = (st_byte & RESERVED_FLAG) != 0;
        cursor += 1;

        // bufferSizeDB (24)
        let buffer_size_db = Reader::at(body, cursor).u24("bufferSizeDB")?;
        cursor += U24_LEN;

        // maxBitrate (32)
        let max_bitrate = read_u32(body, &mut cursor, "maxBitrate")?;

        // avgBitrate (32)
        let avg_bitrate = read_u32(body, &mut cursor, "avgBitrate")?;

        // Optional sub-descriptors: DecoderSpecificInfo (0x05), profileLevel (0x08)
        let mut decoder_specific_info = None;
        let mut unknown_descriptors = Vec::new();
        while cursor < body.len() {
            let sub_tag = body[cursor];
            cursor += 1;
            let (sub_size, sub_width) = parse_varint(body, &mut cursor)?;
            let sub_body = if cursor + sub_size <= body.len() {
                &body[cursor..cursor + sub_size]
            } else {
                return Err(Error::BufferTooShort(BufferTooShort {
                    need: cursor + sub_size,
                    have: body.len(),
                    what: "DecoderConfigDescriptor sub_descriptor body",
                }));
            };

            match sub_tag {
                TAG_DECODER_SPECIFIC_INFO => {
                    let mut dsi = DecoderSpecificInfo::parse(sub_body)?;
                    dsi.size_width = sub_width;
                    decoder_specific_info = Some(dsi);
                }
                _ => {
                    // Not modelled by this crate: keep it verbatim, and record
                    // how many modelled descriptors preceded it so it can be
                    // written back in the same place (r04-W24).
                    unknown_descriptors.push(UnknownDescriptor {
                        tag: sub_tag,
                        size_width: sub_width,
                        data: sub_body.to_vec(),
                        position: usize::from(decoder_specific_info.is_some()),
                    });
                }
            }
            cursor += sub_size;
        }

        Ok(Self {
            object_type_indication: oti,
            stream_type: StreamType(stream_type_val),
            up_stream,
            buffer_size_db,
            max_bitrate,
            avg_bitrate,
            decoder_specific_info,
            unknown_descriptors,
            size_width: VARINT_WIDTH_FIXED,
        })
    }
}

impl Serialize for DecoderConfigDescriptor {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        1 // tag
            + self.size_width // body size varint
            + DECODER_CONFIG_FIXED
            + self.decoder_specific_info.as_ref().map_or(0, |dsi| dsi.serialized_len())
            + self
                .unknown_descriptors
                .iter()
                .map(UnknownDescriptor::serialized_len)
                .sum::<usize>()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DecoderConfigDescriptor")?;
        let mut cursor = 0usize;
        buf[cursor] = Self::TAG;
        cursor += 1;
        let body_size = DECODER_CONFIG_FIXED
            + self
                .decoder_specific_info
                .as_ref()
                .map_or(0, |dsi| dsi.serialized_len())
            + self
                .unknown_descriptors
                .iter()
                .map(UnknownDescriptor::serialized_len)
                .sum::<usize>();
        write_varint_width(buf, &mut cursor, body_size, self.size_width)?;
        buf[cursor] = self.object_type_indication.0;
        cursor += 1;
        // streamType(6) + upStream(1) + reserved=1(1) — one byte (14496-1 §7.2.6.6)
        buf[cursor] = ((self.stream_type.0 & STREAM_TYPE_MASK) << STREAM_TYPE_SHIFT)
            | ((self.up_stream as u8) << UP_STREAM_SHIFT)
            | RESERVED_FLAG;
        cursor += 1;
        Writer::at(buf, cursor).u24::<Error>(self.buffer_size_db, "bufferSizeDB")?;
        cursor += U24_LEN;
        buf[cursor..cursor + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.max_bitrate.to_be_bytes());
        cursor += core::mem::size_of::<u32>();
        buf[cursor..cursor + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.avg_bitrate.to_be_bytes());
        cursor += core::mem::size_of::<u32>();
        for ud in &self.unknown_descriptors {
            if ud.position == 0 {
                cursor += ud.serialize_into(&mut buf[cursor..])?;
            }
        }
        if let Some(ref dsi) = self.decoder_specific_info {
            cursor += dsi.serialize_into(&mut buf[cursor..])?;
        }
        for ud in &self.unknown_descriptors {
            if ud.position > 0 {
                cursor += ud.serialize_into(&mut buf[cursor..])?;
            }
        }
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// ES_Descriptor — ISO/IEC 14496-1 §7.2.6.5 (L1502)
// ---------------------------------------------------------------------------

/// ES_Descriptor — ISO/IEC 14496-1 §7.2.6.5.
///
/// In MP4 storage (14496-14 §3.1.2):
/// - `ES_ID = 0` (stored; low 16 bits of `track_ID` at stream time)
/// - `streamDependenceFlag = 0`, `OCRStreamFlag = 0`
/// - `SLConfigDescriptor = predefined type 2`
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ESDescriptor {
    /// ES_ID (16 bits).
    pub es_id: u16,
    /// `streamDependenceFlag`.
    pub stream_dependence_flag: bool,
    /// `URL_Flag`.
    pub url_flag: bool,
    /// `OCRstreamFlag`.
    pub ocr_stream_flag: bool,
    /// `streamPriority` (5 bits).
    pub stream_priority: u8,
    /// `dependsOn_ES_ID` (only present when `stream_dependence_flag` is true).
    pub depends_on_es_id: Option<u16>,
    /// `URLstring` (only present when `url_flag` is true). ISO/IEC 14496-1
    /// §7.2.6.5 defines it as UTF-8 (ISO/IEC 10646-1); non-UTF-8 bytes are
    /// rejected at parse time rather than decoded lossily (#1148 E).
    pub url: Option<alloc::string::String>,
    /// `OCR_ES_Id` (only present when `ocr_stream_flag` is true).
    pub ocr_es_id: Option<u16>,
    /// Decoder configuration descriptor.
    pub decoder_config: Option<DecoderConfigDescriptor>,
    /// SL config descriptor — typically predefined=2 in MP4 storage.
    pub sl_config: Option<SLConfigDescriptor>,
    /// `ES_Descriptor` sub-descriptors this crate does not model, kept verbatim
    /// in wire order (r04-W24).
    pub unknown_descriptors: Vec<UnknownDescriptor>,
    /// Width in bytes of the `ES_Descriptor` size varint as parsed (1..=4).
    pub size_width: usize,
}

impl ESDescriptor {
    const TAG: u8 = TAG_ES_DESCRIPTOR;

    /// Build an `ES_Descriptor` with no opaque sub-descriptors, no optional
    /// ES fields, and the fixed 4-byte varint width — the MP4-storage shape
    /// (ISO/IEC 14496-14 §3.1.2).
    pub fn new(
        es_id: u16,
        stream_priority: u8,
        decoder_config: Option<DecoderConfigDescriptor>,
        sl_config: Option<SLConfigDescriptor>,
    ) -> Self {
        Self {
            es_id,
            stream_dependence_flag: false,
            url_flag: false,
            ocr_stream_flag: false,
            stream_priority,
            depends_on_es_id: None,
            url: None,
            ocr_es_id: None,
            decoder_config,
            sl_config,
            unknown_descriptors: Vec::new(),
            size_width: VARINT_WIDTH_FIXED,
        }
    }
}

impl<'a> Parse<'a> for ESDescriptor {
    type Error = Error;

    /// Parse the bytes `Serialize` produces — the `ES_DescrTag` byte, then
    /// the expandable-size varint, then the body (ISO/IEC 14496-1 §7.2.6.5
    /// / §8.3.3) — so `parse(serialize(x)) == x` (#1148).
    ///
    /// Reading the *body* from offset 0 instead made the tag and size bytes
    /// be misread as `ES_ID`/flags/`URLlength`: `parse` then consumed a few
    /// bytes fewer than the tag+varint prefix it was fed, so its sub-descriptor
    /// walk ended short of where the descriptor actually ends — returning a
    /// silently truncated result, or, once a `URLstring` pushed the size
    /// varint wide, a spurious `BufferTooShort` even though every byte was
    /// present.
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut tag_cursor = 0usize;
        if tag_cursor >= bytes.len() {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: 1,
                have: bytes.len(),
                what: "ES_Descriptor tag",
            }));
        }
        let tag = bytes[tag_cursor];
        tag_cursor += 1;
        if tag != Self::TAG {
            return Err(Error::InvalidValue(InvalidValue {
                field: "descriptor_tag",
                value: tag as u64,
                reason: "expected ES_DescrTag (0x03)",
            }));
        }
        let (size, size_width) = parse_varint(bytes, &mut tag_cursor)?;
        // The varint size is wire-controlled; bound it before slicing (r04-C4).
        let end = tag_cursor
            .checked_add(size)
            .filter(|&end| end <= bytes.len())
            .ok_or(Error::BufferTooShort(BufferTooShort {
                need: tag_cursor.saturating_add(size),
                have: bytes.len(),
                what: "ES_Descriptor body",
            }))?;
        let body = &bytes[tag_cursor..end];

        let mut cursor = 0usize;
        let mut unknown_descriptors = Vec::new();

        // ES_ID (16)
        need_in(body, cursor + core::mem::size_of::<u16>(), "ES_ID")?;
        let es_id = read_u16(body, &mut cursor, "ES_ID")?;

        // flags byte: streamDependenceFlag(1) + URL_Flag(1) + OCRstreamFlag(1) + streamPriority(5)
        if cursor >= body.len() {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: cursor + 1,
                have: body.len(),
                what: "ES flags byte",
            }));
        }
        let flags = body[cursor];
        cursor += 1;
        let stream_dependence_flag = (flags & STREAM_DEPENDENCE_FLAG) != 0;
        let url_flag = (flags & URL_FLAG) != 0;
        let ocr_stream_flag = (flags & OCR_STREAM_FLAG) != 0;
        let stream_priority = flags & STREAM_PRIORITY_MASK;

        // Optional: dependsOn_ES_ID
        let depends_on_es_id = if stream_dependence_flag {
            need_in(
                body,
                cursor + core::mem::size_of::<u16>(),
                "dependsOn_ES_ID",
            )?;
            Some(read_u16(body, &mut cursor, "dependsOn_ES_ID")?)
        } else {
            None
        };

        // Optional: URLstring
        let url = if url_flag {
            if cursor >= body.len() {
                return Err(Error::BufferTooShort(BufferTooShort {
                    need: cursor + 1,
                    have: body.len(),
                    what: "URLLength",
                }));
            }
            let url_len = body[cursor] as usize;
            cursor += 1;
            need_in(body, cursor + url_len, "URLstring")?;
            // ISO/IEC 14496-1 §7.2.6.5: URLstring is UTF-8 (ISO/IEC 10646-1),
            // so invalid bytes are a structured error — a lossy decode would
            // silently break the byte-identical round trip (#1148 E).
            let u = core::str::from_utf8(&body[cursor..cursor + url_len]).map_err(|eve| {
                Error::InvalidValue(InvalidValue {
                    field: "URLstring",
                    value: body[cursor + eve.valid_up_to()] as u64,
                    reason: "URLstring must be UTF-8 (ISO/IEC 14496-1 §7.2.6.5)",
                })
            })?;
            cursor += url_len;
            Some(alloc::string::String::from(u))
        } else {
            None
        };

        // Optional: OCR_ES_Id
        let ocr_es_id = if ocr_stream_flag {
            need_in(body, cursor + core::mem::size_of::<u16>(), "OCR_ES_Id")?;
            Some(read_u16(body, &mut cursor, "OCR_ES_Id")?)
        } else {
            None
        };

        let mut decoder_config = None;
        let mut sl_config = None;
        while cursor < body.len() {
            if cursor >= body.len() {
                break;
            }
            let sub_tag = body[cursor];
            cursor += 1;
            let (sub_size, sub_width) = parse_varint(body, &mut cursor)?;
            need_in(body, cursor + sub_size, "ES_Descriptor sub-descriptor body")?;
            let sub_body = &body[cursor..cursor + sub_size];

            match sub_tag {
                TAG_DECODER_CONFIG => {
                    let mut dc = DecoderConfigDescriptor::parse(sub_body)?;
                    dc.size_width = sub_width;
                    decoder_config = Some(dc);
                }
                TAG_SL_CONFIG => {
                    let mut sl = SLConfigDescriptor::parse(sub_body)?;
                    sl.size_width = sub_width;
                    sl_config = Some(sl);
                }
                _ => {
                    // Not modelled by this crate (e.g. IPI_DescrPointer,
                    // language descriptor): keep it verbatim, with its position
                    // among the modelled descriptors (dc = 0, sl = 1) so the
                    // chain re-serializes in the same order (r04-W24).
                    let position =
                        usize::from(decoder_config.is_some()) + usize::from(sl_config.is_some());
                    unknown_descriptors.push(UnknownDescriptor {
                        tag: sub_tag,
                        size_width: sub_width,
                        data: sub_body.to_vec(),
                        position,
                    });
                }
            }
            cursor += sub_size;
        }

        Ok(Self {
            es_id,
            stream_dependence_flag,
            url_flag,
            ocr_stream_flag,
            stream_priority,
            depends_on_es_id,
            url,
            ocr_es_id,
            decoder_config,
            sl_config,
            unknown_descriptors,
            size_width,
        })
    }
}

impl Serialize for ESDescriptor {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let body_size = core::mem::size_of::<u16>()
            + ES_FLAGS_LEN
            + if self.depends_on_es_id.is_some() {
                core::mem::size_of::<u16>()
            } else {
                0
            }
            + self.url.as_ref().map_or(0, |u| 1 + u.len())
            + if self.ocr_es_id.is_some() {
                core::mem::size_of::<u16>()
            } else {
                0
            };

        1 // tag
            + self.size_width
            + body_size
            + self.decoder_config.as_ref().map_or(0, |dc| dc.serialized_len())
            + self.sl_config.as_ref().map_or(0, |sl| sl.serialized_len())
            + self
                .unknown_descriptors
                .iter()
                .map(UnknownDescriptor::serialized_len)
                .sum::<usize>()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ESDescriptor")?;
        let mut cursor = 0usize;
        buf[cursor] = Self::TAG;
        cursor += 1;

        // Field *presence* is derived from the `Option`s, not from the
        // `*_flag` booleans: a flag set without its field (or a field set
        // without its flag) would make `body_size` count bytes that are never
        // written, misframing the descriptor while still returning `Ok`
        // (r04-W24).
        //
        // Deriving it the other way — writing from the flags — is not possible
        // without inventing a value, so a disagreement is an error.
        if self.stream_dependence_flag != self.depends_on_es_id.is_some() {
            return Err(Error::InvalidValue(InvalidValue {
                field: "ES_Descriptor.streamDependenceFlag",
                value: self.stream_dependence_flag as u64,
                reason: "streamDependenceFlag disagrees with depends_on_es_id",
            }));
        }
        if self.url_flag != self.url.is_some() {
            return Err(Error::InvalidValue(InvalidValue {
                field: "ES_Descriptor.URL_Flag",
                value: self.url_flag as u64,
                reason: "URL_Flag disagrees with url",
            }));
        }
        if self.ocr_stream_flag != self.ocr_es_id.is_some() {
            return Err(Error::InvalidValue(InvalidValue {
                field: "ES_Descriptor.OCRstreamFlag",
                value: self.ocr_stream_flag as u64,
                reason: "OCRstreamFlag disagrees with ocr_es_id",
            }));
        }

        let mut body_size = core::mem::size_of::<u16>() + ES_FLAGS_LEN;
        if self.depends_on_es_id.is_some() {
            body_size += core::mem::size_of::<u16>();
        }
        if let Some(u) = &self.url {
            body_size += 1 + u.len();
        }
        if self.ocr_es_id.is_some() {
            body_size += core::mem::size_of::<u16>();
        }
        body_size += self
            .decoder_config
            .as_ref()
            .map_or(0, |dc| dc.serialized_len())
            + self.sl_config.as_ref().map_or(0, |sl| sl.serialized_len())
            + self
                .unknown_descriptors
                .iter()
                .map(UnknownDescriptor::serialized_len)
                .sum::<usize>();

        write_varint_width(buf, &mut cursor, body_size, self.size_width)?;

        // ES_ID
        buf[cursor..cursor + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.es_id.to_be_bytes());
        cursor += core::mem::size_of::<u16>();

        // flags
        let mut flags = self.stream_priority & STREAM_PRIORITY_MASK;
        if self.depends_on_es_id.is_some() {
            flags |= STREAM_DEPENDENCE_FLAG;
        }
        if self.url.is_some() {
            flags |= URL_FLAG;
        }
        if self.ocr_es_id.is_some() {
            flags |= OCR_STREAM_FLAG;
        }
        buf[cursor] = flags;
        cursor += 1;

        // dependsOn_ES_ID
        if let Some(dep) = self.depends_on_es_id {
            buf[cursor..cursor + core::mem::size_of::<u16>()].copy_from_slice(&dep.to_be_bytes());
            cursor += core::mem::size_of::<u16>();
        }

        // URL
        if let Some(u) = &self.url {
            buf[cursor] = broadcast_core::len::fit_u8(u.len(), "URLstring length")?;
            cursor += 1;
            buf[cursor..cursor + u.len()].copy_from_slice(u.as_bytes());
            cursor += u.len();
        }

        // OCR_ES_Id
        if let Some(ocr) = self.ocr_es_id {
            buf[cursor..cursor + core::mem::size_of::<u16>()].copy_from_slice(&ocr.to_be_bytes());
            cursor += core::mem::size_of::<u16>();
        }

        // Sub-descriptors: emit each unmodelled descriptor after the modelled
        // ones that preceded it, so an interleaved chain keeps its order
        // (r04-W24).
        for slot in 0..=1usize {
            for ud in &self.unknown_descriptors {
                if ud.position == slot {
                    cursor += ud.serialize_into(&mut buf[cursor..])?;
                }
            }
            match slot {
                0 => {
                    if let Some(ref d) = self.decoder_config {
                        cursor += d.serialize_into(&mut buf[cursor..])?;
                    }
                }
                _ => {
                    if let Some(ref d) = self.sl_config {
                        cursor += d.serialize_into(&mut buf[cursor..])?;
                    }
                }
            }
        }
        for ud in &self.unknown_descriptors {
            if ud.position > 1 {
                cursor += ud.serialize_into(&mut buf[cursor..])?;
            }
        }

        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// Object-descriptor family — ISO/IEC 14496-1:2010 §7.2.6.2 to §7.2.6.4
// ---------------------------------------------------------------------------

/// The class tag of a descriptor — ISO/IEC 14496-1:2010 §7.2.2.2 Table 1.
///
/// The table registers every tag from `0x00` to `0xFF`; the variants this
/// crate names are the union of the tags an `esds` (`§7.2.6.5`), an `iods`
/// (`ISO/IEC 14496-14:2003 §5.1`) or an OD track (`§7.2.6.3`, `§7.2.6.4`)
/// can carry. Every other value is carried as [`DescriptorTag::Other`] so a
/// private or reserved tag round-trips unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum DescriptorTag {
    /// `0x01` `ObjectDescrTag`.
    ObjectDescriptor,
    /// `0x02` `InitialObjectDescrTag`.
    InitialObjectDescriptor,
    /// `0x03` `ES_DescrTag`.
    ESDescriptor,
    /// `0x04` `DecoderConfigDescrTag`.
    DecoderConfig,
    /// `0x05` `DecSpecificInfoTag`.
    DecoderSpecificInfo,
    /// `0x06` `SLConfigDescrTag`.
    SLConfig,
    /// `0x07` `ContentIdentDescrTag`.
    ContentIdentification,
    /// `0x08` `SupplContentIdentDescrTag`.
    SupplementaryContentIdentification,
    /// `0x09` `IPI_DescrPointerTag`.
    IpiPointer,
    /// `0x0A` `IPMP_DescrPointerTag`.
    IpmpPointer,
    /// `0x0B` `IPMP_DescrTag`.
    Ipmp,
    /// `0x0C` `QoS_DescrTag`.
    Qos,
    /// `0x0D` `RegistrationDescrTag`.
    Registration,
    /// `0x0E` `ES_ID_IncTag`.
    EsIdInc,
    /// `0x0F` `ES_ID_RefTag`.
    EsIdRef,
    /// `0x10` `MP4_IOD_Tag`.
    Mp4InitialObjectDescriptor,
    /// `0x11` `MP4_OD_Tag`.
    Mp4ObjectDescriptor,
    /// `0x12` `IPL_DescrPointerRefTag`.
    IplPointerRef,
    /// `0x13` `ExtensionProfileLevelDescrTag`.
    ExtensionProfileLevel,
    /// `0x14` `profileLevelIndicationIndexDescrTag`.
    ProfileLevelIndicationIndex,
    /// `0x40` `ContentClassificationDescrTag`.
    ContentClassification,
    /// `0x41` `KeyWordDescrTag`.
    Keyword,
    /// `0x42` `RatingDescrTag`.
    Rating,
    /// `0x43` `LanguageDescrTag`.
    Language,
    /// `0x44` `ShortTextualDescrTag`.
    ShortTextual,
    /// `0x45` `ExpandedTextualDescrTag`.
    ExpandedTextual,
    /// `0x46` `ContentCreatorNameDescrTag`.
    ContentCreatorName,
    /// `0x47` `ContentCreationDateDescrTag`.
    ContentCreationDate,
    /// `0x48` `OCICreatorNameDescrTag`.
    OciCreatorName,
    /// `0x49` `OCICreationDateDescrTag`.
    OciCreationDate,
    /// `0x4A` `SmpteCameraPositionDescrTag`.
    SmpteCameraPosition,
    /// `0x4B` `SegmentDescrTag`.
    Segment,
    /// `0x4C` `MediaTimeDescrTag`.
    MediaTime,
    /// `0x60` `IPMP_ToolsListDescrTag`.
    IpmpToolsList,
    /// `0x61` `IPMP_ToolTag`.
    IpmpTool,
    /// `0x62` `M4MuxTimingDescrTag`.
    M4MuxTiming,
    /// `0x63` `M4MuxCodeTableDescrTag`.
    M4MuxCodeTable,
    /// `0x64` `ExtSLConfigDescrTag`.
    ExtendedSlConfig,
    /// `0x65` `M4MuxBufferSizeDescrTag`.
    M4MuxBufferSize,
    /// `0x66` `M4MuxIdentDescrTag`.
    M4MuxIdentification,
    /// `0x67` `DependencyPointerTag`.
    DependencyPointer,
    /// `0x68` `DependencyMarkerTag`.
    DependencyMarker,
    /// `0x69` `M4MuxChannelDescrTag`.
    M4MuxChannel,
    /// A reserved, user-private or private tag, carried as the wire byte.
    Other(u8),
}

impl DescriptorTag {
    /// The tag a wire byte names.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Self {
        match byte {
            TAG_OBJECT_DESCRIPTOR => Self::ObjectDescriptor,
            TAG_INITIAL_OBJECT_DESCRIPTOR => Self::InitialObjectDescriptor,
            TAG_ES_DESCRIPTOR => Self::ESDescriptor,
            TAG_DECODER_CONFIG => Self::DecoderConfig,
            TAG_DECODER_SPECIFIC_INFO => Self::DecoderSpecificInfo,
            TAG_SL_CONFIG => Self::SLConfig,
            TAG_CONTENT_IDENTIFICATION => Self::ContentIdentification,
            TAG_SUPPL_CONTENT_IDENTIFICATION => Self::SupplementaryContentIdentification,
            TAG_IPI_POINTER => Self::IpiPointer,
            TAG_IPMP_POINTER => Self::IpmpPointer,
            TAG_IPMP => Self::Ipmp,
            TAG_QOS => Self::Qos,
            TAG_REGISTRATION => Self::Registration,
            TAG_ES_ID_INC => Self::EsIdInc,
            TAG_ES_ID_REF => Self::EsIdRef,
            TAG_MP4_INITIAL_OBJECT_DESCRIPTOR => Self::Mp4InitialObjectDescriptor,
            TAG_MP4_OBJECT_DESCRIPTOR => Self::Mp4ObjectDescriptor,
            TAG_IPL_POINTER_REF => Self::IplPointerRef,
            TAG_EXTENSION_PROFILE_LEVEL => Self::ExtensionProfileLevel,
            TAG_PROFILE_LEVEL_INDICATION_INDEX => Self::ProfileLevelIndicationIndex,
            TAG_CONTENT_CLASSIFICATION => Self::ContentClassification,
            TAG_KEYWORD => Self::Keyword,
            TAG_RATING => Self::Rating,
            TAG_LANGUAGE => Self::Language,
            TAG_SHORT_TEXTUAL => Self::ShortTextual,
            TAG_EXPANDED_TEXTUAL => Self::ExpandedTextual,
            TAG_CONTENT_CREATOR_NAME => Self::ContentCreatorName,
            TAG_CONTENT_CREATION_DATE => Self::ContentCreationDate,
            TAG_OCI_CREATOR_NAME => Self::OciCreatorName,
            TAG_OCI_CREATION_DATE => Self::OciCreationDate,
            TAG_SMPTE_CAMERA_POSITION => Self::SmpteCameraPosition,
            TAG_SEGMENT => Self::Segment,
            TAG_MEDIA_TIME => Self::MediaTime,
            TAG_IPMP_TOOLS_LIST => Self::IpmpToolsList,
            TAG_IPMP_TOOL => Self::IpmpTool,
            TAG_M4MUX_TIMING => Self::M4MuxTiming,
            TAG_M4MUX_CODE_TABLE => Self::M4MuxCodeTable,
            TAG_EXTENDED_SL_CONFIG => Self::ExtendedSlConfig,
            TAG_M4MUX_BUFFER_SIZE => Self::M4MuxBufferSize,
            TAG_M4MUX_IDENTIFICATION => Self::M4MuxIdentification,
            TAG_DEPENDENCY_POINTER => Self::DependencyPointer,
            TAG_DEPENDENCY_MARKER => Self::DependencyMarker,
            TAG_M4MUX_CHANNEL => Self::M4MuxChannel,
            other => Self::Other(other),
        }
    }

    /// The wire byte this tag is carried as.
    #[must_use]
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::ObjectDescriptor => TAG_OBJECT_DESCRIPTOR,
            Self::InitialObjectDescriptor => TAG_INITIAL_OBJECT_DESCRIPTOR,
            Self::ESDescriptor => TAG_ES_DESCRIPTOR,
            Self::DecoderConfig => TAG_DECODER_CONFIG,
            Self::DecoderSpecificInfo => TAG_DECODER_SPECIFIC_INFO,
            Self::SLConfig => TAG_SL_CONFIG,
            Self::ContentIdentification => TAG_CONTENT_IDENTIFICATION,
            Self::SupplementaryContentIdentification => TAG_SUPPL_CONTENT_IDENTIFICATION,
            Self::IpiPointer => TAG_IPI_POINTER,
            Self::IpmpPointer => TAG_IPMP_POINTER,
            Self::Ipmp => TAG_IPMP,
            Self::Qos => TAG_QOS,
            Self::Registration => TAG_REGISTRATION,
            Self::EsIdInc => TAG_ES_ID_INC,
            Self::EsIdRef => TAG_ES_ID_REF,
            Self::Mp4InitialObjectDescriptor => TAG_MP4_INITIAL_OBJECT_DESCRIPTOR,
            Self::Mp4ObjectDescriptor => TAG_MP4_OBJECT_DESCRIPTOR,
            Self::IplPointerRef => TAG_IPL_POINTER_REF,
            Self::ExtensionProfileLevel => TAG_EXTENSION_PROFILE_LEVEL,
            Self::ProfileLevelIndicationIndex => TAG_PROFILE_LEVEL_INDICATION_INDEX,
            Self::ContentClassification => TAG_CONTENT_CLASSIFICATION,
            Self::Keyword => TAG_KEYWORD,
            Self::Rating => TAG_RATING,
            Self::Language => TAG_LANGUAGE,
            Self::ShortTextual => TAG_SHORT_TEXTUAL,
            Self::ExpandedTextual => TAG_EXPANDED_TEXTUAL,
            Self::ContentCreatorName => TAG_CONTENT_CREATOR_NAME,
            Self::ContentCreationDate => TAG_CONTENT_CREATION_DATE,
            Self::OciCreatorName => TAG_OCI_CREATOR_NAME,
            Self::OciCreationDate => TAG_OCI_CREATION_DATE,
            Self::SmpteCameraPosition => TAG_SMPTE_CAMERA_POSITION,
            Self::Segment => TAG_SEGMENT,
            Self::MediaTime => TAG_MEDIA_TIME,
            Self::IpmpToolsList => TAG_IPMP_TOOLS_LIST,
            Self::IpmpTool => TAG_IPMP_TOOL,
            Self::M4MuxTiming => TAG_M4MUX_TIMING,
            Self::M4MuxCodeTable => TAG_M4MUX_CODE_TABLE,
            Self::ExtendedSlConfig => TAG_EXTENDED_SL_CONFIG,
            Self::M4MuxBufferSize => TAG_M4MUX_BUFFER_SIZE,
            Self::M4MuxIdentification => TAG_M4MUX_IDENTIFICATION,
            Self::DependencyPointer => TAG_DEPENDENCY_POINTER,
            Self::DependencyMarker => TAG_DEPENDENCY_MARKER,
            Self::M4MuxChannel => TAG_M4MUX_CHANNEL,
            Self::Other(byte) => byte,
        }
    }

    /// The spec token, per the #204 label convention.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::ObjectDescriptor => "ObjectDescrTag",
            Self::InitialObjectDescriptor => "InitialObjectDescrTag",
            Self::ESDescriptor => "ES_DescrTag",
            Self::DecoderConfig => "DecoderConfigDescrTag",
            Self::DecoderSpecificInfo => "DecSpecificInfoTag",
            Self::SLConfig => "SLConfigDescrTag",
            Self::ContentIdentification => "ContentIdentDescrTag",
            Self::SupplementaryContentIdentification => "SupplContentIdentDescrTag",
            Self::IpiPointer => "IPI_DescrPointerTag",
            Self::IpmpPointer => "IPMP_DescrPointerTag",
            Self::Ipmp => "IPMP_DescrTag",
            Self::Qos => "QoS_DescrTag",
            Self::Registration => "RegistrationDescrTag",
            Self::EsIdInc => "ES_ID_IncTag",
            Self::EsIdRef => "ES_ID_RefTag",
            Self::Mp4InitialObjectDescriptor => "MP4_IOD_Tag",
            Self::Mp4ObjectDescriptor => "MP4_OD_Tag",
            Self::IplPointerRef => "IPL_DescrPointerRefTag",
            Self::ExtensionProfileLevel => "ExtensionProfileLevelDescrTag",
            Self::ProfileLevelIndicationIndex => "profileLevelIndicationIndexDescrTag",
            Self::ContentClassification => "ContentClassificationDescrTag",
            Self::Keyword => "KeyWordDescrTag",
            Self::Rating => "RatingDescrTag",
            Self::Language => "LanguageDescrTag",
            Self::ShortTextual => "ShortTextualDescrTag",
            Self::ExpandedTextual => "ExpandedTextualDescrTag",
            Self::ContentCreatorName => "ContentCreatorNameDescrTag",
            Self::ContentCreationDate => "ContentCreationDateDescrTag",
            Self::OciCreatorName => "OCICreatorNameDescrTag",
            Self::OciCreationDate => "OCICreationDateDescrTag",
            Self::SmpteCameraPosition => "SmpteCameraPositionDescrTag",
            Self::Segment => "SegmentDescrTag",
            Self::MediaTime => "MediaTimeDescrTag",
            Self::IpmpToolsList => "IPMP_ToolsListDescrTag",
            Self::IpmpTool => "IPMP_ToolTag",
            Self::M4MuxTiming => "M4MuxTimingDescrTag",
            Self::M4MuxCodeTable => "M4MuxCodeTableDescrTag",
            Self::ExtendedSlConfig => "ExtSLConfigDescrTag",
            Self::M4MuxBufferSize => "M4MuxBufferSizeDescrTag",
            Self::M4MuxIdentification => "M4MuxIdentDescrTag",
            Self::DependencyPointer => "DependencyPointerTag",
            Self::DependencyMarker => "DependencyMarkerTag",
            Self::M4MuxChannel => "M4MuxChannelDescrTag",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(DescriptorTag, Other);

/// One descriptor of the object-descriptor family, as its tag names it —
/// ISO/IEC 14496-1:2010 §7.2.6.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Descriptor {
    /// An `ObjectDescriptor` (`ObjectDescrTag`), §7.2.6.3.
    Object(ObjectDescriptor),
    /// An `InitialObjectDescriptor` (`InitialObjectDescrTag`), §7.2.6.4.
    InitialObject(InitialObjectDescriptor),
    /// An `ES_Descriptor`, §7.2.6.5.
    Es(ESDescriptor),
    /// A `DecoderConfigDescriptor`, §7.2.6.6.
    DecoderConfig(DecoderConfigDescriptor),
    /// A `DecSpecificInfoTag` body, §7.2.6.7.
    DecoderSpecificInfo(DecoderSpecificInfo),
    /// An `SLConfigDescrTag` body, §7.2.6.8.
    SlConfig(SLConfigDescriptor),
    /// A tag this crate carries without interpreting the body.
    Opaque(UnknownDescriptor),
}

impl Descriptor {
    /// The descriptor's class tag.
    #[must_use]
    pub const fn tag(&self) -> DescriptorTag {
        match self {
            Self::Object(object) => object.tag,
            Self::InitialObject(object) => object.tag,
            Self::Es(_) => DescriptorTag::ESDescriptor,
            Self::DecoderConfig(_) => DescriptorTag::DecoderConfig,
            Self::DecoderSpecificInfo(_) => DescriptorTag::DecoderSpecificInfo,
            Self::SlConfig(_) => DescriptorTag::SLConfig,
            Self::Opaque(unknown) => DescriptorTag::from_byte(unknown.tag),
        }
    }
}

impl Serialize for Descriptor {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Object(o) => o.serialized_len(),
            Self::InitialObject(o) => o.serialized_len(),
            Self::Es(es) => es.serialized_len(),
            Self::DecoderConfig(dc) => dc.serialized_len(),
            Self::DecoderSpecificInfo(dsi) => dsi.serialized_len(),
            Self::SlConfig(sl) => sl.serialized_len(),
            Self::Opaque(unknown) => unknown.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Object(o) => o.serialize_into(buf),
            Self::InitialObject(o) => o.serialize_into(buf),
            Self::Es(es) => es.serialize_into(buf),
            Self::DecoderConfig(dc) => dc.serialize_into(buf),
            Self::DecoderSpecificInfo(dsi) => dsi.serialize_into(buf),
            Self::SlConfig(sl) => sl.serialize_into(buf),
            Self::Opaque(unknown) => unknown.serialize_into(buf),
        }
    }
}

/// Parse one descriptor (its tag, expandable size and body) through the type
/// its tag names, keeping any tag this crate does not model verbatim.
fn parse_descriptor(bytes: &[u8]) -> Result<Descriptor> {
    let (&tag, _) = bytes
        .split_first()
        .ok_or(Error::BufferTooShort(BufferTooShort {
            need: 1,
            have: 0,
            what: "descriptor tag",
        }))?;
    Ok(match tag {
        TAG_OBJECT_DESCRIPTOR | TAG_MP4_OBJECT_DESCRIPTOR => {
            Descriptor::Object(ObjectDescriptor::parse(bytes)?)
        }
        TAG_INITIAL_OBJECT_DESCRIPTOR | TAG_MP4_INITIAL_OBJECT_DESCRIPTOR => {
            Descriptor::InitialObject(InitialObjectDescriptor::parse(bytes)?)
        }
        TAG_ES_DESCRIPTOR => Descriptor::Es(ESDescriptor::parse(bytes)?),
        TAG_DECODER_CONFIG => Descriptor::DecoderConfig(decode_config(bytes)?),
        TAG_DECODER_SPECIFIC_INFO => Descriptor::DecoderSpecificInfo(decode_specific(bytes)?),
        TAG_SL_CONFIG => Descriptor::SlConfig(decode_sl_config(bytes)?),
        other => Descriptor::Opaque(carry_unknown(bytes, other)?),
    })
}

/// Frame a `tag(8)` / size varint / body triple and read the body as a value.
fn decode_config(bytes: &[u8]) -> Result<DecoderConfigDescriptor> {
    let body = descriptor_body(bytes, TAG_DECODER_CONFIG)?;
    let (size_width, _) = descriptor_header(bytes)?;
    let mut dc = DecoderConfigDescriptor::parse(body)?;
    dc.size_width = size_width;
    Ok(dc)
}

fn decode_specific(bytes: &[u8]) -> Result<DecoderSpecificInfo> {
    let body = descriptor_body(bytes, TAG_DECODER_SPECIFIC_INFO)?;
    let (size_width, _) = descriptor_header(bytes)?;
    let mut dsi = DecoderSpecificInfo::parse(body)?;
    dsi.size_width = size_width;
    Ok(dsi)
}

fn decode_sl_config(bytes: &[u8]) -> Result<SLConfigDescriptor> {
    let body = descriptor_body(bytes, TAG_SL_CONFIG)?;
    let (size_width, _) = descriptor_header(bytes)?;
    let mut sl = SLConfigDescriptor::parse(body)?;
    sl.size_width = size_width;
    Ok(sl)
}

/// Read the tag byte and its size varint, answering the varint width and the
/// offset of the body.
fn descriptor_header(bytes: &[u8]) -> Result<(usize, usize)> {
    let mut cursor = 1usize;
    let (_size, width) = parse_varint(bytes, &mut cursor)?;
    Ok((width, cursor))
}

/// The body of the descriptor at the front of `bytes`.
fn descriptor_body(bytes: &[u8], expected: u8) -> Result<&[u8]> {
    let (&tag, _) = bytes
        .split_first()
        .ok_or(Error::BufferTooShort(BufferTooShort {
            need: 1,
            have: 0,
            what: "descriptor tag",
        }))?;
    if tag != expected {
        return Err(Error::InvalidValue(InvalidValue {
            field: "descriptor_tag",
            value: u64::from(tag),
            reason: "unexpected descriptor tag",
        }));
    }
    let mut cursor = 1usize;
    let (size, _) = parse_varint(bytes, &mut cursor)?;
    need_in(bytes, cursor + size, "descriptor body")?;
    let end = cursor
        .checked_add(size)
        .ok_or(Error::BufferTooShort(BufferTooShort {
            need: usize::MAX,
            have: bytes.len(),
            what: "descriptor body",
        }))?;
    Ok(&bytes[cursor..end])
}

/// Carry a descriptor this crate does not model verbatim.
fn carry_unknown(bytes: &[u8], tag: u8) -> Result<UnknownDescriptor> {
    let mut cursor = 1usize;
    let (size, width) = parse_varint(bytes, &mut cursor)?;
    need_in(bytes, cursor + size, "unmodelled descriptor body")?;
    let end = cursor
        .checked_add(size)
        .ok_or(Error::BufferTooShort(BufferTooShort {
            need: usize::MAX,
            have: bytes.len(),
            what: "unmodelled descriptor body",
        }))?;
    Ok(UnknownDescriptor {
        tag,
        size_width: width,
        data: bytes[cursor..end].to_vec(),
        position: 0,
    })
}

/// One descriptor of an `ObjectDescriptor` or `InitialObjectDescriptor`, as
/// read from the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ObjectDescriptorMember {
    /// An `ES_Descriptor`, §7.2.6.5.
    Es(ESDescriptor),
    /// An `ES_ID_Inc` descriptor, which names an elementary stream by track id.
    EsIdInc(EsIdInc),
    /// A descriptor of any other tag, carried verbatim.
    Other(UnknownDescriptor),
}

impl ObjectDescriptorMember {
    /// The member's class tag.
    #[must_use]
    pub const fn tag(&self) -> DescriptorTag {
        match self {
            Self::Es(_) => DescriptorTag::ESDescriptor,
            Self::EsIdInc(_) => DescriptorTag::EsIdInc,
            Self::Other(unknown) => DescriptorTag::from_byte(unknown.tag),
        }
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        let (&tag, _) = bytes
            .split_first()
            .ok_or(Error::BufferTooShort(BufferTooShort {
                need: 1,
                have: 0,
                what: "object-descriptor member tag",
            }))?;
        let mut cursor = 1usize;
        let (size, width) = parse_varint(bytes, &mut cursor)?;
        need_in(bytes, cursor + size, "object-descriptor member body")?;
        let end = cursor
            .checked_add(size)
            .ok_or(Error::BufferTooShort(BufferTooShort {
                need: usize::MAX,
                have: bytes.len(),
                what: "object-descriptor member body",
            }))?;
        let body = &bytes[cursor..end];
        Ok(match tag {
            TAG_ES_DESCRIPTOR => Self::Es(ESDescriptor::parse(bytes)?),
            TAG_ES_ID_INC => Self::EsIdInc(EsIdInc::parse_body(body, width)?),
            other => Self::Other(UnknownDescriptor {
                tag: other,
                size_width: width,
                data: body.to_vec(),
                position: 0,
            }),
        })
    }
}

impl Serialize for ObjectDescriptorMember {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Es(es) => es.serialized_len(),
            Self::EsIdInc(inc) => inc.serialized_len(),
            Self::Other(unknown) => unknown.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Es(es) => es.serialize_into(buf),
            Self::EsIdInc(inc) => inc.serialize_into(buf),
            Self::Other(unknown) => unknown.serialize_into(buf),
        }
    }
}

/// `ObjectDescriptor`/`InitialObjectDescriptor` field layout
/// (ISO/IEC 14496-1:2010 §7.2.6.3, §7.2.6.4): the fields that follow the size
/// varint a descriptor body carries.
struct ObjectDescriptorHead<'a> {
    tag: DescriptorTag,
    size_width: usize,
    object_descriptor_id: u16,
    url_flag: bool,
    packed_reserved: u16,
    payload: &'a [u8],
}

impl<'a> ObjectDescriptorHead<'a> {
    /// Read the layout from the whole descriptor bytes (tag, size, body).
    fn parse(bytes: &'a [u8], iod: bool) -> Result<Self> {
        let (&tag_byte, _) = bytes
            .split_first()
            .ok_or(Error::BufferTooShort(BufferTooShort {
                need: 1,
                have: 0,
                what: "object descriptor tag",
            }))?;
        let tag = DescriptorTag::from_byte(tag_byte);
        let wanted: &[DescriptorTag] = if iod {
            &[
                DescriptorTag::InitialObjectDescriptor,
                DescriptorTag::Mp4InitialObjectDescriptor,
            ]
        } else {
            &[
                DescriptorTag::ObjectDescriptor,
                DescriptorTag::Mp4ObjectDescriptor,
            ]
        };
        if !wanted.contains(&tag) {
            return Err(Error::InvalidValue(InvalidValue {
                field: "descriptor_tag",
                value: u64::from(tag_byte),
                reason: "expected an object or initial object descriptor tag",
            }));
        }
        let mut cursor = 1usize;
        let (size, size_width) = parse_varint(bytes, &mut cursor)?;
        need_in(bytes, cursor + size, "object descriptor body")?;
        let body = &bytes[cursor..cursor + size];
        need_in(body, OD_ID_LEN, "object descriptor header")?;
        let packed = u16::from_be_bytes([body[0], body[1]]);
        // `ObjectDescriptorID`(10) + URL_Flag(1) + [inline flag(1)] + reserved.
        Ok(Self {
            tag,
            size_width,
            object_descriptor_id: packed >> ID_HIGH_BITS,
            url_flag: packed & OD_URL_FLAG_BIT != 0,
            packed_reserved: packed & PACKED_RESERVED_MASK,
            payload: &body[OD_ID_LEN..],
        })
    }

    /// Whether the `InitialObjectDescriptor`'s `includeInlineProfileLevelFlag`
    /// is set (§7.2.6.4).
    fn inline_profile_level(&self) -> bool {
        self.packed_reserved & IOD_INLINE_PROFILE_LEVEL_BIT != 0
    }

    /// The bytes after the id/flags pair.
    fn members(&self) -> Result<Vec<ObjectDescriptorMember>> {
        walk_members(self.payload)
    }
}

/// The bits of the packed pair below the two flags: reserved in an object
/// descriptor, all but the inline flag in an initial object descriptor.
const PACKED_RESERVED_MASK: u16 = (1 << OD_INLINE_PROFILE_LEVEL_SHIFT) - 1;

/// Walk the consecutive descriptors that fill `region`, in wire order.
fn walk_members(region: &[u8]) -> Result<Vec<ObjectDescriptorMember>> {
    let mut members = Vec::new();
    let mut rest = region;
    while !rest.is_empty() {
        let member = ObjectDescriptorMember::parse(rest)?;
        let consumed = member.serialized_len();
        members.push(member);
        rest = rest.get(consumed..).unwrap_or_default();
    }
    Ok(members)
}

/// `ES_ID_Inc` — the descriptor an MP4 `iods` uses in place of an
/// `ES_Descriptor` to reference the track that carries the elementary stream
/// — ISO/IEC 14496-1:2010 §7.2.6.9, ISO/IEC 14496-14:2003 §5.1.2.
///
/// The size varint width is carried so the four-byte form an MP4 writer emits
/// re-serializes at the same width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct EsIdInc {
    track_id: u32,
    size_width: usize,
}

impl EsIdInc {
    /// Width of the `Track_ID` field (§7.2.6.9).
    const BODY_LEN: usize = core::mem::size_of::<u32>();

    /// Build one for `track_id`, using the four-byte varint width an MP4
    /// writer emits.
    #[must_use]
    pub const fn new(track_id: u32) -> Self {
        Self {
            track_id,
            size_width: VARINT_WIDTH_FIXED,
        }
    }

    /// The `Track_ID` the descriptor names.
    #[must_use]
    pub const fn track_id(&self) -> u32 {
        self.track_id
    }

    fn parse_body(body: &[u8], size_width: usize) -> Result<Self> {
        need_in(body, Self::BODY_LEN, "ES_ID_Inc Track_ID")?;
        Ok(Self {
            track_id: u32::from_be_bytes([body[0], body[1], body[2], body[3]]),
            size_width,
        })
    }
}

impl Serialize for EsIdInc {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        1 + self.size_width + Self::BODY_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "EsIdInc")?;
        let mut cursor = 0usize;
        buf[cursor] = TAG_ES_ID_INC;
        cursor += 1;
        write_varint_width(buf, &mut cursor, Self::BODY_LEN, self.size_width)?;
        buf[cursor..cursor + Self::BODY_LEN].copy_from_slice(&self.track_id.to_be_bytes());
        Ok(cursor + Self::BODY_LEN)
    }
}

/// `ObjectDescriptor` — ISO/IEC 14496-1:2010 §7.2.6.3.
///
/// In an MP4 file the `ObjectDescrTag` is written as `MP4_OD_Tag` (§7.2.6.3
/// note, ISO/IEC 14496-14:2003 §5.1.2), which [`ObjectDescriptorBox`] writes
/// and which this type accepts on parse. Every member this crate does not
/// model is carried in `members` as an opaque descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ObjectDescriptor {
    tag: DescriptorTag,
    object_descriptor_id: u16,
    url: Option<Vec<u8>>,
    members: Vec<ObjectDescriptorMember>,
    size_width: usize,
    /// The reserved bits below `URL_Flag` in the packed pair, carried as read.
    packed_reserved: u16,
}

impl ObjectDescriptor {
    /// Build an MP4 object descriptor (`MP4_OD_Tag`) for `id` with no members.
    #[must_use]
    pub const fn new(object_descriptor_id: u16) -> Self {
        Self {
            tag: DescriptorTag::Mp4ObjectDescriptor,
            object_descriptor_id,
            url: None,
            members: Vec::new(),
            size_width: 1,
            packed_reserved: 0,
        }
    }

    /// The descriptor's class tag, as read (`ObjectDescrTag` or `MP4_OD_Tag`).
    #[must_use]
    pub const fn tag(&self) -> DescriptorTag {
        self.tag
    }

    /// `ObjectDescriptorID` (10 bits).
    #[must_use]
    pub const fn object_descriptor_id(&self) -> u16 {
        self.object_descriptor_id
    }

    /// `URLstring`, when `URL_Flag` was set.
    #[must_use]
    pub fn url(&self) -> Option<&[u8]> {
        self.url.as_deref()
    }

    /// The descriptors that follow the fixed part, in wire order.
    #[must_use]
    pub fn members(&self) -> &[ObjectDescriptorMember] {
        &self.members
    }

    /// Append one member.
    #[must_use]
    pub fn with_member(mut self, member: ObjectDescriptorMember) -> Self {
        self.members.push(member);
        self
    }

    /// Parse the whole descriptor (tag, size, body).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let head = ObjectDescriptorHead::parse(bytes, false)?;
        if head.url_flag {
            let (&url_len, tail) =
                head.payload
                    .split_first()
                    .ok_or(Error::BufferTooShort(BufferTooShort {
                        need: OD_ID_LEN + 1,
                        have: OD_ID_LEN,
                        what: "ObjectDescriptor URLlength",
                    }))?;
            let len = usize::from(url_len);
            need_in(tail, len, "ObjectDescriptor URLstring")?;
            return Ok(Self {
                tag: head.tag,
                object_descriptor_id: head.object_descriptor_id,
                url: Some(tail[..len].to_vec()),
                members: Vec::new(),
                size_width: head.size_width,
                packed_reserved: head.packed_reserved,
            });
        }
        Ok(Self {
            tag: head.tag,
            object_descriptor_id: head.object_descriptor_id,
            url: None,
            members: head.members()?,
            size_width: head.size_width,
            packed_reserved: head.packed_reserved,
        })
    }

    fn body_len(&self) -> Result<usize> {
        let members: usize = self.members.iter().map(Serialize::serialized_len).sum();
        match &self.url {
            Some(url) => {
                let len = broadcast_core::len::fit_u8(url.len(), "ObjectDescriptor URLstring")?;
                Ok(OBJECT_DESCRIPTOR_FIXED_LEN + 1 + usize::from(len))
            }
            None => Ok(OBJECT_DESCRIPTOR_FIXED_LEN + members),
        }
    }

    fn write_tail(&self, buf: &mut [u8], cursor: usize) -> Result<usize> {
        let mut cursor = cursor;
        match &self.url {
            Some(url) => {
                buf[cursor] = broadcast_core::len::fit_u8(url.len(), "ObjectDescriptor URLstring")?;
                cursor += 1;
                buf[cursor..cursor + url.len()].copy_from_slice(url);
                Ok(cursor + url.len())
            }
            None => {
                for member in &self.members {
                    cursor += member.serialize_into(&mut buf[cursor..])?;
                }
                Ok(cursor)
            }
        }
    }
}

impl Serialize for ObjectDescriptor {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let body = self.body_len().unwrap_or(1);
        1 + self.size_width + body
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body = self.body_len()?;
        let need = 1 + self.size_width + body;
        need_out(buf, need, "ObjectDescriptor")?;
        let mut cursor = 0usize;
        buf[cursor] = self.tag.to_byte();
        cursor += 1;
        write_varint_width(buf, &mut cursor, body, self.size_width)?;
        // `ObjectDescriptorID`(10) + `URL_Flag`(1) + reserved(5).
        let packed = (self.object_descriptor_id << ID_HIGH_BITS)
            | if self.url.is_some() {
                OD_URL_FLAG_BIT
            } else {
                0
            }
            | self.packed_reserved;
        buf[cursor..cursor + OD_ID_LEN].copy_from_slice(&packed.to_be_bytes());
        cursor += OD_ID_LEN;
        self.write_tail(buf, cursor)
    }
}

/// `InitialObjectDescriptor` — ISO/IEC 14496-1:2010 §7.2.6.4.
///
/// The `iods` box carries this with its tag written as `MP4_IOD_Tag`
/// (ISO/IEC 14496-14:2003 §5.1.2). The profile/level indications are carried
/// as read, since their labels are audio/visual profiles defined elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct InitialObjectDescriptor {
    tag: DescriptorTag,
    object_descriptor_id: u16,
    url: Option<Vec<u8>>,
    inline_profile_level: bool,
    inline_profile_level_present: bool,
    profile_level: Option<ProfileLevelIndications>,
    members: Vec<ObjectDescriptorMember>,
    size_width: usize,
    /// The reserved bits below the two flags in the packed pair, carried as
    /// read.
    packed_reserved: u16,
}

/// The five profile/level indications an `InitialObjectDescriptor` carries
/// (§7.2.6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ProfileLevelIndications {
    od: u8,
    scene: u8,
    audio: u8,
    visual: u8,
    graphics: u8,
}

impl ProfileLevelIndications {
    /// Width of the five indications, in bytes.
    const LEN: usize = 5;

    /// Build one from the five fields, in §7.2.6.4 order.
    #[must_use]
    pub const fn new(od: u8, scene: u8, audio: u8, visual: u8, graphics: u8) -> Self {
        Self {
            od,
            scene,
            audio,
            visual,
            graphics,
        }
    }

    /// `ODProfileLevelIndication`.
    #[must_use]
    pub const fn od(&self) -> u8 {
        self.od
    }

    /// `sceneProfileLevelIndication`.
    #[must_use]
    pub const fn scene(&self) -> u8 {
        self.scene
    }

    /// `audioProfileLevelIndication`.
    #[must_use]
    pub const fn audio(&self) -> u8 {
        self.audio
    }

    /// `visualProfileLevelIndication`.
    #[must_use]
    pub const fn visual(&self) -> u8 {
        self.visual
    }

    /// `graphicsProfileLevelIndication`.
    #[must_use]
    pub const fn graphics(&self) -> u8 {
        self.graphics
    }

    fn parse(body: &[u8]) -> Result<Self> {
        need_in(
            body,
            Self::LEN,
            "InitialObjectDescriptor profile indications",
        )?;
        Ok(Self {
            od: body[0],
            scene: body[1],
            audio: body[2],
            visual: body[3],
            graphics: body[4],
        })
    }
}

impl InitialObjectDescriptor {
    /// Build an MP4 initial object descriptor (`MP4_IOD_Tag`) for `id` with the
    /// profile/level indications §7.2.6.4 requires when `URL_Flag` is clear.
    #[must_use]
    pub const fn new(
        object_descriptor_id: u16,
        inline_profile_level: bool,
        profile_level: ProfileLevelIndications,
    ) -> Self {
        Self {
            tag: DescriptorTag::Mp4InitialObjectDescriptor,
            object_descriptor_id,
            url: None,
            inline_profile_level,
            inline_profile_level_present: inline_profile_level,
            profile_level: Some(profile_level),
            members: Vec::new(),
            size_width: 1,
            packed_reserved: 0,
        }
    }

    /// The descriptor's class tag, as read.
    #[must_use]
    pub const fn tag(&self) -> DescriptorTag {
        self.tag
    }

    /// `ObjectDescriptorID` (10 bits).
    #[must_use]
    pub const fn object_descriptor_id(&self) -> u16 {
        self.object_descriptor_id
    }

    /// `includeInlineProfileLevelFlag`, which only an initial object
    /// descriptor that carries the profile indications has.
    #[must_use]
    pub const fn inline_profile_level(&self) -> bool {
        self.inline_profile_level
    }

    /// The profile/level indications, when `URL_Flag` was clear.
    #[must_use]
    pub const fn profile_level(&self) -> Option<ProfileLevelIndications> {
        self.profile_level
    }

    /// `URLstring`, when `URL_Flag` was set.
    #[must_use]
    pub fn url(&self) -> Option<&[u8]> {
        self.url.as_deref()
    }

    /// The descriptors that follow the fixed part, in wire order.
    #[must_use]
    pub fn members(&self) -> &[ObjectDescriptorMember] {
        &self.members
    }

    /// Append one member.
    #[must_use]
    pub fn with_member(mut self, member: ObjectDescriptorMember) -> Self {
        self.members.push(member);
        self
    }

    /// Parse the whole descriptor (tag, size, body).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let head = ObjectDescriptorHead::parse(bytes, true)?;
        if head.url_flag {
            let (&url_len, tail) =
                head.payload
                    .split_first()
                    .ok_or(Error::BufferTooShort(BufferTooShort {
                        need: OD_ID_LEN + 1,
                        have: OD_ID_LEN,
                        what: "InitialObjectDescriptor URLlength",
                    }))?;
            let len = usize::from(url_len);
            need_in(tail, len, "InitialObjectDescriptor URLstring")?;
            return Ok(Self {
                tag: head.tag,
                object_descriptor_id: head.object_descriptor_id,
                url: Some(tail[..len].to_vec()),
                inline_profile_level: head.inline_profile_level(),
                inline_profile_level_present: false,
                profile_level: None,
                members: Vec::new(),
                size_width: head.size_width,
                packed_reserved: head.packed_reserved,
            });
        }
        let (profile_level, members) = if head.payload.len() >= ProfileLevelIndications::LEN {
            (
                Some(ProfileLevelIndications::parse(head.payload)?),
                walk_members(&head.payload[ProfileLevelIndications::LEN..])?,
            )
        } else {
            (None, walk_members(head.payload)?)
        };
        Ok(Self {
            tag: head.tag,
            object_descriptor_id: head.object_descriptor_id,
            url: None,
            inline_profile_level: head.inline_profile_level(),
            inline_profile_level_present: true,
            profile_level,
            members,
            size_width: head.size_width,
            packed_reserved: head.packed_reserved,
        })
    }

    fn body_len(&self) -> Result<usize> {
        match &self.url {
            Some(url) => {
                let len =
                    broadcast_core::len::fit_u8(url.len(), "InitialObjectDescriptor URLstring")?;
                Ok(OBJECT_DESCRIPTOR_FIXED_LEN + 1 + usize::from(len))
            }
            None => {
                let profile = if self.profile_level.is_some() {
                    ProfileLevelIndications::LEN
                } else {
                    0
                };
                let members: usize = self.members.iter().map(Serialize::serialized_len).sum();
                Ok(OBJECT_DESCRIPTOR_FIXED_LEN + profile + members)
            }
        }
    }
}

impl Serialize for InitialObjectDescriptor {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let body = self.body_len().unwrap_or(1);
        1 + self.size_width + body
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let body = self.body_len()?;
        let need = 1 + self.size_width + body;
        need_out(buf, need, "InitialObjectDescriptor")?;
        let mut cursor = 0usize;
        buf[cursor] = self.tag.to_byte();
        cursor += 1;
        write_varint_width(buf, &mut cursor, body, self.size_width)?;
        // `ObjectDescriptorID`(10) + `URL_Flag`(1) +
        // `includeInlineProfileLevelFlag`(1) + reserved(4).
        let packed = (self.object_descriptor_id << ID_HIGH_BITS)
            | if self.url.is_some() {
                OD_URL_FLAG_BIT
            } else {
                0
            }
            | if self.inline_profile_level_present && self.inline_profile_level {
                IOD_INLINE_PROFILE_LEVEL_BIT
            } else {
                0
            }
            | self.packed_reserved;
        buf[cursor..cursor + OD_ID_LEN].copy_from_slice(&packed.to_be_bytes());
        cursor += OD_ID_LEN;
        match (&self.url, self.profile_level) {
            (Some(url), _) => {
                buf[cursor] =
                    broadcast_core::len::fit_u8(url.len(), "InitialObjectDescriptor URLstring")?;
                cursor += 1;
                buf[cursor..cursor + url.len()].copy_from_slice(url);
                cursor += url.len();
            }
            (None, profile) => {
                if let Some(profile) = profile {
                    buf[cursor..cursor + ProfileLevelIndications::LEN].copy_from_slice(&[
                        profile.od,
                        profile.scene,
                        profile.audio,
                        profile.visual,
                        profile.graphics,
                    ]);
                    cursor += ProfileLevelIndications::LEN;
                }
                for member in &self.members {
                    cursor += member.serialize_into(&mut buf[cursor..])?;
                }
            }
        }
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// EsdsBox — FullBox('esds', 0, 0) — ISO/IEC 14496-14 §5.6 (L452)
// ---------------------------------------------------------------------------

/// `ESDBox` — the `esds` FullBox wrapping an `ES_Descriptor`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct EsdsBox {
    /// The contained `ES_Descriptor`.
    pub es_descriptor: ESDescriptor,
}

/// The `ES_ID` the workspace's demuxers give the single audio elementary
/// stream of an `esds` they build.
pub const AUDIO_ES_ID: u16 = 1;

impl EsdsBox {
    /// The `esds` of one elementary stream: its `ES_ID`, the
    /// `objectTypeIndication`/`streamType` of its decoder configuration, the
    /// declared peak and average bit rates (`0` when unknown) and the
    /// `DecoderSpecificInfo` bytes when the stream has them, with the MP4
    /// storage `SLConfigDescriptor` (ISO/IEC 14496-14 §3.1.2).
    #[must_use]
    pub fn for_stream(
        es_id: u16,
        object_type_indication: u8,
        stream_type: u8,
        max_bitrate: u32,
        avg_bitrate: u32,
        decoder_specific_info: Option<Vec<u8>>,
    ) -> Self {
        Self::new(ESDescriptor::new(
            es_id,
            0,
            Some(DecoderConfigDescriptor::new(
                object_type_indication,
                stream_type,
                false,
                0,
                max_bitrate,
                avg_bitrate,
                decoder_specific_info.map(DecoderSpecificInfo::new),
            )),
            Some(SLConfigDescriptor::predefined_two()),
        ))
    }

    /// The `DecoderSpecificInfo` payload (for AAC, the `AudioSpecificConfig`
    /// bytes), if the `DecoderConfigDescriptor` carries one.
    pub fn decoder_specific_info_data(&self) -> Option<&[u8]> {
        self.es_descriptor
            .decoder_config
            .as_ref()
            .and_then(|dc| dc.decoder_specific_info.as_ref())
            .map(|dsi| dsi.data.as_slice())
    }

    /// The `DecoderSpecificInfo` payload, or the one "no DSI in `esds`" error
    /// every consumer reports (audit r05-O6 / #1141: `dash`, `ts_mux` and
    /// `smooth` each carried their own lookup + message).
    pub fn require_decoder_specific_info(&self) -> Result<&[u8]> {
        self.decoder_specific_info_data()
            .ok_or(Error::UnexpectedBox {
                expected: "DecoderSpecificInfo (AudioSpecificConfig) in esds",
            })
    }

    /// Parse from the full box bytes (header + body).
    pub fn parse_box(data: &[u8]) -> Result<Self> {
        let header = BoxHeader::parse(data)?;
        if !header.box_type.is(b"esds") {
            return Err(Error::InvalidValue(InvalidValue {
                field: "box_type",
                value: header.box_type.to_u32() as u64,
                reason: "expected 'esds'",
            }));
        }
        // ISO/IEC 14496-12:2026 §4.2: size == 0 means the box extends to the end of
        // the enclosing data; a declared size past `data` is rejected (r04-C4).
        let end = match header.size {
            0 => data.len(),
            size => usize::try_from(size).unwrap_or(usize::MAX),
        };
        // A caller may hand in a buffer longer than the box; the body ends
        // where the box does, never at the enclosing container's end.
        let body =
            data.get(header.header_size()..end.min(data.len()))
                .ok_or(Error::BufferTooShort(BufferTooShort {
                    need: end,
                    have: data.len(),
                    what: "esds box body",
                }))?;
        Self::parse_body(body)
    }

    /// Parse from the box body bytes (after the BoxHeader).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        // FullBox header: version(1) + flags(3)
        need_in(body, FULLBOX_EXTRA_SIZE, "esds FullBox header")?;
        let payload = &body[FULLBOX_EXTRA_SIZE..];

        // The payload is a single ES_Descriptor: tag + expandable size + body.
        // `ESDescriptor::parse` now reads that framing itself (the same bytes
        // `Serialize` writes — #1148), and records the size-varint width it
        // was authored with for re-serialization (r04-W24).
        let es_descriptor = ESDescriptor::parse(payload)?;

        Ok(Self { es_descriptor })
    }

    /// Create a new `EsdsBox` from an `ES_Descriptor`.
    pub fn new(es_descriptor: ESDescriptor) -> Self {
        Self { es_descriptor }
    }
}

impl Serialize for EsdsBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + self.es_descriptor.serialized_len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "EsdsBox")?;
        let mut cursor = 0usize;
        // Box header
        cursor += crate::box_types::write_box_header(buf, b"esds", need)?;
        // FullBox: version=0, flags=0
        buf[cursor..cursor + core::mem::size_of::<u32>()]
            .copy_from_slice(&[0u8; core::mem::size_of::<u32>()]);
        cursor += core::mem::size_of::<u32>();
        // ES_Descriptor
        cursor += self.es_descriptor.serialize_into(&mut buf[cursor..])?;
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// MPEG4ExtensionDescriptorsBox — Box('m4ds') — ISO/IEC 14496-15:2017 §5.4.2.1
// ---------------------------------------------------------------------------

/// The MPEG-4 extension descriptors box — ISO/IEC 14496-15:2017 §5.4.2.1.2.
///
/// An `avc1`/`avc3` (or `avc2`/`avc4`) sample entry may carry an `m4ds` box
/// holding up to 255 descriptors that belong in the `ElementaryStreamDescriptor`
/// when the stream is used in an MPEG-4 systems context. They are not
/// `SLConfigDescriptor` or `DecoderConfigDescriptor` (§5.4.2.1.3), so each is
/// carried through the `esds` descriptor vocabulary ([`Descriptor`]) exactly as
/// its tag names it, and a tag this crate does not model stays verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Mpeg4ExtensionDescriptorsBox {
    descriptors: Vec<Descriptor>,
}

impl Mpeg4ExtensionDescriptorsBox {
    /// The box type.
    pub const FOURCC: [u8; BOX_TYPE_SIZE] = *b"m4ds";

    /// Build a box carrying `descriptors`.
    #[must_use]
    pub fn new(descriptors: Vec<Descriptor>) -> Self {
        Self { descriptors }
    }

    /// The descriptors, in wire order.
    #[must_use]
    pub fn descriptors(&self) -> &[Descriptor] {
        &self.descriptors
    }

    /// Parse the box body (after the 8-byte box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let mut cursor = 0usize;
        let mut descriptors = Vec::new();
        while cursor < body.len() {
            let descriptor = parse_descriptor(&body[cursor..])?;
            cursor += descriptor.serialized_len();
            descriptors.push(descriptor);
        }
        Ok(Self { descriptors })
    }

    /// Parse a whole box, header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if !item.four_cc().eq(&Self::FOURCC) {
            return Err(Error::UnexpectedBox { expected: "m4ds" });
        }
        Self::parse_body(item.payload())
    }
}

impl<'a> Parse<'a> for Mpeg4ExtensionDescriptorsBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for Mpeg4ExtensionDescriptorsBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let body: usize = self
            .descriptors
            .iter()
            .map(Descriptor::serialized_len)
            .sum();
        box_len(BOX_HEADER_MIN_SIZE + body)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Mpeg4ExtensionDescriptorsBox")?;
        let mut cursor = write_box_header(buf, &Self::FOURCC, need)?;
        for descriptor in &self.descriptors {
            cursor += descriptor.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// ObjectDescriptorBox — FullBox('iods', 0, 0) — ISO/IEC 14496-14:2003 §5.1
// ---------------------------------------------------------------------------

/// The object descriptor box — ISO/IEC 14496-14:2003 §5.1.
///
/// The body is one `ObjectDescriptor` or `InitialObjectDescriptor`
/// (ISO/IEC 14496-1:2010 §7.2.6.3, §7.2.6.4) whose tag is written as
/// `MP4_OD_Tag` or `MP4_IOD_Tag` (§5.1.2), and whose `ES_Descriptor`s are
/// usually replaced by `ES_ID_Inc` descriptors naming a track. Both tags are
/// accepted, so an OD track's descriptor that this crate does not model is
/// still carried through [`Descriptor::Opaque`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ObjectDescriptorBox {
    version: u8,
    flags: u32,
    descriptor: Descriptor,
    size_width: usize,
}

impl ObjectDescriptorBox {
    /// The box type.
    pub const FOURCC: [u8; BOX_TYPE_SIZE] = *b"iods";

    /// Build one from an object or initial object descriptor.
    #[must_use]
    pub const fn new(descriptor: Descriptor) -> Self {
        Self {
            version: 0,
            flags: 0,
            descriptor,
            size_width: 1,
        }
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// The object descriptor the box carries.
    #[must_use]
    pub const fn descriptor(&self) -> &Descriptor {
        &self.descriptor
    }

    /// Parse from the box body (after the 8-byte box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, FULLBOX_EXTRA_SIZE, "iods FullBox header")?;
        let version = body[0];
        let flags = Reader::at(body, 1).u24("u24 field")?;
        let payload = &body[FULLBOX_EXTRA_SIZE..];
        need_in(payload, 1, "iods descriptor tag")?;
        let (size_width, _) = descriptor_header(payload)?;
        let descriptor = parse_descriptor(payload)?;

        Ok(Self {
            version,
            flags,
            descriptor,
            size_width,
        })
    }

    fn body_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + self.descriptor.serialized_len()
    }

    /// The descriptor bytes with the size varint its author wrote, so a size
    /// width GPAC's one-byte form or ffmpeg's four-byte form used is written
    /// back unchanged.
    fn descriptor_region(&self) -> Result<Vec<u8>> {
        let mut out = alloc::vec![0u8; self.descriptor.serialized_len()];
        let written = self.descriptor.serialize_into(&mut out)?;
        out.truncate(written);
        Ok(out)
    }
}

impl<'a> Parse<'a> for ObjectDescriptorBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if !item.four_cc().eq(&Self::FOURCC) {
            return Err(Error::UnexpectedBox { expected: "iods" });
        }
        Self::parse_body(item.payload())
    }
}

impl Serialize for ObjectDescriptorBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let descriptor = self.descriptor_region()?;
        let body = FULLBOX_EXTRA_SIZE + descriptor.len();
        need_out(
            buf,
            box_len(BOX_HEADER_MIN_SIZE + body),
            "ObjectDescriptorBox",
        )?;
        let mut cursor = write_full_box_header(
            buf,
            &Self::FOURCC,
            BOX_HEADER_MIN_SIZE + body,
            self.version,
            self.flags,
            false,
        )?;
        buf[cursor..cursor + descriptor.len()].copy_from_slice(&descriptor);
        cursor += descriptor.len();
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// ``mp4v``/``mp4a``/``mp4s``/``m4ae`` — ISO/IEC 14496-14 §5.6
// ---------------------------------------------------------------------------

/// Parse an `esds` child box, writing its header back around its payload.
fn esds_from_child(child: &crate::box_support::OpaqueBox) -> Option<EsdsBox> {
    let len = BOX_HEADER_MIN_SIZE + child.data.len();
    let mut bytes = alloc::vec![0u8; len];
    write_box_header(&mut bytes, &child.box_type, len).ok()?;
    bytes[BOX_HEADER_MIN_SIZE..].copy_from_slice(&child.data);
    EsdsBox::parse_box(&bytes).ok()
}

/// An MPEG-4 audio sample entry: the enhancement-layer entry `m4ae`
/// (ISO/IEC 14496-14:2020 §5.6) or the plain `mp4a` the crate already types
/// as [`crate::init_segment::Mp4aSampleEntry`].
///
/// Both are an `AudioSampleEntry` whose children start with the `esds` box;
/// `m4ae` marks a track that cannot be decoded without the audio track its
/// `dpnd` track reference names. The entry's fields and children are carried
/// verbatim, so a real file round-trips.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Mp4AudioEnhancementSampleEntry {
    entry: crate::init_segment::ParsedAudioSampleEntry,
}

impl Mp4AudioEnhancementSampleEntry {
    /// The box type.
    pub const FOURCC: [u8; BOX_TYPE_SIZE] = *b"m4ae";
    /// The `esds` box type.
    const ESDS: [u8; BOX_TYPE_SIZE] = *b"esds";

    /// Build a mono entry at `sample_rate_hz` with no children.
    #[must_use]
    pub fn new(sample_rate_hz: u16) -> Self {
        Self {
            entry: crate::init_segment::ParsedAudioSampleEntry {
                reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
                entry_version: 0,
                reserved_1: [0; crate::init_segment::AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
                data_reference_index: DATA_REFERENCE_INDEX_SELF,
                channelcount: 1,
                samplesize: SAMPLE_SIZE_16,
                compression_id_and_packet_size: [0; core::mem::size_of::<u32>()],
                samplerate: u32::from(sample_rate_hz) << SAMPLERATE_INTEGER_SHIFT,
                quicktime: None,
                config_boxes: Vec::new(),
                trailing: Vec::new(),
            },
        }
    }

    /// `channelcount`.
    #[must_use]
    pub const fn channelcount(&self) -> u16 {
        self.entry.channelcount
    }

    /// The 16.16 `samplerate` field as written.
    #[must_use]
    pub const fn samplerate(&self) -> u32 {
        self.entry.samplerate
    }

    /// Every child box after the fixed part, verbatim.
    #[must_use]
    pub fn config_boxes(&self) -> &[crate::box_support::OpaqueBox] {
        &self.entry.config_boxes
    }

    /// The `esds` box this entry carries, parsed (§5.6.1: it is mandatory).
    #[must_use]
    pub fn esds(&self) -> Option<EsdsBox> {
        self.entry
            .config_boxes
            .iter()
            .find(|b| b.box_type == Self::ESDS)
            .and_then(esds_from_child)
    }

    /// Parse an `m4ae` entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let compact = compact_form(bytes)?;
        let item = parse_box(&compact)?.0;
        if !item.four_cc().eq(&Self::FOURCC) {
            return Err(Error::UnexpectedBox { expected: "m4ae" });
        }
        Ok(Self {
            entry: crate::init_segment::parse_audio_sample_entry(
                &compact,
                "MPEG-4 audio enhancement sample entry",
            )?,
        })
    }
}

impl<'a> Parse<'a> for Mp4AudioEnhancementSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for Mp4AudioEnhancementSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        crate::init_segment::audio_sample_entry_serialized_len(
            &self.entry.quicktime,
            &self.entry.config_boxes,
            &self.entry.trailing,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        crate::init_segment::serialize_audio_sample_entry(
            buf,
            crate::init_segment::AudioSampleEntryFields {
                fourcc: &Self::FOURCC,
                reserved: self.entry.reserved,
                entry_version: self.entry.entry_version,
                reserved_1: self.entry.reserved_1,
                data_reference_index: self.entry.data_reference_index,
                channelcount: self.entry.channelcount,
                samplesize: self.entry.samplesize,
                compression_id_and_packet_size: self.entry.compression_id_and_packet_size,
                samplerate: self.entry.samplerate,
                quicktime: &self.entry.quicktime,
                config_boxes: &self.entry.config_boxes,
                trailing: &self.entry.trailing,
            },
        )
    }
}

/// The MPEG-4 generic sample entry (`mp4s`) — ISO/IEC 14496-14:2003 §5.6.
///
/// `SampleEntry`'s six reserved bytes and `data_reference_index`, then the
/// `esds` box. It describes every MPEG-4 stream that is neither visual nor
/// audio.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Mp4sSampleEntry {
    data_reference_index: u16,
    children: Vec<crate::box_support::OpaqueBox>,
}

impl Mp4sSampleEntry {
    /// The box type.
    pub const FOURCC: [u8; BOX_TYPE_SIZE] = *b"mp4s";
    /// The `esds` box type.
    const ESDS: [u8; BOX_TYPE_SIZE] = *b"esds";

    /// Build an entry with no children and data reference 1.
    #[must_use]
    pub fn new() -> Self {
        Self {
            data_reference_index: DATA_REFERENCE_INDEX_SELF,
            children: Vec::new(),
        }
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// Every child box after the fixed part, verbatim.
    #[must_use]
    pub fn children(&self) -> &[crate::box_support::OpaqueBox] {
        &self.children
    }

    /// The `esds` box this entry carries, parsed (§5.6.1: it is mandatory).
    #[must_use]
    pub fn esds(&self) -> Option<EsdsBox> {
        self.children
            .iter()
            .find(|b| b.box_type == Self::ESDS)
            .and_then(esds_from_child)
    }

    /// Parse a whole entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let compact = compact_form(bytes)?;
        let item = parse_box(&compact)?.0;
        if !item.four_cc().eq(&Self::FOURCC) {
            return Err(Error::UnexpectedBox { expected: "mp4s" });
        }
        let body = item.payload();
        need_in(
            body,
            SAMPLE_ENTRY_RESERVED_LEN + core::mem::size_of::<u16>(),
            "mp4s",
        )?;
        let data_reference_index = Reader::at(body, SAMPLE_ENTRY_RESERVED_LEN).u16("u16 field")?;
        let (children, _) = crate::box_support::capture_children(
            &body[SAMPLE_ENTRY_RESERVED_LEN + core::mem::size_of::<u16>()..],
        )
        .into_parts();
        Ok(Self {
            data_reference_index,
            children,
        })
    }

    fn body_len(&self) -> usize {
        SAMPLE_ENTRY_RESERVED_LEN
            + core::mem::size_of::<u16>()
            + self
                .children
                .iter()
                .map(crate::box_support::OpaqueBox::serialized_len)
                .sum::<usize>()
    }
}

impl Default for Mp4sSampleEntry {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> Parse<'a> for Mp4sSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for Mp4sSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "Mp4sSampleEntry")?;
        let mut cursor =
            write_box_header(buf, &Self::FOURCC, BOX_HEADER_MIN_SIZE + self.body_len())?;
        buf[cursor..cursor + SAMPLE_ENTRY_RESERVED_LEN].fill(0);
        cursor += SAMPLE_ENTRY_RESERVED_LEN;
        buf[cursor..cursor + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.data_reference_index.to_be_bytes());
        cursor += core::mem::size_of::<u16>();
        for (index, child) in self.children.iter().enumerate() {
            cursor +=
                child.serialize_child_into(&mut buf[cursor..], index + 1 == self.children.len())?;
        }
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn for_stream_builds_the_audio_esds_every_demuxer_needs() {
        let asc = alloc::vec![0x12, 0x08];
        let esds = EsdsBox::for_stream(
            AUDIO_ES_ID,
            OTI_MPEG4_AUDIO,
            STREAM_TYPE_AUDIO,
            0,
            0,
            Some(asc.clone()),
        );
        let bytes = esds.try_to_bytes().expect("serialise");
        let parsed = EsdsBox::parse_box(&bytes).expect("parse back");
        assert_eq!(parsed, esds);
        assert_eq!(parsed.es_descriptor.es_id, AUDIO_ES_ID);
        assert_eq!(parsed.decoder_specific_info_data(), Some(&asc[..]));
        assert_eq!(
            parsed.es_descriptor.sl_config,
            Some(SLConfigDescriptor::predefined_two())
        );
        let bare = EsdsBox::for_stream(
            AUDIO_ES_ID,
            OTI_MPEG1_AUDIO,
            STREAM_TYPE_AUDIO,
            128_000,
            128_000,
            None,
        );
        assert_eq!(bare.decoder_specific_info_data(), None);
    }

    const IODS_BOX_GPAC: &[u8] = &[
        0x00, 0x00, 0x00, 0x15, b'i', b'o', b'd', b's', 0x00, 0x00, 0x00, 0x00, 0x10, 0x07, 0x00,
        0x4f, 0xff, 0xff, 0x28, 0x01, 0xff,
    ];

    #[test]
    fn gpac_initial_object_descriptor_round_trips_byte_exact() {
        let iods = ObjectDescriptorBox::parse(IODS_BOX_GPAC).expect("parse GPAC iods");
        assert_eq!(iods.version(), 0);
        let Descriptor::InitialObject(iod) = iods.descriptor() else {
            panic!("iods must carry an initial object descriptor");
        };
        assert_eq!(iod.tag(), DescriptorTag::Mp4InitialObjectDescriptor);
        assert_eq!(iod.object_descriptor_id(), 1, "{iod:?} {IODS_BOX_GPAC:?}");
        assert!(!iod.inline_profile_level());
        let profile = iod.profile_level().expect("profile indications");
        assert_eq!(profile.od(), 0xff);
        assert_eq!(profile.scene(), 0xff);
        assert_eq!(profile.audio(), 0x28);
        assert_eq!(profile.visual(), 0x01);
        assert_eq!(profile.graphics(), 0xff);
        assert!(iod.members().is_empty());

        let mut buf = alloc::vec![0u8; iods.serialized_len()];
        let n = iods.serialize_into(&mut buf).expect("serialize");
        assert_eq!(&buf[..n], IODS_BOX_GPAC);
    }

    fn es_id_inc_bytes(track: u32) -> alloc::vec::Vec<u8> {
        alloc::vec![0x0e, 0x80, 0x80, 0x80, 0x04]
            .into_iter()
            .chain(track.to_be_bytes())
            .collect()
    }

    #[test]
    fn object_descriptor_carries_track_references() {
        let member = ObjectDescriptorMember::EsIdInc(EsIdInc::new(2));
        let object = ObjectDescriptor::new(1).with_member(member);
        let descriptor = Descriptor::Object(object);
        let iods = ObjectDescriptorBox::new(descriptor);
        let mut buf = alloc::vec![0u8; iods.serialized_len()];
        let n = iods.serialize_into(&mut buf).expect("serialize");
        let bytes = &buf[..n];

        let parsed = ObjectDescriptorBox::parse(bytes).expect("parse");
        let Descriptor::Object(object) = parsed.descriptor() else {
            panic!("expected an object descriptor");
        };
        assert_eq!(object.object_descriptor_id(), 1);
        assert_eq!(object.members().len(), 1);
        let ObjectDescriptorMember::EsIdInc(inc) = &object.members()[0] else {
            panic!("expected an ES_ID_Inc member");
        };
        assert_eq!(inc.track_id(), 2);
        assert_eq!(bytes.last().copied(), Some(2), "{bytes:?}");

        let mut again = alloc::vec![0u8; parsed.serialized_len()];
        let m = parsed.serialize_into(&mut again).expect("serialize");
        assert_eq!(&again[..m], bytes);
    }

    #[test]
    fn descriptor_tags_label_the_table() {
        let expected = [
            (0x01, DescriptorTag::ObjectDescriptor, "ObjectDescrTag"),
            (
                0x02,
                DescriptorTag::InitialObjectDescriptor,
                "InitialObjectDescrTag",
            ),
            (0x03, DescriptorTag::ESDescriptor, "ES_DescrTag"),
            (0x04, DescriptorTag::DecoderConfig, "DecoderConfigDescrTag"),
            (
                0x05,
                DescriptorTag::DecoderSpecificInfo,
                "DecSpecificInfoTag",
            ),
            (0x06, DescriptorTag::SLConfig, "SLConfigDescrTag"),
            (0x0e, DescriptorTag::EsIdInc, "ES_ID_IncTag"),
            (
                0x10,
                DescriptorTag::Mp4InitialObjectDescriptor,
                "MP4_IOD_Tag",
            ),
            (0x11, DescriptorTag::Mp4ObjectDescriptor, "MP4_OD_Tag"),
            (0x69, DescriptorTag::M4MuxChannel, "M4MuxChannelDescrTag"),
        ];
        for (byte, tag, label) in expected {
            assert_eq!(DescriptorTag::from_byte(byte), tag);
            assert_eq!(tag.to_byte(), byte);
            assert_eq!(tag.name(), label);
        }
        assert_eq!(DescriptorTag::from_byte(0x15), DescriptorTag::Other(0x15));
        assert_eq!(DescriptorTag::Other(0x15).name(), "other");
    }

    #[test]
    fn an_unmodelled_descriptor_is_carried_verbatim() {
        let mut body = alloc::vec![0x12, 0x03, 1, 2, 3];
        body.extend_from_slice(&es_id_inc_bytes(7));
        let member_region = &body[..];
        let member = ObjectDescriptorMember::parse(member_region).expect("first member");
        assert_eq!(member.tag(), DescriptorTag::IplPointerRef);
        assert_eq!(member.serialized_len(), 5);
    }

    #[test]
    fn m4ae_entry_round_trips() {
        let entry = Mp4AudioEnhancementSampleEntry::new(48000);
        let mut buf = alloc::vec![0u8; entry.serialized_len()];
        let n = entry.serialize_into(&mut buf).expect("serialize");
        assert_eq!(&buf[4..8], b"m4ae");
        let parsed = Mp4AudioEnhancementSampleEntry::parse(&buf[..n]).expect("parse");
        assert_eq!(parsed, entry);
        assert_eq!(parsed.channelcount(), 1);
        assert!(parsed.esds().is_none());
    }

    #[test]
    fn mp4s_entry_round_trips() {
        let entry = Mp4sSampleEntry::new();
        let mut buf = alloc::vec![0u8; entry.serialized_len()];
        let n = entry.serialize_into(&mut buf).expect("serialize");
        assert_eq!(&buf[4..8], b"mp4s");
        let parsed = Mp4sSampleEntry::parse(&buf[..n]).expect("parse");
        assert_eq!(parsed, entry);
        assert_eq!(parsed.data_reference_index(), 1);
    }

    use broadcast_core::error::InvalidValue;

    use super::*;
    use alloc::vec;

    /// #1129: `bufferSizeDB` is 24 bits; a wider value must error, not lose its
    /// top byte.
    #[test]
    fn buffer_size_db_over_24_bits_is_rejected() {
        let mut d = DecoderConfigDescriptor::new(0x40, 5, false, 0x0100_0000, 0, 0, None);
        let mut buf = vec![0u8; d.serialized_len()];
        assert!(matches!(
            d.serialize_into(&mut buf),
            Err(crate::error::Error::FieldOverflow(..))
        ));
        d.buffer_size_db = 0x00FF_FFFF;
        assert!(d.serialize_into(&mut buf).is_ok());
        assert_eq!(&buf[7..10], &[0xFF, 0xFF, 0xFF][..], "full 24 bits kept");
    }

    #[test]
    fn test_parse_varint_accepts_1_to_4_byte_forms() {
        // parse_varint must accept any 1–4 byte width (minimal or expanded).
        let cases: &[(&[u8], usize, usize)] = &[
            (&[0x00], 0, 1),
            (&[0x7F], 0x7F, 1),
            (&[0x81, 0x00], 0x80, 2),
            (&[0xFF, 0x7F], 0x3FFF, 2),
            (&[0x81, 0x80, 0x00], 0x4000, 3),
            // expanded 4-byte forms as written by ffmpeg/real muxers:
            (&[0x80, 0x80, 0x80, 0x25], 0x25, 4),
            (&[0x80, 0x80, 0x80, 0x01], 0x01, 4),
            (&[0xFF, 0xFF, 0xFF, 0x7F], 0x0FFF_FFFF, 4),
        ];
        for &(bytes, val, consumed) in cases {
            let mut c = 0usize;
            let (decoded, n) = parse_varint(bytes, &mut c).unwrap();
            assert_eq!(decoded, val, "parse {bytes:02x?}");
            assert_eq!(c, consumed, "cursor for {bytes:02x?}");
            assert_eq!(n, consumed, "consumed for {bytes:02x?}");
        }
    }

    #[test]
    fn test_write_varint_width_is_4_byte_expanded_and_round_trips() {
        // Width 4 always emits the 4-byte expanded form (matches ffmpeg).
        for &val in &[0usize, 1, 0x25, 0x17, 5, 0x4000, 0x0FFF_FFFF] {
            let mut buf = [0u8; 4];
            let mut c = 0usize;
            write_varint_width(&mut buf, &mut c, val, 4).unwrap();
            assert_eq!(c, 4, "width-4 varint is always 4 bytes for {val}");
            // high bit set on first three bytes, clear on last
            assert_eq!(buf[0] & 0x80, 0x80);
            assert_eq!(buf[3] & 0x80, 0x00);
            let mut rc = 0usize;
            let (decoded, _) = parse_varint(&buf, &mut rc).unwrap();
            assert_eq!(decoded, val, "round-trip {val}");
        }
    }

    /// r04-W24: the minimal 1-byte form GPAC/Apple/Bento4 emit must be
    /// reproduced at the same width, not grown to 4.
    #[test]
    fn test_write_varint_width_preserves_minimal_width() {
        for &(val, width) in &[
            (0usize, 1usize),
            (0x25, 1),
            (0x80, 2),
            (0x3FFF, 2),
            (0x4000, 3),
        ] {
            let mut buf = [0u8; 4];
            let mut c = 0usize;
            write_varint_width(&mut buf, &mut c, val, width).unwrap();
            assert_eq!(c, width, "value {val} written in {width} byte(s)");
            let mut rc = 0usize;
            let (decoded, used) = parse_varint(&buf[..c], &mut rc).unwrap();
            assert_eq!(decoded, val);
            assert_eq!(used, width, "parsed width matches written width");
        }
        // A value too large for the recorded width is an error, never a wrap.
        let mut buf = [0u8; 4];
        let mut c = 0usize;
        let err = write_varint_width(&mut buf, &mut c, 0x80, 1).unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "descriptor size varint width",
                    ..
                })
            ),
            "{err:?}"
        );
        let err = write_varint_width(&mut buf, &mut c, 0, 0).unwrap_err();
        assert!(matches!(err, Error::InvalidValue(..)), "{err:?}");
        let err = write_varint_width(&mut buf, &mut c, MAX_DESCRIPTOR_SIZE + 1, 4).unwrap_err();
        assert!(matches!(err, Error::FieldOverflow(_)), "{err:?}");
    }

    /// A real `esds` box, extracted by muxing the audio of
    /// `fixtures/ts/h264-aac.ts` (AAC-LC, 44.1 kHz, mono) to MP4 with ffmpeg.
    /// It carries the 4-byte-expanded (`80 80 80 xx`) descriptor size form and
    /// real max/avg bitrates — value-verifying the parser against 14496-1 §7.2.6
    /// on data this crate did not author.
    #[rustfmt::skip]
    const REAL_ESDS_BOX_AAC: &[u8] = &[
        0x00, 0x00, 0x00, 0x33, 0x65, 0x73, 0x64, 0x73, // box size 51 + 'esds'
        0x00, 0x00, 0x00, 0x00,                         // FullBox version/flags
        0x03, 0x80, 0x80, 0x80, 0x22,                   // ES_DescrTag, size 0x22
        0x00, 0x01,                                     // ES_ID = 1
        0x00,                                           // flags = 0
        0x04, 0x80, 0x80, 0x80, 0x14,                   // DecoderConfigDescrTag, size 0x14
        0x40,                                           // objectTypeIndication = MPEG-4 Audio
        0x15,                                           // streamType(5=Audio)<<2 | upStream | rsvd
        0x00, 0x00, 0x00,                               // bufferSizeDB
        0x00, 0x01, 0x80, 0x7d,                         // maxBitrate
        0x00, 0x01, 0x77, 0x0d,                         // avgBitrate
        0x05, 0x80, 0x80, 0x80, 0x02,                   // DecSpecificInfoTag, size 2
        0x12, 0x08,                                     // AudioSpecificConfig (AAC-LC 44.1k mono)
        0x06, 0x80, 0x80, 0x80, 0x01,                   // SLConfigDescrTag, size 1
        0x02,                                           // predefined = 2 (MP4)
    ];

    #[test]
    fn real_esds_box_round_trips_byte_exact() {
        let esds = EsdsBox::parse_box(REAL_ESDS_BOX_AAC).expect("parse real esds");
        assert_eq!(esds.es_descriptor.es_id, 1);
        let dc = esds
            .es_descriptor
            .decoder_config
            .as_ref()
            .expect("decoder config");
        assert_eq!(dc.object_type_indication.0, 0x40, "AAC OTI");
        assert_eq!(dc.stream_type.0, 5, "AudioStream");
        assert_eq!(dc.max_bitrate, 0x0001_807d);
        assert_eq!(dc.avg_bitrate, 0x0001_770d);
        assert_eq!(
            dc.decoder_specific_info.as_ref().expect("dsi").data,
            &[0x12, 0x08],
            "AudioSpecificConfig"
        );

        // Byte-exact round-trip on real ffmpeg-authored bytes.
        let mut buf = vec![0u8; esds.serialized_len()];
        let n = esds.serialize_into(&mut buf).expect("serialize");
        assert_eq!(&buf[..n], REAL_ESDS_BOX_AAC, "real esds must round-trip");
    }

    /// r04-W24: an `esds` authored with *minimal* 1-byte descriptor sizes
    /// (GPAC/Apple/Bento4 output) must re-serialize at the same width. Unfixed,
    /// `write_varint_fixed` always emitted the 4-byte expanded form, so the box
    /// grew on every round trip.
    #[test]
    fn minimal_width_esds_round_trips_byte_exact() {
        // Same content as REAL_ESDS_BOX_AAC but with 1-byte size varints.
        // DecoderConfigDescr body = 13 fixed + (tag 0x05 + size + 2) = 17;
        // ES_Descr body = 3 + 19 + 3 = 25; box = 8 + 4 + 27 = 39.
        #[rustfmt::skip]
        let minimal: &[u8] = &[
            0x00, 0x00, 0x00, 0x27, 0x65, 0x73, 0x64, 0x73, // box size 39 + 'esds'
            0x00, 0x00, 0x00, 0x00,                         // FullBox version/flags
            0x03, 0x19,                                     // ES_DescrTag, size 25
            0x00, 0x01,                                     // ES_ID = 1
            0x00,                                           // flags = 0
            0x04, 0x11,                                     // DecoderConfigDescrTag, size 17
            0x40,                                           // objectTypeIndication = MPEG-4 Audio
            0x15,                                           // streamType(5=Audio)<<2 | upStream | rsvd
            0x00, 0x00, 0x00,                               // bufferSizeDB
            0x00, 0x01, 0x80, 0x7d,                         // maxBitrate
            0x00, 0x01, 0x77, 0x0d,                         // avgBitrate
            0x05, 0x02,                                     // DecSpecificInfoTag, size 2
            0x12, 0x08,                                     // AudioSpecificConfig
            0x06, 0x01,                                     // SLConfigDescrTag, size 1
            0x02,                                           // predefined = 2 (MP4)
        ];
        let esds = EsdsBox::parse_box(minimal).expect("parse minimal-width esds");
        assert_eq!(esds.serialized_len(), minimal.len());
        let mut out = vec![0u8; esds.serialized_len()];
        let n = esds.serialize_into(&mut out).expect("serialize");
        assert_eq!(n, minimal.len());
        assert_eq!(
            &out[..n],
            minimal,
            "minimal-width esds must round-trip exactly"
        );
        // The recorded widths are 1, not the default 4.
        let dc = esds.es_descriptor.decoder_config.as_ref().unwrap();
        assert_eq!(esds.es_descriptor.size_width, 1);
        assert_eq!(dc.size_width, 1);
        assert_eq!(dc.decoder_specific_info.as_ref().unwrap().size_width, 1);
        assert_eq!(esds.es_descriptor.sl_config.as_ref().unwrap().size_width, 1);
    }

    /// r04-W24: an `ES_Descriptor` sub-descriptor the crate does not model
    /// (here the `ProfileLevelIndicationIndexDescriptor` 0x14) must be kept
    /// verbatim. Unfixed, it was dropped and the descriptor chain shrank.
    #[test]
    fn unknown_sub_descriptors_are_preserved() {
        const TAG_PROFILE_LEVEL_INDEX: u8 = 0x14;
        // DecoderConfigDescr body = 13 + (5+2) + (2+2) = 24;
        // ES_Descr body = 3 + 28 + 7 = 38; box = 8 + 4 + 43 = 55.
        #[rustfmt::skip]
        let bytes: &[u8] = &[
            0x00, 0x00, 0x00, 0x37, 0x65, 0x73, 0x64, 0x73, // box size 55 + 'esds'
            0x00, 0x00, 0x00, 0x00,                         // FullBox version/flags
            0x03, 0x80, 0x80, 0x80, 0x26,                   // ES_DescrTag, size 38
            0x00, 0x01,                                     // ES_ID = 1
            0x00,                                           // flags = 0
            0x04, 0x80, 0x80, 0x80, 0x18,                   // DecoderConfigDescrTag, size 24
            0x40,                                           // objectTypeIndication
            0x15,                                           // streamType
            0x00, 0x00, 0x00,                               // bufferSizeDB
            0x00, 0x01, 0x80, 0x7d,                         // maxBitrate
            0x00, 0x01, 0x77, 0x0d,                         // avgBitrate
            0x05, 0x80, 0x80, 0x80, 0x02,                   // DecSpecificInfoTag, size 2
            0x12, 0x08,                                     // AudioSpecificConfig
            0x14, 0x02,                                     // ProfileLevelIndicationIndexDescriptor
            0x01, 0x02,                                     //   (unmodelled) body
            0x06, 0x80, 0x80, 0x80, 0x01,                   // SLConfigDescrTag, size 1
            0x02,                                           // predefined = 2
        ];
        let esds = EsdsBox::parse_box(bytes).expect("parse esds with unknown descriptor");
        let dc = esds.es_descriptor.decoder_config.as_ref().unwrap();
        assert_eq!(dc.unknown_descriptors.len(), 1);
        assert_eq!(dc.unknown_descriptors[0].tag, TAG_PROFILE_LEVEL_INDEX);
        assert_eq!(dc.unknown_descriptors[0].data, vec![0x01, 0x02]);
        assert_eq!(esds.serialized_len(), bytes.len());
        let mut out = vec![0u8; esds.serialized_len()];
        esds.serialize_into(&mut out).unwrap();
        assert_eq!(out, bytes, "unknown descriptor must survive the round trip");
    }

    /// r04-W24: an unmodelled descriptor *interleaved* between the modelled
    /// ones keeps its position, not just its bytes. Here an unknown descriptor
    /// sits between the decoder config and the SL config, so serialization must
    /// emit it there rather than collecting it after both.
    #[test]
    fn unknown_sub_descriptors_keep_their_position() {
        const TAG_LANGUAGE: u8 = 0x0E;
        // dc body = 13 + DSI(1 tag + 4 size + 2 data) + unknown(1 tag + 2 size
        // + 2 data) = 24; dc = 29. ES_Descr body = 3 + 29 + language(1 + 2 + 2 =
        // 4) + sl(6) = 42; box = 8 + 4 (FullBox) + 1 (tag) + 4 (size) + 42 = 59.
        #[rustfmt::skip]
        let bytes: &[u8] = &[
            0x00, 0x00, 0x00, 0x3B, 0x65, 0x73, 0x64, 0x73, // box size 59 + 'esds'
            0x00, 0x00, 0x00, 0x00,                         // FullBox version/flags
            0x03, 0x80, 0x80, 0x80, 0x2A,                   // ES_DescrTag, size 42
            0x00, 0x01,                                     // ES_ID = 1
            0x00,                                           // flags = 0
            0x04, 0x80, 0x80, 0x80, 0x18,                   // DecoderConfigDescrTag, size 24
            0x40,                                           // objectTypeIndication
            0x15,                                           // streamType
            0x00, 0x00, 0x00,                               // bufferSizeDB
            0x00, 0x01, 0x80, 0x7d,                         // maxBitrate
            0x00, 0x01, 0x77, 0x0d,                         // avgBitrate
            0x05, 0x80, 0x80, 0x80, 0x02,                   // DecSpecificInfoTag, size 2
            0x12, 0x08,                                     // AudioSpecificConfig
            0x14, 0x02,                                     // unmodelled, inside dc
            0x01, 0x02,
            0x0E, 0x02,                                     // unmodelled LanguageDescriptor
            0x65, 0x6E,                                     //   between dc and sl
            0x06, 0x80, 0x80, 0x80, 0x01,                   // SLConfigDescrTag, size 1
            0x02,                                           // predefined = 2
        ];
        let esds = EsdsBox::parse_box(bytes).expect("parse interleaved esds");
        let es = &esds.es_descriptor;
        assert_eq!(es.unknown_descriptors.len(), 1);
        assert_eq!(es.unknown_descriptors[0].tag, TAG_LANGUAGE);
        assert_eq!(es.unknown_descriptors[0].position, 1, "after dc, before sl");
        assert_eq!(
            es.decoder_config.as_ref().unwrap().unknown_descriptors[0].position,
            1
        );
        assert_eq!(esds.serialized_len(), bytes.len());
        let mut out = vec![0u8; esds.serialized_len()];
        esds.serialize_into(&mut out).unwrap();
        assert_eq!(
            out, bytes,
            "an interleaved unknown descriptor must stay between dc and sl"
        );
    }

    /// r04-W24: a flag that disagrees with its field makes the declared body
    /// size count bytes that are never written. Unfixed, the serializer emitted
    /// a misframed descriptor and returned `Ok`.
    #[test]
    fn flag_and_field_disagreement_errors() {
        let base = ESDescriptor::new(
            1,
            0,
            Some(DecoderConfigDescriptor::new(0x40, 5, false, 0, 0, 0, None)),
            Some(SLConfigDescriptor::predefined_two()),
        );

        // streamDependenceFlag set, no depends_on_es_id.
        let mut sdf = base.clone();
        sdf.stream_dependence_flag = true;
        let err = EsdsBox::new(sdf).try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "ES_Descriptor.streamDependenceFlag",
                    ..
                })
            ),
            "got {err:?}"
        );

        // url_flag set, no url.
        let mut url = base.clone();
        url.url_flag = true;
        let err = EsdsBox::new(url).try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "ES_Descriptor.URL_Flag",
                    ..
                })
            ),
            "got {err:?}"
        );

        // ocr_stream_flag set, no ocr_es_id.
        let mut ocr = base.clone();
        ocr.ocr_stream_flag = true;
        let err = EsdsBox::new(ocr).try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "ES_Descriptor.OCRstreamFlag",
                    ..
                })
            ),
            "got {err:?}"
        );

        // The reverse (field present, flag clear) is rejected too.
        let mut reverse = base.clone();
        reverse.depends_on_es_id = Some(7);
        let err = EsdsBox::new(reverse).try_to_bytes().unwrap_err();
        assert!(matches!(err, Error::InvalidValue(..)), "got {err:?}");

        // With the flag and field in agreement, serialization succeeds and the
        // declared body size matches what is written.
        let mut ok = base.clone();
        ok.url_flag = true;
        ok.url = Some(alloc::string::String::from("x"));
        let bytes = EsdsBox::new(ok).try_to_bytes().unwrap();
        assert_eq!(
            EsdsBox::parse_box(&bytes)
                .unwrap()
                .es_descriptor
                .url
                .as_deref(),
            Some("x")
        );
    }

    #[test]
    fn test_skip_unknown_descriptor() {
        // Build raw bytes: tag=0x07 (unknown) size=4 body=[1,2,3,4],
        // then tag=0x06 (SLConfig) size=1 body=[2].
        let bytes = [0x07, 0x04, 1, 2, 3, 4, TAG_SL_CONFIG, 0x01, 0x02];
        let mut cursor = 0usize;
        // First descriptor (unknown)
        let tag1 = bytes[cursor];
        cursor += 1;
        let (size1, _) = parse_varint(&bytes, &mut cursor).unwrap();
        assert_eq!(tag1, 0x07);
        assert_eq!(size1, 4);
        cursor += size1; // skip

        // Second descriptor (SLConfig)
        let tag2 = bytes[cursor];
        cursor += 1;
        assert_eq!(tag2, TAG_SL_CONFIG);
        let (size2, _) = parse_varint(&bytes, &mut cursor).unwrap();
        assert_eq!(size2, 1);
        let body2 = &bytes[cursor..cursor + size2];
        assert_eq!(body2, &[0x02]);
    }

    #[test]
    fn test_esds_mutation_changes_bytes() {
        // Build a minimal ES_Descriptor from known values
        let es = EsdsBox::new(ESDescriptor::new(
            2,
            0,
            Some(DecoderConfigDescriptor::new(
                0x40,
                5,
                false,
                0,
                24576000,
                24576005,
                Some(DecoderSpecificInfo::new(vec![0x12, 0x08, 0x56, 0xe5, 0x00])),
            )),
            Some(SLConfigDescriptor::predefined_two()),
        ));

        let original = es.try_to_bytes().unwrap();

        // Mutate objectTypeIndication
        let mut es2 = es.clone();
        let dc = es2.es_descriptor.decoder_config.as_mut().unwrap();
        dc.object_type_indication = ObjectTypeIndication(0x21); // AVC
        let mutated = es2.try_to_bytes().unwrap();
        assert_ne!(mutated, original, "mutating OTI must change bytes");
    }

    fn es_descriptor_with_url(url: alloc::string::String) -> ESDescriptor {
        ESDescriptor {
            url_flag: true,
            url: Some(url),
            ..ESDescriptor::new(
                2,
                0,
                Some(DecoderConfigDescriptor::new(
                    0x40,
                    5,
                    false,
                    0,
                    24576000,
                    24576005,
                    Some(DecoderSpecificInfo::new(vec![0x12, 0x08, 0x56, 0xe5, 0x00])),
                )),
                Some(SLConfigDescriptor::predefined_two()),
            )
        }
    }

    /// A `URLstring` of 256 bytes cannot fit the 8-bit `URLlength` field
    /// (#1129): unfixed, `(u.len() as u8)` wraps 256 to 0 while the full
    /// URL bytes are still written, misframing the descriptor.
    #[test]
    fn oversized_url_length_errors() {
        let es = es_descriptor_with_url("x".repeat(256));
        let err = es.try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "URLstring length",
                    ..
                })
            ),
            "expected FieldOverflow for URLstring length, got {err:?}"
        );
    }

    /// The boundary: exactly 255 bytes (u8::MAX) still round-trips.
    #[test]
    fn max_url_length_round_trips() {
        // Checks the written `URLlength` byte directly (the #1129 concern);
        // full parse/serialize symmetry for every length is covered by
        // `es_descriptor_url_lengths_round_trip` and
        // `es_descriptor_parse_is_symmetric_with_serialize` (#1148).
        let url = "x".repeat(255);
        let es = es_descriptor_with_url(url.clone());
        let bytes = es.try_to_bytes().unwrap();
        let url_bytes = url.as_bytes();
        let pos = bytes
            .windows(url_bytes.len())
            .position(|w| w == url_bytes)
            .expect("URL bytes present in output");
        assert_eq!(bytes[pos - 1], 255, "URLlength byte must be exactly 255");
    }

    /// Regression guard (NOT the #1148 bite): an `esds` carrying a `URLstring` at every legal `URLlength`
    /// (8 bits per ISO/IEC 14496-1 §7.2.6.5, so 0..=255) must survive
    /// parse -> serialize -> parse with equal values and byte-identical
    /// output — including across the 127/128 boundary where the descriptor's
    /// own expandable-size varint may widen. Goes through `EsdsBox`, whose
    /// body-parsing path was already correct before #1148; the test that
    /// fails on the old source is
    /// `es_descriptor_parse_is_symmetric_with_serialize` (public `Parse`).
    #[test]
    fn es_descriptor_url_lengths_round_trip() {
        for &len in &[0usize, 1, 100, 127, 128, 200, 255] {
            let url: alloc::string::String = "x".repeat(len);
            let es = es_descriptor_with_url(url.clone());
            let bytes = EsdsBox::new(es)
                .try_to_bytes()
                .unwrap_or_else(|e| panic!("serialize URL length {len} failed: {e:?}"));
            let parsed = EsdsBox::parse_box(&bytes)
                .unwrap_or_else(|e| panic!("parse URL length {len} failed: {e:?}"));
            assert_eq!(
                parsed.es_descriptor.url.as_deref(),
                Some(url.as_str()),
                "URL length {len} did not survive parse"
            );
            let mut out = vec![0u8; parsed.serialized_len()];
            let n = parsed.serialize_into(&mut out).unwrap();
            assert_eq!(&out[..n], &bytes[..], "URL length {len} not byte-identical");
            assert_eq!(parsed, EsdsBox::parse_box(&out[..n]).unwrap());
        }
    }

    /// #1148 THE BITE: `ESDescriptor::parse` must accept exactly the bytes
    /// `ESDescriptor::serialize_into` produces — the `ES_DescrTag` byte, the
    /// expandable-size varint, then the body — so `parse(serialize(x)) == x`
    /// (the crate's parse/serialize symmetry invariant, §7.2.6.5).
    ///
    /// This goes through the *public* `Parse` impl directly and fails on the
    /// pre-#1148 source, which misread the tag+varint prefix as ES_ID/flags/
    /// `URLlength`. The box-path tests are regression guards, not this.
    #[test]
    fn es_descriptor_parse_is_symmetric_with_serialize() {
        for &len in &[0usize, 1, 100, 101, 127, 128, 200, 255] {
            let url: alloc::string::String = "x".repeat(len);
            let es = es_descriptor_with_url(url);
            let bytes = es.try_to_bytes().unwrap();
            let parsed = ESDescriptor::parse(&bytes)
                .unwrap_or_else(|e| panic!("parse URL length {len} failed: {e:?}"));
            assert_eq!(parsed, es, "URL length {len} did not survive parse");
            let mut out = vec![0u8; parsed.serialized_len()];
            let n = parsed.serialize_into(&mut out).unwrap();
            assert_eq!(&out[..n], &bytes[..], "URL length {len} not byte-identical");
        }
    }

    /// The minimal expandable-size varint width that fits `size`
    /// (ISO/IEC 14496-1 §8.3.3: 1..=4 bytes, 7 bits each).
    fn minimal_varint_width(size: usize) -> usize {
        const W1_MAX: usize = 0x7F;
        const W2_MAX: usize = 0x3FFF;
        const W3_MAX: usize = 0x1F_FFFF;
        if size <= W1_MAX {
            1
        } else if size <= W2_MAX {
            2
        } else if size <= W3_MAX {
            3
        } else {
            4
        }
    }

    /// Build an `ES_Descriptor` for the flag matrix: all three optional ES
    /// fields as asked for, an unmodelled sub-descriptor chained directly
    /// after the `URLstring` (wire: URL, unknown tag, decoder config, SL
    /// config), and `pad` bytes of unmodelled payload to steer the total
    /// body size. Authored with `size_width` = `minimal`, so the body size
    /// itself decides the varint width.
    fn matrix_descriptor(
        stream_dependence_flag: bool,
        url_flag: bool,
        ocr_stream_flag: bool,
        url_len: usize,
        pad: usize,
    ) -> ESDescriptor {
        const TAG_PROFILE_LEVEL_INDEX: u8 = 0x14;
        let mut es = ESDescriptor::new(
            0x0102,
            7,
            Some(DecoderConfigDescriptor::new(
                0x40,
                5,
                false,
                0x0001_0000,
                0x0001_807d,
                0x0001_770d,
                Some(DecoderSpecificInfo::new(vec![0x12, 0x08])),
            )),
            Some(SLConfigDescriptor::predefined_two()),
        );
        es.stream_dependence_flag = stream_dependence_flag;
        es.depends_on_es_id = stream_dependence_flag.then_some(0x0AAA);
        es.url_flag = url_flag;
        es.url = url_flag.then(|| "u".repeat(url_len));
        es.ocr_stream_flag = ocr_stream_flag;
        es.ocr_es_id = ocr_stream_flag.then_some(0x0BBB);
        es.unknown_descriptors.push(UnknownDescriptor {
            tag: TAG_PROFILE_LEVEL_INDEX,
            size_width: minimal_varint_width(pad),
            data: vec![0x55; pad],
            position: 0,
        });
        // Pick the minimal width once the body size is known (serialize with
        // the default 4-byte width first, then trim).
        es.size_width = VARINT_WIDTH_FIXED;
        let wide_len = es.try_to_bytes().expect("matrix es serializes");
        let body_size = wide_len.len() - 1 - VARINT_WIDTH_FIXED;
        es.size_width = minimal_varint_width(body_size);
        es
    }

    /// #1148/B coverage: all 8 combinations of streamDependenceFlag x
    /// URL_Flag x OCRstreamFlag, each with a `URLstring` at
    /// {0, 1, 100, 200, 255} bytes (only when `URL_Flag`), chained directly
    /// by an unmodelled sub-descriptor *after* the URL. Each case:
    /// parse -> serialize -> byte-identical -> parse equal, and the body
    /// size forces the minimal 1/2-byte varint, plus two padded rows forcing
    /// 3- and 4-byte widths (all four widths observed).
    #[test]
    fn es_descriptor_flag_matrix_round_trips() {
        // Body padding large enough to cross the 2-byte (16384) and
        // 3-byte (2097152) expandable-size widths.
        const PAD_3BYTE: usize = 16_500;
        const PAD_4BYTE: usize = 2_100_000;

        let mut seen_width = [false; 5];
        let mut cases = Vec::new();
        for combo in 0..8u8 {
            let sdf = combo & 0b100 != 0;
            let url_flag = combo & 0b010 != 0;
            let ocr = combo & 0b001 != 0;
            let url_lens: &[usize] = if url_flag {
                &[0, 1, 100, 200, 255]
            } else {
                &[0]
            };
            for &url_len in url_lens {
                cases.push((sdf, url_flag, ocr, url_len, 3usize, "matrix"));
            }
        }
        cases.push((true, true, true, 100, PAD_3BYTE, "3-byte varint"));
        cases.push((false, true, false, 100, PAD_4BYTE, "4-byte varint"));

        for (sdf, url_flag, ocr, url_len, pad, what) in cases {
            let es = matrix_descriptor(sdf, url_flag, ocr, url_len, pad);
            let bytes = es
                .try_to_bytes()
                .unwrap_or_else(|e| panic!("serialize {what} failed: {e:?}"));
            let parsed = ESDescriptor::parse(&bytes)
                .unwrap_or_else(|e| panic!("parse {what} failed: {e:?}"));
            assert_eq!(
                parsed, es,
                "{what} (url {url_len}, pad {pad}) must round-trip"
            );
            assert_eq!(parsed.size_width, es.size_width);
            seen_width[es.size_width] = true;
            // The unmodelled sub-descriptor sits directly after the URL,
            // before the modelled ones.
            assert_eq!(parsed.unknown_descriptors.len(), 1, "{what}");
            assert_eq!(parsed.unknown_descriptors[0].position, 0, "{what}");
            // Actually exercise field values, not just struct equality.
            assert_eq!(parsed.stream_dependence_flag, sdf);
            assert_eq!(parsed.url_flag, url_flag);
            assert_eq!(
                parsed.url.as_deref(),
                url_flag.then(|| "u".repeat(url_len)).as_deref()
            );
            assert_eq!(parsed.ocr_stream_flag, ocr);
            // serialize -> byte-identical -> parse equal.
            let mut out = vec![0u8; parsed.serialized_len()];
            let n = parsed.serialize_into(&mut out).unwrap();
            assert_eq!(&out[..n], &bytes[..], "{what} not byte-identical");
            assert_eq!(ESDescriptor::parse(&out[..n]).unwrap(), parsed, "{what}");
        }
        for (width, produced) in seen_width.iter().enumerate().skip(1) {
            assert!(*produced, "matrix never produced a {width}-byte varint");
        }
    }

    /// #1148/B: over-range inputs are structured errors, never a wrap and
    /// never a panic — both on serialize (URL over `URLlength`'s 8 bits) and
    /// on parse (a hostile expandable-size varint larger than the buffer).
    #[test]
    fn es_descriptor_over_range_is_error_not_panic() {
        // Serialize: URL longer than 255 bytes overflows URLlength (checked
        // fit_u8, not `as u8` which would wrap 256 -> 0).
        for &len in &[256usize, 300, 1000] {
            let err = es_descriptor_with_url("x".repeat(len))
                .try_to_bytes()
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                        field: "URLstring length",
                        ..
                    })
                ),
                "len {len}: expected FieldOverflow, got {err:?}"
            );
        }

        // Parse: tag + a 4-byte expandable size of 0x0FFF_FFFF with only a
        // handful of body bytes — must be BufferTooShort (bounded before
        // slicing), not a slice-out-of-range panic.
        #[rustfmt::skip]
        let hostile: &[u8] = &[
            TAG_ES_DESCRIPTOR, 0xFF, 0xFF, 0xFF, 0x7F,
            0x00, 0x01, 0x00,
        ];
        let err =
            ESDescriptor::parse(hostile).expect_err("hostile size varint must fail, not panic");
        assert!(matches!(err, Error::BufferTooShort(..)), "got {err:?}");
    }

    /// #1148/E: ISO/IEC 14496-1 §7.2.6.5 defines `URLstring` as UTF-8, so
    /// non-UTF-8 bytes are a structured `InvalidValue` — a lossy decode would
    /// rewrite 0xFF into U+FFFD, and the re-serialized form would differ
    /// (wrong bytes, and `URLlength` would overflow when it reaches 255).
    #[test]
    fn es_descriptor_non_utf8_url_is_rejected() {
        // Hand-built framed payload: tag + 1-byte size 5 + ES_ID + flags
        // (URL_Flag) + URLlength 1 + URL byte 0xFF (invalid UTF-8). Positions
        // are fixed by construction, so nothing can be mistaken for the URL.
        #[rustfmt::skip]
        let payload: &[u8] = &[
            TAG_ES_DESCRIPTOR, 0x05,
            0x00, 0x01,             // ES_ID = 1
            0x40,                   // URL_Flag
            0x01, 0xFF,             // URLlength 1, invalid UTF-8 byte
        ];
        let err = ESDescriptor::parse(payload)
            .expect_err("non-UTF-8 URLstring must fail, not decode lossily");
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "URLstring",
                    ..
                })
            ),
            "expected InvalidValue for URLstring, got {err:?}"
        );

        // Same rejection through the box path (FullBox header in front).
        #[rustfmt::skip]
        let mut boxed = Vec::new();
        boxed.extend_from_slice(&((8 + 4 + payload.len()) as u32).to_be_bytes());
        boxed.extend_from_slice(b"esds");
        boxed.extend_from_slice(&[0, 0, 0, 0]);
        boxed.extend_from_slice(payload);
        let e = EsdsBox::parse_box(&boxed).expect_err("box path must reject too");
        assert!(matches!(e, Error::InvalidValue(..)), "got {e:?}");

        // A valid UTF-8 URL (multi-byte code point included) parses and
        // re-serializes to the same bytes.
        let ok = alloc::string::String::from("http://ex.test/\u{1F512}");
        let framed = es_descriptor_with_url(ok.clone())
            .try_to_bytes()
            .expect("serialize valid utf-8 URL");
        let desc = ESDescriptor::parse(&framed).expect("valid UTF-8 parses");
        assert_eq!(desc.url.as_deref(), Some(ok.as_str()));
        assert_eq!(desc.try_to_bytes().expect("re-serialize"), framed);
    }

    /// Regression guard (NOT the #1148 bite): a wire `esds` whose `ES_Descriptor` size varint is *minimal*
    /// width (2 bytes, as GPAC/Apple/Bento4 emit) and whose body exceeds the
    /// 127-byte single-byte varint range because of a >100-byte URL must
    /// parse and re-serialize byte-exactly. This exercises `EsdsBox` over
    /// hand-built wire bytes; the test that fails on the pre-#1148 public
    /// `Parse` is `es_descriptor_parse_is_symmetric_with_serialize`.
    #[test]
    fn minimal_width_esds_with_long_url_round_trips() {
        for &url_len in &[100usize, 127, 128, 200, 255] {
            let url = vec![b'x'; url_len];
            let dsi = [0x12, 0x08, 0x56, 0xe5, 0x00];
            let dc_body = 13 + 1 + 1 + dsi.len();
            let sl_body = 1usize;
            let es_body = 2 + 1 + 1 + url_len + (1 + 1 + dc_body) + (1 + 1 + sl_body);
            assert!(es_body <= 0x3FFF, "minimal ES size must fit 2 bytes");
            let mut wire = Vec::new();
            let es_total = 1 + 2 + es_body;
            let box_total = 8 + 4 + es_total;
            wire.extend_from_slice(&(box_total as u32).to_be_bytes());
            wire.extend_from_slice(b"esds");
            wire.extend_from_slice(&[0, 0, 0, 0]);
            wire.extend_from_slice(&[
                TAG_ES_DESCRIPTOR,
                0x80 | ((es_body >> 7) as u8),
                (es_body & 0x7F) as u8,
            ]);
            wire.extend_from_slice(&[0x00, 0x02]);
            wire.push(0x40);
            wire.push(url_len as u8);
            wire.extend_from_slice(&url);
            wire.extend_from_slice(&[TAG_DECODER_CONFIG, dc_body as u8]);
            wire.extend_from_slice(&[0x40, 0x15, 0, 0, 0, 0, 1, 0x77, 0, 0, 1, 0x77, 0]);
            wire.extend_from_slice(&[TAG_DECODER_SPECIFIC_INFO, dsi.len() as u8]);
            wire.extend_from_slice(&dsi);
            wire.extend_from_slice(&[TAG_SL_CONFIG, sl_body as u8, 0x02]);

            let esds = EsdsBox::parse_box(&wire).unwrap_or_else(|e| {
                panic!("parse minimal-width URL {url_len} failed: {e:?}");
            });
            assert_eq!(
                esds.es_descriptor.url.as_deref().map(str::len),
                Some(url_len)
            );
            assert_eq!(esds.serialized_len(), wire.len());
            let mut out = vec![0u8; esds.serialized_len()];
            let n = esds.serialize_into(&mut out).unwrap();
            assert_eq!(&out[..n], &wire[..], "URL {url_len} not byte-identical");
        }
    }

    // r04-C4: an ES_Descriptor whose varint size exceeds the remaining payload
    // used to slice past the end; must be Err, not panic.
    #[test]
    fn rejects_oversized_es_descriptor_size() {
        // FullBox version/flags + tag 0x03 + 4-byte expanded varint 0x0FFF_FFFF,
        // with no body bytes following.
        #[rustfmt::skip]
        let body: Vec<u8> = [
            0x00, 0x00, 0x00, 0x00, // FullBox version/flags
            TAG_ES_DESCRIPTOR, 0xFF, 0xFF, 0xFF, 0x7F,
        ]
        .to_vec();
        let err = EsdsBox::parse_body(&body).expect_err("oversized ES_Descriptor size must fail");
        assert!(
            matches!(err, Error::BufferTooShort(..)),
            "expected BufferTooShort, got {err:?}"
        );
    }

    // r04-C4: ISO/IEC 14496-12:2026 §4.2 — size == 0 means the box extends to the
    // end of the enclosing data; a well-formed size-0 esds must parse the same
    // as its explicit-size twin (used to slice [8..0] and panic).
    #[test]
    fn parses_size_zero_box_as_rest_of_buffer() {
        let explicit = EsdsBox::parse_box(REAL_ESDS_BOX_AAC).expect("explicit-size twin parses");
        let mut zeroed = REAL_ESDS_BOX_AAC.to_vec();
        zeroed[..4].copy_from_slice(&0u32.to_be_bytes());
        let to_eof = EsdsBox::parse_box(&zeroed).expect("size-0 esds parses as rest-of-buffer");
        assert_eq!(to_eof, explicit);
    }

    /// #3791: `upStream` is a real field. Every other `esds` in the suite
    /// carries 0x15 (streamType 5, upStream 0), so a parser or serializer that
    /// ignores the bit still round-trips. A streamType byte of 0x17 (type 5,
    /// upStream 1, reserved 1) must parse to `up_stream == true` and
    /// re-serialize byte-identically.
    #[test]
    fn up_stream_flag_round_trips() {
        const STREAM_TYPE_AT: usize = 26;
        let mut bytes = REAL_ESDS_BOX_AAC.to_vec();
        assert_eq!(bytes[STREAM_TYPE_AT], 0x15, "AudioStream, no upStream");
        bytes[STREAM_TYPE_AT] = 0x17;
        let esds = EsdsBox::parse_box(&bytes).expect("parse esds with upStream");
        let dc = esds
            .es_descriptor
            .decoder_config
            .as_ref()
            .expect("decoder config");
        assert!(dc.up_stream, "upStream bit [1] must be set");
        assert_eq!(dc.stream_type.0, 5, "still AudioStream");
        let mut out = vec![0u8; esds.serialized_len()];
        let n = esds.serialize_into(&mut out).expect("serialize");
        assert_eq!(&out[..n], &bytes[..], "upStream=1 must round-trip");

        let dc = DecoderConfigDescriptor::new(0x40, 5, true, 0, 0, 0, None);
        let mut buf = vec![0u8; dc.serialized_len()];
        dc.serialize_into(&mut buf).expect("serialize dc");
        assert_eq!(buf[0], TAG_DECODER_CONFIG);
        assert_eq!(
            buf[1 + VARINT_WIDTH_FIXED + 1],
            0x17,
            "body byte 1 = streamType(5)<<2 | upStream(1)<<1 | reserved(1)"
        );
    }

    /// #3792: an unmodelled descriptor BEFORE the DSI inside a
    /// `DecoderConfigDescriptor` is position 0 and must stay there; written
    /// after the DSI it would change the bytes.
    #[test]
    fn unknown_descriptor_before_the_dsi_keeps_position_zero() {
        #[rustfmt::skip]
        let bytes: &[u8] = &[
            0x00, 0x00, 0x00, 0x34, 0x65, 0x73, 0x64, 0x73, // box size 52 + 'esds'
            0x00, 0x00, 0x00, 0x00,                         // FullBox version/flags
            0x03, 0x80, 0x80, 0x80, 0x23,                   // ES_DescrTag, size 35
            0x00, 0x01,                                     // ES_ID = 1
            0x00,                                           // flags = 0
            0x04, 0x80, 0x80, 0x80, 0x15,                   // DecoderConfigDescrTag, size 21
            0x40,                                           // objectTypeIndication
            0x15,                                           // streamType
            0x00, 0x00, 0x00,                               // bufferSizeDB
            0x00, 0x01, 0x80, 0x7d,                         // maxBitrate
            0x00, 0x01, 0x77, 0x0d,                         // avgBitrate
            0x14, 0x02,                                     // unmodelled, BEFORE the DSI
            0x01, 0x02,
            0x05, 0x02,                                     // DecSpecificInfoTag, size 2
            0x12, 0x08,
            0x06, 0x80, 0x80, 0x80, 0x01,                   // SLConfigDescrTag, size 1
            0x02,
        ];
        let esds = EsdsBox::parse_box(bytes).expect("parse esds with leading unknown");
        let dc = esds.es_descriptor.decoder_config.as_ref().unwrap();
        assert_eq!(dc.unknown_descriptors.len(), 1);
        assert_eq!(dc.unknown_descriptors[0].position, 0, "before the DSI");
        assert_eq!(dc.unknown_descriptors[0].data, vec![0x01, 0x02]);
        assert_eq!(esds.serialized_len(), bytes.len());
        let mut out = vec![0u8; esds.serialized_len()];
        let n = esds.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len(), "serialize_into reports every byte written");
        assert_eq!(out, bytes, "a position-0 unknown must stay before the DSI");
    }

    /// #3792: an unmodelled descriptor AFTER the `SLConfigDescriptor` in an
    /// `ES_Descriptor` is position 2, distinct from position 1; read as 0 it
    /// would be written before the decoder config.
    #[test]
    fn unknown_es_descriptor_after_the_sl_config_keeps_position_two() {
        #[rustfmt::skip]
        let bytes: &[u8] = &[
            0x00, 0x00, 0x00, 0x34, 0x65, 0x73, 0x64, 0x73, // box size 52 + 'esds'
            0x00, 0x00, 0x00, 0x00,                         // FullBox version/flags
            0x03, 0x80, 0x80, 0x80, 0x23,                   // ES_DescrTag, size 35
            0x00, 0x01,                                     // ES_ID = 1
            0x00,                                           // flags = 0
            0x04, 0x80, 0x80, 0x80, 0x11,                   // DecoderConfigDescrTag, size 17
            0x40, 0x15, 0x00, 0x00, 0x00,                   // OTI, streamType, bufferSizeDB
            0x00, 0x01, 0x80, 0x7d,                         // maxBitrate
            0x00, 0x01, 0x77, 0x0d,                         // avgBitrate
            0x05, 0x02, 0x12, 0x08,                         // DSI, size 2
            0x06, 0x80, 0x80, 0x80, 0x01, 0x02,             // SLConfigDescrTag, size 1
            0x0E, 0x02, 0x65, 0x6E,                         // unmodelled, AFTER the SL config
        ];
        let esds = EsdsBox::parse_box(bytes).expect("parse esds with trailing unknown");
        let es = &esds.es_descriptor;
        assert_eq!(es.unknown_descriptors.len(), 1);
        assert_eq!(es.unknown_descriptors[0].tag, 0x0E);
        assert_eq!(es.unknown_descriptors[0].position, 2, "after dc and sl");
        assert_eq!(esds.serialized_len(), bytes.len());
        let mut out = vec![0u8; esds.serialized_len()];
        let n = esds.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len(), "serialize_into reports every byte written");
        assert_eq!(
            out, bytes,
            "a position-2 unknown must stay after the SL config"
        );
    }

    /// #3793: every truncation of a `DecoderConfigDescriptor` body is a
    /// `BufferTooShort` with the exact need/have/what, never a slice panic.
    #[test]
    fn decoder_config_truncation_reports_the_field() {
        #[rustfmt::skip]
        const BODY: &[u8] = &[
            0x40,                   // objectTypeIndication
            0x15,                   // streamType/upStream/reserved
            0x00, 0x00, 0x00,       // bufferSizeDB
            0x00, 0x01, 0x80, 0x7d, // maxBitrate
            0x00, 0x01, 0x77, 0x0d, // avgBitrate
            0x05, 0x02, 0x12, 0x08, // DecoderSpecificInfo
        ];
        let cases: &[(usize, usize, &str)] = &[
            (0, 1, "objectTypeIndication"),
            (1, 2, "streamType/upStream"),
            (2, 5, "bufferSizeDB"),
            (3, 5, "bufferSizeDB"),
            (4, 5, "bufferSizeDB"),
            (5, 9, "maxBitrate"),
            (6, 9, "maxBitrate"),
            (7, 9, "maxBitrate"),
            (8, 9, "maxBitrate"),
            (9, 13, "avgBitrate"),
            (10, 13, "avgBitrate"),
            (11, 13, "avgBitrate"),
            (12, 13, "avgBitrate"),
        ];
        for &(n, need, what) in cases {
            match DecoderConfigDescriptor::parse(&BODY[..n]) {
                Err(Error::BufferTooShort(BufferTooShort {
                    need: got_need,
                    have,
                    what: got_what,
                })) => assert_eq!(
                    (got_need, have, got_what),
                    (need, n, what),
                    "truncated at {n}"
                ),
                other => panic!("truncated at {n}: expected BufferTooShort, got {other:?}"),
            }
        }
        assert!(
            DecoderConfigDescriptor::parse(&BODY[..13]).is_ok(),
            "the 13 fixed bytes alone are a valid descriptor"
        );
    }

    /// #3793: a `DecoderConfigDescriptor` sub-descriptor whose declared size
    /// runs past the body reports the exact `need`, never underflows.
    #[test]
    fn decoder_config_overlong_sub_descriptor_size_errors() {
        #[rustfmt::skip]
        let body: &[u8] = &[
            0x40, 0x15, 0x00, 0x00, 0x00, 0x00, 0x01, 0x80, 0x7d, 0x00, 0x01, 0x77, 0x0d,
            0x14, 0x7F, 0xAA, 0xBB, // tag, size 127, only 2 body bytes
        ];
        let err = DecoderConfigDescriptor::parse(body).expect_err("overlong sub-descriptor");
        assert!(
            matches!(
                err,
                Error::BufferTooShort(BufferTooShort {
                    need: 142,
                    have: 17,
                    what: "DecoderConfigDescriptor sub_descriptor body",
                })
            ),
            "{err:?}"
        );
    }

    /// #3793: an `ES_Descriptor` truncated at each optional field (all three
    /// flags set) reports the exact need/have/what, never a slice panic.
    #[test]
    fn es_descriptor_truncation_reports_the_field() {
        #[rustfmt::skip]
        const BODY: &[u8] = &[
            0x00, 0x01,             // ES_ID
            0xE0,                   // streamDependence + URL + OCR flags
            0x00, 0x02,             // dependsOn_ES_ID
            0x01,                   // URLLength
            b'u',                   // URLstring
            0x00, 0x03,             // OCR_ES_Id
            0x04, 0x0F,             // DecoderConfigDescrTag, size 15
            0x40, 0x15, 0x00, 0x00, 0x00, 0x00, 0x01, 0x80, 0x7d, 0x00, 0x01, 0x77, 0x0d,
            0x05, 0x00,             // DecoderSpecificInfo, empty
        ];
        let cases: &[(usize, usize, &str)] = &[
            (0, 2, "ES_ID"),
            (1, 2, "ES_ID"),
            (2, 3, "ES flags byte"),
            (3, 5, "dependsOn_ES_ID"),
            (4, 5, "dependsOn_ES_ID"),
            (5, 6, "URLLength"),
            (6, 7, "URLstring"),
            (7, 9, "OCR_ES_Id"),
            (8, 9, "OCR_ES_Id"),
            (10, 11, "descriptor size varint"),
            (11, 26, "ES_Descriptor sub-descriptor body"),
            (12, 26, "ES_Descriptor sub-descriptor body"),
        ];
        for &(n, need, what) in cases {
            let mut framed = vec![TAG_ES_DESCRIPTOR, n as u8];
            framed.extend_from_slice(&BODY[..n]);
            match ESDescriptor::parse(&framed) {
                Err(Error::BufferTooShort(BufferTooShort {
                    need: got_need,
                    have,
                    what: got_what,
                })) => assert_eq!(
                    (got_need, have, got_what),
                    (need, n, what),
                    "truncated at {n}"
                ),
                other => panic!("truncated at {n}: expected BufferTooShort, got {other:?}"),
            }
        }
        let mut framed = vec![TAG_ES_DESCRIPTOR, 9];
        framed.extend_from_slice(&BODY[..9]);
        assert!(
            ESDescriptor::parse(&framed).is_ok(),
            "all optional fields, no sub-descriptors, is valid"
        );
    }

    /// #3793: a `URLstring` with a valid prefix before the bad byte reports
    /// that byte, not the `URLlength` byte before it.
    #[test]
    fn non_utf8_url_reports_the_offending_byte() {
        #[rustfmt::skip]
        let framed: &[u8] = &[
            TAG_ES_DESCRIPTOR, 0x06,
            0x00, 0x01,             // ES_ID
            0x40,                   // URL_Flag
            0x02,                   // URLlength
            b'A', 0xFF,             // valid prefix, then invalid UTF-8
        ];
        let err = ESDescriptor::parse(framed).expect_err("non-UTF-8 URL rejected");
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "URLstring",
                    value: 0xFF,
                    ..
                })
            ),
            "{err:?}"
        );
    }

    /// #3793: an undersized output buffer is `OutputBufferTooSmall`, never a
    /// slice panic, and a refused write leaves the cursor alone.
    #[test]
    fn varint_write_into_an_undersized_buffer_errors() {
        let mut buf = [0u8; 3];
        let mut cursor = 0usize;
        let err = write_varint_width(&mut buf, &mut cursor, 0, 4).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(_)), "{err:?}");

        let mut buf = [0u8; 2];
        let mut cursor = 1usize;
        let err = write_varint_width(&mut buf, &mut cursor, 0, 2).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(_)), "{err:?}");
        assert_eq!(cursor, 1, "a refused write leaves the cursor alone");
    }

    /// #3793: a varint that runs off the buffer reports the byte it needs.
    #[test]
    fn varint_continuation_run_reports_the_next_byte() {
        let mut cursor = 0usize;
        let err = parse_varint(&[0x80], &mut cursor).expect_err("continuation without a byte");
        assert!(
            matches!(
                err,
                Error::BufferTooShort(BufferTooShort {
                    need: 2,
                    have: 1,
                    what: "descriptor size varint",
                })
            ),
            "{err:?}"
        );
    }

    /// #3794: every `ObjectTypeIndication`/`StreamType` label is pinned, so a
    /// blanked, swapped or missing arm cannot ship; `Display` appends the
    /// exact wire byte.
    #[test]
    fn object_type_and_stream_type_labels_are_pinned() {
        let otis: &[(u8, &str)] = &[
            (0x20, "MPEG-4 Visual"),
            (0x21, "AVC / H.264"),
            (0x22, "AVC parameter sets"),
            (0x40, "MPEG-4 Audio / AAC"),
            (0x60, "MPEG-2 Video Simple"),
            (0x61, "MPEG-2 Video Main"),
            (0x62, "MPEG-2 Video SNR"),
            (0x63, "MPEG-2 Video Spatial"),
            (0x64, "MPEG-2 Video High"),
            (0x65, "MPEG-2 Video 422"),
            (0x66, "MPEG-2 AAC LC"),
            (0x67, "MPEG-2 AAC Main"),
            (0x68, "MPEG-2 AAC SSR"),
            (0x69, "MPEG-2 Audio (13818-3)"),
            (0x6A, "MPEG-1 Visual (11172-2)"),
            (0x6B, "MPEG-1 Audio (11172-3)"),
            (0x6C, "JPEG"),
            (0x6E, "JPEG 2000"),
            (0xFF, "no object type"),
            (0x99, "user-private"),
        ];
        for &(wire, label) in otis {
            let oti = ObjectTypeIndication(wire);
            assert_eq!(oti.name(), label, "OTI 0x{wire:02X}");
            assert_eq!(oti.to_string(), alloc::format!("{label} (0x{wire:02X})"));
        }

        let stream_types: &[(u8, &str)] = &[
            (0x01, "ObjectDescriptorStream"),
            (0x02, "ClockReferenceStream"),
            (0x03, "SceneDescriptionStream"),
            (0x04, "VisualStream"),
            (0x05, "AudioStream"),
            (0x06, "MPEG7Stream"),
            (0x07, "IPMPStream"),
            (0x08, "ObjectContentInfoStream"),
            (0x09, "MPEGJStream"),
            (0x0A, "reserved"),
            (0x1F, "reserved"),
            (0x20, "user-private"),
            (0x3F, "user-private"),
            (0x00, "forbidden"),
            (0x40, "forbidden"),
        ];
        for &(wire, label) in stream_types {
            let st = StreamType(wire);
            assert_eq!(st.name(), label, "StreamType 0x{wire:02X}");
            assert_eq!(st.to_string(), alloc::format!("{label} (0x{wire:02X})"));
        }
    }
}
