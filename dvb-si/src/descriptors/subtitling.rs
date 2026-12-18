//! Subtitling Descriptor — ETSI EN 300 468 V1.20.1 §6.2.41 (tag 0x59).
//!
//! Carried inside PMT's ES_info loop. Enumerates DVB subtitle services:
//! one entry per 3-char language code + subtitling_type + composition/
//! ancillary page triple (8 bytes).

use super::descriptor_body;
use crate::error::{Error, Result};
use crate::text::{LANG_CODE_LEN, LangCode};
use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for subtitling_descriptor.
pub const TAG: u8 = 0x59;
const HEADER_LEN: usize = 2;
const ENTRY_LEN: usize = 8;
/// Width of `language_code` in bytes.
/// Offset of `subtitling_type` in an entry.
const SUBTITLING_TYPE_OFFSET: usize = LANG_CODE_LEN;
/// Offset of `composition_page_id` in an entry.
const COMPOSITION_PAGE_ID_OFFSET: usize = SUBTITLING_TYPE_OFFSET + 1;
/// Offset of `ancillary_page_id` in an entry.
const ANCILLARY_PAGE_ID_OFFSET: usize = COMPOSITION_PAGE_ID_OFFSET + size_of::<u16>();

/// Subtitling type — ETSI EN 300 468 Table 26 (`stream_content = 0x03`).
///
/// Wire values `0x10`–`0x2F` are defined per §6.2.41 / Table 26.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SubtitlingType {
    /// 0x01 — EBU teletext subtitles.
    EbuTeletextSubtitles,
    /// 0x02 — associated EBU teletext.
    AssociatedEbuTeletext,
    /// 0x03 — VBI data.
    VbiData,
    /// 0x10 — DVB subtitles (normal) with no monitor aspect ratio critical.
    DvbSubtitlesNormal,
    /// 0x11 — DVB subtitles (normal) for display on 4:3 aspect ratio monitor.
    DvbSubtitlesNormal4x3,
    /// 0x12 — DVB subtitles (normal) for display on 16:9 aspect ratio monitor.
    DvbSubtitlesNormal16x9,
    /// 0x13 — DVB subtitles (normal) for display on 2.21:1 aspect ratio monitor.
    DvbSubtitlesNormal2p21x1,
    /// 0x14 — DVB subtitles (normal) for display on a high definition monitor.
    DvbSubtitlesNormalHd,
    /// 0x15 — DVB subtitles (normal), plano-stereoscopic disparity, HD.
    DvbSubtitlesNormalPlanoStereoscopicHd,
    /// 0x16 — DVB subtitles (normal) for display on an ultra high definition
    /// monitor.
    DvbSubtitlesNormalUhd,
    /// 0x20 — DVB subtitles (hard of hearing) with no monitor aspect ratio
    /// critical.
    DvbSubtitlesHardOfHearing,
    /// 0x21 — DVB subtitles (hard of hearing) for display on 4:3 aspect ratio
    /// monitor.
    DvbSubtitlesHardOfHearing4x3,
    /// 0x22 — DVB subtitles (hard of hearing) for display on 16:9 aspect ratio
    /// monitor.
    DvbSubtitlesHardOfHearing16x9,
    /// 0x23 — DVB subtitles (hard of hearing) for display on 2.21:1 aspect ratio
    /// monitor.
    DvbSubtitlesHardOfHearing2p21x1,
    /// 0x24 — DVB subtitles (hard of hearing) for display on a high definition
    /// monitor.
    DvbSubtitlesHardOfHearingHd,
    /// 0x25 — DVB subtitles (hard of hearing), plano-stereoscopic disparity, HD.
    DvbSubtitlesHardOfHearingPlanoStereoscopicHd,
    /// 0x26 — DVB subtitles (hard of hearing) for display on an ultra high
    /// definition monitor.
    DvbSubtitlesHardOfHearingUhd,
    /// 0x30 — open (in-vision) sign language interpretation for the deaf.
    OpenSignLanguage,
    /// 0x31 — closed sign language interpretation for the deaf.
    ClosedSignLanguage,
    /// Reserved/unallocated wire value, preserved verbatim for round-trip.
    Reserved(u8),
}

impl SubtitlingType {
    #[must_use]
    /// Creates a value from a wire byte, preserving every possible
    /// byte value for lossless round-trip.
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x01 => Self::EbuTeletextSubtitles,
            0x02 => Self::AssociatedEbuTeletext,
            0x03 => Self::VbiData,
            0x10 => Self::DvbSubtitlesNormal,
            0x11 => Self::DvbSubtitlesNormal4x3,
            0x12 => Self::DvbSubtitlesNormal16x9,
            0x13 => Self::DvbSubtitlesNormal2p21x1,
            0x14 => Self::DvbSubtitlesNormalHd,
            0x15 => Self::DvbSubtitlesNormalPlanoStereoscopicHd,
            0x16 => Self::DvbSubtitlesNormalUhd,
            0x20 => Self::DvbSubtitlesHardOfHearing,
            0x21 => Self::DvbSubtitlesHardOfHearing4x3,
            0x22 => Self::DvbSubtitlesHardOfHearing16x9,
            0x23 => Self::DvbSubtitlesHardOfHearing2p21x1,
            0x24 => Self::DvbSubtitlesHardOfHearingHd,
            0x25 => Self::DvbSubtitlesHardOfHearingPlanoStereoscopicHd,
            0x26 => Self::DvbSubtitlesHardOfHearingUhd,
            0x30 => Self::OpenSignLanguage,
            0x31 => Self::ClosedSignLanguage,
            v => Self::Reserved(v),
        }
    }

    #[must_use]
    /// Returns the wire byte for this value.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::EbuTeletextSubtitles => 0x01,
            Self::AssociatedEbuTeletext => 0x02,
            Self::VbiData => 0x03,
            Self::DvbSubtitlesNormal => 0x10,
            Self::DvbSubtitlesNormal4x3 => 0x11,
            Self::DvbSubtitlesNormal16x9 => 0x12,
            Self::DvbSubtitlesNormal2p21x1 => 0x13,
            Self::DvbSubtitlesNormalHd => 0x14,
            Self::DvbSubtitlesNormalPlanoStereoscopicHd => 0x15,
            Self::DvbSubtitlesNormalUhd => 0x16,
            Self::DvbSubtitlesHardOfHearing => 0x20,
            Self::DvbSubtitlesHardOfHearing4x3 => 0x21,
            Self::DvbSubtitlesHardOfHearing16x9 => 0x22,
            Self::DvbSubtitlesHardOfHearing2p21x1 => 0x23,
            Self::DvbSubtitlesHardOfHearingHd => 0x24,
            Self::DvbSubtitlesHardOfHearingPlanoStereoscopicHd => 0x25,
            Self::DvbSubtitlesHardOfHearingUhd => 0x26,
            Self::OpenSignLanguage => 0x30,
            Self::ClosedSignLanguage => 0x31,
            Self::Reserved(v) => v,
        }
    }

    #[must_use]
    /// Returns a human-readable spec name for this value.
    pub fn name(self) -> &'static str {
        match self {
            Self::EbuTeletextSubtitles => "EBU teletext subtitles",
            Self::AssociatedEbuTeletext => "associated EBU teletext",
            Self::VbiData => "VBI data",
            Self::DvbSubtitlesNormal => "DVB subtitles (normal), no aspect ratio critical",
            Self::DvbSubtitlesNormal4x3 => "DVB subtitles (normal), 4:3",
            Self::DvbSubtitlesNormal16x9 => "DVB subtitles (normal), 16:9",
            Self::DvbSubtitlesNormal2p21x1 => "DVB subtitles (normal), 2.21:1",
            Self::DvbSubtitlesNormalHd => "DVB subtitles (normal), HD",
            Self::DvbSubtitlesNormalPlanoStereoscopicHd => {
                "DVB subtitles (normal), plano-stereoscopic disparity, HD"
            }
            Self::DvbSubtitlesNormalUhd => "DVB subtitles (normal), UHD",
            Self::DvbSubtitlesHardOfHearing => {
                "DVB subtitles (hard of hearing), no aspect ratio critical"
            }
            Self::DvbSubtitlesHardOfHearing4x3 => "DVB subtitles (hard of hearing), 4:3",
            Self::DvbSubtitlesHardOfHearing16x9 => "DVB subtitles (hard of hearing), 16:9",
            Self::DvbSubtitlesHardOfHearing2p21x1 => "DVB subtitles (hard of hearing), 2.21:1",
            Self::DvbSubtitlesHardOfHearingHd => "DVB subtitles (hard of hearing), HD",
            Self::DvbSubtitlesHardOfHearingPlanoStereoscopicHd => {
                "DVB subtitles (hard of hearing), plano-stereoscopic disparity, HD"
            }
            Self::DvbSubtitlesHardOfHearingUhd => "DVB subtitles (hard of hearing), UHD",
            Self::OpenSignLanguage => "open (in-vision) sign language interpretation",
            Self::ClosedSignLanguage => "closed sign language interpretation",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(SubtitlingType, Reserved);

/// Monitor class a DVB subtitle (`stream_content = 0x03`) service is intended
/// for — ETSI EN 300 468 Table 26.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SubtitleAspectRatio {
    /// "with no monitor aspect ratio criticality" (0x10, 0x20).
    NoRatio,
    /// "for display on 4:3 aspect ratio monitor" (0x11, 0x21).
    FourByThree,
    /// "for display on 16:9 aspect ratio monitor" (0x12, 0x22).
    SixteenByNine,
    /// "for display on 2.21:1 aspect ratio monitor" (0x13, 0x23).
    TwoPointTwoOneByOne,
    /// "for display on a high definition monitor"; also the plano-stereoscopic
    /// disparity HD types (0x14, 0x15, 0x24, 0x25).
    HighDefinition,
    /// "for display on an ultra high definition monitor" (0x16, 0x26).
    UltraHighDefinition,
}

impl SubtitleAspectRatio {
    /// The monitor class as Table 26 describes it.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NoRatio => "no monitor aspect ratio criticality",
            Self::FourByThree => "4:3 aspect ratio monitor",
            Self::SixteenByNine => "16:9 aspect ratio monitor",
            Self::TwoPointTwoOneByOne => "2.21:1 aspect ratio monitor",
            Self::HighDefinition => "high definition monitor",
            Self::UltraHighDefinition => "ultra high definition monitor",
        }
    }
}

broadcast_core::impl_spec_display!(SubtitleAspectRatio);

impl SubtitlingType {
    /// Whether this is a DVB subtitle type "for the hard of hearing" (Table
    /// 26: 0x20..=0x26). False for every other value, including teletext,
    /// VBI, reserved and user-defined ones.
    #[must_use]
    pub const fn is_hard_of_hearing(self) -> bool {
        matches!(self.to_u8(), 0x20..=0x26)
    }

    /// The monitor class this DVB subtitle type is intended for (Table 26:
    /// 0x10..=0x16 and their hard-of-hearing counterparts 0x20..=0x26), or
    /// `None` for every other value (teletext, VBI, sign language, reserved,
    /// user-defined).
    #[must_use]
    pub const fn aspect_ratio(self) -> Option<SubtitleAspectRatio> {
        match self.to_u8() {
            0x10 | 0x20 => Some(SubtitleAspectRatio::NoRatio),
            0x11 | 0x21 => Some(SubtitleAspectRatio::FourByThree),
            0x12 | 0x22 => Some(SubtitleAspectRatio::SixteenByNine),
            0x13 | 0x23 => Some(SubtitleAspectRatio::TwoPointTwoOneByOne),
            0x14 | 0x15 | 0x24 | 0x25 => Some(SubtitleAspectRatio::HighDefinition),
            0x16 | 0x26 => Some(SubtitleAspectRatio::UltraHighDefinition),
            _ => None,
        }
    }

    /// Whether this DVB subtitle type is "with plano-stereoscopic disparity"
    /// (Table 26: 0x15, 0x25).
    #[must_use]
    pub const fn is_plano_stereoscopic(self) -> bool {
        matches!(self.to_u8(), 0x15 | 0x25)
    }
}

/// One subtitling component.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubtitlingEntry {
    /// ISO 639-2 language code.
    pub language_code: LangCode,
    /// subtitling_type (ETSI EN 300 468 Table 26, `stream_content = 0x03`).
    pub subtitling_type: SubtitlingType,
    /// composition_page_id.
    pub composition_page_id: u16,
    /// ancillary_page_id.
    pub ancillary_page_id: u16,
}

/// Subtitling Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubtitlingDescriptor {
    /// Entries in wire order.
    pub entries: Vec<SubtitlingEntry>,
}

impl<'a> Parse<'a> for SubtitlingDescriptor {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "SubtitlingDescriptor",
            "unexpected tag for subtitling_descriptor",
        )?;
        if body.len() % ENTRY_LEN != 0 {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "subtitling_descriptor length must be a multiple of 8",
            });
        }
        let mut entries = Vec::with_capacity(body.len() / ENTRY_LEN);
        for chunk in body.chunks_exact(ENTRY_LEN) {
            let composition_page_id =
                crate::wire::be_u16(chunk, COMPOSITION_PAGE_ID_OFFSET, "subtitling")?;
            let ancillary_page_id =
                crate::wire::be_u16(chunk, ANCILLARY_PAGE_ID_OFFSET, "subtitling")?;
            entries.push(SubtitlingEntry {
                language_code: LangCode::new(chunk[..LANG_CODE_LEN].try_into().unwrap_or_default()),
                subtitling_type: SubtitlingType::from_u8(chunk[SUBTITLING_TYPE_OFFSET]),
                composition_page_id,
                ancillary_page_id,
            });
        }
        Ok(Self { entries })
    }
}

impl Serialize for SubtitlingDescriptor {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + self.entries.len() * ENTRY_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "SubtitlingDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, self.entries.len() * ENTRY_LEN)?;
        let mut pos = HEADER_LEN;
        for e in &self.entries {
            buf[pos..pos + LANG_CODE_LEN].copy_from_slice(&e.language_code.get());
            buf[pos + SUBTITLING_TYPE_OFFSET] = e.subtitling_type.to_u8();
            buf[pos + COMPOSITION_PAGE_ID_OFFSET..pos + ANCILLARY_PAGE_ID_OFFSET]
                .copy_from_slice(&e.composition_page_id.to_be_bytes());
            buf[pos + ANCILLARY_PAGE_ID_OFFSET..pos + ENTRY_LEN]
                .copy_from_slice(&e.ancillary_page_id.to_be_bytes());
            pos += ENTRY_LEN;
        }
        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for SubtitlingDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "SUBTITLING";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_single_entry() {
        let bytes = [TAG, 8, b'e', b'n', b'g', 0x10, 0x00, 0x01, 0x00, 0x02];
        let d = SubtitlingDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.entries.len(), 1);
        assert_eq!(d.entries[0].language_code, LangCode::new(*b"eng"));
        assert_eq!(
            d.entries[0].subtitling_type,
            SubtitlingType::DvbSubtitlesNormal
        );
        assert_eq!(d.entries[0].composition_page_id, 1);
        assert_eq!(d.entries[0].ancillary_page_id, 2);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        assert!(matches!(
            SubtitlingDescriptor::parse(&[0x5A, 0]).unwrap_err(),
            Error::InvalidDescriptor { tag: 0x5A, .. }
        ));
    }

    #[test]
    fn parse_rejects_length_not_multiple_of_8() {
        let bytes = [TAG, 7, 0, 0, 0, 0, 0, 0, 0];
        assert!(matches!(
            SubtitlingDescriptor::parse(&bytes).unwrap_err(),
            Error::InvalidDescriptor { .. }
        ));
    }

    #[test]
    fn serialize_round_trip() {
        let d = SubtitlingDescriptor {
            entries: vec![
                SubtitlingEntry {
                    language_code: LangCode::new(*b"fra"),
                    subtitling_type: SubtitlingType::DvbSubtitlesNormal,
                    composition_page_id: 0x1234,
                    ancillary_page_id: 0x5678,
                },
                SubtitlingEntry {
                    language_code: LangCode::new(*b"deu"),
                    subtitling_type: SubtitlingType::DvbSubtitlesHardOfHearing,
                    composition_page_id: 0,
                    ancillary_page_id: 0,
                },
            ],
        };
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(SubtitlingDescriptor::parse(&buf).unwrap(), d);
    }

    #[test]
    fn empty_descriptor_valid() {
        let d = SubtitlingDescriptor::parse(&[TAG, 0]).unwrap();
        assert_eq!(d.entries.len(), 0);
    }

    #[test]
    fn subtitling_type_full_range_round_trip() {
        for b in 0..=0xFF_u8 {
            let st = SubtitlingType::from_u8(b);
            assert_eq!(st.to_u8(), b, "round-trip failed for byte 0x{b:02X}");
        }
    }

    #[test]
    fn subtitling_type_name_for_known() {
        assert_eq!(
            SubtitlingType::EbuTeletextSubtitles.name(),
            "EBU teletext subtitles"
        );
        assert_eq!(
            SubtitlingType::DvbSubtitlesNormal.name(),
            "DVB subtitles (normal), no aspect ratio critical"
        );
        assert_eq!(
            SubtitlingType::DvbSubtitlesNormalUhd.name(),
            "DVB subtitles (normal), UHD"
        );
        assert_eq!(
            SubtitlingType::DvbSubtitlesHardOfHearingUhd.name(),
            "DVB subtitles (hard of hearing), UHD"
        );
        assert_eq!(
            SubtitlingType::OpenSignLanguage.name(),
            "open (in-vision) sign language interpretation"
        );
        assert_eq!(
            SubtitlingType::ClosedSignLanguage.name(),
            "closed sign language interpretation"
        );
        assert_eq!(SubtitlingType::Reserved(0x50).name(), "reserved");
    }

    #[test]
    fn subtitling_type_round_trip_0x15_0x25() {
        assert_eq!(SubtitlingType::from_u8(0x15).to_u8(), 0x15);
        assert_eq!(SubtitlingType::from_u8(0x25).to_u8(), 0x25);
    }

    #[test]
    fn hard_of_hearing_and_aspect_ratio_follow_table_26() {
        use SubtitleAspectRatio::*;
        // (code, hard of hearing, monitor class, plano-stereoscopic)
        let rows: &[(u8, bool, Option<SubtitleAspectRatio>, bool)] = &[
            (0x01, false, None, false), // EBU Teletext subtitles
            (0x02, false, None, false), // associated EBU Teletext
            (0x03, false, None, false), // VBI data
            (0x10, false, Some(NoRatio), false),
            (0x11, false, Some(FourByThree), false),
            (0x12, false, Some(SixteenByNine), false),
            (0x13, false, Some(TwoPointTwoOneByOne), false),
            (0x14, false, Some(HighDefinition), false),
            (0x15, false, Some(HighDefinition), true),
            (0x16, false, Some(UltraHighDefinition), false),
            (0x20, true, Some(NoRatio), false),
            (0x21, true, Some(FourByThree), false),
            (0x22, true, Some(SixteenByNine), false),
            (0x23, true, Some(TwoPointTwoOneByOne), false),
            (0x24, true, Some(HighDefinition), false),
            (0x25, true, Some(HighDefinition), true),
            (0x26, true, Some(UltraHighDefinition), false),
            (0x30, false, None, false), // open sign language interpretation
            (0x31, false, None, false), // closed sign language interpretation
            (0x00, false, None, false), // reserved
            (0x17, false, None, false), // reserved
            (0x2F, false, None, false), // reserved
            (0xB0, false, None, false), // user defined
            (0xFF, false, None, false), // reserved
        ];
        for &(code, hoh, ratio, plano) in rows {
            let t = SubtitlingType::from_u8(code);
            assert_eq!(t.is_hard_of_hearing(), hoh, "{code:#04X} hard of hearing");
            assert_eq!(t.aspect_ratio(), ratio, "{code:#04X} monitor class");
            assert_eq!(
                t.is_plano_stereoscopic(),
                plano,
                "{code:#04X} plano-stereoscopic"
            );
        }
        // 0x14 is high definition; 0x24 is its hard-of-hearing counterpart.
        let hd = SubtitlingType::from_u8(0x14);
        let hoh_hd = SubtitlingType::from_u8(0x24);
        assert!(!hd.is_hard_of_hearing());
        assert!(hoh_hd.is_hard_of_hearing());
        assert_eq!(hd.aspect_ratio(), hoh_hd.aspect_ratio());
        assert_eq!(hd.aspect_ratio(), Some(HighDefinition));
        // Every value outside the DVB-subtitle rows reports nothing.
        for b in 0..=0xFF_u8 {
            let in_hoh = (0x20..=0x26).contains(&b);
            let in_dvb = (0x10..=0x16).contains(&b);
            let t = SubtitlingType::from_u8(b);
            assert_eq!(t.is_hard_of_hearing(), in_hoh, "{b:#04X}");
            assert_eq!(t.aspect_ratio().is_some(), in_dvb || in_hoh, "{b:#04X}");
            assert_eq!(
                t.is_plano_stereoscopic(),
                b == 0x15 || b == 0x25,
                "{b:#04X}"
            );
        }
        assert_eq!(NoRatio.name(), "no monitor aspect ratio criticality");
        assert_eq!(HighDefinition.name(), "high definition monitor");
        assert_eq!(UltraHighDefinition.name(), "ultra high definition monitor");
    }
}
