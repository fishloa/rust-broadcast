//! Terrestrial Delivery System Descriptor — ETSI EN 300 468 §6.2.13.4 (tag 0x5A).
//!
//! Carried inside the NIT's transport\_stream\_loop second descriptor loop for
//! DVB-T transponders. Expresses the full DVB-T PHY configuration needed to
//! tune the carrier.

use super::descriptor_body;
use crate::error::{Error, Result};
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for terrestrial\_delivery\_system\_descriptor.
pub const TAG: u8 = 0x5A;
const HEADER_LEN: usize = 2;
const BODY_LEN: u8 = 11;

const BW_SHIFT: u8 = 5;
const PRIORITY_MASK: u8 = 0b0001_0000;
const TIME_SLICING_MASK: u8 = 0b0000_1000;
const MPE_FEC_MASK: u8 = 0b0000_0100;
const RESERVED_FU_MASK: u8 = 0b0000_0011;

/// Spec default of the 2-bit `reserved_future_use` after `MPE-FEC_indicator`:
/// `11` (EN 300 468 Table 46, V1.6.1-V1.20.1; audit §4 row 6). V1.3.1-V1.5.1
/// had `reserved_future_use(5)` there, now `priority`/`Time_Slicing`/`MPE-FEC`
/// (typed) + these 2 bits.
pub const RESERVED_FUTURE_USE_2_DEFAULT: ReservedOnes<RESERVED_FU_AFTER_MPE_FEC_INDICATOR_BITS> =
    ReservedOnes::<RESERVED_FU_AFTER_MPE_FEC_INDICATOR_BITS>::FILL;
/// Width of the `reserved_future_use` after `MPE-FEC_indicator` (2 bits).
pub const RESERVED_FU_AFTER_MPE_FEC_INDICATOR_BITS: u32 = 2;
const BW_MASK: u8 = 0b1110_0000;

const CONSTELLATION_SHIFT: u8 = 6;
const HIERARCHY_SHIFT: u8 = 3;
const CONSTELLATION_MASK: u8 = 0b1100_0000;
const HIERARCHY_MASK: u8 = 0b0011_1000;
const CODE_RATE_HP_MASK: u8 = 0b0000_0111;

const CODE_RATE_LP_SHIFT: u8 = 5;
const GUARD_INTERVAL_SHIFT: u8 = 3;
const TRANSMISSION_MODE_SHIFT: u8 = 1;
const CODE_RATE_LP_MASK: u8 = 0b1110_0000;
const GUARD_INTERVAL_MASK: u8 = 0b0001_1000;
const TRANSMISSION_MODE_MASK: u8 = 0b0000_0110;
/// Resolution of `centre_frequency_10hz` in Hz.
const CENTRE_FREQUENCY_UNIT_HZ: u64 = 10;
/// Body offset of the bandwidth/flags byte.
const BANDWIDTH_BYTE_OFFSET: usize = 4;
/// Body offset of the constellation/hierarchy byte.
const CONSTELLATION_BYTE_OFFSET: usize = 5;
/// Body offset of the guard-interval/transmission-mode byte.
const GUARD_INTERVAL_BYTE_OFFSET: usize = 6;
/// Body offset of the trailing `reserved_future_use(32)`.
const RESERVED_FU_32_OFFSET: usize = 7;
const OTHER_FREQ_FLAG_MASK: u8 = 0b0000_0001;

/// Spec default of the trailing `reserved_future_use(32)`: all ones
/// (EN 300 468 Table 46, every edition V1.3.1-V1.20.1).
pub const RESERVED_FUTURE_USE_32_DEFAULT: ReservedOnes<RESERVED_FU_TRAILING_BITS> =
    ReservedOnes::<RESERVED_FU_TRAILING_BITS>::FILL;
/// Width of the trailing `reserved_future_use` (32 bits).
pub const RESERVED_FU_TRAILING_BITS: u32 = 32;

/// Channel bandwidth (§6.2.13.4 Table 52).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Bandwidth {
    /// 8 MHz.
    Mhz8,
    /// 7 MHz.
    Mhz7,
    /// 6 MHz.
    Mhz6,
    /// 5 MHz.
    Mhz5,
    /// Unspecified / reserved value.
    Reserved(u8),
}

impl Bandwidth {
    /// Human-readable spec label (ETSI EN 300 468 §6.2.13.4 Table 52).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Mhz8 => "8 MHz",
            Self::Mhz7 => "7 MHz",
            Self::Mhz6 => "6 MHz",
            Self::Mhz5 => "5 MHz",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(Bandwidth, Reserved);

/// Constellation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Constellation {
    /// QPSK.
    Qpsk,
    /// 16-QAM.
    Qam16,
    /// 64-QAM.
    Qam64,
    /// Unspecified / reserved value.
    Reserved(u8),
}

impl Constellation {
    /// Human-readable spec label (ETSI EN 300 468 §6.2.13.4 Table 52).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Qpsk => "QPSK",
            Self::Qam16 => "16-QAM",
            Self::Qam64 => "64-QAM",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(Constellation, Reserved);

/// Hierarchy mode — combines native/in-depth interleaver and α.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Hierarchy {
    /// Non-hierarchical + native.
    NonHierarchicalNative,
    /// α=1 + native.
    Alpha1Native,
    /// α=2 + native.
    Alpha2Native,
    /// α=4 + native.
    Alpha4Native,
    /// Non-hierarchical + in-depth.
    NonHierarchicalInDepth,
    /// α=1 + in-depth.
    Alpha1InDepth,
    /// α=2 + in-depth.
    Alpha2InDepth,
    /// α=4 + in-depth.
    Alpha4InDepth,
    /// Unspecified / reserved value.
    Reserved(u8),
}

impl Hierarchy {
    /// Human-readable spec label (ETSI EN 300 468 §6.2.13.4 Table 52).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::NonHierarchicalNative => "non-hierarchical, native interleaver",
            Self::Alpha1Native => "α=1, native interleaver",
            Self::Alpha2Native => "α=2, native interleaver",
            Self::Alpha4Native => "α=4, native interleaver",
            Self::NonHierarchicalInDepth => "non-hierarchical, in-depth interleaver",
            Self::Alpha1InDepth => "α=1, in-depth interleaver",
            Self::Alpha2InDepth => "α=2, in-depth interleaver",
            Self::Alpha4InDepth => "α=4, in-depth interleaver",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(Hierarchy, Reserved);

/// Convolutional code rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CodeRate {
    /// 1/2.
    Rate1_2,
    /// 2/3.
    Rate2_3,
    /// 3/4.
    Rate3_4,
    /// 5/6.
    Rate5_6,
    /// 7/8.
    Rate7_8,
    /// Unspecified / reserved value.
    Reserved(u8),
}

impl CodeRate {
    /// Human-readable spec label (ETSI EN 300 468 §6.2.13.4 Table 52).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Rate1_2 => "1/2",
            Self::Rate2_3 => "2/3",
            Self::Rate3_4 => "3/4",
            Self::Rate5_6 => "5/6",
            Self::Rate7_8 => "7/8",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(CodeRate, Reserved);

/// Guard interval fraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum GuardInterval {
    /// 1/32.
    G1_32,
    /// 1/16.
    G1_16,
    /// 1/8.
    G1_8,
    /// 1/4.
    G1_4,
}

impl GuardInterval {
    /// Human-readable spec label (ETSI EN 300 468 §6.2.13.4 Table 52).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::G1_32 => "1/32",
            Self::G1_16 => "1/16",
            Self::G1_8 => "1/8",
            Self::G1_4 => "1/4",
        }
    }
}
broadcast_core::impl_spec_display!(GuardInterval);

/// Transmission mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum TransmissionMode {
    /// 2k mode.
    Mode2k,
    /// 8k mode.
    Mode8k,
    /// 4k mode.
    Mode4k,
    /// Unspecified / reserved value.
    Reserved(u8),
}

impl TransmissionMode {
    /// Human-readable spec label (ETSI EN 300 468 §6.2.13.4 Table 52).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Mode2k => "2k mode",
            Self::Mode8k => "8k mode",
            Self::Mode4k => "4k mode",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(TransmissionMode, Reserved);

/// Terrestrial Delivery System Descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TerrestrialDeliverySystemDescriptor {
    /// Centre frequency in units of 10 Hz.
    pub centre_frequency_10hz: u32,
    /// Channel bandwidth.
    pub bandwidth: Bandwidth,
    /// Spec `priority` bit (EN 300 468 Table 46): `false` = HP (high priority), `true` = LP (low priority).
    pub priority: bool,
    /// Time slicing used (spec field polarity: 0 = used → store as bool "used").
    pub time_slicing_used: bool,
    /// MPE-FEC used (spec field polarity: 0 = used → store as bool "used").
    pub mpe_fec_used: bool,
    /// Constellation.
    pub constellation: Constellation,
    /// Hierarchy mode.
    pub hierarchy: Hierarchy,
    /// High-priority stream FEC code rate.
    pub code_rate_hp: CodeRate,
    /// Low-priority stream FEC code rate (ignored for non-hierarchical).
    pub code_rate_lp: CodeRate,
    /// Guard interval fraction.
    pub guard_interval: GuardInterval,
    /// Transmission mode (FFT size).
    pub transmission_mode: TransmissionMode,
    /// Set when alternative frequencies listed in a frequency_list_descriptor.
    pub other_frequency_flag: bool,
    /// `reserved_future_use(2)` after `MPE-FEC_indicator` (2 bits). Captured on
    /// parse, re-emitted verbatim; `Default` is
    /// [`RESERVED_FUTURE_USE_2_DEFAULT`] (`0b11`).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_future_use_2: ReservedOnes<RESERVED_FU_AFTER_MPE_FEC_INDICATOR_BITS>,
    /// Trailing `reserved_future_use(32)` (descriptor bytes 10-13). Captured on
    /// parse, re-emitted verbatim; `Default` is
    /// [`RESERVED_FUTURE_USE_32_DEFAULT`] (`0xFFFF_FFFF`).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_future_use_32: ReservedOnes<RESERVED_FU_TRAILING_BITS>,
}

impl Default for TerrestrialDeliverySystemDescriptor {
    /// Zero/first-variant field values with the spec-default reserved bits.
    fn default() -> Self {
        Self {
            centre_frequency_10hz: 0,
            bandwidth: Bandwidth::Mhz8,
            priority: false,
            time_slicing_used: false,
            mpe_fec_used: false,
            constellation: Constellation::Qpsk,
            hierarchy: Hierarchy::NonHierarchicalNative,
            code_rate_hp: CodeRate::Rate1_2,
            code_rate_lp: CodeRate::Rate1_2,
            guard_interval: GuardInterval::G1_32,
            transmission_mode: TransmissionMode::Mode2k,
            other_frequency_flag: false,
            reserved_future_use_2: RESERVED_FUTURE_USE_2_DEFAULT,
            reserved_future_use_32: RESERVED_FUTURE_USE_32_DEFAULT,
        }
    }
}

impl TerrestrialDeliverySystemDescriptor {
    /// Centre frequency in Hz. The `centre_frequency_10hz` field stores units of
    /// 10 Hz (EN 300 468 §6.2.13.4), so this conversion is exact.
    #[must_use]
    pub fn centre_frequency_hz(&self) -> u64 {
        u64::from(self.centre_frequency_10hz) * CENTRE_FREQUENCY_UNIT_HZ
    }

    /// Set the centre frequency from Hz, encoding to the field's 10 Hz
    /// resolution (finer precision is truncated).
    ///
    /// # Errors
    /// [`ValueOutOfRange`](crate::Error::ValueOutOfRange) if the value
    /// exceeds the 32-bit (×10 Hz) field.
    pub fn set_centre_frequency_hz(&mut self, hz: u64) -> crate::Result<()> {
        let units = hz / CENTRE_FREQUENCY_UNIT_HZ;
        if units > u64::from(u32::MAX) {
            return Err(crate::Error::ValueOutOfRange {
                field: "TerrestrialDeliverySystemDescriptor::centre_frequency",
                reason: "frequency exceeds the 32-bit (10 Hz) field",
            });
        }
        self.centre_frequency_10hz = units as u32;
        Ok(())
    }
}

fn parse_bandwidth(raw: u8) -> Bandwidth {
    match raw {
        0 => Bandwidth::Mhz8,
        1 => Bandwidth::Mhz7,
        2 => Bandwidth::Mhz6,
        3 => Bandwidth::Mhz5,
        other => Bandwidth::Reserved(other),
    }
}

fn parse_constellation(raw: u8) -> Constellation {
    match raw {
        0 => Constellation::Qpsk,
        1 => Constellation::Qam16,
        2 => Constellation::Qam64,
        other => Constellation::Reserved(other),
    }
}

fn parse_hierarchy(raw: u8) -> Hierarchy {
    match raw {
        0 => Hierarchy::NonHierarchicalNative,
        1 => Hierarchy::Alpha1Native,
        2 => Hierarchy::Alpha2Native,
        3 => Hierarchy::Alpha4Native,
        4 => Hierarchy::NonHierarchicalInDepth,
        5 => Hierarchy::Alpha1InDepth,
        6 => Hierarchy::Alpha2InDepth,
        7 => Hierarchy::Alpha4InDepth,
        other => Hierarchy::Reserved(other),
    }
}

fn parse_code_rate(raw: u8) -> CodeRate {
    match raw {
        0 => CodeRate::Rate1_2,
        1 => CodeRate::Rate2_3,
        2 => CodeRate::Rate3_4,
        3 => CodeRate::Rate5_6,
        4 => CodeRate::Rate7_8,
        other => CodeRate::Reserved(other),
    }
}

fn parse_guard_interval(raw: u8) -> GuardInterval {
    match raw {
        0 => GuardInterval::G1_32,
        1 => GuardInterval::G1_16,
        2 => GuardInterval::G1_8,
        3 => GuardInterval::G1_4,
        _ => GuardInterval::G1_32,
    }
}

fn parse_transmission_mode(raw: u8) -> TransmissionMode {
    match raw {
        0 => TransmissionMode::Mode2k,
        1 => TransmissionMode::Mode8k,
        2 => TransmissionMode::Mode4k,
        other => TransmissionMode::Reserved(other),
    }
}

/// Sub-byte `Reserved(v)` payloads carry a raw byte; mask to the field width
/// before shifting or the value bleeds into the neighbouring field (r03-W2).
/// 3-bit fields: `bandwidth`, `hierarchy`, `code_rate_hp`/`code_rate_lp`.
const FIELD3_MASK: u8 = 0b111;
/// 2-bit fields: `constellation`, `guard_interval`, `transmission_mode`.
const FIELD2_MASK: u8 = 0b11;

fn serialize_bandwidth(bw: Bandwidth) -> Result<u8> {
    Ok(match bw {
        Bandwidth::Mhz8 => 0,
        Bandwidth::Mhz7 => 1,
        Bandwidth::Mhz6 => 2,
        Bandwidth::Mhz5 => 3,
        Bandwidth::Reserved(v) => broadcast_core::len::fit_mask(v, FIELD3_MASK, "bandwidth")?,
    })
}

fn serialize_constellation(c: Constellation) -> Result<u8> {
    Ok(match c {
        Constellation::Qpsk => 0,
        Constellation::Qam16 => 1,
        Constellation::Qam64 => 2,
        Constellation::Reserved(v) => {
            broadcast_core::len::fit_mask(v, FIELD2_MASK, "constellation")?
        }
    })
}

fn serialize_hierarchy(h: Hierarchy) -> Result<u8> {
    Ok(match h {
        Hierarchy::NonHierarchicalNative => 0,
        Hierarchy::Alpha1Native => 1,
        Hierarchy::Alpha2Native => 2,
        Hierarchy::Alpha4Native => 3,
        Hierarchy::NonHierarchicalInDepth => 4,
        Hierarchy::Alpha1InDepth => 5,
        Hierarchy::Alpha2InDepth => 6,
        Hierarchy::Alpha4InDepth => 7,
        Hierarchy::Reserved(v) => broadcast_core::len::fit_mask(v, FIELD3_MASK, "hierarchy")?,
    })
}

fn serialize_code_rate(cr: CodeRate) -> Result<u8> {
    Ok(match cr {
        CodeRate::Rate1_2 => 0,
        CodeRate::Rate2_3 => 1,
        CodeRate::Rate3_4 => 2,
        CodeRate::Rate5_6 => 3,
        CodeRate::Rate7_8 => 4,
        CodeRate::Reserved(v) => broadcast_core::len::fit_mask(v, FIELD3_MASK, "code_rate")?,
    })
}

fn serialize_guard_interval(gi: GuardInterval) -> u8 {
    match gi {
        GuardInterval::G1_32 => 0,
        GuardInterval::G1_16 => 1,
        GuardInterval::G1_8 => 2,
        GuardInterval::G1_4 => 3,
    }
}

fn serialize_transmission_mode(tm: TransmissionMode) -> Result<u8> {
    Ok(match tm {
        TransmissionMode::Mode2k => 0,
        TransmissionMode::Mode8k => 1,
        TransmissionMode::Mode4k => 2,
        TransmissionMode::Reserved(v) => {
            broadcast_core::len::fit_mask(v, FIELD2_MASK, "transmission_mode")?
        }
    })
}

impl<'a> Parse<'a> for TerrestrialDeliverySystemDescriptor {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "TerrestrialDeliverySystemDescriptor",
            "unexpected tag for terrestrial_delivery_system_descriptor",
        )?;
        if body.len() != BODY_LEN as usize {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "body length must equal 11",
            });
        }

        let centre_frequency_10hz = crate::wire::be_u32(body, 0, "terrestrial_delivery_system")?;

        let byte4 = body[BANDWIDTH_BYTE_OFFSET];
        let bw_raw = (byte4 & BW_MASK) >> BW_SHIFT;
        let priority = (byte4 & PRIORITY_MASK) != 0;
        let time_slicing_used = (byte4 & TIME_SLICING_MASK) == 0;
        let mpe_fec_used = (byte4 & MPE_FEC_MASK) == 0;
        let reserved_future_use_2 = ReservedOnes::from_bits(u64::from(byte4 & RESERVED_FU_MASK));

        let byte5 = body[CONSTELLATION_BYTE_OFFSET];
        let constellation_raw = (byte5 & CONSTELLATION_MASK) >> CONSTELLATION_SHIFT;
        let hierarchy_raw = (byte5 & HIERARCHY_MASK) >> HIERARCHY_SHIFT;
        let code_rate_hp_raw = byte5 & CODE_RATE_HP_MASK;

        let byte6 = body[GUARD_INTERVAL_BYTE_OFFSET];
        let code_rate_lp_raw = (byte6 & CODE_RATE_LP_MASK) >> CODE_RATE_LP_SHIFT;
        let guard_interval_raw = (byte6 & GUARD_INTERVAL_MASK) >> GUARD_INTERVAL_SHIFT;
        let transmission_mode_raw = (byte6 & TRANSMISSION_MODE_MASK) >> TRANSMISSION_MODE_SHIFT;
        let other_frequency_flag = (byte6 & OTHER_FREQ_FLAG_MASK) != 0;

        let reserved_future_use_32 = ReservedOnes::from_bits(u64::from(crate::wire::be_u32(
            body,
            RESERVED_FU_32_OFFSET,
            "terrestrial_delivery_system",
        )?));

        Ok(Self {
            centre_frequency_10hz,
            bandwidth: parse_bandwidth(bw_raw),
            priority,
            time_slicing_used,
            mpe_fec_used,
            constellation: parse_constellation(constellation_raw),
            hierarchy: parse_hierarchy(hierarchy_raw),
            code_rate_hp: parse_code_rate(code_rate_hp_raw),
            code_rate_lp: parse_code_rate(code_rate_lp_raw),
            guard_interval: parse_guard_interval(guard_interval_raw),
            transmission_mode: parse_transmission_mode(transmission_mode_raw),
            other_frequency_flag,
            reserved_future_use_2,
            reserved_future_use_32,
        })
    }
}

impl Serialize for TerrestrialDeliverySystemDescriptor {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + BODY_LEN as usize
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "TerrestrialDeliverySystemDescriptor")?;
        buf[0] = TAG;
        buf[1] = BODY_LEN;

        buf[2..6].copy_from_slice(&self.centre_frequency_10hz.to_be_bytes());

        let byte6 = (serialize_bandwidth(self.bandwidth)? << BW_SHIFT)
            | if self.priority { PRIORITY_MASK } else { 0 }
            | if !self.time_slicing_used {
                TIME_SLICING_MASK
            } else {
                0
            }
            | if !self.mpe_fec_used { MPE_FEC_MASK } else { 0 }
            | (self.reserved_future_use_2.get() as u8);
        buf[HEADER_LEN + BANDWIDTH_BYTE_OFFSET] = byte6;

        let byte7 = (serialize_constellation(self.constellation)? << CONSTELLATION_SHIFT)
            | (serialize_hierarchy(self.hierarchy)? << HIERARCHY_SHIFT)
            | serialize_code_rate(self.code_rate_hp)?;
        buf[HEADER_LEN + CONSTELLATION_BYTE_OFFSET] = byte7;

        let byte8 = (serialize_code_rate(self.code_rate_lp)? << CODE_RATE_LP_SHIFT)
            | (serialize_guard_interval(self.guard_interval) << GUARD_INTERVAL_SHIFT)
            | (serialize_transmission_mode(self.transmission_mode)? << TRANSMISSION_MODE_SHIFT)
            | if self.other_frequency_flag {
                OTHER_FREQ_FLAG_MASK
            } else {
                0
            };
        buf[HEADER_LEN + GUARD_INTERVAL_BYTE_OFFSET] = byte8;

        buf[9..13].copy_from_slice(&(self.reserved_future_use_32.get() as u32).to_be_bytes());

        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for TerrestrialDeliverySystemDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "TERRESTRIAL_DELIVERY_SYSTEM";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_extracts_centre_frequency_10hz() {
        let raw = [
            TAG, BODY_LEN, 0x04, 0xA8, 0x58, 0xF0, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF,
        ];
        let d = TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.centre_frequency_10hz, 0x04A858F0);
    }

    #[test]
    fn parse_extracts_bandwidth_8mhz() {
        let raw = [
            TAG, BODY_LEN, 0x04, 0xA8, 0x58, 0xF0, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF,
        ];
        let d = TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.bandwidth, Bandwidth::Mhz8);
    }

    #[test]
    fn parse_extracts_bandwidth_7mhz() {
        let raw = [
            TAG,
            BODY_LEN,
            0x04,
            0xA8,
            0x58,
            0xF0,
            (0b001 << BW_SHIFT),
            0x00,
            0x00,
            0x00,
            0xFF,
            0xFF,
            0xFF,
            0xFF,
        ];
        let d = TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.bandwidth, Bandwidth::Mhz7);
    }

    #[test]
    fn parse_extracts_constellation_qam64() {
        let raw = [
            TAG,
            BODY_LEN,
            0x04,
            0xA8,
            0x58,
            0xF0,
            0x00,
            (0b10 << CONSTELLATION_SHIFT),
            0x00,
            0xFF,
            0xFF,
            0xFF,
            0xFF,
        ];
        let d = TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.constellation, Constellation::Qam64);
    }

    #[test]
    fn parse_extracts_code_rate_hp_and_lp() {
        let raw = [
            TAG,
            BODY_LEN,
            0x04,
            0xA8,
            0x58,
            0xF0,
            0x00,
            0b10 << CONSTELLATION_SHIFT,
            0b100 << CODE_RATE_LP_SHIFT,
            0xFF,
            0xFF,
            0xFF,
            0xFF,
        ];
        let d = TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.code_rate_hp, CodeRate::Rate1_2);
        assert_eq!(d.code_rate_lp, CodeRate::Rate7_8);
    }

    #[test]
    fn parse_extracts_guard_interval_1_4() {
        let raw = [
            TAG,
            BODY_LEN,
            0x04,
            0xA8,
            0x58,
            0xF0,
            0x00,
            0x00,
            0b11 << GUARD_INTERVAL_SHIFT,
            0xFF,
            0xFF,
            0xFF,
            0xFF,
        ];
        let d = TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.guard_interval, GuardInterval::G1_4);
    }

    #[test]
    fn parse_extracts_transmission_mode_8k() {
        let raw = [
            TAG,
            BODY_LEN,
            0x04,
            0xA8,
            0x58,
            0xF0,
            0x00,
            0x00,
            0b01 << TRANSMISSION_MODE_SHIFT,
            0xFF,
            0xFF,
            0xFF,
            0xFF,
        ];
        let d = TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.transmission_mode, TransmissionMode::Mode8k);
    }

    #[test]
    fn parse_extracts_other_frequency_flag() {
        let raw = [
            TAG,
            BODY_LEN,
            0x04,
            0xA8,
            0x58,
            0xF0,
            0x00,
            0x00,
            OTHER_FREQ_FLAG_MASK,
            0xFF,
            0xFF,
            0xFF,
            0xFF,
        ];
        let d = TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap();
        assert!(d.other_frequency_flag);
    }

    #[test]
    fn parse_preserves_reserved_bandwidth_in_reserve_variant() {
        let raw = [
            TAG,
            BODY_LEN,
            0x04,
            0xA8,
            0x58,
            0xF0,
            (0b111 << BW_SHIFT),
            0x00,
            0x00,
            0x00,
            0xFF,
            0xFF,
            0xFF,
            0xFF,
        ];
        let d = TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap();
        assert_eq!(d.bandwidth, Bandwidth::Reserved(0b111));
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let raw = [
            0x5B, BODY_LEN, 0x04, 0xA8, 0x58, 0xF0, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF,
        ];
        assert!(matches!(
            TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap_err(),
            Error::InvalidDescriptor { tag: 0x5B, .. }
        ));
    }

    #[test]
    fn parse_rejects_wrong_length() {
        let raw = [
            TAG, 12, 0x04, 0xA8, 0x58, 0xF0, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF,
        ];
        assert!(matches!(
            TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
    }

    #[test]
    fn serialize_round_trip_full_set() {
        let d = TerrestrialDeliverySystemDescriptor {
            centre_frequency_10hz: 0x04A858F0,
            bandwidth: Bandwidth::Mhz8,
            priority: true,
            time_slicing_used: false,
            mpe_fec_used: true,
            constellation: Constellation::Qam64,
            hierarchy: Hierarchy::Alpha2Native,
            code_rate_hp: CodeRate::Rate3_4,
            code_rate_lp: CodeRate::Rate7_8,
            guard_interval: GuardInterval::G1_4,
            transmission_mode: TransmissionMode::Mode8k,
            other_frequency_flag: true,
            ..Default::default()
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let parsed = TerrestrialDeliverySystemDescriptor::parse(&buf).unwrap();
        assert_eq!(parsed, d);
    }

    #[test]
    fn wide_reserved_payloads_are_rejected_not_masked() {
        // Every `Reserved(v)` stores a raw `u8`, but each wire field is 2-3
        // bits. A user-constructed wide payload (only reachable via
        // `Reserved`, since `from_u8` extracts the masked field) used to be
        // masked silently (r03-W2); it is now a typed FieldOverflow (#1129
        // class), so it can neither bleed into a neighbour nor be lost.
        let base = TerrestrialDeliverySystemDescriptor {
            priority: false,
            time_slicing_used: true,
            mpe_fec_used: true,
            guard_interval: GuardInterval::G1_32,
            other_frequency_flag: false,
            ..Default::default()
        };
        let wide = [
            TerrestrialDeliverySystemDescriptor {
                bandwidth: Bandwidth::Reserved(0xFE),
                ..base
            },
            TerrestrialDeliverySystemDescriptor {
                constellation: Constellation::Reserved(0xFC),
                ..base
            },
            TerrestrialDeliverySystemDescriptor {
                hierarchy: Hierarchy::Reserved(0xFE),
                ..base
            },
            TerrestrialDeliverySystemDescriptor {
                code_rate_hp: CodeRate::Reserved(0xFE),
                ..base
            },
            TerrestrialDeliverySystemDescriptor {
                code_rate_lp: CodeRate::Reserved(0xFE),
                ..base
            },
            TerrestrialDeliverySystemDescriptor {
                transmission_mode: TransmissionMode::Reserved(0xFE),
                ..base
            },
        ];
        for d in &wide {
            let mut buf = vec![0u8; d.serialized_len()];
            assert!(
                matches!(d.serialize_into(&mut buf), Err(Error::FieldOverflow(_))),
                "{d:?}"
            );
        }
        // In-range reserved payloads stay inside their own field.
        let ok = TerrestrialDeliverySystemDescriptor {
            bandwidth: Bandwidth::Reserved(0b110),
            code_rate_hp: CodeRate::Reserved(0b110),
            code_rate_lp: CodeRate::Reserved(0b110),
            ..base
        };
        let mut buf = vec![0u8; ok.serialized_len()];
        ok.serialize_into(&mut buf).unwrap();
        let parsed = TerrestrialDeliverySystemDescriptor::parse(&buf).unwrap();
        assert_eq!(parsed.bandwidth, Bandwidth::Reserved(0b110));
        assert_eq!(parsed.code_rate_hp, CodeRate::Reserved(0b110));
        assert_eq!(parsed.code_rate_lp, CodeRate::Reserved(0b110));
        assert!(parsed.time_slicing_used && parsed.mpe_fec_used);
    }

    /// `reserved_future_use(2)` (every value) and `reserved_future_use(32)`
    /// (zeros, ones, mixed) re-serialize byte-identically; real senders write
    /// non-ones here, the spec value is all ones.
    #[test]
    fn reserved_preserved() {
        for r2 in 0u8..=3 {
            for r32 in [0u32, 0xFFFF_FFFF, 0xA5A5_5A5A, 1, 0x8000_0000] {
                let b = r32.to_be_bytes();
                let raw = [
                    TAG,
                    BODY_LEN,
                    0x04,
                    0xA8,
                    0x58,
                    0xF0,
                    0x20 | r2,
                    0x4B,
                    0x42,
                    b[0],
                    b[1],
                    b[2],
                    b[3],
                ];
                let d = TerrestrialDeliverySystemDescriptor::parse(&raw).unwrap();
                assert_eq!(
                    d.reserved_future_use_2,
                    ReservedOnes::from_bits(u64::from(r2))
                );
                assert_eq!(
                    d.reserved_future_use_32,
                    ReservedOnes::from_bits(u64::from(r32))
                );
                let mut buf = vec![0u8; d.serialized_len()];
                d.serialize_into(&mut buf).unwrap();
                assert_eq!(buf, raw, "r2 {r2} r32 {r32:#x}");
            }
        }
    }

    /// `Default` serializes the spec values: `11` and `0xFFFFFFFF`.
    #[test]
    fn default_reserved_is_spec_value() {
        let d = TerrestrialDeliverySystemDescriptor::default();
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        // byte 6: bandwidth 0, priority 0, time_slicing "not used"=0 -> flag
        // stored as 1 (used=false), mpe_fec likewise, rfu=11.
        assert_eq!(buf[6] & 0b11, 0b11);
        assert_eq!(&buf[9..13], &[0xFF; 4]);
    }

    /// Each reserved field is width-limited by its type, so a wider value is
    /// unrepresentable and cannot spill into the adjacent flag bits.
    #[test]
    fn reserved_fields_cannot_hold_more_than_their_width() {
        let d = TerrestrialDeliverySystemDescriptor {
            reserved_future_use_2: ReservedOnes::from_bits(0xFF),
            reserved_future_use_32: ReservedOnes::from_bits(u64::MAX),
            ..TerrestrialDeliverySystemDescriptor::default()
        };
        assert_eq!(d.reserved_future_use_2.get(), 0x03);
        assert_eq!(d.reserved_future_use_32.get(), 0xFFFF_FFFF);
    }

    #[test]
    fn set_centre_frequency_hz_accepts_the_32_bit_maximum() {
        let mut d = TerrestrialDeliverySystemDescriptor::default();
        let max_hz = u64::from(u32::MAX) * 10;
        d.set_centre_frequency_hz(max_hz).unwrap();
        assert_eq!(d.centre_frequency_10hz, u32::MAX);
        assert_eq!(d.centre_frequency_hz(), max_hz);

        let over = (u64::from(u32::MAX) + 1) * 10;
        assert!(matches!(
            d.set_centre_frequency_hz(over),
            Err(Error::ValueOutOfRange { .. })
        ));
        assert_eq!(d.centre_frequency_10hz, u32::MAX);
    }
}
