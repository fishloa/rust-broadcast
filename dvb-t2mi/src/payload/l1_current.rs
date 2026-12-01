//! T2-MI payload type 0x10: L1-current signalling — §5.2.4.
//!
//! L1-current carries the complete L1 signalling for the current T2 frame:
//! L1PRE + L1CONF + L1DYN_CURR + optionally L1EXT.

use broadcast_common::wire_enum;
use broadcast_core::len::{need_in, need_out};

use broadcast_core::{Parse, Serialize};

use super::l1::post::parse_l1_post_from_framed;
use super::l1::pre::L1PRE_BYTES;
use super::l1::{L1Post, L1Pre};

wire_enum! {
    /// Frequency source per §5.2.4 Table 2.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum FrequencySource: u8, error(crate::error::Error), invalid(value) => crate::error::Error::InvalidValue(
        broadcast_core::error::InvalidValue {
            field: "freq_source",
            value: u64::from(value),
            reason: "must be 0b00, 0b01 or 0b10",
        },
    ),
    {
        /// Use L1-current data field.
        UseL1CurrentData = 0b00,
        /// Use individual addressing frequency function.
        UseIndividualAddressing = 0b01,
        /// Manually set per modulator.
        ManualPerModulator = 0b10,
    }
}

impl FrequencySource {
    /// Human-readable spec label (ETSI TS 102 773 §5.2.4 Table 2).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::UseL1CurrentData => "L1-current data",
            Self::UseIndividualAddressing => "individual addressing",
            Self::ManualPerModulator => "manual per modulator",
        }
    }
}
broadcast_core::impl_spec_display!(FrequencySource);

/// L1-current payload (type 0x10) per ETSI TS 102 773 §5.2.4.
///
/// Layout:
/// - byte 0: frame_idx (8 bits) — T2 frame where L1 is carried
/// - byte 1 `[7:6]`: freq_source (2 bits) — Table 2
/// - byte 1 `[5:0]`: rfu (6 bits) — must be 0
/// - bytes 2..: l1_current_data (variable bytes)
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct L1CurrentPayload<'a> {
    /// FRAME_IDX of T2 frame where L1 is carried.
    pub frame_idx: u8,
    /// Frequency source per §5.2.4 Table 2.
    pub freq_source: FrequencySource,
    /// L1-current data: L1PRE + L1CONF + L1DYN_CURR + L1EXT (all per EN 302 755).
    pub l1_current_data: &'a [u8],
}

const L1_CURRENT_HEADER_LEN: usize = 2;

/// Offset of the byte carrying `freq_source` and the reserved bits.
const FREQ_SOURCE_BYTE_OFFSET: usize = 1;
/// Shift placing `freq_source` at the top of its byte.
const FREQ_SOURCE_SHIFT: u32 = 6;
/// Mask of the `freq_source` field inside its byte.
const FREQ_SOURCE_MASK: u8 = 0xC0;
/// Mask of the reserved bits beside `freq_source`.
const FREQ_SOURCE_RFU_MASK: u8 = 0x3F;
/// Mask of the S2 LSB that signals FEF presence (EN 302 755 §7.2.3).
const FEF_PRESENT_MASK: u8 = 0x01;

impl L1CurrentPayload<'_> {
    /// Parse the L1-pre block from the first 21 bytes of `l1_current_data`.
    ///
    /// # Errors
    /// [`crate::Error::BufferTooShort`] if `l1_current_data` is shorter than 21 bytes.
    /// [`crate::Error::L1Bits`] on bit-field errors.
    pub fn l1_pre(&self) -> crate::error::Result<L1Pre> {
        need_in(
            self.l1_current_data,
            L1PRE_BYTES,
            "L1PRE in l1_current_data",
        )?;
        L1Pre::parse(&self.l1_current_data[..L1PRE_BYTES])
    }

    /// Parse the full L1-post block from `l1_current_data`.
    ///
    /// Internally parses the L1-pre block first to extract `num_rf` and
    /// `fef_present` (S2 LSB), then parses the framed CONF/DYN/EXT sections.
    ///
    /// # Errors
    /// [`crate::Error::BufferTooShort`] if any framing section is truncated.
    /// [`crate::Error::L1Bits`] on bit-field errors.
    pub fn l1_post(&self) -> crate::error::Result<L1Post> {
        let pre = self.l1_pre()?;
        let num_rf = pre.num_rf;
        let fef_present = (pre.s2 & FEF_PRESENT_MASK) == FEF_PRESENT_MASK;
        let framed = &self.l1_current_data[L1PRE_BYTES..];
        parse_l1_post_from_framed(framed, num_rf, fef_present)
    }
}

impl<'a> Parse<'a> for L1CurrentPayload<'a> {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self, crate::error::Error> {
        need_in(bytes, L1_CURRENT_HEADER_LEN, "L1CurrentPayload header")?;

        let frame_idx = bytes[0];
        let freq_source =
            FrequencySource::try_from(bytes[FREQ_SOURCE_BYTE_OFFSET] >> FREQ_SOURCE_SHIFT)?;

        // RFU: byte 1 bottom 6 bits — must be 0
        let rfu = bytes[FREQ_SOURCE_BYTE_OFFSET] & FREQ_SOURCE_RFU_MASK;
        if rfu != 0 {
            return Err(crate::Error::ReservedBits(
                broadcast_core::error::ReservedBits {
                    field: "6-bit RFU after freq_source",
                    expected: 0,
                    found: u64::from(rfu),
                },
            ));
        }

        Ok(L1CurrentPayload {
            frame_idx,
            freq_source,
            l1_current_data: &bytes[L1_CURRENT_HEADER_LEN..],
        })
    }
}

impl<'a> crate::traits::PayloadDef<'a> for L1CurrentPayload<'a> {
    const PACKET_TYPE: u8 = 0x10;
    const NAME: &'static str = "L1_CURRENT";
}

impl Serialize for L1CurrentPayload<'_> {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        L1_CURRENT_HEADER_LEN + self.l1_current_data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize, crate::error::Error> {
        need_out(buf, self.serialized_len(), "L1CurrentPayload")?;

        buf[0] = self.frame_idx;
        buf[FREQ_SOURCE_BYTE_OFFSET] =
            (u8::from(self.freq_source) << FREQ_SOURCE_SHIFT) & FREQ_SOURCE_MASK; // RFU = 0

        if !self.l1_current_data.is_empty() {
            buf[L1_CURRENT_HEADER_LEN..L1_CURRENT_HEADER_LEN + self.l1_current_data.len()]
                .copy_from_slice(self.l1_current_data);
        }

        Ok(self.serialized_len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn frequency_source_try_from_valid() {
        assert_eq!(
            FrequencySource::try_from(0b00),
            Ok(FrequencySource::UseL1CurrentData)
        );
        assert_eq!(
            FrequencySource::try_from(0b01),
            Ok(FrequencySource::UseIndividualAddressing)
        );
        assert_eq!(
            FrequencySource::try_from(0b10),
            Ok(FrequencySource::ManualPerModulator)
        );
    }

    #[test]
    fn frequency_source_try_from_rejects_11() {
        assert!(matches!(
            FrequencySource::try_from(0b11),
            Err(crate::error::Error::InvalidValue(
                broadcast_core::error::InvalidValue {
                    field: "freq_source",
                    value: 3,
                    ..
                }
            ))
        ));
    }

    #[test]
    fn exhaustive_byte_sweep() {
        let mut matched = 0u16;
        for byte in 0u8..=0xFF {
            if let Ok(v) = FrequencySource::try_from(byte) {
                assert_eq!(v as u8, byte, "round-trip failed for {byte:#04x}");
                matched += 1;
            }
        }
        assert_eq!(matched, 3, "expected 3 matched variants");
    }

    #[test]
    fn parse_extracts_frame_idx_and_freq_source() {
        let buf = [0x42u8, 0x80, 0xDE, 0xAD]; // frame=0x42, freq_src=0b10 (Manual), rfu=0
        let result = L1CurrentPayload::parse(&buf).unwrap();
        assert_eq!(result.frame_idx, 0x42);
        assert_eq!(result.freq_source, FrequencySource::ManualPerModulator);
        assert_eq!(result.l1_current_data, &[0xDE, 0xAD]);
    }

    #[test]
    fn parse_rejects_nonzero_rfu() {
        let buf = [0x00u8, 0x01, 0x00]; // freq_source=00, bottom 6 RFU bits nonzero
        assert_eq!(
            L1CurrentPayload::parse(&buf).err(),
            Some(crate::Error::ReservedBits(
                broadcast_core::error::ReservedBits {
                    field: "6-bit RFU after freq_source",
                    expected: 0,
                    found: 1
                }
            ))
        );
    }

    #[test]
    fn serialize_round_trip() {
        let orig = L1CurrentPayload {
            frame_idx: 0xAB,
            freq_source: FrequencySource::UseL1CurrentData,
            l1_current_data: &[0x12, 0x34, 0x56],
        };
        let mut buf = vec![0u8; orig.serialized_len()];
        orig.serialize_into(&mut buf).unwrap();
        let parsed = L1CurrentPayload::parse(&buf).unwrap();
        assert_eq!(orig, parsed);
    }

    #[test]
    fn serialize_zeros_rfu_bits() {
        let payload = L1CurrentPayload {
            frame_idx: 0x10,
            freq_source: FrequencySource::UseIndividualAddressing,
            l1_current_data: &[],
        };
        let mut buf = [0xFFu8; 2];
        payload.serialize_into(&mut buf).unwrap();
        assert_eq!(buf[1] & 0x3F, 0x00);
    }
}
