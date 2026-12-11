//! Supplementary video (picture-in-picture) Preselections, ISO/IEC
//! 23009-1:2026 5.8.5.16.
//!
//! **Spec:** 5.8.5.16.1 (the descriptor `urn:mpeg:dash:supv:2022` at
//! Preselection level, at most one), 5.8.5.16.2 Table 37 (`SupVideoInfo`),
//! 5.8.5.16.4 (the VVC `@processingInfo` ABNF, also in the schema package's
//! `DASH.abnf`). Verbatim text: `private/specs-verified/dash/23009-1-2026/05-8.md`.
//!
//! The client hands the content properties to the application, which
//! composes the two videos (5.8.5.16.1); [`SupplementaryVideo`] is that
//! hand-over: the Preselection's main and partial Adaptation Sets and the
//! processing information, parsed when the codec is VVC.
//!
//! The schema declares `SupVideoInfoType` but no element of it, and the
//! descriptor type admits only other-namespace children; the element is
//! read in the MPD namespace as the text names it (see `broadcast-dash`).

use broadcast_dash::Preselection;

/// 5.8.5.16.1: the supplementary video descriptor scheme.
pub const SCHEME_SUPV: &str = "urn:mpeg:dash:supv:2022";
/// 5.8.5.16.4: the codec whose `@processingInfo` syntax is defined.
const VVC_CODECS: [&str; 2] = ["vvc1", "vvi1"];

/// The VVC `@processingInfo` of 5.8.5.16.4:
/// `dataUnitsReplaceable 1*(WS regionId)`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VvcProcessingInfo {
    /// `dataUnitsReplaceable`: the main video's region may be replaced by
    /// the supplementary video's data units before decoding.
    pub data_units_replaceable: bool,
    /// The subpicture ids of the region (`regionId`).
    pub region_ids: Vec<u64>,
}

/// Why `@processingInfo` does not follow the VVC syntax.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProcessingInfoError {
    /// The first token is not `0` or `1`.
    #[error("dataUnitsReplaceable is not 0 or 1")]
    DataUnitsReplaceable,
    /// No `regionId` follows, or one is not decimal digits.
    #[error("regionId missing or not 1*DIGIT")]
    RegionId,
}

impl ProcessingInfoError {
    /// Stable label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::DataUnitsReplaceable => "data_units_replaceable",
            Self::RegionId => "region_id",
        }
    }
}

impl VvcProcessingInfo {
    /// Parse the 5.8.5.16.4 ABNF (`WS` is a space or a tab).
    ///
    /// # Errors
    /// [`ProcessingInfoError`] naming the token that breaks the syntax.
    pub fn parse(text: &str) -> Result<Self, ProcessingInfoError> {
        let mut tokens = text.split([' ', '\t']).filter(|t| !t.is_empty());
        let data_units_replaceable = match tokens.next() {
            Some("0") => false,
            Some("1") => true,
            _ => return Err(ProcessingInfoError::DataUnitsReplaceable),
        };
        let region_ids = tokens
            .map(|t| {
                t.bytes()
                    .all(|b| b.is_ascii_digit())
                    .then(|| t.parse::<u64>().ok())
                    .flatten()
                    .ok_or(ProcessingInfoError::RegionId)
            })
            .collect::<Result<Vec<_>, _>>()?;
        if region_ids.is_empty() {
            return Err(ProcessingInfoError::RegionId);
        }
        Ok(Self {
            data_units_replaceable,
            region_ids,
        })
    }
}

/// A Preselection whose purpose is main video plus supplementary video.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SupplementaryVideo {
    /// `Preselection@id`.
    pub id: Option<String>,
    /// The Main Adaptation Set (first of `@preselectionComponents`).
    pub main: String,
    /// The Partial Adaptation Sets.
    pub partial: Vec<String>,
    /// `SupVideoInfo@processingInfo` as written, for the application.
    pub processing_info: Option<String>,
    /// That value parsed, when the Preselection's codec is VVC.
    pub vvc: Option<Result<VvcProcessingInfo, ProcessingInfoError>>,
}

impl SupplementaryVideo {
    /// The supplementary video of `preselection`, if it carries the
    /// descriptor.
    #[must_use]
    pub fn of(preselection: &Preselection) -> Option<Self> {
        let descriptor = preselection
            .supplemental_properties
            .iter()
            .find(|d| d.scheme_id_uri == SCHEME_SUPV)?;
        let processing_info = descriptor
            .sup_video_info
            .as_ref()
            .and_then(|s| s.processing_info.clone());
        let is_vvc = preselection
            .common
            .codecs
            .as_deref()
            .is_some_and(|c| VVC_CODECS.iter().any(|v| c.split('.').next() == Some(v)));
        let (main, partial) = preselection.preselection_components.split_first()?;
        Some(Self {
            id: preselection.id.clone(),
            main: main.clone(),
            partial: partial.to_vec(),
            vvc: processing_info
                .as_deref()
                .filter(|_| is_vvc)
                .map(VvcProcessingInfo::parse),
            processing_info,
        })
    }
}
