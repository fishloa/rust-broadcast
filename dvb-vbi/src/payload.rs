//! Typed data-unit payloads — ETSI EN 301 775 §4.5–§4.9 (Tables 4, 6, 8, 10,
//! 12).
//!
//! Each [`DataUnitPayload`] variant mirrors one data-field syntax table:
//!
//! - [`TeletextDataField`] — §4.5 (Table 4): EBU / Inverted Teletext, the shared
//!   [`LineHeader`] + an 8-bit `framing_code` + a 42-byte opaque `txt_data_block`
//!   (`0x02` / `0x03` / `0xC0`). The block bytes are carried opaque here; the
//!   EN 300 706 decode is [`crate::teletext`].
//! - [`VpsDataField`] — §4.6 (Table 6): VPS, the shared [`LineHeader`] + a
//!   13-byte `vps_data_block` (`0xC3`).
//! - [`WssDataField`] — §4.7 (Table 8): WSS, the shared [`LineHeader`] + a 14-bit
//!   `wss_data_block` + a trailing 2-bit `reserved_future_use` `11` (`0xC4`).
//! - [`ClosedCaptioningDataField`] — §4.8 (Table 10): Closed Captioning, the
//!   shared [`LineHeader`] + a 16-bit `closed_captioning_data_block` (`0xC5`).
//! - [`MonochromeDataField`] — §4.9 (Table 12): monochrome 4:2:2 luminance
//!   samples (`0xC6`) — its own first-byte packing (two segment flags +
//!   field_parity + line_offset), `first_pixel_position`, `n_pixels`, then the
//!   luminance `Y_value` samples.
//! - [`DataUnitPayload::Stuffing`] — §4.4.1: `0xFF`, no data field.
//! - [`DataUnitPayload::Opaque`] — reserved / user-defined data_unit_ids whose
//!   body this crate does not interpret (Table 3: discard); the raw bytes are
//!   retained for round-trip fidelity.

use alloc::vec::Vec;
use broadcast_core::ParsePrefix;
use broadcast_core::len::{need_in, need_out};

use crate::data_unit_id::DataUnitId;
use crate::error::{Error, Result};
use crate::line_header::{
    LINE_HEADER_LEN, LINE_OFFSET_BITS, LineHeader, RESERVED_BITS as RESERVED_FUTURE_USE_BITS,
};

/// Size in bytes of the EBU/Inverted Teletext `txt_data_block` (336 bits, §4.5).
pub const TXT_DATA_BLOCK_LEN: usize = 42;
/// Size in bytes of a Teletext data field (header + framing_code + block).
pub const TELETEXT_FIELD_LEN: usize = LINE_HEADER_LEN + 1 + TXT_DATA_BLOCK_LEN;
/// The fixed `data_unit_length` for `data_identifier` `0x10`–`0x1F` (`0x2C` =
/// 44, the Teletext data-field body length — §4.4.2).
pub const TELETEXT_DATA_UNIT_LENGTH: u8 = 0x2C;

/// EBU Teletext framing_code (`11100100`, §4.5.2).
pub const FRAMING_CODE_EBU: u8 = 0b1110_0100;
/// Inverted Teletext framing_code (`00011011`, §4.5.2).
pub const FRAMING_CODE_INVERTED: u8 = 0b0001_1011;

/// Size in bytes of the VPS `vps_data_block` (104 bits, §4.6).
pub const VPS_DATA_BLOCK_LEN: usize = 13;
/// Size in bytes of a VPS data field (header + block).
pub const VPS_FIELD_LEN: usize = LINE_HEADER_LEN + VPS_DATA_BLOCK_LEN;

/// Size in bytes of a WSS data field (header + 14 wss bits + 2-bit RFU = 3
/// bytes, §4.7).
pub const WSS_FIELD_LEN: usize = LINE_HEADER_LEN + 2;
/// Mask for the 14-bit `wss_data_block` (§4.7).
pub const WSS_DATA_BLOCK_MASK: u16 = 0x3FFF;
/// Mask for the lower 6 bits of `wss_data_block` packed into byte 2 of the WSS
/// field (bits `[5:0]` after the 2-bit RFU tail, §4.7.1).
const WSS_LOW_BYTE_DATA_MASK: u8 = 0x3F;
/// The trailing 2-bit `reserved_future_use` (`11`) of a WSS data field (§4.7.1).
pub const WSS_RESERVED_TAIL: u8 = 0b11;
/// Byte offset of the WSS field byte carrying `wss_data_block` bits `[13:6]`
/// (§4.7.1).
const WSS_DATA_BLOCK_HI_OFFSET: usize = LINE_HEADER_LEN;
/// Byte offset of the WSS field byte carrying `wss_data_block` bits `[5:0]`
/// (§4.7.1).
const WSS_DATA_BLOCK_LO_OFFSET: usize = LINE_HEADER_LEN + 1;
/// Left shift moving the WSS high byte into `wss_data_block` bits `[13:6]`.
const WSS_DATA_BLOCK_HI_SHIFT: u32 = 6;
/// Right shift moving the WSS low byte down to `wss_data_block` bits `[5:0]`.
const WSS_DATA_BLOCK_LO_SHIFT: u32 = 2;
/// Bit width of `wss_data_block` (§4.7.1).
const WSS_DATA_BLOCK_BITS: u32 = 14;

/// Size in bytes of a Closed Captioning data field (header + 16 CC bits = 3
/// bytes, §4.8).
pub const CC_FIELD_LEN: usize = LINE_HEADER_LEN + 2;
/// Byte offset of the high byte of `closed_captioning_data_block` (§4.8.1).
const CC_DATA_BLOCK_HI_OFFSET: usize = LINE_HEADER_LEN;
/// Byte offset of the low byte of `closed_captioning_data_block` (§4.8.1).
const CC_DATA_BLOCK_LO_OFFSET: usize = LINE_HEADER_LEN + 1;

/// Size in bytes of the monochrome fixed header preceding the `Y_value` samples:
/// first byte (flags + parity + line_offset) + 16-bit first_pixel_position +
/// 8-bit n_pixels (§4.9.1).
pub const MONO_HEADER_LEN: usize = 4;

/// `first_segment_flag` bit (`[7]`) of the monochrome first byte (§4.9.1).
const MONO_FIRST_SEGMENT: u8 = 0b1000_0000;
/// `last_segment_flag` bit (`[6]`) of the monochrome first byte (§4.9.1).
const MONO_LAST_SEGMENT: u8 = 0b0100_0000;
/// `field_parity` bit (`[5]`) of the monochrome first byte (§4.9.1).
const MONO_FIELD_PARITY: u8 = 0b0010_0000;
/// `line_offset` mask (`[4:0]`) of the monochrome first byte (§4.9.1).
const MONO_LINE_OFFSET: u8 = 0b0001_1111;
/// Byte offset of the high byte of `first_pixel_position` (§4.9.1, Table 12).
const MONO_FIRST_PIXEL_HI_OFFSET: usize = 1;
/// Byte offset of the low byte of `first_pixel_position` (§4.9.1, Table 12).
const MONO_FIRST_PIXEL_LO_OFFSET: usize = 2;
/// Byte offset of `n_pixels` (§4.9.1, Table 12).
const MONO_N_PIXELS_OFFSET: usize = 3;

/// Size in bytes of a data-unit header: `data_unit_id` + `data_unit_length`
/// (§4.4.1, Table 3).
const DATA_UNIT_HEADER_LEN: usize = 2;

/// EBU / Inverted Teletext data field — ETSI EN 301 775 §4.5.1, Table 4
/// (`data_unit_id` `0x02`, `0x03`, `0xC0`).
///
/// The `txt_data_block` (42 bytes) is the EN 300 706 magazine_and_packet_address
/// and data_block following the clock-run-in/framing-code, held here exactly
/// as carried (decode it with [`crate::teletext`]).
///
/// Note for any caller that *does* decode these bytes against EN 300 706
/// (e.g. `crate::teletext`): EN 300 706 transmits each
/// byte LSB-first (§7.1.2/§8.1/§8.2's `bslbf` fields; carried over DVB per
/// the EN 300 472 backward-compatible Teletext framing, EN 301 775 §4.10),
/// so each byte here, as ordinarily assembled MSB-first, is the
/// bit-reversal of the value the EN 300 706 tables (Hamming-8/4, odd
/// parity, character codes) are written against. Use
/// [`txt_data_block_logical`](TeletextDataField::txt_data_block_logical)
/// to get the bytes in that logical order rather than reversing manually.
/// [`FRAMING_CODE_EBU`] (`0xE4`) is `reverse_bits(0x27)`, the spec's own
/// framing_code constant, and is the proof of this wire order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TeletextDataField {
    /// Shared first-byte header: reserved_future_use `11` | field_parity |
    /// line_offset.
    pub header: LineHeader,
    /// 8-bit `framing_code` (`0b11100100` EBU / `0b00011011` Inverted, §4.5.2).
    pub framing_code: u8,
    /// 42-byte `txt_data_block` (336 bits, §4.5; EN 300 706 — opaque here).
    #[cfg_attr(feature = "serde", serde(serialize_with = "serialize_txt_block"))]
    pub txt_data_block: [u8; TXT_DATA_BLOCK_LEN],
}

/// Serialize the 42-byte Teletext block as a byte slice (serde's `Serialize` for
/// arrays stops at 32 elements).
#[cfg(feature = "serde")]
fn serialize_txt_block<S>(
    block: &[u8; TXT_DATA_BLOCK_LEN],
    s: S,
) -> core::result::Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    s.serialize_bytes(block)
}

impl TeletextDataField {
    /// Bytes this data field occupies (the `data_unit_length`).
    pub fn serialized_len(&self) -> usize {
        TELETEXT_FIELD_LEN
    }

    /// `txt_data_block` with each byte bit-reversed into EN 300 706's own
    /// logical bit order (§7.1.2/§8.1/§8.2 — each byte is transmitted
    /// LSB-first, carried unchanged over DVB per EN 300 472 / EN 301 775
    /// §4.10). Apply EN 300 706 tables (Hamming-8/4, odd parity, character
    /// codes) to these bytes, not to [`txt_data_block`](Self::txt_data_block)
    /// directly. [`FRAMING_CODE_EBU`] (`0xE4`) is `reverse_bits(0x27)`, the
    /// spec's own framing_code constant, and is the proof of this wire
    /// order.
    pub fn txt_data_block_logical(&self) -> [u8; TXT_DATA_BLOCK_LEN] {
        self.txt_data_block.map(u8::reverse_bits)
    }

    /// Parse exactly one Teletext data field from `data` (`data` must be the
    /// data-unit body of `data_unit_length` bytes).
    pub fn parse(data: &[u8]) -> Result<Self> {
        need_in(data, TELETEXT_FIELD_LEN, "txt_data_field")?;
        let header = LineHeader::from_byte(data[0]);
        let framing_code = data[1];
        let mut txt_data_block = [0u8; TXT_DATA_BLOCK_LEN];
        txt_data_block.copy_from_slice(&data[2..2 + TXT_DATA_BLOCK_LEN]);
        Ok(TeletextDataField {
            header,
            framing_code,
            txt_data_block,
        })
    }

    /// Serialize into `out`, returning the number of bytes written.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, TELETEXT_FIELD_LEN, "TeletextDataField")?;
        out[0] = self.header.to_byte()?;
        out[1] = self.framing_code;
        out[2..2 + TXT_DATA_BLOCK_LEN].copy_from_slice(&self.txt_data_block);
        Ok(TELETEXT_FIELD_LEN)
    }
}

impl<'a> broadcast_core::Parse<'a> for TeletextDataField {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        TeletextDataField::parse(bytes)
    }
}

impl broadcast_core::Serialize for TeletextDataField {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        TeletextDataField::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        TeletextDataField::serialize_into(self, buf)
    }
}

/// VPS data field — ETSI EN 301 775 §4.6.1, Table 6 (`data_unit_id` `0xC3`).
///
/// The `vps_data_block` (13 bytes) is bytes 3..=15 of an EN 300 231 VPS line,
/// excluding the run-in and start-code byte (§4.6.2).
///
/// Unlike [`TeletextDataField`], this crate does not vendor EN 300 231 (out
/// of scope, §4.6.2: "opaque here") and EN 301 775 §4.6.2 itself makes no
/// bit-order claim beyond "data bits inserted in the order they appear in
/// the VBI" — so no logical-order accessor is provided; there is no cited
/// source for a reversal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct VpsDataField {
    /// Shared first-byte header (§4.6.1: field_parity `1`, line_offset `16`).
    pub header: LineHeader,
    /// 13-byte `vps_data_block` (104 bits, §4.6; EN 300 231 — opaque here).
    pub vps_data_block: [u8; VPS_DATA_BLOCK_LEN],
}

impl VpsDataField {
    /// Bytes this data field occupies (the `data_unit_length`).
    pub fn serialized_len(&self) -> usize {
        VPS_FIELD_LEN
    }

    /// Parse exactly one VPS data field from `data`.
    pub fn parse(data: &[u8]) -> Result<Self> {
        need_in(data, VPS_FIELD_LEN, "vps_data_field")?;
        let header = LineHeader::from_byte(data[0]);
        let mut vps_data_block = [0u8; VPS_DATA_BLOCK_LEN];
        vps_data_block.copy_from_slice(&data[1..1 + VPS_DATA_BLOCK_LEN]);
        Ok(VpsDataField {
            header,
            vps_data_block,
        })
    }

    /// Serialize into `out`, returning the number of bytes written.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, VPS_FIELD_LEN, "VpsDataField")?;
        out[0] = self.header.to_byte()?;
        out[1..1 + VPS_DATA_BLOCK_LEN].copy_from_slice(&self.vps_data_block);
        Ok(VPS_FIELD_LEN)
    }
}

impl<'a> broadcast_core::Parse<'a> for VpsDataField {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        VpsDataField::parse(bytes)
    }
}

impl broadcast_core::Serialize for VpsDataField {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        VpsDataField::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        VpsDataField::serialize_into(self, buf)
    }
}

/// WSS data field — ETSI EN 301 775 §4.7.1, Table 8 (`data_unit_id` `0xC4`).
///
/// Byte layout (24 bits): byte0 = shared header, then 14 `wss_data_block` bits
/// followed by a 2-bit `reserved_future_use` `11` tail. So byte1 holds wss bits
/// `[13:6]` and byte2 holds wss bits `[5:0]` then the 2-bit RFU tail.
///
/// Unlike [`TeletextDataField`], no bit-reversal applies here: EN 301 775
/// §4.7.2 states "WSS bit 0 corresponds to the left-most bit of
/// `wss_data_block`, so data bits are inserted in the PES packet in the same
/// order they appear in the VBI" — `wss_data_block` is already in logical
/// (EN 300 294) order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct WssDataField {
    /// Shared first-byte header (§4.7.1: field_parity `1`, line_offset `23`).
    pub header: LineHeader,
    /// 14-bit `wss_data_block` (§4.7; EN 300 294 — value in the low 14 bits).
    pub wss_data_block: u16,
    /// The trailing 2-bit `reserved_future_use` (nominally `11` =
    /// [`WSS_RESERVED_TAIL`]), preserved as parsed (#1106).
    pub reserved_tail: u8,
}

impl WssDataField {
    /// A WSS field with the canonical `11` reserved tail.
    pub fn new(header: LineHeader, wss_data_block: u16) -> Self {
        WssDataField {
            header,
            wss_data_block,
            reserved_tail: WSS_RESERVED_TAIL,
        }
    }

    /// Bytes this data field occupies (the `data_unit_length`).
    pub fn serialized_len(&self) -> usize {
        WSS_FIELD_LEN
    }

    /// Parse exactly one WSS data field from `data`. The trailing 2-bit RFU is
    /// not validated (decoders ignore RFU) but is kept in
    /// [`reserved_tail`](Self::reserved_tail).
    pub fn parse(data: &[u8]) -> Result<Self> {
        need_in(data, WSS_FIELD_LEN, "wss_data_field")?;
        let header = LineHeader::from_byte(data[0]);
        // wss bits [13:6] in byte1, [5:0] in the high 6 bits of byte2.
        let wss_data_block = (((data[WSS_DATA_BLOCK_HI_OFFSET] as u16) << WSS_DATA_BLOCK_HI_SHIFT)
            | ((data[WSS_DATA_BLOCK_LO_OFFSET] as u16) >> WSS_DATA_BLOCK_LO_SHIFT))
            & WSS_DATA_BLOCK_MASK;
        Ok(WssDataField {
            header,
            wss_data_block,
            reserved_tail: data[WSS_DATA_BLOCK_LO_OFFSET] & WSS_RESERVED_TAIL,
        })
    }

    /// Serialize into `out`, returning the number of bytes written. The 14-bit
    /// `wss_data_block` is range-checked and the preserved RFU tail is emitted.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, WSS_FIELD_LEN, "WssDataField")?;
        broadcast_core::len::fit_bits(
            self.wss_data_block as u64,
            WSS_DATA_BLOCK_BITS,
            "wss_data_block",
        )?;
        out[0] = self.header.to_byte()?;
        out[WSS_DATA_BLOCK_HI_OFFSET] = (self.wss_data_block >> WSS_DATA_BLOCK_HI_SHIFT) as u8;
        broadcast_core::len::fit_bits(
            self.reserved_tail as u64,
            RESERVED_FUTURE_USE_BITS,
            "reserved_future_use",
        )?;
        out[WSS_DATA_BLOCK_LO_OFFSET] = (((self.wss_data_block as u8) & WSS_LOW_BYTE_DATA_MASK)
            << WSS_DATA_BLOCK_LO_SHIFT)
            | self.reserved_tail;
        Ok(WSS_FIELD_LEN)
    }
}

impl<'a> broadcast_core::Parse<'a> for WssDataField {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        WssDataField::parse(bytes)
    }
}

impl broadcast_core::Serialize for WssDataField {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        WssDataField::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        WssDataField::serialize_into(self, buf)
    }
}

/// Closed Captioning data field — ETSI EN 301 775 §4.8.1, Table 10
/// (`data_unit_id` `0xC5`).
///
/// Unlike [`TeletextDataField`], no bit-reversal applies here: EN 301 775
/// §4.8.2 states "CC bit b0 of character one corresponds to the left-most
/// bit of `closed_captioning_data_block`, so data bits are inserted in the
/// PES packet in the same order they appear in the VBI" — already in
/// logical (EIA-608) order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ClosedCaptioningDataField {
    /// Shared first-byte header (§4.8.1: line_offset `21`).
    pub header: LineHeader,
    /// 16-bit `closed_captioning_data_block` (EIA-608 Rev A, §4.8; the two CC
    /// bytes, MSB = byte one).
    pub closed_captioning_data_block: u16,
}

impl ClosedCaptioningDataField {
    /// Bytes this data field occupies (the `data_unit_length`).
    pub fn serialized_len(&self) -> usize {
        CC_FIELD_LEN
    }

    /// Parse exactly one Closed Captioning data field from `data`.
    pub fn parse(data: &[u8]) -> Result<Self> {
        need_in(data, CC_FIELD_LEN, "closed_captioning_data_field")?;
        let header = LineHeader::from_byte(data[0]);
        let closed_captioning_data_block =
            u16::from_be_bytes([data[CC_DATA_BLOCK_HI_OFFSET], data[CC_DATA_BLOCK_LO_OFFSET]]);
        Ok(ClosedCaptioningDataField {
            header,
            closed_captioning_data_block,
        })
    }

    /// Serialize into `out`, returning the number of bytes written.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, CC_FIELD_LEN, "ClosedCaptioningDataField")?;
        out[0] = self.header.to_byte()?;
        out[1..3].copy_from_slice(&self.closed_captioning_data_block.to_be_bytes());
        Ok(CC_FIELD_LEN)
    }
}

impl<'a> broadcast_core::Parse<'a> for ClosedCaptioningDataField {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        ClosedCaptioningDataField::parse(bytes)
    }
}

impl broadcast_core::Serialize for ClosedCaptioningDataField {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        ClosedCaptioningDataField::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        ClosedCaptioningDataField::serialize_into(self, buf)
    }
}

/// Monochrome 4:2:2 luminance-sample data field — ETSI EN 301 775 §4.9.1,
/// Table 12 (`data_unit_id` `0xC6`).
///
/// Unlike the other units this packs its first byte as `[7]` first_segment_flag,
/// `[6]` last_segment_flag, `[5]` field_parity, `[4:0]` line_offset (no 2-bit
/// reserved prefix), then a 16-bit `first_pixel_position`, an 8-bit `n_pixels`,
/// and `n_pixels` luminance `Y_value` bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MonochromeDataField<'a> {
    /// `first_segment_flag` (`1` for the first segment of a line).
    pub first_segment: bool,
    /// `last_segment_flag` (`1` for the last segment of a line).
    pub last_segment: bool,
    /// `field_parity` (`1` first field, `0` second field).
    pub field_parity: bool,
    /// `line_offset` (5 bits, `7..=23` valid; coded per Table 13).
    pub line_offset: u8,
    /// `first_pixel_position` (16 bits, `0..=719`): position of the first coded
    /// luminance sample of this segment.
    pub first_pixel_position: u16,
    /// `Y_value` luminance samples; `n_pixels` is `samples.len()` (`1..=251`).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub samples: &'a [u8],
}

impl<'a> MonochromeDataField<'a> {
    /// Bytes this data field occupies (the `data_unit_length`).
    pub fn serialized_len(&self) -> usize {
        MONO_HEADER_LEN + self.samples.len()
    }

    /// Parse exactly one monochrome data field from `data` (`data` is the
    /// data-unit body of `data_unit_length` bytes). `n_pixels` is taken from the
    /// wire and the sample slice is borrowed from `data`.
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        need_in(data, MONO_HEADER_LEN, "monochrome_data_field header")?;
        let b0 = data[0];
        let first_segment = (b0 & MONO_FIRST_SEGMENT) != 0;
        let last_segment = (b0 & MONO_LAST_SEGMENT) != 0;
        let field_parity = (b0 & MONO_FIELD_PARITY) != 0;
        let line_offset = b0 & MONO_LINE_OFFSET;
        let first_pixel_position = u16::from_be_bytes([
            data[MONO_FIRST_PIXEL_HI_OFFSET],
            data[MONO_FIRST_PIXEL_LO_OFFSET],
        ]);
        let n_pixels = data[MONO_N_PIXELS_OFFSET] as usize;
        // §4.9.2 mandates n_pixels > 0; a zero-n_pixels unit is non-conformant.
        if n_pixels == 0 {
            return Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "n_pixels",
                reason: "n_pixels shall be > 0 (ETSI EN 301 775 §4.9.2)",
            }));
        }
        need_in(
            data,
            MONO_HEADER_LEN + n_pixels,
            "monochrome Y_value samples",
        )?;
        let samples = &data[MONO_HEADER_LEN..MONO_HEADER_LEN + n_pixels];
        Ok(MonochromeDataField {
            first_segment,
            last_segment,
            field_parity,
            line_offset,
            first_pixel_position,
            samples,
        })
    }

    /// Serialize into `out`, returning the number of bytes written. `n_pixels`
    /// is derived from `samples.len()`.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        let total = self.serialized_len();
        need_out(out, total, "MonochromeDataField")?;
        broadcast_core::len::fit_bits(self.line_offset as u64, LINE_OFFSET_BITS, "line_offset")?;
        broadcast_core::len::fit_bits(self.samples.len() as u64, u8::BITS, "n_pixels")?;
        let mut b0 = self.line_offset;
        if self.first_segment {
            b0 |= MONO_FIRST_SEGMENT;
        }
        if self.last_segment {
            b0 |= MONO_LAST_SEGMENT;
        }
        if self.field_parity {
            b0 |= MONO_FIELD_PARITY;
        }
        out[0] = b0;
        out[MONO_FIRST_PIXEL_HI_OFFSET..MONO_N_PIXELS_OFFSET]
            .copy_from_slice(&self.first_pixel_position.to_be_bytes());
        out[MONO_N_PIXELS_OFFSET] = self.samples.len() as u8;
        out[MONO_HEADER_LEN..total].copy_from_slice(self.samples);
        Ok(total)
    }
}

impl<'a> broadcast_core::Parse<'a> for MonochromeDataField<'a> {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        MonochromeDataField::parse(bytes)
    }
}

impl broadcast_core::Serialize for MonochromeDataField<'_> {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        MonochromeDataField::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        MonochromeDataField::serialize_into(self, buf)
    }
}

/// The typed body of one data unit (ETSI EN 301 775 §4.4, dispatched on
/// `data_unit_id`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum DataUnitPayload<'a> {
    /// EBU / Inverted Teletext (`0x02`, `0x03`, `0xC0`) — §4.5.
    Teletext(TeletextDataField),
    /// VPS (`0xC3`) — §4.6.
    Vps(VpsDataField),
    /// WSS (`0xC4`) — §4.7.
    Wss(WssDataField),
    /// Closed Captioning (`0xC5`) — §4.8.
    ClosedCaptioning(ClosedCaptioningDataField),
    /// Monochrome 4:2:2 luminance samples (`0xC6`) — §4.9.
    Monochrome(#[cfg_attr(feature = "serde", serde(borrow))] MonochromeDataField<'a>),
    /// Stuffing (`0xFF`) — §4.4.1: no data field. `data_unit_length` stuffing
    /// bytes follow and are discarded; their count is retained for round-trip.
    Stuffing {
        /// The `data_unit_length` (number of `0xFF` stuffing bytes that follow).
        length: u8,
    },
    /// Reserved / user-defined data_unit_id whose body this crate does not
    /// interpret (Table 3: discard). The raw body bytes are retained.
    Opaque(#[cfg_attr(feature = "serde", serde(borrow))] &'a [u8]),
}

impl<'a> DataUnitPayload<'a> {
    /// The number of body bytes (`data_unit_length`) this payload serializes to.
    pub fn serialized_len(&self) -> usize {
        match self {
            DataUnitPayload::Teletext(f) => f.serialized_len(),
            DataUnitPayload::Vps(f) => f.serialized_len(),
            DataUnitPayload::Wss(f) => f.serialized_len(),
            DataUnitPayload::ClosedCaptioning(f) => f.serialized_len(),
            DataUnitPayload::Monochrome(f) => f.serialized_len(),
            DataUnitPayload::Stuffing { length } => *length as usize,
            DataUnitPayload::Opaque(b) => b.len(),
        }
    }

    /// Parse a data-unit body of `length` bytes against its `id` (§4.4, Table 1
    /// dispatch, resolved per Table 3). `body` must be exactly the
    /// `data_unit_length` bytes following the length field.
    pub fn parse(id: DataUnitId, body: &'a [u8]) -> Result<Self> {
        match id {
            DataUnitId::EbuTeletextNonSubtitle
            | DataUnitId::EbuTeletextSubtitle
            | DataUnitId::InvertedTeletext => {
                Ok(DataUnitPayload::Teletext(TeletextDataField::parse(body)?))
            }
            DataUnitId::Vps => Ok(DataUnitPayload::Vps(VpsDataField::parse(body)?)),
            DataUnitId::Wss => Ok(DataUnitPayload::Wss(WssDataField::parse(body)?)),
            DataUnitId::ClosedCaptioning => Ok(DataUnitPayload::ClosedCaptioning(
                ClosedCaptioningDataField::parse(body)?,
            )),
            DataUnitId::Monochrome422Samples => Ok(DataUnitPayload::Monochrome(
                MonochromeDataField::parse(body)?,
            )),
            DataUnitId::Stuffing => {
                check_stuffing(body)?;
                if body.len() > u8::MAX as usize {
                    return Err(Error::InvalidDataUnitLength {
                        length: 0,
                        id: id.to_u8(),
                        reason: "stuffing length exceeds 8 bits",
                    });
                }
                Ok(DataUnitPayload::Stuffing {
                    length: body.len() as u8,
                })
            }
            DataUnitId::Reserved(_) | DataUnitId::UserDefined(_) => {
                Ok(DataUnitPayload::Opaque(body))
            }
        }
    }

    /// Whether `id` is a valid `data_unit_id` for this payload kind
    /// (ETSI EN 301 775 §4.4.2, Table 3 / Table 1 dispatch): the inverse of
    /// [`DataUnitPayload::parse`]'s dispatch.
    pub fn is_consistent_with(&self, id: DataUnitId) -> bool {
        match self {
            DataUnitPayload::Teletext(_) => matches!(
                id,
                DataUnitId::EbuTeletextNonSubtitle
                    | DataUnitId::EbuTeletextSubtitle
                    | DataUnitId::InvertedTeletext
            ),
            DataUnitPayload::Vps(_) => id == DataUnitId::Vps,
            DataUnitPayload::Wss(_) => id == DataUnitId::Wss,
            DataUnitPayload::ClosedCaptioning(_) => id == DataUnitId::ClosedCaptioning,
            DataUnitPayload::Monochrome(_) => id == DataUnitId::Monochrome422Samples,
            DataUnitPayload::Stuffing { .. } => id == DataUnitId::Stuffing,
            // Opaque carries reserved / user-defined ids only, and the id
            // must be the canonical decode of its own byte (a hand-built
            // `Reserved(0xC3)` would be a mislabelled VPS unit).
            DataUnitPayload::Opaque(_) => {
                matches!(id, DataUnitId::Reserved(_) | DataUnitId::UserDefined(_))
                    && DataUnitId::from_u8(id.to_u8()) == id
            }
        }
    }

    fn kind_name(&self) -> &'static str {
        match self {
            DataUnitPayload::Teletext(_) => "Teletext",
            DataUnitPayload::Vps(_) => "VPS",
            DataUnitPayload::Wss(_) => "WSS",
            DataUnitPayload::ClosedCaptioning(_) => "ClosedCaptioning",
            DataUnitPayload::Monochrome(_) => "Monochrome",
            DataUnitPayload::Stuffing { .. } => "Stuffing",
            DataUnitPayload::Opaque(_) => "Opaque",
        }
    }

    /// Serialize the body into `out`, returning the number of bytes written.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        match self {
            DataUnitPayload::Teletext(f) => f.serialize_into(out),
            DataUnitPayload::Vps(f) => f.serialize_into(out),
            DataUnitPayload::Wss(f) => f.serialize_into(out),
            DataUnitPayload::ClosedCaptioning(f) => f.serialize_into(out),
            DataUnitPayload::Monochrome(f) => f.serialize_into(out),
            DataUnitPayload::Stuffing { length } => {
                let n = *length as usize;
                need_out(out, n, "DataUnitPayload")?;
                for b in out.iter_mut().take(n) {
                    *b = crate::data_unit_id::ID_STUFFING; // 0xFF
                }
                Ok(n)
            }
            DataUnitPayload::Opaque(b) => {
                need_out(out, b.len(), "DataUnitPayload")?;
                out[..b.len()].copy_from_slice(b);
                Ok(b.len())
            }
        }
    }
}

impl broadcast_core::Serialize for DataUnitPayload<'_> {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        DataUnitPayload::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        DataUnitPayload::serialize_into(self, buf)
    }
}

/// One data unit: a `data_unit_id`, its `data_unit_length`, and the typed body
/// (ETSI EN 301 775 §4.4.1, Table 1 loop body).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DataUnit<'a> {
    /// `data_unit_id` (Table 3).
    pub id: DataUnitId,
    /// The typed body.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub payload: DataUnitPayload<'a>,
    /// Number of trailing `stuffing_byte`s (each `0xFF`, Table 1) after the
    /// typed data field inside `data_unit_length`. The spec requires
    /// `data_unit_length = 0x2C` for `data_identifier` `0x10`-`0x1F`, so a VPS
    /// / WSS / CC unit there is its 14 / 3 / 3 data bytes plus stuffing up to
    /// 44. Preserved on parse; always `0` for `Stuffing` / `Opaque` payloads
    /// (their whole body is the payload). Use [`DataUnit::padded_to`] to build
    /// the fixed-length form.
    pub stuffing: u8,
}

/// Reject a `stuffing_byte` run that is not all `0xFF` (Table 1).
fn check_stuffing(bytes: &[u8]) -> Result<()> {
    if bytes.iter().any(|&b| b != crate::data_unit_id::ID_STUFFING) {
        return Err(Error::InvalidField(broadcast_core::error::InvalidField {
            field: "stuffing_byte",
            reason: "stuffing_byte shall be 0xFF (ETSI EN 301 775 Table 1)",
        }));
    }
    Ok(())
}

impl<'a> DataUnit<'a> {
    /// `Opaque` and `Stuffing` payloads own the whole `data_unit_length` body, so
    /// a parse can never yield a trailing `stuffing` run behind them.
    fn payload_owns_whole_body(&self) -> bool {
        matches!(
            self.payload,
            DataUnitPayload::Opaque(_) | DataUnitPayload::Stuffing { .. }
        )
    }

    /// Reject a non-zero `stuffing` on a payload that owns its whole body:
    /// the extra `0xFF` bytes would re-parse as part of the payload.
    fn check_stuffing_allowed(&self) -> Result<()> {
        if self.stuffing != 0 && self.payload_owns_whole_body() {
            return Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "DataUnit.stuffing",
                reason: "must be 0 for an Opaque or Stuffing payload (its whole body is the payload)",
            }));
        }
        Ok(())
    }

    /// `data_unit_length`: the number of body bytes after the length field
    /// (the typed payload plus any trailing `stuffing_byte`s).
    pub fn data_unit_length(&self) -> usize {
        self.payload.serialized_len() + usize::from(self.stuffing)
    }

    /// This unit with `stuffing` set so that `data_unit_length` equals
    /// `length` (e.g. [`TELETEXT_DATA_UNIT_LENGTH`] for a PES data field whose
    /// `data_identifier` is `0x10`-`0x1F`, §4.4.2). Errors if the payload is
    /// already longer than `length`.
    pub fn padded_to(mut self, length: u8) -> Result<Self> {
        if self.payload_owns_whole_body() {
            return Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "DataUnit.stuffing",
                reason: "an Opaque or Stuffing payload cannot be padded (its whole body is the payload)",
            }));
        }
        let have = self.payload.serialized_len();
        let want = usize::from(length);
        if have > want {
            return Err(Error::InvalidDataUnitLength {
                length,
                id: self.id.to_u8(),
                reason: "typed payload is longer than the requested data_unit_length",
            });
        }
        self.stuffing = (want - have) as u8;
        Ok(self)
    }

    /// Total wire size: `data_unit_id` (1) + `data_unit_length` (1) + body.
    pub fn serialized_len(&self) -> usize {
        DATA_UNIT_HEADER_LEN + self.data_unit_length()
    }

    /// Build a Teletext data unit (EBU non-subtitle by default tag — supply the
    /// id explicitly via [`DataUnit`] if a subtitle/inverted id is wanted).
    pub fn teletext(id: DataUnitId, field: TeletextDataField) -> Self {
        DataUnit {
            id,
            payload: DataUnitPayload::Teletext(field),
            stuffing: 0,
        }
    }

    /// Build a VPS data unit.
    pub fn vps(field: VpsDataField) -> Self {
        DataUnit {
            id: DataUnitId::Vps,
            payload: DataUnitPayload::Vps(field),
            stuffing: 0,
        }
    }

    /// Build a WSS data unit.
    pub fn wss(field: WssDataField) -> Self {
        DataUnit {
            id: DataUnitId::Wss,
            payload: DataUnitPayload::Wss(field),
            stuffing: 0,
        }
    }

    /// Build a Closed Captioning data unit.
    pub fn closed_captioning(field: ClosedCaptioningDataField) -> Self {
        DataUnit {
            id: DataUnitId::ClosedCaptioning,
            payload: DataUnitPayload::ClosedCaptioning(field),
            stuffing: 0,
        }
    }

    /// Build a monochrome 4:2:2 sample data unit.
    pub fn monochrome(field: MonochromeDataField<'a>) -> Self {
        DataUnit {
            id: DataUnitId::Monochrome422Samples,
            payload: DataUnitPayload::Monochrome(field),
            stuffing: 0,
        }
    }

    /// Build a stuffing data unit of `length` `0xFF` bytes.
    pub fn stuffing(length: u8) -> Self {
        DataUnit {
            id: DataUnitId::Stuffing,
            payload: DataUnitPayload::Stuffing { length },
            stuffing: 0,
        }
    }

    /// Serialize the data unit into `out`, returning bytes written.
    ///
    /// Fails with [`Error::DataUnitIdPayloadMismatch`] when `id` is not a
    /// valid Table 3 id for the payload kind (e.g. `{ id: Vps, payload:
    /// Teletext }`), rather than writing a mislabelled unit. `parse` always
    /// yields consistent pairs.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        if !self.payload.is_consistent_with(self.id) {
            return Err(Error::DataUnitIdPayloadMismatch {
                id: self.id.to_u8(),
                payload: self.payload.kind_name(),
            });
        }
        self.check_stuffing_allowed()?;
        let total = self.serialized_len();
        need_out(out, total, "DataUnit")?;
        let length = self.data_unit_length();
        broadcast_core::len::fit_bits(length as u64, u8::BITS, "data_unit_length")?;
        out[0] = self.id.to_u8();
        out[LINE_HEADER_LEN] = length as u8;
        let written = self
            .payload
            .serialize_into(&mut out[DATA_UNIT_HEADER_LEN..total])?;
        for b in &mut out[DATA_UNIT_HEADER_LEN + written..total] {
            *b = crate::data_unit_id::ID_STUFFING;
        }
        debug_assert_eq!(written + usize::from(self.stuffing), length);
        Ok(total)
    }
}

impl<'a> ParsePrefix<'a> for DataUnit<'a> {
    type Error = Error;

    /// Parse a single data unit from the start of `data`, returning it and the
    /// number of bytes consumed.
    fn parse_prefix(data: &'a [u8]) -> Result<(Self, usize)> {
        need_in(data, DATA_UNIT_HEADER_LEN, "data_unit header (id + length)")?;
        let id = DataUnitId::from_u8(data[0]);
        let length = data[LINE_HEADER_LEN] as usize;
        let body_end = DATA_UNIT_HEADER_LEN + length;
        need_in(data, body_end, "data_unit body")?;
        let body = &data[DATA_UNIT_HEADER_LEN..body_end];
        let payload = DataUnitPayload::parse(id, body)?;
        // Spec fidelity: the typed payload must fit in data_unit_length; any
        // bytes after it are the Table 1 `stuffing_byte`s (all 0xFF), kept as a
        // count so the unit round-trips.
        let typed = payload.serialized_len();
        if typed > length {
            return Err(Error::InvalidDataUnitLength {
                length: data[1],
                id: data[0],
                reason: "typed payload is longer than data_unit_length",
            });
        }
        check_stuffing(&body[typed..])?;
        Ok((
            DataUnit {
                id,
                payload,
                stuffing: (length - typed) as u8,
            },
            body_end,
        ))
    }
}

impl broadcast_core::Serialize for DataUnit<'_> {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        DataUnit::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        DataUnit::serialize_into(self, buf)
    }
}

/// The PES data field — ETSI EN 301 775 §4.4.1, Table 1.
///
/// A `data_identifier` (Table 2) followed by a sequence of [`DataUnit`]s that
/// fill the PES packet payload. `parse` walks the units until the buffer is
/// exhausted; `serialize_into` emits them back-to-back.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DataField<'a> {
    /// `data_identifier` (8 bits, Table 2): `0x10`–`0x1F` or `0x99`–`0x9B` for
    /// VBI; other values are reserved/user-defined (retained verbatim).
    pub data_identifier: u8,
    /// The data units carried in this PES data field.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub data_units: Vec<DataUnit<'a>>,
}

impl<'a> DataField<'a> {
    /// Construct a data field from a `data_identifier` and its data units.
    pub fn new(data_identifier: u8, data_units: Vec<DataUnit<'a>>) -> Self {
        DataField {
            data_identifier,
            data_units,
        }
    }

    /// Total wire size: 1 (`data_identifier`) + every data unit.
    pub fn serialized_len(&self) -> usize {
        1 + self
            .data_units
            .iter()
            .map(DataUnit::serialized_len)
            .sum::<usize>()
    }

    /// Parse a PES data field from `data`: the `data_identifier` byte then a
    /// run of data units until the buffer is exhausted.
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        need_in(data, 1, "data_identifier")?;
        let data_identifier = data[0];
        let mut data_units = Vec::new();
        let mut off = 1;
        while off < data.len() {
            let (unit, consumed) = DataUnit::parse_prefix(&data[off..])?;
            data_units.push(unit);
            off += consumed;
        }
        Ok(DataField {
            data_identifier,
            data_units,
        })
    }

    /// Serialize the data field into `out`, returning bytes written.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        let total = self.serialized_len();
        need_out(out, total, "DataField")?;
        out[0] = self.data_identifier;
        let mut off = 1;
        for unit in &self.data_units {
            off += unit.serialize_into(&mut out[off..])?;
        }
        Ok(off)
    }
}

impl<'a> broadcast_core::Parse<'a> for DataField<'a> {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        DataField::parse(bytes)
    }
}

impl broadcast_core::Serialize for DataField<'_> {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        DataField::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        DataField::serialize_into(self, buf)
    }
}

/// `data_identifier` range of the EBU Teletext-compatible VBI form (Table 2).
const DI_TELETEXT_COMPATIBLE: core::ops::RangeInclusive<u8> = 0x10..=0x1F;
/// `data_identifier` range of the VBI form (Table 2).
const DI_VBI: core::ops::RangeInclusive<u8> = 0x99..=0x9B;
/// Permitted EBU / Inverted Teletext `line_offset` values besides 0 (§4.5.2).
const TXT_LINE_OFFSET: core::ops::RangeInclusive<u8> = 7..=22;
/// VPS `line_offset` (§4.6.1, Table 6).
const VPS_LINE_OFFSET: u8 = 16;
/// WSS `line_offset` (§4.7.1, Table 8).
const WSS_LINE_OFFSET: u8 = 23;
/// Closed Captioning `line_offset` (§4.8.1, Table 10).
const CC_LINE_OFFSET: u8 = 21;
/// Monochrome `line_offset` range (§4.9.1, Table 12).
const MONO_LINE_OFFSETS: core::ops::RangeInclusive<u8> = 7..=23;
/// Largest `first_pixel_position` (§4.9.1, Table 12).
const MONO_MAX_FIRST_PIXEL: u16 = 719;
/// Largest `n_pixels` (§4.9.1, Table 12).
const MONO_MAX_PIXELS: usize = 251;
/// Valid `Y_value` range (ITU-R BT.601, §4.9.1, Table 12).
const MONO_Y_RANGE: core::ops::RangeInclusive<u8> = 0x10..=0xEB;

fn violation(field: &'static str, reason: &'static str) -> Error {
    Error::InvalidField(broadcast_core::error::InvalidField { field, reason })
}

impl DataUnit<'_> {
    /// Check this unit against the *generation* constraints of ETSI EN 301 775
    /// §4.4.2 and the per-unit "Valid Range" columns (Tables 1, 4, 6, 8, 10,
    /// 12). Parsing is deliberately tolerant (decoders accept and ignore
    /// out-of-range values and the data round-trips); this is the strict view
    /// for a caller that produces or audits a stream. `data_identifier` is the
    /// enclosing PES data field's.
    pub fn validate(&self, data_identifier: u8) -> Result<()> {
        if DI_TELETEXT_COMPATIBLE.contains(&data_identifier)
            && self.data_unit_length() != usize::from(TELETEXT_DATA_UNIT_LENGTH)
        {
            return Err(violation(
                "data_unit_length",
                "shall be 0x2C when data_identifier is 0x10-0x1F (EN 301 775 §4.4.2); pad with DataUnit::padded_to",
            ));
        }
        let header_ok = |h: &LineHeader| {
            if h.reserved == crate::line_header::RESERVED_PREFIX {
                Ok(())
            } else {
                Err(violation(
                    "reserved_future_use",
                    "shall be '11' (EN 301 775 Tables 4, 6, 8, 10)",
                ))
            }
        };
        match &self.payload {
            DataUnitPayload::Teletext(f) => {
                header_ok(&f.header)?;
                if f.header.line_offset != 0 && !TXT_LINE_OFFSET.contains(&f.header.line_offset) {
                    return Err(violation(
                        "line_offset",
                        "only 0 and 7..=22 are permitted for Teletext (§4.5.2)",
                    ));
                }
                let want = if self.id == DataUnitId::InvertedTeletext {
                    FRAMING_CODE_INVERTED
                } else {
                    FRAMING_CODE_EBU
                };
                if f.framing_code != want {
                    return Err(violation(
                        "framing_code",
                        "does not match the data_unit_id's Teletext variant (§4.5.2)",
                    ));
                }
            }
            DataUnitPayload::Vps(f) => {
                header_ok(&f.header)?;
                if !f.header.field_parity || f.header.line_offset != VPS_LINE_OFFSET {
                    return Err(violation(
                        "line_offset",
                        "VPS is generated only on field_parity 1, line_offset 16 (§4.6.2)",
                    ));
                }
            }
            DataUnitPayload::Wss(f) => {
                header_ok(&f.header)?;
                if !f.header.field_parity || f.header.line_offset != WSS_LINE_OFFSET {
                    return Err(violation(
                        "line_offset",
                        "WSS is generated only on field_parity 1, line_offset 23 (§4.7.2)",
                    ));
                }
                if f.reserved_tail != WSS_RESERVED_TAIL {
                    return Err(violation(
                        "reserved_future_use",
                        "the trailing WSS reserved_future_use shall be '11' (Table 8)",
                    ));
                }
            }
            DataUnitPayload::ClosedCaptioning(f) => {
                header_ok(&f.header)?;
                if f.header.line_offset != CC_LINE_OFFSET {
                    return Err(violation(
                        "line_offset",
                        "Closed Captioning is generated only on line_offset 21 (§4.8.2)",
                    ));
                }
            }
            DataUnitPayload::Monochrome(f) => {
                if !MONO_LINE_OFFSETS.contains(&f.line_offset) {
                    return Err(violation("line_offset", "shall be 7..=23 (Table 12)"));
                }
                if f.first_pixel_position > MONO_MAX_FIRST_PIXEL {
                    return Err(violation(
                        "first_pixel_position",
                        "shall be 0..=719 (Table 12)",
                    ));
                }
                if f.samples.is_empty() || f.samples.len() > MONO_MAX_PIXELS {
                    return Err(violation("n_pixels", "shall be 1..=251 (Table 12)"));
                }
                if f.samples.iter().any(|y| !MONO_Y_RANGE.contains(y)) {
                    return Err(violation(
                        "Y_value",
                        "shall be 0x10..=0xEB (ITU-R BT.601, Table 12)",
                    ));
                }
            }
            DataUnitPayload::Stuffing { .. } | DataUnitPayload::Opaque(_) => {}
        }
        Ok(())
    }
}

impl DataField<'_> {
    /// Check the whole PES data field against the generation constraints of
    /// ETSI EN 301 775 §4.1 / §4.4.2 (see [`DataUnit::validate`] for the
    /// per-unit rules): `data_identifier` shall be `0x10`-`0x1F` or
    /// `0x99`-`0x9B`, and every unit must satisfy its own constraints. Parsing
    /// is tolerant; call this when producing or auditing a stream.
    pub fn validate(&self) -> Result<()> {
        if !DI_TELETEXT_COMPATIBLE.contains(&self.data_identifier)
            && !DI_VBI.contains(&self.data_identifier)
        {
            return Err(violation(
                "data_identifier",
                "shall be 0x10-0x1F or 0x99-0x9B for VBI data (EN 301 775 §4.1)",
            ));
        }
        self.data_units
            .iter()
            .try_for_each(|u| u.validate(self.data_identifier))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::line_header::LineHeader;
    use alloc::vec;

    // Round-trip one data unit through exact wire bytes and reparse.
    fn unit_round_trip(unit: &DataUnit, expected_wire: &[u8]) {
        let mut out = vec![0u8; unit.serialized_len()];
        let n = unit.serialize_into(&mut out).unwrap();
        assert_eq!(n, unit.serialized_len());
        assert_eq!(out, expected_wire, "exact wire bytes");
        let (re, consumed) = DataUnit::parse_prefix(&out).unwrap();
        assert_eq!(consumed, out.len());
        assert_eq!(&re, unit, "reparse must equal the original");
    }

    #[test]
    fn teletext_exact_wire_bytes() {
        let block = [0xAAu8; TXT_DATA_BLOCK_LEN];
        let field = TeletextDataField {
            header: LineHeader::new(true, 7), // parity=1, line_offset=7
            framing_code: FRAMING_CODE_EBU,
            txt_data_block: block,
        };
        let unit = DataUnit::teletext(DataUnitId::EbuTeletextSubtitle, field);

        // id 0x03, length 0x2C (44), header byte 11 1 00111 = 0xE7, framing 0xE4.
        let mut expected = vec![0x03, 0x2C, 0xE7, FRAMING_CODE_EBU];
        expected.extend_from_slice(&block);
        assert_eq!(unit.data_unit_length(), TELETEXT_DATA_UNIT_LENGTH as usize);
        unit_round_trip(&unit, &expected);
    }

    // Finding VB-W1 (issue #1106): `txt_data_block_logical()` must undo the
    // EN 300 706 LSB-first wire order. Oracle: the spec's own worked
    // example, already relied on for `FRAMING_CODE_EBU` — the canonical
    // EN 300 706 framing_code byte 0x27 is carried on the wire as its
    // bit-reversal 0xE4.
    #[test]
    fn txt_data_block_logical_undoes_lsb_first_wire_order() {
        assert_eq!(
            0x27u8.reverse_bits(),
            FRAMING_CODE_EBU,
            "spec worked example: 0x27 reversed is the wire's FRAMING_CODE_EBU"
        );

        let mut block = [0u8; TXT_DATA_BLOCK_LEN];
        block[0] = 0xE4; // wire byte
        block[1] = 0x27; // wire byte (bit-reversal of the other's logical value)
        let field = TeletextDataField {
            header: LineHeader::new(true, 7),
            framing_code: FRAMING_CODE_EBU,
            txt_data_block: block,
        };
        let logical = field.txt_data_block_logical();
        assert_eq!(
            logical[0], 0x27,
            "0xE4 wire byte decodes to spec value 0x27"
        );
        assert_eq!(
            logical[1], 0xE4,
            "0x27 wire byte decodes to spec value 0xE4"
        );

        // Reversing twice recovers the original wire bytes exactly.
        let re_wire: [u8; TXT_DATA_BLOCK_LEN] = logical.map(u8::reverse_bits);
        assert_eq!(
            re_wire, block,
            "raw txt_data_block is untouched by the accessor"
        );
        assert_eq!(
            field.txt_data_block, block,
            "raw wire access still available"
        );
    }

    #[test]
    fn vps_exact_wire_bytes() {
        let block = [
            0x01u8, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D,
        ];
        let field = VpsDataField {
            header: LineHeader::new(true, 16), // parity=1, line_offset=16
            vps_data_block: block,
        };
        let unit = DataUnit::vps(field);

        // id 0xC3, length 14 (0x0E), header 11 1 10000 = 0xF0.
        let mut expected = vec![0xC3, 0x0E, 0xF0];
        expected.extend_from_slice(&block);
        unit_round_trip(&unit, &expected);
    }

    #[test]
    fn wss_exact_wire_bytes_and_bit_packing() {
        // wss_data_block = 0x3A5C (14 bits: 11 1010 0101 1100).
        let field = WssDataField {
            header: LineHeader::new(true, 23), // parity=1, line_offset=23
            wss_data_block: 0x3A5C,
            reserved_tail: 0b11,
        };
        let unit = DataUnit::wss(field);

        // header 11 1 10111 = 0xF7.
        // byte1 = wss[13:6] = 0x3A5C >> 6 = 0xE9.
        // byte2 = (wss[5:0] << 2) | 11 = ((0x3A5C & 0x3F) << 2) | 3
        //       = (0x1C << 2) | 3 = 0x70 | 3 = 0x73.
        let expected = vec![0xC4, 0x03, 0xF7, 0xE9, 0x73];
        unit_round_trip(&unit, &expected);
    }

    #[test]
    fn cc_exact_wire_bytes() {
        let field = ClosedCaptioningDataField {
            header: LineHeader::new(false, 21), // parity=0, line_offset=21
            closed_captioning_data_block: 0x9425,
        };
        let unit = DataUnit::closed_captioning(field);

        // header 11 0 10101 = 0xD5, then 0x94 0x25.
        let expected = vec![0xC5, 0x03, 0xD5, 0x94, 0x25];
        unit_round_trip(&unit, &expected);
    }

    #[test]
    fn monochrome_exact_wire_bytes() {
        let samples = [0x10u8, 0x40, 0x80, 0xEB];
        let field = MonochromeDataField {
            first_segment: true,
            last_segment: false,
            field_parity: true,
            line_offset: 10,
            first_pixel_position: 0x0123,
            samples: &samples,
        };
        let unit = DataUnit::monochrome(field);

        // b0 = 1 0 1 01010 = 0xAA. fpp = 0x0123. n_pixels = 4.
        let mut expected = vec![0xC6, 0x08, 0xAA, 0x01, 0x23, 0x04];
        expected.extend_from_slice(&samples);
        unit_round_trip(&unit, &expected);
    }

    #[test]
    fn stuffing_exact_wire_bytes() {
        let unit = DataUnit::stuffing(3);
        // id 0xFF, length 3, then three 0xFF stuffing bytes.
        let expected = vec![0xFF, 0x03, 0xFF, 0xFF, 0xFF];
        unit_round_trip(&unit, &expected);
    }

    #[test]
    fn opaque_reserved_round_trips() {
        let body = [0xDEu8, 0xAD, 0xBE];
        let unit = DataUnit {
            id: DataUnitId::Reserved(0x55),
            payload: DataUnitPayload::Opaque(&body),
            stuffing: 0,
        };
        let expected = vec![0x55, 0x03, 0xDE, 0xAD, 0xBE];
        unit_round_trip(&unit, &expected);
    }

    // Mutation bite: changing a typed field changes the serialized wire bytes.
    #[test]
    fn mutating_a_field_changes_wire_bytes() {
        let block = [0u8; VPS_DATA_BLOCK_LEN];
        let a = DataUnit::vps(VpsDataField {
            header: LineHeader::new(true, 16),
            vps_data_block: block,
        });
        let mut block_b = block;
        block_b[0] = 0xFF;
        let b = DataUnit::vps(VpsDataField {
            header: LineHeader::new(true, 16),
            vps_data_block: block_b,
        });

        let mut out_a = vec![0u8; a.serialized_len()];
        a.serialize_into(&mut out_a).unwrap();
        let mut out_b = vec![0u8; b.serialized_len()];
        b.serialize_into(&mut out_b).unwrap();
        assert_ne!(
            out_a, out_b,
            "different vps_data_block must change wire bytes"
        );

        // Mutating the line header (parity) also bites.
        let c = DataUnit::vps(VpsDataField {
            header: LineHeader::new(false, 16),
            vps_data_block: block,
        });
        let mut out_c = vec![0u8; c.serialized_len()];
        c.serialize_into(&mut out_c).unwrap();
        assert_ne!(out_a, out_c, "field_parity must change the header byte");
        assert_eq!(out_a[2] & 0b0010_0000, 0b0010_0000);
        assert_eq!(out_c[2] & 0b0010_0000, 0);
    }

    // ≥2-data_unit boundary test: VPS + WSS + a teletext unit in one data field.
    #[test]
    fn multi_unit_data_field_round_trip() {
        let vps = DataUnit::vps(VpsDataField {
            header: LineHeader::new(true, 16),
            vps_data_block: [0x11; VPS_DATA_BLOCK_LEN],
        });
        let wss = DataUnit::wss(WssDataField {
            header: LineHeader::new(true, 23),
            wss_data_block: 0x1234,
            reserved_tail: 0b11,
        });
        let block = [0x42u8; TXT_DATA_BLOCK_LEN];
        let txt = DataUnit::teletext(
            DataUnitId::EbuTeletextNonSubtitle,
            TeletextDataField {
                header: LineHeader::new(false, 9),
                framing_code: FRAMING_CODE_EBU,
                txt_data_block: block,
            },
        );

        let field = DataField::new(0x10, vec![vps, wss, txt]);
        let mut out = vec![0u8; field.serialized_len()];
        let n = field.serialize_into(&mut out).unwrap();
        assert_eq!(n, field.serialized_len());

        // First byte = data_identifier.
        assert_eq!(out[0], 0x10);

        let parsed = DataField::parse(&out).unwrap();
        assert_eq!(parsed, field, "multi-unit data field must round-trip");
        assert_eq!(parsed.data_units.len(), 3);
        assert_eq!(parsed.data_units[0].id, DataUnitId::Vps);
        assert_eq!(parsed.data_units[1].id, DataUnitId::Wss);
        assert_eq!(parsed.data_units[2].id, DataUnitId::EbuTeletextNonSubtitle);

        // Byte-exact re-serialize.
        let mut out2 = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut out2).unwrap();
        assert_eq!(out, out2);
    }

    // Table 3: every (id, payload) pair. Only the consistent ones serialize.
    #[test]
    fn id_payload_consistency_matrix() {
        let hdr = LineHeader::new(true, 16);
        let txt = TeletextDataField {
            header: hdr,
            framing_code: FRAMING_CODE_EBU,
            txt_data_block: [0x42; TXT_DATA_BLOCK_LEN],
        };
        let opaque_body = [1u8, 2, 3];
        let payloads: Vec<(DataUnitPayload, Vec<u8>)> = vec![
            (
                DataUnitPayload::Teletext(txt),
                vec![
                    crate::data_unit_id::ID_EBU_TELETEXT_NON_SUBTITLE,
                    crate::data_unit_id::ID_EBU_TELETEXT_SUBTITLE,
                    crate::data_unit_id::ID_INVERTED_TELETEXT,
                ],
            ),
            (
                DataUnitPayload::Vps(VpsDataField {
                    header: hdr,
                    vps_data_block: [0; VPS_DATA_BLOCK_LEN],
                }),
                vec![crate::data_unit_id::ID_VPS],
            ),
            (
                DataUnitPayload::Wss(WssDataField {
                    header: hdr,
                    wss_data_block: 0x123,
                    reserved_tail: 0b11,
                }),
                vec![crate::data_unit_id::ID_WSS],
            ),
            (
                DataUnitPayload::ClosedCaptioning(ClosedCaptioningDataField {
                    header: hdr,
                    closed_captioning_data_block: 0,
                }),
                vec![crate::data_unit_id::ID_CLOSED_CAPTIONING],
            ),
            (
                DataUnitPayload::Stuffing { length: 3 },
                vec![crate::data_unit_id::ID_STUFFING],
            ),
            (
                DataUnitPayload::Opaque(&opaque_body),
                // Every Table 3 reserved / user-defined id.
                (0u16..=255)
                    .map(|r| r as u8)
                    .filter(|r| {
                        matches!(
                            DataUnitId::from_u8(*r),
                            DataUnitId::Reserved(_) | DataUnitId::UserDefined(_)
                        )
                    })
                    .collect(),
            ),
        ];
        for (payload, good) in &payloads {
            for raw in 0u16..=255 {
                let raw = raw as u8;
                let unit = DataUnit {
                    id: DataUnitId::from_u8(raw),
                    payload: payload.clone(),
                    stuffing: 0,
                };
                let mut out = vec![0u8; unit.serialized_len()];
                let r = unit.serialize_into(&mut out);
                if good.contains(&raw) {
                    assert_eq!(r.unwrap(), unit.serialized_len(), "id {raw:#04X}");
                    assert_eq!(out[0], raw);
                    let (re, _) = DataUnit::parse_prefix(&out).unwrap();
                    assert_eq!(re.id, unit.id, "parse yields the same id {raw:#04X}");
                } else {
                    assert!(
                        matches!(r, Err(Error::DataUnitIdPayloadMismatch { id, .. }) if id == raw),
                        "id {raw:#04X} with {payload:?} must be rejected"
                    );
                }
            }
        }
        // A hand-built non-canonical Reserved(0xC3) must not smuggle a VPS id.
        let unit = DataUnit {
            id: DataUnitId::Reserved(crate::data_unit_id::ID_VPS),
            payload: DataUnitPayload::Opaque(&opaque_body),
            stuffing: 0,
        };
        let mut out = vec![0u8; unit.serialized_len()];
        assert_eq!(
            unit.serialize_into(&mut out).err(),
            Some(crate::Error::DataUnitIdPayloadMismatch {
                id: 195,
                payload: "Opaque"
            })
        );
    }

    #[test]
    fn rejects_truncated_data_unit() {
        // id 0xC3 (VPS) claims length 14 but body is short.
        let data = [0xC3u8, 0x0E, 0x00];
        assert_eq!(
            DataUnit::parse_prefix(&data).err(),
            Some(crate::Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: 16,
                    have: 3,
                    what: "data_unit body"
                }
            ))
        );
    }

    #[test]
    fn rejects_length_mismatch() {
        // VPS body longer than the fixed 14: the extra byte is a
        // `stuffing_byte`, which must be 0xFF (#1106) - here it is 14.
        let data = [
            0xC3u8, 0x0F, 0xF0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14,
        ];
        assert!(matches!(
            DataUnit::parse_prefix(&data),
            Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "stuffing_byte",
                ..
            }))
        ));
    }

    #[test]
    fn wss_bit_packing_recovers_value() {
        for v in [0u16, 1, 0x3FFF, 0x2A55, 0x1FFF] {
            let f = WssDataField {
                header: LineHeader::new(true, 23),
                wss_data_block: v,
                reserved_tail: 0b11,
            };
            let mut out = [0u8; WSS_FIELD_LEN];
            f.serialize_into(&mut out).unwrap();
            let re = WssDataField::parse(&out).unwrap();
            assert_eq!(re.wss_data_block, v, "wss value {v:#06X}");
            // RFU tail must be 11.
            assert_eq!(out[2] & 0b11, WSS_RESERVED_TAIL);
        }
    }

    // Finding 1: n_pixels=0 must be rejected (ETSI EN 301 775 §4.9.2).
    #[test]
    fn monochrome_rejects_zero_n_pixels() {
        // b0 = 1 1 1 00111 (first+last segment, field_parity=1, line_offset=7).
        // first_pixel_position = 0x0000. n_pixels = 0x00 (invalid).
        let data = [0b1110_0111u8, 0x00, 0x00, 0x00];
        let result = MonochromeDataField::parse(&data);
        assert!(
            matches!(
                result,
                Err(crate::error::Error::InvalidField(
                    broadcast_core::error::InvalidField {
                        field: "n_pixels",
                        ..
                    }
                ))
            ),
            "n_pixels=0 must be rejected with InvalidField, got: {result:?}"
        );
    }

    // Finding 3: mutation-bite tests for each remaining typed payload.

    #[test]
    fn mutating_teletext_framing_code_changes_wire_bytes() {
        let block = [0xBBu8; TXT_DATA_BLOCK_LEN];
        let a = DataUnit::teletext(
            DataUnitId::EbuTeletextNonSubtitle,
            TeletextDataField {
                header: LineHeader::new(true, 7),
                framing_code: FRAMING_CODE_EBU,
                txt_data_block: block,
            },
        );
        let b = DataUnit::teletext(
            DataUnitId::EbuTeletextNonSubtitle,
            TeletextDataField {
                header: LineHeader::new(true, 7),
                framing_code: FRAMING_CODE_INVERTED,
                txt_data_block: block,
            },
        );
        let mut out_a = vec![0u8; a.serialized_len()];
        a.serialize_into(&mut out_a).unwrap();
        let mut out_b = vec![0u8; b.serialized_len()];
        b.serialize_into(&mut out_b).unwrap();
        assert_ne!(
            out_a, out_b,
            "different framing_code must change wire bytes"
        );
    }

    #[test]
    fn mutating_teletext_txt_data_block_changes_wire_bytes() {
        let block_a = [0x00u8; TXT_DATA_BLOCK_LEN];
        let mut block_b = block_a;
        block_b[0] = 0xFF;
        let a = DataUnit::teletext(
            DataUnitId::EbuTeletextNonSubtitle,
            TeletextDataField {
                header: LineHeader::new(true, 7),
                framing_code: FRAMING_CODE_EBU,
                txt_data_block: block_a,
            },
        );
        let b = DataUnit::teletext(
            DataUnitId::EbuTeletextNonSubtitle,
            TeletextDataField {
                header: LineHeader::new(true, 7),
                framing_code: FRAMING_CODE_EBU,
                txt_data_block: block_b,
            },
        );
        let mut out_a = vec![0u8; a.serialized_len()];
        a.serialize_into(&mut out_a).unwrap();
        let mut out_b = vec![0u8; b.serialized_len()];
        b.serialize_into(&mut out_b).unwrap();
        assert_ne!(
            out_a, out_b,
            "different txt_data_block must change wire bytes"
        );
    }

    #[test]
    fn mutating_wss_data_block_changes_wire_bytes() {
        let a = DataUnit::wss(WssDataField {
            header: LineHeader::new(true, 23),
            wss_data_block: 0x0000,
            reserved_tail: 0b11,
        });
        let b = DataUnit::wss(WssDataField {
            header: LineHeader::new(true, 23),
            wss_data_block: 0x3FFF,
            reserved_tail: 0b11,
        });
        let mut out_a = vec![0u8; a.serialized_len()];
        a.serialize_into(&mut out_a).unwrap();
        let mut out_b = vec![0u8; b.serialized_len()];
        b.serialize_into(&mut out_b).unwrap();
        assert_ne!(
            out_a, out_b,
            "different wss_data_block must change wire bytes"
        );
    }

    #[test]
    fn mutating_cc_data_block_changes_wire_bytes() {
        let a = DataUnit::closed_captioning(ClosedCaptioningDataField {
            header: LineHeader::new(false, 21),
            closed_captioning_data_block: 0x0000,
        });
        let b = DataUnit::closed_captioning(ClosedCaptioningDataField {
            header: LineHeader::new(false, 21),
            closed_captioning_data_block: 0xFFFF,
        });
        let mut out_a = vec![0u8; a.serialized_len()];
        a.serialize_into(&mut out_a).unwrap();
        let mut out_b = vec![0u8; b.serialized_len()];
        b.serialize_into(&mut out_b).unwrap();
        assert_ne!(
            out_a, out_b,
            "different closed_captioning_data_block must change wire bytes"
        );
    }

    #[test]
    fn mutating_monochrome_first_segment_flag_changes_wire_bytes() {
        let samples = [0x10u8, 0x80];
        let a = DataUnit::monochrome(MonochromeDataField {
            first_segment: true,
            last_segment: false,
            field_parity: true,
            line_offset: 10,
            first_pixel_position: 0,
            samples: &samples,
        });
        let b = DataUnit::monochrome(MonochromeDataField {
            first_segment: false,
            last_segment: false,
            field_parity: true,
            line_offset: 10,
            first_pixel_position: 0,
            samples: &samples,
        });
        let mut out_a = vec![0u8; a.serialized_len()];
        a.serialize_into(&mut out_a).unwrap();
        let mut out_b = vec![0u8; b.serialized_len()];
        b.serialize_into(&mut out_b).unwrap();
        assert_ne!(
            out_a, out_b,
            "different first_segment flag must change the first wire byte"
        );
    }

    #[test]
    fn mutating_monochrome_y_sample_changes_wire_bytes() {
        let samples_a = [0x10u8, 0x80];
        let mut samples_b = samples_a;
        samples_b[0] = 0xFF;
        let a = DataUnit::monochrome(MonochromeDataField {
            first_segment: true,
            last_segment: true,
            field_parity: true,
            line_offset: 10,
            first_pixel_position: 0,
            samples: &samples_a,
        });
        let b = DataUnit::monochrome(MonochromeDataField {
            first_segment: true,
            last_segment: true,
            field_parity: true,
            line_offset: 10,
            first_pixel_position: 0,
            samples: &samples_b,
        });
        let mut out_a = vec![0u8; a.serialized_len()];
        a.serialize_into(&mut out_a).unwrap();
        let mut out_b = vec![0u8; b.serialized_len()];
        b.serialize_into(&mut out_b).unwrap();
        assert_ne!(out_a, out_b, "different Y sample must change wire bytes");
    }

    // Finding 5: exhaustiveness cross-check that every non-opaque DataUnitId
    // variant maps to a typed DataUnitPayload arm. This is intentionally NOT a
    // declarative macro dispatch (the dispatch is a hand-written match in
    // DataUnitPayload::parse); this test ensures a future variant added to
    // DataUnitId without a matching payload branch fails CI rather than silently
    // falling to Opaque.
    #[test]
    fn every_non_opaque_data_unit_id_has_a_typed_payload() {
        use crate::data_unit_id::{
            ID_CLOSED_CAPTIONING, ID_EBU_TELETEXT_NON_SUBTITLE, ID_EBU_TELETEXT_SUBTITLE,
            ID_INVERTED_TELETEXT, ID_MONOCHROME_422_SAMPLES, ID_STUFFING, ID_VPS, ID_WSS,
        };
        // Every ID that must produce a typed (non-Opaque) payload.
        let typed_ids: &[u8] = &[
            ID_EBU_TELETEXT_NON_SUBTITLE,
            ID_EBU_TELETEXT_SUBTITLE,
            ID_INVERTED_TELETEXT,
            ID_VPS,
            ID_WSS,
            ID_CLOSED_CAPTIONING,
            // Monochrome needs n_pixels > 0; supply a minimal 1-pixel body.
            ID_MONOCHROME_422_SAMPLES,
            ID_STUFFING,
        ];

        // Minimal valid bodies for each (body = data_unit_length bytes).
        let teletext_body = {
            let mut b = vec![0u8; TELETEXT_FIELD_LEN];
            // header = canonical RFU=11, parity=1, line_offset=7.
            b[0] = 0xE7;
            b[1] = FRAMING_CODE_EBU;
            b
        };
        let vps_body = {
            let mut b = vec![0u8; VPS_FIELD_LEN];
            b[0] = 0xF0; // header
            b
        };
        let wss_body = {
            let mut b = vec![0u8; WSS_FIELD_LEN];
            b[0] = 0xF7; // header
            b
        };
        let cc_body = {
            let mut b = vec![0u8; CC_FIELD_LEN];
            b[0] = 0xD5; // header
            b
        };
        // Monochrome: 4-byte header + 1 Y sample (n_pixels=1).
        let mono_body = vec![0b1110_0111u8, 0x00, 0x00, 0x01, 0x80];
        let stuffing_body = vec![0xFFu8; 3];

        let bodies: &[&[u8]] = &[
            &teletext_body,
            &teletext_body,
            &teletext_body,
            &vps_body,
            &wss_body,
            &cc_body,
            &mono_body,
            &stuffing_body,
        ];

        for (&id, &body) in typed_ids.iter().zip(bodies.iter()) {
            let du_id = DataUnitId::from_u8(id);
            let payload = DataUnitPayload::parse(du_id, body)
                .unwrap_or_else(|e| panic!("id={id:#04X} parse failed: {e}"));
            assert!(
                !matches!(payload, DataUnitPayload::Opaque(_)),
                "id={id:#04X} ({}) fell to Opaque — add a typed dispatch arm",
                DataUnitId::from_u8(id).name()
            );
        }
    }

    /// #1106 W3: a VPS unit inside a `data_identifier` 0x10-0x1F field is its
    /// 14 data bytes plus `stuffing_byte`s up to the fixed 0x2C (EN 301 775
    /// §4.4.2 / Table 1). That used to be rejected as a length mismatch;
    /// it must parse, keep the count, and round-trip byte-exactly.
    #[test]
    fn padded_unit_with_trailing_stuffing_round_trips() {
        let vps = DataUnit::vps(VpsDataField {
            header: LineHeader::new(true, 16),
            vps_data_block: [0x5A; VPS_DATA_BLOCK_LEN],
        })
        .padded_to(TELETEXT_DATA_UNIT_LENGTH)
        .unwrap();
        assert_eq!(vps.stuffing as usize, 44 - VPS_FIELD_LEN);
        let mut wire = vec![0u8; vps.serialized_len()];
        vps.serialize_into(&mut wire).unwrap();
        assert_eq!(wire[1], TELETEXT_DATA_UNIT_LENGTH);
        assert!(wire[2 + VPS_FIELD_LEN..].iter().all(|&b| b == 0xFF));
        let (back, used) = DataUnit::parse_prefix(&wire).unwrap();
        assert_eq!(used, wire.len());
        assert_eq!(back, vps);
        let mut again = vec![0u8; back.serialized_len()];
        back.serialize_into(&mut again).unwrap();
        assert_eq!(again, wire);
        // padding past what the payload allows is an error
        assert_eq!(
            vps.clone().padded_to(5).err(),
            Some(crate::Error::InvalidDataUnitLength {
                length: 5,
                id: 195,
                reason: "typed payload is longer than the requested data_unit_length"
            })
        );
    }

    /// #1106 W3: `stuffing_byte` is 0xFF; anything else is rejected instead of
    /// being silently dropped on re-serialize.
    #[test]
    fn non_ff_stuffing_is_rejected() {
        let mut wire = vec![0xC3, 0x2C, 0xF0 | 0x10]; // VPS, length 44, header
        wire.extend_from_slice(&[0u8; VPS_DATA_BLOCK_LEN]);
        wire.extend(core::iter::repeat_n(0xFFu8, 44 - VPS_FIELD_LEN));
        assert!(DataUnit::parse_prefix(&wire).is_ok());
        let last = wire.len() - 1;
        wire[last] = 0x00;
        assert!(matches!(
            DataUnit::parse_prefix(&wire),
            Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "stuffing_byte",
                ..
            }))
        ));
        // A bare stuffing data unit (0xFF) is checked the same way.
        assert_eq!(
            DataUnit::parse_prefix(&[0xFF, 0x02, 0xFF, 0x00]).err(),
            Some(crate::Error::InvalidField(
                broadcast_core::error::InvalidField {
                    field: "stuffing_byte",
                    reason: "stuffing_byte shall be 0xFF (ETSI EN 301 775 Table 1)"
                }
            ))
        );
        assert!(DataUnit::parse_prefix(&[0xFF, 0x02, 0xFF, 0xFF]).is_ok());
    }

    /// #1106 reserved-bit policy: both the line header's 2-bit prefix and the
    /// WSS trailing 2 bits survive parse -> serialize even when not `11`.
    #[test]
    fn reserved_bits_are_preserved() {
        // header byte 0x15 = prefix 00, parity 0, line 21; CC payload 0x9425.
        let cc = DataUnit::parse_prefix(&[0xC5, 0x03, 0x15, 0x94, 0x25])
            .unwrap()
            .0;
        match &cc.payload {
            DataUnitPayload::ClosedCaptioning(f) => assert_eq!(f.header.reserved, 0),
            _ => panic!("expected CC"),
        }
        let mut out = vec![0u8; cc.serialized_len()];
        cc.serialize_into(&mut out).unwrap();
        assert_eq!(out, [0xC5, 0x03, 0x15, 0x94, 0x25]);
        // WSS: header 0xF7 (11 1 10111), 14-bit 0x3A5C -> bytes, tail 00.
        let wss = DataUnit::parse_prefix(&[0xC4, 0x03, 0xF7, 0x0E, 0x70])
            .unwrap()
            .0;
        match &wss.payload {
            DataUnitPayload::Wss(f) => assert_eq!(f.reserved_tail, 0),
            _ => panic!("expected WSS"),
        }
        let mut out = vec![0u8; wss.serialized_len()];
        wss.serialize_into(&mut out).unwrap();
        assert_eq!(out, [0xC4, 0x03, 0xF7, 0x0E, 0x70]);
    }

    /// #1106 W3: the §4.4.2 / Table valid-range constraints are enforced by
    /// `validate`, while parse stays tolerant of the same data.
    #[test]
    fn validate_enforces_the_generation_constraints() {
        let good = DataField::new(
            0x10,
            vec![
                DataUnit::vps(VpsDataField {
                    header: LineHeader::new(true, 16),
                    vps_data_block: [0; VPS_DATA_BLOCK_LEN],
                })
                .padded_to(0x2C)
                .unwrap(),
                DataUnit::wss(WssDataField::new(LineHeader::new(true, 23), 0x1234))
                    .padded_to(0x2C)
                    .unwrap(),
            ],
        );
        good.validate().unwrap();

        // 0x10 field whose unit is not 0x2C long.
        let short = DataField::new(
            0x10,
            vec![DataUnit::vps(VpsDataField {
                header: LineHeader::new(true, 16),
                vps_data_block: [0; VPS_DATA_BLOCK_LEN],
            })],
        );
        assert_eq!(
            short.validate().err(),
            Some(crate::Error::InvalidField(
                broadcast_core::error::InvalidField {
                    field: "data_unit_length",
                    reason: "shall be 0x2C when data_identifier is 0x10-0x1F (EN 301 775 §4.4.2); pad with DataUnit::padded_to"
                }
            ))
        );

        // Not a VBI data_identifier.
        let mut bad_di = good.clone();
        bad_di.data_identifier = 0x20;
        assert_eq!(
            bad_di.validate().err(),
            Some(crate::Error::InvalidField(
                broadcast_core::error::InvalidField {
                    field: "data_identifier",
                    reason: "shall be 0x10-0x1F or 0x99-0x9B for VBI data (EN 301 775 §4.1)"
                }
            ))
        );

        // VPS on the wrong line parses fine but does not validate.
        let wrong_line = DataField::new(
            0x99,
            vec![DataUnit::vps(VpsDataField {
                header: LineHeader::new(true, 15),
                vps_data_block: [0; VPS_DATA_BLOCK_LEN],
            })],
        );
        let mut wire = vec![0u8; wrong_line.serialized_len()];
        wrong_line.serialize_into(&mut wire).unwrap();
        let reparsed = DataField::parse(&wire).unwrap();
        assert_eq!(
            reparsed.validate().err(),
            Some(crate::Error::InvalidField(
                broadcast_core::error::InvalidField {
                    field: "line_offset",
                    reason: "VPS is generated only on field_parity 1, line_offset 16 (§4.6.2)"
                }
            ))
        );

        // Teletext framing code vs id.
        let txt = |id, fc| {
            DataField::new(
                0x99,
                vec![DataUnit::teletext(
                    id,
                    TeletextDataField {
                        header: LineHeader::new(true, 7),
                        framing_code: fc,
                        txt_data_block: [0; TXT_DATA_BLOCK_LEN],
                    },
                )],
            )
        };
        txt(DataUnitId::EbuTeletextSubtitle, FRAMING_CODE_EBU)
            .validate()
            .unwrap();
        txt(DataUnitId::InvertedTeletext, FRAMING_CODE_INVERTED)
            .validate()
            .unwrap();
        assert_eq!(
            txt(DataUnitId::InvertedTeletext, FRAMING_CODE_EBU)
                .validate()
                .err(),
            Some(crate::Error::InvalidField(
                broadcast_core::error::InvalidField {
                    field: "framing_code",
                    reason: "does not match the data_unit_id's Teletext variant (§4.5.2)"
                }
            ))
        );

        // Monochrome sample range.
        let mono = |samples: &'static [u8]| {
            DataField::new(
                0x99,
                vec![DataUnit::monochrome(MonochromeDataField {
                    first_segment: true,
                    last_segment: true,
                    field_parity: true,
                    line_offset: 10,
                    first_pixel_position: 0,
                    samples,
                })],
            )
        };
        mono(&[0x80; 4]).validate().unwrap();
        assert_eq!(
            mono(&[0x00; 4]).validate().err(),
            Some(crate::Error::InvalidField(
                broadcast_core::error::InvalidField {
                    field: "Y_value",
                    reason: "shall be 0x10..=0xEB (ITU-R BT.601, Table 12)"
                }
            ))
        );
        assert_eq!(
            mono(&[0xF0; 4]).validate().err(),
            Some(crate::Error::InvalidField(
                broadcast_core::error::InvalidField {
                    field: "Y_value",
                    reason: "shall be 0x10..=0xEB (ITU-R BT.601, Table 12)"
                }
            ))
        );
    }
}
