//! `dsi_sf_multiplier` (ETSI TS 103 190-1 Table E.5d; TS 103 190-2
//! §E.11.2 Table E.15).
//!
//! `private/specs-md/etsi_ts_103_190_1_v01.04.01_ac4_part1.md` Table E.5d.

/// `dsi_sf_multiplier` is a 2-bit field: four values (§E.11.1).
const SF_MULTIPLIER_VALUES: u8 = 4;
/// `dsi_sf_multiplier` (2-bit, TS 103 190-1 Table E.5d) — the substream's
/// `sf_multiplier` (`b_sf_multiplier == 0` gives 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ac4DsiSfMultiplier {
    /// `00`: ×1 (48 kHz base).
    X1,
    /// `01`: ×2 (96 kHz).
    X2,
    /// `10`: ×4 (192 kHz).
    X4,
    /// `11`: reserved.
    Reserved,
}

impl Ac4DsiSfMultiplier {
    /// The raw 2-bit code.
    #[must_use]
    pub fn raw(&self) -> u8 {
        match self {
            Self::X1 => 0,
            Self::X2 => 1,
            Self::X4 => 2,
            Self::Reserved => 3,
        }
    }

    /// From the raw 2-bit code.
    #[must_use]
    pub fn from_raw(raw: u8) -> Self {
        match raw % SF_MULTIPLIER_VALUES {
            0 => Self::X1,
            1 => Self::X2,
            2 => Self::X4,
            _ => Self::Reserved,
        }
    }

    /// Spec label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::X1 => "x1",
            Self::X2 => "x2",
            Self::X4 => "x4",
            Self::Reserved => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(Ac4DsiSfMultiplier);

/// `dsi_sf_multiplier` of §E.11.1 from the TOC's `b_sf_multiplier` and
/// `sf_multiplier` (Table E.5d): `b_sf_multiplier == 0` → 0 (`X1`); else the
/// TOC's `sf_multiplier` + 1 (0 → ×2, 1 → ×4).
#[must_use]
pub const fn dsi_sf_multiplier(sf_multiplier: Option<u8>) -> Ac4DsiSfMultiplier {
    match sf_multiplier {
        None => Ac4DsiSfMultiplier::X1,
        Some(0) => Ac4DsiSfMultiplier::X2,
        Some(_) => Ac4DsiSfMultiplier::X4,
    }
}
