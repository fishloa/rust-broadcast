//! Validation view of a Multivariant Playlist (RFC 8216bis §4.4.6.1,
//! §4.4.6.1.1, §4.4.6.2, §4.4.6.3).
//!
//! [`crate::MasterPlaylist::parse`] refuses a playlist that breaks a MUST
//! rule. A validator needs the whole tagged model and one finding per broken
//! rule, so this view reads the same attribute lists through
//! [`crate::parse_attribute_list_strict`] and records violations without
//! dropping the affected tags.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use crate::{MediaType, Result};

/// One §4.4.6.1/§4.4.6.1.1/§4.4.6.2 violation found while reading a
/// Multivariant Playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MasterValidationDiagnostic {
    /// `#EXT-X-MEDIA` has no `TYPE` (§4.4.6.1).
    MissingType {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// `#EXT-X-MEDIA` has an unknown `TYPE` (§4.4.6.1).
    InvalidType {
        /// One-based line number of the offending tag.
        line_no: usize,
        /// Offending attribute value.
        value: String,
    },
    /// `#EXT-X-MEDIA` has no `GROUP-ID` (§4.4.6.1).
    MissingGroupId {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// `#EXT-X-MEDIA` has no `NAME` (§4.4.6.1).
    MissingName {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// Two members of one group share a `NAME` (§4.4.6.1.1).
    DuplicateName {
        /// One-based line number of the offending tag.
        line_no: usize,
        /// The duplicated rendition name.
        name: String,
    },
    /// Two members of one group have `DEFAULT=YES` (§4.4.6.1.1).
    DuplicateDefault {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// `DEFAULT=YES` without `AUTOSELECT=YES` (§4.4.6.1).
    DefaultWithoutAutoselect {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// `FORCED` on a rendition that is not `TYPE=SUBTITLES` (§4.4.6.1).
    ForcedOnNonSubtitles {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// `TYPE=CLOSED-CAPTIONS` has no `INSTREAM-ID` (§4.4.6.1).
    MissingInstreamId {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// `INSTREAM-ID` has a value outside the §4.4.6.1 grammar.
    InvalidInstreamId {
        /// One-based line number of the offending tag.
        line_no: usize,
        /// Offending attribute value.
        value: String,
    },
    /// `INSTREAM-ID` on a rendition that is not `TYPE=CLOSED-CAPTIONS`
    /// with a value outside the non-closed-caption character set
    /// (§4.4.6.1).
    InvalidOtherInstreamId {
        /// One-based line number of the offending tag.
        line_no: usize,
        /// Offending attribute value.
        value: String,
    },
    /// `URI` on a `TYPE=CLOSED-CAPTIONS` rendition (§4.4.6.1).
    ClosedCaptionsUri {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// `LANGUAGE`/`ASSOC-LANGUAGE` is not a Basic Language Tag (§4.4.6.1).
    InvalidLanguage {
        /// One-based line number of the offending tag.
        line_no: usize,
        /// Name of the offending attribute.
        attribute: &'static str,
        /// Offending attribute value.
        value: String,
    },
    /// Apple HLS authoring specification item 8.10: `LANGUAGE` missing on
    /// an `EXT-X-MEDIA` whose `TYPE` is not `VIDEO`.
    MissingLanguage {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// Apple item 4.6: a subtitle rendition with
    /// `public.accessibility.transcribes-spoken-dialog` and
    /// `public.accessibility.describes-music-and-sound` needs
    /// `AUTOSELECT=YES`.
    AccessibilitySubtitlesNotAutoselect {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// Apple item 4.5: a deaf/hard-of-hearing subtitle rendition needs both
    /// accessibility characteristics.
    AccessibilityCharacteristicsIncomplete {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// Apple item 5.11: a forced subtitle rendition should auto-select.
    ForcedNotAutoselect {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// Members of one group do not all have the same `TYPE` (§4.4.6.1.1).
    GroupTypeMismatch {
        /// One-based line number of the offending tag.
        line_no: usize,
        /// The group involved.
        group_id: String,
    },
    /// Two groups of the same `TYPE` have different member sets
    /// (§4.4.6.1.1).
    GroupMembersDiffer {
        /// One-based line number of the offending tag.
        line_no: usize,
        /// The group involved.
        group_id: String,
    },
    /// A variant names a group that no `EXT-X-MEDIA` declares with the
    /// matching `TYPE` (§4.4.6.2).
    DanglingGroup {
        /// One-based line number of the offending tag.
        line_no: usize,
        /// The group media type.
        media_type: MediaType,
        /// The group involved.
        group_id: String,
    },
    /// A variant has `CLOSED-CAPTIONS=NONE` while another has a group
    /// (§4.4.6.2).
    ClosedCaptionsNoneMixed {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
    /// Two `AUTOSELECT=YES` members of one group have identical selection
    /// attributes (§4.4.6.1.1).
    AutoselectNotDistinct {
        /// One-based line number of the offending tag.
        line_no: usize,
    },
}
impl MasterValidationDiagnostic {
    /// Stable machine-readable rule identifier, used by validators as the
    /// finding's `rule_id`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::MissingType { .. } => "hls-media-missing-type",
            Self::InvalidType { .. } => "hls-media-invalid-type",
            Self::MissingGroupId { .. } => "hls-media-missing-group-id",
            Self::MissingName { .. } => "hls-media-missing-name",
            Self::DuplicateName { .. } => "hls-media-duplicate-name",
            Self::DuplicateDefault { .. } => "hls-media-duplicate-default",
            Self::DefaultWithoutAutoselect { .. } => "hls-media-default-without-autoselect",
            Self::ForcedOnNonSubtitles { .. } => "hls-media-forced-on-non-subtitles",
            Self::MissingInstreamId { .. } => "hls-media-missing-instream-id",
            Self::InvalidInstreamId { .. } => "hls-media-invalid-instream-id",
            Self::InvalidOtherInstreamId { .. } => "hls-media-invalid-other-instream-id",
            Self::ClosedCaptionsUri { .. } => "hls-media-closed-captions-uri",
            Self::InvalidLanguage { .. } => "hls-media-invalid-language",
            Self::MissingLanguage { .. } => "hls-media-missing-language",
            Self::AccessibilitySubtitlesNotAutoselect { .. } => {
                "hls-media-accessibility-not-autoselect"
            }
            Self::AccessibilityCharacteristicsIncomplete { .. } => {
                "hls-media-accessibility-characteristics"
            }
            Self::ForcedNotAutoselect { .. } => "hls-media-forced-not-autoselect",
            Self::GroupTypeMismatch { .. } => "hls-media-group-type-mismatch",
            Self::GroupMembersDiffer { .. } => "hls-media-group-members-differ",
            Self::DanglingGroup { .. } => "hls-media-dangling-group",
            Self::ClosedCaptionsNoneMixed { .. } => "hls-media-cc-none-mixed",
            Self::AutoselectNotDistinct { .. } => "hls-media-autoselect-not-distinct",
        }
    }

    /// One-based line number of the tag the finding names.
    #[must_use]
    pub const fn line_no(&self) -> usize {
        match self {
            Self::MissingType { line_no }
            | Self::InvalidType { line_no, .. }
            | Self::MissingGroupId { line_no }
            | Self::MissingName { line_no }
            | Self::DuplicateName { line_no, .. }
            | Self::DuplicateDefault { line_no }
            | Self::DefaultWithoutAutoselect { line_no }
            | Self::ForcedOnNonSubtitles { line_no }
            | Self::MissingInstreamId { line_no }
            | Self::InvalidInstreamId { line_no, .. }
            | Self::InvalidOtherInstreamId { line_no, .. }
            | Self::ClosedCaptionsUri { line_no }
            | Self::InvalidLanguage { line_no, .. }
            | Self::MissingLanguage { line_no }
            | Self::AccessibilitySubtitlesNotAutoselect { line_no }
            | Self::AccessibilityCharacteristicsIncomplete { line_no }
            | Self::ForcedNotAutoselect { line_no }
            | Self::GroupTypeMismatch { line_no, .. }
            | Self::GroupMembersDiffer { line_no, .. }
            | Self::DanglingGroup { line_no, .. }
            | Self::ClosedCaptionsNoneMixed { line_no }
            | Self::AutoselectNotDistinct { line_no } => *line_no,
        }
    }
}

broadcast_core::impl_spec_display!(MasterValidationDiagnostic);

#[derive(Debug, Clone)]
struct RenditionView {
    line_no: usize,
    media_type: Option<MediaType>,
    group_id: Option<String>,
    name: Option<String>,
    language: Option<String>,
    assoc_language: Option<String>,
    default: bool,
    autoselect: bool,
    autoselect_present: bool,
    forced: bool,
    instream_id: Option<String>,
    uri: Option<String>,
    characteristics: Vec<String>,
}

#[derive(Debug, Clone)]
struct VariantView {
    line_no: usize,
    audio: Option<String>,
    video: Option<String>,
    subtitles: Option<String>,
    closed_captions: Option<String>,
}
/// A validation-oriented read of a Multivariant Playlist: the typed
/// renditions and variants that could be read, plus one diagnostic per
/// broken §4.4.6.1/§4.4.6.1.1/§4.4.6.2 rule.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct MasterValidation {
    /// The parsed renditions that had a usable `TYPE`, `GROUP-ID` and `NAME`.
    pub renditions: Vec<crate::MediaRendition>,
    /// Every rule violation found, in source order where applicable.
    pub diagnostics: Vec<MasterValidationDiagnostic>,
}

impl MasterValidation {
    /// Read `input` under the caller's parse bounds and collect
    /// alternate-rendition rule violations.
    ///
    /// # Errors
    ///
    /// [`crate::Error::TooLarge`] when `input` exceeds the caller's bound, and
    /// [`crate::Error::HlsParse`] for an attribute list this crate cannot
    /// read at all (an unterminated quoted string or a repeated attribute).
    pub fn parse(input: &str, limits: &crate::limits::Limits) -> Result<Self> {
        if input.len() > limits.max_playlist_bytes {
            return Err(crate::Error::TooLarge {
                what: "playlist bytes",
                len: input.len(),
                max: limits.max_playlist_bytes,
            });
        }
        let mut views = Vec::new();
        let mut variants = Vec::new();
        let mut diagnostics = Vec::new();
        for (index, raw_line) in input.lines().enumerate() {
            let line_no = index + 1;
            let line = raw_line.trim();
            if let Some(rest) = line.strip_prefix(MEDIA_PREFIX) {
                let (attrs, quoted) = crate::parse_attribute_list_strict(rest)?;
                views.push(read_rendition(line_no, &attrs, &quoted, &mut diagnostics));
            } else if line.starts_with(STREAM_INF_PREFIX) {
                let (attrs, _) =
                    crate::parse_attribute_list_strict(line.trim_start_matches(STREAM_INF_PREFIX))?;
                variants.push(read_variant(line_no, &attrs));
            }
        }
        check_groups(&views, &mut diagnostics);
        check_variants(&variants, &views, &mut diagnostics);
        let renditions = views
            .into_iter()
            .filter_map(|v| typed_rendition(&v))
            .collect();
        Ok(Self {
            renditions,
            diagnostics,
        })
    }
}

const MEDIA_PREFIX: &str = "#EXT-X-MEDIA:";
const STREAM_INF_PREFIX: &str = "#EXT-X-STREAM-INF:";
const CC_NONE: &str = "NONE";
const ACCESSIBILITY_DIALOG: &str = "public.accessibility.transcribes-spoken-dialog";
const ACCESSIBILITY_SOUND: &str = "public.accessibility.describes-music-and-sound";
const CLOSED_CAPTION_SERVICE: &str = "SERVICE";
const CC_FIRST: u8 = 1;
const CC_LAST: u8 = 4;
const SERVICE_LAST: u8 = 63;
const LANGUAGE_TAG_MIN_LEN: usize = 2;
const LANGUAGE_TAG_MAX_LEN: usize = 8;
fn read_rendition(
    line_no: usize,
    attrs: &BTreeMap<String, String>,
    quoted: &BTreeSet<String>,
    diagnostics: &mut Vec<MasterValidationDiagnostic>,
) -> RenditionView {
    let media_type = match attrs.get("TYPE").map(String::as_str) {
        None => {
            diagnostics.push(MasterValidationDiagnostic::MissingType { line_no });
            None
        }
        Some("AUDIO") => Some(MediaType::Audio),
        Some("VIDEO") => Some(MediaType::Video),
        Some("SUBTITLES") => Some(MediaType::Subtitles),
        Some("CLOSED-CAPTIONS") => Some(MediaType::ClosedCaptions),
        Some(value) => {
            diagnostics.push(MasterValidationDiagnostic::InvalidType {
                line_no,
                value: value.into(),
            });
            None
        }
    };
    let group_id = attrs.get("GROUP-ID").cloned();
    if group_id.is_none() {
        diagnostics.push(MasterValidationDiagnostic::MissingGroupId { line_no });
    }
    let name = attrs.get("NAME").cloned();
    if name.is_none() {
        diagnostics.push(MasterValidationDiagnostic::MissingName { line_no });
    }
    for attribute in ["LANGUAGE", "ASSOC-LANGUAGE"] {
        if let Some(value) = attrs.get(attribute)
            && !is_bcp47_language_tag(value)
        {
            diagnostics.push(MasterValidationDiagnostic::InvalidLanguage {
                line_no,
                attribute: if attribute == "LANGUAGE" {
                    "LANGUAGE"
                } else {
                    "ASSOC-LANGUAGE"
                },
                value: value.clone(),
            });
        }
    }
    if media_type.is_some_and(|t| t != MediaType::Video) && !attrs.contains_key("LANGUAGE") {
        diagnostics.push(MasterValidationDiagnostic::MissingLanguage { line_no });
    }
    let default = attrs.get("DEFAULT").is_some_and(|v| v == "YES");
    let autoselect_present = attrs.contains_key("AUTOSELECT");
    let autoselect = attrs.get("AUTOSELECT").is_some_and(|v| v == "YES");
    if default && autoselect_present && !autoselect {
        diagnostics.push(MasterValidationDiagnostic::DefaultWithoutAutoselect { line_no });
    }
    let forced = attrs.get("FORCED").is_some_and(|v| v == "YES");
    if forced && media_type != Some(MediaType::Subtitles) {
        diagnostics.push(MasterValidationDiagnostic::ForcedOnNonSubtitles { line_no });
    }
    if media_type == Some(MediaType::Subtitles) && forced && !autoselect {
        diagnostics.push(MasterValidationDiagnostic::ForcedNotAutoselect { line_no });
    }
    let uri = attrs.get("URI").cloned();
    if media_type == Some(MediaType::ClosedCaptions) && uri.is_some() {
        diagnostics.push(MasterValidationDiagnostic::ClosedCaptionsUri { line_no });
    }
    let instream_id = attrs.get("INSTREAM-ID").cloned();
    if let Some(value) = &instream_id {
        if media_type == Some(MediaType::ClosedCaptions) {
            if !is_cc_instream_id(value) {
                diagnostics.push(MasterValidationDiagnostic::InvalidInstreamId {
                    line_no,
                    value: value.clone(),
                });
            }
        } else if !is_other_instream_id(value) {
            diagnostics.push(MasterValidationDiagnostic::InvalidOtherInstreamId {
                line_no,
                value: value.clone(),
            });
        }
    } else if media_type == Some(MediaType::ClosedCaptions) {
        diagnostics.push(MasterValidationDiagnostic::MissingInstreamId { line_no });
    }
    let characteristics: Vec<String> = attrs
        .get("CHARACTERISTICS")
        .map(|v| v.split(',').map(str::trim).map(String::from).collect())
        .unwrap_or_default();
    if media_type == Some(MediaType::Subtitles)
        && characteristics.iter().any(|c| c == ACCESSIBILITY_DIALOG)
        && characteristics.iter().any(|c| c == ACCESSIBILITY_SOUND)
        && !autoselect
    {
        diagnostics
            .push(MasterValidationDiagnostic::AccessibilitySubtitlesNotAutoselect { line_no });
    }
    if media_type == Some(MediaType::Subtitles)
        && characteristics.iter().any(|c| c == ACCESSIBILITY_DIALOG)
            != characteristics.iter().any(|c| c == ACCESSIBILITY_SOUND)
    {
        diagnostics
            .push(MasterValidationDiagnostic::AccessibilityCharacteristicsIncomplete { line_no });
    }
    let _ = quoted;
    RenditionView {
        line_no,
        media_type,
        group_id,
        name,
        language: attrs.get("LANGUAGE").cloned(),
        assoc_language: attrs.get("ASSOC-LANGUAGE").cloned(),
        default,
        autoselect,
        autoselect_present,
        forced,
        instream_id,
        uri,
        characteristics,
    }
}
fn is_bcp47_language_tag(value: &str) -> bool {
    let mut subtags = value.split('-');
    let Some(primary) = subtags.next() else {
        return false;
    };
    let primary_ok = primary.len() >= LANGUAGE_TAG_MIN_LEN
        && primary.len() <= LANGUAGE_TAG_MAX_LEN
        && primary.bytes().all(|byte| byte.is_ascii_alphabetic());
    primary_ok
        && subtags.into_iter().all(|subtag| {
            !subtag.is_empty()
                && subtag.len() <= LANGUAGE_TAG_MAX_LEN
                && subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

fn is_cc_instream_id(value: &str) -> bool {
    if let Some(number) = value.strip_prefix("CC") {
        return number.len() == 1
            && number.bytes().all(|byte| byte.is_ascii_digit())
            && number
                .parse::<u8>()
                .is_ok_and(|n| (CC_FIRST..=CC_LAST).contains(&n));
    }
    if let Some(number) = value.strip_prefix(CLOSED_CAPTION_SERVICE) {
        return !number.is_empty()
            && !number.starts_with('0')
            && number.bytes().all(|byte| byte.is_ascii_digit())
            && number.parse::<u8>().is_ok_and(|n| n <= SERVICE_LAST);
    }
    false
}

fn is_other_instream_id(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.')
}

fn read_variant(line_no: usize, attrs: &BTreeMap<String, String>) -> VariantView {
    VariantView {
        line_no,
        audio: attrs.get("AUDIO").cloned(),
        video: attrs.get("VIDEO").cloned(),
        subtitles: attrs.get("SUBTITLES").cloned(),
        closed_captions: attrs.get("CLOSED-CAPTIONS").cloned(),
    }
}

fn typed_rendition(view: &RenditionView) -> Option<crate::MediaRendition> {
    let media_type = view.media_type?;
    let mut rendition = crate::MediaRendition {
        media_type,
        uri: view.uri.clone(),
        group_id: view.group_id.clone()?,
        language: view.language.clone(),
        assoc_language: view.assoc_language.clone(),
        name: view.name.clone()?,
        stable_rendition_id: None,
        default: view.default,
        autoselect: view.autoselect,
        forced: view.forced,
        instream_id: view.instream_id.as_deref().map(|value| {
            if media_type == MediaType::ClosedCaptions {
                crate::InstreamId::parse_closed_captions(value)
                    .unwrap_or_else(|_| crate::InstreamId::Other(value.into()))
            } else {
                crate::InstreamId::Other(value.into())
            }
        }),
        bit_depth: None,
        sample_rate: None,
        characteristics: view.characteristics.clone(),
        channels: None,
        extra_attrs: Vec::new(),
    };
    if !view.autoselect_present && view.default {
        rendition.autoselect = true;
    }
    Some(rendition)
}
fn check_groups(views: &[RenditionView], diagnostics: &mut Vec<MasterValidationDiagnostic>) {
    let mut names: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut defaults: BTreeSet<String> = BTreeSet::new();
    let mut group_types: BTreeMap<String, MediaType> = BTreeMap::new();
    let mut members: BTreeMap<(&'static str, String), BTreeSet<String>> = BTreeMap::new();
    for view in views {
        let Some(group) = view.group_id.as_deref() else {
            continue;
        };
        if let Some(media_type) = view.media_type {
            if let Some(first) = group_types.get(group) {
                if *first != media_type {
                    diagnostics.push(MasterValidationDiagnostic::GroupTypeMismatch {
                        line_no: view.line_no,
                        group_id: group.into(),
                    });
                }
            } else {
                group_types.insert(group.into(), media_type);
            }
            members
                .entry((media_type.name(), group.into()))
                .or_default()
                .insert(view.name.clone().unwrap_or_default());
        }
        if let Some(name) = &view.name
            && names
                .insert((group.into(), name.clone()), view.line_no)
                .is_some()
        {
            diagnostics.push(MasterValidationDiagnostic::DuplicateName {
                line_no: view.line_no,
                name: name.clone(),
            });
        }
        if view.default && !defaults.insert(group.into()) {
            diagnostics.push(MasterValidationDiagnostic::DuplicateDefault {
                line_no: view.line_no,
            });
        }
    }
    let mut by_type: BTreeMap<&'static str, Vec<(String, BTreeSet<String>)>> = BTreeMap::new();
    for ((media_type, group), set) in &members {
        by_type
            .entry(media_type)
            .or_default()
            .push((group.clone(), set.clone()));
    }
    for groups in by_type.values() {
        for (group, named) in groups {
            let differs = groups
                .iter()
                .any(|(other, others)| other != group && others != named);
            if differs {
                diagnostics.push(MasterValidationDiagnostic::GroupMembersDiffer {
                    line_no: views
                        .iter()
                        .find(|v| v.group_id.as_deref() == Some(group.as_str()))
                        .map_or(1, |v| v.line_no),
                    group_id: group.clone(),
                });
            }
        }
    }
    let mut autoselects: BTreeMap<(String, String, String, bool, Vec<String>), usize> =
        BTreeMap::new();
    for view in views {
        if !view.autoselect {
            continue;
        }
        let key = (
            view.group_id.clone().unwrap_or_default(),
            view.language.clone().unwrap_or_default(),
            view.assoc_language.clone().unwrap_or_default(),
            view.forced,
            view.characteristics.clone(),
        );
        if autoselects.insert(key, view.line_no).is_some() {
            diagnostics.push(MasterValidationDiagnostic::AutoselectNotDistinct {
                line_no: view.line_no,
            });
        }
    }
}
fn check_variants(
    variants: &[VariantView],
    views: &[RenditionView],
    diagnostics: &mut Vec<MasterValidationDiagnostic>,
) {
    let group_exists = |group: &str, media_type: MediaType| {
        views.iter().any(|view| {
            view.group_id.as_deref() == Some(group) && view.media_type == Some(media_type)
        })
    };
    let has_none = variants
        .iter()
        .any(|v| v.closed_captions.as_deref() == Some(CC_NONE));
    for variant in variants {
        let named = [
            (MediaType::Audio, variant.audio.as_deref()),
            (MediaType::Video, variant.video.as_deref()),
            (MediaType::Subtitles, variant.subtitles.as_deref()),
            (
                MediaType::ClosedCaptions,
                variant
                    .closed_captions
                    .as_deref()
                    .filter(|group| *group != CC_NONE),
            ),
        ];
        for (media_type, group) in named {
            if let Some(group) = group
                && !group_exists(group, media_type)
            {
                diagnostics.push(MasterValidationDiagnostic::DanglingGroup {
                    line_no: variant.line_no,
                    media_type,
                    group_id: group.into(),
                });
            }
        }
        if has_none && variant.closed_captions.as_deref() != Some(CC_NONE) {
            diagnostics.push(MasterValidationDiagnostic::ClosedCaptionsNoneMixed {
                line_no: variant.line_no,
            });
        }
    }
}

impl MasterValidationDiagnostic {
    /// Human-readable explanation, with its specification clause.
    #[must_use]
    pub fn message(&self) -> alloc::string::String {
        use MasterValidationDiagnostic as D;
        match self {
            D::MissingType { .. } => "EXT-X-MEDIA must carry TYPE — RFC 8216bis §4.4.6.1".into(),
            D::InvalidType { value, .. } => alloc::format!(
                "EXT-X-MEDIA TYPE={value:?} is not AUDIO, VIDEO, SUBTITLES or CLOSED-CAPTIONS — §4.4.6.1"
            ),
            D::MissingGroupId { .. } => {
                "EXT-X-MEDIA must carry GROUP-ID — §4.4.6.1".into()
            }
            D::MissingName { .. } => "EXT-X-MEDIA must carry NAME — §4.4.6.1".into(),
            D::DuplicateName { name, .. } => alloc::format!(
                "Two members of one rendition group share NAME={name:?} — §4.4.6.1.1"
            ),
            D::DuplicateDefault { .. } => {
                "A rendition group has more than one DEFAULT=YES member — §4.4.6.1.1".into()
            }
            D::DefaultWithoutAutoselect { .. } => {
                "AUTOSELECT=NO with DEFAULT=YES — §4.4.6.1".into()
            }
            D::ForcedOnNonSubtitles { .. } => {
                "FORCED is only allowed on TYPE=SUBTITLES — §4.4.6.1".into()
            }
            D::MissingInstreamId { .. } => {
                "INSTREAM-ID is required for TYPE=CLOSED-CAPTIONS — §4.4.6.1".into()
            }
            D::InvalidInstreamId { value, .. } => alloc::format!(
                "INSTREAM-ID={value:?} is not CC1..CC4 or SERVICE1..SERVICE63 — §4.4.6.1"
            ),
            D::InvalidOtherInstreamId { value, .. } => alloc::format!(
                "INSTREAM-ID={value:?} carries characters outside [A-Za-z0-9.] — §4.4.6.1"
            ),
            D::ClosedCaptionsUri { .. } => {
                "URI must not appear on TYPE=CLOSED-CAPTIONS — §4.4.6.1".into()
            }
            D::InvalidLanguage {
                attribute, value, ..
            } => alloc::format!(
                "{attribute}={value:?} is not a language tag — §4.4.6.1 (RFC 5646)"
            ),
            D::MissingLanguage { .. } => {
                "Apple HLS authoring specification item 8.10 requires LANGUAGE on every non-VIDEO rendition".into()
            }
            D::AccessibilitySubtitlesNotAutoselect { .. } => {
                "Apple item 4.6 requires AUTOSELECT=YES on a deaf/hard-of-hearing subtitle rendition".into()
            }
            D::AccessibilityCharacteristicsIncomplete { .. } => {
                "Apple item 4.5 requires both accessibility characteristics on a deaf/hard-of-hearing subtitle rendition".into()
            }
            D::ForcedNotAutoselect { .. } => {
                "Apple item 5.11: forced subtitles should have AUTOSELECT=YES".into()
            }
            D::GroupTypeMismatch { group_id, .. } => alloc::format!(
                "Rendition group {group_id:?} has members with different TYPE values — §4.4.6.1.1"
            ),
            D::GroupMembersDiffer { group_id, .. } => alloc::format!(
                "Two groups of the same TYPE have different member sets ({group_id:?}) — §4.4.6.1.1"
            ),
            D::DanglingGroup {
                media_type,
                group_id,
                ..
            } => alloc::format!(
                "{} group {group_id:?} is not declared by EXT-X-MEDIA — §4.4.6.2",
                media_type.name()
            ),
            D::ClosedCaptionsNoneMixed { .. } => {
                "CLOSED-CAPTIONS=NONE must appear on all variants or none — §4.4.6.2".into()
            }
            D::AutoselectNotDistinct { .. } => {
                "Two AUTOSELECT=YES members of one group have identical selection attributes — §4.4.6.1.1".into()
            }
        }
    }
}
