//! Typed audio-track metadata recovered from a TS track's PMT `ES_info`
//! descriptor loop (issue #1162 R1).
//!
//! The loop is carried verbatim on [`TrackSpec::es_info_descriptors`]; this
//! module decodes the descriptors that identify *what an audio track is for*,
//! reusing `dvb-si`'s parsers (no second descriptor parser):
//!
//! - `ISO_639_language_descriptor` (ISO/IEC 13818-1 §2.6.18, tag `0x0A`):
//!   repeated `ISO_639_language_code` + `audio_type` (§2.6.19 Table 2-60 /
//!   ETSI EN 300 468 §6.2.22).
//! - DVB `supplementary_audio_descriptor` (ETSI EN 300 468 §6.4.11, extension
//!   descriptor tag `0x7F`, `descriptor_tag_extension` `0x06`): `mix_type`
//!   (Table 154), `editorial_classification` (Table 155), optional language.
//! - DVB `AAC_descriptor` (ETSI EN 300 468 Annex H §H.2.1, tag `0x7C`): its
//!   `AAC_type` is a Table 26 `component_type` (`stream_content` `0x6`). Only
//!   the HE-AAC v2 rows (`0x43`..`0x46`, `0x49`, `0x4A`) are acted on: v2 means
//!   Parametric Stereo, which always rides on SBR. The v1 rows (`0x01`, `0x03`,
//!   `0x05`, `0x40`..`0x42`, `0x47`, `0x48`, `0xA0`) carry Table 26 note 7,
//!   which says plain AAC-LC streams must use these same values too, so they do
//!   not show SBR is present and are deliberately not mapped.

use alloc::string::String;
use alloc::vec::Vec;

use dvb_si::descriptors::aac::AacComponentType;
use dvb_si::descriptors::any::{AnyDescriptor, parse_loop};
use dvb_si::descriptors::extension::ExtensionBody;
use dvb_si::descriptors::iso_639_language::AudioType as DvbAudioType;
use dvb_si::descriptors::subtitling::SubtitlingEntry;
use dvb_si::descriptors::teletext::TeletextEntry;

use super::TrackSpec;
use broadcast_bitstream::aac_asc::HeAacProfile;

/// Language code France 2 / TF1 use for their audio-description track.
const LANG_AUDIO_DESCRIPTION: &str = "qad";

/// `editorial_classification` values (ETSI EN 300 468 Table 155; `0x00` is
/// "main audio" per Annex J.4).
const EDITORIAL_MAIN: u8 = 0x00;
const EDITORIAL_AUDIO_DESCRIPTION: u8 = 0x01;
const EDITORIAL_CLEAN_AUDIO_HI: u8 = 0x02;
const EDITORIAL_SPOKEN_SUBTITLES: u8 = 0x03;
const EDITORIAL_PARAMETRIC: u8 = 0x04;
const EDITORIAL_GENERAL_AUDIENCE: u8 = 0x17;
const EDITORIAL_USER_DEFINED_MIN: u8 = 0x18;
const EDITORIAL_USER_DEFINED_MAX: u8 = 0x1F;

/// `audio_type` value of an `ISO_639_language_descriptor` entry — ISO/IEC
/// 13818-1 §2.6.19 Table 2-60.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum AudioType {
    /// `0x00` — undefined.
    Undefined,
    /// `0x01` — clean effects.
    CleanEffects,
    /// `0x02` — hearing impaired.
    HearingImpaired,
    /// `0x03` — visual impaired commentary.
    VisualImpairedCommentary,
    /// Any other value (user private `0x04..=0x7F`, DVB-extended `0x80..=0x84`,
    /// reserved), carried losslessly.
    Other(u8),
}

impl AudioType {
    fn from_dvb(t: DvbAudioType) -> Self {
        match t {
            DvbAudioType::Undefined => Self::Undefined,
            DvbAudioType::CleanEffects => Self::CleanEffects,
            DvbAudioType::HearingImpaired => Self::HearingImpaired,
            DvbAudioType::VisualImpairedCommentary => Self::VisualImpairedCommentary,
            other => Self::Other(other.to_u8()),
        }
    }

    /// Spec label.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::CleanEffects => "clean effects",
            Self::HearingImpaired => "hearing impaired",
            Self::VisualImpairedCommentary => "visual impaired commentary",
            Self::Other(_) => "other",
        }
    }
}
broadcast_core::impl_spec_display!(AudioType, Other);

/// `mix_type` — ETSI EN 300 468 Table 154.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum MixType {
    /// `0` — a dependent stream, to be mixed by the receiver with a separate
    /// complete and independent stream.
    Dependent,
    /// `1` — a complete and independent stream.
    Independent,
}

impl MixType {
    /// Spec label.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Dependent => "dependent",
            Self::Independent => "independent",
        }
    }
}
broadcast_core::impl_spec_display!(MixType);

/// `editorial_classification` — ETSI EN 300 468 Table 155 (value `0x00` is
/// "main audio" per Annex J.4's audio-purpose table).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum EditorialClassification {
    /// `0x00` — main audio (Annex J.4).
    MainAudio,
    /// `0x01` — audio description for the visually impaired.
    AudioDescription,
    /// `0x02` — clean audio for the hearing impaired.
    CleanAudioHearingImpaired,
    /// `0x03` — spoken subtitles for the visually impaired.
    SpokenSubtitles,
    /// `0x04` — dependent parametric data stream (not embedded).
    DependentParametricData,
    /// `0x17` — unspecific supplementary audio for the general audience.
    GeneralAudience,
    /// `0x18..=0x1F` — user defined.
    UserDefined(u8),
    /// `0x05..=0x16` — reserved for future use.
    Reserved(u8),
}

impl EditorialClassification {
    fn from_u8(v: u8) -> Self {
        match v {
            EDITORIAL_MAIN => Self::MainAudio,
            EDITORIAL_AUDIO_DESCRIPTION => Self::AudioDescription,
            EDITORIAL_CLEAN_AUDIO_HI => Self::CleanAudioHearingImpaired,
            EDITORIAL_SPOKEN_SUBTITLES => Self::SpokenSubtitles,
            EDITORIAL_PARAMETRIC => Self::DependentParametricData,
            EDITORIAL_GENERAL_AUDIENCE => Self::GeneralAudience,
            EDITORIAL_USER_DEFINED_MIN..=EDITORIAL_USER_DEFINED_MAX => Self::UserDefined(v),
            v => Self::Reserved(v),
        }
    }

    /// Spec label.
    pub fn name(&self) -> &'static str {
        match self {
            Self::MainAudio => "main audio",
            Self::AudioDescription => "audio description",
            Self::CleanAudioHearingImpaired => "clean audio for the hearing impaired",
            Self::SpokenSubtitles => "spoken subtitles",
            Self::DependentParametricData => "dependent parametric data",
            Self::GeneralAudience => "general audience supplementary audio",
            Self::UserDefined(_) => "user defined",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(EditorialClassification, UserDefined, Reserved);

/// What an audio track is for, derived from its PMT descriptors.
///
/// Broadcasters signal the same purpose in different places, so the role is a
/// documented heuristic over both descriptors, **not** a spec-defined field.
/// Rules, in priority order:
///
/// 1. [`AudioRole::AudioDescription`] when any of: an `audio_type` of
///    `0x03` (visual impaired commentary); a supplementary
///    `editorial_classification` of `0x01` (audio description for the
///    visually impaired); or an ISO 639 language code `qad` (the
///    locally-assigned code France 2 / TF1 use for their AD track, alongside
///    `editorial_classification = 0x01`).
/// 2. [`AudioRole::HearingImpaired`] when `audio_type = 0x02` (hearing
///    impaired, e.g. ORF) or `editorial_classification = 0x02` (clean audio
///    for the hearing impaired).
/// 3. [`AudioRole::Main`] when the loop identifies the track (a language entry
///    and/or a supplementary descriptor) and nothing above matched, and the
///    supplementary descriptor (if any) is `editorial_classification = 0x00`
///    (main audio, ETSI EN 300 468 Annex J.4). Notably `audio_type = 0x01`
///    (clean effects) does **not** imply non-main: ServusTV tags its main mix
///    that way, and Annex J.4 lists "main audio" as `audio_type` `0x00` or
///    `0x01`.
/// 4. [`AudioRole::Unknown`] otherwise: no descriptors, or a supplementary
///    classification that is none of the above (spoken subtitles, dependent
///    parametric data, general-audience supplementary audio, user-defined,
///    reserved).
///
/// Audio description wins over hearing impaired if a (malformed) loop signals
/// both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum AudioRole {
    /// The programme's main audio.
    Main,
    /// Audio description for the visually impaired.
    AudioDescription,
    /// Hearing-impaired / clean-audio service.
    HearingImpaired,
    /// Not determinable from the descriptors.
    Unknown,
}

impl AudioRole {
    /// Label.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::AudioDescription => "audio description",
            Self::HearingImpaired => "hearing impaired",
            Self::Unknown => "unknown",
        }
    }
}
broadcast_core::impl_spec_display!(AudioRole);

/// One `ISO_639_language_descriptor` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AudioLanguage {
    /// ISO 639-2 three-letter code, lower-cased (e.g. `"fre"`, `"qad"`).
    pub language: String,
    /// The entry's `audio_type`.
    pub audio_type: AudioType,
}

/// A decoded `supplementary_audio_descriptor` (ETSI EN 300 468 §6.4.11).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SupplementaryAudio {
    /// `mix_type` (Table 154).
    pub mix_type: MixType,
    /// `editorial_classification` (Table 155).
    pub editorial_classification: EditorialClassification,
    /// The descriptor's own language code, lower-cased, when present.
    pub language: Option<String>,
}

/// Typed audio metadata of one track; see [`TrackSpec::audio_metadata`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AudioMetadata {
    /// Every `ISO_639_language_descriptor` entry, in loop order.
    pub languages: Vec<AudioLanguage>,
    /// The first `supplementary_audio_descriptor`, if any.
    pub supplementary: Option<SupplementaryAudio>,
    /// Derived role (heuristic, see [`AudioRole`]).
    pub role: AudioRole,
    /// [`HeAacProfile::V2`] when the PMT `AAC_descriptor` declares an HE-AAC v2
    /// `component_type` (ETSI EN 300 468 Table 26), else `None`. Never `V1`:
    /// the v1 values are also what plain AAC-LC streams must signal (Table 26
    /// note 7), so they prove nothing.
    pub he_aac: Option<HeAacProfile>,
}

impl AudioMetadata {
    /// Decode a PMT `ES_info` descriptor loop. Malformed descriptors are
    /// skipped (never an error): this is best-effort metadata over a broadcast
    /// signal.
    pub fn from_es_info(es_info: &[u8]) -> Self {
        let mut languages = Vec::new();
        let mut supplementary = None;
        let mut he_aac = None;
        for d in parse_loop(es_info).flatten() {
            match d {
                AnyDescriptor::Aac(d) if he_aac.is_none() => {
                    he_aac = d
                        .extension
                        .and_then(|e| e.decoded_component_type())
                        .and_then(he_aac_of_component_type);
                }
                AnyDescriptor::Iso639Language(d) => {
                    languages.extend(languages_of(d.entries));
                }
                AnyDescriptor::Extension(x) => {
                    if let ExtensionBody::SupplementaryAudio(s) = x.body
                        && supplementary.is_none()
                    {
                        supplementary = Some(SupplementaryAudio {
                            mix_type: if s.mix_type {
                                MixType::Independent
                            } else {
                                MixType::Dependent
                            },
                            editorial_classification: EditorialClassification::from_u8(
                                s.editorial_classification,
                            ),
                            language: s
                                .iso_639_language_code
                                .map(|l| l.as_str().to_ascii_lowercase()),
                        });
                    }
                }
                _ => {}
            }
        }
        let role = derive_role(&languages, supplementary.as_ref());
        Self {
            languages,
            supplementary,
            role,
            he_aac,
        }
    }
}

fn he_aac_of_component_type(ct: AacComponentType) -> Option<HeAacProfile> {
    ct.v2.then_some(HeAacProfile::V2)
}

fn derive_role(languages: &[AudioLanguage], sup: Option<&SupplementaryAudio>) -> AudioRole {
    let editorial = sup.map(|s| s.editorial_classification);
    let lang_is_ad = languages
        .iter()
        .any(|l| l.language == LANG_AUDIO_DESCRIPTION)
        || sup
            .and_then(|s| s.language.as_deref())
            .is_some_and(|l| l == LANG_AUDIO_DESCRIPTION);
    if languages
        .iter()
        .any(|l| l.audio_type == AudioType::VisualImpairedCommentary)
        || editorial == Some(EditorialClassification::AudioDescription)
        || lang_is_ad
    {
        return AudioRole::AudioDescription;
    }
    if languages
        .iter()
        .any(|l| l.audio_type == AudioType::HearingImpaired)
        || editorial == Some(EditorialClassification::CleanAudioHearingImpaired)
    {
        return AudioRole::HearingImpaired;
    }
    let identified = !languages.is_empty() || sup.is_some();
    match editorial {
        None | Some(EditorialClassification::MainAudio) if identified => AudioRole::Main,
        _ => AudioRole::Unknown,
    }
}

/// Decode a PMT `ES_info` descriptor loop into its language entries.
fn languages_of(
    entries: Vec<dvb_si::descriptors::iso_639_language::LanguageEntry>,
) -> Vec<AudioLanguage> {
    entries
        .into_iter()
        .map(|e| AudioLanguage {
            language: e.language_code.as_str().to_ascii_lowercase(),
            audio_type: AudioType::from_dvb(e.audio_type),
        })
        .collect()
}

fn languages_from_es_info(es_info: &[u8]) -> Vec<AudioLanguage> {
    parse_loop(es_info)
        .flatten()
        .filter_map(|d| match d {
            AnyDescriptor::Iso639Language(d) => Some(languages_of(d.entries)),
            _ => None,
        })
        .flatten()
        .collect()
}

fn loop_has_tag(es_info: &[u8], tag: u8) -> bool {
    mpeg_ts::descriptor_loop::RawDescriptorLoop::new(es_info)
        .entries()
        .filter_map(core::result::Result::ok)
        .any(|entry| entry.tag == tag)
}

fn subtitling_from_es_info(es_info: &[u8]) -> Vec<SubtitlingEntry> {
    parse_loop(es_info)
        .flatten()
        .filter_map(|d| match d {
            AnyDescriptor::Subtitling(s) => Some(s.entries),
            _ => None,
        })
        .flatten()
        .collect()
}

fn teletext_from_es_info(es_info: &[u8]) -> Vec<TeletextEntry> {
    parse_loop(es_info)
        .flatten()
        .filter_map(|d| match d {
            AnyDescriptor::Teletext(s) => Some(s.entries),
            _ => None,
        })
        .flatten()
        .collect()
}

impl TrackSpec {
    /// This track with its AAC-LC config rewritten as explicit HE-AAC
    /// signalling ([`CodecConfig::with_explicit_he_aac`](super::CodecConfig::with_explicit_he_aac)).
    /// The media timescale becomes the SBR output rate (twice the core rate),
    /// as Apple's encoder writes it in `mdhd` and `mp4a`; samples already cut
    /// against this spec must follow with the same call on the whole track, or
    /// [`Sample::rescale_timescale`](super::Sample::rescale_timescale). The
    /// track id, PID and descriptor loop are unchanged.
    pub fn with_explicit_he_aac(mut self, profile: HeAacProfile) -> crate::error::Result<Self> {
        self.config = self.config.with_explicit_he_aac(profile)?;
        if let Some(output_hz) = self.config.audio_sample_rate() {
            self.timescale = broadcast_core::timescale::Timescale::try_new(output_hz)?;
        }
        Ok(self)
    }

    /// Typed audio metadata decoded from [`Self::es_info_descriptors`]
    /// (language(s), `audio_type`, supplementary-audio signalling, derived
    /// [`AudioRole`]). Empty with [`AudioRole::Unknown`] for a non-TS source
    /// or a loop carrying none of those descriptors.
    pub fn audio_metadata(&self) -> AudioMetadata {
        AudioMetadata::from_es_info(&self.es_info_descriptors)
    }

    /// Every `subtitling_descriptor` (ETSI EN 300 468 §6.2.41) entry of
    /// [`Self::es_info_descriptors`], in loop order. Empty when the loop
    /// carries none.
    pub fn subtitling_entries(&self) -> Vec<SubtitlingEntry> {
        subtitling_from_es_info(&self.es_info_descriptors)
    }

    /// Every `teletext_descriptor` (ETSI EN 300 468 §6.2.43) entry of
    /// [`Self::es_info_descriptors`], in loop order. Empty when the loop
    /// carries none.
    pub fn teletext_entries(&self) -> Vec<TeletextEntry> {
        teletext_from_es_info(&self.es_info_descriptors)
    }
}

impl AudioMetadata {
    /// Decode the `ISO_639_language_descriptor` entries of a PMT `ES_info`
    /// descriptor loop into their language and `audio_type` pairs, in loop
    /// order. Malformed descriptors are skipped. Empty when the loop carries
    /// none.
    #[must_use]
    pub fn languages_from_es_info(es_info: &[u8]) -> Vec<AudioLanguage> {
        languages_from_es_info(es_info)
    }
}

/// Typed component metadata recovered from a PMT elementary-stream entry's
/// `ES_info` descriptor loop: the descriptors a player's track picker needs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ComponentMetadata {
    subtitling: Vec<SubtitlingEntry>,
    teletext: Vec<TeletextEntry>,
    languages: Vec<AudioLanguage>,
    es_info: Vec<u8>,
}

impl ComponentMetadata {
    /// Decode a PMT `ES_info` descriptor loop. Malformed descriptors are
    /// skipped (never an error): this is best-effort metadata over a broadcast
    /// signal.
    pub fn from_es_info(es_info: &[u8]) -> Self {
        Self {
            subtitling: subtitling_from_es_info(es_info),
            teletext: teletext_from_es_info(es_info),
            languages: languages_from_es_info(es_info),
            es_info: es_info.to_vec(),
        }
    }

    /// Every `subtitling_descriptor` (ETSI EN 300 468 §6.2.41) entry, in loop
    /// order.
    pub fn subtitling(&self) -> &[SubtitlingEntry] {
        &self.subtitling
    }

    /// Every `teletext_descriptor` (ETSI EN 300 468 §6.2.43) entry, in loop
    /// order.
    pub fn teletext(&self) -> &[TeletextEntry] {
        &self.teletext
    }

    /// Every `ISO_639_language_descriptor` (ISO/IEC 13818-1 §2.6.18) entry as
    /// a language code and `audio_type` pair, in loop order.
    pub fn languages(&self) -> &[AudioLanguage] {
        &self.languages
    }

    /// Whether the loop carries a descriptor with `tag`.
    pub fn has_descriptor(&self, tag: u8) -> bool {
        loop_has_tag(&self.es_info, tag)
    }
}
