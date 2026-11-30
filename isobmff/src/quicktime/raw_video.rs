//! The uncompressed Y'CbCr QuickTime video formats (`2vuy`, `yuv2`, `v308`,
//! `v408`, `v216`, `v410`, `v210`) and the extensions their sample entries
//! require.
//!
//! Source: Apple TN2162, `private/specs-verified/apple/isobmff/tn2162-uncompressed-ycbcr.md`,
//! "Compression types" (Table 1), "Sample entry" and "Extension boxes"; the
//! codes are also listed in the QuickTime File Format video sample description
//! table, `private/specs-verified/apple/isobmff/qtff-2026-aperture-gmhd-wave-rawvideo.md`.
//! `2vuy` written by ffmpeg was checked as a plain visual sample entry in
//! `private/specs-verified/de-facto/isobmff/undocumented-boxes-4258.md` section 9.
//!
//! The entry itself is a [`QuickTimeVideoEntry`](super::QuickTimeVideoEntry);
//! TN2162 makes `colr`, `fiel` and `clap` mandatory for every format and `sgbt`
//! for `v216`. A missing one is reported as an [`UncompressedYCbCrFinding`],
//! never a refusal. `yv12` and `I420` are not defined by TN2162 and stay
//! untyped.

use crate::box_types::BOX_TYPE_SIZE;

/// Depth TN2162 states for every format except `v408`.
const DEPTH_24: u16 = 24;
/// Depth TN2162 states for `v408` (it carries alpha).
const DEPTH_32: u16 = 32;
/// Horizontal alignment, in luma sampling instants, of every format except
/// `v210`.
const ALIGN_PAIR: u16 = 2;
/// `v210` lines are padded to a 48-pixel boundary.
const ALIGN_V210: u16 = 48;

/// An uncompressed Y'CbCr format TN2162 defines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UncompressedYCbCrFormat {
    /// `2vuy`: 8-bit 4:2:2, Cb Y'0 Cr Y'1.
    TwoVuy,
    /// `yuv2`: 8-bit 4:2:2, Y'0 Cb Y'1 Cr, scheme A.
    Yuv2,
    /// `v308`: 8-bit 4:4:4, Cr Y' Cb.
    V308,
    /// `v408`: 8-bit 4:4:4:4, Cb Y' Cr A.
    V408,
    /// `v216`: 10 to 16-bit 4:2:2 in 16-bit little-endian words.
    V216,
    /// `v410`: 10-bit 4:4:4, one 32-bit little-endian word per pixel.
    V410,
    /// `v210`: 10-bit 4:2:2, four 32-bit little-endian words per six pixels.
    V210,
}

/// How the stored component values map to the normalised signal (TN2162,
/// "Scheme A" and "Scheme B").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum YCbCrScheme {
    /// Scheme A: wide range, unsigned Y', two's-complement Cb and Cr.
    WideRange,
    /// Scheme B: video range, unsigned Y', offset binary Cb and Cr.
    VideoRange,
}

impl YCbCrScheme {
    /// The scheme's name in TN2162.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::WideRange => "A",
            Self::VideoRange => "B",
        }
    }
}

broadcast_core::impl_spec_display!(YCbCrScheme);

impl UncompressedYCbCrFormat {
    /// Every format, in TN2162 table order.
    pub const ALL: [Self; 7] = [
        Self::TwoVuy,
        Self::Yuv2,
        Self::V308,
        Self::V408,
        Self::V216,
        Self::V410,
        Self::V210,
    ];

    /// The format a sample entry four-CC names.
    #[must_use]
    pub const fn from_fourcc(code: [u8; BOX_TYPE_SIZE]) -> Option<Self> {
        match &code {
            b"2vuy" => Some(Self::TwoVuy),
            b"yuv2" => Some(Self::Yuv2),
            b"v308" => Some(Self::V308),
            b"v408" => Some(Self::V408),
            b"v216" => Some(Self::V216),
            b"v410" => Some(Self::V410),
            b"v210" => Some(Self::V210),
            _ => None,
        }
    }

    /// The sample entry four-CC.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::TwoVuy => *b"2vuy",
            Self::Yuv2 => *b"yuv2",
            Self::V308 => *b"v308",
            Self::V408 => *b"v408",
            Self::V216 => *b"v216",
            Self::V410 => *b"v410",
            Self::V210 => *b"v210",
        }
    }

    /// The four-CC as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::TwoVuy => "2vuy",
            Self::Yuv2 => "yuv2",
            Self::V308 => "v308",
            Self::V408 => "v408",
            Self::V216 => "v216",
            Self::V410 => "v410",
            Self::V210 => "v210",
        }
    }

    /// The `depth` TN2162 states for the entry.
    #[must_use]
    pub const fn depth(self) -> u16 {
        match self {
            Self::V408 => DEPTH_32,
            _ => DEPTH_24,
        }
    }

    /// The multiple, in luma sampling instants, a line is aligned to.
    #[must_use]
    pub const fn horizontal_alignment(self) -> u16 {
        match self {
            Self::V210 => ALIGN_V210,
            _ => ALIGN_PAIR,
        }
    }

    /// The value mapping the format uses.
    #[must_use]
    pub const fn scheme(self) -> YCbCrScheme {
        match self {
            Self::Yuv2 => YCbCrScheme::WideRange,
            _ => YCbCrScheme::VideoRange,
        }
    }

    /// Whether TN2162 requires an `sgbt` extension for this format.
    #[must_use]
    pub const fn requires_significant_bits(self) -> bool {
        matches!(self, Self::V216)
    }
}

broadcast_core::impl_spec_display!(UncompressedYCbCrFormat);

/// A TN2162 rule an uncompressed Y'CbCr sample entry breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UncompressedYCbCrFinding {
    /// No `colr` extension; TN2162 makes it mandatory.
    MissingColr,
    /// No `fiel` extension; TN2162 makes it mandatory.
    MissingFiel,
    /// No `clap` extension; TN2162 makes it mandatory.
    MissingClap,
    /// A `v216` entry without its `sgbt` extension.
    MissingSgbt,
}

impl UncompressedYCbCrFinding {
    /// The finding's stable label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::MissingColr => "missing-colr",
            Self::MissingFiel => "missing-fiel",
            Self::MissingClap => "missing-clap",
            Self::MissingSgbt => "missing-sgbt",
        }
    }

    /// The four-CC of the missing extension.
    #[must_use]
    pub const fn extension(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::MissingColr => super::video_ext::COLR,
            Self::MissingFiel => super::video_ext::FIEL,
            Self::MissingClap => super::video_ext::CLAP,
            Self::MissingSgbt => super::video_ext::SGBT,
        }
    }
}

broadcast_core::impl_spec_display!(UncompressedYCbCrFinding);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_maps_through_its_fourcc() {
        for format in UncompressedYCbCrFormat::ALL {
            assert_eq!(
                UncompressedYCbCrFormat::from_fourcc(format.fourcc()),
                Some(format)
            );
            assert_eq!(format.name().as_bytes(), format.fourcc());
        }
        assert_eq!(UncompressedYCbCrFormat::from_fourcc(*b"yv12"), None);
        assert_eq!(UncompressedYCbCrFormat::from_fourcc(*b"I420"), None);
    }

    #[test]
    fn table_one_attributes() {
        assert_eq!(UncompressedYCbCrFormat::V408.depth(), 32);
        assert_eq!(UncompressedYCbCrFormat::V210.depth(), 24);
        assert_eq!(UncompressedYCbCrFormat::V210.horizontal_alignment(), 48);
        assert_eq!(UncompressedYCbCrFormat::TwoVuy.horizontal_alignment(), 2);
        assert_eq!(
            UncompressedYCbCrFormat::Yuv2.scheme(),
            YCbCrScheme::WideRange
        );
        assert_eq!(
            UncompressedYCbCrFormat::TwoVuy.scheme(),
            YCbCrScheme::VideoRange
        );
        assert!(UncompressedYCbCrFormat::V216.requires_significant_bits());
        assert!(!UncompressedYCbCrFormat::V210.requires_significant_bits());
    }
}
