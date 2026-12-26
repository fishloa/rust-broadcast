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
//! The same facts are emitted for an MP4 file by [`crate::check_mp4_file`]
//! through [`emit_track_facts`], so the text report and `--json` carry them
//! for both input kinds. Rule ids: `hdr-hlg`, `hdr10-static-metadata`,
//! `hdr10-plus`, `video-profile-level`, `video-field-order`, `time-code`,
//! `ac3-dialogue-level`, `video-hrd`.

use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use mpeg_ts::pid::Pid;

use broadcast_bitstream::Findings;
use broadcast_bitstream::interlace::PictureFacts;
use broadcast_bitstream::nal::{NalCodec, nal_unit_type};
use broadcast_bitstream::timecode::{
    ClockTimestamp, picture_timing_from_avc_sei_nal, time_codes_from_hevc_sei_nal,
};
use isobmff::hdr_boxes::{ContentLightLevel, MasteringDisplayColourVolume};
use transmux::{CodecConfig, DemuxEvent, Sample, StreamingTsDemux, TrackSpec, TsDemuxLimits};

use crate::report::{Finding, Location, Severity};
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

/// One fact a track states, with its rule id and message.
struct Fact {
    rule_id: &'static str,
    message: String,
}

fn push_facts(report: &mut Report, location: Location, facts: Vec<Fact>) {
    let mut seen: BTreeSet<(&'static str, String)> = BTreeSet::new();
    for fact in facts {
        if seen.insert((fact.rule_id, fact.message.clone())) {
            report.push(Finding::new(
                Severity::Info,
                location,
                fact.rule_id,
                fact.message,
            ));
        }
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
    if let Some(hdr) = &spec.hdr {
        if hdr.preferred_transfer().map(|t| t.code()) == Some(HLG_TRANSFER_CODE) {
            facts.push(Fact {
                rule_id: "hdr-hlg",
                message: String::from(
                    "alternative transfer characteristics SEI states \
                     preferred_transfer_characteristics 18 (HLG)",
                ),
            });
        }
        if hdr.mastering_display().is_some() || hdr.content_light_level().is_some() {
            facts.push(Fact {
                rule_id: "hdr10-static-metadata",
                message: hdr10_text(hdr.mastering_display(), hdr.content_light_level()),
            });
        }
    }
    if spec
        .hdr
        .as_ref()
        .and_then(|h| h.preferred_transfer())
        .is_none()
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
            message: String::from("transfer_characteristics 18 (HLG)"),
        });
    }
    if spec.hdr10plus {
        facts.push(Fact {
            rule_id: "hdr10-plus",
            message: String::from(
                "the first access unit carries an HDR10+ (SMPTE ST 2094-40) message",
            ),
        });
    }
    if let Some(profile) = profile_and_level(&spec.config) {
        facts.push(Fact {
            rule_id: "video-profile-level",
            message: profile,
        });
    }
    if let Some(hrd) = hrd_fact(&spec.config) {
        facts.push(Fact {
            rule_id: "video-hrd",
            message: hrd,
        });
    }
    facts
}

/// The mastering display and content light level in the units written: the
/// `mdcv` chromaticity coordinates in 0.00002 steps and luminance in 0.0001
/// cd/m2, and `clli` in cd/m2.
fn hdr10_text(
    mastering: Option<&MasteringDisplayColourVolume>,
    light: Option<&ContentLightLevel>,
) -> String {
    let mut parts = Vec::new();
    if let Some(m) = mastering {
        parts.push(format!(
            "mastering display G({},{}) B({},{}) R({},{}) WP({},{}) L({},{})",
            m.display_primaries[GREEN_PRIMARY].x,
            m.display_primaries[GREEN_PRIMARY].y,
            m.display_primaries[BLUE_PRIMARY].x,
            m.display_primaries[BLUE_PRIMARY].y,
            m.display_primaries[RED_PRIMARY].x,
            m.display_primaries[RED_PRIMARY].y,
            m.white_point.x,
            m.white_point.y,
            m.max_display_mastering_luminance,
            m.min_display_mastering_luminance
        ));
    }
    if let Some(c) = light {
        parts.push(format!(
            "content light level maxCLL {} maxFALL {}",
            c.max_content_light_level, c.max_pic_average_light_level
        ));
    }
    parts.join("; ")
}

/// Profile and level of the track's video parameter set, when it states
/// them: from the SPS of an `avcC`/`hvcC`/`vvcC` record.
fn profile_and_level(config: &CodecConfig) -> Option<String> {
    match config {
        CodecConfig::Avc { config, .. } => {
            let sps = config.config.sps.first()?;
            let info = broadcast_bitstream::sps::decode_avc_sps(sps.get()).ok()?;
            Some(format!(
                "H.264 profile_idc {} ({}) level_idc {}",
                info.profile_idc(),
                avc_profile_name(info.profile_idc()),
                info.level_idc()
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
            Some(format!(
                "H.265 general_profile_idc {} ({}) general_tier_flag {} general_level_idc {}",
                info.general_profile_idc(),
                hevc_profile_name(info.general_profile_idc()),
                u8::from(info.general_tier_flag()),
                info.general_level_idc()
            ))
        }
        CodecConfig::Vvc { config, .. } => {
            let sps = config.config.sps()?;
            let info = broadcast_bitstream::sps::decode_vvc_sps(sps).ok()?;
            Some(format!(
                "H.266 general_profile_idc {} general_tier_flag {} general_level_idc {}",
                info.general_profile_idc(),
                u8::from(info.general_tier_flag()),
                info.general_level_idc()
            ))
        }
        _ => None,
    }
}

fn avc_profile_name(profile_idc: u8) -> &'static str {
    match profile_idc {
        66 => "Baseline",
        77 => "Main",
        88 => "Extended",
        100 => "High",
        110 => "High 10",
        122 => "High 4:2:2",
        244 => "High 4:4:4 Predictive",
        _ => "other",
    }
}

fn hevc_profile_name(general_profile_idc: u8) -> &'static str {
    match general_profile_idc {
        1 => "Main",
        2 => "Main 10",
        3 => "Main Still Picture",
        4 => "Range Extensions",
        _ => "other",
    }
}

/// The CPB bit rate and size of the VUI `hrd_parameters()`, when stated.
fn hrd_fact(config: &CodecConfig) -> Option<String> {
    let (nal, vcl) = match config {
        CodecConfig::Avc { config, .. } => {
            let sps = config.config.sps.first()?;
            let hrd = broadcast_bitstream::sps::decode_avc_display_facts(sps.get())
                .ok()?
                .hrd()
                .cloned()?;
            (hrd.nal().map(<[_]>::to_vec), hrd.vcl().map(<[_]>::to_vec))
        }
        CodecConfig::Hevc { config, .. } => {
            let sps = config
                .config
                .arrays
                .iter()
                .filter(|a| a.nal_unit_type == isobmff::nalu_types::HEVC_SPS_NUT)
                .flat_map(|a| a.nalus.iter())
                .next()?;
            let hrd = broadcast_bitstream::sps::decode_hevc_display_facts(sps.get())
                .ok()?
                .hrd()
                .cloned()?;
            (hrd.nal().map(<[_]>::to_vec), hrd.vcl().map(<[_]>::to_vec))
        }
        _ => return None,
    };
    let mut parts = Vec::new();
    for (kind, cpbs) in [("NAL", nal), ("VCL", vcl)] {
        let Some(first) = cpbs.and_then(|c| c.first().copied()) else {
            continue;
        };
        parts.push(format!(
            "{kind} HRD BitRate {} bit/s CpbSize {} bits cbr {}",
            first.bit_rate(),
            first.cpb_size(),
            u8::from(first.cbr())
        ));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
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
                        facts.push(Fact {
                            rule_id: "time-code",
                            message: avc_timecode_text(set),
                        });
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
                    facts.push(Fact {
                        rule_id: "time-code",
                        message: timecode_text(&time),
                    });
                    break;
                }
            }
        }
        _ => {}
    }
    if let Some(text) = dialnorm_text(spec, sample) {
        facts.push(Fact {
            rule_id: "ac3-dialogue-level",
            message: text,
        });
    }
    facts
}

/// The `length_size`-byte length-prefixed NAL units of a sample.
fn nals_of(sample: &[u8], length_size: usize) -> Vec<&[u8]> {
    broadcast_bitstream::iter_length_prefixed_nals_with(sample, length_size).unwrap_or_default()
}

fn field_order_fact(facts: &PictureFacts) -> Fact {
    let mut parts = Vec::new();
    if let Some(pic_struct) = facts.pic_struct() {
        parts.push(format!(
            "pic_struct {} ({})",
            pic_struct.name(),
            pic_struct.code()
        ));
    }
    if facts.field_pic() {
        parts.push(String::from("field-coded picture"));
    }
    if let Some(bottom_first) = facts.bottom_field_first() {
        parts.push(String::from(if bottom_first {
            "bottom field first"
        } else {
            "top field first"
        }));
    }
    Fact {
        rule_id: "video-field-order",
        message: parts.join(", "),
    }
}

/// Whether `facts` states anything about the field order.
fn field_order_stated(facts: &PictureFacts) -> bool {
    facts.pic_struct().is_some() || facts.field_pic() || facts.bottom_field_first().is_some()
}

fn clock_fields_text(set: &ClockTimestamp) -> String {
    let mut text = format!("n_frames {}", set.n_frames());
    if let Some(s) = set.seconds() {
        text.push_str(&format!(" seconds {s}"));
    }
    if let Some(m) = set.minutes() {
        text.push_str(&format!(" minutes {m}"));
    }
    if let Some(h) = set.hours() {
        text.push_str(&format!(" hours {h}"));
    }
    if let Some(offset) = set.time_offset() {
        text.push_str(&format!(" time_offset {offset}"));
    }
    text
}

fn timecode_text(set: &ClockTimestamp) -> String {
    format!("H.265 time code SEI: {}", clock_fields_text(set))
}

fn avc_timecode_text(set: &ClockTimestamp) -> String {
    format!(
        "H.264 picture timing clock timestamp (ct_type {}): {}",
        set.ct_type().name(),
        clock_fields_text(set)
    )
}

fn dialnorm_text(spec: &TrackSpec, sample: &Sample) -> Option<String> {
    match &spec.config {
        CodecConfig::Ac3 { .. } => {
            let info =
                broadcast_bitstream::ac3_syncframe::Ac3SyncframeInfo::parse_at(&sample.data, 0)
                    .ok()?;
            let db = info.dialnorm_db()?;
            Some(format!(
                "AC-3 dialnorm {db} dB (dialnorm {})",
                info.dialnorm().unwrap_or(0)
            ))
        }
        CodecConfig::Eac3 { .. } => {
            let info =
                broadcast_bitstream::ac3_syncframe::Ec3SyncframeInfo::parse_at(&sample.data, 0)
                    .ok()?;
            let db = info.dialnorm_db()?;
            Some(format!(
                "E-AC-3 dialnorm {db} dB (dialnorm {})",
                info.dialnorm().unwrap_or(0)
            ))
        }
        _ => None,
    }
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
    first_sample_seen: BTreeSet<broadcast_core::ids::TrackId>,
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
