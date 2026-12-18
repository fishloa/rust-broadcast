//! EBU Teletext (ETSI EN 300 706 V1.2.1) subtitle page decode.
//!
//! Cite: `private/specs-verified/dvb/timed-metadata/teletext-subtitles.md` (curated transcription of the sections
//! used here: §7.1 packet structure, §8.1/§8.2 FEC, §9.3.1 page header,
//! Table 2 control bits, §12.2 spacing attributes, §15.1-15.2 national option
//! selection, Table 35/36 Latin G0 character set; the Table 36 reading is in
//! `private/specs-verified/dvb/timed-metadata/teletext-national-options.md`).
//!
//! [`TeletextDataField`] carries the EN 301 775 VBI PES framing, a 42-byte
//! `txt_data_block` opaque to the carriage layer. This module owns the
//! EN 300 706 decode of that block, and [`PageAssembler`] composes one
//! `(magazine, page)` into display text:
//!
//! - [`decode_hamming_8_4`] / [`encode_hamming_8_4`] — the 4-data-bit +
//!   4-parity-bit code protecting packet addresses and page header fields
//!   (§8.2): single-bit errors corrected, double-bit errors rejected.
//! - `broadcast_common::parity::{strip_parity, set_odd_parity}` — the 7-data-bit + 1-parity
//!   code protecting displayable row bytes (§8.1): errors only *detected*
//!   (odd parity carries no correction capability), rendered as
//!   `'\u{FFFD}'`.
//! - [`NationalOption`] — the C12/C13/C14 national option sub-set selector
//!   (§15.1, Table 32's first ["Latin 0", Level-1-ambiguous] group, the
//!   interpretation clause 15.1 mandates at presentation Level 1). Every
//!   Table 36 row is a variant; the header can select the first seven.
//! - [`latin_g0_char`] — Table 35 (Latin G0 Primary Set, identical to 7-bit
//!   ASCII `0x20`-`0x7F` outside 13 reserved positions) + the Table 36
//!   substitutions at those positions for the page's national option.
//! - [`PacketAddress`] / [`decode_packet_address`] — the magazine + row
//!   number prefix common to every packet (§7.1.2).
//! - [`PageHeader`] / [`PageHeader::parse`] — the page header packet (`Y=0`,
//!   §9.3.1): page number, sub-code, and all eleven control bits (Table 2).
//! - [`PageAssembler`] — accumulates a single tracked `(magazine, page)`'s
//!   row packets (`Y=1..=24`) into display text ([`PageAssembler::display_text`]),
//!   applying the erase-page (C4) and inhibit-display (C10) control bits, and
//!   into styled rows ([`PageAssembler::styled_rows`]) with the EN 300 706
//!   §12.2 spacing attributes (Table 26) applied: [`StyledRow`], [`StyledSpan`],
//!   [`StyledCell`], [`TeletextStyle`], [`TeletextColour`], [`MosaicBlocks`]
//!   and [`MosaicLayout`]. A cell is text (G0 via [`latin_g0_char`]) or, in
//!   mosaics mode, a typed mosaics cell (G1); a raw code byte is never exposed.
//!   `private/specs-verified/dvb/timed-metadata/teletext-spacing-attributes.md`
//!   transcribes Table 26 (all 32 codes, Set-At/Set-After timing, start-of-row
//!   defaults, the four codes without response at Levels 1 and 1.5).
//!
//! # Documented losses (first pass, matching this crate's `cc-data`
//! extractors' lossy-by-design philosophy)
//!
//! - **No enhancement packets**: `X/26` (character/attribute overwrite),
//!   `X/27`/`X/28`/`M/29` (page linking, character-set re-designation, side
//!   panels, CLUTs) are not processed. Only basic Level-1 page composition
//!   (`X/0` header + `X/1`-`X/24` display rows) is decoded. ESC (1/B) therefore
//!   has no effect: it toggles between the G0 sets that X/28/0 Format 1,
//!   X/28/4, M/29/0 or M/29/4 define, none of which is decoded here.
//! - **Plain text keeps no styling**: [`PageAssembler::display_text`] renders
//!   every spacing-attribute control code (`0x00`-`0x1F`, §12.2) as a space;
//!   the styles are carried only by [`PageAssembler::styled_rows`]. Start Box
//!   and End Box are interpreted on both: a C5/C6 page displays only the
//!   boxed text.
//! - **Styled rows are Level 1 (Table 26)**: the four codes without response
//!   at Levels 1 and 1.5 (0/0 Alpha Black, 0/E Double Width, 0/F Double Size,
//!   1/0 Mosaics Black) leave a space and change nothing; flash is reported,
//!   not timed; and the row below a row containing double-height characters is
//!   not emitted (its transmitted characters are ignored, Table 26 0/D).
//! - **Sub-code ignored for page matching**: a page is matched by magazine +
//!   page number only; multi-subpage rotation (e.g. multi-language subtitle
//!   variants sharing one page number) is not distinguished.
//! - **National options**: only the Level 1 reading of C12-C14 (Table 32's
//!   first group); X/28 and M/29 designations are not processed.
use alloc::string::String;
use alloc::vec::Vec;

use crate::payload::{FRAMING_CODE_EBU, TXT_DATA_BLOCK_LEN, TeletextDataField};

/// Wire bit positions of the Hamming-8/4 protection bits P1-P4
/// (ETSI EN 300 706 §8.2, transmission order, LSB first).
const P1_BIT: u32 = 0;
const P2_BIT: u32 = 2;
const P3_BIT: u32 = 4;
const P4_BIT: u32 = 6;
/// Wire bit positions of the Hamming-8/4 data bits D1-D4.
const D1_BIT: u32 = 1;
const D2_BIT: u32 = 3;
const D3_BIT: u32 = 5;
const D4_BIT: u32 = 7;
/// Bit positions of D1-D4 inside the decoded nibble.
const D1_NIBBLE_BIT: u32 = 0;
const D2_NIBBLE_BIT: u32 = 1;
const D3_NIBBLE_BIT: u32 = 2;
const D4_NIBBLE_BIT: u32 = 3;
/// Wire bits in one Hamming-8/4 protected byte.
const HAMMING_BITS: u8 = 8;

/// Mask of the 3-bit national-option value C12-C14 (EN 300 706 Table 2).
const NATIONAL_OPTION_MASK: u8 = 0x7;
/// Bit positions of C12-C14 in the packed national-option value.
const C12_VALUE_BIT: u32 = 2;
const C13_VALUE_BIT: u32 = 1;

/// Mask of the 3-bit magazine field in a packet address (§7.1.2).
const MAGAZINE_MASK: u8 = 0x7;
/// Highest magazine number, which the all-zero magazine field denotes
/// (§9.3.1).
const MAGAZINE_HIGHEST: u8 = 8;
/// Bit position of the row's high bit, which shares the first address byte.
const ROW_HIGH_BIT: u32 = 3;
/// Shift of the row's low bits, which come from the second address byte.
const ROW_LOW_SHIFT: u32 = 1;

/// Mask of the multi-bit fields sharing a nibble with control bits
/// (§9.3.1): S2 is 3 bits, S4 is 2.
const S2_MASK: u8 = 0x7;
const S4_MASK: u8 = 0x3;
/// Bit positions of the control bits inside their decoded nibbles.
const C4_BIT: u32 = 3;
const C5_BIT: u32 = 2;
const C6_BIT: u32 = 3;
const C7_BIT: u32 = 0;
const C8_BIT: u32 = 1;
const C9_BIT: u32 = 2;
const C10_BIT: u32 = 3;
const C11_BIT: u32 = 0;
const C12_BIT: u32 = 1;
const C13_BIT: u32 = 2;
const C14_BIT: u32 = 3;
/// Shift of the page-tens nibble above the page-units nibble (§9.3.1.1).
const PAGE_TENS_SHIFT: u32 = 4;

/// Byte offsets of the page header's Hamming-8/4 fields inside a
/// `txt_data_block` (EN 300 706 §9.3.1, packet bytes 6-13).
const PAGE_UNITS_OFFSET: usize = 2;
const PAGE_TENS_OFFSET: usize = 3;
const S1_OFFSET: usize = 4;
const S2_C4_OFFSET: usize = 5;
const S3_OFFSET: usize = 6;
const S4_C5_C6_OFFSET: usize = 7;
const C7_C10_OFFSET: usize = 8;
const C11_C14_OFFSET: usize = 9;

/// The full-block glyph a reserved Table 35 position renders as.
const FULL_BLOCK: char = '\u{2588}';

/// Decode a Hamming-8/4 protected byte (ETSI EN 300 706 §8.2): bits 1,3,5,7
/// (transmission order, i.e. the LSB-first bit positions `0x01,0x04,0x10,0x40`)
/// are the protection bits P1-P4, bits 2,4,6,8 (`0x02,0x08,0x20,0x80`) carry
/// the 4 data bits D1-D4.
///
/// Implemented as a brute-force nearest-codeword search against
/// [`encode_hamming_8_4`] rather than a hand-derived syndrome table: the code
/// has minimum distance 4 (a (7,4) Hamming code extended with an overall
/// parity bit), so a 0-bit-error byte matches its own re-encoding exactly, a
/// single-bit error matches after flipping exactly one bit, and a
/// (rejected) double-bit error matches no single flip — this is
/// mathematically equivalent to the spec's "four odd parity tests A-D"
/// procedure and was cross-checked against it (see the crate tests below).
///
/// Returns the corrected 4-bit data nibble (`D1` in bit 0 .. `D4` in bit 3),
/// or `None` if the byte is not within Hamming distance 1 of any valid
/// codeword (an uncorrectable, "double error", byte per §8.2's decode table).
#[must_use]
pub fn decode_hamming_8_4(byte: u8) -> Option<u8> {
    let candidate = ((byte >> D1_BIT) & 1) << D1_NIBBLE_BIT
        | ((byte >> D2_BIT) & 1) << D2_NIBBLE_BIT
        | ((byte >> D3_BIT) & 1) << D3_NIBBLE_BIT
        | ((byte >> D4_BIT) & 1) << D4_NIBBLE_BIT;
    if encode_hamming_8_4(candidate) == byte {
        return Some(candidate);
    }
    for bit in 0..HAMMING_BITS {
        let flipped = byte ^ (1 << bit);
        let candidate = ((flipped >> D1_BIT) & 1) << D1_NIBBLE_BIT
            | ((flipped >> D2_BIT) & 1) << D2_NIBBLE_BIT
            | ((flipped >> D3_BIT) & 1) << D3_NIBBLE_BIT
            | ((flipped >> D4_BIT) & 1) << D4_NIBBLE_BIT;
        if encode_hamming_8_4(candidate) == flipped {
            return Some(candidate);
        }
    }
    None
}

/// Encode a 4-bit data nibble (`D1` in bit 0 .. `D4` in bit 3) as a
/// Hamming-8/4 protected byte, per the ETSI EN 300 706 §8.2 encoding
/// equations:
///
/// ```text
/// P1 = 1 ⊕ D1 ⊕ D3 ⊕ D4
/// P2 = 1 ⊕ D1 ⊕ D2 ⊕ D4
/// P3 = 1 ⊕ D1 ⊕ D2 ⊕ D3
/// P4 = 1 ⊕ P1 ⊕ D1 ⊕ P2 ⊕ D2 ⊕ P3 ⊕ D3 ⊕ D4
/// ```
///
/// with wire bit order (transmission order, LSB first) `P1 D1 P2 D2 P3 D3 P4 D4`.
/// Only the low 4 bits of `nibble` are used.
#[must_use]
pub fn encode_hamming_8_4(nibble: u8) -> u8 {
    let d1 = (nibble >> D1_NIBBLE_BIT) & 1;
    let d2 = (nibble >> D2_NIBBLE_BIT) & 1;
    let d3 = (nibble >> D3_NIBBLE_BIT) & 1;
    let d4 = (nibble >> D4_NIBBLE_BIT) & 1;
    let p1 = 1 ^ d1 ^ d3 ^ d4;
    let p2 = 1 ^ d1 ^ d2 ^ d4;
    let p3 = 1 ^ d1 ^ d2 ^ d3;
    let p4 = 1 ^ p1 ^ d1 ^ p2 ^ d2 ^ p3 ^ d3 ^ d4;
    (p1 << P1_BIT)
        | (d1 << D1_BIT)
        | (p2 << P2_BIT)
        | (d2 << D2_BIT)
        | (p3 << P3_BIT)
        | (d3 << D3_BIT)
        | (p4 << P4_BIT)
        | (d4 << D4_BIT)
}

/// The C12/C13/C14 "National Option Character Subset" selector (ETSI
/// EN 300 706 Table 2, page header control bits) — decoded per Table 32's
/// first group (`0000XXX`, "Latin 0"), which clause 15.1 states is the
/// interpretation at presentation Level 1 ("the national option sub-set in
/// use on the page is defined by the C12, C13 and C14 control bits in the
/// page header alone").
///
/// [`latin_g0_char`] applies the Table 36 substitutions of the option in
/// force; a [`NationalOption::Reserved`] value substitutes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum NationalOption {
    /// `000` — English.
    English,
    /// `001` — German.
    German,
    /// `010` — Swedish/Finnish/Hungarian.
    SwedishFinnishHungarian,
    /// `011` — Italian.
    Italian,
    /// `100` — French.
    French,
    /// `101` — Portuguese/Spanish.
    PortugueseSpanish,
    /// `110` — Czech/Slovak.
    CzechSlovak,
    /// Polish (Table 36). Not selectable by C12-C14 at Level 1 (Table 32
    /// places it in a later group), kept so every Table 36 row is addressable.
    Polish,
    /// Rumanian (Table 36); not selectable by C12-C14 at Level 1.
    Rumanian,
    /// Turkish (Table 36); not selectable by C12-C14 at Level 1.
    Turkish,
    /// Serbian/Croatian/Slovenian (Table 36); not selectable by C12-C14 at
    /// Level 1.
    SerbianCroatianSlovenian,
    /// Estonian (Table 36); not selectable by C12-C14 at Level 1.
    Estonian,
    /// Lettish/Lithuanian (Table 36); not selectable by C12-C14 at Level 1.
    LettishLithuanian,
    /// `111` — reserved (Table 32's first group defines no option here); the
    /// raw 3-bit value is retained.
    Reserved(u8),
}

impl NationalOption {
    /// Decode from the packed 3-bit value `(c12 << 2) | (c13 << 1) | c14`.
    #[must_use]
    pub fn from_bits(v: u8) -> Self {
        match v & NATIONAL_OPTION_MASK {
            0 => NationalOption::English,
            1 => NationalOption::German,
            2 => NationalOption::SwedishFinnishHungarian,
            3 => NationalOption::Italian,
            4 => NationalOption::French,
            5 => NationalOption::PortugueseSpanish,
            6 => NationalOption::CzechSlovak,
            other => NationalOption::Reserved(other),
        }
    }

    /// Spec token (issue #204 label convention).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            NationalOption::English => "English",
            NationalOption::German => "German",
            NationalOption::SwedishFinnishHungarian => "Swedish/Finnish/Hungarian",
            NationalOption::Italian => "Italian",
            NationalOption::French => "French",
            NationalOption::PortugueseSpanish => "Portuguese/Spanish",
            NationalOption::CzechSlovak => "Czech/Slovak",
            NationalOption::Polish => "Polish",
            NationalOption::Rumanian => "Rumanian",
            NationalOption::Turkish => "Turkish",
            NationalOption::SerbianCroatianSlovenian => "Serbian/Croatian/Slovenian",
            NationalOption::Estonian => "Estonian",
            NationalOption::LettishLithuanian => "Lettish/Lithuanian",
            NationalOption::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(NationalOption, Reserved);

/// Decode one Latin G0 (Table 35) code position (`0x20`-`0x7F`) to its
/// display character, applying the Table 36 national-option substitution of
/// `option` at the 13 reserved positions. The glyph chart is an image in the
/// spec; the reading is recorded in
/// `private/specs-verified/dvb/timed-metadata/teletext-national-options.md`.
///
/// Codes below `0x20` are Level-1 spacing attributes (clause 12.2); each
/// occupies a character cell displayed as a SPACE, so they decode to a space
/// here (the box attributes are interpreted by the row renderer, not here).
/// Code `0x7F` is the Level-1 "reserved position" full block (Table 35
/// note 4), rendered as `'\u{2588}'` (FULL BLOCK). A [`NationalOption::Reserved`]
/// option substitutes nothing and yields the base ASCII glyph.
#[must_use]
pub fn latin_g0_char(code: u8, option: NationalOption) -> char {
    let code = code & CODE_MASK_7BIT;
    if code < FIRST_GRAPHIC_CODE {
        return ' ';
    }
    if code == FULL_BLOCK_CODE {
        return FULL_BLOCK;
    }
    if let Some(subset) = national_subset(option)
        && let Some(slot) = NATIONAL_POSITIONS.iter().position(|&p| p == code)
    {
        return subset[slot];
    }
    code as char
}

const CODE_MASK_7BIT: u8 = 0x7F;
const FIRST_GRAPHIC_CODE: u8 = 0x20;
const FULL_BLOCK_CODE: u8 = 0x7F;

/// Spacing attribute 0/A, End Box (EN 300 706 clause 12.2, Table 26).
const END_BOX: u8 = 0x0A;
/// Spacing attribute 0/B, Start Box (EN 300 706 clause 12.2, Table 26).
const START_BOX: u8 = 0x0B;

/// The 13 Table 35 code positions a national option replaces, in the column
/// order of Table 36 (2/3 2/4 4/0 5/B 5/C 5/D 5/E 5/F 6/0 7/B 7/C 7/D 7/E).
const NATIONAL_POSITIONS: [u8; 13] = [
    0x23, 0x24, 0x40, 0x5B, 0x5C, 0x5D, 0x5E, 0x5F, 0x60, 0x7B, 0x7C, 0x7D, 0x7E,
];

type NationalSubset = [char; NATIONAL_POSITIONS.len()];

const CZECH_SLOVAK: NationalSubset = [
    '#', 'ů', 'č', 'ť', 'ž', 'ý', 'í', 'ř', 'é', 'á', 'ě', 'ú', 'š',
];
const ENGLISH: NationalSubset = [
    '£', '$', '@', '←', '½', '→', '↑', '#', '\u{2015}', '¼', '\u{2016}', '¾', '÷',
];
const ESTONIAN: NationalSubset = [
    '#', 'õ', 'Š', 'Ä', 'Ö', 'Ž', 'Ü', 'Õ', 'š', 'ä', 'ö', 'ž', 'ü',
];
const FRENCH: NationalSubset = [
    'é', 'ï', 'à', 'ë', 'ê', 'ù', 'î', '#', 'è', 'â', 'ô', 'û', 'ç',
];
const GERMAN: NationalSubset = [
    '#', '$', '§', 'Ä', 'Ö', 'Ü', '^', '_', '°', 'ä', 'ö', 'ü', 'ß',
];
const ITALIAN: NationalSubset = [
    '£', '$', 'é', '°', 'ç', '→', '↑', '#', 'ù', 'à', 'ò', 'è', 'ì',
];
const LETTISH_LITHUANIAN: NationalSubset = [
    '#', '$', 'Š', 'ė', 'ę', 'Ž', 'č', 'ū', 'š', 'ą', 'ų', 'ž', 'į',
];
const POLISH: NationalSubset = [
    '#', 'ń', 'ą', 'Ż', 'Ś', 'Ł', 'ć', 'ó', 'ę', 'ż', 'ś', 'ł', 'ź',
];
const PORTUGUESE_SPANISH: NationalSubset = [
    'ç', '$', '¡', 'á', 'é', 'í', 'ó', 'ú', '¿', 'ü', 'ñ', 'è', 'à',
];
const RUMANIAN: NationalSubset = [
    '#', '¤', 'Ţ', 'Â', 'Ş', 'Ă', 'Î', 'ı', 'ţ', 'â', 'ş', 'ă', 'î',
];
const SERBIAN_CROATIAN_SLOVENIAN: NationalSubset = [
    '#', 'Ë', 'Č', 'Ć', 'Ž', 'Đ', 'Š', 'ë', 'č', 'ć', 'ž', 'đ', 'š',
];
const SWEDISH_FINNISH_HUNGARIAN: NationalSubset = [
    '#', '¤', 'É', 'Ä', 'Ö', 'Å', 'Ü', '_', 'é', 'ä', 'ö', 'å', 'ü',
];
const TURKISH: NationalSubset = [
    '\u{20BA}', 'ğ', 'İ', 'Ş', 'Ö', 'Ç', 'Ü', 'Ğ', 'ı', 'ş', 'ö', 'ç', 'ü',
];

fn national_subset(option: NationalOption) -> Option<&'static NationalSubset> {
    Some(match option {
        NationalOption::English => &ENGLISH,
        NationalOption::German => &GERMAN,
        NationalOption::SwedishFinnishHungarian => &SWEDISH_FINNISH_HUNGARIAN,
        NationalOption::Italian => &ITALIAN,
        NationalOption::French => &FRENCH,
        NationalOption::PortugueseSpanish => &PORTUGUESE_SPANISH,
        NationalOption::CzechSlovak => &CZECH_SLOVAK,
        NationalOption::Polish => &POLISH,
        NationalOption::Rumanian => &RUMANIAN,
        NationalOption::Turkish => &TURKISH,
        NationalOption::SerbianCroatianSlovenian => &SERBIAN_CROATIAN_SLOVENIAN,
        NationalOption::Estonian => &ESTONIAN,
        NationalOption::LettishLithuanian => &LETTISH_LITHUANIAN,
        NationalOption::Reserved(_) => return None,
    })
}

/// The magazine + row number packet address prefix common to every Teletext
/// packet (ETSI EN 300 706 §7.1.2): 2 bytes, both Hamming-8/4 coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketAddress {
    /// Magazine number, `1..=8` (a packet address magazine field of `0`
    /// denotes magazine 8 — §3, "magazine number 8").
    pub magazine: u8,
    /// Packet number `Y`, `0..=31` (`0` = page header, `1..=25` = display
    /// rows, `26..=31` = non-displayable enhancement packets).
    pub row: u8,
}

/// Decode the 2-byte packet address prefix (`txt_data_block[0..2]` of a
/// [`TeletextDataField`] — EN 300 706 bytes 4-5, since
/// `txt_data_block` starts after the clock-run-in/framing-code).
///
/// Returns `None` if either byte is an uncorrectable (double-bit-error)
/// Hamming-8/4 byte; the packet is then silently ignored by
/// `PageAssembler` (a robustness choice, not a spec requirement).
#[must_use]
pub fn decode_packet_address(b4: u8, b5: u8) -> Option<PacketAddress> {
    let n4 = decode_hamming_8_4(b4)?;
    let n5 = decode_hamming_8_4(b5)?;
    let mag_field = n4 & MAGAZINE_MASK;
    let magazine = if mag_field == 0 {
        MAGAZINE_HIGHEST
    } else {
        mag_field
    };
    let y0 = (n4 >> ROW_HIGH_BIT) & 1;
    let row = y0 | (n5 << ROW_LOW_SHIFT);
    Some(PacketAddress { magazine, row })
}

/// A decoded page header packet (`Y = 0`, ETSI EN 300 706 §9.3.1): page
/// address, sub-code, and all eleven control bits (Table 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageHeader {
    /// Page number, `Pt << 4 | Pu` (§9.3.1.1; both nibbles `0x0`-`0xF`).
    pub page: u8,
    /// Page sub-code element S1 (§9.3.1.2, byte 8; `0x0`-`0xF`).
    pub s1: u8,
    /// Page sub-code element S2 (byte 9 bits 2/4/6; `0x0`-`0x7`).
    pub s2: u8,
    /// Page sub-code element S3 (byte 10; `0x0`-`0xF`).
    pub s3: u8,
    /// Page sub-code element S4 (byte 11 bits 2/4; `0x0`-`0x3`).
    pub s4: u8,
    /// C4 Erase Page.
    pub erase_page: bool,
    /// C5 Newsflash.
    pub newsflash: bool,
    /// C6 Subtitle.
    pub subtitle: bool,
    /// C7 Suppress Header (row 0 not displayed).
    pub suppress_header: bool,
    /// C8 Update Indicator.
    pub update_indicator: bool,
    /// C9 Interrupted Sequence.
    pub interrupted_sequence: bool,
    /// C10 Inhibit Display (rows 1-24 not displayed).
    pub inhibit_display: bool,
    /// C11 Magazine Serial (`true` = serial mode, `false` = parallel mode).
    pub magazine_serial: bool,
    /// C12/C13/C14 National Option Character Subset.
    pub national_option: NationalOption,
}

impl PageHeader {
    /// Decode a page header from the 8 Hamming-8/4 bytes at
    /// `txt_data_block[2..10]` (EN 300 706 bytes 6-13 — the 2 bytes of
    /// packet address precede these). Returns `None` if any of the 8 bytes
    /// is an uncorrectable Hamming-8/4 byte.
    #[must_use]
    pub fn parse(txt_data_block: &[u8; TXT_DATA_BLOCK_LEN]) -> Option<PageHeader> {
        let page_units = decode_hamming_8_4(txt_data_block[PAGE_UNITS_OFFSET])?;
        let page_tens = decode_hamming_8_4(txt_data_block[PAGE_TENS_OFFSET])?;
        let s1 = decode_hamming_8_4(txt_data_block[S1_OFFSET])?;
        let n_s2_c4 = decode_hamming_8_4(txt_data_block[S2_C4_OFFSET])?;
        let s3 = decode_hamming_8_4(txt_data_block[S3_OFFSET])?;
        let n_s4_c5_c6 = decode_hamming_8_4(txt_data_block[S4_C5_C6_OFFSET])?;
        let n_c7_c10 = decode_hamming_8_4(txt_data_block[C7_C10_OFFSET])?;
        let n_c11_c14 = decode_hamming_8_4(txt_data_block[C11_C14_OFFSET])?;

        let s2 = n_s2_c4 & S2_MASK;
        let c4 = (n_s2_c4 >> C4_BIT) & 1;
        let s4 = n_s4_c5_c6 & S4_MASK;
        let c5 = (n_s4_c5_c6 >> C5_BIT) & 1;
        let c6 = (n_s4_c5_c6 >> C6_BIT) & 1;
        let c7 = (n_c7_c10 >> C7_BIT) & 1;
        let c8 = (n_c7_c10 >> C8_BIT) & 1;
        let c9 = (n_c7_c10 >> C9_BIT) & 1;
        let c10 = (n_c7_c10 >> C10_BIT) & 1;
        let c11 = (n_c11_c14 >> C11_BIT) & 1;
        let c12 = (n_c11_c14 >> C12_BIT) & 1;
        let c13 = (n_c11_c14 >> C13_BIT) & 1;
        let c14 = (n_c11_c14 >> C14_BIT) & 1;

        Some(PageHeader {
            page: (page_tens << PAGE_TENS_SHIFT) | page_units,
            s1,
            s2,
            s3,
            s4,
            erase_page: c4 != 0,
            newsflash: c5 != 0,
            subtitle: c6 != 0,
            suppress_header: c7 != 0,
            update_indicator: c8 != 0,
            interrupted_sequence: c9 != 0,
            inhibit_display: c10 != 0,
            magazine_serial: c11 != 0,
            national_option: NationalOption::from_bits(
                (c12 << C12_VALUE_BIT) | (c13 << C13_VALUE_BIT) | c14,
            ),
        })
    }
}

const ROW_LEN: usize = 40;
const DISPLAY_ROWS: usize = 24;
const ROW_PAYLOAD_START: usize = 2;

/// One display row's 40 columns after odd-parity decode (§8.1): `Some` holds
/// the 7-bit code, `None` a byte that failed its parity check.
type RowCodes = [Option<u8>; ROW_LEN];

fn decode_row_codes(txt_data_block: &[u8; TXT_DATA_BLOCK_LEN]) -> RowCodes {
    let mut codes = [None; ROW_LEN];
    for (slot, &b) in codes
        .iter_mut()
        .zip(&txt_data_block[ROW_PAYLOAD_START..ROW_PAYLOAD_START + ROW_LEN])
    {
        *slot = broadcast_common::parity::strip_parity(b);
    }
    codes
}

fn push_code(out: &mut String, code: Option<u8>, option: NationalOption, attributes: &mut usize) {
    match code {
        Some(code) => {
            if code < FIRST_GRAPHIC_CODE {
                *attributes += 1;
            }
            out.push(latin_g0_char(code, option));
        }
        None => out.push('\u{FFFD}'),
    }
}

/// A rendered row: its text and how many control codes (colour, flash, size,
/// concealment and the like) it carried inside the displayed area, each of
/// which renders as a space.
struct RenderedRow {
    text: String,
    attributes: usize,
}

/// Render one row. On a boxed (C5 newsflash / C6 subtitle) page only the
/// columns after a Start Box and before the next End Box are displayed
/// (clause 12.2, Table 26, attributes 0/A and 0/B: "characters outside this
/// area are not displayed"; both reset at the start of a row); the two
/// attribute cells and the padding at the box edges are not text and are
/// trimmed; successive boxes on one row are separated by a single space. On any other page the whole row is rendered, trailing spaces
/// trimmed.
fn render_row(codes: &RowCodes, option: NationalOption, boxed_page: bool) -> RenderedRow {
    let mut out = String::with_capacity(ROW_LEN);
    let mut attributes = 0;
    if boxed_page {
        let mut in_box = false;
        for &code in codes {
            match code {
                Some(START_BOX) => {
                    if !in_box && !out.is_empty() && !out.ends_with(' ') {
                        out.push(' ');
                    }
                    in_box = true;
                }
                Some(END_BOX) => in_box = false,
                _ if in_box => push_code(&mut out, code, option, &mut attributes),
                _ => {}
            }
        }
        RenderedRow {
            text: out.trim().into(),
            attributes,
        }
    } else {
        for &code in codes {
            push_code(&mut out, code, option, &mut attributes);
        }
        RenderedRow {
            text: out.trim_end().into(),
            attributes,
        }
    }
}

/// Accumulates one tracked `(magazine, page)`'s row packets into display
/// text (ETSI EN 300 706 §7.2.1: a page's body is its header packet plus all
/// subsequent `Y=1..=24` packets in the same magazine, up to the next page
/// header).
#[derive(Debug, Clone)]
pub struct PageAssembler {
    magazine: u8,
    page: u8,
    /// Whether the magazine's most-recently-seen header packet matched
    /// `(magazine, page)` — row packets in a magazine belong to whichever
    /// page was last headed, per §7.2.1.
    active: bool,
    inhibited: bool,
    boxed_page: bool,
    national_option: NationalOption,
    /// Whether the service is in serial transmission mode: C11 of the header
    /// that began the tracked page's current transmission (Table 2). In serial
    /// mode the transmission is terminated by the next page header of any
    /// magazine, in parallel mode by the next header of the same magazine
    /// (§7.2.1).
    serial: bool,
    /// The decoded header packet that began the tracked page's current
    /// transmission.
    header: Option<PageHeader>,
    /// Index `0` = row 1 .. index `23` = row 24.
    rows: [Option<RowCodes>; DISPLAY_ROWS],
}

/// One completed transmission of the tracked page (EN 300 706 §7.2.1): "The
/// transmission of a given page begins with, and includes, its page header
/// packet. It is terminated by and excludes the next page header packet
/// having the same magazine address in parallel transmission mode, or any
/// magazine address in serial transmission mode."
///
/// The rows are the page as it stood at the end of that transmission — the
/// header that terminates it has not been applied, so an erase-page C4 on
/// that header does not empty the page that just completed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedPage {
    header: PageHeader,
    rows: Vec<StyledRow>,
}

impl CompletedPage {
    /// The decoded page header packet that began the transmission.
    #[must_use]
    pub fn header(&self) -> &PageHeader {
        &self.header
    }

    /// The page's styled rows at the end of the transmission
    /// ([`PageAssembler::styled_rows`] of the page before the terminating
    /// header).
    #[must_use]
    pub fn rows(&self) -> &[StyledRow] {
        &self.rows
    }
}

impl PageAssembler {
    /// A new assembler tracking the given `(magazine, page)` (magazine
    /// `1..=8`; page `Pt << 4 | Pu`, e.g. `0x88` for the common "page 888"
    /// subtitle convention).
    #[must_use]
    pub fn new(magazine: u8, page: u8) -> Self {
        PageAssembler {
            magazine,
            page,
            active: false,
            inhibited: false,
            boxed_page: false,
            national_option: NationalOption::English,
            serial: false,
            header: None,
            rows: [None; DISPLAY_ROWS],
        }
    }

    /// Feed one data field. Returns the completed transmission of the tracked
    /// page when this field is the page header that terminates it
    /// (EN 300 706 §7.2.1), else `None`.
    ///
    /// Fields of another magazine (in parallel mode), of another page, of a
    /// row outside `Y=1..=24`, or whose `framing_code` is not the EBU one are
    /// ignored. Page termination follows §7.2.1: the next page header packet
    /// having the same magazine address in parallel transmission mode (C11 =
    /// 0), or any magazine address in serial transmission mode (C11 = 1). The
    /// Table 2 wording ("with a different page number") is not followed: a
    /// header for the same magazine and page number still begins the next
    /// transmission of that page and terminates its previous one, which is how
    /// a page's repeated transmissions are delimited on air. A header that
    /// does not decode still terminates a transmission in progress, since the
    /// page in transmission is then unknown.
    ///
    /// # Which C11 decides the mode
    ///
    /// Table 2 states "The same setting shall be used for all page headers in
    /// the service", so the serial/parallel mode is taken from C11 of the
    /// header that began the tracked page's transmission. A header whose
    /// address bytes do not decode as a packet address cannot be attributed to
    /// any magazine and is ignored.
    pub fn push(&mut self, field: &TeletextDataField) -> Option<CompletedPage> {
        if field.framing_code != FRAMING_CODE_EBU {
            return None;
        }
        // EN 300 706 transmits each byte of the magazine/packet address and
        // data block LSB-first (§7.1.2/§8.1/§8.2's "bslbf" fields, EN 301 775
        // §4.5) — `txt_data_block_logical()` undoes that wire order; run
        // Hamming-8/4 / odd-parity decode (which assume the spec's bit order
        // directly) against its output, not the raw `txt_data_block`.
        let block: [u8; TXT_DATA_BLOCK_LEN] = field.txt_data_block_logical();
        let block = &block;
        let addr = decode_packet_address(block[0], block[1])?;
        if addr.row == 0 {
            return self.push_header(addr.magazine, block);
        }
        if addr.magazine != self.magazine {
            return None;
        }
        if !self.active || usize::from(addr.row) > DISPLAY_ROWS {
            return None;
        }
        self.rows[usize::from(addr.row) - 1] = Some(decode_row_codes(block));
        None
    }

    /// Handle a page header packet (`Y = 0`) of magazine `magazine`: decide
    /// whether it terminates the tracked page's transmission (returning the
    /// completed page), then begin the next transmission if it is the tracked
    /// page.
    ///
    /// §7.2.1: in parallel transmission mode (C11 = 0) a page is terminated
    /// by the next page header having the same magazine address; in serial
    /// mode (C11 = 1) by the next page header of any magazine. The mode is
    /// C11 of the header that began the tracked page's transmission (Table 2:
    /// "The same setting shall be used for all page headers in the service").
    fn push_header(
        &mut self,
        magazine: u8,
        block: &[u8; TXT_DATA_BLOCK_LEN],
    ) -> Option<CompletedPage> {
        let terminates = self.serial || magazine == self.magazine;
        if !terminates {
            return None;
        }
        let completed = self.active_page();
        if magazine != self.magazine {
            if self.serial {
                self.active = false;
                self.header = None;
            }
            return completed;
        }
        let Some(header) = PageHeader::parse(block) else {
            self.active = false;
            self.header = None;
            return completed;
        };
        self.active = header.page == self.page;
        if self.active {
            if header.erase_page {
                self.rows = [None; DISPLAY_ROWS];
            }
            self.inhibited = header.inhibit_display;
            self.boxed_page = header.subtitle || header.newsflash;
            self.national_option = header.national_option;
            self.serial = header.magazine_serial;
            self.header = Some(header);
        } else {
            self.header = None;
        }
        completed
    }

    /// The tracked page as it currently stands, as a [`CompletedPage`], when
    /// a transmission is in progress.
    fn active_page(&self) -> Option<CompletedPage> {
        let header = self.header?;
        if !self.active {
            return None;
        }
        Some(CompletedPage {
            header,
            rows: self.styled_rows(),
        })
    }

    /// The currently displayed subtitle text: non-empty rows 1-24 as rendered
    /// by the Level-1 row renderer, in row order, joined with `\n`. Empty if the page
    /// is currently inhibited (C10) or no row is non-empty.
    #[must_use]
    pub fn display_text(&self) -> String {
        if self.inhibited {
            return String::new();
        }
        let lines: Vec<String> = self
            .rows
            .iter()
            .flatten()
            .map(|codes| render_row(codes, self.national_option, self.boxed_page).text)
            .filter(|r| !r.is_empty())
            .collect();
        lines.join("\n")
    }

    /// How many control codes (colour, flash, size, concealment and the
    /// like) sit inside the displayed area of the rows
    /// [`display_text`](Self::display_text) renders. Each is shown as a
    /// space: the text is plain, the attribute is not carried. `0` when the
    /// page is inhibited.
    #[must_use]
    pub fn unrendered_attributes(&self) -> usize {
        if self.inhibited {
            return 0;
        }
        self.rows
            .iter()
            .flatten()
            .map(|codes| render_row(codes, self.national_option, self.boxed_page))
            .filter(|r| !r.text.is_empty())
            .map(|r| r.attributes)
            .sum()
    }

    /// The page's displayed rows with the Level-1 spacing attributes of
    /// EN 300 706 §12.2 (Table 26) applied, in row order. Empty when the page
    /// is inhibited (C10) or no row displays anything.
    ///
    /// Each [`StyledRow`] is one transmitted row that displays at least one
    /// cell; its [`StyledSpan`]s are runs of adjacent displayed cells sharing
    /// one style. A trailing cell that is a space in the start-of-row
    /// background is not emitted, and a row whose displayed cells are all
    /// such spaces is not emitted (the same rows [`display_text`](Self::display_text)
    /// keeps).
    #[must_use]
    pub fn styled_rows(&self) -> Vec<StyledRow> {
        if self.inhibited {
            return Vec::new();
        }
        let suppressed = double_height_suppressed_rows(&self.rows);
        let mut out = Vec::new();
        for (index, codes) in self.rows.iter().enumerate() {
            let Some(codes) = codes else {
                continue;
            };
            if suppressed[index] {
                continue;
            }
            let row_number = row_number_of(index);
            if let Some(spans) = render_styled_row(codes, self.national_option, self.boxed_page) {
                out.push(StyledRow {
                    row: row_number,
                    spans,
                });
            }
        }
        out
    }
}

/// A foreground or background colour of a Level-1 teletext cell: the eight
/// colours named by EN 300 706 §12.2 Table 26, shared by the alpha colour
/// codes (0/0 to 0/7), the mosaic colour codes (1/0 to 1/7), the
/// start-of-row foreground default (White) and the background default
/// (Black).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum TeletextColour {
    /// Black: 0/0 Alpha Black, 1/0 Mosaics Black; the start-of-row background
    /// default (1/C).
    Black,
    /// Red: 0/1, 1/1.
    Red,
    /// Green: 0/2, 1/2.
    Green,
    /// Yellow: 0/3, 1/3.
    Yellow,
    /// Blue: 0/4, 1/4.
    Blue,
    /// Magenta: 0/5, 1/5.
    Magenta,
    /// Cyan: 0/6, 1/6.
    Cyan,
    /// White: 0/7, 1/7; the start-of-row foreground default.
    White,
}

impl TeletextColour {
    /// Spec token, the Table 26 colour name (e.g. `"Yellow"`).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            TeletextColour::Black => "Black",
            TeletextColour::Red => "Red",
            TeletextColour::Green => "Green",
            TeletextColour::Yellow => "Yellow",
            TeletextColour::Blue => "Blue",
            TeletextColour::Magenta => "Magenta",
            TeletextColour::Cyan => "Cyan",
            TeletextColour::White => "White",
        }
    }

    /// The colour of colour-code index `0..=7` (0 Black .. 7 White).
    fn from_index(index: u8) -> TeletextColour {
        match index & COLOUR_INDEX_MASK {
            0 => TeletextColour::Black,
            1 => TeletextColour::Red,
            2 => TeletextColour::Green,
            3 => TeletextColour::Yellow,
            4 => TeletextColour::Blue,
            5 => TeletextColour::Magenta,
            6 => TeletextColour::Cyan,
            _ => TeletextColour::White,
        }
    }
}
broadcast_core::impl_spec_display!(TeletextColour);

/// The low three bits of a colour code, its colour-table index.
const COLOUR_INDEX_MASK: u8 = 0x7;

/// The six graphic blocks of one G1 mosaics character (EN 300 706 §12.2,
/// mosaic colour code text): for the G1 columns 2, 3, 6 and 7, bits 1, 2, 3,
/// 4, 5 and 7 set the top left, top right, middle left, middle right, lower
/// left and lower right blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct MosaicBlocks {
    /// Top-left block (G1 code bit 1).
    pub top_left: bool,
    /// Top-right block (bit 2).
    pub top_right: bool,
    /// Middle-left block (bit 3).
    pub middle_left: bool,
    /// Middle-right block (bit 4).
    pub middle_right: bool,
    /// Lower-left block (bit 5).
    pub lower_left: bool,
    /// Lower-right block (bit 7).
    pub lower_right: bool,
}

impl MosaicBlocks {
    /// The blocks of a G1 mosaic character code (`0x20..=0x7F`): bits 1-5 and
    /// 7 of the code (§12.2).
    #[must_use]
    pub fn from_code(code: u8) -> Self {
        MosaicBlocks {
            top_left: code & MOSAIC_TOP_LEFT_BIT != 0,
            top_right: code & MOSAIC_TOP_RIGHT_BIT != 0,
            middle_left: code & MOSAIC_MIDDLE_LEFT_BIT != 0,
            middle_right: code & MOSAIC_MIDDLE_RIGHT_BIT != 0,
            lower_left: code & MOSAIC_LOWER_LEFT_BIT != 0,
            lower_right: code & MOSAIC_LOWER_RIGHT_BIT != 0,
        }
    }

    /// Whether all six blocks are set (the full-block G1 character 7/F).
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.top_left
            && self.top_right
            && self.middle_left
            && self.middle_right
            && self.lower_left
            && self.lower_right
    }
}

/// G1 mosaic code bits 1-5 and 7 (§12.2).
const MOSAIC_TOP_LEFT_BIT: u8 = 0x01;
const MOSAIC_TOP_RIGHT_BIT: u8 = 0x02;
const MOSAIC_MIDDLE_LEFT_BIT: u8 = 0x04;
const MOSAIC_MIDDLE_RIGHT_BIT: u8 = 0x08;
const MOSAIC_LOWER_LEFT_BIT: u8 = 0x10;
const MOSAIC_LOWER_RIGHT_BIT: u8 = 0x40;
/// G1 mosaic code bit 6, which marks a character adoptable as the held mosaic
/// (Table 26, 1/E: "the most recent mosaics character with bit 6 = '1' in its
/// code on that row").
const MOSAIC_HELD_BIT: u8 = 0x20;

/// How the six blocks of a G1 mosaic are drawn, per the mosaic graphic
/// control codes 1/9 and 1/A (Table 26).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum MosaicLayout {
    /// 1/9 Contiguous Mosaic Graphics: the blocks adjoin one another (the
    /// start-of-row default).
    Contiguous,
    /// 1/A Separated Mosaic Graphics: each block is surrounded by a border of
    /// the background colour.
    Separated,
}

impl MosaicLayout {
    /// Spec token (Table 26: `"Contiguous Mosaic Graphics"` /
    /// `"Separated Mosaic Graphics"`).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            MosaicLayout::Contiguous => "Contiguous Mosaic Graphics",
            MosaicLayout::Separated => "Separated Mosaic Graphics",
        }
    }
}
broadcast_core::impl_spec_display!(MosaicLayout);

/// The content of one displayed teletext cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum StyledCell {
    /// An alphanumeric character from the Latin G0 set of the page's national
    /// option ([`latin_g0_char`]); `' '` for a cell that displays as a space
    /// (attribute cells, concealed cells, G0 spaces).
    Char(char),
    /// A G1 mosaics character, in the mosaic graphics layout selected at that
    /// cell.
    Mosaic {
        /// Which of the six blocks are set.
        blocks: MosaicBlocks,
        /// Whether the blocks are contiguous or separated.
        layout: MosaicLayout,
    },
}

/// The style of one displayed teletext cell (EN 300 706 §12.2, Table 26).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct TeletextStyle {
    /// Foreground colour (0/0-0/7 alpha, 1/0-1/7 mosaic; White at the start
    /// of a row).
    pub foreground: TeletextColour,
    /// Background colour (1/C black, 1/D adopts the foreground; Black at the
    /// start of a row).
    pub background: TeletextColour,
    /// 0/8 Flash: the foreground alternates with the background until 0/9
    /// Steady or the start of a new row.
    pub flash: bool,
    /// 1/8 Conceal: the following characters, up to a colour code or the end
    /// of the row, are displayed as spaces.
    pub conceal: bool,
    /// 0/D Double Height: the following characters are stretched into the
    /// row below.
    pub double_height: bool,
}

/// A run of adjacent displayed cells of one teletext row sharing one style.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StyledSpan {
    start_col: u8,
    cells: Vec<StyledCell>,
    style: TeletextStyle,
}

impl StyledSpan {
    /// Start column, `0..=39` (column 0 is the first character cell).
    #[must_use]
    pub fn start_col(&self) -> u8 {
        self.start_col
    }

    /// The cells' content, one entry per column of the run.
    #[must_use]
    pub fn cells(&self) -> &[StyledCell] {
        &self.cells
    }

    /// The style shared by every cell in the run.
    #[must_use]
    pub fn style(&self) -> &TeletextStyle {
        &self.style
    }

    /// How many columns the run spans.
    #[must_use]
    pub fn width(&self) -> usize {
        self.cells.len()
    }
}

/// One displayed teletext row: its display row number and its styled spans.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StyledRow {
    row: u8,
    spans: Vec<StyledSpan>,
}

impl StyledRow {
    /// Display row number, `1..=24` (row 0 is the page header).
    #[must_use]
    pub fn row(&self) -> u8 {
        self.row
    }

    /// Runs of adjacent displayed cells, in column order, covering the row's
    /// displayed cells up to its last cell that is not a trailing start-of-row
    /// background space.
    #[must_use]
    pub fn spans(&self) -> &[StyledSpan] {
        &self.spans
    }

    /// The row's displayed cells as text in column order: each
    /// [`StyledCell::Char`] is its character and a mosaics cell is `' '`.
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = String::new();
        for cell in self.spans.iter().flat_map(|s| &s.cells) {
            out.push(match cell {
                StyledCell::Char(c) => *c,
                StyledCell::Mosaic { .. } => ' ',
            });
        }
        out
    }
}

/// The start-of-row background colour: 1/C Black Background is the default.
const DEFAULT_BACKGROUND: TeletextColour = TeletextColour::Black;
/// The start-of-row foreground colour: 0/7 Alpha White is the Table 26
/// default.
const DEFAULT_FOREGROUND: TeletextColour = TeletextColour::White;

/// Table 26 alpha colour codes 0/0 to 0/7.
const ALPHA_COLOUR_FIRST: u8 = 0x00;
const ALPHA_COLOUR_LAST: u8 = 0x07;
/// Table 26 mosaic colour codes 1/0 to 1/7.
const MOSAIC_COLOUR_FIRST: u8 = 0x10;
const MOSAIC_COLOUR_LAST: u8 = 0x17;

/// Table 26 0/8 Flash (Set-After).
const FLASH: u8 = 0x08;
/// Table 26 0/9 Steady (Set-At).
const STEADY: u8 = 0x09;
/// Table 26 0/C Normal Size (Set-At).
const NORMAL_SIZE: u8 = 0x0C;
/// Table 26 0/D Double Height (Set-After).
const HEIGHT_STRETCH: u8 = 0x0D;
/// Table 26 1/8 Conceal (Set-At).
const CONCEAL: u8 = 0x18;
/// Table 26 1/9 Contiguous Mosaic Graphics (Set-At, start-of-row default).
const CONTIGUOUS_MOSAICS: u8 = 0x19;
/// Table 26 1/A Separated Mosaic Graphics (Set-At).
const SEPARATED_MOSAICS: u8 = 0x1A;
/// Table 26 1/B ESC, or Switch (Set-After; no effect without X/28 or M/29).
const ESC: u8 = 0x1B;
/// Table 26 1/C Black Background (Set-At, start-of-row default).
const BLACK_BACKGROUND: u8 = 0x1C;
/// Table 26 1/D New Background (Set-At).
const NEW_BACKGROUND: u8 = 0x1D;
/// Table 26 1/E Hold Mosaics (Set-At).
const HOLD_MOSAICS: u8 = 0x1E;
/// Table 26 1/F Release Mosaics (Set-After, start-of-row default).
const RELEASE_MOSAICS: u8 = 0x1F;

/// The mutable cell state Table 26's attributes act on within one row.
#[derive(Debug, Clone, Copy)]
struct CellStyle {
    foreground: TeletextColour,
    background: TeletextColour,
    flash: bool,
    conceal: bool,
    double_height: bool,
    mosaic: bool,
    mosaic_layout: MosaicLayout,
    hold_mosaics: bool,
    /// The "Held-Mosaic" character of EN 300 706 §12.2 (1/E): the most recent
    /// mosaics character with bit 6 = '1' in its code on the row, kept in the
    /// contiguous or separated form it was displayed in. `None` stands for the
    /// SPACE it is reset to at the start of each row, on a change of
    /// alphanumeric/mosaics mode and on a change of size.
    held_mosaic: Option<(MosaicBlocks, MosaicLayout)>,
    /// The size setting in force (normal or double height at Levels 1 and
    /// 1.5); a change of size resets the held mosaic, reinforcing the existing
    /// setting does not.
    size: MosaicSize,
}

/// The size-level distinction 1/E uses to reset the held mosaic: a change of
/// size resets it, reinforcement of the existing setting does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MosaicSize {
    Normal,
    DoubleHeight,
}

impl CellStyle {
    fn start_of_row() -> Self {
        CellStyle {
            foreground: DEFAULT_FOREGROUND,
            background: DEFAULT_BACKGROUND,
            flash: false,
            conceal: false,
            double_height: false,
            mosaic: false,
            mosaic_layout: MosaicLayout::Contiguous,
            hold_mosaics: false,
            held_mosaic: None,
            size: MosaicSize::Normal,
        }
    }

    fn public(&self) -> TeletextStyle {
        TeletextStyle {
            foreground: self.foreground,
            background: self.background,
            flash: self.flash,
            conceal: self.conceal,
            double_height: self.double_height,
        }
    }
}

/// One displayed cell of a row: its column, content and style.
struct DisplayedCell {
    col: u8,
    cell: StyledCell,
    style: TeletextStyle,
}

/// How a spacing attribute timing acts (Table 26 "Timing" column).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Timing {
    /// Acts on the attribute's own character cell.
    SetAt,
    /// Acts on the cell after the attribute's.
    SetAfter,
}

/// The response of a spacing attribute code at Levels 1 and 1.5 (Table 26's
/// presentation-level marks). The four codes with no response at Levels 1
/// and 1.5 are 0/0 Alpha Black, 0/E Double Width, 0/F Double Size and 1/0
/// Mosaics Black.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpacingAttribute {
    AlphaColour,
    MosaicColour,
    Flash,
    Steady,
    EndBox,
    StartBox,
    NormalSize,
    DoubleHeight,
    Conceal,
    ContiguousMosaic,
    SeparatedMosaic,
    Esc,
    BlackBackground,
    NewBackground,
    HoldMosaics,
    ReleaseMosaics,
}

impl SpacingAttribute {
    /// Table 26's timing for this code.
    fn timing(self) -> Timing {
        match self {
            SpacingAttribute::Steady
            | SpacingAttribute::NormalSize
            | SpacingAttribute::Conceal
            | SpacingAttribute::ContiguousMosaic
            | SpacingAttribute::SeparatedMosaic
            | SpacingAttribute::BlackBackground
            | SpacingAttribute::NewBackground
            | SpacingAttribute::HoldMosaics => Timing::SetAt,
            SpacingAttribute::AlphaColour
            | SpacingAttribute::MosaicColour
            | SpacingAttribute::Flash
            | SpacingAttribute::EndBox
            | SpacingAttribute::StartBox
            | SpacingAttribute::DoubleHeight
            | SpacingAttribute::Esc
            | SpacingAttribute::ReleaseMosaics => Timing::SetAfter,
        }
    }
}

/// Classify a spacing attribute code `0x00..=0x1F` by Table 26's Level 1
/// response, or `None` for the four codes with no response at Levels 1 and
/// 1.5: 0/0, 0/E, 0/F and 1/0.
fn spacing_attribute(code: u8) -> Option<SpacingAttribute> {
    Some(match code {
        ALPHA_COLOUR_FIRST => return None,
        0x01..=0x06 => SpacingAttribute::AlphaColour,
        ALPHA_COLOUR_LAST => SpacingAttribute::AlphaColour,
        FLASH => SpacingAttribute::Flash,
        STEADY => SpacingAttribute::Steady,
        END_BOX => SpacingAttribute::EndBox,
        START_BOX => SpacingAttribute::StartBox,
        NORMAL_SIZE => SpacingAttribute::NormalSize,
        HEIGHT_STRETCH => SpacingAttribute::DoubleHeight,
        0x0E | 0x0F => return None,
        MOSAIC_COLOUR_FIRST => return None,
        0x11..=0x16 => SpacingAttribute::MosaicColour,
        MOSAIC_COLOUR_LAST => SpacingAttribute::MosaicColour,
        CONCEAL => SpacingAttribute::Conceal,
        CONTIGUOUS_MOSAICS => SpacingAttribute::ContiguousMosaic,
        SEPARATED_MOSAICS => SpacingAttribute::SeparatedMosaic,
        ESC => SpacingAttribute::Esc,
        BLACK_BACKGROUND => SpacingAttribute::BlackBackground,
        NEW_BACKGROUND => SpacingAttribute::NewBackground,
        HOLD_MOSAICS => SpacingAttribute::HoldMosaics,
        RELEASE_MOSAICS => SpacingAttribute::ReleaseMosaics,
        _ => return None,
    })
}

/// Apply one spacing attribute to the cell state.
fn apply_attribute(state: &mut CellStyle, code: u8, attribute: SpacingAttribute) {
    match attribute {
        SpacingAttribute::AlphaColour => {
            if state.mosaic {
                state.held_mosaic = None;
            }
            state.foreground = TeletextColour::from_index(code);
            state.mosaic = false;
            state.conceal = false;
        }
        SpacingAttribute::MosaicColour => {
            if !state.mosaic {
                state.held_mosaic = None;
            }
            state.foreground = TeletextColour::from_index(code - MOSAIC_COLOUR_FIRST);
            state.mosaic = true;
            state.conceal = false;
        }
        SpacingAttribute::Flash => state.flash = true,
        SpacingAttribute::Steady => state.flash = false,
        SpacingAttribute::EndBox | SpacingAttribute::StartBox => {}
        SpacingAttribute::NormalSize => {
            if state.size != MosaicSize::Normal {
                state.held_mosaic = None;
            }
            state.size = MosaicSize::Normal;
            state.double_height = false;
        }
        SpacingAttribute::DoubleHeight => {
            if state.size != MosaicSize::DoubleHeight {
                state.held_mosaic = None;
            }
            state.size = MosaicSize::DoubleHeight;
            state.double_height = true;
        }
        SpacingAttribute::Conceal => state.conceal = true,
        SpacingAttribute::ContiguousMosaic => state.mosaic_layout = MosaicLayout::Contiguous,
        SpacingAttribute::SeparatedMosaic => state.mosaic_layout = MosaicLayout::Separated,
        SpacingAttribute::Esc => {}
        SpacingAttribute::BlackBackground => state.background = DEFAULT_BACKGROUND,
        SpacingAttribute::NewBackground => state.background = state.foreground,
        SpacingAttribute::HoldMosaics => state.hold_mosaics = true,
        SpacingAttribute::ReleaseMosaics => state.hold_mosaics = false,
    }
}

/// Rows (0-based indices) whose transmitted characters are ignored because
/// the row above carries a double-height character (Table 26, 0/D: "the row
/// below normal height characters on that row is displayed with the same
/// local background colour and no foreground data. Any transmitted Level 1
/// characters and attributes for the lower row are ignored").
fn double_height_suppressed_rows(rows: &[Option<RowCodes>; DISPLAY_ROWS]) -> [bool; DISPLAY_ROWS] {
    let mut suppressed = [false; DISPLAY_ROWS];
    for (index, codes) in rows.iter().enumerate() {
        let Some(codes) = codes else {
            continue;
        };
        if !row_ends_double_height(codes) {
            continue;
        }
        if let Some(next) = suppressed.get_mut(index + 1) {
            *next = true;
        }
    }
    suppressed
}

/// Whether Double Height (0/D) is in force at the end of the row: a 0/D
/// before any later 0/C Normal Size. A row that only adds a 0/D attribute
/// cell (e.g. a space then a 0/D followed by nothing) still stretches the row
/// below.
fn row_ends_double_height(codes: &RowCodes) -> bool {
    let mut double_height = false;
    for &code in codes {
        match code {
            Some(HEIGHT_STRETCH) => double_height = true,
            Some(NORMAL_SIZE) => double_height = false,
            _ => {}
        }
    }
    double_height
}

/// Render one row's displayed cells with Table 26 applied and group them into
/// spans. Returns `None` when the row displays nothing.
fn render_styled_row(
    codes: &RowCodes,
    option: NationalOption,
    boxed_page: bool,
) -> Option<Vec<StyledSpan>> {
    let cells = displayed_cells(codes, option, boxed_page);
    let trimmed = trim_trailing_background_spaces(&cells);
    if trimmed.is_empty() {
        return None;
    }
    let mut spans: Vec<StyledSpan> = Vec::new();
    for cell in trimmed {
        let merges = spans.last().is_some_and(|last| {
            last.style == cell.style
                && usize::from(last.start_col) + last.cells.len() == usize::from(cell.col)
        });
        if merges {
            if let Some(last) = spans.last_mut() {
                last.cells.push(cell.cell);
            }
        } else {
            spans.push(StyledSpan {
                start_col: cell.col,
                cells: alloc::vec![cell.cell],
                style: cell.style,
            });
        }
    }
    Some(spans)
}

/// The display row number (1..=24) of the 0-based row slot. `DISPLAY_ROWS`
/// is 24, so every slot fits in a `u8`.
fn row_number_of(index: usize) -> u8 {
    u8::try_from(index + 1).unwrap_or(0)
}

/// The column (0..=39) of the 0-based character position within a row.
/// `ROW_LEN` is 40, so every position fits in a `u8`.
fn column_of(col: usize) -> u8 {
    u8::try_from(col).unwrap_or(0)
}

/// The displayed cells of one row in column order, with Table 26 applied.
///
/// A spacing attribute's action (Set-At or Set-After) applies to the whole
/// row, including the parts outside a box: on a boxed page a Start Box "defines
/// the start of an area that is to be boxed into the normal video picture.
/// Characters outside this area are not displayed, but changes in display
/// mode, colour, height etc., will affect the boxed area" (Table 26, 0/B).
/// Only which cells are displayed depends on the box. The Start Box itself
/// opens the box (Set-After: its own cell is outside it) and the End Box closes
/// it (Set-After: its own cell is the last inside it).
fn displayed_cells(
    codes: &RowCodes,
    option: NationalOption,
    boxed_page: bool,
) -> Vec<DisplayedCell> {
    let mut state = CellStyle::start_of_row();
    let mut in_box = !boxed_page;
    let mut out: Vec<DisplayedCell> = Vec::new();
    for (col, &code) in codes.iter().enumerate() {
        let col = column_of(col);
        let Some(code) = code else {
            if in_box {
                out.push(DisplayedCell {
                    col,
                    cell: StyledCell::Char('\u{FFFD}'),
                    style: state.public(),
                });
            }
            continue;
        };
        if code < FIRST_GRAPHIC_CODE {
            let attribute = spacing_attribute(code);
            if let Some(attribute) = attribute
                && attribute.timing() == Timing::SetAt
            {
                apply_attribute(&mut state, code, attribute);
            }
            let displayed = match attribute {
                Some(SpacingAttribute::StartBox) if boxed_page => {
                    in_box = true;
                    false
                }
                Some(SpacingAttribute::EndBox) if boxed_page => {
                    in_box = false;
                    true
                }
                _ => in_box,
            };
            if displayed {
                out.push(DisplayedCell {
                    col,
                    cell: attribute_cell(&state),
                    style: state.public(),
                });
            }
            if let Some(attribute) = attribute
                && attribute.timing() == Timing::SetAfter
            {
                apply_attribute(&mut state, code, attribute);
            }
            continue;
        }
        if !in_box {
            continue;
        }
        let cell = if state.conceal {
            StyledCell::Char(' ')
        } else if state.mosaic {
            let blocks = MosaicBlocks::from_code(code);
            if code & MOSAIC_HELD_BIT != 0 {
                state.held_mosaic = Some((blocks, state.mosaic_layout));
            }
            StyledCell::Mosaic {
                blocks,
                layout: state.mosaic_layout,
            }
        } else {
            StyledCell::Char(latin_g0_char(code, option))
        };
        out.push(DisplayedCell {
            col,
            cell,
            style: state.public(),
        });
    }
    out
}

/// What an attribute cell displays: a space in the style then in force, or,
/// under Hold Mosaics, the held mosaic — the mosaic character displayed in
/// place of the space (Table 26, 1/E: "A mosaic character from the G1 set
/// (referred to as the 'Held-Mosaic' character) is displayed in place of the
/// character 'SPACE' corresponding to a control character. Substitution only
/// takes place in mosaics mode when Hold Mosaics mode is in force"). The
/// held mosaic is the most recent mosaics character with bit 6 = '1' in its
/// code on the row, "always displayed in its original contiguous or separated
/// form regardless of the mode prevailing at the time of substitution"
/// (Table 26, 1/E; Annex G.3.3: 1/A Separated shows the held 3/9 contiguous).
fn attribute_cell(state: &CellStyle) -> StyledCell {
    if state.hold_mosaics
        && state.mosaic
        && let Some((blocks, layout)) = state.held_mosaic
    {
        return StyledCell::Mosaic { blocks, layout };
    }
    StyledCell::Char(' ')
}

/// Drop trailing cells that display nothing: a space (or an attribute cell
/// shown as a space) in the start-of-row style (default background and
/// foreground, no flash, conceal or double height). The padding columns the
/// transmission leaves after its content are such cells.
fn trim_trailing_background_spaces(cells: &[DisplayedCell]) -> &[DisplayedCell] {
    let mut end = cells.len();
    while end > 0 {
        let cell = &cells[end - 1];
        let is_blank = matches!(cell.cell, StyledCell::Char(' '))
            && cell.style.background == DEFAULT_BACKGROUND;
        if !is_blank {
            break;
        }
        end -= 1;
    }
    &cells[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::line_header::LineHeader;
    use alloc::vec;

    #[test]
    fn hamming_8_4_round_trips_all_16_nibbles() {
        for nibble in 0u8..16 {
            let byte = encode_hamming_8_4(nibble);
            assert_eq!(
                decode_hamming_8_4(byte),
                Some(nibble),
                "nibble {nibble:#X} round-trip"
            );
        }
    }

    #[test]
    fn hamming_8_4_corrects_every_single_bit_error() {
        for nibble in 0u8..16 {
            let byte = encode_hamming_8_4(nibble);
            for bit in 0..8u8 {
                let corrupted = byte ^ (1 << bit);
                assert_eq!(
                    decode_hamming_8_4(corrupted),
                    Some(nibble),
                    "nibble {nibble:#X}, single-bit error at bit {bit} must be corrected"
                );
            }
        }
    }

    #[test]
    fn hamming_8_4_rejects_double_bit_errors() {
        // Flip 2 bits of a known-good codeword: per §8.2, "double bit errors
        // can be detected" (rejected, not silently accepted as some other
        // nibble).
        let byte = encode_hamming_8_4(0b0110);
        let corrupted = byte ^ 0b0000_0011; // flip bits 0 and 1
        assert_eq!(
            decode_hamming_8_4(corrupted),
            None,
            "a double-bit error must be rejected, not miscorrected"
        );
    }

    #[test]
    fn hamming_8_4_encoding_matches_the_spec_equations_for_all_16_nibbles() {
        // EN 300 706 §8.2 (private/specs-verified/dvb/timed-metadata/
        // teletext-subtitles.md): P1 = 1^D1^D3^D4, P2 = 1^D1^D2^D4,
        // P3 = 1^D1^D2^D3, P4 = 1^P1^D1^P2^D2^P3^D3^D4, wire order
        // P1 D1 P2 D2 P3 D3 P4 D4. Each entry is evaluated by hand from
        // those equations (nibble 0 => 0x15, nibble 1 => 0x02, ...), so a
        // self-consistent encoder regression cannot hide behind the
        // encode/decode round-trip.
        const SPEC: [u8; 16] = [
            0x15, 0x02, 0x49, 0x5E, 0x64, 0x73, 0x38, 0x2F, 0xD0, 0xC7, 0x8C, 0x9B, 0xA1, 0xB6,
            0xFD, 0xEA,
        ];
        for (nibble, &byte) in SPEC.iter().enumerate() {
            let nibble = nibble as u8;
            assert_eq!(encode_hamming_8_4(nibble), byte, "nibble {nibble:#X}");
            assert_eq!(decode_hamming_8_4(byte), Some(nibble));
            for bit in 0..8u8 {
                assert_eq!(
                    decode_hamming_8_4(byte ^ (1 << bit)),
                    Some(nibble),
                    "nibble {nibble:#X}, single-bit error at bit {bit}"
                );
            }
            for first in 0..8u8 {
                for second in (first + 1)..8u8 {
                    assert_eq!(
                        decode_hamming_8_4(byte ^ (1 << first) ^ (1 << second)),
                        None,
                        "nibble {nibble:#X}, double-bit error at bits {first},{second}"
                    );
                }
            }
        }
    }

    #[test]
    fn hamming_manual_cross_check_against_spec_encoding_equations() {
        // Manually compute nibble 0b0110 (D1=0,D2=1,D3=1,D4=0) by hand from
        // §8.2's stated equations, cross-checking `encode_hamming_8_4`:
        // P1 = 1^D1^D3^D4 = 1^0^1^0 = 0
        // P2 = 1^D1^D2^D4 = 1^0^1^0 = 0
        // P3 = 1^D1^D2^D3 = 1^0^1^1 = 1
        // P4 = 1^P1^D1^P2^D2^P3^D3^D4 = 1^0^0^0^1^1^1^0 = 0
        // wire bits (transmission order P1 D1 P2 D2 P3 D3 P4 D4) = 0 0 0 1 1 1 0 0
        // packed LSB-first: bit1=P1=0,bit2=D1=0,bit3=P2=0,bit4=D2=1,
        //                    bit5=P3=1,bit6=D3=1,bit7=P4=0,bit8=D4=0
        // byte = 0b0011_1000 = 0x38
        assert_eq!(encode_hamming_8_4(0b0110), 0x38);
        assert_eq!(decode_hamming_8_4(0x38), Some(0b0110));
    }

    #[test]
    fn odd_parity_round_trips_all_128_values() {
        for data7 in 0u8..128 {
            let byte = broadcast_common::parity::set_odd_parity(data7);
            assert_eq!(
                byte.count_ones() % 2,
                1,
                "encoded byte must have odd parity"
            );
            assert_eq!(broadcast_common::parity::strip_parity(byte), Some(data7));
        }
    }

    #[test]
    fn odd_parity_detects_but_does_not_correct() {
        let byte = broadcast_common::parity::set_odd_parity(b'H' & 0x7F);
        let corrupted = byte ^ 0x01; // flip one data bit -> even parity
        assert_eq!(
            broadcast_common::parity::strip_parity(corrupted),
            None,
            "odd parity only detects errors; a corrupted byte must not decode"
        );
    }

    #[test]
    fn latin_g0_base_matches_ascii_outside_reserved_positions() {
        for code in 0x20u8..0x7F {
            let is_reserved = matches!(
                code,
                0x23 | 0x24
                    | 0x40
                    | 0x5B
                    | 0x5C
                    | 0x5D
                    | 0x5E
                    | 0x5F
                    | 0x60
                    | 0x7B
                    | 0x7C
                    | 0x7D
                    | 0x7E
            );
            if !is_reserved {
                assert_eq!(
                    latin_g0_char(code, NationalOption::English),
                    code as char,
                    "non-reserved position {code:#04X} must match base ASCII"
                );
            }
        }
    }

    #[test]
    fn latin_g0_english_substitutions_verified_against_table_36() {
        // Values read directly from ETSI EN 300 706 Table 36's "English" row
        // (bitmap glyph chart, visually verified — see private/specs-verified/dvb/timed-metadata/teletext-subtitles.md).
        assert_eq!(latin_g0_char(0x23, NationalOption::English), '£');
        assert_eq!(latin_g0_char(0x24, NationalOption::English), '$');
        assert_eq!(latin_g0_char(0x40, NationalOption::English), '@');
        assert_eq!(latin_g0_char(0x5B, NationalOption::English), '←');
        assert_eq!(latin_g0_char(0x5C, NationalOption::English), '½');
        assert_eq!(latin_g0_char(0x5D, NationalOption::English), '→');
        assert_eq!(latin_g0_char(0x5E, NationalOption::English), '↑');
        assert_eq!(latin_g0_char(0x5F, NationalOption::English), '#');
        assert_eq!(latin_g0_char(0x7B, NationalOption::English), '¼');
        assert_eq!(latin_g0_char(0x7C, NationalOption::English), '‖');
        assert_eq!(latin_g0_char(0x7D, NationalOption::English), '¾');
        assert_eq!(latin_g0_char(0x7E, NationalOption::English), '÷');
    }

    #[test]
    fn latin_g0_reserved_option_substitutes_nothing() {
        assert_eq!(latin_g0_char(0x24, NationalOption::Reserved(7)), '$');
        assert_eq!(latin_g0_char(0x5B, NationalOption::Reserved(7)), '[');
    }

    #[test]
    fn latin_g0_other_rows_of_table_36() {
        let row = |option| -> String {
            NATIONAL_POSITIONS
                .iter()
                .map(|&c| latin_g0_char(c, option))
                .collect()
        };
        assert_eq!(row(NationalOption::German), "#$§ÄÖÜ^_°äöüß");
        assert_eq!(row(NationalOption::Italian), "£$é°ç→↑#ùàòèì");
        assert_eq!(row(NationalOption::PortugueseSpanish), "ç$¡áéíóú¿üñèà");
        assert_eq!(row(NationalOption::Turkish), "\u{20BA}ğİŞÖÇÜĞışöçü");
    }

    #[test]
    fn latin_g0_french_row_of_table_36() {
        let got: String = NATIONAL_POSITIONS
            .iter()
            .map(|&c| latin_g0_char(c, NationalOption::French))
            .collect();
        assert_eq!(got, "éïàëêùî#èâôûç");
    }

    #[test]
    fn page_assembler_applies_the_header_national_option() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, true, false, NationalOption::French),
            0,
        ));
        let row = [
            START_BOX, START_BOX, b'd', 0x23, b'p', b'a', b's', b's', b'e', b'r', END_BOX,
        ];
        asm.push(&field_from_block(build_row_bytes(8, 20, &row), 20));
        assert_eq!(asm.display_text(), "dépasser");
    }

    #[test]
    fn boxed_page_shows_only_text_between_start_box_and_end_box() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, true, false, NationalOption::English),
            0,
        ));
        let mut row = vec![b' ', b' ', b' ', b'x', START_BOX, START_BOX, b' '];
        row.extend_from_slice(b"Hi there");
        row.extend_from_slice(&[b' ', END_BOX, END_BOX, b'y', b'z']);
        asm.push(&field_from_block(build_row_bytes(8, 20, &row), 20));
        assert_eq!(asm.display_text(), "Hi there");
    }

    #[test]
    fn row_without_start_box_is_not_displayed_on_a_boxed_page() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, true, false, NationalOption::English),
            0,
        ));
        asm.push(&field_from_block(build_row_block(8, 20, "outside"), 20));
        assert_eq!(asm.display_text(), "");
    }

    #[test]
    fn box_attributes_are_ignored_on_a_page_that_is_not_boxed() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, false, false, NationalOption::English),
            0,
        ));
        asm.push(&field_from_block(build_row_block(8, 20, "plain"), 20));
        assert_eq!(asm.display_text(), "plain");
    }

    #[test]
    fn control_codes_render_as_space_and_0x7f_as_full_block() {
        assert_eq!(latin_g0_char(0x00, NationalOption::English), ' ');
        assert_eq!(latin_g0_char(0x1F, NationalOption::English), ' ');
        assert_eq!(latin_g0_char(0x7F, NationalOption::English), '\u{2588}');
    }

    #[test]
    fn national_option_decodes_all_8_values() {
        assert_eq!(NationalOption::from_bits(0), NationalOption::English);
        assert_eq!(NationalOption::from_bits(1), NationalOption::German);
        assert_eq!(
            NationalOption::from_bits(2),
            NationalOption::SwedishFinnishHungarian
        );
        assert_eq!(NationalOption::from_bits(3), NationalOption::Italian);
        assert_eq!(NationalOption::from_bits(4), NationalOption::French);
        assert_eq!(
            NationalOption::from_bits(5),
            NationalOption::PortugueseSpanish
        );
        assert_eq!(NationalOption::from_bits(6), NationalOption::CzechSlovak);
        assert_eq!(NationalOption::from_bits(7), NationalOption::Reserved(7));
    }

    #[test]
    fn national_option_names_are_the_table_36_labels() {
        // ETSI EN 300 706 Table 36 row names (issue #204 label convention:
        // `Display` renders `name()`, and a byte-bearing catch-all also keeps
        // its raw value).
        let cases = [
            (NationalOption::English, "English"),
            (NationalOption::German, "German"),
            (
                NationalOption::SwedishFinnishHungarian,
                "Swedish/Finnish/Hungarian",
            ),
            (NationalOption::Italian, "Italian"),
            (NationalOption::French, "French"),
            (NationalOption::PortugueseSpanish, "Portuguese/Spanish"),
            (NationalOption::CzechSlovak, "Czech/Slovak"),
            (NationalOption::Polish, "Polish"),
            (NationalOption::Rumanian, "Rumanian"),
            (NationalOption::Turkish, "Turkish"),
            (
                NationalOption::SerbianCroatianSlovenian,
                "Serbian/Croatian/Slovenian",
            ),
            (NationalOption::Estonian, "Estonian"),
            (NationalOption::LettishLithuanian, "Lettish/Lithuanian"),
            (NationalOption::Reserved(7), "reserved"),
        ];
        for (option, expected) in cases {
            assert_eq!(option.name(), expected);
        }
        assert_eq!(alloc::format!("{}", NationalOption::English), "English");
        assert_eq!(
            alloc::format!("{}", NationalOption::Reserved(7)),
            "reserved(0x07)"
        );
    }

    #[test]
    fn packet_address_decodes_magazine_0_as_magazine_8() {
        // magazine field = 0 (nibble low 3 bits = 0), row = 0.
        let b4 = encode_hamming_8_4(0); // magazine field 0, Y bit0 = 0
        let b5 = encode_hamming_8_4(0); // Y bits 1-4 = 0
        let addr = decode_packet_address(b4, b5).unwrap();
        assert_eq!(
            addr.magazine, 8,
            "magazine field 0 must decode as magazine 8"
        );
        assert_eq!(addr.row, 0);
    }

    #[test]
    fn packet_address_decodes_magazine_and_row() {
        // magazine field = 3, Y = 17 (0b10001): Y bit0=1 (goes in byte4 D4),
        // Y bits1-4 = 0b1000 (goes in byte5 nibble).
        let b4 = encode_hamming_8_4(0b1_011); // D1..D3=011(mag=3), D4=1(Y bit0)
        let b5 = encode_hamming_8_4(0b1000); // Y bits1..4 = 1000
        let addr = decode_packet_address(b4, b5).unwrap();
        assert_eq!(addr.magazine, 3);
        assert_eq!(addr.row, 17);
    }

    #[test]
    fn page_header_decodes_every_subcode_field_and_control_bit() {
        // ETSI EN 300 706 §9.3.1 + Table 2: S1 (byte 8), S2 (byte 9 low 3
        // bits), S3 (byte 10), S4 (byte 11 low 2 bits), C4 (byte 9 bit 8),
        // C5/C6 (byte 11 bits 6/8), C7-C10 (byte 12 bits 2/4/6/8), C11-C14
        // (byte 13 bits 2/4/6/8). `controls` packs C4..C14 low-to-high.
        const S1: u8 = 0xA;
        const S2: u8 = 0b101;
        const S3: u8 = 0xC;
        const S4: u8 = 0b10;
        for controls in 0u16..(1 << 11) {
            let block = header_block_fields(0xD, 0x3, S1, S2, S3, S4, controls);
            let h = PageHeader::parse(&block).unwrap();
            assert_eq!(h.page, 0x3D);
            assert_eq!(h.s1, S1);
            assert_eq!(h.s2, S2, "S2 controls={controls:#013b}");
            assert_eq!(h.s3, S3);
            assert_eq!(h.s4, S4, "S4 controls={controls:#013b}");
            assert_eq!(h.erase_page, controls & (1 << 0) != 0, "C4");
            assert_eq!(h.newsflash, controls & (1 << 1) != 0, "C5");
            assert_eq!(h.subtitle, controls & (1 << 2) != 0, "C6");
            assert_eq!(h.suppress_header, controls & (1 << 3) != 0, "C7");
            assert_eq!(h.update_indicator, controls & (1 << 4) != 0, "C8");
            assert_eq!(h.interrupted_sequence, controls & (1 << 5) != 0, "C9");
            assert_eq!(h.inhibit_display, controls & (1 << 6) != 0, "C10");
            assert_eq!(h.magazine_serial, controls & (1 << 7) != 0, "C11");
            let c12 = (controls >> 8) & 1;
            let c13 = (controls >> 9) & 1;
            let c14 = (controls >> 10) & 1;
            assert_eq!(
                h.national_option,
                NationalOption::from_bits(((c12 << 2) | (c13 << 1) | c14) as u8)
            );
        }

        // The four distinct C12/C13/C14 values the field is decoded from:
        // 001 German, 010 Swedish/Finnish/Hungarian, 100 French, 111 reserved.
        for (packed, expected) in [
            (0b001u16, NationalOption::German),
            (0b010, NationalOption::SwedishFinnishHungarian),
            (0b100, NationalOption::French),
            (0b111, NationalOption::Reserved(7)),
        ] {
            let controls =
                ((packed & 1) << 10) | (((packed >> 1) & 1) << 9) | (((packed >> 2) & 1) << 8);
            let block = header_block_fields(0, 0, 0, 0, 0, 0, controls);
            assert_eq!(
                PageHeader::parse(&block).unwrap().national_option,
                expected,
                "C12C13C14 = {packed:#05b}"
            );
        }
    }

    #[test]
    fn page_assembler_tracks_target_page_and_ignores_others() {
        let mut asm = PageAssembler::new(8, 0x88);

        // Header for magazine 8, page 0x88, C6 subtitle set, C4 erase set.
        let header_block = build_header_block(8, 0x88, true, true, false, NationalOption::English);
        asm.push(&field_from_block(header_block, 0));
        assert!(asm.active);

        // Row 20: "HI"
        let row_block = build_boxed_row(8, 20, "HI");
        asm.push(&field_from_block(row_block, 20));
        assert_eq!(asm.display_text(), "HI");

        // A row for a DIFFERENT magazine must be ignored.
        let other_mag_row = build_boxed_row(1, 21, "IGNORED");
        asm.push(&field_from_block(other_mag_row, 21));
        assert_eq!(
            asm.display_text(),
            "HI",
            "other magazine's row must be ignored"
        );

        // A header for a different page in the same magazine deactivates us.
        let other_page_header =
            build_header_block(8, 0x01, true, false, false, NationalOption::English);
        asm.push(&field_from_block(other_page_header, 0));
        assert!(!asm.active);
        let row_after_switch = build_boxed_row(8, 21, "SHOULD NOT APPEAR");
        asm.push(&field_from_block(row_after_switch, 21));
        assert_eq!(
            asm.display_text(),
            "HI",
            "rows while another page is active must not be stored"
        );

        // Switch back with erase -> old row content is cleared.
        let back_header = build_header_block(8, 0x88, true, true, false, NationalOption::English);
        asm.push(&field_from_block(back_header, 0));
        assert_eq!(asm.display_text(), "", "erase_page must clear old rows");
    }

    #[test]
    fn page_assembler_inhibit_display_blanks_text() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, true, false, NationalOption::English),
            0,
        ));
        asm.push(&field_from_block(build_boxed_row(8, 20, "HELLO"), 20));
        assert_eq!(asm.display_text(), "HELLO");

        // A header with C10 (inhibit_display) set, but C4 (erase) NOT set,
        // must blank the display while leaving the row buffer itself
        // populated (proves inhibit is a display-time gate, not a clear).
        asm.push(&field_from_block(
            build_header_block(8, 0x88, false, false, true, NationalOption::English),
            0,
        ));
        assert_eq!(
            asm.display_text(),
            "",
            "inhibit_display must blank the text"
        );
        assert!(
            asm.rows[19].is_some(),
            "inhibit_display must not clear the underlying row buffer"
        );
    }

    #[test]
    fn row_24_is_displayed_and_rows_25_to_31_are_ignored() {
        // EN 300 706 §7.1.2: Y=1..=24 are display rows; Y=25..=31 are
        // enhancement/control packets (X/26, X/27, ...), so the assembler's
        // row guard must drop them instead of indexing its 24-row buffer.
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, false, false, NationalOption::English),
            0,
        ));
        asm.push(&field_from_block(build_row_bytes(8, 24, b"ROW24"), 24));
        assert_eq!(
            asm.display_text(),
            "ROW24",
            "row 24 is the last display row"
        );
        for row in 25u8..=31 {
            asm.push(&field_from_block(
                build_raw_row_bytes(8, row, b"ENHANCED"),
                row,
            ));
            assert_eq!(
                asm.display_text(),
                "ROW24",
                "row {row} must be ignored, not stored"
            );
        }
    }

    #[test]
    fn adjacent_boxes_on_one_row_get_exactly_one_separator_space() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, true, false, NationalOption::English),
            0,
        ));
        // clause 12.2: successive boxes are separated by a single space, and
        // a row starting with a Start Box has no leading space.
        let row = [
            START_BOX, b'A', b'B', END_BOX, START_BOX, b'C', b'D', END_BOX,
        ];
        asm.push(&field_from_block(build_row_bytes(8, 20, &row), 20));
        assert_eq!(asm.display_text(), "AB CD");
    }

    #[test]
    fn a_trailing_space_inside_a_box_is_not_doubled_by_the_separator() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, true, false, NationalOption::English),
            0,
        ));
        let row = [
            START_BOX, b'A', b'B', b' ', END_BOX, START_BOX, b'C', b'D', END_BOX,
        ];
        asm.push(&field_from_block(build_row_bytes(8, 20, &row), 20));
        assert_eq!(asm.display_text(), "AB CD");
    }

    /// Test-only helper: build a 42-byte `txt_data_block` for a page header
    /// packet (`Y=0`) at `(magazine, page)` with the given C4/C6/C10 bits.
    /// Uses [`encode_hamming_8_4`] — the same function proven correct by the
    /// round-trip and manual-cross-check tests above — to build spec-valid
    /// wire bytes (this project's established "construct from verified spec
    /// encode rules" fixture fallback; see `private/specs-verified/dvb/timed-metadata/teletext-subtitles.md`).
    pub(super) fn build_header_block(
        magazine: u8,
        page: u8,
        erase_page: bool,
        subtitle: bool,
        inhibit_display: bool,
        option: NationalOption,
    ) -> [u8; 42] {
        let mut b = [0u8; 42];
        let mag_field = if magazine == 8 { 0 } else { magazine };
        b[0] = encode_hamming_8_4(mag_field); // Y bit0 = 0 (row 0)
        b[1] = encode_hamming_8_4(0); // Y bits1..4 = 0
        b[2] = encode_hamming_8_4(page & 0xF); // page units
        b[3] = encode_hamming_8_4((page >> 4) & 0xF); // page tens
        b[4] = encode_hamming_8_4(0); // S1 = 0
        let c4 = u8::from(erase_page);
        b[5] = encode_hamming_8_4(c4 << 3); // S2=0, C4
        b[6] = encode_hamming_8_4(0); // S3 = 0
        let c6 = u8::from(subtitle);
        b[7] = encode_hamming_8_4(c6 << 3); // S4=0, C5=0, C6
        let c10 = u8::from(inhibit_display);
        b[8] = encode_hamming_8_4(c10 << 3); // C7=C8=C9=0, C10
        let opt_bits = match option {
            NationalOption::English => 0u8,
            NationalOption::German => 1,
            NationalOption::SwedishFinnishHungarian => 2,
            NationalOption::Italian => 3,
            NationalOption::French => 4,
            NationalOption::PortugueseSpanish => 5,
            NationalOption::CzechSlovak => 6,
            NationalOption::Reserved(v) => v,
            other => panic!("{other} has no Level 1 header encoding"),
        };
        let c12 = (opt_bits >> 2) & 1;
        let c13 = (opt_bits >> 1) & 1;
        let c14 = opt_bits & 1;
        b[9] = encode_hamming_8_4((c14 << 3) | (c13 << 2) | (c12 << 1)); // C11=0
        for byte in b.iter_mut().skip(10) {
            *byte = broadcast_common::parity::set_odd_parity(0x20); // row-0 text: spaces
        }
        b
    }

    /// Test-only: a page header packet for `(magazine, page)` with C4, C6
    /// and C11 set as given (C5, C10 clear, S1-S4 zero, English).
    pub(super) fn build_page_header(
        magazine: u8,
        page: u8,
        erase_page: bool,
        subtitle: bool,
        serial: bool,
    ) -> [u8; 42] {
        let mag_field = if magazine == 8 { 0 } else { magazine };
        let mut b = [0u8; 42];
        b[0] = encode_hamming_8_4(mag_field);
        b[1] = encode_hamming_8_4(0);
        b[2] = encode_hamming_8_4(page & 0x0F);
        b[3] = encode_hamming_8_4((page >> 4) & 0x0F);
        b[4] = encode_hamming_8_4(0);
        b[5] = encode_hamming_8_4(u8::from(erase_page) << 3);
        b[6] = encode_hamming_8_4(0);
        b[7] = encode_hamming_8_4(u8::from(subtitle) << 3);
        b[8] = encode_hamming_8_4(0);
        b[9] = encode_hamming_8_4(u8::from(serial));
        for byte in b.iter_mut().skip(10) {
            *byte = broadcast_common::parity::set_odd_parity(0x20);
        }
        b
    }

    /// Test-only helper: build a 42-byte `txt_data_block` for a display row
    /// packet (`Y=1..=24`) carrying `text` (ASCII only, right-padded with
    /// spaces to 40 columns), odd-parity encoded per §8.1.
    pub(super) fn build_row_block(magazine: u8, row: u8, text: &str) -> [u8; 42] {
        assert!((1..=24).contains(&row));
        let mut b = [0u8; 42];
        let mag_field = if magazine == 8 { 0 } else { magazine };
        let y0 = row & 1;
        b[0] = encode_hamming_8_4(mag_field | (y0 << 3));
        b[1] = encode_hamming_8_4(row >> 1);
        let bytes = text.as_bytes();
        for i in 0..40usize {
            let ch = bytes.get(i).copied().unwrap_or(b' ');
            b[2 + i] = broadcast_common::parity::set_odd_parity(ch & 0x7F);
        }
        b
    }

    /// A row whose text is wrapped in the doubled Start Box / End Box pair a
    /// subtitle page carries.
    pub(super) fn build_boxed_row(magazine: u8, row: u8, text: &str) -> [u8; 42] {
        let mut codes = vec![START_BOX, START_BOX];
        codes.extend_from_slice(text.as_bytes());
        codes.extend_from_slice(&[END_BOX, END_BOX]);
        build_row_bytes(magazine, row, &codes)
    }

    /// Like [`build_row_block`] but from raw 7-bit codes, so spacing
    /// attributes can be placed in the row.
    pub(super) fn build_row_bytes(magazine: u8, row: u8, codes: &[u8]) -> [u8; 42] {
        assert!((1..=24).contains(&row));
        let mut b = [0u8; 42];
        let mag_field = if magazine == 8 { 0 } else { magazine };
        b[0] = encode_hamming_8_4(mag_field | ((row & 1) << 3));
        b[1] = encode_hamming_8_4(row >> 1);
        for i in 0..40usize {
            let code = codes.get(i).copied().unwrap_or(b' ');
            b[2 + i] = broadcast_common::parity::set_odd_parity(code & 0x7F);
        }
        b
    }

    /// Test-only: a row packet like [`build_row_bytes`] without its
    /// `Y=1..=24` precondition, for the legal `Y=25..=31` enhancement
    /// packets the assembler must ignore.
    pub(super) fn build_raw_row_bytes(magazine: u8, row: u8, codes: &[u8]) -> [u8; 42] {
        let mut b = [0u8; 42];
        let mag_field = if magazine == 8 { 0 } else { magazine };
        b[0] = encode_hamming_8_4(mag_field | ((row & 1) << 3));
        b[1] = encode_hamming_8_4(row >> 1);
        for i in 0..40usize {
            let code = codes.get(i).copied().unwrap_or(b' ');
            b[2 + i] = broadcast_common::parity::set_odd_parity(code & 0x7F);
        }
        b
    }

    /// Test-only: a page-header packet from raw header field nibbles with
    /// C4..C14 packed low-to-high in `controls` (bit 0 = C4, bit 10 = C14).
    pub(super) fn header_block_fields(
        units: u8,
        tens: u8,
        s1: u8,
        s2: u8,
        s3: u8,
        s4: u8,
        controls: u16,
    ) -> [u8; 42] {
        let c = |i: u16| u8::from(controls & (1 << i) != 0);
        let mut b = [0u8; 42];
        b[0] = encode_hamming_8_4(0); // magazine 8, Y bit0 = 0
        b[1] = encode_hamming_8_4(0); // Y bits1..4 = 0
        b[2] = encode_hamming_8_4(units);
        b[3] = encode_hamming_8_4(tens);
        b[4] = encode_hamming_8_4(s1);
        b[5] = encode_hamming_8_4(s2 | (c(0) << 3)); // S2, C4
        b[6] = encode_hamming_8_4(s3);
        b[7] = encode_hamming_8_4(s4 | (c(1) << 2) | (c(2) << 3)); // S4, C5, C6
        b[8] = encode_hamming_8_4(c(3) | (c(4) << 1) | (c(5) << 2) | (c(6) << 3)); // C7-C10
        b[9] = encode_hamming_8_4(c(7) | (c(8) << 1) | (c(9) << 2) | (c(10) << 3)); // C11-C14
        b
    }

    pub(super) fn field_from_block(block: [u8; 42], line: u8) -> TeletextDataField {
        // `build_header_block`/`build_row_block` produce the spec's own
        // (canonical) byte values via `encode_hamming_8_4`/`set_odd_parity`;
        // reverse each bit to emulate the LSB-first wire bytes `push` now
        // un-reverses, so these tests exercise the real wire path.
        TeletextDataField {
            header: LineHeader::new(true, line % 24),
            framing_code: FRAMING_CODE_EBU,
            txt_data_block: block.map(u8::reverse_bits),
        }
    }

    #[test]
    fn undecodable_foreign_header_ends_the_tracked_page() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, false, false, NationalOption::English),
            0,
        ));
        asm.push(&field_from_block(build_row_block(8, 1, "subtitle"), 1));
        let mut foreign = build_header_block(8, 0x01, true, false, false, NationalOption::English);
        foreign[PAGE_TENS_OFFSET] ^= 0b11;
        asm.push(&field_from_block(foreign, 0));
        asm.push(&field_from_block(build_row_block(8, 2, "index page"), 2));
        assert_eq!(asm.display_text(), "subtitle");
    }

    #[test]
    fn field_without_the_ebu_framing_code_is_not_decoded() {
        let mut asm = PageAssembler::new(8, 0x88);
        let mut header = field_from_block(
            build_header_block(8, 0x88, true, false, false, NationalOption::English),
            0,
        );
        header.framing_code = crate::payload::FRAMING_CODE_INVERTED;
        asm.push(&header);
        asm.push(&field_from_block(build_row_block(8, 1, "text"), 1));
        assert_eq!(asm.display_text(), "");

        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, false, false, NationalOption::English),
            0,
        ));
        let mut row = field_from_block(build_row_block(8, 1, "text"), 1);
        row.framing_code = 0;
        asm.push(&row);
        assert_eq!(asm.display_text(), "");
    }

    #[test]
    fn two_boxes_on_one_row_are_separated_by_a_space() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, true, false, NationalOption::English),
            0,
        ));
        let mut row = vec![START_BOX, START_BOX];
        row.extend_from_slice(b"Hi");
        row.extend_from_slice(&[END_BOX, END_BOX, b' ', b' ', b' ', START_BOX, START_BOX]);
        row.extend_from_slice(b"Yo");
        row.extend_from_slice(&[END_BOX, END_BOX]);
        asm.push(&field_from_block(build_row_bytes(8, 20, &row), 20));
        assert_eq!(asm.display_text(), "Hi Yo");
    }

    fn styled_page(boxed: bool, inhibit: bool, rows: &[(u8, &[u8])]) -> PageAssembler {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_header_block(8, 0x88, true, boxed, inhibit, NationalOption::English),
            0,
        ));
        for &(row, codes) in rows {
            asm.push(&field_from_block(build_row_bytes(8, row, codes), row));
        }
        asm
    }

    fn row_cells(row: &StyledRow) -> Vec<(TeletextStyle, StyledCell)> {
        row.spans()
            .iter()
            .flat_map(|s| s.cells().iter().map(move |c| (*s.style(), *c)))
            .collect()
    }

    fn trimmed(row: &StyledRow) -> String {
        let text = row.text();
        String::from(text.trim_end())
    }

    fn style_at(row: &StyledRow, index: usize) -> TeletextStyle {
        row_cells(row)[index].0
    }

    fn cell_at(row: &StyledRow, index: usize) -> StyledCell {
        row_cells(row)[index].1
    }

    const START_STYLE: TeletextStyle = TeletextStyle {
        foreground: TeletextColour::White,
        background: TeletextColour::Black,
        flash: false,
        conceal: false,
        double_height: false,
    };

    #[test]
    fn styled_rows_default_style_is_white_on_black() {
        let asm = styled_page(false, false, &[(20, b"A B")]);
        let rows = asm.styled_rows();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.row(), 20);
        assert_eq!(row.text(), "A B");
        assert_eq!(row.spans().len(), 1);
        assert_eq!(row.spans()[0].start_col(), 0);
        assert_eq!(*row.spans()[0].style(), START_STYLE);
        assert_eq!(
            row.spans()[0].cells(),
            &[
                StyledCell::Char('A'),
                StyledCell::Char(' '),
                StyledCell::Char('B'),
            ]
        );
    }

    #[test]
    fn styled_rows_trailing_spaces_in_start_of_row_style_are_not_emitted() {
        // "AB" then 10 spaces on the default style and a final "C" at col 12.
        let mut codes = vec![b'A', b'B'];
        codes.extend_from_slice(&[b' '; 10]);
        codes.push(b'C');
        codes.extend_from_slice(&[b' '; 5]);
        let asm = styled_page(false, false, &[(5, &codes)]);
        let rows = asm.styled_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text(), "AB          C");
        // The trailing spaces after C are dropped; one default-style span
        // covers cols 0..=12.
        let spans = rows[0].spans();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].start_col(), 0);
        assert_eq!(spans[0].width(), 13);
    }

    #[test]
    fn styled_rows_row_of_only_default_spaces_is_not_emitted() {
        let asm = styled_page(false, false, &[(1, b"   "), (2, b"X")]);
        let rows = asm.styled_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].row(), 2);
    }

    #[test]
    fn styled_rows_alpha_colour_is_set_after_and_colours_its_own_cell_before() {
        // 0/3 (Alpha Yellow) at col 0: its own cell displays as a space in the
        // style then in force (white on black), 'A' at col 1 is yellow.
        let asm = styled_page(false, false, &[(20, &[0x03, b'A', b'B'])]);
        let row = &asm.styled_rows()[0];
        assert_eq!(trimmed(row), " AB");
        assert_eq!(style_at(row, 0).foreground, TeletextColour::White);
        assert_eq!(cell_at(row, 0), StyledCell::Char(' '));
        assert_eq!(style_at(row, 1).foreground, TeletextColour::Yellow);
        assert_eq!(style_at(row, 2).foreground, TeletextColour::Yellow);
    }

    #[test]
    fn styled_rows_all_alpha_colours_map_to_table_26_colours() {
        let expected = [
            (0x01, TeletextColour::Red),
            (0x02, TeletextColour::Green),
            (0x03, TeletextColour::Yellow),
            (0x04, TeletextColour::Blue),
            (0x05, TeletextColour::Magenta),
            (0x06, TeletextColour::Cyan),
            (0x07, TeletextColour::White),
        ];
        for (code, colour) in expected {
            let asm = styled_page(false, false, &[(20, &[code, b'X'])]);
            let row = &asm.styled_rows()[0];
            assert_eq!(
                style_at(row, 1).foreground,
                colour,
                "code {code:#04X} sets {colour:?}"
            );
            assert_eq!(cell_at(row, 1), StyledCell::Char('X'));
        }
    }

    #[test]
    fn styled_rows_flash_is_set_after_and_steady_is_set_at() {
        // 0/8 Flash (Set-After): its own cell is steady, 'A' flashes.
        let asm = styled_page(false, false, &[(20, &[0x08, b'A', b'B'])]);
        let row = &asm.styled_rows()[0];
        assert!(!style_at(row, 0).flash, "flash is Set-After");
        assert!(style_at(row, 1).flash);
        assert!(style_at(row, 2).flash);

        // 0/9 Steady (Set-At): its own cell is already steady, so a flashing
        // character before it flashes and 0/9 ends flash for its own cell too.
        let asm = styled_page(false, false, &[(20, &[0x08, b'A', 0x09, b'B'])]);
        let row = &asm.styled_rows()[0];
        let cells = row_cells(row);
        assert!(!cells[0].0.flash, "the 0/8 cell itself stays steady");
        assert!(cells[1].0.flash, "'A' after 0/8 flashes");
        assert!(!cells[2].0.flash, "0/9 Steady is Set-At");
        assert!(!cells[3].0.flash, "'B' steady");
    }

    #[test]
    fn styled_rows_conceal_is_set_at_and_ends_at_a_colour_code() {
        // 1/8 Conceal (Set-At): its own cell is concealed too; the concealed
        // characters are spaces with conceal set; 0/2 (colour) ends conceal
        // for its own (Set-After: space in the previous style) cell and the
        // next character displays.
        let asm = styled_page(false, false, &[(20, &[0x18, b'S', b'T', 0x02, b'V'])]);
        let row = &asm.styled_rows()[0];
        assert_eq!(trimmed(row), "    V");
        assert!(style_at(row, 0).conceal, "1/8 is Set-At");
        assert!(style_at(row, 1).conceal);
        assert_eq!(cell_at(row, 1), StyledCell::Char(' '));
        assert_eq!(cell_at(row, 2), StyledCell::Char(' '));
        // The colour code is Set-After: its own cell keeps the conceal in
        // force (displaying as a space), and the colour it sets, which ends
        // conceal, applies from the next cell.
        assert!(
            style_at(row, 3).conceal,
            "the colour code's own cell is still concealed"
        );
        assert_eq!(cell_at(row, 3), StyledCell::Char(' '));
        assert!(
            !style_at(row, 4).conceal,
            "a colour code ends conceal for the next cell"
        );
        assert_eq!(style_at(row, 4).foreground, TeletextColour::Green);
        assert_eq!(cell_at(row, 4), StyledCell::Char('V'));
    }

    #[test]
    fn styled_rows_mosaic_colour_and_g1_cell() {
        // 1/3 Mosaics Yellow sets mosaics mode and yellow; a G1 code 0x7F at
        // the next column is a mosaic cell with all six blocks, contiguous by
        // default.
        let asm = styled_page(false, false, &[(20, &[0x13, 0x7F])]);
        let row = &asm.styled_rows()[0];
        assert_eq!(style_at(row, 0).foreground, TeletextColour::White);
        assert_eq!(style_at(row, 1).foreground, TeletextColour::Yellow);
        assert_eq!(
            cell_at(row, 1),
            StyledCell::Mosaic {
                blocks: MosaicBlocks {
                    top_left: true,
                    top_right: true,
                    middle_left: true,
                    middle_right: true,
                    lower_left: true,
                    lower_right: true,
                },
                layout: MosaicLayout::Contiguous,
            }
        );
        // 1/A Separated Mosaic Graphics is Set-At: its own cell is an
        // attribute cell (a space, not a mosaic, without Hold Mosaics) and
        // the mosaic after it is separated.
        let asm = styled_page(false, false, &[(20, &[0x13, 0x7F, 0x1A, 0x7F])]);
        let row = &asm.styled_rows()[0];
        assert_eq!(
            cell_at(row, 1),
            StyledCell::Mosaic {
                blocks: MosaicBlocks::from_code(0x7F),
                layout: MosaicLayout::Contiguous,
            }
        );
        assert_eq!(cell_at(row, 2), StyledCell::Char(' '));
        assert_eq!(
            cell_at(row, 3),
            StyledCell::Mosaic {
                blocks: MosaicBlocks::from_code(0x7F),
                layout: MosaicLayout::Separated,
            }
        );
    }

    #[test]
    fn styled_rows_mosaic_blocks_follow_code_bits_1_to_5_and_7() {
        // G1 3/F (0x3F): bits 1-5 set (top-left .. lower-left), bit 7 clear.
        assert_eq!(
            MosaicBlocks::from_code(0x3F),
            MosaicBlocks {
                top_left: true,
                top_right: true,
                middle_left: true,
                middle_right: true,
                lower_left: true,
                lower_right: false,
            }
        );
        // G1 2/A (0x2A): bits 2 and 4 only.
        assert_eq!(
            MosaicBlocks::from_code(0x2A),
            MosaicBlocks {
                top_left: false,
                top_right: true,
                middle_left: false,
                middle_right: true,
                lower_left: false,
                lower_right: false,
            }
        );
    }

    #[test]
    fn styled_rows_double_height_suppresses_the_row_below() {
        // Row 20 with 0/D (Set-After): its own cell is normal, following
        // characters double height. Row 21's characters are then ignored.
        let asm = styled_page(
            false,
            false,
            &[(20, &[0x0D, b'A', b'B']), (21, b"IGNORED"), (22, b"KEPT")],
        );
        let rows = asm.styled_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].row(), 20);
        assert!(!style_at(&rows[0], 0).double_height);
        assert!(style_at(&rows[0], 1).double_height);
        assert!(style_at(&rows[0], 2).double_height);
        assert_eq!(rows[1].row(), 22);
        assert_eq!(trimmed(&rows[1]), "KEPT");
        // display_text is not changed: the row below is still plain text there.
        assert_eq!(asm.display_text(), " AB\nIGNORED\nKEPT");
    }

    #[test]
    fn styled_rows_normal_size_cancels_double_height_for_the_next_row() {
        // 0/D then 0/C Normal Size: row 21 is displayed normally.
        let asm = styled_page(false, false, &[(20, &[0x0D, 0x0C, b'A']), (21, b"SHOWN")]);
        let rows = asm.styled_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].row(), 21);
        assert_eq!(trimmed(&rows[1]), "SHOWN");
    }

    #[test]
    fn styled_rows_new_background_adopts_the_foreground() {
        // 0/3 Alpha Yellow (Set-After) then 1/D New Background (Set-At): its
        // own cell has background yellow (foreground is still white because
        // 0/3 acts on the next cell, 1/D is Set-At). Level 1: "the foreground
        // colour currently selected is adopted as the background colour".
        let asm = styled_page(false, false, &[(20, &[0x03, 0x1D, b'A'])]);
        let row = &asm.styled_rows()[0];
        // col 0 = 0/3 cell: white on black; col 1 = 1/D cell: background yellow;
        // col 2 = 'A': background yellow, foreground yellow (0/3 from col 1?).
        assert_eq!(style_at(row, 0).background, TeletextColour::Black);
        assert_eq!(style_at(row, 0).foreground, TeletextColour::White);
        assert_eq!(style_at(row, 1).background, TeletextColour::Yellow);
        assert_eq!(style_at(row, 2).background, TeletextColour::Yellow);
    }

    #[test]
    fn styled_rows_black_background_restores_black_and_is_set_at() {
        // 1/D makes the background yellow, then 1/C Black Background (Set-At)
        // restores black from its own cell.
        let asm = styled_page(false, false, &[(20, &[0x03, 0x1D, b'A', 0x1C, b'B'])]);
        let row = &asm.styled_rows()[0];
        assert_eq!(style_at(row, 2).background, TeletextColour::Yellow);
        assert_eq!(style_at(row, 3).background, TeletextColour::Black);
        assert_eq!(style_at(row, 4).background, TeletextColour::Black);
    }

    fn mosaic(blocks: MosaicBlocks, layout: MosaicLayout) -> StyledCell {
        StyledCell::Mosaic { blocks, layout }
    }

    #[test]
    fn styled_rows_hold_mosaics_annex_g331_worked_example() {
        // EN 300 706 Annex G.3.3 (PDF p. 141), the worked example sequence
        // `17 66 1E 39 1A 1F 66` at the start of a display row:
        //   1/7 Mosaics White   - displayed as a black background;
        //   6/6 G1 mosaic       - contiguous, adopted as the held mosaic;
        //   1/E Hold Mosaics    - shows the held mosaic (6/6) contiguous;
        //   3/9 G1 mosaic       - contiguous, adopted as the held mosaic;
        //   1/A Separated       - shows the held mosaic (3/9) in its original
        //                         contiguous form;
        //   1/F Release Mosaics - Set-After: its own cell still shows the held
        //                         mosaic (3/9) contiguous, then hold ends;
        //   6/6 G1 mosaic       - displayed separated (1/A took effect for the
        //                         next new mosaics character), adopted separated.
        let row: &[u8] = &[0x17, 0x66, 0x1E, 0x39, 0x1A, 0x1F, 0x66];
        let asm = styled_page(false, false, &[(20, row)]);
        let rows = asm.styled_rows();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        let cells = row_cells(row);
        assert!(cells.len() >= 7, "seven cells in the worked example");
        let white_on_black = TeletextStyle {
            foreground: TeletextColour::White,
            background: TeletextColour::Black,
            flash: false,
            conceal: false,
            double_height: false,
        };
        for (index, style) in cells.iter().map(|c| c.0).enumerate() {
            assert_eq!(style, white_on_black, "cell {index} style");
        }
        assert_eq!(cells[0].1, StyledCell::Char(' '), "1/7 cell is a space");
        let m66 = MosaicBlocks::from_code(0x66);
        let m39 = MosaicBlocks::from_code(0x39);
        assert_eq!(
            cells[1].1,
            mosaic(m66, MosaicLayout::Contiguous),
            "6/6 cell"
        );
        assert_eq!(
            cells[2].1,
            mosaic(m66, MosaicLayout::Contiguous),
            "1/E shows held 6/6"
        );
        assert_eq!(
            cells[3].1,
            mosaic(m39, MosaicLayout::Contiguous),
            "3/9 cell"
        );
        assert_eq!(
            cells[4].1,
            mosaic(m39, MosaicLayout::Contiguous),
            "1/A shows held 3/9 contiguous"
        );
        assert_eq!(
            cells[5].1,
            mosaic(m39, MosaicLayout::Contiguous),
            "1/F own cell shows held 3/9"
        );
        assert_eq!(
            cells[6].1,
            mosaic(m66, MosaicLayout::Separated),
            "6/6 now separated"
        );
        // The block bits, explicitly (not just the variant): 0x66 has bits 2,
        // 3, 6 and 7 set (top-right, middle-left, lower-right, bit 6);
        // 0x39 has bits 1, 4, 5 and 6 (top-left, middle-right, lower-left,
        // bit 6).
        assert_eq!(
            m66,
            MosaicBlocks {
                top_left: false,
                top_right: true,
                middle_left: true,
                middle_right: false,
                lower_left: false,
                lower_right: true,
            }
        );
        assert_eq!(
            m39,
            MosaicBlocks {
                top_left: true,
                top_right: false,
                middle_left: false,
                middle_right: true,
                lower_left: true,
                lower_right: false,
            }
        );
    }

    #[test]
    fn styled_rows_hold_mosaics_resets_on_mode_change() {
        // 1/7 Mosaics White, 6/6 (held), 1/E Hold Mosaics, 0/7 Alpha White
        // (alphanumeric mode: resets the held mosaic), 1/3 Mosaics Yellow
        // (mosaics mode again, still holding), 1/E Hold Mosaics: its own
        // Set-At cell is the test cell.
        let asm = styled_page(false, false, &[(20, &[0x17, 0x66, 0x1E, 0x07, 0x13, 0x1E])]);
        let row = &asm.styled_rows()[0];
        let cells = row_cells(row);
        assert_eq!(
            cells[2].1,
            mosaic(MosaicBlocks::from_code(0x66), MosaicLayout::Contiguous),
            "1/E shows the held 6/6"
        );
        // 0/7 Alpha White is Set-After: its own cell is still mosaics mode
        // and shows the held 6/6; the code then changes to alpha mode and
        // resets the held mosaic.
        assert_eq!(
            cells[3].1,
            mosaic(MosaicBlocks::from_code(0x66), MosaicLayout::Contiguous),
            "0/7 own cell is still mosaics mode"
        );
        // 1/3 Mosaics Yellow switches back to mosaics mode (and resets the
        // held mosaic, which is already None); its own cell is alpha mode.
        assert_eq!(cells[4].1, StyledCell::Char(' '));
        // 1/E Hold Mosaics is Set-At and its own cell, now in mosaics mode,
        // shows a space because the held mosaic was reset by the mode change.
        assert_eq!(
            cells[5].1,
            StyledCell::Char(' '),
            "after a mode change the held mosaic is a space"
        );
    }

    #[test]
    fn styled_rows_hold_mosaics_resets_on_size_change_and_not_on_reinforcement() {
        // 0/D Double Height from normal size is a change of size: it resets.
        // 0/D is Set-After, so its own cell (index 3) still shows the held
        // mosaic, and the next Hold Mosaics cell (index 4) is a space.
        let asm = styled_page(false, false, &[(20, &[0x17, 0x66, 0x1E, 0x0D, 0x1E])]);
        let row = &asm.styled_rows()[0];
        let cells = row_cells(row);
        assert_eq!(
            cells[3].1,
            mosaic(MosaicBlocks::from_code(0x66), MosaicLayout::Contiguous),
            "0/D own cell still shows the held mosaic"
        );
        assert_eq!(
            cells[4].1,
            StyledCell::Char(' '),
            "a change of size resets the held mosaic"
        );

        // 0/C Normal Size when already normal size reinforces the existing
        // size: the held mosaic survives it.
        let asm = styled_page(false, false, &[(20, &[0x17, 0x66, 0x1E, 0x0C, 0x1E])]);
        let row = &asm.styled_rows()[0];
        let cells = row_cells(row);
        assert_eq!(
            cells[4].1,
            mosaic(MosaicBlocks::from_code(0x66), MosaicLayout::Contiguous),
            "0/C at normal size keeps the held mosaic"
        );

        // 0/D while already double height reinforces the size: no reset.
        let asm = styled_page(false, false, &[(20, &[0x0D, 0x17, 0x66, 0x1E, 0x0D, 0x1E])]);
        let row = &asm.styled_rows()[0];
        let cells = row_cells(row);
        assert_eq!(
            cells[5].1,
            mosaic(MosaicBlocks::from_code(0x66), MosaicLayout::Contiguous),
            "0/D at double height keeps the held mosaic"
        );
    }

    #[test]
    fn styled_rows_hold_mosaics_is_not_reset_by_hold_mode_change() {
        // 1/F Release Mosaics cancels Hold Mosaics; re-asserting 1/E must show
        // the same held mosaic (a change in Hold Mosaics mode does not reset
        // it).
        let asm = styled_page(false, false, &[(20, &[0x17, 0x66, 0x1E, 0x1F, 0x1E])]);
        let row = &asm.styled_rows()[0];
        let cells = row_cells(row);
        assert_eq!(
            cells[3].1,
            mosaic(MosaicBlocks::from_code(0x66), MosaicLayout::Contiguous),
            "1/F own cell still shows the held mosaic"
        );
        assert_eq!(
            cells[4].1,
            mosaic(MosaicBlocks::from_code(0x66), MosaicLayout::Contiguous),
            "re-holding shows the same held mosaic"
        );
    }

    #[test]
    fn styled_rows_no_response_codes_have_no_effect_and_display_a_space() {
        // 0/0, 0/E, 0/F and 1/0 have no response at Levels 1 and 1.5: their
        // cell is a space and the following character keeps the default style.
        for code in [0x00u8, 0x0E, 0x0F, 0x10] {
            let asm = styled_page(false, false, &[(20, &[code, b'A'])]);
            let row = &asm.styled_rows()[0];
            assert_eq!(trimmed(row), " A", "code {code:#04X}");
            assert_eq!(cell_at(row, 0), StyledCell::Char(' '));
            assert_eq!(style_at(row, 1), START_STYLE, "code {code:#04X}");
            assert_eq!(cell_at(row, 1), StyledCell::Char('A'));
        }
    }

    #[test]
    fn styled_rows_esc_has_no_effect_without_enhancement_packets() {
        let asm = styled_page(false, false, &[(20, &[0x1B, b'A'])]);
        let row = &asm.styled_rows()[0];
        assert_eq!(trimmed(row), " A");
        assert_eq!(style_at(row, 1), START_STYLE);
    }

    #[test]
    fn styled_rows_boxed_page_displays_only_cells_between_start_and_end_box() {
        let mut row = vec![b' ', b' ', b' ', b'x', START_BOX, START_BOX, b' '];
        row.extend_from_slice(b"Hi");
        row.extend_from_slice(&[b' ', END_BOX, END_BOX, b'y', b'z']);
        let asm = styled_page(true, false, &[(20, &row)]);
        let rows = asm.styled_rows();
        assert_eq!(rows.len(), 1);
        let text = String::from(rows[0].text().trim());
        assert_eq!(text, "Hi");
        assert_eq!(asm.display_text(), "Hi");
    }

    #[test]
    fn styled_rows_unboxed_page_displays_every_cell() {
        let asm = styled_page(false, false, &[(20, b"plain")]);
        let rows = asm.styled_rows();
        assert_eq!(trimmed(&rows[0]), "plain");
    }

    #[test]
    fn styled_rows_inhibited_page_has_no_rows() {
        let asm = styled_page(false, true, &[(20, b"hidden")]);
        assert!(asm.styled_rows().is_empty());
        assert_eq!(asm.display_text(), "");
    }

    #[test]
    fn styled_rows_style_runs_merge_only_adjacent_equal_styles() {
        // 0/3 at col 0 colours "AB" yellow (cols 1-2); 0/1 at col 3 is a
        // space in the yellow style (cols 3), then "C" red at col 4.
        let asm = styled_page(false, false, &[(20, &[0x03, b'A', b'B', 0x01, b'C'])]);
        let row = &asm.styled_rows()[0];
        assert_eq!(trimmed(row), " AB C");
        let spans = row.spans();
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].start_col(), 0);
        assert_eq!(spans[0].width(), 1);
        assert_eq!(*spans[0].style(), START_STYLE);
        assert_eq!(spans[1].start_col(), 1);
        assert_eq!(spans[1].width(), 3);
        assert_eq!(spans[1].style().foreground, TeletextColour::Yellow);
        assert_eq!(spans[2].start_col(), 4);
        assert_eq!(spans[2].width(), 1);
        assert_eq!(spans[2].style().foreground, TeletextColour::Red);
    }

    #[test]
    fn styled_rows_colour_names_are_the_table_26_names() {
        let names = [
            (TeletextColour::Black, "Black"),
            (TeletextColour::Red, "Red"),
            (TeletextColour::Green, "Green"),
            (TeletextColour::Yellow, "Yellow"),
            (TeletextColour::Blue, "Blue"),
            (TeletextColour::Magenta, "Magenta"),
            (TeletextColour::Cyan, "Cyan"),
            (TeletextColour::White, "White"),
        ];
        for (colour, name) in names {
            assert_eq!(colour.name(), name);
            assert_eq!(alloc::format!("{colour}"), name);
        }
        assert_eq!(
            MosaicLayout::Contiguous.name(),
            "Contiguous Mosaic Graphics"
        );
        assert_eq!(MosaicLayout::Separated.name(), "Separated Mosaic Graphics");
    }

    #[test]
    fn styled_rows_every_table_26_code_is_exercised_at_level_1() {
        // Each of the 32 codes 0x00..=0x1F through the row builder: a row
        // [code, 'A', 'B'] must produce three cells without panicking, and
        // the four no-response codes leave 'A' in the default style.
        for code in 0x00u8..=0x1F {
            // The trailing 0/7 Alpha White ends conceal (1/8), so the cell
            // after it always shows and the row is never empty; for every
            // other code it is a no-op colour reset.
            let asm = styled_page(false, false, &[(20, &[code, b'A', b'B', 0x07, b'C'])]);
            let rows = asm.styled_rows();
            assert_eq!(rows.len(), 1, "code {code:#04X}");
            let cells = row_cells(&rows[0]);
            assert!(cells.len() >= 3, "code {code:#04X}");
            if (0x11..=0x17).contains(&code) {
                // A mosaic colour code selects G1: the following characters
                // are mosaics, not alphanumerics (0/7 switches back to G0).
                assert!(
                    matches!(cells[1].1, StyledCell::Mosaic { .. }),
                    "code {code:#04X}"
                );
                assert!(
                    matches!(cells[2].1, StyledCell::Mosaic { .. }),
                    "code {code:#04X}"
                );
            } else if code == 0x18 {
                // 1/8 Conceal is Set-At and holds A and B concealed (spaces).
                assert_eq!(cells[1].1, StyledCell::Char(' '), "code {code:#04X}");
                assert_eq!(cells[2].1, StyledCell::Char(' '), "code {code:#04X}");
            } else {
                assert!(
                    matches!(cells[1].1, StyledCell::Char('A')),
                    "code {code:#04X}"
                );
                assert!(
                    matches!(cells[2].1, StyledCell::Char('B')),
                    "code {code:#04X}"
                );
            }
        }
    }

    #[test]
    fn push_returns_completed_page_on_the_next_same_magazine_header_in_parallel_mode() {
        // Parallel mode (C11 = 0): the next header of the same magazine ends
        // the page, whatever its page number.
        let mut asm = PageAssembler::new(8, 0x88);
        assert!(
            asm.push(&field_from_block(
                build_page_header(8, 0x88, true, true, false),
                0
            ))
            .is_none()
        );
        assert!(
            asm.push(&field_from_block(build_boxed_row(8, 20, "HI"), 20))
                .is_none()
        );
        let completed = asm
            .push(&field_from_block(
                build_page_header(8, 0x01, true, false, false),
                0,
            ))
            .expect("the next header of the same magazine completes the page");
        assert_eq!(completed.header().page, 0x88);
        assert!(completed.header().subtitle);
        assert_eq!(completed.rows().len(), 1);
        assert_eq!(completed.rows()[0].row(), 20);
        assert_eq!(completed.rows()[0].text().trim(), "HI");
        // No transmission in progress now.
        assert!(
            asm.push(&field_from_block(build_boxed_row(8, 20, "HI"), 20))
                .is_none()
        );
    }

    #[test]
    fn parallel_mode_other_magazine_header_does_not_end_the_page() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_page_header(8, 0x88, true, true, false),
            0,
        ));
        asm.push(&field_from_block(build_boxed_row(8, 20, "HI"), 20));
        // A header on another magazine is ignored in parallel mode.
        assert!(
            asm.push(&field_from_block(
                build_page_header(1, 0x01, true, false, false),
                0
            ))
            .is_none()
        );
        assert_eq!(asm.display_text(), "HI");
        // The same magazine's header still completes it with the pre-other-page rows.
        let completed = asm
            .push(&field_from_block(
                build_page_header(8, 0x01, true, false, false),
                0,
            ))
            .expect("same-magazine header completes");
        assert_eq!(completed.rows()[0].text().trim(), "HI");
    }

    #[test]
    fn serial_mode_ends_the_page_on_any_magazines_header() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_page_header(8, 0x88, true, true, true),
            0,
        ));
        asm.push(&field_from_block(build_boxed_row(8, 20, "HI"), 20));
        let completed = asm
            .push(&field_from_block(
                build_page_header(1, 0x01, true, false, true),
                0,
            ))
            .expect("any magazine's header completes a serial page");
        assert_eq!(completed.header().page, 0x88);
        assert_eq!(completed.rows()[0].text().trim(), "HI");
        assert!(!asm.active || asm.display_text().is_empty());
    }

    #[test]
    fn completed_page_is_the_pre_erase_content_when_the_next_header_has_c4() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_page_header(8, 0x88, true, true, false),
            0,
        ));
        asm.push(&field_from_block(build_boxed_row(8, 20, "HI"), 20));
        let completed = asm
            .push(&field_from_block(
                build_page_header(8, 0x88, true, true, false),
                0,
            ))
            .expect("the next header of the tracked page completes it");
        assert_eq!(completed.rows()[0].text().trim(), "HI");
        // The erase-page on the terminating header has cleared the assembler.
        assert_eq!(asm.display_text(), "");
    }

    #[test]
    fn undecodable_header_still_ends_the_page() {
        let mut asm = PageAssembler::new(8, 0x88);
        asm.push(&field_from_block(
            build_page_header(8, 0x88, true, true, false),
            0,
        ));
        asm.push(&field_from_block(build_boxed_row(8, 20, "HI"), 20));
        let mut bad = build_page_header(8, 0x01, true, false, false);
        bad[PAGE_TENS_OFFSET] ^= 0b11;
        let completed = asm
            .push(&field_from_block(bad, 0))
            .expect("an undecodable header of this magazine still completes the page");
        assert_eq!(completed.rows()[0].text().trim(), "HI");
        assert!(!asm.active);
        assert!(
            asm.push(&field_from_block(build_boxed_row(8, 20, "HI"), 20))
                .is_none()
        );
    }
}
