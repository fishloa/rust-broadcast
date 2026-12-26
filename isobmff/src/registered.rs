//! Registered four-character identifier enums.
//!
//! `isobmff` types every box, sample entry and property a held specification
//! defines. This module types the *identifier* codes those structures carry as
//! values: brands, handler types, sample-grouping types, track-reference types,
//! track-grouping types, track-selection attributes, metadata key namespaces and
//! restricted scheme types. Each maps a registered four-CC to a named variant and
//! back, so [`crate::coverage`]'s per-table rows can prove their code instead of
//! matching an untyped byte string.
//!
//! The lists are the codes whose defining document is held (ISO/IEC 14496-12:2026,
//! ISO/IEC 14496-15:2017, ISO/IEC 23008-12:2025, ISO/IEC 23009-1:2026,
//! ETSI TS 126 244, QuickTime File Format, AVIF v1.2.0 and the AV1 ISOBMFF
//! binding), plus the CMAF brands, whose code and meaning the MP4 registration authority's brand table lists
//! and whose roles CTA-5001-E (the WAVE content specification, published free by the Consumer Technology
//! Association) and the held ISO/IEC 23000-19 previews confirm in part; [`crate::cmaf_brands`] types their roles
//! and says per brand which document names it. The text of ISO/IEC 23000-19 itself is not held beyond its publisher's previews.
//! The MIAF brand variants name codes the MP4 registration authority's brand table lists under MIAF
//! (`private/specs-verified/de-facto/isobmff/miaf-v3c-identifiers.md`); `miaf`, `MiPr` and `MiHB` are also
//! carried by real Apple-authored files. The V3C identifiers (`v3nt`, the `v3ct`/`v3va`/`v3vg`/`v3vo` track
//! references, `vvvc`, and the `eply`/`swpc` entity groups in `item`) name codes the MP4RA tables list under
//! V3C-SYS; no tool or file in the tree carries them. The ISO/IEC 23000-22 and 23090-10 texts are not held
//! (publisher previews only), and no clause text is claimed. A code from a document that is not held stays
//! [`Other`](Brand::Other) and is pinned untyped by the coverage test. Image brands keep their own typed
//! view in [`crate::image_brands::ImageBrand`]; this enum names the brands that
//! view does not.
//!
//! Registration source: `private/specs-verified/mpeg/isobmff/mp4ra/`.
//!
//! The 3GPP VR/DASH/TV, OMA DRM PDCF, SL-HDR, DTS CMAF, ATSC A/345, AOM ID3-in-CMAF, CTA-5001-E,
//! T/AI 109.7 and IAMF brands and the `cdtg`/`shsc` track references cite their clauses in
//! `private/specs-verified/<family>/isobmff/mp4ra-identifiers-2026-12-08.md`.

use crate::box_types::BOX_TYPE_SIZE;

/// [`Brand`], [`HandlerType`], [`SampleGroupType`], [`TrackReferenceType`],
/// [`TrackGroupType`], [`TrackSelectionType`], [`KeyNamespace`] and
/// [`RestrictedSchemeType`] share one code-to-variant shape: a registered
/// four-CC, a named variant for every code a held document defines, and an
/// `Other` catch-all that round-trips a code outside that set.
macro_rules! registered_code_enum {
    (
        $(#[$meta:meta])*
        $ty:ident {
            $( $variant:ident => $code:literal, $label:literal, $doc:literal; )*
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize))]
        #[non_exhaustive]
        pub enum $ty {
            $(
                #[doc = $doc]
                $variant,
            )*
            /// A registered or private code a held document does not define.
            Other([u8; BOX_TYPE_SIZE]),
        }

        impl Default for $ty {
            fn default() -> Self {
                Self::Other([0; BOX_TYPE_SIZE])
            }
        }

        impl $ty {
            /// The code a four-CC names.
            #[must_use]
            pub const fn from_fourcc(code: [u8; BOX_TYPE_SIZE]) -> Self {
                match &code {
                    $( $code => Self::$variant, )*
                    _ => Self::Other(code),
                }
            }

            /// The four-CC this value names.
            #[must_use]
            pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
                match self {
                    $( Self::$variant => *$code, )*
                    Self::Other(code) => code,
                }
            }

            /// The code a big-endian `unsigned int(32)` field names.
            #[must_use]
            pub const fn from_code(code: u32) -> Self {
                Self::from_fourcc(code.to_be_bytes())
            }

            /// The four-CC as the `unsigned int(32)` a box field carries.
            #[must_use]
            pub const fn code(self) -> u32 {
                u32::from_be_bytes(self.fourcc())
            }

            /// The spec token, per the #204 label convention.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $( Self::$variant => $label, )*
                    Self::Other(_) => "other",
                }
            }
        }

        impl core::fmt::Display for $ty {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                match self {
                    Self::Other(code) => write!(
                        f,
                        "{}(0x{:02X}{:02X}{:02X}{:02X})",
                        self.name(),
                        code[0],
                        code[1],
                        code[core::mem::size_of::<u16>()],
                        code[core::mem::size_of::<u32>() - 1]
                    ),
                    other => f.write_str(other.name()),
                }
            }
        }
    };
}

registered_code_enum! {
    /// A registered file brand: a four-CC `ftyp`/`styp` major or compatible brand.
    Brand {
        V3nt => b"v3nt", "v3nt", "V3C non-timed data brand (MP4RA, V3C-SYS)";
        B3g2a => b"3g2a", "3g2a", "3GPP2 release 0 file brand (3GPP2 C.S0050-B, Brand)";
        Avc1 => b"avc1", "avc1", "AVC image brand (ISO/IEC 14496-12:2026)";
        Comp => b"comp", "comp", "Composition brand (ISO/IEC 14496-12:2026)";
        Iso2 => b"iso2", "iso2", "2004 edition brand (ISO/IEC 14496-12:2026)";
        Iso3 => b"iso3", "iso3", "2005 edition brand (ISO/IEC 14496-12:2026)";
        Iso4 => b"iso4", "iso4", "2009 edition brand (ISO/IEC 14496-12:2026)";
        Iso5 => b"iso5", "iso5", "2012 edition brand (ISO/IEC 14496-12:2026)";
        Iso6 => b"iso6", "iso6", "2016 edition brand (ISO/IEC 14496-12:2026)";
        Iso7 => b"iso7", "iso7", "2019 edition brand (ISO/IEC 14496-12:2026)";
        Iso9 => b"iso9", "iso9", "2022 edition brand (ISO/IEC 14496-12:2026)";
        Isoa => b"isoa", "isoa", "Amendment brand (ISO/IEC 14496-12:2026)";
        Isob => b"isob", "isob", "Amendment brand (ISO/IEC 14496-12:2026)";
        Isoc => b"isoc", "isoc", "Amendment brand (ISO/IEC 14496-12:2026)";
        Isod => b"isod", "isod", "Amendment brand (ISO/IEC 14496-12:2026)";
        Isom => b"isom", "isom", "ISO base media file format brand (ISO/IEC 14496-12:2026)";
        Mp71 => b"mp71", "mp71", "MPEG-7 brand (ISO/IEC 14496-12:2026)";
        Relo => b"relo", "relo", "Relocatable brand (ISO/IEC 14496-12:2026)";
        Saie => b"saie", "saie", "Fragment signature brand (ISO/IEC 14496-12:2026)";
        Dash => b"dash", "dash", "DASH brand (ISO/IEC 23009-1:2026)";
        Dsms => b"dsms", "dsms", "DASH self-initialising media segment brand (ISO/IEC 23009-1:2026)";
        Dums => b"dums", "dums", "DASH segment sequence indicator brand (ISO/IEC 23009-1:2026)";
        Emsg => b"emsg", "emsg", "Event message brand (ISO/IEC 23009-1:2026)";
        Lmsg => b"lmsg", "lmsg", "DASH last media segment brand (ISO/IEC 23009-1:2026)";
        Miss => b"miss", "miss", "DASH missing content segment brand (ISO/IEC 23009-1:2026)";
        Msdh => b"msdh", "msdh", "DASH general media segment brand (ISO/IEC 23009-1:2026)";
        Msix => b"msix", "msix", "DASH indexed media segment brand (ISO/IEC 23009-1:2026)";
        Risx => b"risx", "risx", "DASH indexed subsegment brand (ISO/IEC 23009-1:2026)";
        Sims => b"sims", "sims", "DASH sub-indexed media segment brand (ISO/IEC 23009-1:2026)";
        Sisx => b"sisx", "sisx", "DASH subsegment index brand (ISO/IEC 23009-1:2026)";
        Ssss => b"ssss", "ssss", "DASH subsegment index segment brand (ISO/IEC 23009-1:2026)";
        Avci => b"avci", "avci", "AVC image brand (ISO/IEC 23008-12:2025)";
        Avcs => b"avcs", "avcs", "AVC image sequence brand (ISO/IEC 23008-12:2025)";
        Evbi => b"evbi", "evbi", "EVC image brand (ISO/IEC 23008-12:2025)";
        Evbs => b"evbs", "evbs", "EVC image sequence brand (ISO/IEC 23008-12:2025)";
        Evmi => b"evmi", "evmi", "EVC image brand (ISO/IEC 23008-12:2025)";
        Evms => b"evms", "evms", "EVC image sequence brand (ISO/IEC 23008-12:2025)";
        Hevc => b"hevc", "hevc", "HEVC image sequence brand (ISO/IEC 23008-12:2025)";
        Hevm => b"hevm", "hevm", "HEVC image sequence brand (ISO/IEC 23008-12:2025)";
        Hevs => b"hevs", "hevs", "HEVC image sequence brand (ISO/IEC 23008-12:2025)";
        Hevx => b"hevx", "hevx", "HEVC image sequence brand (ISO/IEC 23008-12:2025)";
        Jpeg => b"jpeg", "jpeg", "JPEG image brand (ISO/IEC 23008-12:2025)";
        J2ki => b"j2ki", "j2ki", "JPEG 2000 image brand (ITU-T T.815 6.5)";
        J2is => b"j2is", "j2is", "JPEG 2000 image sequence brand (ITU-T T.815 7.6)";
        Jpgs => b"jpgs", "jpgs", "JPEG image sequence brand (ISO/IEC 23008-12:2025)";
        Vvic => b"vvic", "vvic", "VVC image brand (ISO/IEC 23008-12:2025)";
        Vvis => b"vvis", "vvis", "VVC image sequence brand (ISO/IEC 23008-12:2025)";
        MA1A => b"MA1A", "MA1A", "AVIF Advanced Profile brand (AVIF v1.2.0)";
        MA1B => b"MA1B", "MA1B", "AVIF Baseline Profile brand (AVIF v1.2.0)";
        Miaf => b"miaf", "miaf", "MIAF brand (MP4RA, MIAF)";
        MiPr => b"MiPr", "MiPr", "MIAF progressive brand (MP4RA, MIAF)";
        MiAn => b"MiAn", "MiAn", "MIAF animation brand (MP4RA, MIAF)";
        MiBu => b"MiBu", "MiBu", "MIAF burst capture brand (MP4RA, MIAF)";
        MiAC => b"MiAC", "MiAC", "MIAF fragmented alpha video brand (MP4RA, MIAF)";
        MiCm => b"MiCm", "MiCm", "MIAF CMAF compatibility brand (MP4RA, MIAF)";
        MiHB => b"MiHB", "MiHB", "MIAF HEVC Basic profile brand (MP4RA, MIAF; real files)";
        MiHA => b"MiHA", "MiHA", "MIAF HEVC Advanced profile brand (MP4RA, MIAF)";
        MiHE => b"MiHE", "MiHE", "MIAF HEVC Extended profile brand (MP4RA, MIAF)";
        MiAB => b"MiAB", "MiAB", "MIAF AVC Basic profile brand (MP4RA, MIAF)";
        Cmfc => b"cmfc", "cmfc", "CMAF structural brand (MP4RA; CTA-5001-E 4.2.2 names it as the CMAF Track constraints brand)";
        Cmf2 => b"cmf2", "cmf2", "CMAF structural brand (MP4RA)";
        Cmfs => b"cmfs", "cmfs", "CMAF segment brand (MP4RA)";
        Cmfl => b"cmfl", "cmfl", "CMAF chunk brand (MP4RA)";
        Cmff => b"cmff", "cmff", "CMAF fragment brand (MP4RA)";
        Cmfr => b"cmfr", "cmfr", "CMAF random access chunk brand (MP4RA)";
        Cfsd => b"cfsd", "cfsd", "AVC SD CMAF media profile brand (MP4RA; CTA-5001-E note 15)";
        Cfhd => b"cfhd", "cfhd", "AVC HD CMAF media profile brand (CTA-5001-E Table 1)";
        Chdf => b"chdf", "chdf", "AVC HDHF CMAF media profile brand (CTA-5001-E Table 1)";
        Caac => b"caac", "caac", "AAC core CMAF media profile brand (CTA-5001-E Table 2)";
        Caaa => b"caaa", "caaa", "AAC adaptive CMAF media profile brand (CTA-5001-E Table 2)";
        Cwvt => b"cwvt", "cwvt", "WebVTT CMAF media profile brand (MP4RA)";
        Im1t => b"im1t", "im1t", "TTML IMSC1 text CMAF media profile brand (CTA-5001-E Table 3)";
        Im1i => b"im1i", "im1i", "TTML IMSC1 image CMAF media profile brand (CTA-5001-E Table 3)";
        Im2t => b"im2t", "im2t", "TTML IMSC1.1 text CMAF media profile brand (CTA-5001-E Table 3)";
        Im2i => b"im2i", "im2i", "TTML IMSC1.1 image CMAF media profile brand (CTA-5001-E Table 3)";
        Ccea => b"ccea", "ccea", "CTA-608/708 captions CMAF supplemental data brand (MP4RA; CTA-5001-E 4.2.2)";
        Chhd => b"chhd", "chhd", "HEVC HHD8 CMAF media profile brand (MP4RA)";
        Chh1 => b"chh1", "chh1", "HEVC HHD10 CMAF media profile brand (CTA-5001-E Table 1)";
        Cud8 => b"cud8", "cud8", "HEVC UHD8 CMAF media profile brand (MP4RA)";
        Cud1 => b"cud1", "cud1", "HEVC UHD10 CMAF media profile brand (CTA-5001-E Table 1)";
        Chd1 => b"chd1", "chd1", "HEVC HDR10 CMAF media profile brand (CTA-5001-E Table 1)";
        Clg1 => b"clg1", "clg1", "HEVC HLG10 CMAF media profile brand (CTA-5001-E Table 1)";
        Cud9 => b"cud9", "cud9", "HEVC UHD8 high frame rate CMAF media profile brand (ISO/IEC 23000-19:2020/Amd 1:2021 Table B.2)";
        Cud2 => b"cud2", "cud2", "HEVC UHD10 high frame rate CMAF media profile brand (ISO/IEC 23000-19:2020/Amd 1:2021 Table B.2)";
        Chd2 => b"chd2", "chd2", "HEVC HDR10 high frame rate CMAF media profile brand (ISO/IEC 23000-19:2020/Amd 1:2021 Table B.2)";
        Clg2 => b"clg2", "clg2", "HEVC HLG10 high frame rate CMAF media profile brand (ISO/IEC 23000-19:2020/Amd 1:2021 Table B.2)";
        Cint => b"cint", "cint", "HEVC interlaced INT10 CMAF media profile brand (ISO/IEC 23000-19:2020/Amd 1:2021 B.7)";
        Csh1 => b"csh1", "csh1", "Scalable HEVC CMAF media profile brand (MP4RA)";
        Camc => b"camc", "camc", "AAC multichannel CMAF media profile brand (CTA-5001-E Table 2)";
        Cama => b"cama", "cama", "AAC multichannel adaptive CMAF media profile brand (MP4RA)";
        Cmhs => b"cmhs", "cmhs", "MPEG-H 3D audio LC single-stream CMAF media profile brand (CTA-5001-E Table 2)";
        Cmhm => b"cmhm", "cmhm", "MPEG-H 3D audio LC multi-stream CMAF media profile brand (MP4RA)";
        Cmh1 => b"cmh1", "cmh1", "MPEG-H 3D audio BL single-stream CMAF media profile brand (MP4RA)";
        Cmh2 => b"cmh2", "cmh2", "MPEG-H 3D audio BL multi-stream CMAF media profile brand (MP4RA)";
        Casu => b"casu", "casu", "MPEG-D USAC stereo CMAF media profile brand (CTA-5001-E Table 2)";
        Cvvc => b"cvvc", "cvvc", "Baseline VVC CMAF media profile brand (CTA-5001-E Table 1)";
        Cvvm => b"cvvm", "cvvm", "Multilayer VVC CMAF media profile brand (MP4RA)";
        Cevb => b"cevb", "cevb", "EVC Baseline CMAF media profile brand (MP4RA)";
        Cevm => b"cevm", "cevm", "EVC Main CMAF media profile brand (MP4RA)";
        Clv1 => b"clv1", "clv1", "LCEVC Main CMAF media profile brand (MP4RA; ISO/IEC 23000-19:2024/Amd 1:2024 Annex O names the `lvc1` sample entry)";
        B3gvr => b"3gvr", "3gvr", "3GPP VR file brand (3GPP TS 26.118 clause 8.2)";
        B3vra => b"3vra", "3vra", "3GPP VR advanced video media profile brand (3GPP TS 26.118 clause 5.2.4.2)";
        B3vrb => b"3vrb", "3vrb", "3GPP VR basic video media profile brand (3GPP TS 26.118 clause 5.2.2.2)";
        B3vrm => b"3vrm", "3vrm", "3GPP VR main video media profile brand (3GPP TS 26.118 clause 5.2.3.2)";
        B3gmA => b"3gmA", "3gmA", "3GP-DASH media segment brand (3GPP TS 26.247 clause 9.2.3.4)";
        B3gtv => b"3gtv", "3gtv", "3GP TV file format brand (3GPP TS 26.116 clause 5.1.2)";
        Opf2 => b"opf2", "opf2", "OMA DRM PDCF brand (OMA DRM Content Format V2.1 clause 7.1.1)";
        Slh1 => b"slh1", "slh1", "SL-HDR1 reconstruction metadata brand (ETSI TS 103 433-1 Annex H)";
        Slh2 => b"slh2", "slh2", "SL-HDR2 reconstruction metadata brand (ETSI TS 103 433-1 Annex H)";
        Slh3 => b"slh3", "slh3", "SL-HDR3 reconstruction metadata brand (ETSI TS 103 433-1 Annex H)";
        Dts1 => b"dts1", "dts1", "DTS-HD CMAF media profile brand (ETSI TS 102 114 Annex H.1.7)";
        Dts2 => b"dts2", "dts2", "DTS-UHD Profile 2 CMAF media profile brand (ETSI TS 103 491 Annex E.2.7)";
        Dts3 => b"dts3", "dts3", "DTS-UHD Profile 3 CMAF media profile brand (ETSI TS 103 491 Annex E.2.7)";
        Cafr => b"cafr", "cafr", "Full Range Constrained Baseline VVC CMAF media profile brand (ATSC A/345 Table 5.1, clause 5.1.2)";
        Aid3 => b"aid3", "aid3", "ID3 timed metadata in CMAF brand (AOM ID3-in-CMAF clause 2.3)";
        Cdm1 => b"cdm1", "cdm1", "WAVE CDM1 HDR10 video CMAF media profile brand (CTA-5001-E Table 1)";
        Cdm4 => b"cdm4", "cdm4", "WAVE CDM4 HDR10 video CMAF media profile brand (CTA-5001-E Table 1)";
        Ca3a => b"ca3a", "ca3a", "AVS3 audio CMAF track brand (T/AI 109.7 clause 6.1.1)";
        Iamf => b"iamf", "iamf", "IAMF ISOBMFF encapsulation brand (IAMF v2.0.0, ISO-BMFF IAMF Encapsulation, General Requirements & Brands)";
        Jxl => b"jxl ", "jxl", "JPEG XL container brand (libjxl and cjxl output; ISO/IEC 18181-2 not held, see private/specs-verified/jpeg-xl/isobmff/jxl-container-evidence.md)";
        Qt => b"qt  ", "qt", "QuickTime brand (QuickTime File Format)";
        Av01 => b"av01", "av01", "AV1 image brand (AV1 ISOBMFF binding)";
        B3ge6 => b"3ge6", "3ge6", "3GPP Release 6 extended-presentation brand (ETSI TS 126 244)";
        B3ge7 => b"3ge7", "3ge7", "3GPP Release 7 extended-presentation brand (ETSI TS 126 244)";
        B3ge9 => b"3ge9", "3ge9", "3GPP Release 9 extended-presentation brand (ETSI TS 126 244)";
        B3gf9 => b"3gf9", "3gf9", "3GPP Release 9 file-delivery server brand (ETSI TS 126 244)";
        B3gg6 => b"3gg6", "3gg6", "3GPP Release 6 general brand (ETSI TS 126 244)";
        B3gg9 => b"3gg9", "3gg9", "3GPP Release 9 general brand (ETSI TS 126 244)";
        B3gh9 => b"3gh9", "3gh9", "3GPP Release 9 brand (ETSI TS 126 244)";
        B3gm9 => b"3gm9", "3gm9", "3GPP Release 9 media brand (ETSI TS 126 244)";
        B3gp4 => b"3gp4", "3gp4", "3GPP Release 4 brand (ETSI TS 126 244)";
        B3gp5 => b"3gp5", "3gp5", "3GPP Release 5 brand (ETSI TS 126 244)";
        B3gp6 => b"3gp6", "3gp6", "3GPP Release 6 brand (ETSI TS 126 244)";
        B3gp7 => b"3gp7", "3gp7", "3GPP Release 7 brand (ETSI TS 126 244)";
        B3gp8 => b"3gp8", "3gp8", "3GPP Release 8 brand (ETSI TS 126 244)";
        B3gp9 => b"3gp9", "3gp9", "3GPP Release 9 brand (ETSI TS 126 244)";
        B3gr6 => b"3gr6", "3gr6", "3GPP Release 6 streaming brand (ETSI TS 126 244)";
        B3gr9 => b"3gr9", "3gr9", "3GPP Release 9 streaming brand (ETSI TS 126 244)";
        B3gs6 => b"3gs6", "3gs6", "3GPP Release 6 brand (ETSI TS 126 244)";
        B3gs9 => b"3gs9", "3gs9", "3GPP Release 9 brand (ETSI TS 126 244)";
        B3gt8 => b"3gt8", "3gt8", "3GPP Release 8 brand (ETSI TS 126 244)";
        B3gt9 => b"3gt9", "3gt9", "3GPP Release 9 brand (ETSI TS 126 244)";
        Ca4e => b"ca4e", "ca4e", "AC-4 subsample-encrypted CMAF media profile brand (ETSI TS 103 190-2)";
        Ca4m => b"ca4m", "ca4m", "AC-4 main CMAF media profile brand (ETSI TS 103 190-2)";
        Ca4s => b"ca4s", "ca4s", "AC-4 single-stream CMAF media profile brand (ETSI TS 103 190-2)";
        Ceac => b"ceac", "ceac", "Enhanced AC-3 CMAF media profile brand (ETSI TS 102 366)";
        Dv58 => b"dv58", "dv58", "Dolby Vision profile 5/8 CMAF media profile brand (Dolby Vision streams in ISOBMFF)";
        Dv09 => b"dv09", "dv09", "Dolby Vision profile 9 brand (Dolby Vision streams in ISOBMFF)";
        Dv10 => b"dv10", "dv10", "Dolby Vision profile 10 brand (Dolby Vision streams in ISOBMFF)";
        Dv20 => b"dv20", "dv20", "Dolby Vision profile 20 brand (Dolby Vision streams in ISOBMFF)";
        Hvce => b"hvce", "hvce", "L-HEVC explicit-reconstruction brand (ISO/IEC 14496-15:2017)";
        Hvci => b"hvci", "hvci", "L-HEVC implicit-reconstruction brand (ISO/IEC 14496-15:2017)";
        Hvcx => b"hvcx", "hvcx", "L-HEVC extended explicit-reconstruction brand (ISO/IEC 14496-15:2017)";
        Hvti => b"hvti", "hvti", "HEVC tile-track brand (ISO/IEC 14496-15:2017)";
        Lhte => b"lhte", "lhte", "L-HEVC tile-track explicit brand (ISO/IEC 14496-15:2017)";
        Lhti => b"lhti", "lhti", "L-HEVC tile-track implicit brand (ISO/IEC 14496-15:2017)";
        Nras => b"nras", "nras", "No leading picture sync brand (ISO/IEC 14496-15:2017)";
        Mp41 => b"mp41", "mp41", "MP4 version 1 file brand (ISO/IEC 14496-14:2003 Annex A)";
        Mp42 => b"mp42", "mp42", "MP4 version 2 file brand (ISO/IEC 14496-14:2003 Annex A)";
        Dvt1 => b"dvt1", "dvt1", "DVB Transport Stream brand (ETSI TS 102 833 V1.2.1 4.2.3)";
        Dvr1 => b"dvr1", "dvr1", "DVB RTP brand (ETSI TS 102 833 V1.2.1 4.2.4)";
        Jp2 => b"jp2 ", "jp2", "JP2 file brand (Rec. ITU-T T.800 (06/2019) I.5.2)";
        J2P0 => b"J2P0", "J2P0", "JPEG 2000 Profile-0 codestream brand (Rec. ITU-T T.800 (06/2019) I.5.2)";
        J2P1 => b"J2P1", "J2P1", "JPEG 2000 Profile-1 codestream brand (Rec. ITU-T T.800 (06/2019) I.5.2)";
        Ccff => b"ccff", "ccff", "DECE Common File Format brand (DECE CFF 2.2 2.3.1)";
        Uvvu => b"uvvu", "uvvu", "DECE UltraViolet file brand (DECE CFF 2.2 Annex E.1.2.1)";
        Odcf => b"odcf", "odcf", "OMA DRM Content Format brand (OMA-TS-DRM-DCF-V2_0_1 6.2.2)";
        Piff => b"piff", "piff", "Protected Interoperable File Format brand (PIFF 1.1 5.2.1)";
    }
}

registered_code_enum! {
    /// A registered handler type: the `handler_type` of a `hdlr` box (§8.4.3.2).
    HandlerType {
        H3gsd => b"3gsd", "3gsd", "3GPP scene description handler (ETSI TS 126 244)";
        Clcp => b"clcp", "clcp", "Closed caption media handler (QuickTime File Format, Closed Caption Media)";
        Mpeg => b"MPEG", "MPEG", "MPEG media handler (QuickTime File Format, MPEG Media)";
        Musi => b"musi", "musi", "Music media handler (QuickTime File Format, Music Media)";
        Qd3d => b"qd3d", "qd3d", "3D media handler (QuickTime File Format, 3D Media)";
        Sbtl => b"sbtl", "sbtl", "Subtitle media handler (QuickTime File Format, Subtitle Media)";
        Sprt => b"sprt", "sprt", "Sprite media handler (QuickTime File Format, Sprite Media)";
        Strm => b"strm", "strm", "Streaming media handler (QuickTime File Format, Streaming Media)";
        Tmcd => b"tmcd", "tmcd", "Timecode media handler (QuickTime File Format, Timecode Media)";
        Twen => b"twen", "twen", "Tween media handler (QuickTime File Format, Tween Media)";
        Auxv => b"auxv", "auxv", "Auxiliary video handler (ISO/IEC 14496-12:2026 8.4.3)";
        Fdsm => b"fdsm", "fdsm", "Font handler (ISO/IEC 14496-12:2026 8.4.3)";
        Hint => b"hint", "hint", "Hint handler (ISO/IEC 14496-12:2026 8.4.3)";
        Meta => b"meta", "meta", "Metadata handler (ISO/IEC 14496-12:2026 8.4.3)";
        Mp7b => b"mp7b", "mp7b", "MPEG-7 binary metadata handler (ISO/IEC 14496-12:2026 8.4.3)";
        Mp7t => b"mp7t", "mp7t", "MPEG-7 textual metadata handler (ISO/IEC 14496-12:2026 8.4.3)";
        Null => b"null", "null", "No-handling metadata handler (ISO/IEC 14496-12:2026 8.4.3)";
        Soun => b"soun", "soun", "Audio handler (ISO/IEC 14496-12:2026 8.4.3)";
        Subt => b"subt", "subt", "Subtitle handler (ISO/IEC 14496-12:2026 8.4.3)";
        Vide => b"vide", "vide", "Video handler (ISO/IEC 14496-12:2026 8.4.3)";
        Volv => b"volv", "volv", "Volumetric visual media handler (ISO/IEC 14496-12:2026 8.4.3)";
        Hapt => b"hapt", "hapt", "Haptics handler (ISO/IEC 14496-12:2026 8.4.3)";
        Id32 => b"ID32", "ID32", "ID3v2 metadata handler (3GPP TS 26.244 V19.1.0 8.3)";
        Mpd => b"mpd ", "mpd", "MPD metadata handler (ETSI TS 126 244)";
        Mpdl => b"mpdl", "mpdl", "MPD link metadata handler (ETSI TS 126 244)";
        Text => b"text", "text", "Text handler (ETSI TS 126 244)";
        Pict => b"pict", "pict", "Image item and image sequence handler (ISO/IEC 23008-12:2025)";
        Odsm => b"odsm", "odsm", "MPEG-4 object-descriptor stream handler (ISO/IEC 14496-14:2003 5.1.1)";
        Sdsm => b"sdsm", "sdsm", "MPEG-4 scene-description stream handler (ISO/IEC 14496-14:2003 5.1.1)";
        Crsm => b"crsm", "crsm", "MPEG-4 clock-reference stream handler (ISO/IEC 14496-14:2003 5.1.1)";
        Ipsm => b"ipsm", "ipsm", "MPEG-4 IPMP stream handler (ISO/IEC 14496-14:2003 5.1.1)";
        M7sm => b"m7sm", "m7sm", "MPEG-4 MPEG-7 stream handler (ISO/IEC 14496-14:2003 5.1.1)";
        Ocsm => b"ocsm", "ocsm", "MPEG-4 object-content-info stream handler (ISO/IEC 14496-14:2003 5.1.1)";
        Mjsm => b"mjsm", "mjsm", "MPEG-4 MPEG-J stream handler (ISO/IEC 14496-14:2003 5.1.1)";
        Dmbd => b"dmbd", "dmbd", "DVB mandatory basic description metadata handler (ETSI TS 102 833 V1.2.1 5.1.2.2)";
        Dtva => b"dtva", "dtva", "TV-Anytime and BCG metadata handler (ETSI TS 102 833 V1.2.1 5.1.2.2.1)";
        Ipdc => b"ipdc", "ipdc", "IPDC ESG metadata handler (ETSI TS 102 833 V1.2.1 5.1.2.2.2)";
        Uri => b"uri ", "uri", "Proprietary URI-identified metadata handler (ETSI TS 102 833 V1.2.1 5.1.2.2.4)";
        Cpad => b"cpad", "cpad", "CPCM auxiliary data metadata handler (ETSI TS 102 833 V1.2.1 5.4.1.2.6)";
        Skmm => b"skmm", "skmm", "Key management message metadata handler (ETSI TS 102 833 V1.2.1 5.4.7.2)";
    }
}

registered_code_enum! {
    /// A registered sample-grouping type: the `grouping_type` of `sbgp`/`sgpd` (§8.9).
    SampleGroupType {
        Alst => b"alst", "alst", "Alternative startup sequence sample group (ISO/IEC 14496-12:2026 10.3)";
        Casg => b"casg", "casg", "Clean aperture sample group (ISO/IEC 14496-12:2026 10.10)";
        Drap => b"drap", "drap", "Dependent random access point sample group (ISO/IEC 14496-12:2026 10.8)";
        Edrp => b"edrp", "edrp", "EDRAP sample group (ISO/IEC 14496-12:2026 10.11)";
        Esgh => b"esgh", "esgh", "Essential descriptions hierarchy sample group (ISO/IEC 14496-12:2026 10.12)";
        It35 => b"it35", "it35", "T.35 sample group (ISO/IEC 14496-12:2026 10.13)";
        Pasr => b"pasr", "pasr", "Pixel aspect ratio sample group (ISO/IEC 14496-12:2026 10.9)";
        Prol => b"prol", "prol", "Audio pre-roll sample group (ISO/IEC 14496-12:2026 10.1)";
        Rap => b"rap ", "rap", "Random access point sample group (ISO/IEC 14496-12:2026 10.4)";
        Rash => b"rash", "rash", "Rate share sample group (ISO/IEC 14496-12:2026 10.2)";
        Roll => b"roll", "roll", "Pre/post roll sample group (ISO/IEC 14496-12:2026 10.1)";
        Sap => b"sap ", "sap", "Stream access point sample group (ISO/IEC 14496-12:2026 10.6)";
        Stmi => b"stmi", "stmi", "Sample-to-metadata-item sample group (ISO/IEC 14496-12:2026 10.7)";
        Tele => b"tele", "tele", "Temporal level sample group (ISO/IEC 14496-12:2026 10.5)";
        S3gag => b"3gag", "3gag", "3GPP PSS Annex G video buffer parameters (ETSI TS 126 244 9.2.1)";
        Avcb => b"avcb", "avcb", "AVC HRD parameters (ETSI TS 126 244 9.2.2)";
        Eqiv => b"eqiv", "eqiv", "Visual equivalence sample group (ISO/IEC 23008-12:2025 6.8.1.2)";
        Refs => b"refs", "refs", "Direct reference samples list (ISO/IEC 23008-12:2025 7.4.1)";
        Aebr => b"aebr", "aebr", "Auto exposure bracketing sample group (ISO/IEC 23008-12:2025 6.8.6.2)";
        Afbr => b"afbr", "afbr", "Flash exposure bracketing sample group (ISO/IEC 23008-12:2025 6.8.6.5)";
        Dobr => b"dobr", "dobr", "Depth of field bracketing sample group (ISO/IEC 23008-12:2025 6.8.6.6)";
        Fobr => b"fobr", "fobr", "Focus bracketing sample group (ISO/IEC 23008-12:2025 6.8.6.4)";
        Pano => b"pano", "pano", "Panorama sample group (ISO/IEC 23008-12:2025 6.8.8)";
        Wbbr => b"wbbr", "wbbr", "White balance bracketing sample group (ISO/IEC 23008-12:2025 6.8.6.3)";
        Aud => b"aud ", "aud", "Access unit delimiter sample group (not in ISO/IEC 14496-15:2017; named by MP4RA, NALu Video)";
        Avll => b"avll", "avll", "AVC layer sample group (ISO/IEC 14496-15:2017 5.4.7.3)";
        Avss => b"avss", "avss", "AVC sub-sequence sample group (ISO/IEC 14496-15:2017 5.4.7.2)";
        Dtrt => b"dtrt", "dtrt", "Decode re-timing sample group (ISO/IEC 14496-15:2017 Annex B.4.2)";
        Eob => b"eob ", "eob", "End of bitstream sample group (not in ISO/IEC 14496-15:2017; named by MP4RA, NALu Video)";
        Eos => b"eos ", "eos", "End of sequence sample group (not in ISO/IEC 14496-15:2017; named by MP4RA, NALu Video)";
        Linf => b"linf", "linf", "Layer information sample group (ISO/IEC 14496-15:2017 9.6.3)";
        Mvif => b"mvif", "mvif", "Multiview information sample group (ISO/IEC 14496-15:2017 Annex B.2.11.3)";
        Nalm => b"nalm", "nalm", "NAL unit map sample group (ISO/IEC 14496-15:2017 10.2)";
        Pase => b"pase", "pase", "Parameter set sample group (not in ISO/IEC 14496-15:2017; named by MP4RA, NALu Video)";
        Scif => b"scif", "scif", "Scalable information sample group (ISO/IEC 14496-15:2017 Annex B.2.11.2)";
        Scnm => b"scnm", "scnm", "Scalable NAL unit map sample group (ISO/IEC 14496-15:2017 Annex B.3.2)";
        Stsa => b"stsa", "stsa", "Step-wise temporal layer sample group (ISO/IEC 14496-15:2017 8.4.7)";
        Sync => b"sync", "sync", "Sync sample group (ISO/IEC 14496-15:2017 8.4.4)";
        Tscl => b"tscl", "tscl", "Temporal layer sample group (ISO/IEC 14496-15:2017 8.4.5)";
        Vipr => b"vipr", "vipr", "View priority sample group (ISO/IEC 14496-15:2017 Annex B.5.2)";
        Tsas => b"tsas", "tsas", "Temporal sub-layer access sample group (ISO/IEC 14496-15:2017 8.4.6)";
        Trif => b"trif", "trif", "Tile region sample group (ISO/IEC 14496-15:2017 10.3.2)";
        Oinf => b"oinf", "oinf", "Operating points information sample group (ISO/IEC 14496-15:2017 9.6.2)";
        Lbli => b"lbli", "lbli", "L-HEVC external base layer sample group (ISO/IEC 14496-15:2017 9.6.1)";
        Dcfi => b"dcfi", "dcfi", "VVC decoding capability information sample group (named by the MPEG FileFormatConformance suite; body not typed)";
        Minp => b"minp", "minp", "VVC mixed NAL unit type pictures sample group (named by the MPEG FileFormatConformance suite; body not typed)";
        Opth => b"opth", "opth", "Operating point decode time hint sample group (named by the MPEG FileFormatConformance suite; body not typed)";
        Pss1 => b"pss1", "pss1", "In-band parameter set indication sample group (named by the MPEG FileFormatConformance suite; body not typed)";
        Rror => b"rror", "rror", "Rectangular region order sample group (named by the MPEG FileFormatConformance suite; body not typed)";
        Spid => b"spid", "spid", "VVC subpicture ID sample group (named by the MPEG FileFormatConformance suite; body not typed)";
        Spli => b"spli", "spli", "VVC subpicture level information sample group (named by the MPEG FileFormatConformance suite; body not typed)";
        Spor => b"spor", "spor", "VVC subpicture order sample group (named by the MPEG FileFormatConformance suite; body not typed)";
        Sulm => b"sulm", "sulm", "VVC subpicture layout map sample group (named by the MPEG FileFormatConformance suite; body not typed)";
        Vopi => b"vopi", "vopi", "VVC operating points information sample group (named by the MPEG FileFormatConformance suite; body not typed)";
        Av1f => b"av1f", "av1f", "AV1 forward key frame sample group (AV1 ISOBMFF binding 2.5)";
        Av1m => b"av1m", "av1m", "AV1 multi-frame sample group (AV1 ISOBMFF binding 2.6)";
        Av1M => b"av1M", "av1M", "AV1 metadata sample group (AV1 ISOBMFF binding 2.8)";
        Av1s => b"av1s", "av1s", "AV1 switch frame sample group (AV1 ISOBMFF binding 2.7)";
        Regm => b"regm", "regm", "Region annotation map sample group (ISO/IEC 23008-12:2025 11.4.3.1)";
        Udes => b"udes", "udes", "User description sample group (ISO/IEC 23008-12:2025 11.4.3.2)";
    }
}

registered_code_enum! {
    /// A registered track-reference type: the box type of a `tref` child (§8.3.3).
    TrackReferenceType {
        Adda => b"adda", "adda", "Additional audio track reference (ISO/IEC 14496-12:2026 8.3.3.4)";
        Adrc => b"adrc", "adrc", "DRC metadata track reference (ISO/IEC 14496-12:2026 8.3.3.4)";
        Auxl => b"auxl", "auxl", "Auxiliary track reference (ISO/IEC 14496-12:2026 8.3.3.4)";
        Cdsc => b"cdsc", "cdsc", "Describes-the-referenced-track reference (ISO/IEC 14496-12:2026 8.3.3.4)";
        Font => b"font", "font", "Font track reference (ISO/IEC 14496-12:2026 8.3.3.4)";
        Hind => b"hind", "hind", "Hint dependency reference (ISO/IEC 14496-12:2026 8.3.3.4)";
        Hint => b"hint", "hint", "Hint track reference (ISO/IEC 14496-12:2026 8.3.3.4)";
        Cdtg => b"cdtg", "cdtg", "Collective timed-metadata description track reference (ISO/IEC 14496-12:2026 8.3.3.2)";
        Shsc => b"shsc", "shsc", "Shadow sync track reference (ISO/IEC 14496-12:2026 8.3.3.2, 8.6.3.1)";
        Subt => b"subt", "subt", "Subtitle track reference (ISO/IEC 14496-12:2026 8.3.3.4)";
        Thmb => b"thmb", "thmb", "Thumbnail track reference (ISO/IEC 14496-12:2026 8.3.3.4)";
        Vdep => b"vdep", "vdep", "Auxiliary depth video track reference (ISO/IEC 14496-12:2026 8.3.3.4)";
        Vplx => b"vplx", "vplx", "Auxiliary parallax video track reference (ISO/IEC 14496-12:2026 8.3.3.4)";
        Aest => b"aest", "aest", "Associated external stream track reference (ISO/IEC 14496-12:2026 8.3.3.4.1)";
        Avcp => b"avcp", "avcp", "AVC parameter set stream reference (ISO/IEC 14496-15:2017 5.4.3.3)";
        Deps => b"deps", "deps", "Depth view track reference (ISO/IEC 14496-15:2017)";
        Oref => b"oref", "oref", "Operating point sample group track reference (ISO/IEC 14496-15:2017)";
        Sabt => b"sabt", "sabt", "HEVC tile track reference (ISO/IEC 14496-15:2017)";
        Sbas => b"sbas", "sbas", "Scalable base track reference (ISO/IEC 14496-15:2017)";
        Scal => b"scal", "scal", "Scalable extraction track reference (ISO/IEC 14496-15:2017)";
        Swfr => b"swfr", "swfr", "AVC switch-from track reference (ISO/IEC 14496-15:2017)";
        Swto => b"swto", "swto", "AVC switch-to track reference (ISO/IEC 14496-15:2017)";
        Tbas => b"tbas", "tbas", "HEVC tile base track reference (ISO/IEC 14496-15:2017)";
        Evcr => b"evcr", "evcr", "EVC slice base track reference (named by the MPEG FileFormatConformance suite; body not typed)";
        Mixn => b"mixn", "mixn", "VVC mixed NAL unit type combination track reference (named by the MPEG FileFormatConformance suite; body not typed)";
        Recr => b"recr", "recr", "VVC subset extraction track reference (named by the MPEG FileFormatConformance suite; body not typed)";
        Subp => b"subp", "subp", "VVC subpicture track reference (named by the MPEG FileFormatConformance suite; body not typed)";
        Vref => b"vref", "vref", "VVC operating points sample group track reference (named by the MPEG FileFormatConformance suite; body not typed)";
        Vreg => b"vreg", "vreg", "VVC operating point entity group reference (named by the MPEG FileFormatConformance suite; body not typed)";
        VvcN => b"vvcN", "vvcN", "VVC non-VCL track reference (named by the MPEG FileFormatConformance suite; body not typed)";
        Tmcd => b"tmcd", "tmcd", "Timecode track reference (QuickTime File Format)";
        Cdep => b"cdep", "cdep", "Structural dependency track reference (QuickTime File Format)";
        Chap => b"chap", "chap", "Chapter list track reference (QuickTime File Format)";
        Scpt => b"scpt", "scpt", "Transcript track reference (QuickTime File Format)";
        Ssrc => b"ssrc", "ssrc", "Non-primary source track reference (QuickTime File Format)";
        Lyra => b"lyra", "lyra", "Audio layer track dependency reference (ETSI TS 102 114)";
        V3ct => b"v3ct", "v3ct", "V3C atlas tile track reference (MP4RA, V3C-SYS)";
        V3va => b"v3va", "v3va", "V3C attribute video track reference (MP4RA, V3C-SYS)";
        V3vg => b"v3vg", "v3vg", "V3C geometry video track reference (MP4RA, V3C-SYS)";
        V3vo => b"v3vo", "v3vo", "V3C occupancy video track reference (MP4RA, V3C-SYS)";
        Sync => b"sync", "sync", "Synchronisation track reference (ISO/IEC 14496-14:2003 5.1.1)";
        Dpnd => b"dpnd", "dpnd", "Track dependency reference (ISO/IEC 14496-14:2003 Annex A)";
        Ipir => b"ipir", "ipir", "Item protection reference (ISO/IEC 14496-14:2003 5.1.1)";
        Mpod => b"mpod", "mpod", "MPEG-4 OD track reference (ISO/IEC 14496-14:2003 5.1.1)";
        Rndr => b"rndr", "rndr", "Rendered-from track reference (QuickTime File Format)";
    }
}

registered_code_enum! {
    /// A registered track-grouping type: the box type of a `trgr` child (§8.3.4).
    TrackGroupType {
        Msrc => b"msrc", "msrc", "Multi-source presentation track group (ISO/IEC 14496-12:2026 8.3.4)";
        Ster => b"ster", "ster", "Stereo pair track group (ISO/IEC 14496-12:2026 8.3.4)";
        Alte => b"alte", "alte", "Alternative extraction source track group (ISO/IEC 14496-15:2019/Amd 1:2020 4.13)";
        Cstg => b"cstg", "cstg", "Complete subset track group (ISO/IEC 14496-15:2017 9.5.1)";
        Snut => b"snut", "snut", "VVC subpicture same-NAL-unit-type track group (named by the MPEG FileFormatConformance suite; body not typed)";
    }
}

registered_code_enum! {
    /// A registered track-selection attribute: a four-CC in a `tsel` attribute list (§8.10.3).
    TrackSelectionType {
        Bitr => b"bitr", "bitr", "Bitrate track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Bwas => b"bwas", "bwas", "Bandwidth track selection attribute (ETSI TS 126 244)";
        Cdec => b"cdec", "cdec", "Codec-type track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Cgsc => b"cgsc", "cgsc", "Coarse-grain-scalable track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Fgsc => b"fgsc", "fgsc", "Fine-grain-scalable track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Frar => b"frar", "frar", "Frame-rate track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Lang => b"lang", "lang", "Language track selection attribute (ETSI TS 126 244)";
        Mela => b"mela", "mela", "Language track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Mpsz => b"mpsz", "mpsz", "Maximum packet size track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Mtyp => b"mtyp", "mtyp", "Media-type track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Nvws => b"nvws", "nvws", "View-count track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Resc => b"resc", "resc", "Region-of-interest-scalable track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Scsz => b"scsz", "scsz", "Size track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Spsc => b"spsc", "spsc", "Spatially-scalable track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Tesc => b"tesc", "tesc", "Temporally-scalable track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
        Tile => b"tile", "tile", "Tile track selection attribute (ISO/IEC 14496-15:2017)";
        Vwsc => b"vwsc", "vwsc", "View-scalable track selection attribute (ISO/IEC 14496-12:2026 8.10.3)";
    }
}

registered_code_enum! {
    /// A registered `keys` entry key namespace (§8.10.7).
    KeyNamespace {
        Mdta => b"mdta", "mdta", "Reverse-DNS key namespace (QuickTime File Format)";
        Me4c => b"me4c", "me4c", "Metadata sample entry four-character key namespace (ISO/IEC 14496-12:2026)";
        Udta => b"udta", "udta", "QuickTime user-data key namespace (QuickTime File Format)";
        Uiso => b"uiso", "uiso", "ISO user-data key namespace (ISO/IEC 14496-12:2026)";
    }
}

registered_code_enum! {
    /// A registered restricted `schm` scheme type (§13.4.6).
    RestrictedSchemeType {
        ASEI => b"aSEI", "aSEI", "SEI-restricted video scheme (ISO/IEC 14496-15:2017)";
        Spkt => b"spkt", "spkt", "Sample-packed track restricted scheme (ISO/IEC 14496-12:2026 13.4.6)";
        Essg => b"essg", "essg", "Essential sample group restricted scheme (ISO/IEC 14496-12:2026 13.4.6)";
        Stvi => b"stvi", "stvi", "Stereoscopic video restricted scheme (ISO/IEC 14496-12:2026 13.5.4)";
        Csch => b"csch", "csch", "Compatible scheme type (ISO/IEC 14496-12:2026 13.4.6)";
        Odkm => b"odkm", "odkm", "OMA DRM key management scheme (OMA DRM 2.0.1)";
        Cpcm => b"cpcm", "cpcm", "CPCM protected content scheme (ETSI TS 102 833 V1.2.1 5.4.1.2.2)";
        Vvvc => b"vvvc", "vvvc", "V3C video component restricted scheme (MP4RA, V3C-SYS)";
    }
}
