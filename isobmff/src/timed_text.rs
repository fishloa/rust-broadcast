//! 3GPP timed text: the `tx3g` sample entry, its font table and the text
//! sample with its modifier boxes — 3GPP TS 26.245 V19.0.0 §5.15 to §5.17.
//!
//! Transcription: `private/specs-verified/3gpp/isobmff/ts-126-245-timed-text.md`.
//!
//! | Code | Type | Clause |
//! |------|------|--------|
//! | `tx3g` | [`TextSampleEntry`] | §5.16 |
//! | `ftab` | [`FontTableBox`] | §5.16 |
//! | `styl` | [`TextStyleBox`] | §5.17.1.1 |
//! | `hlit` | [`TextHighlightBox`] | §5.17.1.2 |
//! | `hclr` | [`TextHilightColorBox`] | §5.17.1.2 |
//! | `krok` | [`TextKaraokeBox`] | §5.17.1.3 |
//! | `dlay` | [`TextScrollDelayBox`] | §5.17.1.4 |
//! | `href` | [`TextHyperTextBox`] | §5.17.1.5 |
//! | `tbox` | [`TextboxBox`] | §5.17.1.6 |
//! | `blnk` | [`BlinkBox`] | §5.17.1.7 |
//! | `twrp` | [`TextWrapBox`] | §5.17.1.8 |
//! | `disp` | [`DisparityBox`] | §5.17.1.9 |
//!
//! [`StyleRecord`] (§5.15), [`BoxRecord`] and [`FontRecord`] (§5.16) are the
//! shared records. A text sample is a 16-bit length, the text and modifier
//! boxes to the end of the sample (§5.17); [`TextSample`] reads one sample's
//! bytes. A modifier box this crate does not type, or one that does not
//! parse, is kept opaque, as §5.17 says an unrecognised box is skipped; every
//! box keeps bytes after its last field, so a real sample writes back byte for
//! byte.
//!
//! These boxes are written in the 32-bit size header form: a box read with a
//! 64-bit `largesize` header is written back 8 bytes shorter. Inside a sample
//! entry the reader's byte comparison keeps such a box opaque, so a rewrite
//! still reproduces it; only a direct `Parse`/`Serialize` caller sees the
//! shorter form.

use alloc::vec::Vec;
use broadcast_core::len::{fit_u8, fit_u16, need_in, need_out};
use broadcast_core::wire::{Reader, read_u8, read_u16, read_u32, take};
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, capture_children, check_entry_count, put, typed_child};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, write_box_header};
use crate::error::{Error, Result};
use crate::sample_entries::{BTRT, BitRateBox, SAMPLE_ENTRY_RESERVED_LEN};

/// `tx3g`: the text sample entry (§5.16).
pub const TX3G: [u8; BOX_TYPE_SIZE] = *b"tx3g";
/// `ftab`: the font table (§5.16).
pub const FTAB: [u8; BOX_TYPE_SIZE] = *b"ftab";
/// `styl`: text style (§5.17.1.1).
pub const STYL: [u8; BOX_TYPE_SIZE] = *b"styl";
/// `hlit`: highlight (§5.17.1.2).
pub const HLIT: [u8; BOX_TYPE_SIZE] = *b"hlit";
/// `hclr`: highlight colour (§5.17.1.2).
pub const HCLR: [u8; BOX_TYPE_SIZE] = *b"hclr";
/// `krok`: dynamic highlight (§5.17.1.3).
pub const KROK: [u8; BOX_TYPE_SIZE] = *b"krok";
/// `dlay`: scroll delay (§5.17.1.4).
pub const DLAY: [u8; BOX_TYPE_SIZE] = *b"dlay";
/// `href`: hypertext link (§5.17.1.5).
pub const HREF: [u8; BOX_TYPE_SIZE] = *b"href";
/// `tbox`: text box override (§5.17.1.6).
pub const TBOX: [u8; BOX_TYPE_SIZE] = *b"tbox";
/// `blnk`: blinking text (§5.17.1.7).
pub const BLNK: [u8; BOX_TYPE_SIZE] = *b"blnk";
/// `twrp`: text wrap (§5.17.1.8).
pub const TWRP: [u8; BOX_TYPE_SIZE] = *b"twrp";
/// `disp`: stereo disparity (§5.17.1.9).
pub const DISP: [u8; BOX_TYPE_SIZE] = *b"disp";

const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
/// Bytes of an RGBA colour.
const RGBA_LEN: usize = 4;
/// `SampleEntry` fixed fields: `reserved[6]` + `data_reference_index`.
const BASE_ENTRY_FIXED: usize = SAMPLE_ENTRY_RESERVED_LEN + U16_LEN;
/// Bytes of a `BoxRecord`: four 16-bit edges.
pub const BOX_RECORD_LEN: usize = 4 * U16_LEN;
/// Bytes of a `StyleRecord`.
pub const STYLE_RECORD_LEN: usize = 3 * U16_LEN + 2 + RGBA_LEN;
/// Bytes of the text-specific fixed fields after the `SampleEntry` base:
/// `displayFlags`, two justifications, the background colour, the default
/// text box and the default style.
const TEXT_ENTRY_FIXED: usize = U32_LEN + 2 + RGBA_LEN + BOX_RECORD_LEN + STYLE_RECORD_LEN;
/// Bytes of a character range: `startcharoffset` and `endcharoffset`.
const CHAR_RANGE_LEN: usize = 2 * U16_LEN;
/// Offsets of a `BoxRecord`'s `left`, `bottom` and `right`.
const BOX_LEFT_AT: usize = U16_LEN;
const BOX_BOTTOM_AT: usize = 2 * U16_LEN;
const BOX_RIGHT_AT: usize = 3 * U16_LEN;
/// Bytes of one `krok` record.
const KARAOKE_RECORD_LEN: usize = U32_LEN + CHAR_RANGE_LEN;
/// Bytes of a `FontRecord` before its name.
const FONT_RECORD_FIXED: usize = U16_LEN + 1;
/// `data_reference_index` naming the file itself.
const DATA_REFERENCE_INDEX_SELF: u16 = 1;

/// `displayFlags` masks (§5.16).
const SCROLL_IN: u32 = 0x0000_0020;
const SCROLL_OUT: u32 = 0x0000_0040;
const SCROLL_DIRECTION_MASK: u32 = 0x0000_0180;
const SCROLL_DIRECTION_SHIFT: u32 = 7;
const CONTINUOUS_KARAOKE: u32 = 0x0000_0800;
const WRITE_VERTICALLY: u32 = 0x0002_0000;
const FILL_TEXT_REGION: u32 = 0x0004_0000;

/// Scroll direction values (§5.8, as §5.16 gives them).
const SCROLL_UP: u32 = 0b00;
const SCROLL_LEFT: u32 = 0b01;
const SCROLL_DOWN: u32 = 0b10;

/// Justification values (§5.16).
const JUSTIFY_START: i8 = 0;
const JUSTIFY_CENTRE: i8 = 1;
const JUSTIFY_END: i8 = -1;

/// `face-style-flags` bits (§5.15).
const FACE_BOLD: u8 = 0x01;
const FACE_ITALIC: u8 = 0x02;
const FACE_UNDERLINE: u8 = 0x04;

/// `wrap_flag` values (Table 5.1).
const WRAP_NONE: u8 = 0x00;
const WRAP_AUTOMATIC: u8 = 0x01;

/// The scroll direction `displayFlags` carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ScrollDirection {
    /// `00b`: up (credits).
    Up,
    /// `01b`: left (marquee).
    Left,
    /// `10b`: down.
    Down,
    /// `11b`: right.
    Right,
}

impl ScrollDirection {
    /// The direction a two-bit value names.
    #[must_use]
    pub const fn from_code(code: u32) -> Self {
        match code {
            SCROLL_UP => Self::Up,
            SCROLL_LEFT => Self::Left,
            SCROLL_DOWN => Self::Down,
            _ => Self::Right,
        }
    }

    /// The direction's label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Left => "left",
            Self::Down => "down",
            Self::Right => "right",
        }
    }
}

broadcast_core::impl_spec_display!(ScrollDirection);

/// A `horizontal-justification` or `vertical-justification` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Justification {
    /// 0: left (horizontal) or top (vertical).
    Start,
    /// 1: centred.
    Centre,
    /// -1: right (horizontal) or bottom (vertical).
    End,
    /// Any other value, carried as read.
    Reserved(i8),
}

impl Justification {
    /// The justification a value names.
    #[must_use]
    pub const fn from_code(code: i8) -> Self {
        match code {
            JUSTIFY_START => Self::Start,
            JUSTIFY_CENTRE => Self::Centre,
            JUSTIFY_END => Self::End,
            other => Self::Reserved(other),
        }
    }

    /// The value.
    #[must_use]
    pub const fn code(self) -> i8 {
        match self {
            Self::Start => JUSTIFY_START,
            Self::Centre => JUSTIFY_CENTRE,
            Self::End => JUSTIFY_END,
            Self::Reserved(code) => code,
        }
    }

    /// The value's label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Start => "left/top",
            Self::Centre => "centered",
            Self::End => "right/bottom",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(Justification, Reserved);

/// `wrap_flag` (Table 5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum WrapFlag {
    /// `0x00`: no wrap.
    NoWrap,
    /// `0x01`: automatic soft wrap enabled.
    Automatic,
    /// `0x02` to `0xFF`: reserved, carried as read.
    Reserved(u8),
}

impl WrapFlag {
    /// The flag a value names.
    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match code {
            WRAP_NONE => Self::NoWrap,
            WRAP_AUTOMATIC => Self::Automatic,
            other => Self::Reserved(other),
        }
    }

    /// The value.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::NoWrap => WRAP_NONE,
            Self::Automatic => WRAP_AUTOMATIC,
            Self::Reserved(code) => code,
        }
    }

    /// The value's label (Table 5.1).
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NoWrap => "No wrap",
            Self::Automatic => "Automatic 'soft' wrap enabled",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(WrapFlag, Reserved);

/// `BoxRecord` (§5.16): a text box relative to the text region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct BoxRecord {
    top: i16,
    left: i16,
    bottom: i16,
    right: i16,
}

impl BoxRecord {
    /// A record of the four edges.
    #[must_use]
    pub const fn new(top: i16, left: i16, bottom: i16, right: i16) -> Self {
        Self {
            top,
            left,
            bottom,
            right,
        }
    }

    /// `top`.
    #[must_use]
    pub const fn top(&self) -> i16 {
        self.top
    }

    /// `left`.
    #[must_use]
    pub const fn left(&self) -> i16 {
        self.left
    }

    /// `bottom`.
    #[must_use]
    pub const fn bottom(&self) -> i16 {
        self.bottom
    }

    /// `right`.
    #[must_use]
    pub const fn right(&self) -> i16 {
        self.right
    }

    fn read(bytes: &[u8], c: &mut usize) -> Result<Self> {
        let b = take(bytes, c, BOX_RECORD_LEN, "BoxRecord")?;
        Ok(Self {
            top: Reader::at(b, 0).i16("i16 field")?,
            left: Reader::at(b, BOX_LEFT_AT).i16("i16 field")?,
            bottom: Reader::at(b, BOX_BOTTOM_AT).i16("i16 field")?,
            right: Reader::at(b, BOX_RIGHT_AT).i16("i16 field")?,
        })
    }

    fn write(&self, buf: &mut [u8], c: &mut usize) {
        for edge in [self.top, self.left, self.bottom, self.right] {
            put(buf, c, &edge.to_be_bytes());
        }
    }
}

/// `StyleRecord` (§5.15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StyleRecord {
    start_char: u16,
    end_char: u16,
    font_id: u16,
    face_style_flags: u8,
    font_size: u8,
    text_color_rgba: [u8; RGBA_LEN],
}

impl StyleRecord {
    /// A record covering characters `start_char` up to (not including)
    /// `end_char`.
    #[must_use]
    pub const fn new(
        start_char: u16,
        end_char: u16,
        font_id: u16,
        face_style_flags: u8,
        font_size: u8,
        text_color_rgba: [u8; RGBA_LEN],
    ) -> Self {
        Self {
            start_char,
            end_char,
            font_id,
            face_style_flags,
            font_size,
            text_color_rgba,
        }
    }

    /// `startChar`.
    #[must_use]
    pub const fn start_char(&self) -> u16 {
        self.start_char
    }

    /// `endChar`.
    #[must_use]
    pub const fn end_char(&self) -> u16 {
        self.end_char
    }

    /// `font-ID`.
    #[must_use]
    pub const fn font_id(&self) -> u16 {
        self.font_id
    }

    /// `face-style-flags`, every bit as written.
    #[must_use]
    pub const fn face_style_flags(&self) -> u8 {
        self.face_style_flags
    }

    /// Whether the bold bit is set.
    #[must_use]
    pub const fn is_bold(&self) -> bool {
        self.face_style_flags & FACE_BOLD != 0
    }

    /// Whether the italic bit is set.
    #[must_use]
    pub const fn is_italic(&self) -> bool {
        self.face_style_flags & FACE_ITALIC != 0
    }

    /// Whether the underline bit is set.
    #[must_use]
    pub const fn is_underlined(&self) -> bool {
        self.face_style_flags & FACE_UNDERLINE != 0
    }

    /// `font-size`.
    #[must_use]
    pub const fn font_size(&self) -> u8 {
        self.font_size
    }

    /// `text-color-rgba`.
    #[must_use]
    pub const fn text_color_rgba(&self) -> [u8; RGBA_LEN] {
        self.text_color_rgba
    }

    fn read(bytes: &[u8], c: &mut usize) -> Result<Self> {
        let what = "StyleRecord";
        Ok(Self {
            start_char: read_u16(bytes, c, what)?,
            end_char: read_u16(bytes, c, what)?,
            font_id: read_u16(bytes, c, what)?,
            face_style_flags: read_u8(bytes, c, what)?,
            font_size: read_u8(bytes, c, what)?,
            text_color_rgba: rgba(bytes, c, what)?,
        })
    }

    fn write(&self, buf: &mut [u8], c: &mut usize) {
        put(buf, c, &self.start_char.to_be_bytes());
        put(buf, c, &self.end_char.to_be_bytes());
        put(buf, c, &self.font_id.to_be_bytes());
        put(buf, c, &[self.face_style_flags, self.font_size]);
        put(buf, c, &self.text_color_rgba);
    }
}

fn rgba(bytes: &[u8], c: &mut usize, what: &'static str) -> Result<[u8; RGBA_LEN]> {
    let mut out = [0u8; RGBA_LEN];
    out.copy_from_slice(take(bytes, c, RGBA_LEN, what)?);
    Ok(out)
}

fn rest(body: &[u8], c: usize) -> Vec<u8> {
    body.get(c..).unwrap_or_default().to_vec()
}

/// The `Parse`/`Serialize` pair of a plain box whose body type has
/// `parse_body`, `body_len` and `write_body`.
macro_rules! plain_box {
    ($ty:ty, $fourcc:expr, $name:literal) => {
        impl<'a> Parse<'a> for $ty {
            type Error = Error;

            fn parse(bytes: &'a [u8]) -> Result<Self> {
                let (item, _) = crate::box_types::parse_box(bytes)?;
                if item.four_cc() != $fourcc {
                    return Err(Error::UnexpectedBox { expected: $name });
                }
                Self::parse_body(item.payload())
            }
        }

        impl Serialize for $ty {
            type Error = Error;

            fn serialized_len(&self) -> usize {
                box_len(BOX_HEADER_MIN_SIZE + self.body_len())
            }

            fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                let need = self.serialized_len();
                need_out(buf, need)?;
                let mut c = write_box_header(buf, &$fourcc, need)?;
                self.write_body(buf, &mut c)?;
                Ok(c)
            }
        }
    };
}

/// `FontRecord` (§5.16).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FontRecord {
    font_id: u16,
    font: Vec<u8>,
}

impl FontRecord {
    /// A record naming font `font_id` `font` (UTF-8, or UTF-16 after a BOM).
    #[must_use]
    pub fn new(font_id: u16, font: &[u8]) -> Self {
        Self {
            font_id,
            font: font.to_vec(),
        }
    }

    /// `font-ID`.
    #[must_use]
    pub const fn font_id(&self) -> u16 {
        self.font_id
    }

    /// `font`, the name bytes as written.
    #[must_use]
    pub fn font(&self) -> &[u8] {
        &self.font
    }
}

/// The font table (`ftab`, `FontTableBox`) — §5.16.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FontTableBox {
    entries: Vec<FontRecord>,
    trailing: Vec<u8>,
}

impl FontTableBox {
    /// A table of `entries`.
    #[must_use]
    pub fn new(entries: Vec<FontRecord>) -> Self {
        Self {
            entries,
            trailing: Vec::new(),
        }
    }

    /// `font-entry`.
    #[must_use]
    pub fn entries(&self) -> &[FontRecord] {
        &self.entries
    }

    /// Bytes after the last entry, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let what = "ftab";
        let mut c = 0usize;
        let count = usize::from(read_u16(body, &mut c, what)?);
        check_entry_count(body.len() - c, FONT_RECORD_FIXED, count, "ftab entry-count")?;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let font_id = read_u16(body, &mut c, what)?;
            let len = usize::from(read_u8(body, &mut c, what)?);
            let font = take(body, &mut c, len, "ftab font")?.to_vec();
            entries.push(FontRecord { font_id, font });
        }
        Ok(Self {
            entries,
            trailing: rest(body, c),
        })
    }

    fn body_len(&self) -> usize {
        U16_LEN
            + self
                .entries
                .iter()
                .map(|e| FONT_RECORD_FIXED + e.font.len())
                .sum::<usize>()
            + self.trailing.len()
    }

    fn write_body(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
        put(
            buf,
            c,
            &fit_u16(self.entries.len(), "ftab entry-count")?.to_be_bytes(),
        );
        for entry in &self.entries {
            put(buf, c, &entry.font_id.to_be_bytes());
            put(
                buf,
                c,
                &[fit_u8(entry.font.len(), "ftab font-name-length")?],
            );
            put(buf, c, &entry.font);
        }
        put(buf, c, &self.trailing);
        Ok(())
    }
}

plain_box!(FontTableBox, FTAB, "ftab");

/// Text style (`styl`, `TextStyleBox`) — §5.17.1.1.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TextStyleBox {
    styles: Vec<StyleRecord>,
    trailing: Vec<u8>,
}

impl TextStyleBox {
    /// A box of `styles`.
    #[must_use]
    pub fn new(styles: Vec<StyleRecord>) -> Self {
        Self {
            styles,
            trailing: Vec::new(),
        }
    }

    /// `text-styles`.
    #[must_use]
    pub fn styles(&self) -> &[StyleRecord] {
        &self.styles
    }

    /// Bytes after the last record, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let mut c = 0usize;
        let count = usize::from(read_u16(body, &mut c, "styl")?);
        check_entry_count(body.len() - c, STYLE_RECORD_LEN, count, "styl entry-count")?;
        let mut styles = Vec::with_capacity(count);
        for _ in 0..count {
            styles.push(StyleRecord::read(body, &mut c)?);
        }
        Ok(Self {
            styles,
            trailing: rest(body, c),
        })
    }

    fn body_len(&self) -> usize {
        U16_LEN + self.styles.len() * STYLE_RECORD_LEN + self.trailing.len()
    }

    fn write_body(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
        put(
            buf,
            c,
            &fit_u16(self.styles.len(), "styl entry-count")?.to_be_bytes(),
        );
        for style in &self.styles {
            style.write(buf, c);
        }
        put(buf, c, &self.trailing);
        Ok(())
    }
}

plain_box!(TextStyleBox, STYL, "styl");

/// A box of one character range: `startcharoffset` and `endcharoffset`.
macro_rules! char_range_box {
    ($(#[$doc:meta])* $ty:ident, $fourcc:expr, $name:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize))]
        #[non_exhaustive]
        pub struct $ty {
            start_char_offset: u16,
            end_char_offset: u16,
            trailing: Vec<u8>,
        }

        impl $ty {
            /// A box covering `start_char_offset` up to (not including)
            /// `end_char_offset`.
            #[must_use]
            pub const fn new(start_char_offset: u16, end_char_offset: u16) -> Self {
                Self {
                    start_char_offset,
                    end_char_offset,
                    trailing: Vec::new(),
                }
            }

            /// `startcharoffset`.
            #[must_use]
            pub const fn start_char_offset(&self) -> u16 {
                self.start_char_offset
            }

            /// `endcharoffset`.
            #[must_use]
            pub const fn end_char_offset(&self) -> u16 {
                self.end_char_offset
            }

            /// Bytes after the fields, kept as read.
            #[must_use]
            pub fn trailing(&self) -> &[u8] {
                &self.trailing
            }

            /// Parse the body (after the box header).
            pub fn parse_body(body: &[u8]) -> Result<Self> {
                let mut c = 0usize;
                Ok(Self {
                    start_char_offset: read_u16(body, &mut c, $name)?,
                    end_char_offset: read_u16(body, &mut c, $name)?,
                    trailing: rest(body, c),
                })
            }

            fn body_len(&self) -> usize {
                CHAR_RANGE_LEN + self.trailing.len()
            }

            fn write_body(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
                put(buf, c, &self.start_char_offset.to_be_bytes());
                put(buf, c, &self.end_char_offset.to_be_bytes());
                put(buf, c, &self.trailing);
                Ok(())
            }
        }

        plain_box!($ty, $fourcc, $name);
    };
}

char_range_box!(
    /// Highlight (`hlit`, `TextHighlightBox`) — §5.17.1.2.
    TextHighlightBox,
    HLIT,
    "hlit"
);

char_range_box!(
    /// Blinking text (`blnk`, `BlinkBox`) — §5.17.1.7.
    BlinkBox,
    BLNK,
    "blnk"
);

/// Highlight colour (`hclr`, `TextHilightColorBox`) — §5.17.1.2.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TextHilightColorBox {
    highlight_color_rgba: [u8; RGBA_LEN],
    trailing: Vec<u8>,
}

impl TextHilightColorBox {
    /// A box of `highlight_color_rgba`.
    #[must_use]
    pub const fn new(highlight_color_rgba: [u8; RGBA_LEN]) -> Self {
        Self {
            highlight_color_rgba,
            trailing: Vec::new(),
        }
    }

    /// `highlight_color_rgba`.
    #[must_use]
    pub const fn highlight_color_rgba(&self) -> [u8; RGBA_LEN] {
        self.highlight_color_rgba
    }

    /// Bytes after the colour, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let mut c = 0usize;
        Ok(Self {
            highlight_color_rgba: rgba(body, &mut c, "hclr")?,
            trailing: rest(body, c),
        })
    }

    fn body_len(&self) -> usize {
        RGBA_LEN + self.trailing.len()
    }

    fn write_body(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
        put(buf, c, &self.highlight_color_rgba);
        put(buf, c, &self.trailing);
        Ok(())
    }
}

plain_box!(TextHilightColorBox, HCLR, "hclr");

/// One `krok` highlight event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct KaraokeEntry {
    highlight_end_time: u32,
    start_char_offset: u16,
    end_char_offset: u16,
}

impl KaraokeEntry {
    /// An event highlighting `start_char_offset` up to `end_char_offset` until
    /// `highlight_end_time` (track timescale, from the sample's start).
    #[must_use]
    pub const fn new(
        highlight_end_time: u32,
        start_char_offset: u16,
        end_char_offset: u16,
    ) -> Self {
        Self {
            highlight_end_time,
            start_char_offset,
            end_char_offset,
        }
    }

    /// `highlight-end-time`.
    #[must_use]
    pub const fn highlight_end_time(&self) -> u32 {
        self.highlight_end_time
    }

    /// `startcharoffset`.
    #[must_use]
    pub const fn start_char_offset(&self) -> u16 {
        self.start_char_offset
    }

    /// `endcharoffset`.
    #[must_use]
    pub const fn end_char_offset(&self) -> u16 {
        self.end_char_offset
    }
}

/// Dynamic highlight (`krok`, `TextKaraokeBox`) — §5.17.1.3.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TextKaraokeBox {
    highlight_start_time: u32,
    entries: Vec<KaraokeEntry>,
    trailing: Vec<u8>,
}

impl TextKaraokeBox {
    /// A box starting at `highlight_start_time` with `entries`.
    #[must_use]
    pub fn new(highlight_start_time: u32, entries: Vec<KaraokeEntry>) -> Self {
        Self {
            highlight_start_time,
            entries,
            trailing: Vec::new(),
        }
    }

    /// `highlight-start-time`.
    #[must_use]
    pub const fn highlight_start_time(&self) -> u32 {
        self.highlight_start_time
    }

    /// The highlight events.
    #[must_use]
    pub fn entries(&self) -> &[KaraokeEntry] {
        &self.entries
    }

    /// Bytes after the last event, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let what = "krok";
        let mut c = 0usize;
        let highlight_start_time = read_u32(body, &mut c, what)?;
        let count = usize::from(read_u16(body, &mut c, what)?);
        check_entry_count(
            body.len() - c,
            KARAOKE_RECORD_LEN,
            count,
            "krok entry-count",
        )?;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            entries.push(KaraokeEntry {
                highlight_end_time: read_u32(body, &mut c, what)?,
                start_char_offset: read_u16(body, &mut c, what)?,
                end_char_offset: read_u16(body, &mut c, what)?,
            });
        }
        Ok(Self {
            highlight_start_time,
            entries,
            trailing: rest(body, c),
        })
    }

    fn body_len(&self) -> usize {
        U32_LEN + U16_LEN + self.entries.len() * KARAOKE_RECORD_LEN + self.trailing.len()
    }

    fn write_body(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
        put(buf, c, &self.highlight_start_time.to_be_bytes());
        put(
            buf,
            c,
            &fit_u16(self.entries.len(), "krok entry-count")?.to_be_bytes(),
        );
        for entry in &self.entries {
            put(buf, c, &entry.highlight_end_time.to_be_bytes());
            put(buf, c, &entry.start_char_offset.to_be_bytes());
            put(buf, c, &entry.end_char_offset.to_be_bytes());
        }
        put(buf, c, &self.trailing);
        Ok(())
    }
}

plain_box!(TextKaraokeBox, KROK, "krok");

/// Scroll delay (`dlay`, `TextScrollDelayBox`) — §5.17.1.4.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TextScrollDelayBox {
    scroll_delay: u32,
    trailing: Vec<u8>,
}

impl TextScrollDelayBox {
    /// A box of `scroll_delay` (track timescale).
    #[must_use]
    pub const fn new(scroll_delay: u32) -> Self {
        Self {
            scroll_delay,
            trailing: Vec::new(),
        }
    }

    /// `scroll-delay`.
    #[must_use]
    pub const fn scroll_delay(&self) -> u32 {
        self.scroll_delay
    }

    /// Bytes after the field, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let mut c = 0usize;
        Ok(Self {
            scroll_delay: read_u32(body, &mut c, "dlay")?,
            trailing: rest(body, c),
        })
    }

    fn body_len(&self) -> usize {
        U32_LEN + self.trailing.len()
    }

    fn write_body(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
        put(buf, c, &self.scroll_delay.to_be_bytes());
        put(buf, c, &self.trailing);
        Ok(())
    }
}

plain_box!(TextScrollDelayBox, DLAY, "dlay");

/// Hypertext link (`href`, `TextHyperTextBox`) — §5.17.1.5.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TextHyperTextBox {
    start_char_offset: u16,
    end_char_offset: u16,
    url: Vec<u8>,
    alt_string: Vec<u8>,
    trailing: Vec<u8>,
}

impl TextHyperTextBox {
    /// A link over `start_char_offset` up to `end_char_offset` to `url`, with
    /// `alt_string` as its hint.
    #[must_use]
    pub fn new(start_char_offset: u16, end_char_offset: u16, url: &str, alt_string: &str) -> Self {
        Self {
            start_char_offset,
            end_char_offset,
            url: url.as_bytes().to_vec(),
            alt_string: alt_string.as_bytes().to_vec(),
            trailing: Vec::new(),
        }
    }

    /// `startcharoffset`.
    #[must_use]
    pub const fn start_char_offset(&self) -> u16 {
        self.start_char_offset
    }

    /// `endcharoffset`.
    #[must_use]
    pub const fn end_char_offset(&self) -> u16 {
        self.end_char_offset
    }

    /// `URL`, the UTF-8 bytes as written.
    #[must_use]
    pub fn url(&self) -> &[u8] {
        &self.url
    }

    /// `altstring`, the UTF-8 bytes as written.
    #[must_use]
    pub fn alt_string(&self) -> &[u8] {
        &self.alt_string
    }

    /// Bytes after `altstring`, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let what = "href";
        let mut c = 0usize;
        let start_char_offset = read_u16(body, &mut c, what)?;
        let end_char_offset = read_u16(body, &mut c, what)?;
        let url_len = usize::from(read_u8(body, &mut c, what)?);
        let url = take(body, &mut c, url_len, "href URL")?.to_vec();
        let alt_len = usize::from(read_u8(body, &mut c, what)?);
        let alt_string = take(body, &mut c, alt_len, "href altstring")?.to_vec();
        Ok(Self {
            start_char_offset,
            end_char_offset,
            url,
            alt_string,
            trailing: rest(body, c),
        })
    }

    fn body_len(&self) -> usize {
        CHAR_RANGE_LEN + 1 + self.url.len() + 1 + self.alt_string.len() + self.trailing.len()
    }

    fn write_body(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
        put(buf, c, &self.start_char_offset.to_be_bytes());
        put(buf, c, &self.end_char_offset.to_be_bytes());
        put(buf, c, &[fit_u8(self.url.len(), "href URLLength")?]);
        put(buf, c, &self.url);
        put(buf, c, &[fit_u8(self.alt_string.len(), "href altLength")?]);
        put(buf, c, &self.alt_string);
        put(buf, c, &self.trailing);
        Ok(())
    }
}

plain_box!(TextHyperTextBox, HREF, "href");

/// Text box override (`tbox`, `TextboxBox`) — §5.17.1.6.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TextboxBox {
    text_box: BoxRecord,
    trailing: Vec<u8>,
}

impl TextboxBox {
    /// A box of `text_box`.
    #[must_use]
    pub const fn new(text_box: BoxRecord) -> Self {
        Self {
            text_box,
            trailing: Vec::new(),
        }
    }

    /// `text-box`.
    #[must_use]
    pub const fn text_box(&self) -> BoxRecord {
        self.text_box
    }

    /// Bytes after the record, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let mut c = 0usize;
        Ok(Self {
            text_box: BoxRecord::read(body, &mut c)?,
            trailing: rest(body, c),
        })
    }

    fn body_len(&self) -> usize {
        BOX_RECORD_LEN + self.trailing.len()
    }

    fn write_body(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
        self.text_box.write(buf, c);
        put(buf, c, &self.trailing);
        Ok(())
    }
}

plain_box!(TextboxBox, TBOX, "tbox");

/// Text wrap (`twrp`, `TextWrapBox`) — §5.17.1.8.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TextWrapBox {
    wrap_flag: u8,
    trailing: Vec<u8>,
}

impl TextWrapBox {
    /// A box of `wrap_flag`.
    #[must_use]
    pub const fn new(wrap_flag: WrapFlag) -> Self {
        Self {
            wrap_flag: wrap_flag.code(),
            trailing: Vec::new(),
        }
    }

    /// `wrap_flag`.
    #[must_use]
    pub const fn wrap_flag(&self) -> WrapFlag {
        WrapFlag::from_code(self.wrap_flag)
    }

    /// Bytes after the flag, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let mut c = 0usize;
        Ok(Self {
            wrap_flag: read_u8(body, &mut c, "twrp")?,
            trailing: rest(body, c),
        })
    }

    fn body_len(&self) -> usize {
        1 + self.trailing.len()
    }

    fn write_body(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
        put(buf, c, &[self.wrap_flag]);
        put(buf, c, &self.trailing);
        Ok(())
    }
}

plain_box!(TextWrapBox, TWRP, "twrp");

/// Stereo disparity (`disp`, `DisparityBox`) — §5.17.1.9; also the optional
/// `default-disparity` of the sample entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DisparityBox {
    disparity_shift_in_16th_pel: i16,
    trailing: Vec<u8>,
}

impl DisparityBox {
    /// A box of `disparity_shift_in_16th_pel`.
    #[must_use]
    pub const fn new(disparity_shift_in_16th_pel: i16) -> Self {
        Self {
            disparity_shift_in_16th_pel,
            trailing: Vec::new(),
        }
    }

    /// `disparity-shift-in-16th-pel`.
    #[must_use]
    pub const fn disparity_shift_in_16th_pel(&self) -> i16 {
        self.disparity_shift_in_16th_pel
    }

    /// Bytes after the field, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(body, U16_LEN, "disp")?;
        Ok(Self {
            disparity_shift_in_16th_pel: Reader::at(body, 0).i16("i16 field")?,
            trailing: rest(body, U16_LEN),
        })
    }

    fn body_len(&self) -> usize {
        U16_LEN + self.trailing.len()
    }

    fn write_body(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
        put(buf, c, &self.disparity_shift_in_16th_pel.to_be_bytes());
        put(buf, c, &self.trailing);
        Ok(())
    }
}

plain_box!(DisparityBox, DISP, "disp");

/// One box after the text of a sample (`TextSampleModifierBox`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum TextModifier {
    /// `styl`.
    Style(TextStyleBox),
    /// `hlit`.
    Highlight(TextHighlightBox),
    /// `hclr`.
    HighlightColor(TextHilightColorBox),
    /// `krok`.
    Karaoke(TextKaraokeBox),
    /// `dlay`.
    ScrollDelay(TextScrollDelayBox),
    /// `href`.
    HyperText(TextHyperTextBox),
    /// `tbox`.
    TextBox(TextboxBox),
    /// `blnk`.
    Blink(BlinkBox),
    /// `twrp`.
    Wrap(TextWrapBox),
    /// `disp`.
    Disparity(DisparityBox),
    /// Any other box, or one of the above this crate could not type, kept as
    /// read.
    Other(OpaqueBox),
}

impl TextModifier {
    fn from_opaque(child: OpaqueBox) -> Self {
        if child.to_end || child.largesize {
            return Self::Other(child);
        }
        let body = child.data.as_slice();
        let typed = match child.box_type {
            STYL => TextStyleBox::parse_body(body).ok().map(Self::Style),
            HLIT => TextHighlightBox::parse_body(body).ok().map(Self::Highlight),
            HCLR => TextHilightColorBox::parse_body(body)
                .ok()
                .map(Self::HighlightColor),
            KROK => TextKaraokeBox::parse_body(body).ok().map(Self::Karaoke),
            DLAY => TextScrollDelayBox::parse_body(body)
                .ok()
                .map(Self::ScrollDelay),
            HREF => TextHyperTextBox::parse_body(body).ok().map(Self::HyperText),
            TBOX => TextboxBox::parse_body(body).ok().map(Self::TextBox),
            BLNK => BlinkBox::parse_body(body).ok().map(Self::Blink),
            TWRP => TextWrapBox::parse_body(body).ok().map(Self::Wrap),
            DISP => DisparityBox::parse_body(body).ok().map(Self::Disparity),
            _ => None,
        };
        typed.unwrap_or(Self::Other(child))
    }

    /// The modifier's box name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Style(_) => "styl",
            Self::Highlight(_) => "hlit",
            Self::HighlightColor(_) => "hclr",
            Self::Karaoke(_) => "krok",
            Self::ScrollDelay(_) => "dlay",
            Self::HyperText(_) => "href",
            Self::TextBox(_) => "tbox",
            Self::Blink(_) => "blnk",
            Self::Wrap(_) => "twrp",
            Self::Disparity(_) => "disp",
            Self::Other(_) => "other box",
        }
    }

    fn serialized_len(&self) -> usize {
        match self {
            Self::Style(b) => b.serialized_len(),
            Self::Highlight(b) => b.serialized_len(),
            Self::HighlightColor(b) => b.serialized_len(),
            Self::Karaoke(b) => b.serialized_len(),
            Self::ScrollDelay(b) => b.serialized_len(),
            Self::HyperText(b) => b.serialized_len(),
            Self::TextBox(b) => b.serialized_len(),
            Self::Blink(b) => b.serialized_len(),
            Self::Wrap(b) => b.serialized_len(),
            Self::Disparity(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Style(b) => b.serialize_into(buf),
            Self::Highlight(b) => b.serialize_into(buf),
            Self::HighlightColor(b) => b.serialize_into(buf),
            Self::Karaoke(b) => b.serialize_into(buf),
            Self::ScrollDelay(b) => b.serialize_into(buf),
            Self::HyperText(b) => b.serialize_into(buf),
            Self::TextBox(b) => b.serialize_into(buf),
            Self::Blink(b) => b.serialize_into(buf),
            Self::Wrap(b) => b.serialize_into(buf),
            Self::Disparity(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

broadcast_core::impl_spec_display!(TextModifier);

/// One text sample (`TextSample`, §5.17): the text and its modifier boxes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TextSample {
    text: Vec<u8>,
    modifiers: Vec<TextModifier>,
    trailing: Vec<u8>,
}

impl TextSample {
    /// A sample of `text` with no modifier.
    #[must_use]
    pub fn new(text: &[u8]) -> Self {
        Self {
            text: text.to_vec(),
            modifiers: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// Append a modifier box.
    #[must_use]
    pub fn with_modifier(mut self, modifier: TextModifier) -> Self {
        self.modifiers.push(modifier);
        self
    }

    /// `text`, the bytes as written (UTF-8, or UTF-16 after a BOM).
    #[must_use]
    pub fn text(&self) -> &[u8] {
        &self.text
    }

    /// The modifier boxes in sample order.
    #[must_use]
    pub fn modifiers(&self) -> &[TextModifier] {
        &self.modifiers
    }

    /// Bytes after the last complete modifier box, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for TextSample {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut c = 0usize;
        let len = usize::from(read_u16(bytes, &mut c, "text-length")?);
        let text = take(bytes, &mut c, len, "text sample text")?.to_vec();
        let (boxes, trailing) = capture_children(&bytes[c..]).into_parts();
        Ok(Self {
            text,
            modifiers: boxes.into_iter().map(TextModifier::from_opaque).collect(),
            trailing,
        })
    }
}

impl Serialize for TextSample {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        U16_LEN
            + self.text.len()
            + self
                .modifiers
                .iter()
                .map(TextModifier::serialized_len)
                .sum::<usize>()
            + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len())?;
        let mut c = 0usize;
        put(
            buf,
            &mut c,
            &fit_u16(self.text.len(), "text-length")?.to_be_bytes(),
        );
        put(buf, &mut c, &self.text);
        for modifier in &self.modifiers {
            c += modifier.serialize_into(&mut buf[c..])?;
        }
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// A child box of a `tx3g` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum TextEntryChild {
    /// `ftab`.
    FontTable(FontTableBox),
    /// `disp`, the default disparity.
    Disparity(DisparityBox),
    /// `btrt`.
    BitRate(BitRateBox),
    /// Any other box, or one of the above this crate could not type, kept as
    /// read.
    Other(OpaqueBox),
}

impl TextEntryChild {
    fn from_opaque(child: OpaqueBox) -> Self {
        if child.to_end || child.largesize {
            return Self::Other(child);
        }
        let typed = match child.box_type {
            FTAB => FontTableBox::parse_body(&child.data)
                .ok()
                .map(Self::FontTable),
            DISP => DisparityBox::parse_body(&child.data)
                .ok()
                .map(Self::Disparity),
            BTRT => typed_child::<BitRateBox>(&child).map(Self::BitRate),
            _ => None,
        };
        typed.unwrap_or(Self::Other(child))
    }

    /// The child's box name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::FontTable(_) => "ftab",
            Self::Disparity(_) => "disp",
            Self::BitRate(_) => "btrt",
            Self::Other(_) => "other box",
        }
    }

    fn serialized_len(&self) -> usize {
        match self {
            Self::FontTable(b) => b.serialized_len(),
            Self::Disparity(b) => b.serialized_len(),
            Self::BitRate(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::FontTable(b) => b.serialize_into(buf),
            Self::Disparity(b) => b.serialize_into(buf),
            Self::BitRate(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

broadcast_core::impl_spec_display!(TextEntryChild);

/// The 3GPP text sample entry (`tx3g`, `TextSampleEntry`) — §5.16.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TextSampleEntry {
    reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    display_flags: u32,
    horizontal_justification: i8,
    vertical_justification: i8,
    background_color_rgba: [u8; RGBA_LEN],
    default_text_box: BoxRecord,
    default_style: StyleRecord,
    children: Vec<TextEntryChild>,
    trailing: Vec<u8>,
}

impl TextSampleEntry {
    /// An entry with `data_reference_index` 1, no display flags, the given
    /// justification, background, default box and style, and `font_table`.
    #[must_use]
    pub fn new(
        horizontal_justification: Justification,
        vertical_justification: Justification,
        background_color_rgba: [u8; RGBA_LEN],
        default_text_box: BoxRecord,
        default_style: StyleRecord,
        font_table: FontTableBox,
    ) -> Self {
        Self {
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: DATA_REFERENCE_INDEX_SELF,
            display_flags: 0,
            horizontal_justification: horizontal_justification.code(),
            vertical_justification: vertical_justification.code(),
            background_color_rgba,
            default_text_box,
            default_style,
            children: alloc::vec![TextEntryChild::FontTable(font_table)],
            trailing: Vec::new(),
        }
    }

    /// Set `displayFlags`.
    #[must_use]
    pub const fn with_display_flags(mut self, display_flags: u32) -> Self {
        self.display_flags = display_flags;
        self
    }

    /// Append a child box (`disp`, `btrt`, ...).
    #[must_use]
    pub fn with_child(mut self, child: TextEntryChild) -> Self {
        self.children.push(child);
        self
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// `displayFlags`, every bit as written.
    #[must_use]
    pub const fn display_flags(&self) -> u32 {
        self.display_flags
    }

    /// The scroll-in flag.
    #[must_use]
    pub const fn scroll_in(&self) -> bool {
        self.display_flags & SCROLL_IN != 0
    }

    /// The scroll-out flag.
    #[must_use]
    pub const fn scroll_out(&self) -> bool {
        self.display_flags & SCROLL_OUT != 0
    }

    /// The scroll direction.
    #[must_use]
    pub const fn scroll_direction(&self) -> ScrollDirection {
        ScrollDirection::from_code(
            (self.display_flags & SCROLL_DIRECTION_MASK) >> SCROLL_DIRECTION_SHIFT,
        )
    }

    /// The continuous-karaoke flag.
    #[must_use]
    pub const fn continuous_karaoke(&self) -> bool {
        self.display_flags & CONTINUOUS_KARAOKE != 0
    }

    /// The write-text-vertically flag.
    #[must_use]
    pub const fn write_vertically(&self) -> bool {
        self.display_flags & WRITE_VERTICALLY != 0
    }

    /// The fill-text-region flag.
    #[must_use]
    pub const fn fill_text_region(&self) -> bool {
        self.display_flags & FILL_TEXT_REGION != 0
    }

    /// `horizontal-justification`.
    #[must_use]
    pub const fn horizontal_justification(&self) -> Justification {
        Justification::from_code(self.horizontal_justification)
    }

    /// `vertical-justification`.
    #[must_use]
    pub const fn vertical_justification(&self) -> Justification {
        Justification::from_code(self.vertical_justification)
    }

    /// `background-color-rgba`.
    #[must_use]
    pub const fn background_color_rgba(&self) -> [u8; RGBA_LEN] {
        self.background_color_rgba
    }

    /// `default-text-box`.
    #[must_use]
    pub const fn default_text_box(&self) -> BoxRecord {
        self.default_text_box
    }

    /// `default-style`.
    #[must_use]
    pub const fn default_style(&self) -> StyleRecord {
        self.default_style
    }

    /// The children in wire order.
    #[must_use]
    pub fn children(&self) -> &[TextEntryChild] {
        &self.children
    }

    /// Bytes after the last complete child, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// `font-table`, when present and typed.
    #[must_use]
    pub fn font_table(&self) -> Option<&FontTableBox> {
        self.children.iter().find_map(|c| match c {
            TextEntryChild::FontTable(b) => Some(b),
            _ => None,
        })
    }

    /// `default-disparity`, when present.
    #[must_use]
    pub fn default_disparity(&self) -> Option<&DisparityBox> {
        self.children.iter().find_map(|c| match c {
            TextEntryChild::Disparity(b) => Some(b),
            _ => None,
        })
    }

    /// Parse a whole entry, box header included. Only the fixed part can fail;
    /// a child that does not parse is kept as [`TextEntryChild::Other`].
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let compact = crate::box_types::compact_form(bytes)?;
        let bytes: &[u8] = &compact;
        if crate::box_types::parse_box(bytes)?.0.four_cc() != TX3G {
            return Err(Error::UnexpectedBox { expected: "tx3g" });
        }
        let body = crate::box_types::box_body(bytes, BASE_ENTRY_FIXED + TEXT_ENTRY_FIXED, "tx3g")?;
        let mut reserved = [0u8; SAMPLE_ENTRY_RESERVED_LEN];
        reserved.copy_from_slice(&body[..SAMPLE_ENTRY_RESERVED_LEN]);
        let data_reference_index = Reader::at(body, SAMPLE_ENTRY_RESERVED_LEN).u16("u16 field")?;
        let what = "tx3g";
        let mut c = BASE_ENTRY_FIXED;
        let display_flags = read_u32(body, &mut c, what)?;
        let horizontal_justification = i8::from_be_bytes([read_u8(body, &mut c, what)?]);
        let vertical_justification = i8::from_be_bytes([read_u8(body, &mut c, what)?]);
        let background_color_rgba = rgba(body, &mut c, what)?;
        let default_text_box = BoxRecord::read(body, &mut c)?;
        let default_style = StyleRecord::read(body, &mut c)?;
        let (boxes, trailing) = capture_children(&body[c..]).into_parts();
        Ok(Self {
            reserved,
            data_reference_index,
            display_flags,
            horizontal_justification,
            vertical_justification,
            background_color_rgba,
            default_text_box,
            default_style,
            children: boxes.into_iter().map(TextEntryChild::from_opaque).collect(),
            trailing,
        })
    }
}

impl<'a> Parse<'a> for TextSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for TextSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + BASE_ENTRY_FIXED
                + TEXT_ENTRY_FIXED
                + self
                    .children
                    .iter()
                    .map(TextEntryChild::serialized_len)
                    .sum::<usize>()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need)?;
        let mut c = write_box_header(buf, &TX3G, need)?;
        put(buf, &mut c, &self.reserved);
        put(buf, &mut c, &self.data_reference_index.to_be_bytes());
        put(buf, &mut c, &self.display_flags.to_be_bytes());
        put(
            buf,
            &mut c,
            &[
                self.horizontal_justification.to_be_bytes()[0],
                self.vertical_justification.to_be_bytes()[0],
            ],
        );
        put(buf, &mut c, &self.background_color_rgba);
        self.default_text_box.write(buf, &mut c);
        self.default_style.write(buf, &mut c);
        for child in &self.children {
            c += child.serialize_into(&mut buf[c..])?;
        }
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
        let mut out = alloc::vec![0u8; value.serialized_len()];
        let n = value.serialize_into(&mut out).expect("serialize");
        assert_eq!(n, out.len());
        out
    }

    #[test]
    fn constructed_hclr_and_disp_modifiers_read_and_write_back() {
        let sample = TextSample::new(b"Hi")
            .with_modifier(TextModifier::Highlight(TextHighlightBox::new(0, 2)))
            .with_modifier(TextModifier::HighlightColor(TextHilightColorBox::new([
                0, 0xFF, 0, 0xFF,
            ])))
            .with_modifier(TextModifier::Disparity(DisparityBox::new(-24)));
        let bytes = bytes_of(&sample);
        assert_eq!(
            &bytes[16..28],
            &[0, 0, 0, 12, b'h', b'c', b'l', b'r', 0, 0xFF, 0, 0xFF]
        );
        assert_eq!(
            &bytes[28..],
            &[0, 0, 0, 10, b'd', b'i', b's', b'p', 0xFF, 0xE8]
        );
        let parsed = TextSample::parse(&bytes).expect("sample");
        assert_eq!(parsed, sample);
        let TextModifier::Disparity(disp) = &parsed.modifiers()[2] else {
            panic!("disp expected");
        };
        assert_eq!(disp.disparity_shift_in_16th_pel(), -24);
    }

    #[test]
    fn an_unknown_or_short_modifier_stays_opaque() {
        let bytes = [
            0, 1, b'x', 0, 0, 0, 9, b'h', b'l', b'i', b't', 0, 0, 0, 0, 10, b'z', b'z', b'z', b'z',
            1, 2,
        ];
        let parsed = TextSample::parse(&bytes).expect("sample");
        assert!(matches!(parsed.modifiers()[0], TextModifier::Other(_)));
        assert!(matches!(parsed.modifiers()[1], TextModifier::Other(_)));
        assert_eq!(bytes_of(&parsed), bytes);
    }

    #[test]
    fn display_flags_decode() {
        let entry = TextSampleEntry::new(
            Justification::Centre,
            Justification::End,
            [0, 0, 0, 0xFF],
            BoxRecord::default(),
            StyleRecord::default(),
            FontTableBox::new(alloc::vec![FontRecord::new(1, b"Serif")]),
        )
        .with_display_flags(SCROLL_IN | SCROLL_OUT | (SCROLL_LEFT << SCROLL_DIRECTION_SHIFT));
        let parsed = TextSampleEntry::parse(&bytes_of(&entry)).expect("tx3g");
        assert_eq!(parsed, entry);
        assert!(parsed.scroll_in() && parsed.scroll_out());
        assert_eq!(parsed.scroll_direction(), ScrollDirection::Left);
        assert_eq!(parsed.horizontal_justification(), Justification::Centre);
        assert_eq!(parsed.vertical_justification(), Justification::End);
    }
}
