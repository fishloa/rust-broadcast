//! CMAF brands — ISO/IEC 23000-19:2024 (third edition, 2024-02).
//!
//! [`CmafBrandKind`] is the role 23000-19 gives each of its brands: the
//! structural track-format brands (7.6, 7.7), the addressable-media-object
//! brands a `styp` carries (7.3.3, Table 7.1), and the media-profile and
//! supplemental-data brands of Annexes A, B and H to O.
//! [`CmafBrands`] is the typed view of one `ftyp` or `styp` brand set and the
//! brand-level requirements it can check ([`CmafBrandFinding`]); a finding is
//! reported, never a refusal to read.
//!
//! The text of the published edition is not held (only the publisher's preview: cover, table of contents,
//! `private/specs/publisher-previews/iso_iec_23000-19_2024_ed3_preview.pdf`, whose clause numbering agrees with
//! the clauses cited below for 7.2 to 7.7). The brand roles were read from the held committee draft of the fourth
//! edition (2026-07-17), which is not a published text. Each brand and its meaning is cross-checked
//! against the MP4 registry (`private/specs-verified/mpeg/isobmff/mp4ra/brands.csv`),
//! which lists every one with the same role; the `cmfc` and `cmf2` structural
//! brands also against files GPAC writes in its CMAF modes. The `cmf1` brand
//! the draft adds is in neither and is not typed.
//!
//! Source (draft, see above): `private/specs/mp4-registered/cmaf/WG03N1847_26516_CD_Ed.4-CMAF.txt`
//! (7.2, Table 7.1, Annexes A, B, H, I, J, K, L, M, N, O).

use alloc::vec::Vec;

use crate::box_types::BOX_TYPE_SIZE;
use crate::registered::Brand;

/// The role ISO/IEC 23000-19 gives one of its brands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CmafBrandKind {
    /// A structural CMAF brand (`cmfc`, `cmf2`; 7.6, 7.7): the track format,
    /// in a `ftyp` or a `styp`.
    Structural,
    /// The CMAF segment brand `cmfs` (7.3.3).
    Segment,
    /// The CMAF chunk brand `cmfl` (7.3.3).
    Chunk,
    /// The CMAF fragment brand `cmff` (7.3.3).
    Fragment,
    /// The CMAF random access chunk brand `cmfr` (7.3.3).
    RandomAccessChunk,
    /// A video CMAF media profile (Annexes A.2, B, H, M, N, O).
    VideoMediaProfile,
    /// An audio CMAF media profile (Annexes A.3, I, J, K).
    AudioMediaProfile,
    /// A subtitle CMAF media profile (Annexes A.4, L).
    SubtitleMediaProfile,
    /// CMAF supplemental data carried in a video track (A.5).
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

    /// Whether the brand identifies an addressable media object and so
    /// belongs in a `styp` only (Table 7.1).
    #[must_use]
    pub const fn is_segment_type_only(self) -> bool {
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
    /// The role ISO/IEC 23000-19 gives this brand, or `None` for a brand it
    /// does not define.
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

/// A brand-level CMAF requirement a brand set does not meet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CmafBrandFinding {
    /// An addressable-media-object brand (`cmfs`, `cmfl`, `cmff`, `cmfr`) is
    /// listed in a `ftyp`; Table 7.1 places it in a `styp` only.
    SegmentBrandInFileType(Brand),
    /// A structural CMAF brand is the major brand with a non-zero
    /// `minor_version` (7.2).
    StructuralMajorBrandMinorVersion(u32),
}

impl CmafBrandFinding {
    /// The spec token.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::SegmentBrandInFileType(_) => "segment-brand-in-file-type",
            Self::StructuralMajorBrandMinorVersion(_) => "structural-major-brand-minor-version",
        }
    }
}

broadcast_core::impl_spec_display!(CmafBrandFinding);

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

    /// The brand-level findings.
    #[must_use]
    pub fn findings(&self) -> Vec<CmafBrandFinding> {
        let mut findings = Vec::new();
        if self.box_kind == BrandBoxKind::FileType {
            for (brand, kind) in self.cmaf_brands() {
                if kind.is_segment_type_only() {
                    findings.push(CmafBrandFinding::SegmentBrandInFileType(brand));
                }
            }
        }
        if self.major_brand().cmaf_kind() == Some(CmafBrandKind::Structural)
            && self.minor_version != 0
        {
            findings.push(CmafBrandFinding::StructuralMajorBrandMinorVersion(
                self.minor_version,
            ));
        }
        findings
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

    #[test]
    fn a_segment_brand_in_a_file_type_box_is_a_finding_not_in_a_segment_type_box() {
        let brands = alloc::vec![*b"iso6", *b"cmfs", *b"cmfc"];
        let ftyp = CmafBrands::new(BrandBoxKind::FileType, *b"iso6", 0, brands.clone());
        assert_eq!(
            ftyp.findings(),
            alloc::vec![CmafBrandFinding::SegmentBrandInFileType(Brand::Cmfs)]
        );
        let styp = CmafBrands::new(BrandBoxKind::SegmentType, *b"cmfs", 0, brands);
        assert!(styp.findings().is_empty());
    }

    #[test]
    fn a_finding_reports_as_damage_under_its_name() {
        let damage = CmafBrandFinding::SegmentBrandInFileType(Brand::Cmfl).to_damage();
        assert_eq!(damage.what(), "segment-brand-in-file-type");
        assert_eq!(damage.fourcc(), Some(*b"ftyp"));
        let damage = CmafBrandFinding::StructuralMajorBrandMinorVersion(2).to_damage();
        assert_eq!(damage.what(), "structural-major-brand-minor-version");
        assert_eq!(damage.fourcc(), None);
    }

    #[test]
    fn a_structural_major_brand_needs_minor_version_zero() {
        let set = CmafBrands::new(BrandBoxKind::FileType, *b"cmf2", 1, alloc::vec![*b"cmf2"]);
        assert_eq!(
            set.findings(),
            alloc::vec![CmafBrandFinding::StructuralMajorBrandMinorVersion(1)]
        );
        let set = CmafBrands::new(BrandBoxKind::FileType, *b"iso6", 1, alloc::vec![*b"cmf2"]);
        assert!(set.findings().is_empty());
    }
}
