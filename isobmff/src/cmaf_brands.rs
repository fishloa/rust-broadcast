//! CMAF brands: the roles of the brands the MP4 registration authority lists as CMAF's.
//!
//! [`CmafBrandKind`] is the role a CMAF brand has: a structural track-format brand (`cmfc`, `cmf2`),
//! an addressable-media-object brand (`cmfs`, `cmfl`, `cmff`, `cmfr`), a media-profile brand (video, audio,
//! subtitle) or a supplemental-data brand. [`CmafBrands`] is the typed view of one `ftyp` or `styp` brand set.
//!
//! Grounding. The text of ISO/IEC 23000-19 is not held beyond its publisher's previews, so nothing here is
//! read from it. A brand's code and meaning are the MP4RA brand table's
//! (`private/specs-verified/mpeg/isobmff/mp4ra/brands.csv`); CTA-5001-E, the free WAVE content specification
//! (`private/specs/cta-5001-e_wave_content_spec.pdf`, Tables 1 to 3 and clause 4.2.2), names `cmfc`, `cfhd`,
//! `chdf`, `chh1`, `cud1`, `chd1`, `clg1`, `cvvc`, `caac`, `caaa`, `camc`, `cmhs`, `casu`, `im1t`, `im1i`, `im2t`,
//! `im2i` and `ccea` with the role given here; the held previews of Amd 1:2021 (Table B.2, B.7) name `cud9`,
//! `cud2`, `chd2`, `clg2` and `cint`. The per-brand sources and the evidence for every CMAF rule are the table in
//! `private/specs-verified/de-facto/isobmff/cmaf.md`. No brand carries a constraint here: where a brand is placed
//! (a `ftyp` or a `styp`), and which `minor_version` it carries, is not stated by a held document and no CMAF
//! writer tested writes the shapes a check would need, so none is checked.

use alloc::vec::Vec;

use crate::box_types::BOX_TYPE_SIZE;
use crate::registered::Brand;

/// The role of one CMAF brand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CmafBrandKind {
    /// A structural CMAF brand (`cmfc`, `cmf2`): the track format.
    Structural,
    /// The CMAF segment brand `cmfs`.
    Segment,
    /// The CMAF chunk brand `cmfl`.
    Chunk,
    /// The CMAF fragment brand `cmff`.
    Fragment,
    /// The CMAF random access chunk brand `cmfr`.
    RandomAccessChunk,
    /// A video CMAF media profile.
    VideoMediaProfile,
    /// An audio CMAF media profile.
    AudioMediaProfile,
    /// A subtitle CMAF media profile.
    SubtitleMediaProfile,
    /// CMAF supplemental data carried in a video track.
    SupplementalData,
}

impl CmafBrandKind {
    /// The spec token.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Structural => "structural",
            Self::Segment => "segment",
            Self::Chunk => "chunk",
            Self::Fragment => "fragment",
            Self::RandomAccessChunk => "random-access-chunk",
            Self::VideoMediaProfile => "video-media-profile",
            Self::AudioMediaProfile => "audio-media-profile",
            Self::SubtitleMediaProfile => "subtitle-media-profile",
            Self::SupplementalData => "supplemental-data",
        }
    }

    /// Whether the brand names an addressable media object (a segment, a
    /// chunk, a fragment or a random access chunk).
    #[must_use]
    pub const fn identifies_addressable_media_object(self) -> bool {
        matches!(
            self,
            Self::Segment | Self::Chunk | Self::Fragment | Self::RandomAccessChunk
        )
    }

    /// Whether the brand is a media profile, of any media type.
    #[must_use]
    pub const fn is_media_profile(self) -> bool {
        matches!(
            self,
            Self::VideoMediaProfile | Self::AudioMediaProfile | Self::SubtitleMediaProfile
        )
    }
}

broadcast_core::impl_spec_display!(CmafBrandKind);

impl Brand {
    /// The role of this brand, or `None` for a brand the MP4RA table does not
    /// list as a CMAF brand.
    #[must_use]
    pub const fn cmaf_kind(self) -> Option<CmafBrandKind> {
        use CmafBrandKind as K;
        Some(match self {
            Self::Cmfc | Self::Cmf2 => K::Structural,
            Self::Cmfs => K::Segment,
            Self::Cmfl => K::Chunk,
            Self::Cmff => K::Fragment,
            Self::Cmfr => K::RandomAccessChunk,
            Self::Cfsd
            | Self::Cfhd
            | Self::Chdf
            | Self::Chhd
            | Self::Chh1
            | Self::Cud8
            | Self::Cud1
            | Self::Chd1
            | Self::Clg1
            | Self::Cud9
            | Self::Cud2
            | Self::Chd2
            | Self::Clg2
            | Self::Cint
            | Self::Csh1
            | Self::Cvvc
            | Self::Cvvm
            | Self::Cevb
            | Self::Cevm
            | Self::Clv1 => K::VideoMediaProfile,
            Self::Caac
            | Self::Caaa
            | Self::Camc
            | Self::Cama
            | Self::Cmhs
            | Self::Cmhm
            | Self::Cmh1
            | Self::Cmh2
            | Self::Casu => K::AudioMediaProfile,
            Self::Cwvt | Self::Im1t | Self::Im1i | Self::Im2t | Self::Im2i => {
                K::SubtitleMediaProfile
            }
            Self::Ccea => K::SupplementalData,
            _ => return None,
        })
    }
}

/// Which brand box a [`CmafBrands`] was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum BrandBoxKind {
    /// A `ftyp`: a CMAF header.
    FileType,
    /// A `styp`: an addressable media object.
    SegmentType,
}

impl BrandBoxKind {
    /// The box four-CC.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::FileType => "ftyp",
            Self::SegmentType => "styp",
        }
    }
}

broadcast_core::impl_spec_display!(BrandBoxKind);

/// A `ftyp` or `styp` brand set, read for its CMAF brands.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CmafBrands {
    box_kind: BrandBoxKind,
    major_brand: [u8; BOX_TYPE_SIZE],
    minor_version: u32,
    compatible_brands: Vec<[u8; BOX_TYPE_SIZE]>,
}

impl CmafBrands {
    /// The brand set of one brand box.
    #[must_use]
    pub fn new(
        box_kind: BrandBoxKind,
        major_brand: [u8; BOX_TYPE_SIZE],
        minor_version: u32,
        compatible_brands: Vec<[u8; BOX_TYPE_SIZE]>,
    ) -> Self {
        Self {
            box_kind,
            major_brand,
            minor_version,
            compatible_brands,
        }
    }

    /// The brand set of a parsed `ftyp`.
    #[must_use]
    pub fn from_file_type(ftyp: &crate::segments::FileTypeBox) -> Self {
        Self::new(
            BrandBoxKind::FileType,
            ftyp.major_brand,
            ftyp.minor_version,
            ftyp.compatible_brands.clone(),
        )
    }

    /// The brand set of a parsed `styp`.
    #[must_use]
    pub fn from_segment_type(styp: &crate::segments::SegmentTypeBox) -> Self {
        Self::new(
            BrandBoxKind::SegmentType,
            styp.major_brand,
            styp.minor_version,
            styp.compatible_brands.clone(),
        )
    }

    /// The box the set was read from.
    #[must_use]
    pub const fn box_kind(&self) -> BrandBoxKind {
        self.box_kind
    }

    /// `major_brand`.
    #[must_use]
    pub const fn major_brand(&self) -> Brand {
        Brand::from_fourcc(self.major_brand)
    }

    /// `minor_version`.
    #[must_use]
    pub const fn minor_version(&self) -> u32 {
        self.minor_version
    }

    /// The major brand, then every compatible brand, typed.
    pub fn brands(&self) -> impl Iterator<Item = Brand> + '_ {
        core::iter::once(self.major_brand)
            .chain(self.compatible_brands.iter().copied())
            .map(Brand::from_fourcc)
    }

    /// Whether `brand` is the major or a compatible brand.
    #[must_use]
    pub fn has(&self, brand: Brand) -> bool {
        self.brands().any(|declared| declared == brand)
    }

    /// The CMAF brands declared, with their roles, first occurrence only.
    #[must_use]
    pub fn cmaf_brands(&self) -> Vec<(Brand, CmafBrandKind)> {
        let mut out: Vec<(Brand, CmafBrandKind)> = Vec::new();
        for brand in self.brands() {
            if let Some(kind) = brand.cmaf_kind()
                && !out.iter().any(|(seen, _)| *seen == brand)
            {
                out.push((brand, kind));
            }
        }
        out
    }

    /// Whether any CMAF brand of `kind` is declared.
    #[must_use]
    pub fn declares(&self, kind: CmafBrandKind) -> bool {
        self.brands().any(|brand| brand.cmaf_kind() == Some(kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cmaf_brand_has_one_role() {
        let structural = [*b"cmfc", *b"cmf2"];
        for code in structural {
            assert_eq!(
                Brand::from_fourcc(code).cmaf_kind(),
                Some(CmafBrandKind::Structural)
            );
        }
        assert_eq!(
            Brand::from_fourcc(*b"cmfr").cmaf_kind(),
            Some(CmafBrandKind::RandomAccessChunk)
        );
        assert_eq!(
            Brand::from_fourcc(*b"ccea").cmaf_kind(),
            Some(CmafBrandKind::SupplementalData)
        );
        assert_eq!(Brand::from_fourcc(*b"cmf1").cmaf_kind(), None);
        assert_eq!(Brand::from_fourcc(*b"iso6").cmaf_kind(), None);
    }
}
