//! splice_info_section() — ANSI/SCTE 35 2023r1 §9.6, Table 5 (table_id 0xFC).
//!
//! The top-level SCTE 35 message: a short-form MPEG section carrying one splice
//! command and a splice descriptor loop, trailed by an MPEG CRC-32 (the same
//! `crc32_mpeg2` every PSI/SI section uses; verified §9.6.1 to be the MPEG
//! Systems decoder CRC).
//!
//! ## Encryption (§9.6.1, §11.3)
//!
//! When `encrypted_packet == 1` the region from `splice_command_type` through
//! `E_CRC_32` is encrypted; this parser does **not** decrypt. Such a section is
//! kept as [`SpliceInfoSection::encrypted_payload`] (the raw encrypted bytes,
//! verbatim) and the command / descriptor accessors return nothing — but the
//! section still round-trips byte-for-byte and its CRC is recomputed on
//! serialize. Clear sections (`encrypted_packet == 0`, the overwhelming common
//! case) expose the typed command and descriptor loop.

use crate::commands::AnyCommand;
use crate::descriptor_loop::SpliceDescriptorLoop;
use crate::descriptors::SpliceDescriptorIter;
use crate::error::{Error, Result};
use crate::time::PTS_MAX;
use crate::{NIBBLE_MASK, U16_LEN, be};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::{Parse, Serialize};

/// `table_id` of a splice_info_section (§9.6.1).
pub const TABLE_ID: u8 = 0xFC;

/// Bytes of the fixed header from `table_id` through `splice_command_type`.
const FIXED_HEADER_LEN: usize = 14;

/// Bytes of the trailing CRC_32.
const CRC_LEN: usize = 4;

// splice_info_section byte offsets and field masks (Table 5, §9.6.1).
const SECTION_LENGTH_HEADER_LEN: usize = 3;
const SECTION_LENGTH_LOW_OFFSET: usize = 2;
const SECTION_LENGTH_HIGH_SHIFT: u32 = u8::BITS;
const PROTOCOL_VERSION_OFFSET: usize = 3;
const ENCRYPTED_PACKET_OFFSET: usize = 4;
const ENCRYPTED_PACKET_SHIFT: u32 = 7;
const ENCRYPTED_PACKET_MASK: u8 = 0x80;
const ENCRYPTION_ALGORITHM_OFFSET: usize = 4;
const ENCRYPTION_ALGORITHM_SHIFT: u32 = 1;
const ENCRYPTION_ALGORITHM_MASK: u8 = 0x3F;
const PTS_ADJUSTMENT_TOP_OFFSET: usize = 4;
const PTS_ADJUSTMENT_HIGH_OFFSET: usize = 5;
const PTS_ADJUSTMENT_MID_OFFSET: usize = 6;
const PTS_ADJUSTMENT_LOW_OFFSET: usize = 7;
const PTS_ADJUSTMENT_BOTTOM_OFFSET: usize = 8;
const PTS_ADJUSTMENT_TOP_MASK: u8 = 0x01;
const PTS_ADJUSTMENT_TOP_SHIFT: u32 = 32;
const PTS_ADJUSTMENT_HIGH_SHIFT: u32 = 24;
const PTS_ADJUSTMENT_MID_SHIFT: u32 = 16;
const PTS_ADJUSTMENT_LOW_SHIFT: u32 = 8;
const CW_INDEX_OFFSET: usize = 9;
const TIER_OFFSET: usize = 10;
const TIER_SHIFT: u32 = 4;
const SPLICE_COMMAND_LENGTH_OFFSET: usize = 11;
const SPLICE_COMMAND_LENGTH_LOW_OFFSET: usize = 12;
const SPLICE_COMMAND_TYPE_OFFSET: usize = 13;
const DESCRIPTOR_LOOP_LENGTH_LEN: usize = 2;
const DESCRIPTOR_LOOP_LENGTH_HIGH_SHIFT: u32 = u8::BITS;
const SPLICE_COMMAND_LENGTH_BITS: u32 = 12;
const SECTION_LENGTH_MAX: usize = 4093;
/// Modulus that extracts the low nibble of `tier` (16).
const TIER_NIBBLE_MODULUS: u16 = 1 << TIER_SHIFT;
const LOW_BYTE_MASK_U16: u16 = u8::MAX as u16;
const SAP_TYPE_OFFSET: usize = 1;
const SAP_TYPE_SHIFT: u32 = 4;
const SAP_TYPE_MASK: u8 = 0x03;

/// `tier` value (0xFFF) that downstream equipment shall ignore (§9.6.1).
pub const TIER_IGNORE: u16 = 0x0FFF;

/// `splice_command_length` value (0xFFF) that §9.6.1 reserves as a
/// backwards-compatibility sentinel meaning "ignore this field": a clear
/// section carrying it is parsed by deriving the command's extent from its own
/// structure ([`derive_command_length`]), and an encrypted section whose real
/// length is unknown serializes it.
const SPLICE_COMMAND_LENGTH_IGNORE: u16 = 0x0FFF;

/// The clear (decrypted) splice command and its splice descriptor loop, present
/// only when `encrypted_packet == 0`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ClearPayload<'a> {
    /// The typed splice command (§9.7).
    pub command: AnyCommand<'a>,
    /// The splice descriptor loop (§10.1); walk it typed via
    /// [`SpliceDescriptorLoop::typed`] or take the wire bytes with
    /// [`SpliceDescriptorLoop::raw`].
    pub descriptor_loop: SpliceDescriptorLoop<'a>,
    /// `alignment_stuffing()` (§9.6.1, Table 5): padding bytes between the
    /// descriptor loop and `CRC_32`, present on every section (not only
    /// encrypted ones). Empty for the overwhelming common case of a section
    /// sized to end exactly at the descriptor loop. `parse` captures these
    /// verbatim rather than discarding them (#1102 W2).
    pub alignment_stuffing: &'a [u8],
    /// `true` when the wire `splice_command_length` was the deprecated
    /// `0xFFF` "backwards compatibility" value (§9.6.1: "shall be ignored by
    /// downstream equipment"). `parse` then derived the real command length
    /// from the command's own structure, and `serialize_into` writes `0xFFF`
    /// back so such a section round-trips byte-for-byte. `false` for every
    /// section from a conformant sender and for hand-built sections (the
    /// actual length is always written).
    pub legacy_command_length_sentinel: bool,
}

/// splice_info_section() — §9.6, Table 5.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SpliceInfoSection<'a> {
    /// 2-bit `sap_type` (§9.6.1, Table 6); `0x3` = SAP type not specified.
    pub sap_type: u8,
    /// 8-bit `protocol_version` (0 is the only valid value at present).
    pub protocol_version: u8,
    /// `encrypted_packet` flag (§9.6.1).
    pub encrypted_packet: bool,
    /// 6-bit `encryption_algorithm` (§11.3, Table 29). Undefined when not
    /// encrypted.
    pub encryption_algorithm: u8,
    /// 33-bit `pts_adjustment` (90 kHz ticks), added (wrapping) to every
    /// `pts_time` in the message.
    pub pts_adjustment: u64,
    /// 8-bit `cw_index`. Undefined when not encrypted.
    pub cw_index: u8,
    /// 12-bit `tier` (§9.6.1); 0xFFF shall be ignored downstream.
    pub tier: u16,
    /// The clear command + descriptor loop, present when `encrypted_packet`
    /// is `false`.
    pub clear: Option<ClearPayload<'a>>,
    /// The raw encrypted region (`splice_command_type` through `E_CRC_32`),
    /// present when `encrypted_packet` is `true`. Not decrypted by this crate.
    pub encrypted_payload: Option<&'a [u8]>,
    /// The real `splice_command_length` (§9.6.1) for an encrypted section.
    /// Unlike the encrypted region itself, this field sits *before*
    /// `splice_command_type` and so is readable without decrypting anything;
    /// `parse` always captures it. `None` only for a hand-built encrypted
    /// section that doesn't know it, in which case `serialize_into` falls
    /// back to writing the deprecated `0xFFF` "ignore" sentinel (this
    /// crate's own clear-path parser rejects that sentinel, so a
    /// parse→serialize→parse round-trip through the `None` fallback does not
    /// recover a usable length for a decrypting receiver) (#1102 W1).
    pub encrypted_splice_command_length: Option<u16>,
}

impl<'a> SpliceInfoSection<'a> {
    /// Build a clear (unencrypted) section from a command and a raw descriptor
    /// loop, with `pts_adjustment`/`tier` defaulted to zero / `0x3` sap_type.
    #[must_use]
    pub fn new_clear(command: AnyCommand<'a>, descriptor_loop: SpliceDescriptorLoop<'a>) -> Self {
        Self {
            sap_type: SAP_TYPE_MASK,
            protocol_version: 0,
            encrypted_packet: false,
            encryption_algorithm: 0,
            pts_adjustment: 0,
            cw_index: 0,
            tier: 0,
            clear: Some(ClearPayload {
                command,
                descriptor_loop,
                alignment_stuffing: &[],
                legacy_command_length_sentinel: false,
            }),
            encrypted_payload: None,
            encrypted_splice_command_length: None,
        }
    }

    /// Walk the splice descriptor loop, yielding typed
    /// [`AnySpliceDescriptor`](crate::descriptors::AnySpliceDescriptor)s. Empty
    /// when the section is encrypted.
    #[must_use]
    pub fn descriptors(&self) -> SpliceDescriptorIter<'a> {
        match &self.clear {
            Some(c) => c.descriptor_loop.typed(),
            None => SpliceDescriptorLoop::new(&[]).typed(),
        }
    }

    /// True if `tier == 0xFFF`, which downstream equipment shall ignore.
    #[must_use]
    pub fn tier_is_ignored(&self) -> bool {
        self.tier == TIER_IGNORE
    }

    /// Bytes of the section body from `splice_command_type` through (but not
    /// including) the trailing CRC_32 — the splice_command_length region plus
    /// the descriptor loop and its 2-byte length plus alignment_stuffing, or
    /// the raw encrypted region.
    fn payload_len(&self) -> usize {
        match (&self.clear, self.encrypted_payload) {
            (Some(c), _) => {
                1 + c.command.body_len()
                    + DESCRIPTOR_LOOP_LENGTH_LEN
                    + c.descriptor_loop.len()
                    + c.alignment_stuffing.len()
            }
            (None, Some(enc)) => enc.len(),
            (None, None) => 0,
        }
    }
}

/// Find the byte length of a clear splice command whose wire
/// `splice_command_length` was the ignored `0xFFF` sentinel (§9.6.1).
///
/// `payload` is `[splice_command_type][command body][descriptor_loop_length(2)]
/// [descriptor loop][alignment_stuffing]`. The command body length is the
/// smallest `n` such that (a) the command parses from exactly `n` bytes and
/// (b) the `descriptor_loop_length` that follows ends the loop exactly at the
/// end of `payload` (no alignment stuffing - an ambiguous layout is rejected
/// rather than guessed). Truncated candidates fail (a) for every command with
/// a fixed minimum size, so the first hit is the real length.
fn derive_command_length(command_type: u8, payload: &[u8]) -> Result<usize> {
    for n in 0..=payload.len().saturating_sub(SECTION_LENGTH_HEADER_LEN) {
        let Ok(dll_bytes) = be::<U16_LEN>(payload, 1 + n) else {
            break;
        };
        let dll = usize::from(u16::from_be_bytes(dll_bytes));
        if 1 + n + DESCRIPTOR_LOOP_LENGTH_LEN + dll != payload.len() {
            continue;
        }
        if AnyCommand::dispatch(command_type, &payload[1..1 + n]).is_ok() {
            return Ok(n);
        }
    }
    Err(Error::InvalidField(
        broadcast_core::error::InvalidField::new(
            "splice_info_section.splice_command_length",
            "0xFFF sentinel and the command's extent cannot be derived from its structure",
        ),
    ))
}

/// `section_syntax_indicator` (bit 7) and `private_indicator` (bit 6) of the byte after
/// `table_id`; both are fixed at 0 and the serializer always writes 0.
const SYNTAX_AND_PRIVATE_INDICATOR_MASK: u8 = 0xC0;

impl<'a> Parse<'a> for SpliceInfoSection<'a> {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(
            bytes,
            FIXED_HEADER_LEN + CRC_LEN,
            "splice_info_section header",
        )?;
        if bytes[0] != TABLE_ID {
            return Err(Error::UnexpectedTableId { table_id: bytes[0] });
        }
        if bytes[1] & SYNTAX_AND_PRIVATE_INDICATOR_MASK != 0 {
            return Err(Error::InvalidField(
                broadcast_core::error::InvalidField::new(
                    "splice_info_section.section_syntax_indicator/private_indicator",
                    "must be 0 (§9.6.1, Table 5)",
                ),
            ));
        }
        let sap_type = (bytes[SAP_TYPE_OFFSET] >> SAP_TYPE_SHIFT) & SAP_TYPE_MASK;
        let section_length = (u16::from(bytes[SAP_TYPE_OFFSET] & NIBBLE_MASK)
            << SECTION_LENGTH_HIGH_SHIFT)
            | u16::from(bytes[SECTION_LENGTH_LOW_OFFSET]);
        if section_length as usize > SECTION_LENGTH_MAX {
            return Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "splice_info_section.section_length",
                    u64::from(section_length),
                    SECTION_LENGTH_MAX as u64,
                ),
            ));
        }
        let total = SECTION_LENGTH_HEADER_LEN + section_length as usize;
        if bytes.len() < total {
            return Err(Error::LengthOverflow {
                declared: section_length as usize,
                available: bytes.len().saturating_sub(SECTION_LENGTH_HEADER_LEN),
                what: "splice_info_section section_length",
            });
        }
        // Verify CRC over the whole section (table_id..=CRC_32), prior to any
        // decryption (§9.6.1). Guard total >= FIXED_HEADER_LEN + CRC_LEN before
        // computing crc_pos so that section_length == 0 doesn't underflow (#216).
        if total < FIXED_HEADER_LEN + CRC_LEN {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    FIXED_HEADER_LEN + CRC_LEN,
                    total,
                    "splice_info_section body + CRC",
                ),
            ));
        }
        let crc_pos = total - CRC_LEN;
        let (crc_region, crc_bytes) =
            bytes[..total]
                .split_last_chunk::<CRC_LEN>()
                .ok_or(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        FIXED_HEADER_LEN + CRC_LEN,
                        bytes.len(),
                        "splice_info_section header",
                    ),
                ))?;
        let expected = u32::from_be_bytes(*crc_bytes);
        broadcast_common::crc32_mpeg2::verify(crc_region, expected, "splice_info_section")
            .map_err(Error::CrcMismatch)?;

        let protocol_version = bytes[PROTOCOL_VERSION_OFFSET];
        let encrypted_packet = bytes[ENCRYPTED_PACKET_OFFSET] & ENCRYPTED_PACKET_MASK != 0;
        let encryption_algorithm = (bytes[ENCRYPTION_ALGORITHM_OFFSET]
            >> ENCRYPTION_ALGORITHM_SHIFT)
            & ENCRYPTION_ALGORITHM_MASK;
        let pts_adjustment =
            (u64::from(bytes[PTS_ADJUSTMENT_TOP_OFFSET] & PTS_ADJUSTMENT_TOP_MASK)
                << PTS_ADJUSTMENT_TOP_SHIFT)
                | (u64::from(bytes[PTS_ADJUSTMENT_HIGH_OFFSET]) << PTS_ADJUSTMENT_HIGH_SHIFT)
                | (u64::from(bytes[PTS_ADJUSTMENT_MID_OFFSET]) << PTS_ADJUSTMENT_MID_SHIFT)
                | (u64::from(bytes[PTS_ADJUSTMENT_LOW_OFFSET]) << PTS_ADJUSTMENT_LOW_SHIFT)
                | u64::from(bytes[PTS_ADJUSTMENT_BOTTOM_OFFSET]);
        let cw_index = bytes[CW_INDEX_OFFSET];
        let tier = (u16::from(bytes[TIER_OFFSET]) << TIER_SHIFT)
            | (u16::from(bytes[SPLICE_COMMAND_LENGTH_OFFSET]) >> TIER_SHIFT);
        let splice_command_length = (u16::from(bytes[SPLICE_COMMAND_LENGTH_OFFSET] & NIBBLE_MASK)
            << SECTION_LENGTH_HIGH_SHIFT)
            | u16::from(bytes[SPLICE_COMMAND_LENGTH_LOW_OFFSET]);
        let splice_command_type = bytes[SPLICE_COMMAND_TYPE_OFFSET];

        let mut section = SpliceInfoSection {
            sap_type,
            protocol_version,
            encrypted_packet,
            encryption_algorithm,
            pts_adjustment,
            cw_index,
            tier,
            clear: None,
            encrypted_payload: None,
            encrypted_splice_command_length: None,
        };

        // Region from splice_command_type (byte 13) through E_CRC_32/CRC_32.
        let payload = &bytes[SPLICE_COMMAND_TYPE_OFFSET..crc_pos];
        if encrypted_packet {
            // Keep the encrypted region (command_type + body + descriptors +
            // E_CRC_32) verbatim; do not attempt to interpret it.
            // W1 (#1102): `splice_command_length` is readable without
            // decrypting anything (it precedes `splice_command_type`) —
            // capture it so serialize can write the real value back instead
            // of the deprecated `0xFFF` sentinel.
            section.encrypted_splice_command_length = Some(splice_command_length);
            section.encrypted_payload = Some(payload);
            return Ok(section);
        }

        // Clear: splice_command_type (1) is payload[0]; the command body is
        // splice_command_length bytes; then descriptor_loop_length (2) + loop.
        // §9.6.1: a splice_command_length of 0xFFF is the deprecated
        // backwards-compatibility value that "shall be ignored by downstream
        // equipment" - the receiver must find the command's extent from its
        // own structure. Real senders (e.g. the TSDuck test corpus) emit it.
        let legacy_command_length_sentinel = splice_command_length == SPLICE_COMMAND_LENGTH_IGNORE;
        let scl = if legacy_command_length_sentinel {
            derive_command_length(splice_command_type, payload)?
        } else {
            splice_command_length as usize
        };
        // payload = [command_type][command_body(scl)][dll(2)][loop]
        need_in(
            payload,
            1 + scl + DESCRIPTOR_LOOP_LENGTH_LEN,
            "splice_info_section command + descriptor_loop_length",
        )?;
        let command_body = &payload[1..1 + scl];
        let command = AnyCommand::dispatch(splice_command_type, command_body)?;

        let dll_pos = 1 + scl;
        let (dll_bytes, _) = payload
            .get(dll_pos..)
            .and_then(|s| s.split_first_chunk::<DESCRIPTOR_LOOP_LENGTH_LEN>())
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    1 + scl + DESCRIPTOR_LOOP_LENGTH_LEN,
                    payload.len(),
                    "splice_info_section command + descriptor_loop_length",
                ),
            ))?;
        let descriptor_loop_length = usize::from(u16::from_be_bytes(*dll_bytes));
        let loop_start = dll_pos + DESCRIPTOR_LOOP_LENGTH_LEN;
        if payload.len() < loop_start + descriptor_loop_length {
            return Err(Error::LengthOverflow {
                declared: descriptor_loop_length,
                available: payload.len().saturating_sub(loop_start),
                what: "splice_info_section descriptor_loop_length",
            });
        }
        let descriptor_loop = &payload[loop_start..loop_start + descriptor_loop_length];
        // W2 (#1102): `alignment_stuffing()` — any bytes between the
        // descriptor loop and the CRC — is captured verbatim, not dropped.
        // `payload` already ends at `crc_pos` (excludes the CRC itself).
        let alignment_stuffing = &payload[loop_start + descriptor_loop_length..];
        section.clear = Some(ClearPayload {
            command,
            descriptor_loop: SpliceDescriptorLoop::new(descriptor_loop),
            alignment_stuffing,
            legacy_command_length_sentinel,
        });
        Ok(section)
    }
}

impl Serialize for SpliceInfoSection<'_> {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        // table_id(1) + flags/length(2) + protocol_version(1) + 5 + cw_index(1)
        // + tier/scl(3) = 13 bytes before splice_command_type, then the payload
        // (command_type..E_CRC_32 / descriptors), then CRC_32(4).
        SPLICE_COMMAND_TYPE_OFFSET + self.payload_len() + CRC_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SpliceInfoSection")?;
        if self.pts_adjustment > PTS_MAX {
            return Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "splice_info_section.pts_adjustment",
                    self.pts_adjustment,
                    PTS_MAX,
                ),
            ));
        }
        // `tier` is 12 bits; its maximum is the `TIER_IGNORE` value itself.
        if self.tier > TIER_IGNORE {
            return Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "splice_info_section.tier",
                    u64::from(self.tier),
                    u64::from(TIER_IGNORE),
                ),
            ));
        }

        // section_length counts the bytes after byte 2 up to and including CRC.
        // Compare in usize BEFORE narrowing to u16: a body of 64 KiB or more
        // must be rejected, not silently wrapped (#1129).
        let section_length_usize = need - SECTION_LENGTH_HEADER_LEN;
        if section_length_usize > SECTION_LENGTH_MAX {
            return Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "splice_info_section.section_length",
                    section_length_usize as u64,
                    SECTION_LENGTH_MAX as u64,
                ),
            ));
        }
        let section_length = section_length_usize as u16;

        buf[0] = TABLE_ID;
        // section_syntax_indicator=0, private_indicator=0, sap_type(2),
        // section_length(12).
        buf[1] = (broadcast_core::len::fit_mask(
            self.sap_type,
            SAP_TYPE_MASK,
            "splice_info_section.sap_type",
        )? << SAP_TYPE_SHIFT)
            | ((section_length >> SECTION_LENGTH_HIGH_SHIFT) as u8 & NIBBLE_MASK);
        buf[SECTION_LENGTH_LOW_OFFSET] = (section_length & LOW_BYTE_MASK_U16) as u8;
        buf[PROTOCOL_VERSION_OFFSET] = self.protocol_version;
        buf[ENCRYPTED_PACKET_OFFSET] = (u8::from(self.encrypted_packet) << ENCRYPTED_PACKET_SHIFT)
            | (broadcast_core::len::fit_mask(
                self.encryption_algorithm,
                ENCRYPTION_ALGORITHM_MASK,
                "splice_info_section.encryption_algorithm",
            )? << ENCRYPTION_ALGORITHM_SHIFT)
            | ((self.pts_adjustment >> PTS_ADJUSTMENT_TOP_SHIFT) as u8 & PTS_ADJUSTMENT_TOP_MASK);
        buf[PTS_ADJUSTMENT_HIGH_OFFSET] = (self.pts_adjustment >> PTS_ADJUSTMENT_HIGH_SHIFT) as u8;
        buf[PTS_ADJUSTMENT_MID_OFFSET] = (self.pts_adjustment >> PTS_ADJUSTMENT_MID_SHIFT) as u8;
        buf[PTS_ADJUSTMENT_LOW_OFFSET] = (self.pts_adjustment >> PTS_ADJUSTMENT_LOW_SHIFT) as u8;
        buf[PTS_ADJUSTMENT_BOTTOM_OFFSET] = self.pts_adjustment as u8;
        buf[CW_INDEX_OFFSET] = self.cw_index;
        buf[TIER_OFFSET] = (self.tier >> TIER_SHIFT) as u8;

        // payload region (after splice_command_length byte at index 12).
        match (&self.clear, self.encrypted_payload) {
            (Some(c), _) => {
                // splice_command_length is a 12-bit field; check before
                // narrowing so a body of 4096 bytes or more is rejected
                // instead of wrapping (#1129).
                let real_scl = broadcast_core::len::fit_bits(
                    c.command.body_len() as u64,
                    SPLICE_COMMAND_LENGTH_BITS,
                    "splice_info_section.splice_command_length",
                )? as u16;
                // A section parsed with the deprecated 0xFFF sentinel keeps it.
                let scl = if c.legacy_command_length_sentinel {
                    SPLICE_COMMAND_LENGTH_IGNORE
                } else {
                    real_scl
                };
                buf[SPLICE_COMMAND_LENGTH_OFFSET] = (((self.tier % TIER_NIBBLE_MODULUS) as u8)
                    << TIER_SHIFT)
                    | ((scl >> SECTION_LENGTH_HIGH_SHIFT) as u8 & NIBBLE_MASK);
                buf[SPLICE_COMMAND_LENGTH_LOW_OFFSET] = (scl & LOW_BYTE_MASK_U16) as u8;
                buf[SPLICE_COMMAND_TYPE_OFFSET] = c.command.command_type();
                let mut pos = FIXED_HEADER_LEN;
                pos += c.command.serialize_body_into(&mut buf[pos..])?;
                // descriptor_loop_length is a 16-bit field; same reasoning.
                let dll = broadcast_core::len::fit_u16(
                    c.descriptor_loop.len(),
                    "splice_info_section.descriptor_loop_length",
                )?;
                buf[pos] = (dll >> DESCRIPTOR_LOOP_LENGTH_HIGH_SHIFT) as u8;
                buf[pos + 1] = (dll & LOW_BYTE_MASK_U16) as u8;
                pos += DESCRIPTOR_LOOP_LENGTH_LEN;
                buf[pos..pos + c.descriptor_loop.len()].copy_from_slice(c.descriptor_loop.raw());
                pos += c.descriptor_loop.len();
                // W2 (#1102): re-emit alignment_stuffing instead of dropping
                // it (both are counted by `payload_len`/`serialized_len`).
                buf[pos..pos + c.alignment_stuffing.len()].copy_from_slice(c.alignment_stuffing);
                pos += c.alignment_stuffing.len();
                debug_assert_eq!(pos, need - CRC_LEN);
            }
            (None, Some(enc)) => {
                // W1 (#1102): `splice_command_length` sits before
                // `splice_command_type`, outside the encrypted region, so
                // `parse` already captured the real value — write it back
                // verbatim rather than the deprecated `0xFFF` sentinel (which
                // this crate's own clear-path parser rejects, so a
                // decrypting receiver that trusted the sentinel would
                // misframe). Fall back to the sentinel only when a
                // hand-built section genuinely doesn't know it.
                let scl = broadcast_core::len::fit_bits(
                    u64::from(
                        self.encrypted_splice_command_length
                            .unwrap_or(SPLICE_COMMAND_LENGTH_IGNORE),
                    ),
                    SPLICE_COMMAND_LENGTH_BITS,
                    "splice_info_section.splice_command_length",
                )? as u16;
                buf[SPLICE_COMMAND_LENGTH_OFFSET] = (((self.tier % TIER_NIBBLE_MODULUS) as u8)
                    << TIER_SHIFT)
                    | ((scl >> SECTION_LENGTH_HIGH_SHIFT) as u8 & NIBBLE_MASK);
                buf[SPLICE_COMMAND_LENGTH_LOW_OFFSET] = (scl & LOW_BYTE_MASK_U16) as u8;
                buf[SPLICE_COMMAND_TYPE_OFFSET..SPLICE_COMMAND_TYPE_OFFSET + enc.len()]
                    .copy_from_slice(enc);
            }
            (None, None) => {
                buf[SPLICE_COMMAND_LENGTH_OFFSET] =
                    ((self.tier % TIER_NIBBLE_MODULUS) as u8) << TIER_SHIFT;
                buf[SPLICE_COMMAND_LENGTH_LOW_OFFSET] = 0;
                // No command/payload: splice_command_type would be missing.
                return Err(Error::InvalidField(
                    broadcast_core::error::InvalidField::new(
                        "splice_info_section",
                        "neither a clear command nor an encrypted payload is present",
                    ),
                ));
            }
        }

        let crc_pos = need - CRC_LEN;
        broadcast_common::crc32_mpeg2::seal(buf, crc_pos)?;
        Ok(need)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::AnyCommand;
    use crate::commands::PrivateCommand;

    /// SC-C1 (#1129): a `private_bytes` payload of 64 KiB or more used to
    /// narrow `need - 3` to `u16` BEFORE the `> 4093` range check, so the
    /// wrapped value slipped past the guard and `serialize_into` returned
    /// `Ok` with a misframed `section_length`. Confirmed pre-fix: this
    /// exact case returned `Ok(65_560)` with `section_length` wrapped to 21.
    #[test]
    fn section_length_overflow_is_rejected_not_wrapped() {
        let private_bytes = alloc::vec![0u8; 65_536];
        let section = SpliceInfoSection::new_clear(
            AnyCommand::PrivateCommand(PrivateCommand {
                identifier: 0x4355_4549,
                private_bytes: &private_bytes,
            }),
            SpliceDescriptorLoop::new(&[]),
        );
        let mut buf = alloc::vec![0u8; section.serialized_len()];
        assert_eq!(
            section.serialize_into(&mut buf).err(),
            Some(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "splice_info_section.section_length",
                    65557,
                    4093
                )
            ))
        );
    }

    /// The boundary: a body whose `section_length` is exactly 4093 still
    /// serializes and round-trips.
    #[test]
    fn section_length_at_boundary_round_trips() {
        // need = 13 (header through splice_command_length) + 1 (command_type)
        // + scl (4-byte identifier + private_bytes) + 2 (dll) + 0
        // (descriptor_loop) + 4 (CRC) = 20 + scl.
        // section_length = need - 3 = 17 + scl. Want section_length == 4093
        // => scl == 4076 => private_len == 4076 - 4 (identifier) == 4072.
        let private_len = 4072;
        let private_bytes = alloc::vec![0xAB_u8; private_len];
        let section = SpliceInfoSection::new_clear(
            AnyCommand::PrivateCommand(PrivateCommand {
                identifier: 0x4355_4549,
                private_bytes: &private_bytes,
            }),
            SpliceDescriptorLoop::new(&[]),
        );
        assert_eq!(section.serialized_len() - 3, 4093);
        let bytes = section.try_to_bytes().unwrap();
        let back = SpliceInfoSection::parse(&bytes).unwrap();
        assert_eq!(back.try_to_bytes().unwrap(), bytes);
    }

    /// R12-12: a `section_length` past 4093 cannot be serialized back, so
    /// parse refuses it instead of accepting what it cannot write.
    #[test]
    fn section_length_past_the_maximum_is_refused_on_parse() {
        let mut bytes = alloc::vec![0u8; 4100];
        bytes[0] = TABLE_ID;
        bytes[1] = 0x0F;
        bytes[2] = 0xFE;
        assert_eq!(
            SpliceInfoSection::parse(&bytes).err(),
            Some(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "splice_info_section.section_length",
                    4094,
                    4093
                )
            ))
        );
    }

    /// SC-C1: `splice_command_length` is a 12-bit field; a command body of
    /// 4096 bytes or more used to be narrowed with `as u16` with no check.
    #[test]
    fn splice_command_length_overflow_is_rejected() {
        let private_bytes = alloc::vec![0u8; 4093]; // + 4-byte identifier = 4097 > 0xFFF
        let section = SpliceInfoSection::new_clear(
            AnyCommand::PrivateCommand(PrivateCommand {
                identifier: 0x4355_4549,
                private_bytes: &private_bytes,
            }),
            SpliceDescriptorLoop::new(&[]),
        );
        let mut buf = alloc::vec![0u8; section.serialized_len()];
        assert_eq!(
            section.serialize_into(&mut buf).err(),
            Some(crate::error::Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "splice_info_section.section_length",
                    4114,
                    4093
                )
            ))
        );
    }

    /// SC-C1: `descriptor_loop_length` is a 16-bit field; a loop of 64 KiB or
    /// more used to be narrowed with `as u16` with no check.
    #[test]
    fn descriptor_loop_length_overflow_is_rejected() {
        let descriptor_loop = alloc::vec![0u8; 65_536];
        let section = SpliceInfoSection::new_clear(
            AnyCommand::PrivateCommand(PrivateCommand {
                identifier: 0x4355_4549,
                private_bytes: &[],
            }),
            SpliceDescriptorLoop::new(&descriptor_loop),
        );
        let mut buf = alloc::vec![0u8; section.serialized_len()];
        assert_eq!(
            section.serialize_into(&mut buf).err(),
            Some(crate::error::Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "splice_info_section.section_length",
                    65557,
                    4093
                )
            ))
        );
    }

    /// W2 (#1102): `alignment_stuffing()` (Table 5) between the descriptor
    /// loop and `CRC_32` is present on every section, not only encrypted
    /// ones. Pre-fix, `parse` computed `descriptor_loop` from
    /// `descriptor_loop_length` and silently discarded any remaining bytes
    /// up to the CRC — 4 bytes shorter with a different CRC than the
    /// original on re-serialize.
    #[test]
    fn alignment_stuffing_round_trips_byte_identically() {
        let section = SpliceInfoSection {
            sap_type: SAP_TYPE_MASK,
            protocol_version: 0,
            encrypted_packet: false,
            encryption_algorithm: 0,
            pts_adjustment: 0,
            cw_index: 0,
            tier: 0,
            clear: Some(ClearPayload {
                command: AnyCommand::PrivateCommand(PrivateCommand {
                    identifier: 0x4355_4549,
                    private_bytes: &[],
                }),
                descriptor_loop: SpliceDescriptorLoop::new(&[]),
                alignment_stuffing: &[0xFF, 0xFF, 0xFF],
                legacy_command_length_sentinel: false,
            }),
            encrypted_payload: None,
            encrypted_splice_command_length: None,
        };
        let bytes = section.try_to_bytes().unwrap();

        let parsed = SpliceInfoSection::parse(&bytes).unwrap();
        let clear = parsed.clear.as_ref().expect("clear section");
        assert_eq!(clear.alignment_stuffing, &[0xFF, 0xFF, 0xFF]);
        assert_eq!(
            parsed.try_to_bytes().unwrap(),
            bytes,
            "byte-identical round-trip"
        );
    }
}
