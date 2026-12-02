//! Program Stream Map — ISO/IEC 13818-1 §2.5.4, Table 2-41.
//!
//! The PSM provides a mapping from `stream_type`/`elementary_stream_id`
//! to descriptors, tied to the Program Stream with a CRC-32 trailer.
//! It uses start-code prefix `0x000001` + `map_stream_id` `0xBC`.

use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};

use crate::PREFIX_LEN;
use crate::error::{Error, Result};
use broadcast_common::crc32_mpeg2;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};
use mpeg_ts::descriptor_loop::RawDescriptorLoop;

/// `packet_start_code_prefix` — `0x000001`.
const PACKET_START_CODE_PREFIX: u32 = 0x00_0001;
/// `map_stream_id` — `0xBC`, combined with the prefix forms the PSM start code.
pub const MAP_STREAM_ID: u8 = 0xBC;
/// The combined PSM start code: `packet_start_code_prefix` + `map_stream_id`
/// (`0x000001BC`).
pub const PSM_START_CODE: u32 = (PACKET_START_CODE_PREFIX << 8) | MAP_STREAM_ID as u32;

/// `program_stream_map_length` upper bound (ISO/IEC 13818-1 Table 2-41).
const MAP_LENGTH_MAX: usize = 1018;
/// Bytes after the prefix that are always present: flags(1) + reserved(1) +
/// `program_stream_info_length`(2) + `elementary_stream_map_length`(2).
const FIXED_BODY_LEN: usize = 6;
/// CRC-32 trailer length (Table 2-41).
const CRC_LEN: usize = 4;
/// `stream_type`(1) + `elementary_stream_id`(1) + `ES_info_length`(2).
const ES_ENTRY_HEADER_LEN: usize = 4;
/// Pseudo descriptor carrying `elementary_stream_id_extension` (Table 2-41):
/// tag(1) + length(1) + marker+extension(1).
const PSEUDO_DESCRIPTOR_LEN: usize = 3;
/// `pseudo_descriptor_tag` — fixed `0x01` by ISO/IEC 13818-1 §2.5.4.2.
const PSEUDO_DESCRIPTOR_TAG: u8 = 0x01;
/// Marker bit in the `elementary_stream_id_extension` byte (Table 2-41).
const MARKER_BIT: u8 = 0x80;
/// 7-bit `elementary_stream_id_extension`.
const EXTENSION_MASK: u8 = 0x7F;
/// Width of `elementary_stream_id_extension` (Table 2-41).
const EXTENSION_BITS: u32 = 7;
/// Position of the `reserved` bit within the flags byte (Table 2-41).
const RESERVED_FLAG_SHIFT: u32 = 5;
/// Width of the `reserved` run before the marker bit (Table 2-41).
pub const RESERVED_BITS_WIDTH: u32 = 7;
/// Position of the 7 `reserved` bits within the byte before the marker bit.
const RESERVED_BITS_SHIFT: u32 = 1;
/// `program_stream_map_version` width in bits (Table 2-41).
const VERSION_BITS: u32 = 5;
/// Mask of the 5-bit `program_stream_map_version` in the flags byte.
const VERSION_MASK: u8 = 0x1F;

/// Byte width of the `packet_start_code_prefix`.
const START_CODE_PREFIX_LEN: usize = 3;
/// Byte offset of `map_stream_id`, right after the prefix.
const MAP_STREAM_ID_OFFSET: usize = START_CODE_PREFIX_LEN;
/// Byte offset of `program_stream_map_length` (Table 2-41).
const MAP_LENGTH_OFFSET: usize = MAP_STREAM_ID_OFFSET + 1;
/// Byte width of a 16-bit length field.
const LENGTH_FIELD_LEN: usize = 2;
/// Byte offset of the `flags` byte, right after the prefix.
const FLAGS_OFFSET: usize = PREFIX_LEN;
/// Byte offset of the reserved + `marker_bit` byte.
const RESERVED_OFFSET: usize = FLAGS_OFFSET + 1;
/// Byte offset of `program_stream_info_length`.
const PROG_INFO_LEN_OFFSET: usize = RESERVED_OFFSET + 1;
/// Byte offset of the `program_stream_info` descriptor loop.
const PROG_INFO_OFFSET: usize = PROG_INFO_LEN_OFFSET + LENGTH_FIELD_LEN;
/// Bytes between the prefix and `program_stream_info`: `flags`(1) +
/// reserved(1) + `program_stream_info_length`(2).
const PROG_INFO_PREFIX_LEN: usize = 1 + 1 + LENGTH_FIELD_LEN;
/// Minimum PSM packet: prefix + `program_stream_map_length` + CRC-32.
const MIN_PSM_LEN: usize = PREFIX_LEN + LENGTH_FIELD_LEN + CRC_LEN;
/// `elementary_stream_id` value that carries an
/// `elementary_stream_id_extension` when `single_extension_stream_flag == 0`
/// (Table 2-41).
const STREAM_ID_EXTENSION_TRIGGER: u8 = 0xFD;

/// Byte offsets within an elementary-stream entry (Table 2-41).
const ES_STREAM_TYPE_OFFSET: usize = 0;
const ES_STREAM_ID_OFFSET: usize = ES_STREAM_TYPE_OFFSET + 1;
const ES_INFO_LENGTH_OFFSET: usize = ES_STREAM_ID_OFFSET + 1;
/// Byte offsets within the `elementary_stream_id_extension` pseudo descriptor.
const PSEUDO_TAG_OFFSET: usize = 0;
const PSEUDO_LENGTH_OFFSET: usize = PSEUDO_TAG_OFFSET + 1;
const PSEUDO_EXTENSION_OFFSET: usize = PSEUDO_LENGTH_OFFSET + 1;
const PSEUDO_DESCRIPTORS_OFFSET: usize = PSEUDO_EXTENSION_OFFSET + 1;

/// Masks of the individual bits of a header byte.
const CURRENT_NEXT_INDICATOR_MASK: u8 = 0x80;
const SINGLE_EXTENSION_STREAM_FLAG_MASK: u8 = 0x40;
/// The marker bit in the reserved byte (Table 2-41).
const RESERVED_MARKER_MASK: u8 = 0x01;
/// Bit shifts of `current_next_indicator` and `single_extension_stream_flag`
/// within the flags byte.
const CURRENT_NEXT_SHIFT: u32 = 7;
const SINGLE_EXTENSION_SHIFT: u32 = 6;

/// An elementary stream descriptor entry with optional stream_id_extension.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct EsMapEntry<'a> {
    /// `stream_type` per ISO/IEC 13818-1 Table 2-29.
    pub stream_type: u8,
    /// `elementary_stream_id`.
    pub elementary_stream_id: u8,
    /// If `elementary_stream_id == 0xFD` and `single_extension_stream_flag == 0`,
    /// this holds the `elementary_stream_id_extension`. Otherwise `None`.
    pub stream_id_extension: Option<u8>,
    /// `pseudo_descriptor_tag` as carried (present exactly when
    /// `stream_id_extension` is `Some`). ISO/IEC 13818-1 §2.5.4.2 fixes it at
    /// `0x01`; a rebuilt entry leaves it `None` and the serializer writes
    /// `0x01`, so a non-conforming stream's own value round-trips (#2744).
    pub pseudo_descriptor_tag: Option<u8>,
    /// `pseudo_descriptor_length` as carried; see
    /// [`pseudo_descriptor_tag`](Self::pseudo_descriptor_tag).
    pub pseudo_descriptor_length: Option<u8>,
    /// `ES_info` descriptor loop for this elementary stream (ISO/IEC 13818-1
    /// §2.6, the same `descriptor()` sequence a PMT stream carries).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub descriptors: RawDescriptorLoop<'a>,
}

/// A parsed Program Stream Map.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ProgramStreamMap<'a> {
    /// `current_next_indicator` (1 bit).
    pub current_next_indicator: bool,
    /// `single_extension_stream_flag` (1 bit).
    pub single_extension_stream_flag: bool,
    /// The `reserved` bit of the flags byte, as carried (Table 2-41).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_flag: ReservedOnes<1>,
    /// `program_stream_map_version` (5 bits).
    pub version: u8,
    /// The 7 `reserved` bits before the `marker_bit`, as carried (Table 2-41).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_bits: ReservedOnes<RESERVED_BITS_WIDTH>,
    /// `program_stream_info` descriptor loop for the program stream itself.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub program_stream_info: RawDescriptorLoop<'a>,
    /// Per-elementary-stream entries.
    pub elementary_stream_map: Vec<EsMapEntry<'a>>,
    /// The raw CRC-32 value in the trailer (validated on parse).
    pub crc: u32,
}

impl<'a> Parse<'a> for ProgramStreamMap<'a> {
    type Error = Error;

    fn parse(b: &'a [u8]) -> Result<Self> {
        if b.len() < MIN_PSM_LEN {
            // prefix + psm_length(2) + CRC(4) = minimum
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    MIN_PSM_LEN,
                    b.len(),
                    "program_stream_map",
                ),
            ));
        }

        // packet_start_code_prefix (3 bytes) + map_stream_id (1 byte)
        let start = broadcast_core::wire::Reader::at(b, 0).u32("start")? >> u8::BITS;
        if start != PACKET_START_CODE_PREFIX {
            return Err(Error::BadMapStreamId(b[MAP_STREAM_ID_OFFSET]));
        }
        if b[MAP_STREAM_ID_OFFSET] != MAP_STREAM_ID {
            return Err(Error::BadMapStreamId(b[MAP_STREAM_ID_OFFSET]));
        }

        let map_length = usize::from(
            broadcast_core::wire::Reader::at(b, MAP_LENGTH_OFFSET)
                .u16("program_stream_map_length")?,
        );
        let crc_end = PREFIX_LEN + map_length;
        // `program_stream_map_length` max 1018 (Table 2-41), the same ceiling
        // the serializer enforces, so every accepted PSM can be written back
        // (#2744).
        if !(FIXED_BODY_LEN + CRC_LEN..=MAP_LENGTH_MAX).contains(&map_length) || b.len() < crc_end {
            return Err(Error::MapLengthOverflow {
                map_length,
                available: b.len().saturating_sub(PREFIX_LEN),
            });
        }

        let crc_data_end = crc_end - CRC_LEN;
        let crc_data = &b[0..crc_data_end];
        let stored_crc = broadcast_core::wire::Reader::at(b, crc_data_end).u32("stored_crc")?;
        crc32_mpeg2::verify(crc_data, stored_crc, "PSM")?;

        // flags byte: current_next(1) | single_extension(1) | reserved(1) | version(5)
        let flags = b[FLAGS_OFFSET];
        let current_next_indicator = flags & CURRENT_NEXT_INDICATOR_MASK != 0;
        let single_extension_stream_flag = flags & SINGLE_EXTENSION_STREAM_FLAG_MASK != 0;
        let version = flags & VERSION_MASK;

        // reserved byte (7 bits reserved + marker_bit)
        if b[RESERVED_OFFSET] & RESERVED_MARKER_MASK == 0 {
            return Err(Error::BadMarker("program_stream_map marker_bit"));
        }

        let program_stream_info_length = usize::from(
            broadcast_core::wire::Reader::at(b, PROG_INFO_LEN_OFFSET)
                .u16("program_stream_info_length")?,
        );

        let info_start = PREFIX_LEN + PROG_INFO_PREFIX_LEN;
        let info_end = info_start + program_stream_info_length;

        // Table 2-41 order: program_stream_info_length(16), descriptor()×N,
        // THEN elementary_stream_map_length(16) — the length field follows
        // the program descriptor loop, not the reverse (#1050).
        if crc_data_end < info_end + LENGTH_FIELD_LEN {
            return Err(Error::MapLengthOverflow {
                map_length,
                available: b.len().saturating_sub(PREFIX_LEN),
            });
        }
        let elementary_stream_map_length = usize::from(
            broadcast_core::wire::Reader::at(b, info_end).u16("elementary_stream_map_length")?,
        );

        let es_start = info_end + LENGTH_FIELD_LEN; // after elementary_stream_map_length(2)
        let es_end = es_start + elementary_stream_map_length;

        if crc_data_end < es_end {
            return Err(Error::MapLengthOverflow {
                map_length,
                available: b.len().saturating_sub(PREFIX_LEN),
            });
        }

        let program_stream_info = RawDescriptorLoop::new(&b[info_start..info_end]);

        let es_data = &b[es_start..es_end];
        let elementary_stream_map = parse_es_loop(es_data, single_extension_stream_flag)?;
        // Entry boundaries that do not land on the declared
        // `elementary_stream_map_length` leave bytes no entry claims. The
        // parsed struct cannot carry them, so accepting them would make the
        // re-serialized PSM shorter than the wire one and desynchronise every
        // caller that advances by `serialized_len()` (#2743).
        let parsed_es_len: usize = elementary_stream_map.iter().map(es_entry_len).sum();
        if parsed_es_len != es_data.len() {
            return Err(Error::ElementaryStreamMapTrailingBytes {
                declared: es_data.len(),
                parsed: parsed_es_len,
            });
        }

        Ok(ProgramStreamMap {
            current_next_indicator,
            single_extension_stream_flag,
            reserved_flag: ReservedOnes::from_bits(u64::from((flags >> RESERVED_FLAG_SHIFT) & 1)),
            version,
            reserved_bits: ReservedOnes::from_bits(u64::from(
                b[RESERVED_OFFSET] >> RESERVED_BITS_SHIFT,
            )),
            program_stream_info,
            elementary_stream_map,
            crc: stored_crc,
        })
    }
}

fn parse_es_loop(data: &[u8], single_flag: bool) -> Result<Vec<EsMapEntry<'_>>> {
    let mut entries = Vec::new();
    let mut pos = 0;
    while pos + ES_ENTRY_HEADER_LEN <= data.len() {
        let stream_type = data[pos + ES_STREAM_TYPE_OFFSET];
        let elementary_stream_id = data[pos + ES_STREAM_ID_OFFSET];
        let es_info_length = u16::from_be_bytes([
            data[pos + ES_INFO_LENGTH_OFFSET],
            data[pos + ES_INFO_LENGTH_OFFSET + 1],
        ]) as usize;
        let entry_hdr_end = pos + ES_ENTRY_HEADER_LEN;
        let entry_end = entry_hdr_end + es_info_length;
        need_in(data, entry_end, "elementary_stream_map entry descriptors")?;

        let (pseudo_descriptor, stream_id_extension, descriptors) =
            if elementary_stream_id == STREAM_ID_EXTENSION_TRIGGER && !single_flag {
                // Extension form with pseudo descriptor
                if es_info_length < PSEUDO_DESCRIPTOR_LEN {
                    return Err(Error::BufferTooShort(
                        broadcast_core::error::BufferTooShort::new(
                            PSEUDO_DESCRIPTOR_LEN,
                            es_info_length,
                            "pseudo descriptor for stream_id_extension",
                        ),
                    ));
                }
                // pseudo_descriptor_tag + pseudo_descriptor_length + marker+extension
                if data[entry_hdr_end + PSEUDO_EXTENSION_OFFSET] & MARKER_BIT == 0 {
                    return Err(Error::BadMarker("elementary_stream_id_extension marker"));
                }
                let ext = data[entry_hdr_end + PSEUDO_EXTENSION_OFFSET] & EXTENSION_MASK;
                let desc = &data[entry_hdr_end + PSEUDO_DESCRIPTORS_OFFSET..entry_end];
                let tag = data[entry_hdr_end + PSEUDO_TAG_OFFSET];
                let length = data[entry_hdr_end + PSEUDO_LENGTH_OFFSET];
                (Some((tag, length)), Some(ext), desc)
            } else {
                let desc = &data[entry_hdr_end..entry_end];
                (None, None, desc)
            };

        entries.push(EsMapEntry {
            stream_type,
            elementary_stream_id,
            stream_id_extension,
            pseudo_descriptor_tag: pseudo_descriptor.map(|(tag, _)| tag),
            pseudo_descriptor_length: pseudo_descriptor.map(|(_, length)| length),
            descriptors: RawDescriptorLoop::new(descriptors),
        });

        pos = entry_end;
    }
    Ok(entries)
}

/// Bytes one elementary-stream entry occupies on the wire:
/// `stream_type(1) + elementary_stream_id(1) + ES_info_length(2)` + the
/// optional 3-byte pseudo descriptor + the descriptor bytes.
fn es_entry_len(e: &EsMapEntry<'_>) -> usize {
    ES_ENTRY_HEADER_LEN
        + if e.stream_id_extension.is_some() {
            PSEUDO_DESCRIPTOR_LEN
        } else {
            0
        }
        + e.descriptors.len()
}

/// Wire length of a PSM packet at the start of `data`: the 6-byte prefix
/// (`packet_start_code_prefix`, `map_stream_id`, `program_stream_map_length`)
/// plus `program_stream_map_length` (ISO/IEC 13818-1 Table 2-41).
pub(crate) fn program_stream_map_wire_len(data: &[u8]) -> Result<usize> {
    need_in(data, PREFIX_LEN, "program_stream_map prefix")?;
    let map_length = usize::from(
        broadcast_core::wire::Reader::at(data, MAP_LENGTH_OFFSET)
            .u16("program_stream_map_length")?,
    );
    Ok(PREFIX_LEN + map_length)
}

/// Write the elementary-stream loop straight into `out` (exactly the sum of
/// [`es_entry_len`], checked by the caller), no intermediate owned copies
/// (audit r14-MPS-O1).
fn write_es_loop(entries: &[EsMapEntry<'_>], single_flag: bool, out: &mut [u8]) -> Result<()> {
    let mut at = 0usize;
    for e in entries {
        let extension_form = e.elementary_stream_id == STREAM_ID_EXTENSION_TRIGGER && !single_flag;
        if extension_form != e.stream_id_extension.is_some() {
            return Err(broadcast_core::error::InvalidField::new(
                "elementary_stream_map.stream_id_extension",
                "present exactly when elementary_stream_id is 0xFD and single_extension_stream_flag is 0",
            )
            .into());
        }
        let entry_len = es_entry_len(e);
        let dst = &mut out[at..at + entry_len];
        dst[ES_STREAM_TYPE_OFFSET] = e.stream_type;
        dst[ES_STREAM_ID_OFFSET] = e.elementary_stream_id;
        let info_len = entry_len - ES_ENTRY_HEADER_LEN;
        let info_len =
            broadcast_core::len::fit_u16(info_len, "elementary_stream_map.ES_info_length")?;
        dst[ES_INFO_LENGTH_OFFSET..ES_ENTRY_HEADER_LEN].copy_from_slice(&info_len.to_be_bytes());
        let mut c = ES_ENTRY_HEADER_LEN;
        if let Some(ext) = e.stream_id_extension {
            // Written back as carried (§2.5.4.2 fixes a rebuilt one to tag
            // 0x01), so a non-conforming stream is not rewritten (#2744).
            dst[c] = e.pseudo_descriptor_tag.unwrap_or(PSEUDO_DESCRIPTOR_TAG);
            dst[c + PSEUDO_LENGTH_OFFSET] = match e.pseudo_descriptor_length {
                Some(length) => length,
                None => broadcast_core::len::fit_u8(
                    1 + e.descriptors.len(),
                    "elementary_stream_map.pseudo_descriptor_length",
                )?,
            };
            let ext = broadcast_core::len::fit_bits(
                u64::from(ext),
                EXTENSION_BITS,
                "elementary_stream_map.elementary_stream_id_extension",
            )? as u8;
            dst[c + PSEUDO_EXTENSION_OFFSET] = MARKER_BIT | ext;
            c += PSEUDO_DESCRIPTOR_LEN;
        }
        dst[c..].copy_from_slice(e.descriptors.raw());
        at += entry_len;
    }
    Ok(())
}

impl Serialize for ProgramStreamMap<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let prog_info_len = self.program_stream_info.len();
        let es_loop_len: usize = self.elementary_stream_map.iter().map(es_entry_len).sum();
        // PREFIX_LEN + flags(1) + reserved(1) + prog_info_len(2) + prog_info
        // + es_map_len(2) + es_loop + CRC(4)
        PREFIX_LEN + FIXED_BODY_LEN + prog_info_len + es_loop_len + CRC_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let total = self.serialized_len();
        need_out(buf, total, "ProgramStreamMap")?;

        // packet_start_code_prefix (3 bytes)
        buf[..START_CODE_PREFIX_LEN].copy_from_slice(&PACKET_START_CODE_PREFIX.to_be_bytes()[1..]);
        // map_stream_id
        buf[MAP_STREAM_ID_OFFSET] = MAP_STREAM_ID;

        let prog_info_len = self.program_stream_info.len();
        let es_loop_len: usize = self.elementary_stream_map.iter().map(es_entry_len).sum();

        // map_length counts every byte after the field, CRC_32 included (Table 2-41)
        let map_length = FIXED_BODY_LEN + prog_info_len + es_loop_len + CRC_LEN;
        // program_stream_map_length max is 1018 (0x3FA) per Table 2-41 — checked
        // in usize before any narrowing (#1129).
        if map_length > MAP_LENGTH_MAX {
            return Err(broadcast_core::error::FieldOverflow::new(
                "program_stream_map.program_stream_map_length",
                map_length as u64,
                MAP_LENGTH_MAX as u64,
            )
            .into());
        }
        let map_length = broadcast_core::len::fit_u16(
            map_length,
            "program_stream_map.program_stream_map_length",
        )?;
        buf[MAP_LENGTH_OFFSET..PREFIX_LEN].copy_from_slice(&map_length.to_be_bytes());

        // flags: current_next(1) + single_extension(1) + reserved(1, convention
        // is set) + version(5). W8 (#1119): the reserved bit (bit 5) was
        // always written 0 instead of the conventional 1.
        let version = broadcast_core::len::fit_bits(
            u64::from(self.version),
            VERSION_BITS,
            "program_stream_map.program_stream_map_version",
        )? as u8;
        buf[FLAGS_OFFSET] = (u8::from(self.current_next_indicator) << CURRENT_NEXT_SHIFT)
            | (u8::from(self.single_extension_stream_flag) << SINGLE_EXTENSION_SHIFT)
            | ((self.reserved_flag.get() as u8) << RESERVED_FLAG_SHIFT)
            | version;

        // reserved(7, convention is all set) + marker_bit(1).
        // W8 (#1119): `0x7F | 0x01` is a no-op (`0x7F` already has bit 0
        // set) and leaves the MSB reserved bit `0` instead of the
        // conventional `1` — real encoders write this byte `0xFF`, so this
        // did not round-trip byte-identically against a real capture.
        buf[RESERVED_OFFSET] =
            ((self.reserved_bits.get() as u8) << RESERVED_BITS_SHIFT) | RESERVED_MARKER_MASK;

        // program_stream_info_length and elementary_stream_map_length are
        // both 16-bit fields; `map_length <= MAP_LENGTH_MAX` above already
        // bounds each of them well under `u16::MAX`, but check explicitly
        // rather than relying on that aggregate bound holding (#1129).
        let prog_info_len_u16 = broadcast_core::len::fit_u16(
            prog_info_len,
            "program_stream_map.program_stream_info_length",
        )?;
        let es_loop_len_u16 = broadcast_core::len::fit_u16(
            es_loop_len,
            "program_stream_map.elementary_stream_map_length",
        )?;
        buf[PROG_INFO_LEN_OFFSET..PROG_INFO_OFFSET]
            .copy_from_slice(&prog_info_len_u16.to_be_bytes());

        // program_stream_info descriptors (Table 2-41: the program descriptor
        // loop comes immediately after program_stream_info_length, at byte
        // 10, BEFORE elementary_stream_map_length — #1050)
        buf[PROG_INFO_OFFSET..PROG_INFO_OFFSET + prog_info_len]
            .copy_from_slice(self.program_stream_info.raw());

        // elementary_stream_map_length, then the elementary stream loop
        let es_len_start = PROG_INFO_OFFSET + prog_info_len;
        buf[es_len_start..es_len_start + LENGTH_FIELD_LEN]
            .copy_from_slice(&es_loop_len_u16.to_be_bytes());
        let es_start = es_len_start + LENGTH_FIELD_LEN;
        write_es_loop(
            &self.elementary_stream_map,
            self.single_extension_stream_flag,
            &mut buf[es_start..es_start + es_loop_len],
        )?;

        // CRC-32 over everything before it
        let crc_offset = es_start + es_loop_len;
        crc32_mpeg2::seal(buf, crc_offset)?;

        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn serialize_rejects_version_over_5_bits() {
        let psm = ProgramStreamMap {
            current_next_indicator: true,
            single_extension_stream_flag: false,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 0x20,
            program_stream_info: RawDescriptorLoop::new(&[]),
            elementary_stream_map: vec![],
            crc: 0,
        };
        let mut buf = vec![0u8; 64];
        assert!(matches!(
            psm.serialize_into(&mut buf),
            Err(Error::FieldOverflow(_))
        ));
    }

    fn one_entry_map<'a>(
        single: bool,
        id: u8,
        extension: Option<u8>,
        descriptors: &'a [u8],
    ) -> ProgramStreamMap<'a> {
        ProgramStreamMap {
            current_next_indicator: true,
            single_extension_stream_flag: single,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 1,
            program_stream_info: RawDescriptorLoop::new(&[]),
            elementary_stream_map: vec![EsMapEntry {
                stream_type: 0x02,
                elementary_stream_id: id,
                stream_id_extension: extension,
                pseudo_descriptor_tag: None,
                pseudo_descriptor_length: None,
                descriptors: RawDescriptorLoop::new(descriptors),
            }],
            crc: 0,
        }
    }

    #[test]
    fn every_seven_bit_extension_round_trips_and_no_wider_one_is_written() {
        for extension in 0..=u8::MAX {
            let psm = one_entry_map(
                false,
                STREAM_ID_EXTENSION_TRIGGER,
                Some(extension),
                &[0x0A, 0x00],
            );
            let mut buf = vec![0u8; psm.serialized_len()];
            let written = psm.serialize_into(&mut buf);
            if extension <= EXTENSION_MASK {
                assert_eq!(written, Ok(buf.len()), "{extension}");
                let parsed = ProgramStreamMap::parse(&buf).unwrap();
                assert_eq!(
                    parsed.elementary_stream_map[0].stream_id_extension,
                    Some(extension)
                );
                let mut again = vec![0u8; parsed.serialized_len()];
                parsed.serialize_into(&mut again).unwrap();
                assert_eq!(again, buf, "{extension}");
            } else {
                assert!(
                    matches!(written, Err(Error::FieldOverflow(_))),
                    "{extension}: {written:?}"
                );
            }
        }
    }

    #[test]
    fn the_extension_form_is_written_only_where_parse_reads_it() {
        let incoherent = [
            one_entry_map(false, 0xE0, Some(1), &[]),
            one_entry_map(
                false,
                STREAM_ID_EXTENSION_TRIGGER,
                None,
                &[0x0A, 0x00, 0x01],
            ),
            one_entry_map(true, STREAM_ID_EXTENSION_TRIGGER, Some(1), &[]),
        ];
        for psm in &incoherent {
            let mut buf = vec![0u8; psm.serialized_len()];
            assert!(
                matches!(psm.serialize_into(&mut buf), Err(Error::InvalidField(_))),
                "{:?}",
                psm.elementary_stream_map
            );
        }
        for psm in [
            one_entry_map(true, STREAM_ID_EXTENSION_TRIGGER, None, &[0x0A, 0x00]),
            one_entry_map(false, 0xE0, None, &[0x0A, 0x00]),
        ] {
            let mut buf = vec![0u8; psm.serialized_len()];
            psm.serialize_into(&mut buf).unwrap();
            let parsed = ProgramStreamMap::parse(&buf).unwrap();
            assert_eq!(parsed.elementary_stream_map, psm.elementary_stream_map);
        }
    }

    /// Build a valid PSM programmatically and verify round-trip.
    #[test]
    fn psm_build_and_round_trip() {
        let entries = vec![EsMapEntry {
            stream_type: 0x02, // MPEG-2 video
            elementary_stream_id: 0xE0,
            stream_id_extension: None,
            pseudo_descriptor_tag: None,
            pseudo_descriptor_length: None,
            descriptors: RawDescriptorLoop::new(&[0x0A, 0x04, b'H', b'E', b'L', b'L']), // registration descriptor
        }];

        let psm = ProgramStreamMap {
            current_next_indicator: true,
            single_extension_stream_flag: false,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 3,
            program_stream_info: RawDescriptorLoop::new(&[]),
            elementary_stream_map: entries,
            crc: 0, // will be overwritten by serialize
        };

        let mut buf = vec![0u8; psm.serialized_len()];
        psm.serialize_into(&mut buf).unwrap();
        assert_eq!(buf[..4], PSM_START_CODE.to_be_bytes());
        assert_eq!(PSM_START_CODE, 0x0000_01BC);

        // Parse back
        let parsed = ProgramStreamMap::parse(&buf).unwrap();
        assert!(parsed.current_next_indicator);
        assert!(!parsed.single_extension_stream_flag);
        assert_eq!(parsed.version, 3);
        assert!(parsed.program_stream_info.is_empty());
        assert_eq!(parsed.elementary_stream_map.len(), 1);
        assert_eq!(parsed.elementary_stream_map[0].stream_type, 0x02);
        assert_eq!(parsed.elementary_stream_map[0].elementary_stream_id, 0xE0);
        assert!(
            parsed.elementary_stream_map[0]
                .stream_id_extension
                .is_none()
        );
        assert_eq!(
            parsed.elementary_stream_map[0].descriptors.raw(),
            &[0x0A, 0x04, b'H', b'E', b'L', b'L']
        );

        // Byte-exact round-trip
        let mut out2 = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut out2).unwrap();
        assert_eq!(&out2[..], &buf[..], "byte-exact round-trip mismatch");

        // Mutation test: change version, output must differ
        let psm_mut = ProgramStreamMap {
            current_next_indicator: true,
            single_extension_stream_flag: false,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 7,
            program_stream_info: RawDescriptorLoop::new(&[]),
            elementary_stream_map: vec![EsMapEntry {
                stream_type: 0x02,
                elementary_stream_id: 0xE0,
                stream_id_extension: None,
                pseudo_descriptor_tag: None,
                pseudo_descriptor_length: None,
                descriptors: RawDescriptorLoop::new(&[0x0A, 0x04, b'H', b'E', b'L', b'L']),
            }],
            crc: 0,
        };
        let mut out3 = vec![0u8; psm_mut.serialized_len()];
        psm_mut.serialize_into(&mut out3).unwrap();
        assert_ne!(&buf[..], &out3[..]);
    }

    #[test]
    fn psm_with_stream_id_extension() {
        let entries = vec![EsMapEntry {
            stream_type: 0x06, // subtitles
            elementary_stream_id: 0xFD,
            stream_id_extension: Some(0x0F),
            pseudo_descriptor_tag: Some(0x01),
            pseudo_descriptor_length: Some(0x01),
            descriptors: RawDescriptorLoop::new(&[0x59, 0x02, 0x01, 0x02]), // subtitling descriptor
        }];

        let psm = ProgramStreamMap {
            current_next_indicator: true,
            single_extension_stream_flag: false,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 1,
            program_stream_info: RawDescriptorLoop::new(&[]),
            elementary_stream_map: entries,
            crc: 0,
        };

        let mut buf = vec![0u8; psm.serialized_len()];
        psm.serialize_into(&mut buf).unwrap();

        let parsed = ProgramStreamMap::parse(&buf).unwrap();
        assert_eq!(parsed.elementary_stream_map.len(), 1);
        assert_eq!(
            parsed.elementary_stream_map[0].stream_id_extension,
            Some(0x0F)
        );
        assert_eq!(
            parsed.elementary_stream_map[0].descriptors.raw(),
            &[0x59, 0x02, 0x01, 0x02]
        );

        // Byte-exact round-trip
        let mut out2 = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut out2).unwrap();
        assert_eq!(&out2[..], &buf[..]);
    }

    /// MPS-W6 (#1129): `pseudo_descriptor_length` is `1 + descriptors.len()`,
    /// written as `1 + (descriptors.len() as u8)` — the cast happened before
    /// the add, so a 255-byte descriptor overflowed the `u8` addition
    /// (panicking in debug, wrapping in release) rather than being checked.
    #[test]
    fn pseudo_descriptor_length_overflow_is_rejected_not_wrapped() {
        let entries = vec![EsMapEntry {
            stream_type: 0x06,
            elementary_stream_id: 0xFD,
            stream_id_extension: Some(0x01),
            pseudo_descriptor_tag: Some(0x01),
            pseudo_descriptor_length: None,
            descriptors: RawDescriptorLoop::new(&[0u8; 255]),
        }];
        let psm = ProgramStreamMap {
            current_next_indicator: true,
            single_extension_stream_flag: false,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 0,
            program_stream_info: RawDescriptorLoop::new(&[]),
            elementary_stream_map: entries,
            crc: 0,
        };
        let mut buf = vec![0u8; psm.serialized_len()];
        assert!(matches!(
            psm.serialize_into(&mut buf),
            Err(Error::FieldOverflow(_))
        ));
    }

    /// MPS-W6 (#1129): `program_stream_map_length` (spec max 1018, Table
    /// 2-41) was written unchecked with `as u16`.
    #[test]
    fn program_stream_map_length_over_spec_max_is_rejected() {
        let psm = ProgramStreamMap {
            current_next_indicator: true,
            single_extension_stream_flag: false,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 0,
            program_stream_info: RawDescriptorLoop::new(&[0u8; 1009]),
            elementary_stream_map: vec![],
            crc: 0,
        };
        let mut buf = vec![0u8; psm.serialized_len()];
        assert!(matches!(
            psm.serialize_into(&mut buf),
            Err(Error::FieldOverflow(_))
        ));
    }

    /// The boundary: exactly the spec max still serializes and round-trips.
    #[test]
    fn program_stream_map_length_at_spec_max_round_trips() {
        // map_length = 6 + prog_info_len + es_loop_len + CRC(4); want 1018.
        let psm = ProgramStreamMap {
            current_next_indicator: true,
            single_extension_stream_flag: false,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 0,
            program_stream_info: RawDescriptorLoop::new(&[0u8; 1008]),
            elementary_stream_map: vec![],
            crc: 0,
        };
        let mut buf = vec![0u8; psm.serialized_len()];
        psm.serialize_into(&mut buf).unwrap();
        let parsed = ProgramStreamMap::parse(&buf).unwrap();
        assert_eq!(parsed.program_stream_info.len(), 1008);
    }

    /// #1050 regression: a conformant PSM with a non-empty program
    /// descriptor loop. TSDuck cannot generate PS, and the committed
    /// ffmpeg fixture (`fixtures/ps/ffmpeg-mpeg2-ps.mpg`) carries no
    /// PSM at all (VOB/MPEG-PS from ffmpeg's muxer omits it), so this is
    /// hand-built directly from ISO/IEC 13818-1 Table 2-41's field order —
    /// the oracle: `program_stream_info_length(16)`, `descriptor()×N`,
    /// THEN `elementary_stream_map_length(16)`, `stream_map()×N`, `CRC_32`.
    /// Before the fix, parse took the program loop's first descriptor
    /// bytes (tag=0x05 'C'=0x43 here) as `elementary_stream_map_length`
    /// (0x0543 = 1347), which overflows the buffer and fails with
    /// `MapLengthOverflow` instead of parsing the one ES entry.
    #[test]
    fn psm_with_nonempty_program_descriptor_loop() {
        // One program-level registration descriptor (tag 0x05, len 4, "TEST").
        let prog_descriptor: &[u8] = &[0x05, 0x04, b'T', b'E', b'S', b'T'];
        let entries = vec![EsMapEntry {
            stream_type: 0x02, // MPEG-2 video
            elementary_stream_id: 0xE0,
            stream_id_extension: None,
            pseudo_descriptor_tag: None,
            pseudo_descriptor_length: None,
            descriptors: RawDescriptorLoop::new(&[]),
        }];

        let psm = ProgramStreamMap {
            current_next_indicator: true,
            single_extension_stream_flag: false,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 5,
            program_stream_info: RawDescriptorLoop::new(prog_descriptor),
            elementary_stream_map: entries,
            crc: 0,
        };

        let mut buf = vec![0u8; psm.serialized_len()];
        psm.serialize_into(&mut buf).unwrap();

        // Table 2-41 byte layout check: the program descriptor loop (6 bytes)
        // sits at buf[10..16], directly after program_stream_info_length;
        // elementary_stream_map_length sits at buf[16..18], AFTER it.
        assert_eq!(&buf[10..16], prog_descriptor);
        let es_map_len = u16::from_be_bytes([buf[16], buf[17]]);
        assert_eq!(es_map_len, 4, "one ES entry: stream_type+id+info_len(0)");

        let parsed = ProgramStreamMap::parse(&buf).unwrap();
        assert_eq!(parsed.program_stream_info.raw(), prog_descriptor);
        assert_eq!(parsed.elementary_stream_map.len(), 1);
        assert_eq!(parsed.elementary_stream_map[0].stream_type, 0x02);
        assert_eq!(parsed.elementary_stream_map[0].elementary_stream_id, 0xE0);

        // Byte-exact round-trip
        let mut out2 = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut out2).unwrap();
        assert_eq!(&out2[..], &buf[..]);
    }

    /// W8 (#1119): reserved bits in the flags byte (bit 5) and the
    /// following reserved+marker byte (bits 7-1) are conventionally `1` —
    /// real encoders write byte 6's reserved bit set and byte 7 as `0xFF`.
    /// The flags byte used to always clear bit 5, and byte 7 was written
    /// `0x7F | 0x01` (a no-op, since `0x7F` already has bit 0 set) instead
    /// of `0xFF`, leaving the MSB reserved bit `0`.
    #[test]
    fn reserved_bits_are_set_by_convention() {
        let psm = ProgramStreamMap {
            current_next_indicator: false,
            single_extension_stream_flag: false,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 0,
            program_stream_info: RawDescriptorLoop::new(&[]),
            elementary_stream_map: vec![],
            crc: 0,
        };
        let mut buf = vec![0u8; psm.serialized_len()];
        psm.serialize_into(&mut buf).unwrap();
        assert_eq!(
            buf[6], 0x20,
            "flags byte reserved bit (0x20) must be set even with both flags clear"
        );
        assert_eq!(buf[7], 0xFF, "reserved(7)+marker_bit(1) byte must be 0xFF");
    }

    #[test]
    fn psm_bad_crc_rejected() {
        let psm = ProgramStreamMap {
            current_next_indicator: true,
            single_extension_stream_flag: false,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 0,
            program_stream_info: RawDescriptorLoop::new(&[]),
            elementary_stream_map: vec![],
            crc: 0,
        };
        let mut buf = vec![0u8; psm.serialized_len()];
        psm.serialize_into(&mut buf).unwrap();
        // Corrupt CRC (last 4 bytes)
        let crc_off = buf.len() - 4;
        buf[crc_off] ^= 0xFF;
        assert!(matches!(
            ProgramStreamMap::parse(&buf),
            Err(Error::CrcMismatch(..))
        ));
    }

    fn spec_conformant_psm() -> Vec<u8> {
        let mut b = vec![
            0x00, 0x00, 0x01, 0xBC, 0x00, 0x0E, 0xE1, 0xFF, 0x00, 0x00, 0x00, 0x04, 0x1B, 0xE0,
            0x00, 0x00,
        ];
        let crc = crc32_mpeg2::compute(&b);
        b.extend_from_slice(&crc.to_be_bytes());
        b
    }

    #[test]
    fn parse_counts_the_crc_in_program_stream_map_length() {
        let b = spec_conformant_psm();
        assert_eq!(usize::from(u16::from_be_bytes([b[4], b[5]])), b.len() - 6);
        let psm = ProgramStreamMap::parse(&b).unwrap();
        assert_eq!(psm.elementary_stream_map.len(), 1);
        assert_eq!(psm.elementary_stream_map[0].stream_type, 0x1B);
    }

    #[test]
    fn serialize_counts_the_crc_in_program_stream_map_length() {
        let psm = ProgramStreamMap {
            current_next_indicator: true,
            single_extension_stream_flag: true,
            reserved_flag: Default::default(),
            reserved_bits: Default::default(),
            version: 1,
            program_stream_info: RawDescriptorLoop::new(&[]),
            elementary_stream_map: vec![EsMapEntry {
                stream_type: 0x1B,
                elementary_stream_id: 0xE0,
                stream_id_extension: None,
                pseudo_descriptor_tag: None,
                pseudo_descriptor_length: None,
                descriptors: RawDescriptorLoop::new(&[]),
            }],
            crc: 0,
        };
        let mut o = vec![0u8; psm.serialized_len()];
        psm.serialize_into(&mut o).unwrap();
        assert_eq!(usize::from(u16::from_be_bytes([o[4], o[5]])), o.len() - 6);
        assert_eq!(o, spec_conformant_psm());
    }

    #[test]
    fn map_length_below_the_fixed_body_and_crc_is_rejected() {
        let mut b = spec_conformant_psm();
        b[4] = 0;
        b[5] = 9;
        assert!(matches!(
            ProgramStreamMap::parse(&b),
            Err(Error::MapLengthOverflow { .. })
        ));
    }

    #[test]
    fn psm_in_a_pack_does_not_swallow_the_following_pes() {
        let mut pack = vec![
            0x00, 0x00, 0x01, 0xBA, 0x44, 0x00, 0x04, 0x00, 0x04, 0x01, 0x43, 0x36, 0x3B, 0xF8,
        ];
        pack.extend_from_slice(&spec_conformant_psm());
        pack.extend_from_slice(&[
            0x00, 0x00, 0x01, 0xE0, 0x00, 0x08, 0x80, 0x00, 0x00, 1, 2, 3, 4, 5,
        ]);
        let (p, consumed) = crate::program_stream::parse_pack(&pack).unwrap();
        let p = p.unwrap();
        assert!(p.psm.is_some());
        assert_eq!(p.pes_packets.len(), 1);
        assert_eq!(consumed, pack.len());
    }
}
