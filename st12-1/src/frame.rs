//! The LTC codeword — SMPTE ST 12-1:2014 §9. See `private/specs-verified/smpte/st12-1/st12-1.md` for
//! the curated spec transcription this module implements field-for-field.

use broadcast_common::bcd::bcd_to_decimal;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::{Parse, Serialize};

use crate::error::{Error, Result};

/// Fold a tens/units BCD digit pair into a decimal value, rejecting a units
/// nibble above 9 (not a legal BCD digit, §9.2.1) — reuses
/// `broadcast_common::bcd`'s generic 2-nibble decoder. `tens` here is only
/// 2-3 bits wide on the wire (always `<= 7`, so always a legal digit); `units`
/// is the full 4-bit nibble the wire actually carries, `0x0..=0xF` (S12-W1,
/// #1117).
fn bcd_field(field: &'static str, tens: u8, units: u8) -> Result<u8> {
    bcd_to_decimal(
        u64::from(tens) << NIBBLE_SHIFT | u64::from(units),
        TIME_FIELD_BCD_NIBBLES,
    )
    .map(|v| v as u8)
    .ok_or(Error::InvalidBcdDigit { field, tens, units })
}

// ---------------------------------------------------------------------------
// Named constants (no magic numbers) — ST 12-1 §9.2/Tables 2-5
// ---------------------------------------------------------------------------

/// Length of the LTC codeword: 80 bits (§9.1) packed 8 bits/byte.
pub const FRAME_LEN: usize = 10;

/// Maximum hour value — "24-hour clock ... to 23 hours" (§5.2/§6.2/§7.2).
pub const MAX_HOURS: u8 = 23;
/// Maximum minute/second value — "... 59 minutes, and 59 seconds".
pub const MAX_MINUTES_SECONDS: u8 = 59;
/// Maximum frame value across all supported frame rates: 30-frame counting
/// (drop or non-drop, §5.2.1/§5.2.2) numbers frames `00` through `29`, the
/// widest of the three per-rate bounds (25-frame: `00`-`24` per §6.2;
/// 24-frame: `00`-`23` per §7.2). The 80-bit codeword carries no
/// self-describing frame-rate field, so this crate validates against the
/// widest bound and leaves the tighter per-rate bound to a caller that knows
/// its stream's frame rate (see `private/specs-verified/smpte/st12-1/st12-1.md` §8.2).
pub const MAX_FRAMES: u8 = 29;
/// Maximum value of one 4-bit binary group ("user bits") nibble (§8.1/Table 4).
pub const MAX_BINARY_GROUP: u8 = 0x0F;

// Byte offsets of the codeword fields within the 10-byte frame.
const FRAME_UNITS_OFFSET: usize = 0;
const FRAME_TENS_OFFSET: usize = 1;
const SECONDS_UNITS_OFFSET: usize = 2;
const SECONDS_TENS_OFFSET: usize = 3;
const MINUTES_UNITS_OFFSET: usize = 4;
const MINUTES_TENS_OFFSET: usize = 5;
const HOURS_UNITS_OFFSET: usize = 6;
const HOURS_TENS_OFFSET: usize = 7;
const SYNC_WORD_OFFSET: usize = 8;

/// Number of binary groups ("user bits") carried by one frame (§8.1/Table 4).
pub const BINARY_GROUPS: usize = 8;
// Zero-based indices of each binary group, in first..eighth order.
const BINARY_GROUP_1: usize = 0;
const BINARY_GROUP_2: usize = 1;
const BINARY_GROUP_3: usize = 2;
const BINARY_GROUP_4: usize = 3;
const BINARY_GROUP_5: usize = 4;
const BINARY_GROUP_6: usize = 5;
const BINARY_GROUP_7: usize = 6;
const BINARY_GROUP_8: usize = 7;

/// Decimal radix of each BCD digit.
const DECIMAL_RADIX: u8 = 10;
/// Number of BCD nibbles in a two-digit time field.
const TIME_FIELD_BCD_NIBBLES: u8 = 2;

/// Shift of the high nibble within a packed byte.
const NIBBLE_SHIFT: u32 = 4;
/// Mask of a full 4-bit BCD nibble.
const NIBBLE_MASK: u8 = (1 << NIBBLE_SHIFT) - 1;
/// Shift of the lower flag bit within its byte.
const LOWER_FLAG_SHIFT: u32 = 2;
/// Shift of the upper flag bit within its byte.
const UPPER_FLAG_SHIFT: u32 = 3;
/// Mask of the lower flag bit within its byte.
const LOWER_FLAG_MASK: u8 = 1 << LOWER_FLAG_SHIFT;
/// Mask of the upper flag bit within its byte.
const UPPER_FLAG_MASK: u8 = 1 << UPPER_FLAG_SHIFT;
/// Mask of a narrow (two-bit) tens field.
const NARROW_TENS_MASK: u8 = (1 << LOWER_FLAG_SHIFT) - 1;
/// Mask of a wide (three-bit) tens field.
const WIDE_TENS_MASK: u8 = (1 << UPPER_FLAG_SHIFT) - 1;

/// The fixed synchronization word (§9.2.5, Table 5), as the two bytes it
/// occupies under this crate's bit-to-byte packing (`private/specs-verified/smpte/st12-1/st12-1.md`'s "Byte
/// packing convention"): byte 8 holds bits 64-71, byte 9 holds bits 72-79.
/// This is the well-known LTC sync-word byte pair.
pub const SYNC_WORD: [u8; 2] = [0xFC, 0xBF];
/// Byte length of [`SYNC_WORD`].
const SYNC_WORD_LEN: usize = SYNC_WORD.len();

// ---------------------------------------------------------------------------
// FrameRate — ST 12-1 Table 3's three counting-mode columns
// ---------------------------------------------------------------------------

/// Which of ST 12-1 Table 3's three flag-bit-position columns applies.
///
/// The drop-frame flag (bit 10) and color-frame flag (bit 11) sit at fixed
/// bit positions regardless of frame rate, but the polarity-correction/BGF0/
/// BGF1/BGF2 bits move: 30-frame and 24-frame share one mapping, while
/// 25-frame swaps bit 27 and bit 59's meaning (see `private/specs-verified/smpte/st12-1/st12-1.md`'s
/// "Judgment call" note on Table 3). The 80-bit codeword itself carries no
/// self-describing frame-rate field, so the caller supplies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum FrameRate {
    /// 30-frame counting (NTSC-related, drop or non-drop, §5.2).
    Fps30,
    /// 25-frame counting (PAL-related, §6.2).
    Fps25,
    /// 24-frame counting (film-related, §7.2).
    Fps24,
}

impl FrameRate {
    /// The spec's own label for this counting mode (Table 3's column header).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Fps30 => "30-frame",
            Self::Fps25 => "25-frame",
            Self::Fps24 => "24-frame",
        }
    }
}

broadcast_core::impl_spec_display!(FrameRate);

impl FrameRate {
    /// The highest frame number this counting mode uses: `29` (30-frame,
    /// §5.2), `24` (25-frame, §6.2), `23` (24-frame, §7.2).
    #[must_use]
    pub fn max_frame(&self) -> u8 {
        match self {
            Self::Fps30 => MAX_FRAMES,
            Self::Fps25 => 24,
            Self::Fps24 => 23,
        }
    }
}

// ---------------------------------------------------------------------------
// BinaryGroupUsage — ST 12-1 Table 1
// ---------------------------------------------------------------------------

/// The meaning of the eight binary groups ("user bits"), per the three
/// binary group flag bits BGF2/BGF1/BGF0 (§8.3.3, Table 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum BinaryGroupUsage {
    /// `000` — time address reference unspecified, binary group content
    /// unspecified (§8.4.1).
    UnspecifiedUnspecified,
    /// `001` — time address reference unspecified, binary groups hold an
    /// eight-bit character set (§8.4.2).
    UnspecifiedEightBitCodes,
    /// `010` — time address referenced to clock time, binary group content
    /// unspecified (§8.4.3, §8.5).
    ClockTimeUnspecified,
    /// `011` — reserved for future definition by SMPTE (§8.4.4): "shall not
    /// be used".
    Reserved,
    /// `100` — time address reference unspecified, binary groups hold date
    /// and time zone data (§8.4.5).
    UnspecifiedDateTimeZone,
    /// `101` — time address reference unspecified, binary groups hold
    /// page/line multiplex data (§8.4.6).
    UnspecifiedPageLine,
    /// `110` — time address referenced to clock time, binary groups hold
    /// date and time zone data (§8.4.7, §8.5).
    ClockTimeDateTimeZone,
    /// `111` — time address referenced to clock time, binary groups hold
    /// page/line multiplex data (§8.4.8, §8.5).
    ClockTimePageLine,
}

impl BinaryGroupUsage {
    /// The spec's own compound label (Table 1's "Time address reference" /
    /// "Binary group" column pair).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::UnspecifiedUnspecified => "unspecified time address, unspecified binary group",
            Self::UnspecifiedEightBitCodes => "unspecified time address, 8-bit codes",
            Self::ClockTimeUnspecified => "clock time, unspecified binary group",
            Self::Reserved => "reserved time address, reserved binary group",
            Self::UnspecifiedDateTimeZone => "unspecified time address, date and time zone",
            Self::UnspecifiedPageLine => "unspecified time address, page/line",
            Self::ClockTimeDateTimeZone => "clock time, date and time zone",
            Self::ClockTimePageLine => "clock time, page/line",
        }
    }

    /// Look up the Table 1 row for a given BGF2/BGF1/BGF0 combination.
    #[must_use]
    pub fn from_flags(bgf2: bool, bgf1: bool, bgf0: bool) -> Self {
        match (bgf2, bgf1, bgf0) {
            (false, false, false) => Self::UnspecifiedUnspecified,
            (false, false, true) => Self::UnspecifiedEightBitCodes,
            (false, true, false) => Self::ClockTimeUnspecified,
            (false, true, true) => Self::Reserved,
            (true, false, false) => Self::UnspecifiedDateTimeZone,
            (true, false, true) => Self::UnspecifiedPageLine,
            (true, true, false) => Self::ClockTimeDateTimeZone,
            (true, true, true) => Self::ClockTimePageLine,
        }
    }
}

broadcast_core::impl_spec_display!(BinaryGroupUsage);

/// The three binary group flag bits (§8.3.3), resolved from an [`LtcFrame`]
/// against a chosen [`FrameRate`] (see [`LtcFrame::binary_group_flags`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BinaryGroupFlags {
    /// BGF2.
    pub bgf2: bool,
    /// BGF1.
    pub bgf1: bool,
    /// BGF0.
    pub bgf0: bool,
}

impl BinaryGroupFlags {
    /// Table 1's binary-group-usage classification for this flag combination.
    #[must_use]
    pub fn usage(&self) -> BinaryGroupUsage {
        BinaryGroupUsage::from_flags(self.bgf2, self.bgf1, self.bgf0)
    }
}

// ---------------------------------------------------------------------------
// LtcFrame — the 80-bit logical LTC codeword
// ---------------------------------------------------------------------------

/// A parsed (or to-be-serialized) 80-bit LTC codeword (§9.2): the BCD time
/// address, drop/color frame flags, the four rate-dependent flag bits
/// (polarity correction / BGF0 / BGF1 / BGF2 — see [`FrameRate`]), the eight
/// 4-bit binary groups ("user bits", §8.1), and the fixed synchronization
/// word (always [`SYNC_WORD`] on serialize; validated on parse).
///
/// This models only the logical codeword content — not the §9.3 biphase-mark
/// modulation that carries it as an analog/digital audio signal (see
/// `private/specs-verified/smpte/st12-1/st12-1.md`'s "Scope" section).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LtcFrame {
    /// Hours, `00`-`23` (§9.2.1, Table 2 bits 48-51/56-57).
    pub hours: u8,
    /// Minutes, `00`-`59` (Table 2 bits 32-35/40-42).
    pub minutes: u8,
    /// Seconds, `00`-`59` (Table 2 bits 16-19/24-26).
    pub seconds: u8,
    /// Frames, `00`-`29` (Table 2 bits 0-3/8-9); the caller applies the
    /// tighter per-`FrameRate` bound if it needs one (see [`MAX_FRAMES`]).
    pub frames: u8,
    /// Drop frame flag, bit 10 (§8.3.1): set when NTSC drop-frame
    /// compensation (§5.2.2) is in effect. Fixed bit position across all
    /// frame rates; reserved-zero where not applicable (§9.2.2 note).
    pub drop_frame_flag: bool,
    /// Color frame flag, bit 11 (§8.3.2). Fixed bit position across all
    /// frame rates; reserved-zero where not applicable (§9.2.2 note).
    pub color_frame_flag: bool,
    /// The wire bit at position 27 (Table 3): 30-frame/24-frame's polarity
    /// correction bit, or 25-frame's BGF0 — see [`LtcFrame::polarity_correction`]
    /// / [`LtcFrame::binary_group_flags`] to resolve its meaning for a given
    /// [`FrameRate`].
    pub flag_bit_27: bool,
    /// The wire bit at position 43 (Table 3): 30-frame/24-frame's BGF0, or
    /// 25-frame's BGF2.
    pub flag_bit_43: bool,
    /// The wire bit at position 58 (Table 3): BGF1 in all three frame rates.
    pub flag_bit_58: bool,
    /// The wire bit at position 59 (Table 3): 30-frame/24-frame's BGF2, or
    /// 25-frame's polarity correction bit.
    pub flag_bit_59: bool,
    /// The eight 4-bit binary groups ("user bits"), each `0x0`-`0xF`, in
    /// first..eighth order (Table 4 bits 4-7/12-15/20-23/28-31/36-39/44-47/
    /// 52-55/60-63). Their collective meaning is given by
    /// [`LtcFrame::binary_group_flags`]`.usage()`.
    pub user_bits: [u8; BINARY_GROUPS],
}

impl LtcFrame {
    /// Rate-aware check (r13-S12-W1 / #1117): the codeword carries no
    /// frame-rate field, so `parse` validates against the widest bound
    /// ([`MAX_FRAMES`]); a caller that knows its stream's rate uses this to
    /// reject a frame number its counting mode never produces (e.g. `29` in
    /// a 25-frame stream).
    ///
    /// # Errors
    /// [`Error::InvalidValue`] when `frames` exceeds `rate.max_frame()`.
    pub fn validate_for_rate(&self, rate: FrameRate) -> Result<()> {
        if self.frames > rate.max_frame() {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "frames",
                    u64::from(self.frames),
                    "exceeds the maximum frame number of this frame rate",
                ),
            ));
        }
        Ok(())
    }

    /// Resolve the §9.2.3 biphase-mark polarity-correction bit for `rate`
    /// (Table 3: bit 27 for 30-frame/24-frame, bit 59 for 25-frame).
    #[must_use]
    pub fn polarity_correction(&self, rate: FrameRate) -> bool {
        match rate {
            FrameRate::Fps25 => self.flag_bit_59,
            FrameRate::Fps30 | FrameRate::Fps24 => self.flag_bit_27,
        }
    }

    /// Resolve the §8.3.3 binary group flags (BGF2/BGF1/BGF0) for `rate`
    /// (Table 3's per-rate bit-position mapping).
    #[must_use]
    pub fn binary_group_flags(&self, rate: FrameRate) -> BinaryGroupFlags {
        let (bgf0, bgf2) = match rate {
            FrameRate::Fps25 => (self.flag_bit_27, self.flag_bit_43),
            FrameRate::Fps30 | FrameRate::Fps24 => (self.flag_bit_43, self.flag_bit_59),
        };
        BinaryGroupFlags {
            bgf2,
            bgf1: self.flag_bit_58,
            bgf0,
        }
    }

    /// Validate all typed fields against their wire/semantic bounds. Called
    /// by both `parse` (on decoded values) and `serialize_into` (on
    /// caller-constructed values), so a hand-built out-of-range `LtcFrame`
    /// cannot silently round-trip.
    fn validate(&self) -> Result<()> {
        if self.hours > MAX_HOURS {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "hours",
                    u64::from(self.hours),
                    "exceeds the 24-hour-clock maximum (23)",
                ),
            ));
        }
        if self.minutes > MAX_MINUTES_SECONDS {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "minutes",
                    u64::from(self.minutes),
                    "exceeds the maximum (59)",
                ),
            ));
        }
        if self.seconds > MAX_MINUTES_SECONDS {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "seconds",
                    u64::from(self.seconds),
                    "exceeds the maximum (59)",
                ),
            ));
        }
        if self.frames > MAX_FRAMES {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "frames",
                    u64::from(self.frames),
                    "exceeds the widest supported frame-rate maximum (29)",
                ),
            ));
        }
        for (index, &value) in self.user_bits.iter().enumerate() {
            if value > MAX_BINARY_GROUP {
                return Err(Error::InvalidBinaryGroup { index, value });
            }
        }
        Ok(())
    }
}

impl<'a> Parse<'a> for LtcFrame {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, FRAME_LEN, "LTC codeword")?;

        let sync = bytes[SYNC_WORD_OFFSET..SYNC_WORD_OFFSET + SYNC_WORD_LEN]
            .first_chunk::<SYNC_WORD_LEN>()
            .ok_or(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    SYNC_WORD_OFFSET + SYNC_WORD_LEN,
                    bytes.len(),
                    "LTC sync word",
                ),
            ))?;
        if *sync != SYNC_WORD {
            return Err(Error::InvalidSync(broadcast_core::error::InvalidSync::new(
                "sync word",
                u32::from(u16::from_be_bytes(SYNC_WORD)),
                u32::from(u16::from_be_bytes(*sync)),
            )));
        }

        let frame_units = bytes[0] & NIBBLE_MASK;
        let user_bits_1 = bytes[0] >> NIBBLE_SHIFT;

        let frame_tens = bytes[1] & NARROW_TENS_MASK;
        let drop_frame_flag = bytes[1] & LOWER_FLAG_MASK != 0;
        let color_frame_flag = bytes[1] & UPPER_FLAG_MASK != 0;
        let user_bits_2 = bytes[1] >> NIBBLE_SHIFT;

        let seconds_units = bytes[SECONDS_UNITS_OFFSET] & NIBBLE_MASK;
        let user_bits_3 = bytes[SECONDS_UNITS_OFFSET] >> NIBBLE_SHIFT;

        let seconds_tens = bytes[SECONDS_TENS_OFFSET] & WIDE_TENS_MASK;
        let flag_bit_27 = bytes[SECONDS_TENS_OFFSET] & UPPER_FLAG_MASK != 0;
        let user_bits_4 = bytes[SECONDS_TENS_OFFSET] >> NIBBLE_SHIFT;

        let minutes_units = bytes[MINUTES_UNITS_OFFSET] & NIBBLE_MASK;
        let user_bits_5 = bytes[MINUTES_UNITS_OFFSET] >> NIBBLE_SHIFT;

        let minutes_tens = bytes[MINUTES_TENS_OFFSET] & WIDE_TENS_MASK;
        let flag_bit_43 = bytes[MINUTES_TENS_OFFSET] & UPPER_FLAG_MASK != 0;
        let user_bits_6 = bytes[MINUTES_TENS_OFFSET] >> NIBBLE_SHIFT;

        let hours_units = bytes[HOURS_UNITS_OFFSET] & NIBBLE_MASK;
        let user_bits_7 = bytes[HOURS_UNITS_OFFSET] >> NIBBLE_SHIFT;

        let hours_tens = bytes[HOURS_TENS_OFFSET] & NARROW_TENS_MASK;
        let flag_bit_58 = bytes[HOURS_TENS_OFFSET] & LOWER_FLAG_MASK != 0;
        let flag_bit_59 = bytes[HOURS_TENS_OFFSET] & UPPER_FLAG_MASK != 0;
        let user_bits_8 = bytes[HOURS_TENS_OFFSET] >> NIBBLE_SHIFT;

        let frame = Self {
            hours: bcd_field("hours", hours_tens, hours_units)?,
            minutes: bcd_field("minutes", minutes_tens, minutes_units)?,
            seconds: bcd_field("seconds", seconds_tens, seconds_units)?,
            frames: bcd_field("frames", frame_tens, frame_units)?,
            drop_frame_flag,
            color_frame_flag,
            flag_bit_27,
            flag_bit_43,
            flag_bit_58,
            flag_bit_59,
            user_bits: [
                user_bits_1,
                user_bits_2,
                user_bits_3,
                user_bits_4,
                user_bits_5,
                user_bits_6,
                user_bits_7,
                user_bits_8,
            ],
        };
        frame.validate()?;
        Ok(frame)
    }
}

impl Serialize for LtcFrame {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FRAME_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, FRAME_LEN, "LtcFrame")?;
        self.validate()?;

        let frame_units = self.frames % DECIMAL_RADIX;
        let frame_tens = self.frames / DECIMAL_RADIX;
        let seconds_units = self.seconds % DECIMAL_RADIX;
        let seconds_tens = self.seconds / DECIMAL_RADIX;
        let minutes_units = self.minutes % DECIMAL_RADIX;
        let minutes_tens = self.minutes / DECIMAL_RADIX;
        let hours_units = self.hours % DECIMAL_RADIX;
        let hours_tens = self.hours / DECIMAL_RADIX;

        buf[FRAME_UNITS_OFFSET] = frame_units | (self.user_bits[BINARY_GROUP_1] << NIBBLE_SHIFT);
        buf[FRAME_TENS_OFFSET] = frame_tens
            | (u8::from(self.drop_frame_flag) << LOWER_FLAG_SHIFT)
            | (u8::from(self.color_frame_flag) << UPPER_FLAG_SHIFT)
            | (self.user_bits[BINARY_GROUP_2] << NIBBLE_SHIFT);
        buf[SECONDS_UNITS_OFFSET] =
            seconds_units | (self.user_bits[BINARY_GROUP_3] << NIBBLE_SHIFT);
        buf[SECONDS_TENS_OFFSET] = seconds_tens
            | (u8::from(self.flag_bit_27) << UPPER_FLAG_SHIFT)
            | (self.user_bits[BINARY_GROUP_4] << NIBBLE_SHIFT);
        buf[MINUTES_UNITS_OFFSET] =
            minutes_units | (self.user_bits[BINARY_GROUP_5] << NIBBLE_SHIFT);
        buf[MINUTES_TENS_OFFSET] = minutes_tens
            | (u8::from(self.flag_bit_43) << UPPER_FLAG_SHIFT)
            | (self.user_bits[BINARY_GROUP_6] << NIBBLE_SHIFT);
        buf[HOURS_UNITS_OFFSET] = hours_units | (self.user_bits[BINARY_GROUP_7] << NIBBLE_SHIFT);
        buf[HOURS_TENS_OFFSET] = hours_tens
            | (u8::from(self.flag_bit_58) << LOWER_FLAG_SHIFT)
            | (u8::from(self.flag_bit_59) << UPPER_FLAG_SHIFT)
            | (self.user_bits[BINARY_GROUP_8] << NIBBLE_SHIFT);
        buf[SYNC_WORD_OFFSET..SYNC_WORD_OFFSET + SYNC_WORD_LEN].copy_from_slice(&SYNC_WORD);

        Ok(FRAME_LEN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate alloc;
    use alloc::string::ToString;

    fn sample_frame() -> LtcFrame {
        LtcFrame {
            hours: 1,
            minutes: 23,
            seconds: 45,
            frames: 13,
            drop_frame_flag: false,
            color_frame_flag: true,
            flag_bit_27: true,
            flag_bit_43: true,
            flag_bit_58: false,
            flag_bit_59: true,
            user_bits: [1, 2, 3, 4, 5, 6, 7, 8],
        }
    }

    /// #1117 rate-aware bound: frame 24 is legal at 30/25 fps but not 24 fps;
    /// frame 29 only at 30 fps.
    #[test]
    fn validate_for_rate_applies_per_rate_frame_maximum() {
        let mut f = sample_frame();
        f.frames = 29;
        assert!(f.validate_for_rate(FrameRate::Fps30).is_ok());
        assert!(matches!(
            &(f.validate_for_rate(FrameRate::Fps25)),
            Err(crate::error::Error::InvalidValue(..))
        ));
        f.frames = 24;
        assert!(f.validate_for_rate(FrameRate::Fps25).is_ok());
        assert!(matches!(
            f.validate_for_rate(FrameRate::Fps24),
            Err(Error::InvalidValue(..))
        ));
        f.frames = 23;
        assert!(f.validate_for_rate(FrameRate::Fps24).is_ok());
    }

    #[test]
    fn serialize_into_short_output_is_output_buffer_too_small() {
        let f = sample_frame();
        let mut out = [0u8; FRAME_LEN - 1];
        assert_eq!(
            f.serialize_into(&mut out),
            Err(Error::OutputBufferTooSmall(
                broadcast_core::error::OutputBufferTooSmall::new(
                    FRAME_LEN,
                    FRAME_LEN - 1,
                    "LtcFrame"
                )
            ))
        );
    }

    #[test]
    fn round_trip() {
        let f = sample_frame();
        let mut out = [0u8; FRAME_LEN];
        f.serialize_into(&mut out).unwrap();
        assert_eq!(LtcFrame::parse(&out).unwrap(), f);
    }

    /// S12-W1 (audit issue #1117): a frame_units nibble of `0xF` (not a legal
    /// BCD digit, 0-9) with frame_tens `0` folds to `frames = 15`, which
    /// passes `frames <= 29` and reserializes to a DIFFERENT wire pattern
    /// (units nibble 5, tens nibble 1) — a round-trip asymmetry. Observed
    /// pre-fix: `LtcFrame::parse` returned `Ok(LtcFrame { frames: 15, .. })`,
    /// and re-serializing gave `[0x05, 0x01, ..]` for bytes 0/1, not the
    /// original `[0x0F, 0x00, ..]`.
    #[test]
    fn rejects_bcd_units_digit_above_9() {
        let mut bytes = [0u8; FRAME_LEN];
        bytes[0] = 0x0F; // frame_units = 15 (invalid BCD digit)
        bytes[8] = SYNC_WORD[0];
        bytes[9] = SYNC_WORD[1];
        assert!(matches!(
            LtcFrame::parse(&bytes),
            Err(Error::InvalidBcdDigit {
                field: "frames",
                tens: 0,
                units: 0x0F,
            })
        ));
    }

    #[test]
    fn serialize_then_parse_matches_spec_vector() {
        // See private/specs-verified/smpte/st12-1/st12-1.md's "Worked vector" section.
        let f = sample_frame();
        let mut out = [0u8; FRAME_LEN];
        f.serialize_into(&mut out).unwrap();
        assert_eq!(
            out,
            [0x13, 0x29, 0x35, 0x4C, 0x53, 0x6A, 0x71, 0x88, 0xFC, 0xBF]
        );
    }

    #[test]
    fn rejects_sync_word_mismatch() {
        let mut bytes = [0x13, 0x29, 0x35, 0x4C, 0x53, 0x6A, 0x71, 0x88, 0xFC, 0xBF];
        bytes[9] = 0x00;
        assert!(matches!(
            LtcFrame::parse(&bytes),
            Err(Error::InvalidSync(..))
        ));
    }

    #[test]
    fn rejects_buffer_too_short() {
        let bytes = [0u8; 9];
        assert!(matches!(
            LtcFrame::parse(&bytes),
            Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort {
                    need: 10,
                    have: 9,
                    ..
                }
            ))
        ));
    }

    #[test]
    fn rejects_hours_over_23() {
        let mut f = sample_frame();
        f.hours = 24;
        let mut out = [0u8; FRAME_LEN];
        assert!(matches!(
            f.serialize_into(&mut out),
            Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "hours",
                ..
            }))
        ));
    }

    #[test]
    fn rejects_frames_over_29() {
        let mut f = sample_frame();
        f.frames = 30;
        let mut out = [0u8; FRAME_LEN];
        assert!(matches!(
            f.serialize_into(&mut out),
            Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "frames",
                ..
            }))
        ));
    }

    #[test]
    fn rejects_user_bit_over_15() {
        let mut f = sample_frame();
        f.user_bits[3] = 0x10;
        let mut out = [0u8; FRAME_LEN];
        assert!(matches!(
            f.serialize_into(&mut out),
            Err(Error::InvalidBinaryGroup {
                index: 3,
                value: 0x10
            })
        ));
    }

    #[test]
    fn polarity_correction_and_bgf_swap_between_25_and_other_rates() {
        let f = sample_frame(); // flag_bit_27=1, flag_bit_43=1, flag_bit_58=0, flag_bit_59=1
        assert!(f.polarity_correction(FrameRate::Fps30));
        assert!(f.polarity_correction(FrameRate::Fps24));
        assert!(f.polarity_correction(FrameRate::Fps25));

        let bg30 = f.binary_group_flags(FrameRate::Fps30);
        assert_eq!(
            bg30,
            BinaryGroupFlags {
                bgf2: true,
                bgf1: false,
                bgf0: true
            }
        );
        assert_eq!(bg30.usage(), BinaryGroupUsage::UnspecifiedPageLine);

        // With distinct bit-27/bit-43 values, the 25-frame <-> 30/24-frame
        // swap (Table 3) is directly observable: bit 27 feeds BGF0 for
        // 25-frame but polarity-correction for 30/24-frame, and vice versa
        // for bit 59 vs. BGF2.
        let mut g = f;
        g.flag_bit_27 = true; // 30/24-frame: polarity=1; 25-frame: BGF0=1
        g.flag_bit_43 = false; // 30/24-frame: BGF0=0;    25-frame: BGF2=0
        g.flag_bit_58 = true; // BGF1=1 in every rate
        g.flag_bit_59 = false; // 30/24-frame: BGF2=0;    25-frame: polarity=0

        assert!(g.polarity_correction(FrameRate::Fps30));
        assert!(g.polarity_correction(FrameRate::Fps24));
        assert!(!g.polarity_correction(FrameRate::Fps25));

        let bg30 = g.binary_group_flags(FrameRate::Fps30);
        assert_eq!(
            bg30,
            BinaryGroupFlags {
                bgf2: false,
                bgf1: true,
                bgf0: false
            }
        );
        let bg25 = g.binary_group_flags(FrameRate::Fps25);
        assert_eq!(
            bg25,
            BinaryGroupFlags {
                bgf2: false,
                bgf1: true,
                bgf0: true
            }
        );
        assert_ne!(
            bg30, bg25,
            "25-frame's BGF0 must differ from 30/24-frame's here"
        );
    }

    #[test]
    fn binary_group_usage_covers_all_eight_combinations() {
        use BinaryGroupUsage::*;
        let table = [
            ((false, false, false), UnspecifiedUnspecified),
            ((false, false, true), UnspecifiedEightBitCodes),
            ((false, true, false), ClockTimeUnspecified),
            ((false, true, true), Reserved),
            ((true, false, false), UnspecifiedDateTimeZone),
            ((true, false, true), UnspecifiedPageLine),
            ((true, true, false), ClockTimeDateTimeZone),
            ((true, true, true), ClockTimePageLine),
        ];
        for ((bgf2, bgf1, bgf0), want) in table {
            assert_eq!(
                BinaryGroupUsage::from_flags(bgf2, bgf1, bgf0),
                want,
                "BGF2/1/0 = {}{}{}",
                u8::from(bgf2),
                u8::from(bgf1),
                u8::from(bgf0)
            );
        }
    }

    #[test]
    fn field_mutation_changes_bytes() {
        let a = sample_frame();
        let mut b = a;
        b.seconds = a.seconds.wrapping_add(1);
        let mut oa = [0u8; FRAME_LEN];
        let mut ob = [0u8; FRAME_LEN];
        a.serialize_into(&mut oa).unwrap();
        b.serialize_into(&mut ob).unwrap();
        assert_ne!(oa, ob);
    }

    /// The LTC codeword is eighty bits; the buffer-sizing length and the
    /// bytes written must both be exactly ten.
    #[test]
    fn serialized_len_is_the_ten_byte_codeword() {
        let frame = sample_frame();
        assert_eq!(frame.serialized_len(), 10);
        let mut out = [0u8; 10];
        let n = frame.serialize_into(&mut out).unwrap();
        assert_eq!(n, 10);
        assert_eq!(n, frame.serialized_len());
    }

    /// ST 12-1 Table 3's column headers and §5.2/§6.2/§7.2 frame maxima.
    #[test]
    fn frame_rate_labels_are_pinned() {
        for (rate, label, max) in [
            (FrameRate::Fps30, "30-frame", 29u8),
            (FrameRate::Fps25, "25-frame", 24),
            (FrameRate::Fps24, "24-frame", 23),
        ] {
            assert_eq!(rate.name(), label);
            assert_eq!(rate.to_string(), label);
            assert_eq!(rate.max_frame(), max);
        }
    }

    /// ST 12-1 Table 1's time-address-reference / binary-group column pairs.
    #[test]
    fn binary_group_usage_labels_are_pinned() {
        for (usage, label) in [
            (
                BinaryGroupUsage::UnspecifiedUnspecified,
                "unspecified time address, unspecified binary group",
            ),
            (
                BinaryGroupUsage::UnspecifiedEightBitCodes,
                "unspecified time address, 8-bit codes",
            ),
            (
                BinaryGroupUsage::ClockTimeUnspecified,
                "clock time, unspecified binary group",
            ),
            (
                BinaryGroupUsage::Reserved,
                "reserved time address, reserved binary group",
            ),
            (
                BinaryGroupUsage::UnspecifiedDateTimeZone,
                "unspecified time address, date and time zone",
            ),
            (
                BinaryGroupUsage::UnspecifiedPageLine,
                "unspecified time address, page/line",
            ),
            (
                BinaryGroupUsage::ClockTimeDateTimeZone,
                "clock time, date and time zone",
            ),
            (BinaryGroupUsage::ClockTimePageLine, "clock time, page/line"),
        ] {
            assert_eq!(usage.name(), label);
            assert_eq!(usage.to_string(), label);
        }
    }
}
