//! `TrackFactsCheck` — the header facts a track states, as `Info` findings.
//!
//! The facts are the ones `broadcast-bitstream` reads from the headers and
//! SEI messages: HDR (HLG from the alternative transfer characteristics SEI,
//! HDR10 static metadata, HDR10+ presence), the video profile and level, the
//! field order of the first picture, a time code, the AC-3 / E-AC-3 dialogue
//! level and the bit rate and buffer size an HRD states. A fact is reported
//! only when the stream states it: a track that states none of them yields no
//! finding.
//!
//! The finding's `message` is written for a person (`H.264 High profile,
//! level 4.0`, `HDR10: mastered for 0.0001 to 1000 cd/m², ...`, `time code
//! 12:23:29:10`); its typed fields travel beside it in the report
//! ([`TrackFact`](crate::TrackFact), the JSON report's `facts`).
//!
//! The same facts are emitted for an MP4 file by [`crate::check_mp4_file`]
//! through [`emit_spec_facts`] and [`emit_sample_facts`], so the text report
//! and `--json` carry them for both input kinds. Rule ids: `hdr-hlg`,
//! `hdr10-static-metadata`, `hdr10-plus`, `video-profile-level`,
//! `video-field-order`, `time-code`, `ac3-dialogue-level`, `video-hrd`.

use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use mpeg_ts::pid::Pid;

use broadcast_bitstream::Findings;
use broadcast_bitstream::interlace::{PicStruct, PictureFacts};
use broadcast_bitstream::nal::{NalCodec, nal_unit_type};
use broadcast_bitstream::timecode::{
    ClockTimestamp, CountingType, picture_timing_from_avc_sei_nal, time_codes_from_hevc_sei_nal,
};
use broadcast_core::ids::TrackId;
use isobmff::hdr_boxes::{ContentLightLevel, MasteringDisplayColourVolume};
use transmux::{CodecConfig, DemuxEvent, Sample, StreamingTsDemux, TrackSpec, TsDemuxLimits};

use crate::report::{Finding, Location, Severity};
use crate::track_fact::{
    ContentLightLevelFact, DialogueLevelFact, DtsHdFact, FieldOrderFact, Hdr10Fact, HlgFact,
    HrdFact, MasteringDisplayFact, ProfileLevelFact, TimeCodeFact, TrackFactValue,
};
use crate::{Diagnostic, DiagnosticScan, PmtStreamIndex, Report};

/// `preferred_transfer_characteristics` of HLG (ITU-T H.264 D.2.32 / H.265
/// D.3.38; ETSI TS 101 154 V2.10.1 §5.14.4.4.2.1).
const HLG_TRANSFER_CODE: u8 = 18;

/// Index of the green primary in `mdcv` `display_primaries` (H.265 D.2.28).
const GREEN_PRIMARY: usize = 0;
/// Index of the blue primary in `mdcv` `display_primaries` (H.265 D.2.28).
const BLUE_PRIMARY: usize = 1;
/// Index of the red primary in `mdcv` `display_primaries` (H.265 D.2.28).
const RED_PRIMARY: usize = 2;

/// `mdcv` chromaticity units per 1.0: 50000 (H.265 D.3.28).
const MDCV_CHROMATICITY_UNITS: f64 = 50_000.0;
/// `mdcv` luminance units per cd/m2: 10000 (H.265 D.3.28).
const MDCV_LUMINANCE_UNITS: f64 = 10_000.0;
/// Primaries of a mastering display: red, green and blue.
const PRIMARY_COUNT: usize = 3;
/// Decimal places the `mdcv` cd/m2 luminances are written with.
const CD_M2_DECIMALS: usize = 4;
/// H.264 `profile_idc` of the Main profile (ITU-T H.264 Table A-1 note,
/// §A.2.2).
const AVC_PROFILE_MAIN: u8 = 77;
/// H.264 `profile_idc` of the Extended profile (ITU-T H.264 §A.2.3).
const AVC_PROFILE_EXTENDED: u8 = 88;
/// H.264 `level_idc` is ten times the level number (ITU-T H.264 §A.3.1).
const AVC_LEVEL_IDC_PER_LEVEL: u8 = 10;
/// The BT.2020 primaries in `mdcv` units in R, G, B order (ITU-T H.273
/// Table 2: 0.708,0.292 / 0.170,0.797 / 0.131,0.046).
const BT2020_PRIMARIES: [(u16, u16); 3] = [(35_400, 14_600), (8_500, 39_850), (6_550, 2_300)];
/// The P3-D65 primaries in `mdcv` units in R, G, B order (SMPTE RP 431-2
/// primaries: 0.680,0.320 / 0.265,0.690 / 0.150,0.060).
const P3D65_PRIMARIES: [(u16, u16); 3] = [(34_000, 16_000), (13_250, 34_500), (7_500, 3_000)];
/// `constraint_set3_flag` in the H.264 constraint-flags byte (ITU-T H.264
/// §7.3.2.1.1).
const CONSTRAINT_SET3_MASK: u8 = 0x10;
/// `constraint_set1_flag` in the H.264 constraint-flags byte (ITU-T H.264
/// §7.3.2.1.1).
const CONSTRAINT_SET1_MASK: u8 = 0x40;
/// H.264 `level_idc` that names level 1b for the Baseline, Main and Extended
/// profiles with `constraint_set3_flag` set (ITU-T H.264 §A.3.1).
const AVC_LEVEL_1B_WITH_SET3: u8 = 11;
/// H.264 `level_idc` that names level 1b for the High profiles (ITU-T H.264
/// §A.3.2).
const AVC_LEVEL_1B_HIGH: u8 = 9;
/// H.264 `profile_idc` of the Baseline profile; with `constraint_set1_flag`
/// it is the Constrained Baseline profile (ITU-T H.264 §A.2.1.1).
const AVC_PROFILE_BASELINE: u8 = 66;
/// H.265 `general_level_idc` is 30 times the level number (ITU-T H.265
/// §A.3.2).
const HEVC_LEVEL_IDC_PER_LEVEL: f64 = 30.0;
/// H.266 `general_level_idc` and the level number of ITU-T H.266 Table A.2.
const VVC_LEVELS: [(u8, &str); 14] = [
    (16, "1.0"),
    (32, "2.0"),
    (35, "2.1"),
    (48, "3.0"),
    (51, "3.1"),
    (64, "4.0"),
    (67, "4.1"),
    (80, "5.0"),
    (83, "5.1"),
    (86, "5.2"),
    (96, "6.0"),
    (99, "6.1"),
    (102, "6.2"),
    (105, "6.3"),
];
/// H.266 `general_level_idc` of level 15.5 (ITU-T H.266 Table A.2).
const VVC_LEVEL_15_5_IDC: u8 = 255;
/// Bits per Mbit (bit rate in Mbit/s).
const BITS_PER_MBIT: f64 = 1_000_000.0;
/// Bits per byte.
const BITS_PER_BYTE: f64 = 8.0;
/// Bits per MB (buffer size in MB).
const BITS_PER_MB: f64 = BITS_PER_MBIT * BITS_PER_BYTE;

/// One fact a track states: the rule id, the sentence for a person and the
/// typed fields for JSON.
struct Fact {
    rule_id: &'static str,
    message: String,
    value: TrackFactValue,
}

fn push_facts(report: &mut Report, location: Location, facts: Vec<Fact>) {
    let mut seen: BTreeSet<(&'static str, String)> = BTreeSet::new();
    for fact in facts {
        if !seen.insert((fact.rule_id, fact.message.clone())) {
            continue;
        }
        let finding = Finding::new(Severity::Info, location, fact.rule_id, fact.message);
        report.push_track_fact(finding, fact.value);
    }
}

/// Emit the facts a track's `TrackSpec` states into `report` (no sample
/// needed): HDR, profile and level, and the HRD bit rate and buffer size.
/// Only facts the stream states are reported.
pub fn emit_spec_facts(spec: &TrackSpec, location: Location, report: &mut Report) {
    push_facts(report, location, spec_facts(spec));
}

/// Emit the facts the first sample of a track states into `report`: the
/// field order of the picture, a time code and the AC-3 / E-AC-3 dialogue
/// level. Only facts the sample states are reported.
pub fn emit_sample_facts(
    spec: &TrackSpec,
    sample: &Sample,
    location: Location,
    report: &mut Report,
) {
    push_facts(report, location, sample_facts(spec, sample));
}

/// The facts a track's `TrackSpec` states (no sample needed): HDR, profile
/// and level, and the HRD bit rate and buffer size.
fn spec_facts(spec: &TrackSpec) -> Vec<Fact> {
    let mut facts = Vec::new();
    let hlg_from_sei = spec
        .hdr
        .as_ref()
        .and_then(|h| h.preferred_transfer())
        .map(|t| t.code())
        == Some(HLG_TRANSFER_CODE);
    if hlg_from_sei {
        facts.push(Fact {
            rule_id: "hdr-hlg",
            message: String::from("HLG"),
            value: TrackFactValue::Hlg(HlgFact {
                transfer_characteristics: HLG_TRANSFER_CODE,
                from_sei: true,
            }),
        });
    }
    if let Some(hdr) = &spec.hdr
        && (hdr.mastering_display().is_some() || hdr.content_light_level().is_some())
    {
        let mastering = hdr.mastering_display();
        let light = hdr.content_light_level();
        facts.push(Fact {
            rule_id: "hdr10-static-metadata",
            message: hdr10_text(mastering, light),
            value: TrackFactValue::Hdr10(hdr10_fact(mastering, light)),
        });
    }
    if !hlg_from_sei
        && spec
            .display
            .as_ref()
            .and_then(|d| d.video_signal.as_ref())
            .and_then(|v| v.colour())
            .map(|c| c.transfer().code())
            == Some(HLG_TRANSFER_CODE)
    {
        facts.push(Fact {
            rule_id: "hdr-hlg",
            message: String::from("HLG"),
            value: TrackFactValue::Hlg(HlgFact {
                transfer_characteristics: HLG_TRANSFER_CODE,
                from_sei: false,
            }),
        });
    }
    if spec.hdr10plus {
        facts.push(Fact {
            rule_id: "hdr10-plus",
            message: String::from("HDR10+"),
            value: TrackFactValue::Hdr10Plus,
        });
    }
    if let Some((message, value)) = profile_and_level(&spec.config) {
        facts.push(Fact {
            rule_id: "video-profile-level",
            message,
            value: TrackFactValue::ProfileLevel(value),
        });
    }
    facts.extend(hrd_facts(&spec.config));
    if let Some(fact) = dts_hd_fact(&spec.config) {
        facts.push(fact);
    }
    facts
}

/// Stream constructions of ETSI TS 102 114 Table E-2 that include the XLL
/// lossless extension: 14, 15, 16 (core plus extension XLL), 17 (XLL alone)
/// and 21 (extension core plus XLL).
const DTS_HD_LOSSLESS_CONSTRUCTIONS: [u8; 5] = [14, 15, 16, 17, 21];
/// Core-only stream construction (`dtsc`, Table E-2 row 1).
const DTS_HD_CORE_CONSTRUCTION: u8 = 1;
/// Whether a `StreamConstruction` code carries the XLL extension (Table E-2).
fn is_lossless_construction(construction: u8) -> bool {
    DTS_HD_LOSSLESS_CONSTRUCTIONS.contains(&construction)
}

/// `dts-hd`: the DTS Specific box states the stream construction; a stream
/// with an extension substream (construction other than 1, ETST TS 102 114
/// Table E-2) carries the extension's sampling rate, sample depth and
/// whether the lossless extension (XLL) is present.
fn dts_hd_fact(config: &CodecConfig) -> Option<Fact> {
    let CodecConfig::Dts {
        config,
        codec_fourcc,
        ..
    } = config
    else {
        return None;
    };
    let construction = config.stream_construction;
    // Table E-2: codes 14, 15, 16, 17 and 21 include the XLL lossless extension.
    let lossless = is_lossless_construction(construction);
    let codec = core::str::from_utf8(codec_fourcc).unwrap_or("dtsc");
    let kind = if construction == DTS_HD_CORE_CONSTRUCTION {
        "DTS core"
    } else if lossless {
        "DTS-HD lossless"
    } else {
        "DTS-HD"
    };
    Some(Fact {
        rule_id: "dts-hd",
        message: format!(
            "{kind} {} Hz, {}-bit, stream construction {construction}",
            config.dts_sampling_frequency, config.pcm_sample_depth
        ),
        value: TrackFactValue::DtsHd(DtsHdFact {
            codec: String::from(codec),
            sampling_frequency_hz: config.dts_sampling_frequency,
            pcm_sample_depth: config.pcm_sample_depth,
            stream_construction: construction,
            lossless,
        }),
    })
}

/// A number written with at most `decimals` decimal places, trailing zeros
/// trimmed: `1000`, `0.0001`, `64.5`.
fn trim_number(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    if !text.contains('.') {
        return text;
    }
    text.trim_end_matches('0').trim_end_matches('.').into()
}

/// An `mdcv` chromaticity coordinate (`0.00002` steps) as its real value.
fn chromaticity(units: u16) -> f64 {
    f64::from(units) / MDCV_CHROMATICITY_UNITS
}

/// An `mdcv` luminance (`0.0001` cd/m2 steps) as its real value.
fn luminance(units: u32) -> f64 {
    f64::from(units) / MDCV_LUMINANCE_UNITS
}

/// The RGB primaries in the `mdcv` raw units, in R, G, B order.
fn rgb_primaries(m: &MasteringDisplayColourVolume) -> [(u16, u16); PRIMARY_COUNT] {
    [
        (
            m.display_primaries[RED_PRIMARY].x,
            m.display_primaries[RED_PRIMARY].y,
        ),
        (
            m.display_primaries[GREEN_PRIMARY].x,
            m.display_primaries[GREEN_PRIMARY].y,
        ),
        (
            m.display_primaries[BLUE_PRIMARY].x,
            m.display_primaries[BLUE_PRIMARY].y,
        ),
    ]
}

/// `BT.2020`, `P3-D65`, or `None` when the primaries are neither.
fn gamut_name(m: &MasteringDisplayColourVolume) -> Option<&'static str> {
    let primaries = rgb_primaries(m);
    if primaries == BT2020_PRIMARIES {
        Some("BT.2020")
    } else if primaries == P3D65_PRIMARIES {
        Some("P3-D65")
    } else {
        None
    }
}

/// The sentence of `hdr10-static-metadata`: `HDR10: mastered for 0.0001 to
/// 1000 cd/m², primaries BT.2020, white point 0.3127, 0.3290; brightest pixel
/// 1000, brightest frame average 400 cd/m²` — only the stated parts.
fn hdr10_text(
    mastering: Option<&MasteringDisplayColourVolume>,
    light: Option<&ContentLightLevel>,
) -> String {
    let mut text = String::from("HDR10");
    let mut sep = ": ";
    if let Some(m) = mastering {
        let [red, green, blue] = rgb_primaries(m);
        let primaries = match gamut_name(m) {
            Some(name) => String::from(name),
            None => format!(
                "R({:.4}, {:.4}) G({:.4}, {:.4}) B({:.4}, {:.4})",
                chromaticity(red.0),
                chromaticity(red.1),
                chromaticity(green.0),
                chromaticity(green.1),
                chromaticity(blue.0),
                chromaticity(blue.1)
            ),
        };
        text.push_str(&format!(
            "{sep}mastered for {} to {} cd/m², primaries {primaries}, white point {:.4}, {:.4}",
            trim_number(luminance(m.min_display_mastering_luminance), CD_M2_DECIMALS),
            trim_number(luminance(m.max_display_mastering_luminance), CD_M2_DECIMALS),
            chromaticity(m.white_point.x),
            chromaticity(m.white_point.y)
        ));
        sep = "; ";
    }
    if let Some(c) = light {
        text.push_str(&format!(
            "{sep}brightest pixel {}, brightest frame average {} cd/m²",
            c.max_content_light_level, c.max_pic_average_light_level
        ));
    }
    text
}

fn hdr10_fact(
    mastering: Option<&MasteringDisplayColourVolume>,
    light: Option<&ContentLightLevel>,
) -> Hdr10Fact {
    Hdr10Fact {
        mastering_display: mastering.map(|m| {
            let [red, green, blue] = rgb_primaries(m);
            MasteringDisplayFact {
                gamut: gamut_name(m).map(String::from),
                red_x: chromaticity(red.0),
                red_y: chromaticity(red.1),
                green_x: chromaticity(green.0),
                green_y: chromaticity(green.1),
                blue_x: chromaticity(blue.0),
                blue_y: chromaticity(blue.1),
                white_point_x: chromaticity(m.white_point.x),
                white_point_y: chromaticity(m.white_point.y),
                min_luminance_cd_m2: luminance(m.min_display_mastering_luminance),
                max_luminance_cd_m2: luminance(m.max_display_mastering_luminance),
            }
        }),
        content_light_level: light.map(|c| ContentLightLevelFact {
            max_content_light_level_cd_m2: u32::from(c.max_content_light_level),
            max_pic_average_light_level_cd_m2: u32::from(c.max_pic_average_light_level),
        }),
    }
}

/// Profile and level of the track's video parameter set, when it states
/// them: from the SPS of an `avcC`/`hvcC`/`vvcC` record. Returns the sentence
/// and the typed fields.
fn profile_and_level(config: &CodecConfig) -> Option<(String, ProfileLevelFact)> {
    match config {
        CodecConfig::Avc { config, .. } => {
            let sps = config.config.sps.first()?;
            let info = broadcast_bitstream::sps::decode_avc_sps(sps.get()).ok()?;
            let profile = avc_profile_name(info.profile_idc(), info.constraint_flags());
            let level = avc_level_name(
                info.profile_idc(),
                info.constraint_flags(),
                info.level_idc(),
            );
            let message = format!("H.264 {profile} profile, level {level}");
            Some((
                message,
                ProfileLevelFact {
                    codec: String::from("H.264"),
                    profile,
                    profile_idc: info.profile_idc(),
                    level,
                    level_idc: info.level_idc(),
                    tier: None,
                },
            ))
        }
        CodecConfig::Hevc { config, .. } => {
            let sps = config
                .config
                .arrays
                .iter()
                .filter(|a| a.nal_unit_type == isobmff::nalu_types::HEVC_SPS_NUT)
                .flat_map(|a| a.nalus.iter())
                .next()?;
            let info = broadcast_bitstream::sps::decode_hevc_sps(sps.get()).ok()?;
            let profile = hevc_profile_name(info.general_profile_idc());
            let tier = tier_name(info.general_tier_flag());
            let level = hevc_level_name(info.general_level_idc());
            let message = format!("H.265 {profile} profile, {tier} tier, level {level}");
            Some((
                message,
                ProfileLevelFact {
                    codec: String::from("H.265"),
                    profile,
                    profile_idc: info.general_profile_idc(),
                    level,
                    level_idc: info.general_level_idc(),
                    tier: Some(tier),
                },
            ))
        }
        CodecConfig::Vvc { config, .. } => {
            let sps = config.config.sps()?;
            let info = broadcast_bitstream::sps::decode_vvc_sps(sps).ok()?;
            let profile = vvc_profile_name(info.general_profile_idc());
            let tier = tier_name(info.general_tier_flag());
            let level = vvc_level_name(info.general_level_idc());
            let message = format!("H.266 {profile} profile, {tier} tier, level {level}");
            Some((
                message,
                ProfileLevelFact {
                    codec: String::from("H.266"),
                    profile,
                    profile_idc: info.general_profile_idc(),
                    level,
                    level_idc: info.general_level_idc(),
                    tier: Some(tier),
                },
            ))
        }
        _ => None,
    }
}

/// The H.264 profile name of `profile_idc` and the constraint flags: the
/// Constrained Baseline profile is profile_idc 66 with `constraint_set1_flag`
/// set (ITU-T H.264 §A.2.1.1); a profile not named here is `profile {idc}`.
fn avc_profile_name(profile_idc: u8, constraint_flags: u8) -> String {
    match profile_idc {
        AVC_PROFILE_BASELINE if constraint_flags & CONSTRAINT_SET1_MASK != 0 => {
            String::from("Constrained Baseline")
        }
        AVC_PROFILE_BASELINE => String::from("Baseline"),
        AVC_PROFILE_MAIN => String::from("Main"),
        AVC_PROFILE_EXTENDED => String::from("Extended"),
        100 => String::from("High"),
        110 => String::from("High 10"),
        122 => String::from("High 4:2:2"),
        244 => String::from("High 4:4:4 Predictive"),
        44 => String::from("CAVLC 4:4:4 Intra"),
        other => format!("profile {other}"),
    }
}

/// The H.264 level name (ITU-T H.264 §A.3.1, §A.3.2): level 1b is
/// `level_idc` 11 with `constraint_set3_flag` set for the Baseline, Main and
/// Extended profiles and `level_idc` 9 for the High profiles; otherwise
/// `level_idc` is ten times the level number, written with one decimal
/// (`40` is `4.0`, `13` is `1.3`).
fn avc_level_name(profile_idc: u8, constraint_flags: u8, level_idc: u8) -> String {
    let low = matches!(
        profile_idc,
        AVC_PROFILE_BASELINE | AVC_PROFILE_MAIN | AVC_PROFILE_EXTENDED
    );
    let constraint_set3 = constraint_flags & CONSTRAINT_SET3_MASK != 0;
    if low && level_idc == AVC_LEVEL_1B_WITH_SET3 && constraint_set3 {
        return String::from("1b");
    }
    if !low && level_idc == AVC_LEVEL_1B_HIGH {
        return String::from("1b");
    }
    format!(
        "{}.{}",
        level_idc / AVC_LEVEL_IDC_PER_LEVEL,
        level_idc % AVC_LEVEL_IDC_PER_LEVEL
    )
}

/// H.265 `general_profile_idc` (ITU-T H.265 §A.3), as named in the clause
/// that defines each profile.
fn hevc_profile_name(general_profile_idc: u8) -> String {
    match general_profile_idc {
        1 => String::from("Main"),
        2 => String::from("Main 10"),
        3 => String::from("Main Still Picture"),
        4 => String::from("Range Extensions"),
        5 => String::from("High Throughput"),
        9 => String::from("Screen Content Coding"),
        11 => String::from("High Throughput Screen Content Coding"),
        other => format!("profile {other}"),
    }
}

/// H.266 `general_profile_idc` (ITU-T H.266 §A.3), as named in the clause
/// that defines each profile.
fn vvc_profile_name(general_profile_idc: u8) -> String {
    match general_profile_idc {
        1 => String::from("Main 10"),
        2 => String::from("Main 12"),
        10 => String::from("Main 12 Intra"),
        17 => String::from("Multilayer Main 10"),
        33 => String::from("Main 10 4:4:4"),
        34 => String::from("Main 12 4:4:4"),
        35 => String::from("Main 16 4:4:4"),
        42 => String::from("Main 12 4:4:4 Intra"),
        43 => String::from("Main 16 4:4:4 Intra"),
        49 => String::from("Multilayer Main 10 4:4:4"),
        65 => String::from("Main 10 Still Picture"),
        66 => String::from("Main 12 Still Picture"),
        97 => String::from("Main 10 4:4:4 Still Picture"),
        98 => String::from("Main 12 4:4:4 Still Picture"),
        99 => String::from("Main 16 4:4:4 Still Picture"),
        other => format!("profile {other}"),
    }
}

/// `Main` or `High` tier (ITU-T H.265 §A.3.2, ITU-T H.266 §A.3.1).
fn tier_name(general_tier_flag: bool) -> String {
    String::from(if general_tier_flag { "High" } else { "Main" })
}

/// H.265 level name: `general_level_idc` is 30 times the level number
/// (ITU-T H.265 §A.3.2), written with one decimal (`153` is `5.1`, `30` is
/// `1.0`).
fn hevc_level_name(general_level_idc: u8) -> String {
    let value = f64::from(general_level_idc) / HEVC_LEVEL_IDC_PER_LEVEL;
    format!("{value:.1}")
}

/// H.266 level name of `general_level_idc` (ITU-T H.266 Table A.2); a value
/// not in the table is written as `level_idc {code}`.
fn vvc_level_name(general_level_idc: u8) -> String {
    if let Some((_, name)) = VVC_LEVELS.iter().find(|(idc, _)| *idc == general_level_idc) {
        return String::from(*name);
    }
    if general_level_idc == VVC_LEVEL_15_5_IDC {
        return String::from("15.5");
    }
    format!("level_idc {general_level_idc}")
}

/// The bit rate and buffer size of each stated HRD, one fact per HRD.
fn hrd_facts(config: &CodecConfig) -> Vec<Fact> {
    let hrd = match config {
        CodecConfig::Avc { config, .. } => config
            .config
            .sps
            .first()
            .and_then(|sps| broadcast_bitstream::sps::decode_avc_display_facts(sps.get()).ok())
            .and_then(|facts| facts.hrd().cloned()),
        CodecConfig::Hevc { config, .. } => config
            .config
            .arrays
            .iter()
            .filter(|a| a.nal_unit_type == isobmff::nalu_types::HEVC_SPS_NUT)
            .flat_map(|a| a.nalus.iter())
            .next()
            .and_then(|sps| broadcast_bitstream::sps::decode_hevc_display_facts(sps.get()).ok())
            .and_then(|facts| facts.hrd().cloned()),
        _ => None,
    };
    let Some(hrd) = hrd else {
        return Vec::new();
    };
    let mut facts = Vec::new();
    for (kind, cpbs) in [("NAL", hrd.nal()), ("VCL", hrd.vcl())] {
        let Some(first) = cpbs.and_then(|c| c.first().copied()) else {
            continue;
        };
        let rate = first.bit_rate() as f64 / BITS_PER_MBIT;
        let buffer = first.cpb_size() as f64 / BITS_PER_MB;
        facts.push(Fact {
            rule_id: "video-hrd",
            message: format!(
                "stated bit rate {rate:.1} Mbit/s, buffer {buffer:.1} MB ({kind} HRD)"
            ),
            value: TrackFactValue::Hrd(HrdFact {
                hrd: String::from(kind),
                bit_rate_bps: first.bit_rate(),
                cpb_size_bits: first.cpb_size(),
                cbr: first.cbr(),
            }),
        });
    }
    facts
}

/// The facts one sample states: the field order of a video picture, a time
/// code, and the dialogue level of an AC-3 / E-AC-3 frame.
fn sample_facts(spec: &TrackSpec, sample: &Sample) -> Vec<Fact> {
    let mut facts = Vec::new();
    match &spec.config {
        CodecConfig::Avc { config, .. } => {
            if let Some(picture) = transmux::interlace::video_picture_facts(&spec.config, sample)
                && field_order_stated(&picture)
            {
                facts.push(field_order_fact(&picture));
            }
            if let Some(sps) = config.config.sps.first() {
                let nals = nals_of(
                    &sample.data,
                    usize::from(config.config.length_size_minus_one) + 1,
                );
                for nal in nals {
                    if nal_unit_type(NalCodec::Avc, nal)
                        != Some(broadcast_bitstream::nal::AVC_NAL_SEI)
                    {
                        continue;
                    }
                    let mut findings = Findings::new();
                    if let Some(timing) =
                        picture_timing_from_avc_sei_nal(nal, sps.get(), &mut findings)
                        && let Some(set) = timing.clock_timestamps().first()
                    {
                        facts.push(time_code_fact(set));
                        break;
                    }
                }
            }
        }
        CodecConfig::Hevc { config, .. } => {
            if let Some(picture) = transmux::interlace::video_picture_facts(&spec.config, sample)
                && field_order_stated(&picture)
            {
                facts.push(field_order_fact(&picture));
            }
            let nals = nals_of(
                &sample.data,
                usize::from(config.config.length_size_minus_one) + 1,
            );
            for nal in nals {
                if nal_unit_type(NalCodec::Hevc, nal)
                    != Some(isobmff::nalu_types::HEVC_PREFIX_SEI_NUT)
                {
                    continue;
                }
                let mut findings = Findings::new();
                if let Some(time) = time_codes_from_hevc_sei_nal(nal, &mut findings)
                    .into_iter()
                    .find_map(|m| m.clock_timestamps().first().copied())
                {
                    facts.push(time_code_fact(&time));
                    break;
                }
            }
        }
        _ => {}
    }
    if let Some(fact) = dialogue_level_fact(spec, sample) {
        facts.push(fact);
    }
    facts
}

/// The `length_size`-byte length-prefixed NAL units of a sample.
fn nals_of(sample: &[u8], length_size: usize) -> Vec<&[u8]> {
    broadcast_bitstream::iter_length_prefixed_nals_with(sample, length_size).unwrap_or_default()
}

/// The field order of one picture as written: `interlaced, top field first`
/// or `progressive`.
fn field_order_fact(facts: &PictureFacts) -> Fact {
    let interlaced = facts.field_pic() || pic_struct_is_interlaced(facts.pic_struct());
    let scan = if interlaced {
        "interlaced"
    } else {
        "progressive"
    };
    let order = facts.bottom_field_first().map(|bottom_first| {
        String::from(if bottom_first {
            "bottom field first"
        } else {
            "top field first"
        })
    });
    let message = match &order {
        Some(order) => format!("{scan}, {order}"),
        None => String::from(scan),
    };
    Fact {
        rule_id: "video-field-order",
        message,
        value: TrackFactValue::FieldOrder(FieldOrderFact {
            scan: String::from(scan),
            field_order: order,
        }),
    }
}

/// Whether a `pic_struct` names an interlaced display: a field structure
/// (ITU-T H.264 Table D-1, ITU-T H.265 Table D.2: 1 to 6 are fields).
fn pic_struct_is_interlaced(pic_struct: Option<PicStruct>) -> bool {
    matches!(
        pic_struct,
        Some(
            PicStruct::TopField
                | PicStruct::BottomField
                | PicStruct::TopBottom
                | PicStruct::BottomTop
                | PicStruct::TopBottomTop
                | PicStruct::BottomTopBottom
        )
    )
}

/// Whether `facts` states anything about the field order.
fn field_order_stated(facts: &PictureFacts) -> bool {
    facts.pic_struct().is_some() || facts.field_pic() || facts.bottom_field_first().is_some()
}

/// The time code of one clock timestamp as written: `time code
/// 12:23:29:10`, with a semicolon before the frames for the drop-frame
/// counting method (`12:23:29;10`), and only the fields that are stated (a
/// stamp without hours prints from minutes on).
fn time_code_fact(set: &ClockTimestamp) -> Fact {
    let drop_frame = set.counting_type() == CountingType::DropTwo;
    let message = time_code_text(
        set.hours(),
        set.minutes(),
        set.seconds(),
        set.n_frames(),
        drop_frame,
    );
    Fact {
        rule_id: "time-code",
        message,
        value: TrackFactValue::TimeCode(TimeCodeFact {
            hours: set.hours(),
            minutes: set.minutes(),
            seconds: set.seconds(),
            frames: set.n_frames(),
            drop_frame,
        }),
    }
}

/// A time code as written: the stated time fields in order, then the frames
/// (two digits each); the separator before the frames is `;` for the
/// drop-frame counting method and `:` otherwise.
fn time_code_text(
    hours: Option<u8>,
    minutes: Option<u8>,
    seconds: Option<u8>,
    frames: u16,
    drop_frame: bool,
) -> String {
    let mut fields: Vec<String> = Vec::new();
    if let Some(h) = hours {
        fields.push(format!("{h:02}"));
    }
    if let Some(m) = minutes {
        fields.push(format!("{m:02}"));
    }
    if let Some(s) = seconds {
        fields.push(format!("{s:02}"));
    }
    if fields.is_empty() {
        return format!("time code {frames:02}");
    }
    let separator = if drop_frame { ';' } else { ':' };
    format!("time code {}{separator}{frames:02}", fields.join(":"))
}

/// The dialogue level of an AC-3 or E-AC-3 frame: `dialogue level -24 dB`.
fn dialogue_level_fact(spec: &TrackSpec, sample: &Sample) -> Option<Fact> {
    let (codec, db, dialnorm) = match &spec.config {
        CodecConfig::Ac3 { .. } => {
            let info =
                broadcast_bitstream::ac3_syncframe::Ac3SyncframeInfo::parse_at(&sample.data, 0)
                    .ok()?;
            ("AC-3", info.dialnorm_db()?, info.dialnorm().unwrap_or(0))
        }
        CodecConfig::Eac3 { .. } => {
            let info =
                broadcast_bitstream::ac3_syncframe::Ec3SyncframeInfo::parse_at(&sample.data, 0)
                    .ok()?;
            ("E-AC-3", info.dialnorm_db()?, info.dialnorm().unwrap_or(0))
        }
        _ => return None,
    };
    Some(Fact {
        rule_id: "ac3-dialogue-level",
        message: format!("dialogue level {db} dB"),
        value: TrackFactValue::DialogueLevel(DialogueLevelFact {
            codec: String::from(codec),
            dialogue_level_db: db,
            dialnorm,
        }),
    })
}

/// Reports the header facts each track states, as `Info` findings.
#[derive(Debug, Clone, Copy)]
pub struct TrackFactsCheck {
    limits: TsDemuxLimits,
}

impl TrackFactsCheck {
    /// A check that demuxes the stream within the caller's `limits`.
    #[must_use]
    pub const fn new(limits: TsDemuxLimits) -> Self {
        Self { limits }
    }
}

/// One streaming pass of [`TrackFactsCheck`].
struct TrackFactsScan {
    demux: StreamingTsDemux,
    tracks: Vec<(Pid, TrackSpec)>,
    first_sample_seen: BTreeSet<TrackId>,
}

impl TrackFactsScan {
    fn observe(&mut self, event: &DemuxEvent, report: &mut Report) {
        match event {
            DemuxEvent::TrackAdded(spec) => {
                let pid = spec.source_pid.unwrap_or(Pid::from_const(0));
                push_facts(report, Location::at_pid(0, pid), spec_facts(spec));
                self.tracks.push((pid, spec.clone()));
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } => {
                if !self.first_sample_seen.insert(*track_id) {
                    return;
                }
                if let Some((pid, spec)) = self
                    .tracks
                    .iter()
                    .find(|(_, spec)| spec.track_id == *track_id)
                {
                    push_facts(
                        report,
                        Location::at_pid(0, *pid),
                        sample_facts(spec, sample),
                    );
                }
            }
            _ => {}
        }
    }
}

impl Diagnostic for TrackFactsCheck {
    fn scan(&self, _pmt: &PmtStreamIndex) -> Box<dyn DiagnosticScan> {
        Box::new(TrackFactsScan {
            demux: StreamingTsDemux::new(self.limits),
            tracks: Vec::new(),
            first_sample_seen: BTreeSet::new(),
        })
    }
}

impl DiagnosticScan for TrackFactsScan {
    fn feed(&mut self, packet: &[u8], report: &mut Report) {
        if self.demux.feed(packet).is_err() {
            return;
        }
        while let Some(event) = self.demux.poll_event() {
            self.observe(&event, report);
        }
    }

    fn finish(&mut self, report: &mut Report) {
        let _ = self.demux.finish();
        while let Some(event) = self.demux.poll_event() {
            self.observe(&event, report);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avc_level_names_follow_a31_and_a32() {
        // Baseline/Main/Extended: level_idc 11 with constraint_set3_flag is
        // level 1b (ITU-T H.264 §A.3.1); otherwise ten times the level number.
        assert_eq!(
            avc_level_name(77, CONSTRAINT_SET3_MASK, AVC_LEVEL_1B_WITH_SET3),
            "1b"
        );
        assert_eq!(
            avc_level_name(66, CONSTRAINT_SET1_MASK, AVC_LEVEL_1B_WITH_SET3),
            "1.1"
        );
        // High profiles: level_idc 9 is level 1b (§A.3.2).
        assert_eq!(avc_level_name(100, 0, AVC_LEVEL_1B_HIGH), "1b");
        assert_eq!(avc_level_name(100, 0, 40), "4.0");
        assert_eq!(avc_level_name(77, 0, 13), "1.3");
        assert_eq!(avc_level_name(100, 0, 51), "5.1");
    }

    #[test]
    fn avc_profile_names_name_constrained_baseline() {
        assert_eq!(avc_profile_name(66, 0), "Baseline");
        assert_eq!(
            avc_profile_name(66, CONSTRAINT_SET1_MASK),
            "Constrained Baseline"
        );
        assert_eq!(avc_profile_name(100, CONSTRAINT_SET1_MASK), "High");
        assert_eq!(avc_profile_name(77, 0), "Main");
    }

    #[test]
    fn hevc_and_vvc_level_names_follow_their_tables() {
        assert_eq!(hevc_level_name(30), "1.0");
        assert_eq!(hevc_level_name(153), "5.1");
        assert_eq!(hevc_level_name(186), "6.2");
        assert_eq!(tier_name(false), "Main");
        assert_eq!(tier_name(true), "High");
        assert_eq!(vvc_level_name(16), "1.0");
        assert_eq!(vvc_level_name(80), "5.0");
        assert_eq!(vvc_level_name(105), "6.3");
        assert_eq!(vvc_level_name(255), "15.5");
        assert_eq!(vvc_level_name(17), "level_idc 17");
    }

    #[test]
    fn time_code_prints_only_the_stated_fields() {
        assert_eq!(
            time_code_text(Some(12), Some(23), Some(29), 10, false),
            "time code 12:23:29:10"
        );
        assert_eq!(
            time_code_text(Some(12), Some(23), Some(29), 10, true),
            "time code 12:23:29;10",
            "drop frame has a semicolon before the frames"
        );
        assert_eq!(
            time_code_text(None, Some(23), Some(29), 4, false),
            "time code 23:29:04"
        );
        assert_eq!(
            time_code_text(None, None, Some(7), 3, false),
            "time code 07:03"
        );
        assert_eq!(time_code_text(None, None, None, 3, false), "time code 03");
    }

    #[test]
    fn number_trimming_and_decimals() {
        assert_eq!(trim_number(1000.0, 4), "1000");
        assert_eq!(trim_number(0.0001, 4), "0.0001");
        assert_eq!(trim_number(64.5, 4), "64.5");
        assert_eq!(
            trim_number(luminance(10_000_000), 4),
            "1000",
            "mdcv luminance 10000000 units is 1000 cd/m2"
        );
        assert_eq!(chromaticity(15_635), 0.3127);
    }
}
