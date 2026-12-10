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
use broadcast_core::len::{fit_mask, need_in, need_out};
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::wire::{Reader, U24_LEN, Writer};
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
/// The 10-bit `ObjectDescriptorID`.
const OD_ID_MASK: u16 = (1 << (u16::BITS - ID_HIGH_BITS)) - 1;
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
fn parse_varint(cursor: &mut Reader<'_>) -> Result<(usize, usize)> {
    let start = cursor.position();
    let mut value: usize = 0;
    loop {
        let b = cursor.u8("descriptor size varint")?;
        value = (value << VARINT_BITS_PER_BYTE) | usize::from(b & VARINT_VALUE_MASK);
        let bytes_so_far = cursor.position() - start;
        if bytes_so_far > MAX_VARINT_BYTES {
            return Err(Error::InvalidValue(InvalidValue::new(
                "descriptor size varint",
                bytes_so_far as u64,
                "varint longer than 4 bytes",
            )));
        }
        if (b & VARINT_CONTINUATION_BIT) == 0 {
            break;
        }
    }
    if value > MAX_DESCRIPTOR_SIZE {
        return Err(Error::InvalidValue(InvalidValue::new(
            "descriptor size",
            value as u64,
            "exceeds maximum descriptor size (2^28-1)",
        )));
    }
    Ok((value, cursor.position() - start))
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
        return Err(Error::InvalidValue(InvalidValue::new(
            "descriptor size varint width",
            width as u64,
            "varint width must be 1..=4 bytes",
        )));
    }
    if value > MAX_DESCRIPTOR_SIZE {
        return Err(Error::FieldOverflow(
            broadcast_core::error::FieldOverflow::new(
                "descriptor size",
                value as u64,
                MAX_DESCRIPTOR_SIZE as u64,
            ),
        ));
    }
    if varint_width(value) > width {
        return Err(Error::InvalidValue(InvalidValue::new(
            "descriptor size varint width",
            width as u64,
            "value does not fit the recorded varint width",
        )));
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

mod types;
mod object_descriptors;
mod boxes;
mod sample_entries;

pub use types::*;
pub use object_descriptors::*;
pub use boxes::*;
pub use sample_entries::*;

#[cfg(test)]
mod tests;
