//! Visual sample-entry extension boxes — ISO/IEC 14496-12:2026 §12.1.4–5.
//!
//! These boxes are optional children of `VisualSampleEntry` (avc1, hvc1, etc.)
//! and carry pixel aspect ratio, clean aperture, and colour information.
//!
//! # Types
//!
//! | Box  | Four-CC | Spec section | Description |
//! |------|---------|-------------|-------------|
//! | [`PixelAspectRatioBox`] | `pasp` | §12.1.4.2 | Pixel aspect ratio (hSpacing / vSpacing) |
//! | [`CleanApertureBox`] | `clap` | §12.1.4.2 | Clean aperture dimensions + offsets |
//! | [`ColourInformationBox`] | `colr` | §12.1.5.2 | Colour info (nclx / rICC / prof; QuickTime nclc / full) |
//!
//! The QuickTime `nclc` colour type (three 16-bit indexes, no range byte) is
//! defined by Apple TN2162, `private/specs-verified/apple/isobmff/tn2162-uncompressed-ycbcr.md`
//! ("Extension boxes", `colr`), and the QuickTime File Format "Color parameter
//! atom", `private/specs-verified/apple/isobmff/qtff-2026-aperture-gmhd-wave-rawvideo.md`.
//!
//! All types implement [`Parse`] + [`Serialize`] (round-trip symmetric).
//! `no_std` + `alloc`.

use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::{Parse, Serialize};

use crate::box_types::BOX_TYPE_SIZE;
use crate::error::{Error, Result};
use broadcast_core::wire::Reader;

/// Divisor that halves a denominator so `(num + den / ROUNDING_DIVISOR) / den`
/// rounds a quotient to nearest.
const ROUNDING_DIVISOR: u64 = 2;

// ---------------------------------------------------------------------------
// PixelAspectRatioBox — pasp (§12.1.4.2)
// ---------------------------------------------------------------------------

/// Pixel Aspect Ratio Box (`pasp`) — ISO/IEC 14496-12:2026 §12.1.4.2.
///
/// Carries the relative width and height of a pixel. Only the ratio matters;
/// the units are unspecified. Both fields must be positive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PixelAspectRatioBox {
    /// The horizontal spacing of a pixel, as a numerator relative to `v_spacing`.
    pub h_spacing: u32,
    /// The vertical spacing of a pixel, as a denominator relative to `h_spacing`.
    pub v_spacing: u32,
}

impl<'a> Parse<'a> for PixelAspectRatioBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, PASP_BODY_LEN, "pasp body")?;
        let h_spacing = Reader::at(bytes, 0).u32("pasp body")?;
        let v_spacing = Reader::at(bytes, core::mem::size_of::<u32>()).u32("pasp body")?;
        Ok(Self {
            h_spacing,
            v_spacing,
        })
    }
}

impl Serialize for PixelAspectRatioBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        PASP_BODY_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, PASP_BODY_LEN, "PixelAspectRatioBox")?;
        buf[..core::mem::size_of::<u32>()].copy_from_slice(&self.h_spacing.to_be_bytes());
        buf[core::mem::size_of::<u32>()..PASP_BODY_LEN]
            .copy_from_slice(&self.v_spacing.to_be_bytes());
        Ok(PASP_BODY_LEN)
    }
}

// ---------------------------------------------------------------------------
// CleanApertureBox — clap (§12.1.4.2)
// ---------------------------------------------------------------------------

/// Clean Aperture Box (`clap`) — ISO/IEC 14496-12:2026 §12.1.4.2.
///
/// The clean aperture width, height and centre offsets as fractions N/D; all
/// eight fields are `signed int(32)`. For `horizOff` and `vertOff` D shall be
/// strictly positive and N may be negative; for the width and height both N and
/// D shall be strictly positive. Parsing keeps whatever is on the wire (it
/// round-trips); [`Self::aperture_within`] is where the constraints apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct CleanApertureBox {
    /// The numerator of the clean aperture width in pixels; both numerator and denominator are positive.
    pub clean_aperture_width_n: i32,
    /// The denominator of the clean aperture width in pixels; both numerator and denominator are positive.
    pub clean_aperture_width_d: i32,
    /// The numerator of the clean aperture height in pixels; both numerator and denominator are positive.
    pub clean_aperture_height_n: i32,
    /// The denominator of the clean aperture height in pixels; both numerator and denominator are positive.
    pub clean_aperture_height_d: i32,
    /// The numerator of the horizontal centre offset; the denominator is positive and the numerator may be negative.
    pub horiz_off_n: i32,
    /// The denominator of the horizontal centre offset; it is strictly positive.
    pub horiz_off_d: i32,
    /// The numerator of the vertical centre offset; the denominator is positive and the numerator may be negative.
    pub vert_off_n: i32,
    /// The denominator of the vertical centre offset; it is strictly positive.
    pub vert_off_d: i32,
}

/// One axis of [`CleanApertureBox::aperture_within`]: the first sample and the
/// length of the aperture inside a frame of `frame` samples.
///
/// The aperture's first sample is `pc - (size - 1)/2` with
/// `pc = off + (frame - 1)/2`, which is `off + (frame - size)/2`; the `- 1`
/// terms cancel. `None` when a constraint of the box is broken, when the size
/// or the first sample is not a whole number of samples, or when the aperture
/// leaves the frame.
fn aperture_axis(size: (i32, i32), offset: (i32, i32), frame: u32) -> Option<(u32, u32)> {
    let (size_n, size_d) = (i128::from(size.0), i128::from(size.1));
    let (off_n, off_d) = (i128::from(offset.0), i128::from(offset.1));
    if size_n <= 0 || size_d <= 0 || off_d <= 0 || size_n % size_d != 0 {
        return None;
    }
    let size = size_n / size_d;
    let frame = i128::from(frame);
    let first_num = i128::from(ROUNDING_DIVISOR) * off_n + off_d * (frame - size);
    let first_den = i128::from(ROUNDING_DIVISOR) * off_d;
    if first_num % first_den != 0 {
        return None;
    }
    let first = first_num / first_den;
    if first < 0 || first + size > frame {
        return None;
    }
    Some((u32::try_from(first).ok()?, u32::try_from(size).ok()?))
}

impl CleanApertureBox {
    /// The aperture as `(left, top, width, height)` in samples of a decoded
    /// picture `frame_width` x `frame_height` (the sample entry's `width` and
    /// `height`, §12.1.4.1), or `None` when it cannot be a rectangle of whole
    /// samples inside that picture: a constraint of the box is broken
    /// (non-positive width, height or denominator), the width, height or an
    /// edge is fractional (centre/offset arithmetic gives half samples for an
    /// odd width), or the aperture leaves the picture.
    pub fn aperture_within(
        &self,
        frame_width: u32,
        frame_height: u32,
    ) -> Option<(u32, u32, u32, u32)> {
        let (left, width) = aperture_axis(
            (self.clean_aperture_width_n, self.clean_aperture_width_d),
            (self.horiz_off_n, self.horiz_off_d),
            frame_width,
        )?;
        let (top, height) = aperture_axis(
            (self.clean_aperture_height_n, self.clean_aperture_height_d),
            (self.vert_off_n, self.vert_off_d),
            frame_height,
        )?;
        Some((left, top, width, height))
    }
}

impl<'a> Parse<'a> for CleanApertureBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, CLAP_BODY_LEN, "clap body")?;
        let field =
            |at: usize| -> Result<i32> { Ok(Reader::at(bytes, at).u32("clap field")? as i32) };
        Ok(Self {
            clean_aperture_width_n: field(CLAP_WIDTH_N_OFFSET)?,
            clean_aperture_width_d: field(CLAP_WIDTH_D_OFFSET)?,
            clean_aperture_height_n: field(CLAP_HEIGHT_N_OFFSET)?,
            clean_aperture_height_d: field(CLAP_HEIGHT_D_OFFSET)?,
            horiz_off_n: field(CLAP_HORIZ_OFF_N_OFFSET)?,
            horiz_off_d: field(CLAP_HORIZ_OFF_D_OFFSET)?,
            vert_off_n: field(CLAP_VERT_OFF_N_OFFSET)?,
            vert_off_d: field(CLAP_VERT_OFF_D_OFFSET)?,
        })
    }
}

impl Serialize for CleanApertureBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        CLAP_BODY_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, CLAP_BODY_LEN, "CleanApertureBox")?;
        let mut c = 0usize;
        buf[c..c + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.clean_aperture_width_n.to_be_bytes());
        c += core::mem::size_of::<u32>();
        buf[c..c + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.clean_aperture_width_d.to_be_bytes());
        c += core::mem::size_of::<u32>();
        buf[c..c + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.clean_aperture_height_n.to_be_bytes());
        c += core::mem::size_of::<u32>();
        buf[c..c + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.clean_aperture_height_d.to_be_bytes());
        c += core::mem::size_of::<u32>();
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&self.horiz_off_n.to_be_bytes());
        c += core::mem::size_of::<u32>();
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&self.horiz_off_d.to_be_bytes());
        c += core::mem::size_of::<u32>();
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&self.vert_off_n.to_be_bytes());
        c += core::mem::size_of::<u32>();
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&self.vert_off_d.to_be_bytes());
        Ok(CLAP_BODY_LEN)
    }
}

// ---------------------------------------------------------------------------
// FieldHandlingBox — fiel (QuickTime video sample description extension)
// ---------------------------------------------------------------------------

/// The field handling box (`fiel`) — QuickTime File Format, "Video sample
/// description extensions" (`private/specs/apple_quicktime_file_format_online/`,
/// `video_sample_description_extensions.json`).
///
/// Two 8-bit integers placed after the colour table: the field count (1 for a
/// progressive image, 2 for interlaced) and, when the count is 2, the field
/// ordering. Both are carried as read, because the document lists the orderings
/// with their meanings and leaves other values to the decompressor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FieldHandlingBox {
    field_count: u8,
    field_order: u8,
}

impl FieldHandlingBox {
    /// One progressive field with no ordering.
    #[must_use]
    pub const fn progressive() -> Self {
        Self {
            field_count: 1,
            field_order: 0,
        }
    }

    /// Two fields with the ordering byte the document gives them.
    #[must_use]
    pub const fn interlaced(order: FieldOrder) -> Self {
        Self {
            field_count: 2,
            field_order: order.to_byte(),
        }
    }

    /// `field_count`.
    #[must_use]
    pub const fn field_count(&self) -> u8 {
        self.field_count
    }

    /// `field_order`, as read.
    #[must_use]
    pub const fn field_order(&self) -> u8 {
        self.field_order
    }

    /// The ordering the second byte names, when it is one the document defines.
    #[must_use]
    pub const fn order(&self) -> Option<FieldOrder> {
        match self.field_order {
            1 => Some(FieldOrder::TopEarliestTopFirst),
            6 => Some(FieldOrder::BottomEarliestBottomFirst),
            9 => Some(FieldOrder::BottomEarliestTopFirst),
            14 => Some(FieldOrder::TopEarliestBottomFirst),
            _ => None,
        }
    }
}

/// The field orderings QuickTime's `fiel` box defines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum FieldOrder {
    /// The top field is displayed earliest and stored first.
    TopEarliestTopFirst,
    /// The bottom field is displayed earliest and stored first.
    BottomEarliestBottomFirst,
    /// The bottom field is displayed earliest; the top field is stored first.
    BottomEarliestTopFirst,
    /// The top field is displayed earliest; the bottom field is stored first.
    TopEarliestBottomFirst,
}

impl FieldOrder {
    /// The `field_order` byte.
    #[must_use]
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::TopEarliestTopFirst => 1,
            Self::BottomEarliestBottomFirst => 6,
            Self::BottomEarliestTopFirst => 9,
            Self::TopEarliestBottomFirst => 14,
        }
    }

    /// The spec token, per the #204 label convention.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::TopEarliestTopFirst => "top-earliest, top-first",
            Self::BottomEarliestBottomFirst => "bottom-earliest, bottom-first",
            Self::BottomEarliestTopFirst => "bottom-earliest, top-first",
            Self::TopEarliestBottomFirst => "top-earliest, bottom-first",
        }
    }
}

broadcast_core::impl_spec_display!(FieldOrder);

impl<'a> Parse<'a> for FieldHandlingBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, FIEL_BODY_LEN, "fiel body")?;
        Ok(Self {
            field_count: bytes[0],
            field_order: bytes[1],
        })
    }
}

impl Serialize for FieldHandlingBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FIEL_BODY_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, FIEL_BODY_LEN, "FieldHandlingBox")?;
        buf[0] = self.field_count;
        buf[1] = self.field_order;
        Ok(FIEL_BODY_LEN)
    }
}

// ---------------------------------------------------------------------------
// ColourInformationBox — colr (§12.1.5.2)
// ---------------------------------------------------------------------------

/// Colour type indicator inside [`ColourInformationBox`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ColourType {
    /// The `nclx` colour type, carrying primaries, transfer characteristics, matrix coefficients and a range flag.
    Nclx,
    /// QuickTime `full` — the `nclx` parameters with the full-range flag set.
    Full,
    /// QuickTime `nclc` — primaries, transfer function and matrix indexes,
    /// with no range byte (Apple TN2162).
    Nclc,
    /// The `rICC` colour type: a restricted ICC profile payload.
    RIcc,
    /// The `prof` colour type: an unrestricted ICC profile payload.
    Prof,
    /// An unrecognised colour type, kept as its four-character code for a byte-exact rewrite.
    Unknown([u8; BOX_TYPE_SIZE]),
}

impl ColourType {
    /// The colour type a four-CC names.
    #[must_use]
    pub const fn from_fourcc(code: [u8; BOX_TYPE_SIZE]) -> Self {
        match &code {
            b"nclx" => Self::Nclx,
            b"full" => Self::Full,
            b"nclc" => Self::Nclc,
            b"rICC" => Self::RIcc,
            b"prof" => Self::Prof,
            _ => Self::Unknown(code),
        }
    }

    /// The `colour_type` four-CC.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Nclx => *b"nclx",
            Self::Full => *b"full",
            Self::Nclc => *b"nclc",
            Self::RIcc => *b"rICC",
            Self::Prof => *b"prof",
            Self::Unknown(code) => code,
        }
    }

    /// Spec token for this `colour_type` FourCC (`"reserved"` for an
    /// unrecognised code — issue #204 convention).
    pub fn name(&self) -> &'static str {
        match self {
            ColourType::Nclx => "nclx",
            ColourType::Full => "full",
            ColourType::Nclc => "nclc",
            ColourType::RIcc => "rICC",
            ColourType::Prof => "prof",
            ColourType::Unknown(_) => "reserved",
        }
    }
}

// Hand-written rather than `impl_spec_display!` because the catch-all carries
// a 4-byte FourCC (not a single reserved byte the macro's `Reserved(u8)` form
// can format) — still losslessly renders the raw code, per the same
// convention.
impl core::fmt::Display for ColourType {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ColourType::Unknown(code) => {
                write!(
                    f,
                    "{}(0x{:02X}{:02X}{:02X}{:02X})",
                    self.name(),
                    code[0],
                    code[1],
                    code[core::mem::size_of::<u16>()],
                    code[core::mem::size_of::<u32>() - 1]
                )
            }
            other => f.write_str(other.name()),
        }
    }
}

/// Length of the `nclx` body after the 4-byte `colour_type` — ISO/IEC
/// 14496-12:2026 §12.1.5.2: `colour_primaries(16)`,
/// `transfer_characteristics(16)`, `matrix_coefficients(16)`,
/// `full_range_flag(1)` + `reserved(7)`.
const NCLX_PARAMS_LEN: usize = 7;
/// Length of the `nclc` body after the 4-byte `colour_type` (Apple TN2162):
/// `primaries`, `transferFunction` and `matrix`, 16 bits each.
const NCLC_PARAMS_LEN: usize = core::mem::size_of::<u16>() * 3;
const PASP_BODY_LEN: usize = core::mem::size_of::<u32>() * 2;
/// `fiel`'s two 8-bit integers: the field count and the field ordering.
const FIEL_BODY_LEN: usize = 2;
const CLAP_FIELD_LEN: usize = core::mem::size_of::<u32>();
const CLAP_FIELD_COUNT: usize = 8;
const CLAP_BODY_LEN: usize = CLAP_FIELD_LEN * CLAP_FIELD_COUNT;
const CLAP_WIDTH_N_OFFSET: usize = 0;
const CLAP_WIDTH_D_OFFSET: usize = CLAP_FIELD_LEN;
const CLAP_HEIGHT_N_OFFSET: usize = CLAP_FIELD_LEN * 2;
const CLAP_HEIGHT_D_OFFSET: usize = CLAP_FIELD_LEN * 3;
const CLAP_HORIZ_OFF_N_OFFSET: usize = CLAP_FIELD_LEN * 4;
const CLAP_HORIZ_OFF_D_OFFSET: usize = CLAP_FIELD_LEN * 5;
const CLAP_VERT_OFF_N_OFFSET: usize = CLAP_FIELD_LEN * 6;
const CLAP_VERT_OFF_D_OFFSET: usize = CLAP_FIELD_LEN * 7;
const NCLX_TRANSFER_OFFSET: usize = core::mem::size_of::<u16>();
const NCLX_MATRIX_OFFSET: usize = core::mem::size_of::<u16>() * 2;
const NCLX_RANGE_BYTE_OFFSET: usize = core::mem::size_of::<u16>() * 3;
const NCLX_FULL_RANGE_SHIFT: u8 = 7;
const NCLX_RESERVED_MASK: u8 = 0x7F;

/// On-screen colour parameters for colour_type 'nclx' — ISO/IEC 14496-12:2026 §12.1.5.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NclxColourInfo {
    /// The colour primaries index (ISO/IEC 23008-2 Table E.3).
    pub colour_primaries: u16,
    /// The transfer characteristics index (ISO/IEC 23008-2 Table E.4).
    pub transfer_characteristics: u16,
    /// The matrix coefficients index (ISO/IEC 23008-2 Table E.5).
    pub matrix_coefficients: u16,
    /// Whether luma and chroma use the full nominal numeric range (ISO/IEC 14496-12:2026 §12.1.5.2).
    pub full_range_flag: bool,
    /// The 7 `reserved` bits of the final byte, kept verbatim. The spec says
    /// they are zero, but preserving them keeps a `colr` byte-identical on a
    /// round trip instead of silently rewriting a sloppy writer's padding.
    pub reserved: u8,
}

impl NclxColourInfo {
    /// The signalled on-screen colour description, with the `reserved` padding
    /// at its DVB/MPEG-2 default of zero.
    #[must_use]
    pub fn new(
        colour_primaries: u16,
        transfer_characteristics: u16,
        matrix_coefficients: u16,
        full_range_flag: bool,
    ) -> Self {
        Self {
            colour_primaries,
            transfer_characteristics,
            matrix_coefficients,
            full_range_flag,
            reserved: 0,
        }
    }

    fn with_reserved(
        colour_primaries: u16,
        transfer_characteristics: u16,
        matrix_coefficients: u16,
        full_range_flag: bool,
        reserved: u8,
    ) -> Self {
        Self {
            colour_primaries,
            transfer_characteristics,
            matrix_coefficients,
            full_range_flag,
            reserved,
        }
    }
}

/// QuickTime video colour parameters for colour_type `nclc` — Apple TN2162,
/// "Extension boxes" (`colr`): three indexes into the primaries, transfer
/// function and matrix tables, carrying the MPEG-2 sequence display extension
/// values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct NclcColourInfo {
    primaries_index: u16,
    transfer_function_index: u16,
    matrix_index: u16,
}

impl NclcColourInfo {
    /// The three table indexes.
    #[must_use]
    pub const fn new(
        primaries_index: u16,
        transfer_function_index: u16,
        matrix_index: u16,
    ) -> Self {
        Self {
            primaries_index,
            transfer_function_index,
            matrix_index,
        }
    }

    /// `primaries`: the white point and primaries table index.
    #[must_use]
    pub const fn primaries_index(&self) -> u16 {
        self.primaries_index
    }

    /// `transferFunction`: the transfer function table index.
    #[must_use]
    pub const fn transfer_function_index(&self) -> u16 {
        self.transfer_function_index
    }

    /// `matrix`: the RGB to Y'CbCr matrix table index.
    #[must_use]
    pub const fn matrix_index(&self) -> u16 {
        self.matrix_index
    }
}

/// Colour Information Box (`colr`) — ISO/IEC 14496-12:2026 §12.1.5.2.
///
/// Carries colour type info: `nclx` (on-screen), `rICC` (restricted ICC),
/// `prof` (unrestricted ICC), the QuickTime `nclc` and `full` forms, or
/// unknown (opaque payload).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ColourInformationBox {
    /// The four-character colour information type, such as `nclx` or `rICC`. (ISO/IEC 14496-12:2026 §12.1.5.2.)
    pub colour_type: [u8; BOX_TYPE_SIZE],
    /// The encoded colour parameters when `colour_type` is `nclx`. (ISO/IEC 14496-12:2026 §12.1.5.2.)
    pub nclx: Option<NclxColourInfo>,
    /// The QuickTime `nclc` indexes, when `colour_type` is `nclc`.
    pub nclc: Option<NclcColourInfo>,
    /// Every byte after the type-specific body. For `rICC`/`prof`/unknown that
    /// is the ICC profile or opaque payload; for `nclx` it is trailing padding
    /// some writers emit past the 7 spec'd bytes (`NCLX_PARAMS_LEN`), kept so
    /// the box round-trips byte-identically.
    pub icc_profile: Vec<u8>,
}

impl<'a> Parse<'a> for ColourInformationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_TYPE_SIZE, "colr body")?;
        let mut colour_type = [0u8; BOX_TYPE_SIZE];
        colour_type.copy_from_slice(&bytes[..BOX_TYPE_SIZE]);
        let rest = &bytes[BOX_TYPE_SIZE..];

        match &colour_type {
            b"nclx" | b"full" => {
                need_in(rest, NCLX_PARAMS_LEN, "colr nclx params")?;
                let colour_primaries = Reader::at(rest, 0).u16("colr nclx params")?;
                let transfer_characteristics =
                    Reader::at(rest, NCLX_TRANSFER_OFFSET).u16("colr nclx params")?;
                let matrix_coefficients =
                    Reader::at(rest, NCLX_MATRIX_OFFSET).u16("colr nclx params")?;
                let full_range_flag = (rest[NCLX_RANGE_BYTE_OFFSET] >> NCLX_FULL_RANGE_SHIFT) != 0;
                let reserved = rest[NCLX_RANGE_BYTE_OFFSET] & NCLX_RESERVED_MASK;
                Ok(Self {
                    colour_type,
                    nclc: None,
                    nclx: Some(NclxColourInfo::with_reserved(
                        colour_primaries,
                        transfer_characteristics,
                        matrix_coefficients,
                        full_range_flag,
                        reserved,
                    )),
                    // Some writers pad an `nclx` body past the 7 spec'd bytes.
                    // Keep them verbatim so the box re-serializes byte-identically
                    // (r04-W39); the spec defines no other field here.
                    icc_profile: rest[NCLX_PARAMS_LEN..].to_vec(),
                })
            }
            b"nclc" => {
                need_in(rest, NCLC_PARAMS_LEN, "colr nclc params")?;
                Ok(Self {
                    colour_type,
                    nclx: None,
                    nclc: Some(NclcColourInfo::new(
                        Reader::at(rest, 0).u16("colr nclc params")?,
                        Reader::at(rest, NCLX_TRANSFER_OFFSET).u16("colr nclc params")?,
                        Reader::at(rest, NCLX_MATRIX_OFFSET).u16("colr nclc params")?,
                    )),
                    icc_profile: rest[NCLC_PARAMS_LEN..].to_vec(),
                })
            }
            _ => Ok(Self {
                colour_type,
                nclx: None,
                nclc: None,
                icc_profile: rest.to_vec(),
            }),
        }
    }
}

impl Serialize for ColourInformationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        // 4-byte `colour_type`, then either the 7 spec'd `nclx` bytes plus any
        // trailing pad, or the opaque payload.
        match &self.colour_type {
            b"nclx" | b"full" => BOX_TYPE_SIZE + NCLX_PARAMS_LEN + self.icc_profile.len(),
            b"nclc" => BOX_TYPE_SIZE + NCLC_PARAMS_LEN + self.icc_profile.len(),
            _ => BOX_TYPE_SIZE + self.icc_profile.len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ColourInformationBox")?;
        let mut c = 0usize;
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&self.colour_type);
        c += core::mem::size_of::<u32>();
        if &self.colour_type == b"nclc" {
            let Some(nclc) = &self.nclc else {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "colr nclc",
                    0,
                    "colour_type is nclc but no nclc indexes are set",
                )));
            };
            for value in [
                nclc.primaries_index,
                nclc.transfer_function_index,
                nclc.matrix_index,
            ] {
                buf[c..c + core::mem::size_of::<u16>()].copy_from_slice(&value.to_be_bytes());
                c += core::mem::size_of::<u16>();
            }
        }
        if matches!(&self.colour_type, b"nclx" | b"full") {
            // `serialized_len` always budgets the 7 `nclx` bytes for a `nclx`
            // colour type, so a missing `nclx` must be an error — otherwise the
            // box is written 7 bytes short of its declared length (r04-W39).
            let Some(nclx) = &self.nclx else {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "colr nclx",
                    0,
                    "colour_type is nclx but no nclx params are set",
                )));
            };
            buf[c..c + core::mem::size_of::<u16>()]
                .copy_from_slice(&nclx.colour_primaries.to_be_bytes());
            c += core::mem::size_of::<u16>();
            buf[c..c + core::mem::size_of::<u16>()]
                .copy_from_slice(&nclx.transfer_characteristics.to_be_bytes());
            c += core::mem::size_of::<u16>();
            buf[c..c + core::mem::size_of::<u16>()]
                .copy_from_slice(&nclx.matrix_coefficients.to_be_bytes());
            c += core::mem::size_of::<u16>();
            buf[c] = ((nclx.full_range_flag as u8) << NCLX_FULL_RANGE_SHIFT)
                | broadcast_core::len::fit_mask(
                    nclx.reserved,
                    NCLX_RESERVED_MASK,
                    "colr.nclx.reserved",
                )?;
            c += 1;
        }
        // Trailing payload: the pad after an `nclx` body, or an ICC/opaque one.
        buf[c..c + self.icc_profile.len()].copy_from_slice(&self.icc_profile);
        c += self.icc_profile.len();
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use broadcast_core::error::InvalidValue;

    use super::*;
    use broadcast_core::Serialize;

    // ---- pasp ------------------------------------------------------------

    #[test]
    fn pasp_round_trip() {
        let body = [0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01]; // 1:1
        let pasp = PixelAspectRatioBox::parse(&body).unwrap();
        assert_eq!(pasp.h_spacing, 1);
        assert_eq!(pasp.v_spacing, 1);

        let bytes = pasp.try_to_bytes().unwrap();
        assert_eq!(&bytes, &body);
    }

    #[test]
    fn pasp_mutate_proves_no_passthrough() {
        let body = [0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01];
        let pasp = PixelAspectRatioBox::parse(&body).unwrap();

        let pasp2 = PixelAspectRatioBox {
            h_spacing: 4,
            v_spacing: 3,
        };
        assert_ne!(pasp.try_to_bytes().unwrap(), pasp2.try_to_bytes().unwrap());
    }

    // ---- clap ------------------------------------------------------------

    #[test]
    fn clap_round_trip() {
        let body = [
            0x00, 0x00, 0x07, 0x80, // widthN = 1920
            0x00, 0x00, 0x00, 0x01, // widthD = 1
            0x00, 0x00, 0x04, 0x38, // heightN = 1080
            0x00, 0x00, 0x00, 0x01, // heightD = 1
            0x00, 0x00, 0x00, 0x00, // horizOffN = 0
            0x00, 0x00, 0x00, 0x01, // horizOffD = 1
            0x00, 0x00, 0x00, 0x00, // vertOffN = 0
            0x00, 0x00, 0x00, 0x01, // vertOffD = 1
        ];
        let clap = CleanApertureBox::parse(&body).unwrap();
        assert_eq!(clap.clean_aperture_width_n, 1920);
        assert_eq!(clap.clean_aperture_height_n, 1080);

        let bytes = clap.try_to_bytes().unwrap();
        assert_eq!(&bytes, &body);
    }

    #[test]
    fn clap_mutate_proves_no_passthrough() {
        let body = [
            0x00, 0x00, 0x07, 0x80, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x04, 0x38, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x01,
        ];
        let clap = CleanApertureBox::parse(&body).unwrap();

        let clap2 = CleanApertureBox {
            clean_aperture_width_n: 1280,
            ..clap
        };
        assert_ne!(clap.try_to_bytes().unwrap(), clap2.try_to_bytes().unwrap());
    }

    #[test]
    fn clap_fields_are_signed() {
        let body = [
            0x00, 0x00, 0x07, 0x70, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x04, 0x30, 0x00, 0x00,
            0x00, 0x01, 0xFF, 0xFF, 0xFF, 0xFB, 0x00, 0x00, 0x00, 0x01, 0xFF, 0xFF, 0xFF, 0xFE,
            0x00, 0x00, 0x00, 0x01,
        ];
        let clap = CleanApertureBox::parse(&body).unwrap();
        assert_eq!(clap.horiz_off_n, -5);
        assert_eq!(clap.vert_off_n, -2);
        assert_eq!(clap.try_to_bytes().unwrap(), body);
        assert_eq!(clap.aperture_within(1920, 1080), Some((3, 2, 1904, 1072)));
    }

    #[test]
    fn clap_aperture_arithmetic() {
        let clap = |w: (i32, i32), h: (i32, i32), x: (i32, i32), y: (i32, i32)| CleanApertureBox {
            clean_aperture_width_n: w.0,
            clean_aperture_width_d: w.1,
            clean_aperture_height_n: h.0,
            clean_aperture_height_d: h.1,
            horiz_off_n: x.0,
            horiz_off_d: x.1,
            vert_off_n: y.0,
            vert_off_d: y.1,
        };
        let centred = clap((100, 1), (50, 1), (0, 1), (0, 1));
        assert_eq!(centred.aperture_within(100, 50), Some((0, 0, 100, 50)));
        assert_eq!(centred.aperture_within(200, 100), Some((50, 25, 100, 50)));
        assert_eq!(
            centred.aperture_within(99, 50),
            None,
            "wider than the frame"
        );
        assert_eq!(
            clap((101, 1), (50, 1), (0, 1), (0, 1)).aperture_within(100, 50),
            None
        );
        assert_eq!(
            clap((99, 1), (50, 1), (0, 1), (0, 1)).aperture_within(100, 50),
            None,
            "half-sample edge"
        );
        assert_eq!(
            clap((100, 1), (50, 1), (i32::MIN, 1), (0, 1)).aperture_within(100, 50),
            None
        );
        assert_eq!(
            clap((i32::MAX, 1), (50, 1), (0, 1), (0, 1)).aperture_within(100, 50),
            None
        );
        assert_eq!(
            clap((100, 1), (50, 1), (i32::MAX, i32::MAX), (0, 1)).aperture_within(200, 50),
            Some((51, 0, 100, 50)),
            "offset N/D = 1 with extreme operands does not overflow"
        );
    }

    // ---- colr (nclx) -----------------------------------------------------

    /// Oracle: colr body from colr-hdr.mp4 (ffmpeg-generated BT.2020 HDR)
    const COLR_NCLX_ORACLE: [u8; 11] = [
        0x6E, 0x63, 0x6C, 0x78, // 'nclx'
        0x00, 0x02, // colour_primaries = 2 (unspecified)
        0x00, 0x02, // transfer_characteristics = 2 (unspecified)
        0x00, 0x09, // matrix_coefficients = 9 (BT.2020 non-constant)
        0x00, // full_range_flag=0, reserved=0
    ];

    #[test]
    fn colr_nclx_oracle_round_trip() {
        let colr = ColourInformationBox::parse(&COLR_NCLX_ORACLE).unwrap();
        assert_eq!(&colr.colour_type, b"nclx");

        let nclx = colr.nclx.as_ref().unwrap();
        assert_eq!(nclx.colour_primaries, 2);
        assert_eq!(nclx.transfer_characteristics, 2);
        assert_eq!(nclx.matrix_coefficients, 9);
        assert!(!nclx.full_range_flag);

        let bytes = colr.try_to_bytes().unwrap();
        assert_eq!(&bytes, &COLR_NCLX_ORACLE);
    }

    #[test]
    fn colr_nclx_mutate_proves_no_passthrough() {
        let colr = ColourInformationBox::parse(&COLR_NCLX_ORACLE).unwrap();
        let mut colr2 = colr.clone();
        colr2.nclx.as_mut().unwrap().matrix_coefficients = 1;
        assert_ne!(colr.try_to_bytes().unwrap(), colr2.try_to_bytes().unwrap());
    }

    #[test]
    fn colr_nclx_full_range_round_trip() {
        let body = [
            0x6E, 0x63, 0x6C, 0x78, // 'nclx'
            0x00, 0x01, // bt709
            0x00, 0x01, // bt709
            0x00, 0x01, // bt709
            0x80, // full_range_flag=1
        ];
        let colr = ColourInformationBox::parse(&body).unwrap();
        assert!(colr.nclx.as_ref().unwrap().full_range_flag);
        assert_eq!(colr.try_to_bytes().unwrap(), &body);
    }

    // ---- colr (opaque profiles) ------------------------------------------

    #[test]
    fn colr_ricc_opaque_round_trip() {
        let body = [b'r', b'I', b'C', b'C', 1, 2, 3, 4, 5];
        let colr = ColourInformationBox::parse(&body).unwrap();
        assert_eq!(colr.icc_profile, &[1, 2, 3, 4, 5]);
        assert_eq!(colr.try_to_bytes().unwrap(), &body);
    }

    #[test]
    fn colr_prof_opaque_round_trip() {
        let body = [b'p', b'r', b'o', b'f', 0xAA, 0xBB];
        let colr = ColourInformationBox::parse(&body).unwrap();
        assert_eq!(colr.icc_profile, &[0xAA, 0xBB]);
        assert_eq!(colr.try_to_bytes().unwrap(), &body);
    }

    /// r04-W39: the 7 `reserved` bits of the `nclx` flag byte are preserved, so
    /// a `colr` written with non-zero padding round-trips byte-identically
    /// instead of being silently rewritten.
    #[test]
    fn colr_nclx_reserved_bits_are_preserved() {
        let body = [
            0x6E, 0x63, 0x6C, 0x78, // 'nclx'
            0x00, 0x01, // bt709 primaries
            0x00, 0x01, // bt709 transfer
            0x00, 0x01, // bt709 matrix
            0xBF, // full_range_flag=1, reserved=0x3F (non-zero padding)
        ];
        let colr = ColourInformationBox::parse(&body).unwrap();
        let nclx = colr.nclx.as_ref().unwrap();
        assert!(nclx.full_range_flag);
        assert_eq!(nclx.reserved, 0x3F, "reserved bits kept, not zeroed");
        assert_eq!(
            colr.try_to_bytes().unwrap(),
            body,
            "reserved bits must round-trip"
        );

        // The spec's zero form still writes zero.
        let zero = [
            0x6E, 0x63, 0x6C, 0x78, 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x80,
        ];
        let z = ColourInformationBox::parse(&zero).unwrap();
        assert_eq!(z.nclx.as_ref().unwrap().reserved, 0);
        assert_eq!(z.try_to_bytes().unwrap(), zero);
    }

    /// r04-W39: a `nclx` body with trailing pad bytes must keep them, so the
    /// box re-serializes byte-identically. Unfixed, the extras were dropped and
    /// the output was shorter than the input.
    #[test]
    fn colr_nclx_trailing_bytes_are_preserved() {
        let mut body = COLR_NCLX_ORACLE.to_vec();
        body.extend_from_slice(&[0xDE, 0xAD]);
        let colr = ColourInformationBox::parse(&body).unwrap();
        assert_eq!(colr.colour_type, *b"nclx");
        assert_eq!(
            colr.icc_profile.as_slice(),
            &[0xDE, 0xAD],
            "trailing pad kept"
        );
        assert_eq!(colr.serialized_len(), body.len());
        assert_eq!(colr.try_to_bytes().unwrap(), body);
    }

    /// `colr` with `nclc` as ffmpeg writes it into a raw-video `.mov`
    /// (`MP4Box -diso`: `colour_type="nclc" colour_primaries="1"
    /// transfer_characteristics="1" matrix_coefficients="1"`).
    const COLR_NCLC: [u8; 10] = [b'n', b'c', b'l', b'c', 0x00, 0x01, 0x00, 0x01, 0x00, 0x06];

    #[test]
    fn colr_nclc_reads_three_indexes_and_round_trips() {
        let colr = ColourInformationBox::parse(&COLR_NCLC).unwrap();
        assert_eq!(ColourType::from_fourcc(colr.colour_type), ColourType::Nclc);
        assert!(colr.nclx.is_none());
        let nclc = colr.nclc.unwrap();
        assert_eq!(nclc.primaries_index(), 1);
        assert_eq!(nclc.transfer_function_index(), 1);
        assert_eq!(nclc.matrix_index(), 6);
        assert!(colr.icc_profile.is_empty());
        assert_eq!(colr.serialized_len(), COLR_NCLC.len());
        assert_eq!(colr.try_to_bytes().unwrap(), COLR_NCLC);
    }

    #[test]
    fn colr_nclc_mutation_is_written() {
        let mut colr = ColourInformationBox::parse(&COLR_NCLC).unwrap();
        colr.nclc = Some(NclcColourInfo::new(5, 1, 6));
        let bytes = colr.try_to_bytes().unwrap();
        assert_eq!(&bytes[4..6], &[0x00, 0x05]);
        assert_eq!(&bytes[8..10], &[0x00, 0x06]);
    }

    #[test]
    fn colr_nclc_short_is_an_error_and_pad_is_kept() {
        assert!(ColourInformationBox::parse(&COLR_NCLC[..8]).is_err());
        let mut padded = COLR_NCLC.to_vec();
        padded.extend_from_slice(&[0, 0]);
        let colr = ColourInformationBox::parse(&padded).unwrap();
        assert_eq!(colr.icc_profile, vec![0, 0]);
        assert_eq!(colr.try_to_bytes().unwrap(), padded);
    }

    /// A QuickTime `full` colour type carries the `nclx` fields; they must be
    /// written back, not dropped.
    #[test]
    fn colr_full_round_trips_its_nclx_fields() {
        let body = [
            b'f', b'u', b'l', b'l', 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x80,
        ];
        let colr = ColourInformationBox::parse(&body).unwrap();
        assert_eq!(ColourType::from_fourcc(colr.colour_type), ColourType::Full);
        assert!(colr.nclx.unwrap().full_range_flag);
        assert_eq!(colr.serialized_len(), body.len());
        assert_eq!(colr.try_to_bytes().unwrap(), body);
    }

    /// r04-W39: `serialized_len` always budgets the 7 `nclx` bytes for a `nclx`
    /// colour type, so serializing one with no `nclx` params must error rather
    /// than write 7 bytes short of its declared length and return 4.
    #[test]
    fn colr_nclx_without_params_errors() {
        let colr = ColourInformationBox {
            colour_type: *b"nclx",
            nclx: None,
            nclc: None,
            icc_profile: Vec::new(),
        };
        assert_eq!(colr.serialized_len(), 4 + NCLX_PARAMS_LEN);
        let mut buf = vec![0u8; colr.serialized_len()];
        let err = colr.serialize_into(&mut buf).unwrap_err();
        assert!(
            matches!(
                err,
                Error::InvalidValue(InvalidValue {
                    field: "colr nclx",
                    ..
                })
            ),
            "expected InvalidValue for the missing nclx params, got {err:?}"
        );
        // The opaque types are unaffected and still round-trip.
        let prof = ColourInformationBox {
            colour_type: *b"prof",
            nclx: None,
            nclc: None,
            icc_profile: vec![1, 2, 3],
        };
        assert_eq!(prof.serialized_len(), 7);
        assert_eq!(prof.try_to_bytes().unwrap().len(), 7);
    }

    /// A `clap` field's second byte comes from the next wire byte, not a repeat
    /// of the first. Every other vector has equal high bytes, so an `at + 1`
    /// mistyped as `at * 1` would read the same value.
    #[test]
    fn clap_reads_adjacent_bytes_in_every_field() {
        let body = [
            0x01, 0x02, 0x03, 0x04, // widthN = 0x0102_0304
            0x00, 0x00, 0x00, 0x01, // widthD = 1
            0x00, 0x00, 0x00, 0x01, // heightN = 1
            0x00, 0x00, 0x00, 0x01, // heightD = 1
            0xFF, 0xFE, 0xFD, 0xFD, // horizOffN = -0x0001_0203
            0x00, 0x00, 0x00, 0x01, // horizOffD = 1
            0x00, 0x00, 0x00, 0x00, // vertOffN = 0
            0x00, 0x00, 0x00, 0x01, // vertOffD = 1
        ];
        let clap = CleanApertureBox::parse(&body).unwrap();
        assert_eq!(clap.clean_aperture_width_n, 0x0102_0304);
        assert_eq!(clap.horiz_off_n, -0x0001_0203);
        assert_eq!(clap.try_to_bytes().unwrap(), body);
    }
}

// ---------------------------------------------------------------------------
// AmbientViewingEnvironmentBox — amve (§12.1.9)
// ContentColourVolumeBox — cclv (§12.1.8)
// ---------------------------------------------------------------------------

/// Four-CC of the Ambient Viewing Environment Box (`amve`, §12.1.9).
pub const AMVE: [u8; BOX_TYPE_SIZE] = *b"amve";
/// Four-CC of the Content Colour Volume Box (`cclv`, §12.1.8).
pub const CCLV: [u8; BOX_TYPE_SIZE] = *b"cclv";
/// `amve` body: `ambient_illuminance` (32) then two 16-bit light coordinates.
const AMVE_BODY_LEN: usize = core::mem::size_of::<u32>() + 2 * core::mem::size_of::<u16>();
/// `cclv` body: one flag byte, then the optional fields.
const CCLV_FLAGS_LEN: usize = 1;
/// `cclv` `ccv_primaries_present_flag` bit (§12.1.8.2).
const CCLV_PRIMARIES_PRESENT: u8 = 0x20;
/// `cclv` `ccv_min_luminance_value_present_flag` bit (§12.1.8.2).
const CCLV_MIN_LUMINANCE_PRESENT: u8 = 0x10;
/// `cclv` `ccv_max_luminance_value_present_flag` bit (§12.1.8.2).
const CCLV_MAX_LUMINANCE_PRESENT: u8 = 0x08;
/// `cclv` `ccv_avg_luminance_value_present_flag` bit (§12.1.8.2).
const CCLV_AVG_LUMINANCE_PRESENT: u8 = 0x04;
/// One `ccv_primaries_x`/`ccv_primaries_y` pair per colour primary.
const CCLV_PRIMARIES: usize = 3;
/// Two coordinates per primary, each one 32-bit word.
const CCLV_PRIMARY_PAIR_LEN: usize = 2 * core::mem::size_of::<i32>();
/// The whole `ccv_primaries` block: one `(x, y)` pair per primary.
const CCLV_PRIMARIES_LEN: usize = CCLV_PRIMARIES * CCLV_PRIMARY_PAIR_LEN;

/// Ambient Viewing Environment Box (`amve`) — ISO/IEC 14496-12:2026 §12.1.9.
///
/// The nominal ambient viewing environment of the associated video content,
/// without a version/flags word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AmbientViewingEnvironmentBox {
    ambient_illuminance: u32,
    ambient_light_x: u16,
    ambient_light_y: u16,
}

impl AmbientViewingEnvironmentBox {
    /// Build one from the illuminance and the light's coordinates.
    #[must_use]
    pub const fn new(ambient_illuminance: u32, ambient_light_x: u16, ambient_light_y: u16) -> Self {
        Self {
            ambient_illuminance,
            ambient_light_x,
            ambient_light_y,
        }
    }

    /// `ambient_illuminance`, in units of 0.0001 lux.
    #[must_use]
    pub const fn ambient_illuminance(&self) -> u32 {
        self.ambient_illuminance
    }

    /// `ambient_light_x`, in units of 0.00002.
    #[must_use]
    pub const fn ambient_light_x(&self) -> u16 {
        self.ambient_light_x
    }

    /// `ambient_light_y`, in units of 0.00002.
    #[must_use]
    pub const fn ambient_light_y(&self) -> u16 {
        self.ambient_light_y
    }
}

impl<'a> Parse<'a> for AmbientViewingEnvironmentBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        need_in(body, AMVE_BODY_LEN, "amve")?;
        Ok(Self {
            ambient_illuminance: Reader::at(body, 0).u32("amve ambient_illuminance")?,
            ambient_light_x: Reader::at(body, core::mem::size_of::<u32>())
                .u16("amve ambient_light_x")?,
            ambient_light_y: Reader::at(
                body,
                core::mem::size_of::<u32>() + core::mem::size_of::<u16>(),
            )
            .u16("amve ambient_light_y")?,
        })
    }
}

impl Serialize for AmbientViewingEnvironmentBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        AMVE_BODY_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, AMVE_BODY_LEN, "AmbientViewingEnvironmentBox")?;
        let u32_len = core::mem::size_of::<u32>();
        let u16_len = core::mem::size_of::<u16>();
        buf[..u32_len].copy_from_slice(&self.ambient_illuminance.to_be_bytes());
        buf[u32_len..u32_len + u16_len].copy_from_slice(&self.ambient_light_x.to_be_bytes());
        buf[u32_len + u16_len..AMVE_BODY_LEN].copy_from_slice(&self.ambient_light_y.to_be_bytes());
        Ok(AMVE_BODY_LEN)
    }
}

/// Content Colour Volume Box (`cclv`) — ISO/IEC 14496-12:2026 §12.1.8.
///
/// The content colour volume of the associated pictures. The two reserved
/// leading bits correspond to the SEI message's cancel and persistence flags
/// and are zero in a sample entry; the four presence flags say which optional
/// fields follow.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ContentColourVolumeBox {
    flags: u8,
    primaries: Option<[(i32, i32); CCLV_PRIMARIES]>,
    min_luminance_value: Option<u32>,
    max_luminance_value: Option<u32>,
    avg_luminance_value: Option<u32>,
}

impl ContentColourVolumeBox {
    /// Build one with every optional field absent.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            flags: 0,
            primaries: None,
            min_luminance_value: None,
            max_luminance_value: None,
            avg_luminance_value: None,
        }
    }

    /// Set the three colour primaries and their presence bit.
    #[must_use]
    pub fn with_primaries(mut self, primaries: [(i32, i32); CCLV_PRIMARIES]) -> Self {
        self.primaries = Some(primaries);
        self.flags |= CCLV_PRIMARIES_PRESENT;
        self
    }

    /// Set the minimum luminance value and its presence bit.
    #[must_use]
    pub const fn with_min_luminance(mut self, value: u32) -> Self {
        self.min_luminance_value = Some(value);
        self.flags |= CCLV_MIN_LUMINANCE_PRESENT;
        self
    }

    /// Set the maximum luminance value and its presence bit.
    #[must_use]
    pub const fn with_max_luminance(mut self, value: u32) -> Self {
        self.max_luminance_value = Some(value);
        self.flags |= CCLV_MAX_LUMINANCE_PRESENT;
        self
    }

    /// Set the average luminance value and its presence bit.
    #[must_use]
    pub const fn with_avg_luminance(mut self, value: u32) -> Self {
        self.avg_luminance_value = Some(value);
        self.flags |= CCLV_AVG_LUMINANCE_PRESENT;
        self
    }

    /// The presence-flag byte (§12.1.8.2).
    #[must_use]
    pub const fn flags(&self) -> u8 {
        self.flags
    }

    /// The `(x, y)` colour primaries, when the primaries flag is set.
    #[must_use]
    pub const fn primaries(&self) -> Option<[(i32, i32); CCLV_PRIMARIES]> {
        self.primaries
    }

    /// `ccv_min_luminance_value`, when present.
    #[must_use]
    pub const fn min_luminance_value(&self) -> Option<u32> {
        self.min_luminance_value
    }

    /// `ccv_max_luminance_value`, when present.
    #[must_use]
    pub const fn max_luminance_value(&self) -> Option<u32> {
        self.max_luminance_value
    }

    /// `ccv_avg_luminance_value`, when present.
    #[must_use]
    pub const fn avg_luminance_value(&self) -> Option<u32> {
        self.avg_luminance_value
    }

    fn body_len(&self) -> usize {
        let primaries = if self.primaries.is_some() {
            2 * CCLV_PRIMARIES * core::mem::size_of::<i32>()
        } else {
            0
        };
        CCLV_FLAGS_LEN
            + primaries
            + self
                .min_luminance_value
                .map_or(0, |_| core::mem::size_of::<u32>())
            + self
                .max_luminance_value
                .map_or(0, |_| core::mem::size_of::<u32>())
            + self
                .avg_luminance_value
                .map_or(0, |_| core::mem::size_of::<u32>())
    }
}

impl Default for ContentColourVolumeBox {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> Parse<'a> for ContentColourVolumeBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        need_in(body, CCLV_FLAGS_LEN, "cclv")?;
        let flags = body[0];
        let mut cursor = CCLV_FLAGS_LEN;
        let primaries = if (flags & CCLV_PRIMARIES_PRESENT) != 0 {
            need_in(body, cursor + CCLV_PRIMARIES_LEN, "cclv primaries")?;
            let mut primaries = [(0i32, 0i32); CCLV_PRIMARIES];
            for slot in &mut primaries {
                *slot = (
                    Reader::at(body, cursor).i32("i32 field")?,
                    Reader::at(body, cursor + core::mem::size_of::<i32>()).i32("i32 field")?,
                );
                cursor += CCLV_PRIMARY_PAIR_LEN;
            }
            Some(primaries)
        } else {
            None
        };
        let mut take_luminance = |what: &'static str| -> Result<Option<u32>> {
            let value = Reader::at(body, cursor).u32(what)?;
            cursor += core::mem::size_of::<u32>();
            Ok(Some(value))
        };
        let min_luminance_value = if (flags & CCLV_MIN_LUMINANCE_PRESENT) != 0 {
            take_luminance("cclv min luminance")?
        } else {
            None
        };
        let max_luminance_value = if (flags & CCLV_MAX_LUMINANCE_PRESENT) != 0 {
            take_luminance("cclv max luminance")?
        } else {
            None
        };
        let avg_luminance_value = if (flags & CCLV_AVG_LUMINANCE_PRESENT) != 0 {
            take_luminance("cclv avg luminance")?
        } else {
            None
        };
        Ok(Self {
            flags,
            primaries,
            min_luminance_value,
            max_luminance_value,
            avg_luminance_value,
        })
    }
}

impl Serialize for ContentColourVolumeBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.body_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.body_len();
        need_out(buf, need, "ContentColourVolumeBox")?;
        let mut cursor = 0usize;
        buf[cursor] = self.flags;
        cursor += CCLV_FLAGS_LEN;
        if let Some(primaries) = &self.primaries {
            for (x, y) in primaries {
                buf[cursor..cursor + core::mem::size_of::<i32>()].copy_from_slice(&x.to_be_bytes());
                cursor += core::mem::size_of::<i32>();
                buf[cursor..cursor + core::mem::size_of::<i32>()].copy_from_slice(&y.to_be_bytes());
                cursor += core::mem::size_of::<i32>();
            }
        }
        for value in [
            self.min_luminance_value,
            self.max_luminance_value,
            self.avg_luminance_value,
        ]
        .into_iter()
        .flatten()
        {
            buf[cursor..cursor + core::mem::size_of::<u32>()].copy_from_slice(&value.to_be_bytes());
            cursor += core::mem::size_of::<u32>();
        }
        Ok(cursor)
    }
}
