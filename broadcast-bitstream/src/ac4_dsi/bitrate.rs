//! `ac4_bitrate_dsi()` (ETSI TS 103 190-2 V1.3.1 §E.7) and the bit reader /
//! writer the `ac4_dsi_v1()` parser and serializer share.
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-annex-e-ac4-dsi-v1.md`
//! §E.7.1.

use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::bits::{BitBuf, BitReader};
use broadcast_core::error::InvalidValue;

/// `bit_rate_mode` values of Table E.8.
const BIT_RATE_MODE_BITS: u32 = 2;
/// `bit_rate` and `bit_rate_precision` are 32-bit fields.
const BIT_RATE_BITS: u32 = 32;

/// `bit_rate_mode` (Table E.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ac4BitRateMode {
    /// `0`: bit-rate mode not specified.
    NotSpecified,
    /// `1`: constant bit rate (every `ac4_toc()` of the samples has
    /// `wait_frames == 0`, or no `wait_frames`).
    Constant,
    /// `2`: average bit rate (`1 <= wait_frames <= 6`).
    Average,
    /// `3`: variable bit rate (any other `wait_frames`, e.g. 7).
    Variable,
}

impl Ac4BitRateMode {
    /// The raw 2-bit value.
    #[must_use]
    pub fn raw(&self) -> u8 {
        match self {
            Self::NotSpecified => 0,
            Self::Constant => 1,
            Self::Average => 2,
            Self::Variable => 3,
        }
    }

    /// The value named by a 2-bit `bit_rate_mode`.
    #[must_use]
    pub fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::NotSpecified,
            1 => Self::Constant,
            2 => Self::Average,
            _ => Self::Variable,
        }
    }

    /// Spec label (Table E.8).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::NotSpecified => "bit-rate mode not specified",
            Self::Constant => "constant bit rate",
            Self::Average => "average bit rate",
            Self::Variable => "variable bit rate",
        }
    }
}

broadcast_core::impl_spec_display!(Ac4BitRateMode);

/// The `bit_rate_mode` Table E.7 sets from `wait_frames` of the samples:
/// `wait_frames == 0` (or none) → 1; `1..=6` → 2; anything else (7, the VBR
/// code of Table 81 — "stream is VBR; no statement on wait frames") → 3.
#[must_use]
pub const fn bit_rate_mode_from_wait_frames(wait_frames: Option<u8>) -> Ac4BitRateMode {
    match wait_frames {
        None | Some(0) => Ac4BitRateMode::Constant,
        Some(1..=6) => Ac4BitRateMode::Average,
        Some(_) => Ac4BitRateMode::Variable,
    }
}

/// `ac4_bitrate_dsi()` (§E.7.1): a bit-rate statement (Table E.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4BitrateDsi {
    pub(super) mode: Ac4BitRateMode,
    pub(super) bit_rate: u32,
    pub(super) bit_rate_precision: u32,
}

impl Ac4BitrateDsi {
    /// A bit-rate statement whose bit rate and precision are unknown (§E.7.1
    /// Table E.7: `bit_rate` 0 means unknown, `bit_rate_precision`
    /// `0xFFFFFFFF` means unknown), with the mode Table E.7 names for
    /// `wait_frames`.
    #[must_use]
    pub const fn unknown(wait_frames: Option<u8>) -> Self {
        Self {
            mode: bit_rate_mode_from_wait_frames(wait_frames),
            bit_rate: super::UNKNOWN_BITRATE,
            bit_rate_precision: super::UNKNOWN_BITRATE_PRECISION,
        }
    }

    /// `bit_rate_mode` (Table E.8).
    #[must_use]
    pub fn mode(&self) -> Ac4BitRateMode {
        self.mode
    }

    /// `bit_rate` in bits per second; 0 means unknown.
    #[must_use]
    pub fn bit_rate(&self) -> u32 {
        self.bit_rate
    }

    /// `bit_rate_precision` in bits per second; `0xFFFFFFFF` means unknown.
    #[must_use]
    pub fn bit_rate_precision(&self) -> u32 {
        self.bit_rate_precision
    }

    pub(super) fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let mode = Ac4BitRateMode::from_raw(r.u8(BIT_RATE_MODE_BITS, "bit_rate_mode")?);
        let bit_rate = u32::try_from(r.bits(BIT_RATE_BITS, "bit_rate")?).map_err(|_| {
            Error::InvalidValue(InvalidValue::new("bit_rate", u64::MAX, "exceeds u32"))
        })?;
        let bit_rate_precision = u32::try_from(r.bits(BIT_RATE_BITS, "bit_rate_precision")?)
            .map_err(|_| {
                Error::InvalidValue(InvalidValue::new(
                    "bit_rate_precision",
                    u64::MAX,
                    "exceeds u32",
                ))
            })?;
        Ok(Self {
            mode,
            bit_rate,
            bit_rate_precision,
        })
    }

    pub(super) fn write(&self, w: &mut Writer) -> Result<()> {
        w.write_bits(
            u64::from(self.mode.raw()),
            BIT_RATE_MODE_BITS,
            "bit_rate_mode",
        )?;
        w.write_bits(u64::from(self.bit_rate), BIT_RATE_BITS, "bit_rate")?;
        w.write_bits(
            u64::from(self.bit_rate_precision),
            BIT_RATE_BITS,
            "bit_rate_precision",
        )?;
        Ok(())
    }
}

/// The `ac4_dsi_v1()` bit reader (MSB-first, byte-aligned at the same points
/// as `ac4_toc`).
pub(super) struct Reader<'a> {
    inner: BitReader<'a>,
}

impl<'a> Reader<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self {
            inner: BitReader::new(data),
        }
    }

    pub(super) fn bits(&mut self, n: u32, what: &'static str) -> Result<u64> {
        self.inner
            .read_bits(n, what)
            .map_err(|e| e.into_error::<Error>())
    }

    pub(super) fn u8(&mut self, n: u32, what: &'static str) -> Result<u8> {
        u8::try_from(self.bits(n, what)?)
            .map_err(|_| Error::InvalidValue(InvalidValue::new(what, u64::MAX, "exceeds u8")))
    }

    pub(super) fn u16(&mut self, n: u32, what: &'static str) -> Result<u16> {
        u16::try_from(self.bits(n, what)?)
            .map_err(|_| Error::InvalidValue(InvalidValue::new(what, u64::MAX, "exceeds u16")))
    }

    pub(super) fn flag(&mut self, what: &'static str) -> Result<bool> {
        self.inner
            .read_bool(what)
            .map_err(|e| e.into_error::<Error>())
    }

    pub(super) fn byte_align(&mut self) {
        self.inner.align_to_byte();
    }

    pub(super) fn bits_remaining(&self) -> usize {
        self.inner.bits_remaining()
    }

    pub(super) fn bits_read(&self) -> usize {
        self.inner.bits_read()
    }
}

/// The growable writer the serializer fills.
pub(super) struct Writer {
    inner: BitBuf,
}

impl Writer {
    pub(super) fn new() -> Self {
        Self {
            inner: BitBuf::new(),
        }
    }

    pub(super) fn write_bits(&mut self, value: u64, n: u32, what: &'static str) -> Result<()> {
        self.inner
            .write_bits(value, n, what)
            .map_err(|e| e.into_error::<Error>())
    }

    pub(super) fn write_bool(&mut self, value: bool, what: &'static str) -> Result<()> {
        self.inner
            .write_bool(value, what)
            .map_err(|e| e.into_error::<Error>())
    }

    pub(super) fn align(&mut self) {
        self.inner.align_to_byte();
    }

    pub(super) fn into_vec(self) -> Vec<u8> {
        self.inner.into_vec()
    }
}
