//! The typed form of a track fact: the names, numbers and units of what a
//! track's header states, the JSON counterpart of the text finding.
//!
//! A [`TrackFact`] is what [`Report`](crate::Report) carries beside the
//! finding (in the JSON report under `facts`); the text report prints the
//! sentence in the finding. The units are in the field names:
//! `*_cd_m2` is candelas per square metre, `*_bps` bits per second,
//! `*_bits` bits, and the chromaticity coordinates are CIE 1931 `x`/`y`.

use alloc::string::String;

use crate::report::Location;

/// One fact a track states, in its typed form.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct TrackFact {
    /// The stream the fact belongs to.
    pub location: Location,
    /// The rule id of the finding that carries the sentence.
    pub rule_id: String,
    /// The typed fields.
    pub value: TrackFactValue,
}

impl Eq for TrackFact {}

impl TrackFact {
    /// A fact of `rule_id` at `location`.
    #[must_use]
    pub fn new(location: Location, rule_id: impl Into<String>, value: TrackFactValue) -> Self {
        Self {
            location,
            rule_id: rule_id.into(),
            value,
        }
    }
}

/// The typed fields of one kind of track fact.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "kind", rename_all = "snake_case"))]
pub enum TrackFactValue {
    /// The video profile and level of the sequence parameter set
    /// (`video-profile-level`).
    ProfileLevel(ProfileLevelFact),
    /// HDR10 static metadata (`hdr10-static-metadata`).
    Hdr10(Hdr10Fact),
    /// HLG from the alternative transfer characteristics SEI or the
    /// transfer characteristics 18 (`hdr-hlg`).
    Hlg(HlgFact),
    /// HDR10+ dynamic metadata present (`hdr10-plus`).
    Hdr10Plus,
    /// The field order of the first picture (`video-field-order`).
    FieldOrder(FieldOrderFact),
    /// A time code (`time-code`).
    TimeCode(TimeCodeFact),
    /// The AC-3 or E-AC-3 dialogue level (`ac3-dialogue-level`).
    DialogueLevel(DialogueLevelFact),
    /// The bit rate and buffer size of an HRD (`video-hrd`).
    Hrd(HrdFact),
    /// The DTS sampling rate, sample depth, stream construction and whether
    /// the asset is lossless (`dts-hd`).
    DtsHd(DtsHdFact),
}

impl Eq for TrackFactValue {}

/// `video-profile-level`: the wire codes and the names they stand for.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct ProfileLevelFact {
    /// `H.264`, `H.265` or `H.266`.
    pub codec: String,
    /// The profile name (`High`, `Main 10`, ...).
    pub profile: String,
    /// The profile code as written in the parameter set.
    pub profile_idc: u8,
    /// The level name (`4.0`, `1b`, `5.1`, ...).
    pub level: String,
    /// The level code as written in the parameter set.
    pub level_idc: u8,
    /// `Some("Main")` or `Some("High")` for H.265 and H.266; `None` for H.264.
    pub tier: Option<String>,
}

/// `hdr10-static-metadata`: whichever of the two messages are present.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct Hdr10Fact {
    /// The mastering display colour volume, when stated.
    pub mastering_display: Option<MasteringDisplayFact>,
    /// The content light level, when stated.
    pub content_light_level: Option<ContentLightLevelFact>,
}

impl Eq for Hdr10Fact {}

/// `mastering_display_colour_volume` in CIE 1931 coordinates and cd/m2.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct MasteringDisplayFact {
    /// `Some("BT.2020")` or `Some("P3-D65")` when the primaries are one of
    /// those two; `None` when only the numbers are stated.
    pub gamut: Option<String>,
    /// Red primary x.
    pub red_x: f64,
    /// Red primary y.
    pub red_y: f64,
    /// Green primary x.
    pub green_x: f64,
    /// Green primary y.
    pub green_y: f64,
    /// Blue primary x.
    pub blue_x: f64,
    /// Blue primary y.
    pub blue_y: f64,
    /// White point x.
    pub white_point_x: f64,
    /// White point y.
    pub white_point_y: f64,
    /// Minimum display luminance in cd/m2.
    pub min_luminance_cd_m2: f64,
    /// Maximum display luminance in cd/m2.
    pub max_luminance_cd_m2: f64,
}

impl Eq for MasteringDisplayFact {}

/// `content_light_level_info` in cd/m2.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct ContentLightLevelFact {
    /// The maximum content light level ("brightest pixel") in cd/m2.
    pub max_content_light_level_cd_m2: u32,
    /// The maximum picture average light level ("brightest frame average")
    /// in cd/m2.
    pub max_pic_average_light_level_cd_m2: u32,
}

/// `hdr-hlg`: the transfer characteristics that state High Dynamic Range in a
/// stream that names another transfer, or 18 directly.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct HlgFact {
    /// `preferred_transfer_characteristics` 18 (HLG).
    pub transfer_characteristics: u8,
    /// `true` when stated by the alternative transfer characteristics SEI
    /// message, `false` when by the colour description itself.
    pub from_sei: bool,
}

/// `video-field-order`: the scan and field order of the first picture.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct FieldOrderFact {
    /// `interlaced` or `progressive`.
    pub scan: String,
    /// `Some("top field first")` or `Some("bottom field first")` when the
    /// field order is stated, `None` when it is not.
    pub field_order: Option<String>,
}

/// `time-code`: the fields of the first stated clock timestamp.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct TimeCodeFact {
    /// `hours_value`, when stated.
    pub hours: Option<u8>,
    /// `minutes_value`, when stated.
    pub minutes: Option<u8>,
    /// `seconds_value`, when stated.
    pub seconds: Option<u8>,
    /// `n_frames`.
    pub frames: u16,
    /// `true` for the drop-frame counting method (`counting_type` 4).
    pub drop_frame: bool,
}

/// `ac3-dialogue-level`: the coded `dialnorm` and the level it stands for.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct DialogueLevelFact {
    /// `AC-3` or `E-AC-3`.
    pub codec: String,
    /// The dialogue level in dB (`dialnorm` as a decoder applies it).
    pub dialogue_level_db: i8,
    /// The `dialnorm` code as written.
    pub dialnorm: u8,
}

/// `dts-hd`: the DTS Specific box's sampling rate, sample depth, stream
/// construction and lossless extension.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct DtsHdFact {
    /// `dtsc`, `dtsh`, `dtsl` or `dtse`.
    pub codec: String,
    /// `DTSSamplingFrequency` in Hz.
    pub sampling_frequency_hz: u32,
    /// `pcmSampleDepth` in bits.
    pub pcm_sample_depth: u8,
    /// `StreamConstruction` (ETSI TS 102 114 Table E-2).
    pub stream_construction: u8,
    /// Whether the lossless extension (XLL) is present (stream construction
    /// 14, 15, 16, 17 or 21 of Table E-2).
    pub lossless: bool,
}

/// `video-hrd`: one HRD's bit rate and buffer size.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub struct HrdFact {
    /// `NAL` or `VCL`.
    pub hrd: String,
    /// The CPB's maximum input bit rate (`BitRate`) in bits per second.
    pub bit_rate_bps: u64,
    /// The CPB size (`CpbSize`) in bits.
    pub cpb_size_bits: u64,
    /// Whether the delivery scheduler runs at a constant bit rate
    /// (`cbr_flag`).
    pub cbr: bool,
}
