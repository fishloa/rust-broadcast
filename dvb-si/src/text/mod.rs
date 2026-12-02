//! DVB-SI text decoding — ETSI EN 300 468 Annex A.
//!
//! Covers the full Annex A Table A.3 selector set: the default Latin table
//! (Figure A.1, an ISO 6937 superset — see `iso_6937_single`), ISO 8859-n
//! (single-byte 0x01–0x0B and extended 0x10 forms), UCS-2 BE (0x11),
//! KS X 1001 Korean (0x12, decoded as EUC-KR), GB-2312 Simplified Chinese
//! (0x13, decoded via GBK which is a GB-2312 superset), Big5 Traditional
//! Chinese (0x14), UTF-8 (0x15), and the 0x1F `encoding_type_id` escape
//! (no ids are registered for broadcast use — yields U+FFFD). Reserved
//! selectors (0x08, 0x0C–0x0F, 0x16–0x1E) yield U+FFFD per byte. The
//! selector → decoder table is generated into
//! `private/specs-verified/dvb/dvb-si/COVERAGE.md`.
//! The ISO 8859 parts are tabulated in this crate (`iso8859`), so the default
//! Latin table, every ISO 8859 part, UCS-2 and UTF-8 decode with no codec
//! dependency, `no_std` included. KS X 1001, GB-2312 and Big5 need the
//! `encoding_rs` codec tables and the `legacy-charsets` feature (off by
//! default): without it [`try_decode_dvb_string`] / [`DvbText::try_decode`]
//! return [`Error::CharsetNotEnabled`](crate::Error::CharsetNotEnabled) naming
//! the [`LegacyCharset`], while the infallible [`decode_dvb_string`] /
//! [`DvbText::decode`] yield U+FFFD per byte; the raw bytes stay available.
//!
//! Glyph mappings are pinned to EN 300 468 V1.19.1 (2025-02) Figure A.1
//! "Character code table 00 - Latin alphabet with Unicode equivalents"
//! (PDF p. 159, vendored at `private/specs/etsi_en_300_468_v01.19.01_dvb_si.pdf`;
//! transcription in
//! `private/specs-verified/dvb/dvb-si/tables/en_300_468/figure-a1-character-code-table-00-default-latin-alphabet.md`).
//!
//! [`DvbText`] wraps the raw wire bytes and decodes only on demand — parsing
//! stays zero-copy; decoding happens when you call [`DvbText::decode`], `Display`,
//! or serde:
//!
//! ```
//! use dvb_si::text::{DvbText, LangCode};
//!
//! // Leading 0x15 is the Annex A UTF-8 selector; "café" follows.
//! let name = DvbText::new(&[0x15, b'c', b'a', b'f', 0xC3, 0xA9]);
//! assert_eq!(name.decode(), "café");
//! assert_eq!(name.raw(), &[0x15, b'c', b'a', b'f', 0xC3, 0xA9]); // selector kept
//!
//! // A selector-less default-Latin (ISO 6937) sequence: combining acute + e → é.
//! assert_eq!(DvbText::new(&[0xC2, b'e']).decode(), "é");
//!
//! // LangCode is 3 raw bytes (ISO 639-2 / ISO 3166) decoded lossily on demand.
//! assert_eq!(LangCode::new(*b"fre").as_str(), "fre");
//! ```

mod iso8859;

use alloc::borrow::Cow;
use alloc::string::String;

/// A 3-byte ISO 639-2 / ISO 3166 code.
pub const LANG_CODE_LEN: usize = 3;
/// Table A.3: first byte at or above this is default-Latin text with no selector.
const DEFAULT_TABLE_MIN: u8 = 0x20;
/// Table A.3 selector for the extended ISO 8859 form.
const ISO8859_EXTENDED_SELECTOR: u8 = 0x10;
/// Bytes in an extended ISO 8859 selector sequence.
const ISO8859_EXTENDED_SELECTOR_LEN: usize = 3;
/// Offset of the ISO 8859 part number after the extended selector.
const ISO8859_PART_OFFSET: usize = 2;
/// Table A.3 selector for the `encoding_type_id` escape.
const ENCODING_TYPE_ID_SELECTOR: u8 = 0x1F;
/// Bytes in an `encoding_type_id` selector sequence.
const ENCODING_TYPE_ID_SELECTOR_LEN: usize = 2;
/// Bytes a Figure A.1 combining-prefix sequence occupies.
const COMBINING_SEQUENCE_LEN: usize = 2;
/// Bytes in one UCS-2 code unit.
const UCS2_CODE_UNIT_LEN: usize = core::mem::size_of::<u16>();
/// First byte of the Figure A.1 non-spacing (combining-prefix) row.
const COMBINING_ROW_START: u8 = 0xC0;
/// Last byte of the Figure A.1 non-spacing (combining-prefix) row.
const COMBINING_ROW_END: u8 = 0xCF;
/// Figure A.1 combining prefix: grave.
const COMBINING_GRAVE: u8 = 0xC1;
/// Figure A.1 combining prefix: acute.
const COMBINING_ACUTE: u8 = 0xC2;
/// Figure A.1 combining prefix: circumflex.
const COMBINING_CIRCUMFLEX: u8 = 0xC3;
/// Figure A.1 combining prefix: tilde.
const COMBINING_TILDE: u8 = 0xC4;
/// Figure A.1 combining prefix: macron.
const COMBINING_MACRON: u8 = 0xC5;
/// Figure A.1 combining prefix: breve.
const COMBINING_BREVE: u8 = 0xC6;
/// Figure A.1 combining prefix: dot above.
const COMBINING_DOT_ABOVE: u8 = 0xC7;
/// Figure A.1 combining prefix: diaeresis.
const COMBINING_DIAERESIS: u8 = 0xC8;
/// Figure A.1 combining prefix: ring above.
const COMBINING_RING_ABOVE: u8 = 0xCA;
/// Figure A.1 combining prefix: cedilla.
const COMBINING_CEDILLA: u8 = 0xCB;
/// Figure A.1 combining prefix: double acute.
const COMBINING_HUNGARUMLAUT: u8 = 0xCD;
/// Figure A.1 combining prefix: ogonek.
const COMBINING_OGONEK: u8 = 0xCE;
/// Figure A.1 combining prefix: caron.
const COMBINING_CARON: u8 = 0xCF;

/// A Table A.3 character set whose codec tables come from `encoding_rs` and
/// so need the `legacy-charsets` feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LegacyCharset {
    /// KS X 1001 Korean (selector 0x12), decoded as EUC-KR.
    Ksx1001,
    /// GB-2312 Simplified Chinese (selector 0x13), decoded via GBK (a GB-2312
    /// superset).
    Gb2312,
    /// Big5 Traditional Chinese (selector 0x14).
    Big5,
}

impl LegacyCharset {
    /// The Table A.3 name of the character set.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ksx1001 => "KS X 1001",
            Self::Gb2312 => "GB-2312",
            Self::Big5 => "Big5",
        }
    }
}

broadcast_core::impl_spec_display!(LegacyCharset);

/// Decode a DVB text payload (e.g. short_event_descriptor event_name_char)
/// into an owned UTF-8 `String`. The first byte may be a charset indicator
/// per ETSI EN 300 468 Annex A Table A.3.
///
/// Infallible: a [`LegacyCharset`] body decoded without the
/// `legacy-charsets` feature yields U+FFFD per byte, as a reserved selector
/// does. [`try_decode_dvb_string`] reports that case as an error instead.
#[must_use]
pub fn decode_dvb_string(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let (charset, body) = split_charset(bytes);
    let decoded = decode_charset(charset, body).unwrap_or_else(|_| replacement(body));
    strip_control_codes(decoded)
}

/// [`decode_dvb_string`], but a body in a [`LegacyCharset`] while the
/// `legacy-charsets` feature is off is
/// [`Error::CharsetNotEnabled`](crate::Error::CharsetNotEnabled) rather than
/// replacement characters.
///
/// # Errors
///
/// [`Error::CharsetNotEnabled`](crate::Error::CharsetNotEnabled) as above.
pub fn try_decode_dvb_string(bytes: &[u8]) -> crate::Result<String> {
    if bytes.is_empty() {
        return Ok(String::new());
    }
    let (charset, body) = split_charset(bytes);
    decode_charset(charset, body)
        .map(strip_control_codes)
        .map_err(|charset| crate::Error::CharsetNotEnabled { charset })
}

fn replacement(body: &[u8]) -> String {
    body.iter().map(|_| char::REPLACEMENT_CHARACTER).collect()
}

/// Decode `body` in `charset`, before the Annex A.1 control-code pass.
fn decode_charset(charset: Charset, body: &[u8]) -> core::result::Result<String, LegacyCharset> {
    Ok(match charset {
        Charset::Iso6937 => decode_iso_6937(body),
        Charset::Iso8859(n) => decode_iso_8859(n, body),
        Charset::Utf8 => String::from_utf8_lossy(body).into_owned(),
        Charset::Ucs2Be => decode_ucs2_be(body),
        Charset::Legacy(legacy) => return decode_legacy(legacy, body),
        Charset::Unsupported(_indicator) => replacement(body),
    })
}

#[cfg(feature = "legacy-charsets")]
fn decode_legacy(
    charset: LegacyCharset,
    body: &[u8],
) -> core::result::Result<String, LegacyCharset> {
    let encoding = match charset {
        LegacyCharset::Ksx1001 => encoding_rs::EUC_KR,
        LegacyCharset::Gb2312 => encoding_rs::GBK,
        LegacyCharset::Big5 => encoding_rs::BIG5,
    };
    let (cow, _, _) = encoding.decode(body);
    Ok(cow.into_owned())
}

#[cfg(not(feature = "legacy-charsets"))]
fn decode_legacy(
    charset: LegacyCharset,
    _body: &[u8],
) -> core::result::Result<String, LegacyCharset> {
    Err(charset)
}

/// `true` for a decoded char the Annex A.1 control-code pass must touch:
/// C0 / C1 controls and the `U+E080..U+E09F` PUA control block.
fn is_control_char(c: char) -> bool {
    matches!(c as u32, 0x00..0x20 | 0x80..0xA0 | 0xE080..0xE0A0)
}

/// Apply the Annex A.1 control-code rules to an already-decoded string:
/// single-byte tables use 0x86 emphasis on, 0x87 emphasis off and 0x8A CR/LF
/// (-> space), other C0/C1 controls are stripped; two-byte tables (Table A.2)
/// carry the same functions at U+E086 / U+E087 / U+E08A in the ISO 10646 PUA,
/// and the rest of U+E080..U+E09F is reserved and stripped.
///
/// Text without any control char (the overwhelmingly common case) is
/// returned as is — no second copy; otherwise one right-sized pass (audit
/// r02-O4: this used to `collect()` a fresh, growing `String` every time).
fn strip_control_codes(decoded: String) -> String {
    if !decoded.chars().any(is_control_char) {
        return decoded;
    }
    let mut out = String::with_capacity(decoded.len());
    out.extend(decoded.chars().filter_map(|c| match c as u32 {
        0x86 | 0x87 | 0xE086 | 0xE087 => None,
        0x8A | 0xE08A => Some(' '),
        0x0A => Some(' '),
        0x00..0x20 => None,
        0x80..0xA0 => None,
        0xE080..0xE0A0 => None,
        _ => Some(c),
    }));
    out
}

/// Selector-less printable ASCII: decodes to itself.
fn is_plain_ascii(bytes: &[u8]) -> bool {
    bytes.iter().all(|&b| b.is_ascii() && b >= b' ')
}

/// Convenience wrapper returning `Cow::Borrowed` for pure-ASCII input,
/// `Cow::Owned` otherwise.
#[must_use]
pub fn decode(bytes: &[u8]) -> Cow<'_, str> {
    if is_plain_ascii(bytes) {
        return Cow::Borrowed(core::str::from_utf8(bytes).unwrap_or(""));
    }
    Cow::Owned(decode_dvb_string(bytes))
}

/// Borrowed DVB-encoded text (EN 300 468 Annex A). Wraps the raw selector +
/// body bytes; decoding happens only on [`DvbText::decode`] / `Display` /
/// serde — never in the parse hot path.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct DvbText<'a>(&'a [u8]);

impl<'a> DvbText<'a> {
    /// Wrap raw Annex A bytes (charset selector included, if any).
    #[must_use]
    pub const fn new(raw: &'a [u8]) -> Self {
        Self(raw)
    }
    /// The raw wire bytes, selector included.
    #[must_use]
    pub const fn raw(&self) -> &'a [u8] {
        self.0
    }
    /// Decode per Annex A (Table A.3 selector + control codes). Borrows only
    /// for selector-less printable-ASCII input; any charset selector byte
    /// forces an owned decode.
    #[must_use]
    pub fn decode(&self) -> Cow<'a, str> {
        decode(self.0)
    }
    /// [`Self::decode`], but text in a [`LegacyCharset`] while the
    /// `legacy-charsets` feature is off is an error instead of U+FFFD.
    ///
    /// # Errors
    ///
    /// [`Error::CharsetNotEnabled`](crate::Error::CharsetNotEnabled).
    pub fn try_decode(&self) -> crate::Result<Cow<'a, str>> {
        if is_plain_ascii(self.0) {
            return Ok(decode(self.0));
        }
        try_decode_dvb_string(self.0).map(Cow::Owned)
    }
}

impl core::ops::Deref for DvbText<'_> {
    /// Derefs to the raw wire bytes (selector included) — `len()`/indexing are
    /// byte counts for serialization, not decoded character counts.
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.0
    }
}

impl core::fmt::Display for DvbText<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.decode())
    }
}

impl core::fmt::Debug for DvbText<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "DvbText({:?})", self.decode())
    }
}

impl<'a> From<&'a [u8]> for DvbText<'a> {
    fn from(raw: &'a [u8]) -> Self {
        Self(raw)
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for DvbText<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.decode())
    }
}
// Serialize-only: re-encoding decoded text into DVB charset bytes is lossy.
// Structs holding DvbText derive Serialize only; re-parse from wire bytes.

/// ISO 639-2 language code or ISO 3166 country code — 3 raw bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct LangCode([u8; LANG_CODE_LEN]);

impl LangCode {
    /// The code from its three bytes.
    #[must_use]
    pub const fn new(bytes: [u8; LANG_CODE_LEN]) -> Self {
        Self(bytes)
    }

    /// The three bytes, by value.
    #[must_use]
    pub const fn get(self) -> [u8; LANG_CODE_LEN] {
        self.0
    }

    /// The code as a string; lossy (U+FFFD) for non-ASCII garbage.
    #[must_use]
    pub fn as_str(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.0)
    }
}

impl core::ops::Deref for LangCode {
    type Target = [u8; LANG_CODE_LEN];
    fn deref(&self) -> &[u8; LANG_CODE_LEN] {
        &self.0
    }
}

impl core::fmt::Display for LangCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.as_str())
    }
}

impl core::fmt::Debug for LangCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "LangCode::new({})", self.as_str())
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for LangCode {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.as_str())
    }
}

#[derive(Debug)]
enum Charset {
    Iso6937,
    Iso8859(u8),
    Utf8,
    Ucs2Be,
    /// KS X 1001, GB-2312 or Big5 (selectors 0x12–0x14).
    Legacy(LegacyCharset),
    Unsupported(u8),
}

fn split_charset(bytes: &[u8]) -> (Charset, &[u8]) {
    match bytes[0] {
        b if b >= DEFAULT_TABLE_MIN => (Charset::Iso6937, bytes),
        0x00 => (Charset::Iso6937, &bytes[1..]),
        // Table A.3: 0x01..=0x0B map to ISO 8859-5..-15, EXCEPT 0x08 which is
        // "reserved for future use" (there is no ISO 8859-12).
        0x08 => (Charset::Unsupported(0x08), &bytes[1..]),
        0x01..=0x0B => (Charset::Iso8859(bytes[0] + 4), &bytes[1..]),
        ISO8859_EXTENDED_SELECTOR
            if bytes.len() >= ISO8859_EXTENDED_SELECTOR_LEN && bytes[1] == 0 =>
        {
            (
                Charset::Iso8859(bytes[ISO8859_PART_OFFSET]),
                &bytes[ISO8859_EXTENDED_SELECTOR_LEN..],
            )
        }
        0x11 => (Charset::Ucs2Be, &bytes[1..]),
        0x12 => (Charset::Legacy(LegacyCharset::Ksx1001), &bytes[1..]),
        0x13 => (Charset::Legacy(LegacyCharset::Gb2312), &bytes[1..]),
        0x14 => (Charset::Legacy(LegacyCharset::Big5), &bytes[1..]),
        0x15 => (Charset::Utf8, &bytes[1..]),
        // 0x1F: an 8-bit encoding_type_id follows (Table A.4 area); no ids are
        // registered for broadcast text — treat the body as undecodable.
        ENCODING_TYPE_ID_SELECTOR if bytes.len() >= ENCODING_TYPE_ID_SELECTOR_LEN => (
            Charset::Unsupported(ENCODING_TYPE_ID_SELECTOR),
            &bytes[ENCODING_TYPE_ID_SELECTOR_LEN..],
        ),
        other => (Charset::Unsupported(other), &bytes[1..]),
    }
}

fn decode_iso_6937(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // 0xC0..=0xCF is the Figure A.1 non-spacing (combining-prefix) row.
        if (COMBINING_ROW_START..=COMBINING_ROW_END).contains(&b) {
            match combining_mark(b) {
                Some(mark) if i + 1 < bytes.len() => {
                    let base = bytes[i + 1];
                    if let Some(c) = combine(b, base) {
                        out.push(c);
                    } else {
                        // No precomposed form — emit base + Unicode combining
                        // mark, which is canonically equivalent.
                        out.push(iso_6937_single(base));
                        out.push(mark);
                    }
                    i += COMBINING_SEQUENCE_LEN;
                }
                // Undefined prefix (0xC0/0xC9/0xCC) or dangling prefix at end.
                _ => {
                    out.push('\u{FFFD}');
                    i += 1;
                }
            }
            continue;
        }
        out.push(iso_6937_single(b));
        i += 1;
    }
    out
}

/// Decode a single (non-combining) byte of the default Latin table.
///
/// Source: ETSI EN 300 468 V1.19.1 (2025-02) Figure A.1 — "Character code
/// table 00 - Latin alphabet with Unicode equivalents" (PDF p. 159). Per the
/// note under the figure, the table is a superset of ISO/IEC 6937 with the
/// Euro symbol (U+20AC) added at position 0xA4. Grey (undefined) positions
/// decode to U+FFFD.
fn iso_6937_single(b: u8) -> char {
    match b {
        0x00..=0x7F => b as char,
        // Preserve ETSI Annex A.2 C1 control codes so the post-filter can act on them.
        0x86 | 0x87 | 0x8A => b as char,
        0x80..=0x9F => '\u{FFFD}',
        0xA0 => '\u{00A0}', // NBSP
        0xA1 => '¡',
        0xA2 => '¢',
        0xA3 => '£',
        0xA4 => '\u{20AC}', // € — DVB addition (note under Figure A.1)
        0xA5 => '¥',
        0xA6 => '\u{FFFD}', // undefined
        0xA7 => '§',
        0xA8 => '\u{00A4}', // ¤ general currency sign
        0xA9 => '\u{2018}', // ' left single quotation mark
        0xAA => '\u{201C}', // " left double quotation mark
        0xAB => '«',
        0xAC => '\u{2190}', // ←
        0xAD => '\u{2191}', // ↑
        0xAE => '\u{2192}', // →
        0xAF => '\u{2193}', // ↓
        0xB0 => '°',
        0xB1 => '±',
        0xB2 => '²',
        0xB3 => '³',
        0xB4 => '\u{00D7}', // ×
        0xB5 => 'µ',
        0xB6 => '¶',
        0xB7 => '·',
        0xB8 => '\u{00F7}', // ÷
        0xB9 => '\u{2019}', // ' right single quotation mark
        0xBA => '\u{201D}', // " right double quotation mark
        0xBB => '»',
        0xBC => '¼',
        0xBD => '½',
        0xBE => '¾',
        0xBF => '¿',
        // Combining-prefix row; reached only for a dangling/undefined prefix.
        0xC0..=0xCF => '\u{FFFD}',
        0xD0 => '\u{2015}', // ― horizontal bar
        0xD1 => '¹',
        0xD2 => '®',
        0xD3 => '©',
        0xD4 => '\u{2122}', // ™
        0xD5 => '\u{266A}', // ♪ eighth note
        0xD6 => '¬',
        0xD7 => '\u{00A6}',        // ¦ broken bar
        0xD8..=0xDB => '\u{FFFD}', // undefined
        0xDC => '\u{215B}',        // ⅛
        0xDD => '\u{215C}',        // ⅜
        0xDE => '\u{215D}',        // ⅝
        0xDF => '\u{215E}',        // ⅞
        0xE0 => '\u{2126}',        // Ω OHM SIGN
        0xE1 => 'Æ',
        0xE2 => '\u{0110}', // Đ
        0xE3 => 'ª',
        0xE4 => '\u{0126}', // Ħ
        0xE5 => '\u{FFFD}', // undefined
        0xE6 => '\u{0132}', // Ĳ
        0xE7 => '\u{013F}', // Ŀ
        0xE8 => '\u{0141}', // Ł
        0xE9 => 'Ø',
        0xEA => '\u{0152}', // Œ
        0xEB => 'º',
        0xEC => 'Þ',
        0xED => '\u{0166}', // Ŧ
        0xEE => '\u{014A}', // Ŋ
        0xEF => '\u{0149}', // ŉ
        0xF0 => '\u{0138}', // ĸ
        0xF1 => 'æ',
        0xF2 => '\u{0111}', // đ
        0xF3 => 'ð',
        0xF4 => '\u{0127}', // ħ
        0xF5 => '\u{0131}', // ı dotless i
        0xF6 => '\u{0133}', // ĳ
        0xF7 => '\u{0140}', // ŀ
        0xF8 => '\u{0142}', // ł
        0xF9 => 'ø',
        0xFA => '\u{0153}', // œ
        0xFB => 'ß',
        0xFC => '\u{00FE}', // þ
        0xFD => '\u{0167}', // ŧ
        0xFE => '\u{014B}', // ŋ
        0xFF => '\u{00AD}', // SHY soft hyphen
    }
}

/// Unicode combining mark for a Figure A.1 non-spacing prefix byte
/// (row 0xC0..=0xCF). `None` for the undefined positions 0xC0/0xC9/0xCC.
fn combining_mark(prefix: u8) -> Option<char> {
    Some(match prefix {
        COMBINING_GRAVE => '\u{0300}',        // grave
        COMBINING_ACUTE => '\u{0301}',        // acute
        COMBINING_CIRCUMFLEX => '\u{0302}',   // circumflex
        COMBINING_TILDE => '\u{0303}',        // tilde
        COMBINING_MACRON => '\u{0304}',       // macron
        COMBINING_BREVE => '\u{0306}',        // breve
        COMBINING_DOT_ABOVE => '\u{0307}',    // dot above
        COMBINING_DIAERESIS => '\u{0308}',    // diaeresis
        COMBINING_RING_ABOVE => '\u{030A}',   // ring above
        COMBINING_CEDILLA => '\u{0327}',      // cedilla
        COMBINING_HUNGARUMLAUT => '\u{030B}', // double acute
        COMBINING_OGONEK => '\u{0328}',       // ogonek
        COMBINING_CARON => '\u{030C}',        // caron
        _ => return None,
    })
}

fn combine(prefix: u8, base: u8) -> Option<char> {
    Some(match (prefix, base) {
        (COMBINING_GRAVE, b'A') => 'À',
        (COMBINING_GRAVE, b'E') => 'È',
        (COMBINING_GRAVE, b'I') => 'Ì',
        (COMBINING_GRAVE, b'O') => 'Ò',
        (COMBINING_GRAVE, b'U') => 'Ù',
        (COMBINING_GRAVE, b'a') => 'à',
        (COMBINING_GRAVE, b'e') => 'è',
        (COMBINING_GRAVE, b'i') => 'ì',
        (COMBINING_GRAVE, b'o') => 'ò',
        (COMBINING_GRAVE, b'u') => 'ù',
        (COMBINING_ACUTE, b'A') => 'Á',
        (COMBINING_ACUTE, b'E') => 'É',
        (COMBINING_ACUTE, b'I') => 'Í',
        (COMBINING_ACUTE, b'O') => 'Ó',
        (COMBINING_ACUTE, b'U') => 'Ú',
        (COMBINING_ACUTE, b'Y') => 'Ý',
        (COMBINING_ACUTE, b'a') => 'á',
        (COMBINING_ACUTE, b'e') => 'é',
        (COMBINING_ACUTE, b'i') => 'í',
        (COMBINING_ACUTE, b'o') => 'ó',
        (COMBINING_ACUTE, b'u') => 'ú',
        (COMBINING_ACUTE, b'y') => 'ý',
        (COMBINING_ACUTE, b'C') => 'Ć',
        (COMBINING_ACUTE, b'c') => 'ć',
        (COMBINING_ACUTE, b'L') => 'Ĺ',
        (COMBINING_ACUTE, b'l') => 'ĺ',
        (COMBINING_ACUTE, b'N') => 'Ń',
        (COMBINING_ACUTE, b'n') => 'ń',
        (COMBINING_ACUTE, b'R') => 'Ŕ',
        (COMBINING_ACUTE, b'r') => 'ŕ',
        (COMBINING_ACUTE, b'S') => 'Ś',
        (COMBINING_ACUTE, b's') => 'ś',
        (COMBINING_ACUTE, b'Z') => 'Ź',
        (COMBINING_ACUTE, b'z') => 'ź',
        (COMBINING_CIRCUMFLEX, b'A') => 'Â',
        (COMBINING_CIRCUMFLEX, b'E') => 'Ê',
        (COMBINING_CIRCUMFLEX, b'I') => 'Î',
        (COMBINING_CIRCUMFLEX, b'O') => 'Ô',
        (COMBINING_CIRCUMFLEX, b'U') => 'Û',
        (COMBINING_CIRCUMFLEX, b'a') => 'â',
        (COMBINING_CIRCUMFLEX, b'e') => 'ê',
        (COMBINING_CIRCUMFLEX, b'i') => 'î',
        (COMBINING_CIRCUMFLEX, b'o') => 'ô',
        (COMBINING_CIRCUMFLEX, b'u') => 'û',
        (COMBINING_TILDE, b'A') => 'Ã',
        (COMBINING_TILDE, b'N') => 'Ñ',
        (COMBINING_TILDE, b'O') => 'Õ',
        (COMBINING_TILDE, b'a') => 'ã',
        (COMBINING_TILDE, b'n') => 'ñ',
        (COMBINING_TILDE, b'o') => 'õ',
        (COMBINING_TILDE, b'I') => 'Ĩ',
        (COMBINING_TILDE, b'i') => 'ĩ',
        (COMBINING_TILDE, b'U') => 'Ũ',
        (COMBINING_TILDE, b'u') => 'ũ',
        // macron
        (COMBINING_MACRON, b'A') => 'Ā',
        (COMBINING_MACRON, b'a') => 'ā',
        (COMBINING_MACRON, b'E') => 'Ē',
        (COMBINING_MACRON, b'e') => 'ē',
        (COMBINING_MACRON, b'I') => 'Ī',
        (COMBINING_MACRON, b'i') => 'ī',
        (COMBINING_MACRON, b'O') => 'Ō',
        (COMBINING_MACRON, b'o') => 'ō',
        (COMBINING_MACRON, b'U') => 'Ū',
        (COMBINING_MACRON, b'u') => 'ū',
        // breve
        (COMBINING_BREVE, b'A') => 'Ă',
        (COMBINING_BREVE, b'a') => 'ă',
        (COMBINING_BREVE, b'G') => 'Ğ',
        (COMBINING_BREVE, b'g') => 'ğ',
        (COMBINING_BREVE, b'U') => 'Ŭ',
        (COMBINING_BREVE, b'u') => 'ŭ',
        // dot above
        (COMBINING_DOT_ABOVE, b'C') => 'Ċ',
        (COMBINING_DOT_ABOVE, b'c') => 'ċ',
        (COMBINING_DOT_ABOVE, b'E') => 'Ė',
        (COMBINING_DOT_ABOVE, b'e') => 'ė',
        (COMBINING_DOT_ABOVE, b'G') => 'Ġ',
        (COMBINING_DOT_ABOVE, b'g') => 'ġ',
        (COMBINING_DOT_ABOVE, b'I') => 'İ',
        (COMBINING_DOT_ABOVE, b'Z') => 'Ż',
        (COMBINING_DOT_ABOVE, b'z') => 'ż',
        (COMBINING_DIAERESIS, b'A') => 'Ä',
        (COMBINING_DIAERESIS, b'E') => 'Ë',
        (COMBINING_DIAERESIS, b'I') => 'Ï',
        (COMBINING_DIAERESIS, b'O') => 'Ö',
        (COMBINING_DIAERESIS, b'U') => 'Ü',
        (COMBINING_DIAERESIS, b'Y') => 'Ÿ',
        (COMBINING_DIAERESIS, b'a') => 'ä',
        (COMBINING_DIAERESIS, b'e') => 'ë',
        (COMBINING_DIAERESIS, b'i') => 'ï',
        (COMBINING_DIAERESIS, b'o') => 'ö',
        (COMBINING_DIAERESIS, b'u') => 'ü',
        (COMBINING_DIAERESIS, b'y') => 'ÿ',
        // ring above
        (COMBINING_RING_ABOVE, b'A') => 'Å',
        (COMBINING_RING_ABOVE, b'a') => 'å',
        (COMBINING_RING_ABOVE, b'U') => 'Ů',
        (COMBINING_RING_ABOVE, b'u') => 'ů',
        (COMBINING_CEDILLA, b'C') => 'Ç',
        (COMBINING_CEDILLA, b'c') => 'ç',
        (COMBINING_CEDILLA, b'G') => 'Ģ',
        (COMBINING_CEDILLA, b'g') => 'ģ',
        (COMBINING_CEDILLA, b'K') => 'Ķ',
        (COMBINING_CEDILLA, b'k') => 'ķ',
        (COMBINING_CEDILLA, b'L') => 'Ļ',
        (COMBINING_CEDILLA, b'l') => 'ļ',
        (COMBINING_CEDILLA, b'N') => 'Ņ',
        (COMBINING_CEDILLA, b'n') => 'ņ',
        (COMBINING_CEDILLA, b'R') => 'Ŗ',
        (COMBINING_CEDILLA, b'r') => 'ŗ',
        (COMBINING_CEDILLA, b'S') => 'Ş',
        (COMBINING_CEDILLA, b's') => 'ş',
        (COMBINING_CEDILLA, b'T') => 'Ţ',
        (COMBINING_CEDILLA, b't') => 'ţ',
        // double acute
        (COMBINING_HUNGARUMLAUT, b'O') => 'Ő',
        (COMBINING_HUNGARUMLAUT, b'o') => 'ő',
        (COMBINING_HUNGARUMLAUT, b'U') => 'Ű',
        (COMBINING_HUNGARUMLAUT, b'u') => 'ű',
        // ogonek
        (COMBINING_OGONEK, b'A') => 'Ą',
        (COMBINING_OGONEK, b'a') => 'ą',
        (COMBINING_OGONEK, b'E') => 'Ę',
        (COMBINING_OGONEK, b'e') => 'ę',
        (COMBINING_OGONEK, b'I') => 'Į',
        (COMBINING_OGONEK, b'i') => 'į',
        (COMBINING_OGONEK, b'U') => 'Ų',
        (COMBINING_OGONEK, b'u') => 'ų',
        // caron
        (COMBINING_CARON, b'C') => 'Č',
        (COMBINING_CARON, b'c') => 'č',
        (COMBINING_CARON, b'D') => 'Ď',
        (COMBINING_CARON, b'd') => 'ď',
        (COMBINING_CARON, b'E') => 'Ě',
        (COMBINING_CARON, b'e') => 'ě',
        (COMBINING_CARON, b'L') => 'Ľ',
        (COMBINING_CARON, b'l') => 'ľ',
        (COMBINING_CARON, b'N') => 'Ň',
        (COMBINING_CARON, b'n') => 'ň',
        (COMBINING_CARON, b'R') => 'Ř',
        (COMBINING_CARON, b'r') => 'ř',
        (COMBINING_CARON, b'S') => 'Š',
        (COMBINING_CARON, b's') => 'š',
        (COMBINING_CARON, b'T') => 'Ť',
        (COMBINING_CARON, b't') => 'ť',
        (COMBINING_CARON, b'Z') => 'Ž',
        (COMBINING_CARON, b'z') => 'ž',
        _ => return None,
    })
}

fn decode_iso_8859(n: u8, bytes: &[u8]) -> String {
    // ISO/IEC 8859-1 (Latin-1) is the first 256 Unicode code points exactly, so
    // a byte→char cast is a correct decode.
    if n == 1 {
        return bytes.iter().map(|&b| char::from(b)).collect();
    }
    iso8859::decode(n, bytes).unwrap_or_else(|| replacement(bytes))
}

fn decode_ucs2_be(bytes: &[u8]) -> String {
    // `decode_utf16` straight off the byte pairs: no intermediate `Vec<u16>`.
    // Lone surrogates become U+FFFD (the old `from_utf16_lossy` behaviour); a
    // trailing odd byte is dropped, as `chunks_exact` always did.
    //
    // Capacity = the wire length: exact for 2-byte-UTF-8 scripts (Cyrillic,
    // Greek, ...), one growth step for 3-byte CJK, a 2x slack for ASCII.
    let mut out = String::with_capacity(bytes.len());
    out.extend(
        char::decode_utf16(
            bytes
                .chunks_exact(UCS2_CODE_UNIT_LEN)
                .map(|pair| u16::from_be_bytes([pair[0], pair[1]])),
        )
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER)),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{format, string::ToString};

    #[test]
    fn decode_empty_input_returns_empty_string() {
        assert_eq!(decode_dvb_string(&[]), "");
    }

    #[test]
    fn decode_plain_ascii_is_borrowed() {
        let cow = decode(b"HELLO");
        assert!(matches!(cow, Cow::Borrowed(_)));
        assert_eq!(cow, "HELLO");
    }

    #[test]
    fn decode_iso6937_latin_accent_chars() {
        assert_eq!(decode_dvb_string(&[0x00, 0xC2, b'A']), "Á");
        assert_eq!(decode_dvb_string(&[0x00, 0xC1, b'e']), "è");
        assert_eq!(decode_dvb_string(&[0x00, 0xC8, b'o']), "ö");
    }

    #[test]
    fn decode_selector_0x01_yields_iso8859_5_cyrillic() {
        let s = decode_dvb_string(&[0x01, 0xB0, 0xB1]);
        assert!(s.chars().all(|c| c != '\u{FFFD}'), "got: {s:?}");
        assert!(!s.is_empty());
    }

    #[test]
    fn decode_selector_0x10_extended_yields_iso8859_nn() {
        let s = decode_dvb_string(&[0x10, 0x00, 0x09, b'A', b'B']);
        assert_eq!(s, "AB");
    }

    #[test]
    fn decode_selector_0x11_ucs2_be() {
        let s = decode_dvb_string(&[0x11, 0x00, 0x41, 0x00, 0x42]);
        assert_eq!(s, "AB");
    }

    #[test]
    fn decode_selector_0x15_utf8_passthrough() {
        let s = decode_dvb_string(&[0x15, 0xC3, 0xA9, 0xC3, 0xA9]);
        assert_eq!(s, "éé");
    }

    #[test]
    fn decode_control_chars_stripped_linefeed_becomes_space() {
        let s = decode_dvb_string(b"A\x01B\nC");
        assert_eq!(s, "AB C");
    }

    #[test]
    fn emphasis_on_off_markers_stripped_per_annex_a2() {
        // 0x86 and 0x87 are emphasis on/off markers per ETSI Annex A.2 — not
        // representable in plain text, strip silently.
        let s = decode_dvb_string(&[0x00, b'A', 0x86, b'B', 0x87, b'C']);
        assert_eq!(s, "ABC");
    }

    #[test]
    fn decode_annex_a2_crlf_0x8a_becomes_space() {
        // 0x8A in DVB text maps to CR/LF per Annex A.2 — render as space.
        let s = decode_dvb_string(&[0x00, b'A', 0x8A, b'B']);
        assert_eq!(s, "A B");
    }

    /// Regression for r02-W3: ISO/IEC 8859-9 (selector 9, Turkish) and
    /// 8859-11 (selector 11, Thai) share ISO 8859's C1 control layout in
    /// 0x80-0x9F, unlike the windows-1254/windows-874 codepages
    /// `encoding_rs` maps those selectors to (which put printable
    /// characters there instead). Previously an Annex A.2 CR/LF (0x8A) or
    /// emphasis marker (0x86/0x87) in Turkish/Thai text decoded as a
    /// Windows-125x glyph and leaked through `decode_dvb_string`'s
    /// control-code filter untouched, instead of being recognised.
    #[test]
    fn decode_selector_9_and_11_treat_0x80_0x9f_as_c1_controls() {
        // Selector 9 = ISO 8859-9: 0x8A must become a space (CR/LF), exactly
        // like the plain-Latin (selector 0x00) case above — not the
        // windows-1254 glyph at that byte (Š).
        let s = decode_dvb_string(&[0x10, 0x00, 0x09, b'A', 0x8A, b'B']);
        assert_eq!(s, "A B");
        // 0x80 has no Annex A.2 meaning and must be stripped, not decoded as
        // windows-1254's Euro sign.
        let s = decode_dvb_string(&[0x10, 0x00, 0x09, b'A', 0x80, b'B']);
        assert_eq!(s, "AB");

        // Selector 11 = ISO 8859-11: same story against windows-874.
        let s = decode_dvb_string(&[0x10, 0x00, 0x0B, b'A', 0x8A, b'B']);
        assert_eq!(s, "A B");
        let s = decode_dvb_string(&[0x10, 0x00, 0x0B, b'A', 0x80, b'B']);
        assert_eq!(s, "AB");

        // The GR range (0xA0-0xFF) is unaffected: selector 9's Turkish
        // İ (dotted capital I) at 0xDD still decodes correctly.
        let s = decode_dvb_string(&[0x10, 0x00, 0x09, 0xDD]);
        assert_eq!(s, "İ");
    }

    #[cfg(feature = "legacy-charsets")]
    #[test]
    fn decode_selector_0x12_ksx1001_euc_kr() {
        // EUC-KR 0xB0A1 = '가' (HANGUL SYLLABLE GA).
        assert_eq!(decode_dvb_string(&[0x12, 0xB0, 0xA1]), "가");
    }

    #[cfg(feature = "legacy-charsets")]
    #[test]
    fn decode_selector_0x13_gb2312() {
        // GB-2312/GBK 0xC4E3 = '你'.
        assert_eq!(decode_dvb_string(&[0x13, 0xC4, 0xE3]), "你");
    }

    #[cfg(feature = "legacy-charsets")]
    #[test]
    fn decode_selector_0x14_big5() {
        // Big5 0xA4A4 = '中'.
        assert_eq!(decode_dvb_string(&[0x14, 0xA4, 0xA4]), "中");
    }

    /// A multi-byte trail byte in 0x80–0x9F must survive: the C1 control
    /// filter operates on decoded code points, never on raw trail bytes.
    /// GBK 0x8180 = '亐' (U+4E90, trail byte in the C1 range).
    #[cfg(feature = "legacy-charsets")]
    #[test]
    fn decode_selector_0x13_gbk_trail_byte_in_c1_range() {
        assert_eq!(decode_dvb_string(&[0x13, 0x81, 0x80]), "亐");
    }

    /// Annex A.1 two-byte control codes live at U+E080–U+E09F in the PUA
    /// (Table A.2): U+E08A is CR/LF → space; the reserved rest is stripped.
    /// GBK 0xABCD decodes to U+E08A; GBK 0xABC3 decodes to U+E080.
    #[cfg(feature = "legacy-charsets")]
    #[test]
    fn two_byte_control_codes_filtered() {
        assert_eq!(decode_dvb_string(&[0x13, 0xAB, 0xCD]), " ");
        assert_eq!(decode_dvb_string(&[0x13, 0xAB, 0xC3]), "");
    }

    #[cfg(feature = "legacy-charsets")]
    #[test]
    fn try_decode_legacy_charsets_when_enabled() {
        assert_eq!(try_decode_dvb_string(&[0x12, 0xB0, 0xA1]).unwrap(), "가");
        assert_eq!(try_decode_dvb_string(&[0x13, 0xC4, 0xE3]).unwrap(), "你");
        assert_eq!(
            DvbText::new(&[0x14, 0xA4, 0xA4]).try_decode().unwrap(),
            "中"
        );
    }

    #[cfg(not(feature = "legacy-charsets"))]
    #[test]
    fn legacy_charsets_are_a_typed_error_when_disabled() {
        let cases = [
            ([0x12u8, 0xB0, 0xA1], LegacyCharset::Ksx1001),
            ([0x13, 0xC4, 0xE3], LegacyCharset::Gb2312),
            ([0x14, 0xA4, 0xA4], LegacyCharset::Big5),
        ];
        for (raw, charset) in cases {
            let expected = crate::Error::CharsetNotEnabled { charset };
            assert_eq!(try_decode_dvb_string(&raw), Err(expected.clone()));
            assert_eq!(DvbText::new(&raw).try_decode(), Err(expected));
            assert_eq!(decode_dvb_string(&raw), "\u{FFFD}\u{FFFD}");
        }
    }

    /// Every charset other than the three legacy ones decodes through
    /// `try_decode_dvb_string` whatever the feature state.
    #[test]
    fn try_decode_non_legacy_charsets() {
        assert_eq!(try_decode_dvb_string(&[0xC2, b'e']).unwrap(), "é");
        assert_eq!(try_decode_dvb_string(&[0x01, 0xB0, 0xB1]).unwrap(), "АБ");
        assert_eq!(
            try_decode_dvb_string(&[0x10, 0x00, 0x02, 0xA1]).unwrap(),
            "Ą"
        );
        assert_eq!(try_decode_dvb_string(&[0x11, 0x00, 0x41]).unwrap(), "A");
        assert_eq!(try_decode_dvb_string(&[0x15, 0xC3, 0xA9]).unwrap(), "é");
        assert_eq!(try_decode_dvb_string(&[]).unwrap(), "");
        assert_eq!(DvbText::new(b"PLAIN").try_decode().unwrap(), "PLAIN");
    }

    #[test]
    fn legacy_charset_labels() {
        assert_eq!(LegacyCharset::Ksx1001.to_string(), "KS X 1001");
        assert_eq!(LegacyCharset::Gb2312.name(), "GB-2312");
        assert_eq!(LegacyCharset::Big5.name(), "Big5");
    }

    /// 0x1F consumes its 8-bit encoding_type_id; the body is undecodable
    /// (no registered broadcast ids) and yields U+FFFD per byte.
    #[test]
    fn decode_selector_0x1f_encoding_type_id() {
        let s = decode_dvb_string(&[0x1F, 0x01, 0x41, 0x42]);
        assert_eq!(s.chars().count(), 2);
        assert!(s.chars().all(|c| c == '\u{FFFD}'));
    }

    /// Table A.3 marks single-byte selector 0x08 reserved (no ISO 8859-12).
    #[test]
    fn reserved_selector_0x08_is_unsupported() {
        let s = decode_dvb_string(&[0x08, 0x41, 0x42]);
        assert!(s.chars().all(|c| c == '\u{FFFD}'));
        assert_eq!(s.chars().count(), 2);
    }

    #[test]
    fn unknown_selector_returns_replacement_characters() {
        // Selector 0x16 is reserved for future use — each byte becomes U+FFFD.
        let s = decode_dvb_string(&[0x16, 0xAA, 0xBB, 0xCC]);
        assert_eq!(s.chars().count(), 3);
        assert!(s.chars().all(|c| c == '\u{FFFD}'));
    }

    /// An unsupported ISO 8859 part number (via 0x10 extended selector) yields
    /// U+FFFD per byte rather than Latin-1 passthrough.
    #[test]
    fn selector_0x10_iso_8859_1_decodes_latin1() {
        // 0x10 0x00 0x01 → ISO/IEC 8859-1 (Latin-1): bytes are the first 256
        // Unicode code points 1:1, so 0xE9 → 'é'. (A valid charset; must NOT be
        // treated as unsupported / U+FFFD.)
        let s = decode_dvb_string(&[0x10, 0x00, 0x01, 0x41, 0xE9]);
        assert_eq!(s, "Aé");
    }

    #[test]
    fn unsupported_iso_8859_12_yields_replacement() {
        // 0x10 0x00 0x0C → ISO 8859-12 does not exist (reserved); unsupported
        // parts decode to U+FFFD, not fabricated text.
        let s = decode_dvb_string(&[0x10, 0x00, 0x0C, 0x41, 0x42]);
        assert!(s.chars().all(|c| c == '\u{FFFD}'), "got: {s:?}");
    }

    /// Pins the GR-area single-byte mappings to ETSI EN 300 468 V1.19.1
    /// (2025-02) Figure A.1 — "Character code table 00 - Latin alphabet with
    /// Unicode equivalents" (PDF p. 159; vendored at
    /// `private/specs/etsi_en_300_468_v01.19.01_dvb_si.pdf`).
    #[test]
    fn figure_a1_gr_area_single_byte_mappings() {
        let pins: &[(u8, char)] = &[
            (0xA0, '\u{00A0}'), // NBSP
            (0xA1, '¡'),
            (0xA2, '¢'),
            (0xA3, '£'),
            (0xA4, '\u{20AC}'), // € — DVB addition (note under Figure A.1)
            (0xA5, '¥'),
            (0xA7, '§'),
            (0xA8, '\u{00A4}'), // ¤ general currency sign
            (0xA9, '\u{2018}'), // '
            (0xAA, '\u{201C}'), // "
            (0xAB, '«'),
            (0xAC, '\u{2190}'), // ←
            (0xAD, '\u{2191}'), // ↑
            (0xAE, '\u{2192}'), // →
            (0xAF, '\u{2193}'), // ↓
            (0xB0, '°'),
            (0xB1, '±'),
            (0xB2, '²'),
            (0xB3, '³'),
            (0xB4, '\u{00D7}'), // ×
            (0xB5, 'µ'),
            (0xB6, '¶'),
            (0xB7, '·'),
            (0xB8, '\u{00F7}'), // ÷
            (0xB9, '\u{2019}'), // '
            (0xBA, '\u{201D}'), // "
            (0xBB, '»'),
            (0xBC, '¼'),
            (0xBD, '½'),
            (0xBE, '¾'),
            (0xBF, '¿'),
            (0xD0, '\u{2015}'), // ―
            (0xD1, '¹'),
            (0xD2, '®'),
            (0xD3, '©'),
            (0xD4, '\u{2122}'), // ™
            (0xD5, '\u{266A}'), // ♪
            (0xD6, '¬'),
            (0xD7, '\u{00A6}'), // ¦
            (0xDC, '\u{215B}'), // ⅛
            (0xDD, '\u{215C}'), // ⅜
            (0xDE, '\u{215D}'), // ⅝
            (0xDF, '\u{215E}'), // ⅞
            (0xE0, '\u{2126}'), // Ω OHM SIGN
            (0xE1, 'Æ'),
            (0xE2, '\u{0110}'), // Đ
            (0xE3, 'ª'),
            (0xE4, '\u{0126}'), // Ħ
            (0xE6, '\u{0132}'), // Ĳ
            (0xE7, '\u{013F}'), // Ŀ
            (0xE8, '\u{0141}'), // Ł
            (0xE9, 'Ø'),
            (0xEA, '\u{0152}'), // Œ
            (0xEB, 'º'),
            (0xEC, 'Þ'),
            (0xED, '\u{0166}'), // Ŧ
            (0xEE, '\u{014A}'), // Ŋ
            (0xEF, '\u{0149}'), // ŉ
            (0xF0, '\u{0138}'), // ĸ
            (0xF1, 'æ'),
            (0xF2, '\u{0111}'), // đ
            (0xF3, 'ð'),
            (0xF4, '\u{0127}'), // ħ
            (0xF5, '\u{0131}'), // ı
            (0xF6, '\u{0133}'), // ĳ
            (0xF7, '\u{0140}'), // ŀ
            (0xF8, '\u{0142}'), // ł
            (0xF9, 'ø'),
            (0xFA, '\u{0153}'), // œ
            (0xFB, 'ß'),
            (0xFC, '\u{00FE}'), // þ
            (0xFD, '\u{0167}'), // ŧ
            (0xFE, '\u{014B}'), // ŋ
            (0xFF, '\u{00AD}'), // SHY soft hyphen
        ];
        for &(byte, want) in pins {
            let got = decode_dvb_string(&[0x00, byte]);
            assert_eq!(
                got,
                want.to_string(),
                "byte {byte:#04x}: want {want:?} (U+{:04X}), got {got:?}",
                want as u32
            );
        }
    }

    /// Bytes undefined (grey) in Figure A.1 decode to U+FFFD.
    #[test]
    fn figure_a1_undefined_positions_are_replacement() {
        for byte in [0xA6u8, 0xD8, 0xD9, 0xDA, 0xDB, 0xE5] {
            let got = decode_dvb_string(&[0x00, byte]);
            assert_eq!(got, "\u{FFFD}", "byte {byte:#04x} should be U+FFFD");
        }
    }

    /// C-row prefixes with precomposed entries (Figure A.1 non-spacing row).
    #[test]
    fn figure_a1_combining_precomposed() {
        assert_eq!(decode_dvb_string(&[0x00, 0xCA, b'a']), "å"); // ring U+030A
        assert_eq!(decode_dvb_string(&[0x00, 0xCA, b'A']), "Å");
        assert_eq!(decode_dvb_string(&[0x00, 0xCF, b's']), "š"); // caron U+030C
        assert_eq!(decode_dvb_string(&[0x00, 0xCF, b'Z']), "Ž");
        assert_eq!(decode_dvb_string(&[0x00, 0xCE, b'e']), "ę"); // ogonek U+0328
        assert_eq!(decode_dvb_string(&[0x00, 0xCD, b'o']), "ő"); // double acute U+030B
        assert_eq!(decode_dvb_string(&[0x00, 0xC7, b'z']), "ż"); // dot above U+0307
        assert_eq!(decode_dvb_string(&[0x00, 0xC5, b'a']), "ā"); // macron U+0304
        assert_eq!(decode_dvb_string(&[0x00, 0xC6, b'g']), "ğ"); // breve U+0306
    }

    /// A defined prefix with no precomposed form falls back to
    /// base + Unicode combining mark (canonically equivalent).
    #[test]
    fn figure_a1_combining_fallback_emits_base_plus_mark() {
        assert_eq!(decode_dvb_string(&[0x00, 0xC5, b'x']), "x\u{0304}");
    }

    /// Undefined C-row prefixes (0xC0, 0xC9, 0xCC) and a dangling prefix at
    /// end of input decode to U+FFFD.
    #[test]
    fn figure_a1_combining_undefined_or_dangling_prefix() {
        assert_eq!(decode_dvb_string(&[0x00, 0xC0, b'a']), "\u{FFFD}a");
        assert_eq!(decode_dvb_string(&[0x00, 0xC9, b'a']), "\u{FFFD}a");
        assert_eq!(decode_dvb_string(&[0x00, 0xCC, b'a']), "\u{FFFD}a");
        assert_eq!(decode_dvb_string(&[0x00, 0xC2]), "\u{FFFD}");
    }

    #[test]
    fn dvb_text_decodes_with_charset_selector() {
        let t = DvbText::new(&[0x15, 0xC3, 0xA9]); // UTF-8 selector + é
        assert_eq!(t.decode(), "é");
        assert_eq!(t.raw(), &[0x15, 0xC3, 0xA9]);
        assert_eq!(&t[..], &[0x15, 0xC3, 0xA9]); // Deref
        assert_eq!(format!("{t}"), "é");
    }

    #[test]
    fn lang_code_as_str() {
        assert_eq!(LangCode::new(*b"fre").as_str(), "fre");
        assert_eq!(LangCode::new([0xFF, b'r', b'e']).as_str(), "\u{FFFD}re"); // lossy, no panic
    }

    #[cfg(feature = "serde")]
    #[test]
    fn dvb_text_serializes_decoded() {
        let t = DvbText::new(&[0x15, 0xC3, 0xA9]);
        assert_eq!(serde_json::to_string(&t).unwrap(), "\"é\"");
    }

    #[cfg(feature = "serde")]
    #[test]
    fn lang_code_serializes_as_string() {
        // Serialize-only: LangCode renders as its decoded string. Parsing FROM
        // JSON is deliberately unsupported (re-parse from wire bytes instead).
        let lc = LangCode::new(*b"FRA");
        assert_eq!(serde_json::to_string(&lc).unwrap(), "\"FRA\"");
    }
}
