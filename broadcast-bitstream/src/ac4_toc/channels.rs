//! `channel_mode` (ETSI TS 103 190-2 V1.3.1 Table 56) — the variable-length
//! channel mode code of channel-coded substreams and the `ch_mode` value the
//! DSI derives from it.
//!
//! Table 56 also gives `ch_mode`, the numeric core-channel index (0..=15)
//! that pseudocode 25/26 (clause 6.3.3.1.27/6.3.3.1.28) compare.

use broadcast_core::impl_spec_display;

/// `channel_mode` raw VLC value (Table 56).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ChannelMode {
    /// `0b0` — Mono (ch_mode 0).
    Mono,
    /// `0b10` — Stereo (ch_mode 1).
    Stereo,
    /// `0b1100` — 3.0 (ch_mode 2).
    ThreeZero,
    /// `0b1101` — 5.0 (ch_mode 3).
    FiveZero,
    /// `0b1110` — 5.1 (ch_mode 4).
    FiveOne,
    /// `0b1111000` — 7.0 3/4/0 (ch_mode 5).
    SevenZero,
    /// `0b1111001` — 7.1 3/4/0.1 (ch_mode 6).
    SevenOne,
    /// `0b1111010` — 7.0 5/2/0 (ch_mode 7).
    SevenZeroWide,
    /// `0b1111011` — 7.1 5/2/0.1 (ch_mode 8).
    SevenOneWide,
    /// `0b1111100` — 7.0 3/2/2 (ch_mode 9).
    SevenZeroTop,
    /// `0b1111101` — 7.1 3/2/2.1 (ch_mode 10).
    SevenOneTop,
    /// `0b11111100` — 7.0.4 (ch_mode 11).
    SevenZeroFour,
    /// `0b11111101` — 7.1.4 (ch_mode 12).
    SevenOneFour,
    /// `0b111111100` — 9.0.4 (ch_mode 13).
    NineZeroFour,
    /// `0b111111101` — 9.1.4 (ch_mode 14).
    NineOneFour,
    /// `0b111111110` — 22.2 (ch_mode 15).
    TwentyTwoTwo,
    /// A `channel_mode` value the table marks reserved (ch_mode >= 16).
    Reserved(u16),
}

impl ChannelMode {
    const ALL: [Self; 16] = [
        Self::Mono,
        Self::Stereo,
        Self::ThreeZero,
        Self::FiveZero,
        Self::FiveOne,
        Self::SevenZero,
        Self::SevenOne,
        Self::SevenZeroWide,
        Self::SevenOneWide,
        Self::SevenZeroTop,
        Self::SevenOneTop,
        Self::SevenZeroFour,
        Self::SevenOneFour,
        Self::NineZeroFour,
        Self::NineOneFour,
        Self::TwentyTwoTwo,
    ];

    /// Classify a raw `channel_mode` value.
    #[must_use]
    pub fn from_raw(raw: u64) -> Self {
        match raw {
            0b0 => Self::Mono,
            0b10 => Self::Stereo,
            0b1100 => Self::ThreeZero,
            0b1101 => Self::FiveZero,
            0b1110 => Self::FiveOne,
            0b1111000 => Self::SevenZero,
            0b1111001 => Self::SevenOne,
            0b1111010 => Self::SevenZeroWide,
            0b1111011 => Self::SevenOneWide,
            0b1111100 => Self::SevenZeroTop,
            0b1111101 => Self::SevenOneTop,
            0b11111100 => Self::SevenZeroFour,
            0b11111101 => Self::SevenOneFour,
            0b111111100 => Self::NineZeroFour,
            0b111111101 => Self::NineOneFour,
            0b111111110 => Self::TwentyTwoTwo,
            other => Self::Reserved(u16::try_from(other).unwrap_or(u16::MAX)),
        }
    }

    /// The mode of a `ch_mode` index of Table 56, the inverse of [`Self::ch_mode`]; `None` for an
    /// index the table does not list.
    #[must_use]
    pub fn from_ch_mode(ch_mode: u8) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.ch_mode() == Some(ch_mode))
    }

    /// The reserved mode of a code, as [`Self::from_raw`] makes it.
    pub(super) fn reserved(code: u32) -> Self {
        Self::Reserved(u16::try_from(code).unwrap_or(u16::MAX))
    }

    /// Spec label (Table 56 "Channel mode" column).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Mono => "Mono",
            Self::Stereo => "Stereo",
            Self::ThreeZero => "3.0",
            Self::FiveZero => "5.0",
            Self::FiveOne => "5.1",
            Self::SevenZero => "7.0: 3/4/0",
            Self::SevenOne => "7.1: 3/4/0.1",
            Self::SevenZeroWide => "7.0: 5/2/0",
            Self::SevenOneWide => "7.1: 5/2/0.1",
            Self::SevenZeroTop => "7.0: 3/2/2",
            Self::SevenOneTop => "7.1: 3/2/2.1",
            Self::SevenZeroFour => "7.0.4",
            Self::SevenOneFour => "7.1.4",
            Self::NineZeroFour => "9.0.4",
            Self::NineOneFour => "9.1.4",
            Self::TwentyTwoTwo => "22.2",
            Self::Reserved(_) => "reserved",
        }
    }

    /// The `ch_mode` index of Table 56, `None` for a reserved mode.
    #[must_use]
    pub fn ch_mode(&self) -> Option<u8> {
        Some(match self {
            Self::Mono => 0,
            Self::Stereo => 1,
            Self::ThreeZero => 2,
            Self::FiveZero => 3,
            Self::FiveOne => 4,
            Self::SevenZero => 5,
            Self::SevenOne => 6,
            Self::SevenZeroWide => 7,
            Self::SevenOneWide => 8,
            Self::SevenZeroTop => 9,
            Self::SevenOneTop => 10,
            Self::SevenZeroFour => 11,
            Self::SevenOneFour => 12,
            Self::NineZeroFour => 13,
            Self::NineOneFour => 14,
            Self::TwentyTwoTwo => 15,
            Self::Reserved(_) => return None,
        })
    }

    /// Whether `ch_mode` is one of `[11, 12, 13, 14]` (the `pres_ch_mode`
    /// values `dsi_presentation_ch_mode` carries as-is for channel-coded).
    #[must_use]
    pub fn is_wide(&self) -> bool {
        matches!(
            self,
            Self::SevenZeroFour | Self::SevenOneFour | Self::NineZeroFour | Self::NineOneFour
        )
    }
}

impl_spec_display!(ChannelMode);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_mode_table_56() {
        assert_eq!(ChannelMode::from_raw(0b1110), ChannelMode::FiveOne);
        assert_eq!(ChannelMode::FiveOne.ch_mode(), Some(4));
        assert_eq!(ChannelMode::from_raw(0b111111110).ch_mode(), Some(15));
        assert_eq!(ChannelMode::Reserved(0x1FF).ch_mode(), None);
    }

    #[test]
    fn ch_mode_converts_back_for_every_mode_and_no_other_index() {
        for (index, mode) in ChannelMode::ALL.into_iter().enumerate() {
            let index = u8::try_from(index).unwrap();
            assert_eq!(mode.ch_mode(), Some(index));
            assert_eq!(ChannelMode::from_ch_mode(index), Some(mode));
        }
        assert_eq!(ChannelMode::from_ch_mode(16), None);
        assert_eq!(ChannelMode::from_ch_mode(u8::MAX), None);
    }
}
