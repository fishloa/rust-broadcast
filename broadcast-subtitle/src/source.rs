//! Subtitle source selection from the PMT descriptors — ETSI EN 300 468
//! V1.20.1 §6.2.41 (subtitling_descriptor, tag 0x59, Table 26) and §6.2.43
//! (teletext_descriptor, tag 0x56, Table 102): the caller picks one entry of
//! the descriptor for the elementary stream and this crate decodes that
//! service.
//!
//! DVB bitmaps (EN 300 743) are selected from a subtitling descriptor entry
//! whose `subtitling_type` is a DVB subtitle type (Table 26: 0x10-0x16 and
//! 0x20-0x26; other types — EBU teletext, VBI, sign language, reserved — are
//! refused with [`Error::NotSubtitles`]). Teletext (EN 300 706 via EN 301 775)
//! is selected from a teletext descriptor entry whose `teletext_type` is a
//! teletext subtitle page (Table 102: 0x02 subtitle page, 0x05 subtitle page
//! for the hearing impaired; every other type is refused with
//! [`Error::NotSubtitles`]). A teletext `magazine_number` of 0 means magazine
//! 8 (§6.2.43).

use dvb_si::descriptors::subtitling::SubtitlingEntry;
use dvb_si::descriptors::teletext::TeletextEntry;

use crate::error::{Error, Result};

/// Magazine number the teletext descriptor's `magazine_number` 0 denotes
/// (EN 300 468 §6.2.43: "the value 0 means magazine 8").
const TELETEXT_MAGAZINE_HIGHEST: u8 = 8;
/// `teletext_type` 0x02 — teletext subtitle page (Table 102).
const TELETEXT_SUBTITLE_PAGE: u8 = 0x02;
/// `teletext_type` 0x05 — teletext subtitle page for the hearing impaired
/// (Table 102).
const TELETEXT_HEARING_IMPAIRED_SUBTITLE_PAGE: u8 = 0x05;

/// The subtitle service one decoder reads: a DVB bitmap service (EN 300 743)
/// or a teletext page (EN 300 706 carried per EN 301 775).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SubtitleSource {
    /// A DVB bitmap subtitle service, from a subtitling descriptor entry: the
    /// segments carrying the composition or ancillary `page_id`
    /// (EN 300 743 §5.0).
    Dvb {
        /// `composition_page_id` of the service (EN 300 468 §6.2.41).
        composition_page_id: u16,
        /// `ancillary_page_id` of the service (EN 300 468 §6.2.41).
        ancillary_page_id: u16,
    },
    /// A teletext subtitle page, from a teletext descriptor entry: magazine
    /// 1..=8 and the BCD page number (EN 300 468 §6.2.43; EN 300 706 §9.3.1).
    Teletext {
        /// Magazine number, 1..=8 (a descriptor's 0 is magazine 8).
        magazine: u8,
        /// Page number (`Pt << 4 | Pu`, e.g. 0x70 for page 770 on magazine 7).
        page: u8,
    },
}

impl SubtitleSource {
    /// The DVB bitmap source of a subtitling descriptor entry (EN 300 468
    /// §6.2.41, Table 26).
    ///
    /// # Errors
    /// [`Error::NotSubtitles`] when the entry's `subtitling_type` is not a DVB
    /// subtitle type (teletext, VBI, sign language, reserved).
    pub fn from_subtitling_descriptor_entry(entry: &SubtitlingEntry) -> Result<Self> {
        if entry.subtitling_type.aspect_ratio().is_none() {
            return Err(Error::NotSubtitles);
        }
        Ok(Self::Dvb {
            composition_page_id: entry.composition_page_id,
            ancillary_page_id: entry.ancillary_page_id,
        })
    }

    /// The teletext source of a teletext descriptor entry (EN 300 468 §6.2.43,
    /// Table 102). Only `teletext_type` 0x02 (teletext subtitle page) and 0x05
    /// (teletext subtitle page for hearing impaired people) are subtitle
    /// pages; `magazine_number` 0 means magazine 8.
    ///
    /// # Errors
    /// [`Error::NotSubtitles`] for any other `teletext_type`.
    pub fn from_teletext_descriptor_entry(entry: &TeletextEntry) -> Result<Self> {
        let kind = entry.teletext_type.to_u8();
        if kind != TELETEXT_SUBTITLE_PAGE && kind != TELETEXT_HEARING_IMPAIRED_SUBTITLE_PAGE {
            return Err(Error::NotSubtitles);
        }
        Ok(Self::Teletext {
            magazine: if entry.magazine_number == 0 {
                TELETEXT_MAGAZINE_HIGHEST
            } else {
                entry.magazine_number
            },
            page: entry.page_number,
        })
    }
}
