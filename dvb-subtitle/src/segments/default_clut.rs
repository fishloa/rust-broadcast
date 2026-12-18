//! Default CLUT contents — ETSI EN 300 743 §10.1-§10.3, Tables 36-38.
//!
//! Before any CLUT definition segment redefines an entry, the 2-, 4- and
//! 8-bit-entry CLUTs hold the default colours the clause's pseudocode
//! specifies (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`
//! `36-256-entry-clut-default-contents.md`, `37-16-entry-clut-default-contents.md`
//! and `38-4-entry-clut-default-contents.md`). Each default is computed from
//! the entry bits with the table's rules, not stored as a table of colours.
//!
//! The tables state their colours as Red, Green and Blue contributions and a
//! transparency percentage. The conversion to straight RGBA8 works in
//! per-mille integers (33,3 % = 333, 66,7 % = 667, 16,7 % = 167, 50 % = 500,
//! 75 % = 750, 100 % = 1000): a component's terms are summed first, a colour
//! channel is `round_half_up(per_mille * 255 / 1000)`, and alpha is
//! `round_half_up((1000 - transparency_per_mille) * 255 / 1000)`. A fully
//! transparent entry (transparency 100 %) has no colour components and is
//! `[0, 0, 0, 0]`.
//!
//! Table 36's 256 entries fall into six sections (§10.1):
//!
//! - 56 colours of higher intensity 0 % to 100 %: `b1 == 0 && b5 == 0` with
//!   `b2`, `b3`, `b4` not all zero (the 33,3 % / 66,7 % terms);
//! - 7 colours at 75 % transparency: `b1 == 0 && b5 == 0`, `b2 = b3 = b4 = 0`,
//!   and `b6..b8` not all zero;
//! - 1 colour at 100 % transparency: `b1 == 0 && b5 == 0`, `b2..b4 = 0`,
//!   `b6..b8 = 0`;
//! - 64 colours at 50 % transparency: `b1 == 0 && b5 == 1`;
//! - 64 light colours (50 % white + colour 0 % to 50 %): `b1 == 1 && b5 == 0`
//!   (the 16,7 % / 33,3 % terms plus 50 %);
//! - 64 colours of reduced intensity 0 to 50 %: `b1 == 1 && b5 == 1` (the
//!   16,7 % / 33,3 % terms).

use crate::segments::clut_definition::{RGBA_CHANNELS, Rgba};
use crate::segments::object_data::PixelDepth;

/// The whole per-mille scale: 100 % of Tables 36, 37 and 38.
const WHOLE_SCALE: u32 = 1_000;
/// Per-mille of the 16,7 % term Table 36 uses (its exact value 166,66...
/// rounded half up).
const SIXTEENTH_TERM: u32 = 167;
/// Per-mille of the 33,3 % term Table 36 uses (its exact value 333,33...
/// rounded down).
const THIRD_TERM: u32 = 333;
/// Per-mille of the 50 % terms of Tables 36 and 37.
const MID_TERM: u32 = 500;
/// The larger per-mille term of Table 36's colour formulas (the 66,7 % one):
/// the scale less its 33,3 % term (the exact two thirds 666,66... rounded
/// half up).
const LARGER_COLOUR_TERM: u32 = 667;
/// Per-mille of the 75 % transparency of Table 36.
const TRANSLUCENT_TERM: u32 = 750;
/// Full 8-bit scale of an RGBA8 channel.
const CHANNEL_MAX: u32 = u8::MAX as u32;

/// Number of entries in the CLUT addressed by a 2-bit pixel code
/// (§10.3 Table 38).
pub const CLUT_4_ENTRIES: usize = 4;
/// Number of entries in the CLUT addressed by a 4-bit pixel code
/// (§10.2 Table 37).
pub const CLUT_16_ENTRIES: usize = 16;
/// Number of entries in the CLUT addressed by an 8-bit pixel code
/// (§10.1 Table 36).
pub const CLUT_256_ENTRIES: usize = 256;

/// Entry code width of the CLUT addressed by a 2-bit pixel code (Table 38),
/// whose 4 entries are the 2-bit entry numbers 0..=3.
const NARROW_ENTRY_WIDTH: u32 = 2;
/// Entry code width of the 4-bit CLUT (Table 37).
const CODE_4_BITS: u32 = 4;
/// Entry code width of the 8-bit CLUT (Table 36).
const CODE_8_BITS: u32 = 8;

/// The bit position `b1` (first received, the code's most significant bit) in
/// a 4- or 8-bit entry code (Tables 36-38).
const FIRST_BIT: u32 = 1;
/// The bit position `b2` (second received).
const SECOND_BIT: u32 = 2;
/// The bit position `b3` (third received).
const THIRD_BIT: u32 = 3;
/// The bit position `b4` (fourth received).
const FOURTH_BIT: u32 = 4;
/// The bit position `b5` (fifth received; absent from a 4-bit entry code).
const FIFTH_BIT: u32 = 5;
/// The bit position `b6` (sixth received; absent from a 4-bit entry code).
const SIXTH_BIT: u32 = 6;
/// The bit position `b7` (seventh received; absent from a 4-bit entry code).
const SEVENTH_BIT: u32 = 7;
/// The bit position `b8` (eighth received, the least significant; absent from
/// a 4-bit entry code).
const EIGHTH_BIT: u32 = 8;

/// Round half up a per-mille amount onto the 8-bit channel scale.
const fn per_mille_to_channel(per_mille: u32) -> u8 {
    ((per_mille * CHANNEL_MAX + MID_TERM) / WHOLE_SCALE) as u8
}

/// Straight RGBA8 of a per-mille colour: the three component sums and the
/// transparency `T`. A fully transparent colour has no components.
const fn rgba_from_per_mille(red: u32, green: u32, blue: u32, transparency: u32) -> Rgba {
    let alpha = per_mille_to_channel(WHOLE_SCALE - transparency);
    if alpha == 0 {
        [0; RGBA_CHANNELS]
    } else {
        [
            per_mille_to_channel(red),
            per_mille_to_channel(green),
            per_mille_to_channel(blue),
            alpha,
        ]
    }
}

/// `code` as the `width`-bit entry number of Tables 36-38. Every caller has
/// already rejected a `code` at or above the depth's entry count, so `code`
/// already lies in `0..2^width`; the mask only drops the unused upper bits of
/// the `u32` parameter and never aliases an out-of-range entry.
const fn entry_code(code: u32, width: u32) -> u32 {
    code & ((1 << width) - 1)
}

/// The bit `b_index` (1 is `b1`, the first-received) of a `width`-bit entry
/// code, `b1` being the most significant bit (Tables 36-38).
const fn entry_bit(code: u32, width: u32, b_index: u32) -> u32 {
    entry_code(code, width) >> (width - b_index) & 1
}

/// Default RGBA8 of 4-entry CLUT entry `code` (2 bits: `b1` is the most
/// significant bit, `b2` the least) — EN 300 743 §10.3, Table 38.
///
/// Table 38 defines 4 entries (0..=3); a `code` of 4 or more addresses no
/// entry of that CLUT and is fully transparent `[0, 0, 0, 0]`.
#[must_use]
pub const fn default_clut_4_rgba(code: u32) -> Rgba {
    if code >= CLUT_4_ENTRIES as u32 {
        return [0; RGBA_CHANNELS];
    }
    let b1 = entry_bit(code, NARROW_ENTRY_WIDTH, FIRST_BIT);
    let b2 = entry_bit(code, NARROW_ENTRY_WIDTH, SECOND_BIT);
    match (b1, b2) {
        (0, 0) => rgba_from_per_mille(0, 0, 0, WHOLE_SCALE),
        (0, _) => rgba_from_per_mille(WHOLE_SCALE, WHOLE_SCALE, WHOLE_SCALE, 0),
        (_, 0) => rgba_from_per_mille(0, 0, 0, 0),
        _ => rgba_from_per_mille(MID_TERM, MID_TERM, MID_TERM, 0),
    }
}

/// Default RGBA8 of 16-entry CLUT entry `code` (4 bits: `b1` is the most
/// significant bit, `b4` the least) — EN 300 743 §10.2, Table 37.
///
/// Table 37 defines 16 entries (0..=15); a `code` of 16 or more addresses no
/// entry of that CLUT and is fully transparent `[0, 0, 0, 0]`.
#[must_use]
pub const fn default_clut_16_rgba(code: u32) -> Rgba {
    if code >= CLUT_16_ENTRIES as u32 {
        return [0; RGBA_CHANNELS];
    }
    let b1 = entry_bit(code, CODE_4_BITS, FIRST_BIT);
    let b2 = entry_bit(code, CODE_4_BITS, SECOND_BIT);
    let b3 = entry_bit(code, CODE_4_BITS, THIRD_BIT);
    let b4 = entry_bit(code, CODE_4_BITS, FOURTH_BIT);
    match (b1, b2, b3, b4) {
        (0, 0, 0, 0) => rgba_from_per_mille(0, 0, 0, WHOLE_SCALE),
        (0, _, _, _) => {
            rgba_from_per_mille(WHOLE_SCALE * b4, WHOLE_SCALE * b3, WHOLE_SCALE * b2, 0)
        }
        (_, _, _, _) => rgba_from_per_mille(MID_TERM * b4, MID_TERM * b3, MID_TERM * b2, 0),
    }
}

/// Default RGBA8 of 256-entry CLUT entry `code` (8 bits: `b1` is the most
/// significant bit, `b8` the least) — EN 300 743 §10.1, Table 36.
///
/// Table 36 defines 256 entries (0..=255); a `code` of 256 or more addresses
/// no entry of that CLUT and is fully transparent `[0, 0, 0, 0]`.
#[must_use]
pub const fn default_clut_256_rgba(code: u32) -> Rgba {
    if code >= CLUT_256_ENTRIES as u32 {
        return [0; RGBA_CHANNELS];
    }
    let b1 = entry_bit(code, CODE_8_BITS, FIRST_BIT);
    let b2 = entry_bit(code, CODE_8_BITS, SECOND_BIT);
    let b3 = entry_bit(code, CODE_8_BITS, THIRD_BIT);
    let b4 = entry_bit(code, CODE_8_BITS, FOURTH_BIT);
    let b5 = entry_bit(code, CODE_8_BITS, FIFTH_BIT);
    let b6 = entry_bit(code, CODE_8_BITS, SIXTH_BIT);
    let b7 = entry_bit(code, CODE_8_BITS, SEVENTH_BIT);
    let b8 = entry_bit(code, CODE_8_BITS, EIGHTH_BIT);
    let box_red = THIRD_TERM * b8;
    let box_green = THIRD_TERM * b7;
    let box_blue = THIRD_TERM * b6;
    let high_red = LARGER_COLOUR_TERM * b4;
    let high_green = LARGER_COLOUR_TERM * b3;
    let high_blue = LARGER_COLOUR_TERM * b2;
    let low_red = SIXTEENTH_TERM * b8;
    let low_green = SIXTEENTH_TERM * b7;
    let low_blue = SIXTEENTH_TERM * b6;
    let light_red = THIRD_TERM * b4;
    let light_green = THIRD_TERM * b3;
    let light_blue = THIRD_TERM * b2;
    let zero = b2 == 0 && b3 == 0 && b4 == 0;
    let background = b6 == 0 && b7 == 0 && b8 == 0;
    match (b1, b5, zero, background) {
        (0, 0, true, true) => rgba_from_per_mille(0, 0, 0, WHOLE_SCALE),
        (0, 0, true, false) => rgba_from_per_mille(
            WHOLE_SCALE * b8,
            WHOLE_SCALE * b7,
            WHOLE_SCALE * b6,
            TRANSLUCENT_TERM,
        ),
        (0, 0, false, _) => rgba_from_per_mille(
            box_red + high_red,
            box_green + high_green,
            box_blue + high_blue,
            0,
        ),
        (0, _, _, _) => rgba_from_per_mille(
            box_red + high_red,
            box_green + high_green,
            box_blue + high_blue,
            MID_TERM,
        ),
        (_, 0, _, _) => rgba_from_per_mille(
            low_red + light_red + MID_TERM,
            low_green + light_green + MID_TERM,
            low_blue + light_blue + MID_TERM,
            0,
        ),
        (_, _, _, _) => rgba_from_per_mille(
            low_red + light_red,
            low_green + light_green,
            low_blue + light_blue,
            0,
        ),
    }
}

/// Default RGBA8 of entry `code` of the CLUT addressed by a pixel code of
/// `depth`: Table 38 for 2-bit codes, Table 37 for 4-bit codes, Table 36 for
/// 8-bit codes (EN 300 743 §10.1-§10.3).
///
/// A `code` beyond the depth's entry count (4, 16 or 256 — the tables define
/// exactly those entries) addresses no entry and is fully transparent
/// `[0, 0, 0, 0]`; it is never aliased onto the low bits of another entry.
#[must_use]
pub const fn default_clut_rgba(depth: PixelDepth, code: u8) -> Rgba {
    match depth {
        PixelDepth::Two => default_clut_4_rgba(code as u32),
        PixelDepth::Four => default_clut_16_rgba(code as u32),
        PixelDepth::Eight => default_clut_256_rgba(code as u32),
    }
}

/// One CLUT family of EN 300 743 §10: its 2-, 4- and 8-bit-entry tables.
///
/// Constructed with the §10 defaults (Tables 36-38) and updated by each
/// [`ClutDefinitionSegment`](crate::ClutDefinitionSegment) for the family,
/// every entry landing in exactly the tables its `2-bit/entry_CLUT_flag`,
/// `4-bit/entry_CLUT_flag` and `8-bit/entry_CLUT_flag` name (Table 16). An
/// entry that no segment redefined keeps its §10 default, including one no
/// code can reach: for every `(depth, code)` it is the default of that
/// entry, never transparent (EN 300 743 §10.0, "Entries that have not been
/// redefined shall retain their default contents").
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ResolvedClut {
    /// CLUT family identifier (`CLUT_id`, Table 16).
    clut_id: u8,
    /// The 2-bit-entry CLUT (4 entries, §10.3 Table 38).
    #[cfg_attr(feature = "serde", serde(skip))]
    table_2bit: [Rgba; CLUT_4_ENTRIES],
    /// The 4-bit-entry CLUT (16 entries, §10.2 Table 37).
    #[cfg_attr(feature = "serde", serde(skip))]
    table_4bit: [Rgba; CLUT_16_ENTRIES],
    /// The 8-bit-entry CLUT (256 entries, §10.1 Table 36).
    #[cfg_attr(feature = "serde", serde(skip))]
    table_8bit: [Rgba; CLUT_256_ENTRIES],
}

impl ResolvedClut {
    /// The CLUT family `clut_id` at the §10 default contents.
    #[must_use]
    pub const fn new(clut_id: u8) -> Self {
        let mut table_2bit = [[0; RGBA_CHANNELS]; CLUT_4_ENTRIES];
        let mut i = 0;
        while i < CLUT_4_ENTRIES {
            table_2bit[i] = default_clut_4_rgba(i as u32);
            i += 1;
        }
        let mut table_4bit = [[0; RGBA_CHANNELS]; CLUT_16_ENTRIES];
        let mut i = 0;
        while i < CLUT_16_ENTRIES {
            table_4bit[i] = default_clut_16_rgba(i as u32);
            i += 1;
        }
        let mut table_8bit = [[0; RGBA_CHANNELS]; CLUT_256_ENTRIES];
        let mut i = 0;
        while i < CLUT_256_ENTRIES {
            table_8bit[i] = default_clut_256_rgba(i as u32);
            i += 1;
        }
        Self {
            clut_id,
            table_2bit,
            table_4bit,
            table_8bit,
        }
    }

    /// The CLUT family identifier (`CLUT_id`).
    #[must_use]
    pub fn clut_id(&self) -> u8 {
        self.clut_id
    }

    /// Apply the entries of `segment` to this family: each entry is converted
    /// through [`ClutEntry::rgba`](crate::ClutEntry::rgba) (full-range and
    /// reduced-range alike) and stored in every table its flags select whose
    /// entry number it addresses (a 2-bit entry id outside 0..=3 or a 4-bit
    /// id outside 0..=15 is not in that table and is not stored). Entries the
    /// segment does not define keep what they held; a second entry for the
    /// same id replaces the first.
    pub fn apply(&mut self, segment: &crate::ClutDefinitionSegment) {
        for entry in &segment.entries {
            let rgba = entry.rgba();
            let id = usize::from(entry.clut_entry_id);
            if entry.flag_2bit
                && let Some(slot) = self.table_2bit.get_mut(id)
            {
                *slot = rgba;
            }
            if entry.flag_4bit
                && let Some(slot) = self.table_4bit.get_mut(id)
            {
                *slot = rgba;
            }
            if entry.flag_8bit
                && let Some(slot) = self.table_8bit.get_mut(id)
            {
                *slot = rgba;
            }
        }
    }

    /// The RGBA8 of pixel code `code` in the CLUT addressed by a pixel code of
    /// `depth` (2-bit codes address the 4-entry table, 4-bit codes the
    /// 16-entry table, 8-bit codes the 256-entry table). A code beyond the
    /// depth's entry count addresses no entry and is fully transparent
    /// `[0, 0, 0, 0]`, never a masked or wrapped entry.
    #[must_use]
    pub fn rgba(&self, depth: PixelDepth, code: u8) -> Rgba {
        match depth {
            PixelDepth::Two => self
                .table_2bit
                .get(usize::from(code))
                .copied()
                .unwrap_or([0; RGBA_CHANNELS]),
            PixelDepth::Four => self
                .table_4bit
                .get(usize::from(code))
                .copied()
                .unwrap_or([0; RGBA_CHANNELS]),
            PixelDepth::Eight => self.table_8bit[usize::from(code)],
        }
    }

    /// The RGBA8 the §10 default gives pixel code `code` for a CLUT of that
    /// depth, before any CLUT definition segment.
    #[must_use]
    pub const fn default_rgba(depth: PixelDepth, code: u8) -> Rgba {
        default_clut_rgba(depth, code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_clut_starts_at_defaults() {
        let clut = ResolvedClut::new(0);
        for code in 0..=u8::MAX {
            assert_eq!(
                clut.rgba(PixelDepth::Eight, code),
                default_clut_256_rgba(code.into())
            );
        }
        for code in 0..CLUT_16_ENTRIES as u8 {
            assert_eq!(
                clut.rgba(PixelDepth::Four, code),
                default_clut_16_rgba(code.into())
            );
        }
        for code in 0..CLUT_4_ENTRIES as u8 {
            assert_eq!(
                clut.rgba(PixelDepth::Two, code),
                default_clut_4_rgba(code.into())
            );
        }
        assert_eq!(
            ResolvedClut::default_rgba(PixelDepth::Two, 3),
            [128, 128, 128, 255]
        );
    }

    #[test]
    fn default_clut_rgba_dispatches_by_depth() {
        assert_eq!(
            default_clut_rgba(PixelDepth::Two, 3),
            default_clut_4_rgba(3)
        );
        assert_eq!(
            default_clut_rgba(PixelDepth::Four, 15),
            default_clut_16_rgba(15)
        );
        assert_eq!(
            default_clut_rgba(PixelDepth::Eight, 0xF7),
            default_clut_256_rgba(0xF7)
        );
    }

    #[test]
    fn four_entry_vectors() {
        assert_eq!(default_clut_4_rgba(0), [0, 0, 0, 0]);
        assert_eq!(default_clut_4_rgba(1), [255, 255, 255, 255]);
        assert_eq!(default_clut_4_rgba(2), [0, 0, 0, 255]);
        assert_eq!(default_clut_4_rgba(3), [128, 128, 128, 255]);
    }

    #[test]
    fn sixteen_entry_vectors() {
        assert_eq!(default_clut_16_rgba(0), [0, 0, 0, 0]);
        assert_eq!(default_clut_16_rgba(1), [255, 0, 0, 255]);
        assert_eq!(default_clut_16_rgba(7), [255, 255, 255, 255]);
        assert_eq!(default_clut_16_rgba(8), [0, 0, 0, 255]);
        assert_eq!(default_clut_16_rgba(9), [128, 0, 0, 255]);
        assert_eq!(default_clut_16_rgba(15), [128, 128, 128, 255]);
    }

    #[test]
    fn two_hundred_fifty_six_entry_vectors() {
        assert_eq!(default_clut_256_rgba(0x00), [0, 0, 0, 0]);
        assert_eq!(default_clut_256_rgba(0x01), [255, 0, 0, 64]);
        assert_eq!(default_clut_256_rgba(0x07), [255, 255, 255, 64]);
        assert_eq!(default_clut_256_rgba(0x08), [0, 0, 0, 128]);
        assert_eq!(default_clut_256_rgba(0x10), [170, 0, 0, 255]);
        assert_eq!(default_clut_256_rgba(0x11), [255, 0, 0, 255]);
        assert_eq!(default_clut_256_rgba(0x80), [128, 128, 128, 255]);
        assert_eq!(default_clut_256_rgba(0xF7), [255, 255, 255, 255]);
        assert_eq!(default_clut_256_rgba(0xFF), [128, 128, 128, 255]);
    }

    /// The §10.1 section `code` falls in (Table 36), classified by its
    /// pseudocode branch.
    #[derive(Debug, PartialEq, Eq)]
    enum Section {
        HigherIntensity,
        TransparentSeventyFive,
        TransparentHundred,
        TransparentFifty,
        Light,
        ReducedIntensity,
    }

    fn section(code: u8) -> Section {
        let b = |i: u32| (code >> (7 - i)) & 1;
        let (b1, b2, b3, b4, b5, b6, b7, b8) = (b(0), b(1), b(2), b(3), b(4), b(5), b(6), b(7));
        if b1 == 0 && b5 == 0 {
            if b2 == 0 && b3 == 0 && b4 == 0 {
                if b6 == 0 && b7 == 0 && b8 == 0 {
                    Section::TransparentHundred
                } else {
                    Section::TransparentSeventyFive
                }
            } else {
                Section::HigherIntensity
            }
        } else if b1 == 0 {
            Section::TransparentFifty
        } else if b5 == 0 {
            Section::Light
        } else {
            Section::ReducedIntensity
        }
    }

    #[test]
    fn sections_have_the_counts_clause_10_1_states() {
        let mut reduced = 0;
        let mut higher = 0;
        let mut t75 = 0;
        let mut t100 = 0;
        let mut t50 = 0;
        let mut light = 0;
        for code in 0..=u8::MAX {
            match section(code) {
                Section::ReducedIntensity => reduced += 1,
                Section::HigherIntensity => higher += 1,
                Section::TransparentSeventyFive => t75 += 1,
                Section::TransparentHundred => t100 += 1,
                Section::TransparentFifty => t50 += 1,
                Section::Light => light += 1,
            }
        }
        assert_eq!(reduced, 64, "64 colours of reduced intensity 0 to 50 %");
        assert_eq!(higher, 56, "56 colours of higher intensity 0 % to 100 %");
        assert_eq!(t75, 7, "7 colours with 75 % transparency");
        assert_eq!(t100, 1, "1 colour with 100 % transparency");
        assert_eq!(t50, 64, "64 colours with 50 % transparency");
        assert_eq!(light, 64, "64 light colours");
    }
}
