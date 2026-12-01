//! QuickTime video sample description extensions — read and written.
//!
//! A QuickTime video sample description carries its display hints as atoms
//! after the fixed fields: `colr`, `fiel`, `pasp` and `clap` (typed in
//! [`crate::visual_ext`]), the gamma level `gama`, the significant-bits
//! extension `sgbt` of the `v216` entry, and `chrm`. [`VideoExtension`] is the
//! typed view of one such child; the entry keeps the child's bytes verbatim, so
//! the view never changes what is written.
//!
//! Sources (private):
//! - `gama`: QuickTime File Format, "Video sample description extensions",
//!   `private/specs-verified/apple/isobmff/qtff-2026-aperture-gmhd-wave-rawvideo.md`
//!   (a 32-bit fixed-point gamma level).
//! - `sgbt`: Apple TN2162, `private/specs-verified/apple/isobmff/tn2162-uncompressed-ycbcr.md`,
//!   "Packings" (`v216`: `significantBits`, an 8-bit integer in {10, 12, 14, 16}).
//! - `chrm`: de facto; no published definition. Checked against real files
//!   (Apple-authored `hvc1` movies) read by `MP4Box -diso` and `mp4dump`, as
//!   recorded in `private/specs-verified/de-facto/isobmff/undocumented-boxes-4258.md`
//!   section 8: a plain box holding one 16-bit value whose meaning is not
//!   known, so it is carried as an opaque number.

use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::OpaqueBox;
use crate::box_types::BOX_TYPE_SIZE;
use crate::error::{Error, Result};
use crate::visual_ext::{
    CleanApertureBox, ColourInformationBox, FieldHandlingBox, PixelAspectRatioBox,
};

/// Four-CC of the gamma level extension.
pub const GAMA: [u8; BOX_TYPE_SIZE] = *b"gama";
/// Four-CC of the `v216` significant-bits extension.
pub const SGBT: [u8; BOX_TYPE_SIZE] = *b"sgbt";
/// Four-CC of the `chrm` extension.
pub const CHRM: [u8; BOX_TYPE_SIZE] = *b"chrm";
/// Four-CC of the colour parameter extension.
pub const COLR: [u8; BOX_TYPE_SIZE] = *b"colr";
/// Four-CC of the field handling extension.
pub const FIEL: [u8; BOX_TYPE_SIZE] = *b"fiel";
/// Four-CC of the pixel aspect ratio extension.
pub const PASP: [u8; BOX_TYPE_SIZE] = *b"pasp";
/// Four-CC of the clean aperture extension.
pub const CLAP: [u8; BOX_TYPE_SIZE] = *b"clap";

/// Bytes of the `gama` value.
const GAMA_LEN: usize = core::mem::size_of::<u32>();
/// Bytes of the `sgbt` value.
const SGBT_LEN: usize = core::mem::size_of::<u8>();
/// Bytes of the `chrm` value.
const CHRM_LEN: usize = core::mem::size_of::<u16>();

/// The gamma level extension (`gama`): the gamma at which the image was
/// captured, a 16.16 fixed-point number.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GammaLevelBox {
    gamma: u32,
    trailing: Vec<u8>,
}

impl GammaLevelBox {
    /// A gamma level in 16.16 fixed point.
    #[must_use]
    pub const fn new(gamma: u32) -> Self {
        Self {
            gamma,
            trailing: Vec::new(),
        }
    }

    /// The gamma level, 16.16 fixed point.
    #[must_use]
    pub const fn gamma(&self) -> u32 {
        self.gamma
    }

    /// Bytes after the value, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for GammaLevelBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        need_in(body, GAMA_LEN, "gama body")?;
        Ok(Self {
            gamma: Reader::at(body, 0).u32("gama")?,
            trailing: body[GAMA_LEN..].to_vec(),
        })
    }
}

impl Serialize for GammaLevelBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        GAMA_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "GammaLevelBox")?;
        buf[..GAMA_LEN].copy_from_slice(&self.gamma.to_be_bytes());
        buf[GAMA_LEN..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

/// The significant-bits extension (`sgbt`) a `v216` entry requires: how many
/// of each component's 16 bits are significant.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SignificantBitsBox {
    significant_bits: u8,
    trailing: Vec<u8>,
}

impl SignificantBitsBox {
    /// A significant-bits count.
    #[must_use]
    pub const fn new(significant_bits: u8) -> Self {
        Self {
            significant_bits,
            trailing: Vec::new(),
        }
    }

    /// `significantBits`; TN2162 lists 10, 12, 14 and 16.
    #[must_use]
    pub const fn significant_bits(&self) -> u8 {
        self.significant_bits
    }

    /// Bytes after the value, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for SignificantBitsBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        need_in(body, SGBT_LEN, "sgbt body")?;
        Ok(Self {
            significant_bits: body[0],
            trailing: body[SGBT_LEN..].to_vec(),
        })
    }
}

impl Serialize for SignificantBitsBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        SGBT_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SignificantBitsBox")?;
        buf[0] = self.significant_bits;
        buf[SGBT_LEN..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

/// The `chrm` extension: one 16-bit value, carried as an opaque number
/// (de facto; no published definition gives its meaning).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ChromaBox {
    value: u16,
    trailing: Vec<u8>,
}

impl ChromaBox {
    /// A `chrm` holding `value`.
    #[must_use]
    pub const fn new(value: u16) -> Self {
        Self {
            value,
            trailing: Vec::new(),
        }
    }

    /// The 16-bit value, uninterpreted.
    #[must_use]
    pub const fn value(&self) -> u16 {
        self.value
    }

    /// Bytes after the value, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ChromaBox {
    type Error = Error;

    fn parse(body: &'a [u8]) -> Result<Self> {
        need_in(body, CHRM_LEN, "chrm body")?;
        Ok(Self {
            value: Reader::at(body, 0).u16("chrm")?,
            trailing: body[CHRM_LEN..].to_vec(),
        })
    }
}

impl Serialize for ChromaBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        CHRM_LEN + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ChromaBox")?;
        buf[..CHRM_LEN].copy_from_slice(&self.value.to_be_bytes());
        buf[CHRM_LEN..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

/// One video sample description extension, typed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum VideoExtension {
    /// `colr`.
    Colr(ColourInformationBox),
    /// `fiel`.
    Fiel(FieldHandlingBox),
    /// `pasp`.
    Pasp(PixelAspectRatioBox),
    /// `clap`.
    Clap(CleanApertureBox),
    /// `gama`.
    Gama(GammaLevelBox),
    /// `sgbt`.
    Sgbt(SignificantBitsBox),
    /// `chrm`.
    Chrm(ChromaBox),
}

impl VideoExtension {
    /// The typed form of `child`; `None` for a child that is not one of these
    /// extensions, an error for one that does not follow its syntax.
    pub fn from_child(child: &OpaqueBox) -> Option<Result<Self>> {
        let body = child.data.as_slice();
        Some(match child.box_type {
            COLR => ColourInformationBox::parse(body).map(Self::Colr),
            FIEL => FieldHandlingBox::parse(body).map(Self::Fiel),
            PASP => PixelAspectRatioBox::parse(body).map(Self::Pasp),
            CLAP => CleanApertureBox::parse(body).map(Self::Clap),
            GAMA => GammaLevelBox::parse(body).map(Self::Gama),
            SGBT => SignificantBitsBox::parse(body).map(Self::Sgbt),
            CHRM => ChromaBox::parse(body).map(Self::Chrm),
            _ => return None,
        })
    }

    /// The extension's box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Colr(_) => "colr",
            Self::Fiel(_) => "fiel",
            Self::Pasp(_) => "pasp",
            Self::Clap(_) => "clap",
            Self::Gama(_) => "gama",
            Self::Sgbt(_) => "sgbt",
            Self::Chrm(_) => "chrm",
        }
    }

    /// The extension's four-CC.
    #[must_use]
    pub const fn fourcc(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Colr(_) => COLR,
            Self::Fiel(_) => FIEL,
            Self::Pasp(_) => PASP,
            Self::Clap(_) => CLAP,
            Self::Gama(_) => GAMA,
            Self::Sgbt(_) => SGBT,
            Self::Chrm(_) => CHRM,
        }
    }

    /// The extension's body as it would be written.
    pub fn to_body(&self) -> Result<Vec<u8>> {
        match self {
            Self::Colr(b) => b.try_to_bytes(),
            Self::Fiel(b) => b.try_to_bytes(),
            Self::Pasp(b) => b.try_to_bytes(),
            Self::Clap(b) => b.try_to_bytes(),
            Self::Gama(b) => b.try_to_bytes(),
            Self::Sgbt(b) => b.try_to_bytes(),
            Self::Chrm(b) => b.try_to_bytes(),
        }
    }

    /// The extension as a child box, ready to add to an entry.
    pub fn to_child(&self) -> Result<OpaqueBox> {
        Ok(OpaqueBox::new(self.fourcc(), self.to_body()?))
    }
}

broadcast_core::impl_spec_display!(VideoExtension);

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn gama_reads_the_fixed_point_value_and_round_trips() {
        // `MP4Box -diso` on `ffmpeg ... -movflags +write_gama -mov_gamma 2.2`:
        // `<GamaInfoBox Size="12" Type="gama" ... gama="144179">`.
        let body = 144_179u32.to_be_bytes();
        let gama = GammaLevelBox::parse(&body).unwrap();
        assert_eq!(gama.gamma(), 144_179);
        assert_eq!(gama.try_to_bytes().unwrap(), body);
        assert!(GammaLevelBox::parse(&body[..3]).is_err());
    }

    #[test]
    fn sgbt_and_chrm_round_trip_with_trailing_bytes() {
        // Constructed from the TN2162 transcription (`sgbt`) and the de facto
        // `chrm` note: no installed tool writes either.
        let sgbt = SignificantBitsBox::parse(&[10, 0xAA]).unwrap();
        assert_eq!(sgbt.significant_bits(), 10);
        assert_eq!(sgbt.trailing(), &[0xAA]);
        assert_eq!(sgbt.try_to_bytes().unwrap(), vec![10, 0xAA]);
        assert!(SignificantBitsBox::parse(&[]).is_err());
        let chrm = ChromaBox::parse(&[0x00, 0x00]).unwrap();
        assert_eq!(chrm.value(), 0);
        assert_eq!(ChromaBox::new(0x0102).try_to_bytes().unwrap(), vec![1, 2]);
        assert!(ChromaBox::parse(&[0]).is_err());
    }

    #[test]
    fn a_child_maps_to_its_extension_and_back() {
        let child = OpaqueBox::new(SGBT, vec![12]);
        let ext = VideoExtension::from_child(&child).unwrap().unwrap();
        assert!(matches!(&ext, VideoExtension::Sgbt(b) if b.significant_bits() == 12));
        assert_eq!(ext.to_child().unwrap(), child);
        assert!(VideoExtension::from_child(&OpaqueBox::new(*b"btrt", vec![0; 12])).is_none());
        assert!(
            VideoExtension::from_child(&OpaqueBox::new(GAMA, vec![0; 2]))
                .unwrap()
                .is_err()
        );
    }
}
