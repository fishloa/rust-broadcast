//! TS → CMAF/fMP4 remux pipeline — the muxer above the box builders.
//!
//! This is a **samples-in** API (transcode/demux stay in the caller): feed
//! already-demuxed *encoded* access units plus their per-track [`CodecConfig`],
//! and get back a CMAF **initialization segment** (`ftyp` + fragmented-init
//! `moov`) and **media segments** (`styp` + `moof` + `mdat`), per
//! ISO/IEC 14496-12:2026 §8.8 (movie fragments) and the CMAF structure.
//!
//! Video access units are carried length-prefixed in `mdat`
//! ([`broadcast_bitstream::annexb`]); the `moof` `trun` carries per-sample size / duration /
//! flags / composition offset, `tfdt` the base media decode time, and each
//! `trun.data_offset` is computed from the finished `moof` size so the samples
//! resolve against the `default-base-is-moof` base.

mod stsd;
/// Weight of a sample batch for caller-owned bounded output queues: one unit
/// for the batch plus one per payload byte.
#[must_use]
pub fn samples_weight(samples: &[Sample]) -> usize {
    samples
        .iter()
        .fold(1usize, |sum, sample| sum.saturating_add(sample.data.len()))
}

#[cfg(test)]
mod samples_weight_tests {
    use super::*;

    #[test]
    fn empty_batch_weights_one() {
        assert_eq!(samples_weight(&[]), 1);
    }
}

use crate::units::ROUNDING_DIVISOR;
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use isobmff::box_types::BOX_TYPE_SIZE;

use broadcast_core::Serialize;

use crate::error::Result;
use isobmff::ac4::DAC4_FOURCC;
use isobmff::av1::Av1SampleEntry;
use isobmff::box_support::OpaqueBox;
use isobmff::dts::DDTS_FOURCC;
use isobmff::flac::DFLA_FOURCC;
use isobmff::init_segment::{
    Ac3SampleEntry, Ac4SampleEntry, DtsSampleEntry, Ec3SampleEntry, FlacSampleEntry,
    MhaSampleEntry, Mp4aSampleEntry, OpusSampleEntry, SampleEntryVariant,
};
use isobmff::mpegh::MHAC_FOURCC;
use isobmff::nalu_types::{HEVC_SPS_NUT, HEVC_VPS_NUT};
use isobmff::opus::{DOPS_FOURCC, DOPS_VERSION, OpusSpecificBox};
use isobmff::sample_entries::{
    AVCSampleEntry, HEVCSampleEntry, Mp4vSampleEntry, VVCSampleEntry, VisualSampleEntryFields,
};
use isobmff::visual_ext::{ColourInformationBox, NclxColourInfo, PixelAspectRatioBox};

use isobmff::emsg::EmsgBox;
use isobmff::vp9::Vp9SampleEntry;

/// `tkhd` `volume` for full volume: 1.0 in 8.8 fixed point (§8.3.2).
const TKHD_VOLUME_UNITY: i16 = 0x0100;
/// Fractional bits of the 16.16 fixed-point fields (`samplerate`, `tkhd` size).
const FIXED_16_16_FRACTION_BITS: u32 = u16::BITS;
/// Half of the 16.16 fixed-point unit, for round-to-nearest scaling.
const FIXED_POINT_ROUND_BIAS: u64 = 1 << (u16::BITS - 1);
/// Millihartz per hertz, the unit [`FrameRateBasis`] rates are reported in.
const MILLIHERTZ_PER_HERTZ: u128 = 1000;
/// H.264 `time_scale` counts field intervals, so the frame period is twice
/// `num_units_in_tick` (H.264 §E.2.1).
const H264_FIELD_PERIOD_FACTOR: u128 = 2;
/// `field_seq_flag = 1` makes every coded picture a field: the frame period is
/// twice the picture period (H.265 §E.3.2).
const HEVC_FIELD_SEQ_FACTOR: u128 = 2;

/// [`CodecConfig`], [`DataCarriage`], [`TrackSpec`], [`Sample`],
/// [`SampleFlags`], [`Provenance`], [`FragmentTrackData`] moved to
/// [`crate::ir`] (media plane step 2a) — re-exported here so every existing
/// `crate::pipeline::`/`transmux::pipeline::` path keeps resolving unchanged.
pub use crate::ir::{
    CodecConfig, DataCarriage, DataIdentity, FragmentTrackData, Provenance, Sample, SampleFlags,
    SubtitleFormat, SubtitleSampleEntry, TrackSpec,
};

/// Build a CMAF initialization segment (`ftyp` + fragmented-init `moov`) for the
/// given tracks. The `moov` carries empty sample tables (`stts`/`stsc`/`stsz`/
/// `stco`) plus an `mvex`/`trex` per track, marking the movie as fragmented.
///
/// The boxes are assembled by [`isobmff::writer::FragmentedWriter`]; this
/// function only maps the IR onto [`isobmff::writer::TrackSetup`].
pub fn build_init_segment(
    tracks: &[TrackSpec],
    movie_timescale: impl Into<broadcast_core::timescale::Timescale>,
) -> Result<Vec<u8>> {
    let movie_timescale = movie_timescale.into();
    let setups = track_setups(tracks)?;
    Ok(isobmff::writer::Writer::init_segment(
        setups,
        movie_timescale,
    )?)
}

/// The one IR-to-[`TrackSetup`](isobmff::writer::TrackSetup) list every mux
/// entry point goes through.
pub(crate) fn track_setups(tracks: &[TrackSpec]) -> Result<Vec<isobmff::writer::TrackSetup>> {
    let mut setups = Vec::with_capacity(tracks.len());
    for t in tracks {
        // MUX = strict but filterable (media plane step-2 fix wave 1,
        // B1-B4): a track this crate cannot place into an ISOBMFF `trak`
        // (opaque `CodecConfig::Data` — issue #557/#576 — or
        // `CodecConfig::Subtitle` with no sample entry) is rejected, naming it,
        // rather than silently omitted — every mux entry point built on this
        // function (`CmafMuxStage`, `ProgressiveMuxStage`, `Segmenter`,
        // `LlSegmenter`, `LlHlsSegmenter`) shares this one check, so a
        // track set containing e.g. a DVB subtitle/DSM-CC/SCTE-35 track fails
        // the same way everywhere; the caller must pre-filter first.
        if !t.config.is_muxable_in_bmff() {
            return Err(unmuxable_track_error(t));
        }
        setups.push(track_setup(t)?);
    }
    Ok(setups)
}

/// The `hdlr.name` of an [`DataIdentity::Mp4`] data track: the track carries
/// opaque sample bytes, so no media-specific handler name applies.
const DATA_HANDLER_NAME: &[u8] = b"DataHandler\0";

/// The one IR-to-[`TrackSetup`](isobmff::writer::TrackSetup) mapping.
fn track_setup(t: &TrackSpec) -> Result<isobmff::writer::TrackSetup> {
    if let CodecConfig::Data {
        identity: DataIdentity::Mp4 {
            handler,
            sample_entry,
        },
    } = &t.config
    {
        return mp4_data_track_setup(t, *handler, sample_entry);
    }
    let stsd::TrackMedia {
        entry,
        kind,
        tkhd_w,
        tkhd_h,
    } = stsd::track_media(t)?;
    let mut setup = isobmff::writer::TrackSetup::new(
        broadcast_core::ids::TrackId::new(t.track_id.value()),
        kind.handler_type(),
        kind.handler_name(),
        t.timescale,
        isobmff::writer::SampleEntry::Typed(entry),
    );
    setup.minf_header = kind.minf_header_fourcc();
    setup.width = tkhd_w;
    setup.height = tkhd_h;
    setup.volume = if t.config.is_audio() {
        TKHD_VOLUME_UNITY
    } else {
        0
    };
    Ok(setup)
}

/// The [`TrackSetup`](isobmff::writer::TrackSetup) of an ISOBMFF data track:
/// its own handler and its complete sample-entry box bytes, carried through
/// [`isobmff::writer::SampleEntry::Raw`] so the entry re-muxes unchanged
/// (ISO/IEC 14496-12:2026 §12.1.2).
fn mp4_data_track_setup(
    t: &TrackSpec,
    handler: [u8; BOX_TYPE_SIZE],
    sample_entry: &[u8],
) -> Result<isobmff::writer::TrackSetup> {
    let type_offset = isobmff::box_types::BOX_TYPE_OFFSET;
    let fourcc: [u8; BOX_TYPE_SIZE] = sample_entry
        .get(type_offset..type_offset + BOX_TYPE_SIZE)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(crate::error::Error::InvalidInput(
            "MP4 data track sample entry is shorter than its box header",
        ))?;
    Ok(isobmff::writer::TrackSetup::new(
        broadcast_core::ids::TrackId::new(t.track_id.value()),
        handler,
        DATA_HANDLER_NAME.to_vec(),
        t.timescale,
        isobmff::writer::SampleEntry::Raw {
            fourcc,
            body: sample_entry.to_vec(),
        },
    ))
}

/// Build the named, typed rejection for a track [`CodecConfig::is_muxable_in_bmff`]
/// says `build_init_segment` cannot carry —
/// [`Error::DataIdentityMismatch`] for a data track of another container
/// family, [`Error::UnmuxableSubtitleTrack`] for a subtitle track (B1, media
/// plane step-2 fix wave 1).
fn unmuxable_track_error(t: &TrackSpec) -> crate::error::Error {
    match &t.config {
        CodecConfig::Data { identity } => crate::error::Error::DataIdentityMismatch {
            track: t.track_id,
            have: identity.name(),
            want: "mp4",
        },
        CodecConfig::Subtitle { format, .. } => crate::error::Error::UnmuxableSubtitleTrack {
            track_id: t.track_id,
            format: *format,
        },
        _ => unreachable!("is_muxable_in_bmff() is only false for Data/Subtitle"),
    }
}

/// Serialize a typed config box body and wrap it as an [`OpaqueBox`] under the
/// given four-CC (mirrors the `esds`/`dac3` embedding for audio sample entries).
fn config_box<C: Serialize<Error = isobmff::Error>>(
    fourcc: &[u8; BOX_TYPE_SIZE],
    config: &C,
) -> Result<OpaqueBox> {
    let mut body = vec![0u8; config.serialized_len()];
    let n = config.serialize_into(&mut body)?;
    body.truncate(n);
    Ok(OpaqueBox::new(*fourcc, body))
}

/// The sampling-rate carriage decision for one audio track's `stsd` entry.
///
/// An `AudioSampleEntry`'s `samplerate` is 16.16 fixed point, so its integer
/// part is limited to 65535 Hz. A rate above that (96, 176.4, 192 kHz, …)
/// cannot be represented — `192000 << 16` is truncated to `0xEE000000` and
/// reads back as 60928 Hz. ISO/IEC 14496-12:2026 §12.2.3.2
/// requires the `AudioSampleEntryV1` form for those rates: `entry_version = 1`,
/// `samplerate = 1 << 16`, and a [`SamplingRateBox`] (`srat`, §12.2.3.1)
/// carrying the real rate. Such an entry must sit in an `stsd` whose version
/// is 1.
///
/// [`SamplingRateBox`]: isobmff::init_segment::SamplingRateBox
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AudioRateCarriage {
    /// `entry_version` to write into the sample entry (0 or 1).
    entry_version: u16,
    /// Value for the entry's 16.16 `samplerate` field.
    samplerate_field: u32,
    /// The `srat` box to append as a config child, when the v1 form is used.
    srat: Option<isobmff::init_segment::SamplingRateBox>,
}

/// Decide the `stsd` sampling-rate carriage for `sample_rate`
/// (ISO/IEC 14496-12:2026 §12.2.3 / §12.2.3.1 / §12.2.3.2).
///
/// A rate that fits the 16.16 field's integer part is written the plain way;
/// a rate above `u16::MAX` needs the v1 entry, its `srat` box and an `stsd`
/// version of 1.
fn audio_rate_carriage(sample_rate: u32) -> AudioRateCarriage {
    use isobmff::init_segment::{AudioSampleEntryV1, SamplingRateBox};
    if AudioSampleEntryV1::rate_fits_v0(sample_rate) {
        AudioRateCarriage {
            entry_version: 0,
            samplerate_field: sample_rate << FIXED_16_16_FRACTION_BITS,
            srat: None,
        }
    } else {
        AudioRateCarriage {
            entry_version: AudioSampleEntryV1::ENTRY_VERSION,
            samplerate_field: AudioSampleEntryV1::SAMPLERATE_PLACEHOLDER,
            srat: Some(SamplingRateBox::new(sample_rate)),
        }
    }
}

/// Serialize a [`SamplingRateBox`] into the opaque form the sample entries'
/// `config_boxes` carry (body only, 8-byte box header stripped), matching how
/// the typed config records above are embedded.
///
/// [`SamplingRateBox`]: isobmff::init_segment::SamplingRateBox
fn srat_opaque(rate: isobmff::init_segment::SamplingRateBox) -> Result<OpaqueBox> {
    let mut full = vec![0u8; rate.serialized_len()];
    let n = rate.serialize_into(&mut full)?;
    Ok(OpaqueBox::new(
        isobmff::init_segment::SamplingRateBox::FOURCC,
        full[8..n].to_vec(),
    ))
}

/// Build the `pasp`/`colr` child boxes (ISO/IEC 14496-12:2026 §12.1.4–5)
/// that `track_setup` appends to an AVC/HEVC sample entry from the track's
/// [`DisplayGeometry`] (Phase 4a-1). `pasp` is emitted only for a non-1:1
/// sample aspect ratio; `colr` (`nclx`) only when a colour description was
/// signalled. The track's HDR10 static metadata adds `mdcv` then `clli`
/// (`private/specs-verified/mpeg/hdr/isobmff-mdcv-clli-boxes.md`). Order:
/// `pasp`, `colr`, `mdcv`, `clli`, all after the codec config box.
fn avc_hevc_display_extra_boxes(
    display: Option<&crate::ir::DisplayGeometry>,
    hdr: Option<&broadcast_bitstream::HdrStaticMetadata>,
    dovi: Option<&isobmff::dovi::DoviDecoderConfigurationRecord>,
) -> Result<Vec<isobmff::box_support::OpaqueBox>> {
    let mut extra_boxes = Vec::new();
    if let Some(display) = display {
        push_display_boxes(display, &mut extra_boxes)?;
    }
    if let Some(hdr) = hdr {
        for (box_type, data) in hdr.sample_entry_boxes()? {
            extra_boxes.push(isobmff::box_support::OpaqueBox::new(box_type, data));
        }
    }
    if let Some(dovi) = dovi {
        extra_boxes.push(isobmff::box_support::OpaqueBox::new(
            dovi.box_fourcc(),
            dovi.try_to_bytes()?,
        ));
    }
    Ok(extra_boxes)
}

fn push_display_boxes(
    display: &crate::ir::DisplayGeometry,
    extra_boxes: &mut Vec<isobmff::box_support::OpaqueBox>,
) -> Result<()> {
    // pasp — only when the SAR is specified and not square (§12.1.4.1: an
    // absent pasp means square pixels).
    if let Some((w, h)) = display.sample_aspect_ratio()
        && w != h
    {
        let pasp = PixelAspectRatioBox {
            h_spacing: u32::from(w),
            v_spacing: u32::from(h),
        };
        let mut body = alloc::vec![0u8; pasp.serialized_len()];
        pasp.serialize_into(&mut body)?;
        extra_boxes.push(isobmff::box_support::OpaqueBox::new(
            isobmff::codes::PASP,
            body,
        ));
    }

    // colr (nclx) — only when a colour description was actually signalled.
    if let Some(vs) = display.video_signal
        && let Some(colour) = vs.colour()
    {
        let nclx = NclxColourInfo::new(
            u16::from(colour.primaries().code()),
            u16::from(colour.transfer().code()),
            u16::from(colour.matrix().code()),
            vs.full_range(),
        );
        let colr = ColourInformationBox {
            colour_type: *b"nclx",
            nclx: Some(nclx),
            nclc: None,
            icc_profile: alloc::vec::Vec::new(),
        };
        let mut body = alloc::vec![0u8; colr.serialized_len()];
        colr.serialize_into(&mut body)?;
        extra_boxes.push(isobmff::box_support::OpaqueBox::new(
            isobmff::codes::COLR,
            body,
        ));
    }

    Ok(())
}

/// Whole-pixel presentation size for an AVC/HEVC video track (square-pixel
/// presentation size per display-geometry Q8): cropped output size, then
/// rescaled for the sample aspect ratio (horizontal only), rounded to the
/// nearest whole pixel. `display = None` (or an unspecified SAR) falls back to
/// the coded size. Shared core with `tkhd_presentation_size` so the two
/// cannot drift.
pub fn presentation_size(
    display: Option<&crate::ir::DisplayGeometry>,
    coded_width: u16,
    coded_height: u16,
) -> (u32, u32) {
    let (w, h) = presentation_size_fixed(display, coded_width, coded_height);
    (
        u32::try_from((w + FIXED_POINT_ROUND_BIAS) >> FIXED_16_16_FRACTION_BITS)
            .unwrap_or(u32::MAX),
        u32::try_from((h + FIXED_POINT_ROUND_BIAS) >> FIXED_16_16_FRACTION_BITS)
            .unwrap_or(u32::MAX),
    )
}

/// Basis on which a nominal frame rate was derived (issue: HEVC VUI timing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FrameRateBasis {
    /// Normative: derived from a fixed-rate signalling field
    /// (`fixed_frame_rate_flag` for H.264, `fixed_pic_rate_within_cvs_flag`
    /// for H.265).
    Normative,
    /// Convention (implementation-defined): no fixed-rate signalling; the
    /// value is `time_scale / num_units_in_tick` (H.264) or
    /// `vui_time_scale / vui_num_units_in_tick` (H.265). Owner-approved
    /// 2026-10-21.
    Convention,
}

impl FrameRateBasis {
    /// The human-readable name of the rate-derivation basis.
    pub fn name(&self) -> &'static str {
        match self {
            FrameRateBasis::Normative => "normative",
            FrameRateBasis::Convention => "convention",
        }
    }
}

broadcast_core::impl_spec_display!(FrameRateBasis);

/// Exact integer frame rate in millihertz from VUI timing fields (H.264):
/// `round_half_up(1000 * time_scale / (2 * num_units_in_tick))`.
fn frame_rate_millihertz_from_timing(time_scale: u32, num_units_in_tick: u32) -> Option<u32> {
    if num_units_in_tick == 0 {
        return None;
    }
    let denominator = u128::from(num_units_in_tick).saturating_mul(H264_FIELD_PERIOD_FACTOR);
    if denominator == 0 {
        return None;
    }
    let numerator = u128::from(time_scale).saturating_mul(MILLIHERTZ_PER_HERTZ);
    let millihertz = numerator
        .checked_add(u128::from(num_units_in_tick))?
        .checked_div(denominator)?;
    u32::try_from(millihertz).ok()
}

/// Exact integer frame rate in millihertz from VUI timing fields (H.265
/// convention tier): `round_half_up(1000 * time_scale / num_units_in_tick)`.
fn frame_rate_millihertz_hevc_convention(time_scale: u32, num_units_in_tick: u32) -> Option<u32> {
    if num_units_in_tick == 0 {
        return None;
    }
    let denominator = u128::from(num_units_in_tick);
    let numerator = u128::from(time_scale).saturating_mul(MILLIHERTZ_PER_HERTZ);
    // round half up: add denominator/2
    let millihertz = numerator
        .checked_add(denominator / u128::from(ROUNDING_DIVISOR))?
        .checked_div(denominator)?;
    u32::try_from(millihertz).ok()
}

/// Normative tier (H.265 §E.3.2, `private/specs-verified/mpeg/transmux/codec/vui-timing-frame-rate.md` §2.7): the
/// picture interval is `ClockTick * elemental_duration`, `ClockTick = num_units / time_scale`,
/// so the picture rate is `time_scale / (num_units * elemental_duration)` Hz and
/// `millihertz = round_half_up(1000 * time_scale / (num_units * elemental_duration))`.
/// With `field_seq` the pictures are fields; the frame rate is half the picture rate
/// (assuming complementary field pairs), i.e. the denominator doubles.
fn frame_rate_millihertz_hevc_normative(
    time_scale: u32,
    num_units_in_tick: u32,
    elemental_duration: u32, // elemental_duration_in_tc_minus1 + 1
    field_seq: bool,
) -> Option<u32> {
    if num_units_in_tick == 0 || elemental_duration == 0 {
        return None;
    }
    // denominator ticks = num_units * elemental_duration, times 2 if field_seq
    let ticks = u128::from(num_units_in_tick).checked_mul(u128::from(elemental_duration))?;
    let ticks = if field_seq {
        ticks.checked_mul(HEVC_FIELD_SEQ_FACTOR)?
    } else {
        ticks
    };
    if ticks == 0 {
        return None;
    }
    let numerator = u128::from(time_scale).saturating_mul(MILLIHERTZ_PER_HERTZ);
    // round half up
    let millihertz = numerator
        .checked_add(ticks / u128::from(ROUNDING_DIVISOR))?
        .checked_div(ticks)?;
    u32::try_from(millihertz).ok()
}

/// H.265 frame-rate derivation from the parsed VUI timing facts, per
/// `private/specs-verified/mpeg/transmux/codec/vui-timing-frame-rate.md` §2.7.
///
/// * Tier A (normative): HRD fixed picture rate present. `field_seq_flag = 1` halves the
///   picture rate (assumes complementary field pairs); `frame_field_info_present_flag = 1`
///   with `field_seq_flag = 0` leaves the cadence to the per-picture `pic_struct` SEI, so no
///   value.
/// * Tier B (convention, implementation-defined): no HRD fixed rate, `field_seq_flag = 0`
///   and `frame_field_info_present_flag = 0`: `vui_time_scale / vui_num_units_in_tick`.
/// * Otherwise `None`.
fn hevc_frame_rate_from_timing(
    timing: &broadcast_bitstream::sps::HevcVuiTiming,
) -> Option<(u32, FrameRateBasis)> {
    let (num_units, time_scale) = (timing.num_units_in_tick(), timing.time_scale());
    if num_units == 0 {
        return None;
    }
    match timing.hrd_fixed_pic_rate() {
        Some(ed) => {
            if !timing.field_seq() && timing.frame_field_info_present() {
                return None;
            }
            let value = frame_rate_millihertz_hevc_normative(
                time_scale,
                num_units,
                ed,
                timing.field_seq(),
            )?;
            Some((value, FrameRateBasis::Normative))
        }
        None => {
            if timing.field_seq() || timing.frame_field_info_present() {
                return None;
            }
            let value = frame_rate_millihertz_hevc_convention(time_scale, num_units)?;
            Some((value, FrameRateBasis::Convention))
        }
    }
}

/// Combine an SPS VUI timing (if any) with a VPS timing fallback, per
/// `private/specs-verified/mpeg/transmux/codec/hevc-vps-timing.md` §3-§4. The SPS timing wins when
/// present (the spec requires the two to be equal when both are present; the
/// VPS is then ignored). Otherwise the VPS timing is used together with the
/// SPS interlace facts (`field_seq` / `frame_field_info_present` from
/// `decode_hevc_interlace_sps`, which already applies the §E.3.1 inferences),
/// with `hrd_fixed_pic_rate = None` (VPS HRD is not used, so the result is at
/// most tier B). Returns `None` when neither carries timing, or when the VPS
/// timing is unusable (either value 0).
///
/// Applying the inheritance when the SPS has no VUI at all is an inference of
/// this derivation (doc §4), since §3 phrases the inference in terms of "when
/// not present" inside the VUI.
fn hevc_timing_with_vps_fallback(
    sps: Option<broadcast_bitstream::sps::HevcVuiTiming>,
    interlace: broadcast_bitstream::sps::HevcInterlaceSps,
    vps: Option<broadcast_bitstream::sps::HevcVpsTiming>,
) -> Option<broadcast_bitstream::sps::HevcVuiTiming> {
    if let Some(t) = sps {
        return Some(t);
    }
    let v = vps?;
    if v.num_units_in_tick() == 0 || v.time_scale() == 0 {
        return None;
    }
    Some(broadcast_bitstream::sps::HevcVuiTiming::new(
        v.num_units_in_tick(),
        v.time_scale(),
        interlace.field_seq(),
        interlace.frame_field_info_present(),
        None,
    ))
}

/// Nominal frame rate of a video track, in millihertz (1/1000 Hz), plus the
/// basis (normative vs. convention) on which it was derived.
///
/// H.264 (ITU-T H.264 §E.2.1): when VUI `timing_info_present_flag` is 1,
/// `round_half_up(1000 * time_scale / (2 * num_units_in_tick))`. Tier
/// "normative" when `fixed_frame_rate_flag == 1`, "convention" otherwise
/// (owner-approved: both emit the same value).
///
/// H.265 (ITU-T H.265 §E.2.1 + hrd_parameters): see
/// `private/specs-verified/mpeg/transmux/codec/vui-timing-frame-rate.md` §2.7.
///
/// H.266 (§7.3.5.1, §7.3.5.2): `time_scale / (num_units_in_tick *
/// elemental_duration_in_tc)` of the highest sub-layer when the SPS HRD states
/// a fixed picture interval; always "normative".
pub fn nominal_frame_rate(config: &CodecConfig) -> Option<(u32, FrameRateBasis)> {
    match config {
        CodecConfig::Avc { config, .. } => {
            let sps = config.config.sps.first()?;
            let timing = broadcast_bitstream::sps::decode_avc_vui_timing(sps.get()).ok()??;
            let num_units = timing.num_units_in_tick();
            let time_scale = timing.time_scale();
            if num_units == 0 {
                return None;
            }
            let value = frame_rate_millihertz_from_timing(time_scale, num_units)?;
            let basis = if timing.fixed_frame_rate() {
                FrameRateBasis::Normative
            } else {
                FrameRateBasis::Convention
            };
            Some((value, basis))
        }
        CodecConfig::Hevc { config, .. } => {
            let sps_nal = config
                .config
                .arrays
                .iter()
                .find(|a| a.nal_unit_type == HEVC_SPS_NUT)?
                .nalus
                .first()?
                .get();
            let sps_timing = broadcast_bitstream::sps::decode_hevc_vui_timing(sps_nal)
                .ok()
                .flatten();
            let interlace = broadcast_bitstream::sps::decode_hevc_interlace_sps(sps_nal)
                .ok()
                .unwrap_or_default();
            // VPS fallback: only when the SPS carries no VUI timing. A missing
            // VPS array means no fallback (None as before).
            let vps_timing = config
                .config
                .arrays
                .iter()
                .find(|a| a.nal_unit_type == HEVC_VPS_NUT)
                .and_then(|a| a.nalus.first())
                .and_then(|n| {
                    broadcast_bitstream::sps::decode_hevc_vps_timing(n.get())
                        .ok()
                        .flatten()
                });
            let timing = hevc_timing_with_vps_fallback(sps_timing, interlace, vps_timing)?;
            hevc_frame_rate_from_timing(&timing)
        }
        CodecConfig::Vvc { config, .. } => {
            let info = broadcast_bitstream::sps::decode_vvc_sps(config.config.sps()?).ok()?;
            let (pictures, per) = info.timing()?.picture_rate()?;
            let frame_period_pictures = if info.sps_field_seq_flag() == Some(true) {
                VVC_FIELDS_PER_FRAME
            } else {
                1
            };
            let numerator = u128::from(pictures).checked_mul(MILLIHERTZ_PER_HERTZ)?;
            let denominator = u128::from(per).checked_mul(frame_period_pictures)?;
            let millihertz = numerator
                .checked_add(denominator / u128::from(ROUNDING_DIVISOR))?
                .checked_div(denominator)?;
            Some((u32::try_from(millihertz).ok()?, FrameRateBasis::Normative))
        }
        _ => None,
    }
}

/// A field-coded VVC sequence (`sps_field_seq_flag` 1) counts two pictures to
/// a frame (ITU-T H.266 §7.4.3.2.1).
const VVC_FIELDS_PER_FRAME: u128 = 2;

/// Nominal frame rate of a video track, in millihertz (1/1000 Hz), derived
/// solely from the SPS VUI timing information.
///
/// Thin wrapper around [`nominal_frame_rate`] that discards the basis; kept
/// for `hls-runtime` and other callers. Returns `None` whenever
/// [`nominal_frame_rate`] returns `None`.
pub fn nominal_frame_rate_millihertz(config: &CodecConfig) -> Option<u32> {
    nominal_frame_rate(config).map(|(v, _)| v)
}

/// 16.16 fixed-point presentation size (the value written into `tkhd`).
fn presentation_size_fixed(
    display: Option<&crate::ir::DisplayGeometry>,
    coded_width: u16,
    coded_height: u16,
) -> (u64, u64) {
    let Some(display) = display else {
        return (
            (u64::from(coded_width)) << FIXED_16_16_FRACTION_BITS,
            (u64::from(coded_height)) << FIXED_16_16_FRACTION_BITS,
        );
    };
    let out = display.output_rect;
    let height = (u64::from(out.height())) << FIXED_16_16_FRACTION_BITS;
    let width = match display.typed_sample_aspect_ratio() {
        Some(sar) => {
            let sar_w = u64::from(sar.width());
            let sar_h = u64::from(sar.height());
            if sar_h == 0 {
                (u64::from(out.width())) << FIXED_16_16_FRACTION_BITS
            } else {
                let num = u64::from(out.width()) * sar_w * (1 << FIXED_16_16_FRACTION_BITS);
                (num + sar_h / ROUNDING_DIVISOR)
                    .checked_div(sar_h)
                    .unwrap_or((u64::from(out.width())) << FIXED_16_16_FRACTION_BITS)
            }
        }
        None => (u64::from(out.width())) << FIXED_16_16_FRACTION_BITS,
    };
    (width, height)
}

/// tkhd presentation size for an AVC/HEVC video track per ISO/IEC 14496-12:2026
/// §8.3.2 and ETSI TS 103 285 §5.1.2: cropped output size, then rescaled for
/// the sample aspect ratio (horizontal only), as 16.16 fixed point.
fn tkhd_presentation_size(
    display: Option<&crate::ir::DisplayGeometry>,
    coded_width: u16,
    coded_height: u16,
) -> (u32, u32) {
    let (width, height) = presentation_size_fixed(display, coded_width, coded_height);
    (
        u32::try_from(width).unwrap_or(u32::MAX),
        u32::try_from(height).unwrap_or(u32::MAX),
    )
}

/// Build one CMAF media segment (`styp` + `moof` + `mdat`) carrying the given
/// per-track samples. Each `trun.data_offset` is computed from the finished
/// `moof` size (the tracks' sample data are concatenated into a single `mdat`
/// in track order, resolved against the `default-base-is-moof` base).
///
/// Delegates to [`build_media_segment_with_events`] with an empty `emsgs`
/// slice (identical output).
pub fn build_media_segment(
    sequence_number: u32,
    tracks: &[FragmentTrackData<'_>],
) -> Result<Vec<u8>> {
    build_media_segment_with_events(sequence_number, tracks, &[])
}

/// Build one CMAF media segment (`styp` + one or more `emsg` boxes + `moof` +
/// `mdat`), optionally carrying inband timed-metadata events.
///
/// # Box order
///
/// This writer places each [`EmsgBox`] at the start of the segment, after the
/// `styp` segment-type box but *before* the `moof`; the boxes in `emsgs` are
/// emitted in the order given. DASH-IF Interoperability Point Part 10 §6.1
/// (`private/specs-verified/dash/dashif-iop-part10-v5.0.0/part10-events-and-timed-metadata.md`)
/// governs the event semantics, not this box order. A common consumer is SCTE 35
/// in-band ad-insertion signalling (`scheme_id_uri = "urn:scte:scte35:2013:bin"`,
/// ANSI/SCTE 214-1:2024 §7.7.3 (`private/specs-verified/scte/dash/scte-214-1-2024.md`) —
/// DASH-IF Part 10 §7.3).
///
/// # Timing
///
/// [`isobmff::emsg::PresentationTime::Delta`] (version 0) expresses the event time relative to
/// the segment's earliest presentation time in `timescale` ticks.
/// [`isobmff::emsg::PresentationTime::Absolute`] (version 1) expresses an absolute
/// representation-timeline position, per ISO/IEC 23009-1 §5.10.3.3.
///
/// # Empty slice
///
/// When `emsgs` is empty this function produces byte-identical output to
/// [`build_media_segment`].
pub fn build_media_segment_with_events(
    sequence_number: u32,
    tracks: &[FragmentTrackData<'_>],
    emsgs: &[EmsgBox<'_>],
) -> Result<Vec<u8>> {
    build_chunk(sequence_number, tracks, true, emsgs, &[])
}

/// `styp` major brand of a CMAF segment or low-latency chunk (ISO/IEC 14496-12:2026
/// §8.14.2); one brand set so chunk concatenation equals the whole segment.
const STYP_MAJOR_BRAND: [u8; 4] = isobmff::registered::Brand::Msdh.fourcc();
const STYP_COMPATIBLE_BRANDS: [[u8; 4]; 2] = [
    isobmff::registered::Brand::Msdh.fourcc(),
    isobmff::registered::Brand::Msix.fourcc(),
];

/// The one `styp` brand set a CMAF segment or low-latency chunk is written
/// under, so a streaming muxer's fragment and the batch builders agree.
pub(crate) fn cmaf_segment_brands() -> isobmff::writer::SegmentBrands {
    isobmff::writer::SegmentBrands {
        major_brand: STYP_MAJOR_BRAND,
        minor_version: 0,
        compatible_brands: STYP_COMPATIBLE_BRANDS.to_vec(),
    }
}

/// A sample's own timestamp for deriving a missing span from its neighbours:
/// its presentation time when it carries one, else its decode time.
pub(crate) fn sample_timestamp(sample: &Sample) -> Option<i64> {
    sample.timing.and_then(|t| t.pts().or_else(|| t.dts()))
}

/// A data sample's stated duration, else the distance to the next sample of
/// its track (or to the previous one for the last sample), matching the TS
/// demuxer's old one-behind span rule for a sample with no stated length.
pub(crate) fn resolved_duration(sample: &Sample, next: Option<i64>, prev: Option<i64>) -> u32 {
    if let Some(duration) = sample.timing.and_then(|t| t.duration()) {
        return duration;
    }
    let Some(here) = sample_timestamp(sample) else {
        return 0;
    };
    let delta = match next {
        Some(next) => next.saturating_sub(here).max(0),
        None => prev.map_or(0, |prev| here.saturating_sub(prev).max(0)),
    };
    u32::try_from(delta).unwrap_or(u32::MAX)
}

/// Map the IR onto the writer's one fragment builder, which emits
/// `[styp] [emsg]* moof mdat` over a run of samples.
///
/// The single builder behind [`build_media_segment_with_events`] and the LL-DASH
/// and LL-HLS chunk/part builders: same `trun` flags and `default-base-is-moof`
/// offset resolution everywhere, so a segment's chunks concatenate to the
/// whole-segment coded-sample stream. `with_styp` gates the leading `styp`
/// (first chunk of a segment only); `emsgs` follow it and precede the `moof`
/// (ISO/IEC 14496-12:2026 §8.8, DASH-IF IOP Part 10 §6.1).
pub(crate) fn build_chunk(
    sequence_number: u32,
    tracks: &[FragmentTrackData<'_>],
    with_styp: bool,
    emsgs: &[EmsgBox<'_>],
    data_tracks: &[broadcast_core::ids::TrackId],
) -> Result<Vec<u8>> {
    let mut metas: Vec<Vec<isobmff::writer::SampleMeta>> = Vec::with_capacity(tracks.len());
    for ft in tracks {
        let derive = data_tracks.contains(&ft.track_id);
        metas.push(
            ft.samples
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let duration = s.timing.and_then(|t| t.duration()).unwrap_or_else(|| {
                        if !derive {
                            return 0;
                        }
                        let next = ft.samples.get(i + 1).and_then(sample_timestamp);
                        let prev = i
                            .checked_sub(1)
                            .and_then(|p| ft.samples.get(p))
                            .and_then(sample_timestamp);
                        resolved_duration(s, next, prev)
                    });
                    Ok(isobmff::writer::SampleMeta {
                        duration,
                        composition_offset: s.composition_offset()?.unwrap_or(0),
                        sync: s.flags.is_sync,
                        aux: s
                            .protection
                            .as_deref()
                            .map(isobmff::writer::SampleAux::from),
                        description_index: isobmff::plan::DEFAULT_DESCRIPTION_INDEX,
                    })
                })
                .collect::<Result<Vec<_>>>()?,
        );
    }
    let mut sample_sets: Vec<Vec<isobmff::writer::SampleData<'_>>> =
        Vec::with_capacity(tracks.len());
    for (ft, track_metas) in tracks.iter().zip(&metas) {
        sample_sets.push(
            ft.samples
                .iter()
                .zip(track_metas)
                .map(|(s, meta)| isobmff::writer::SampleData {
                    meta,
                    data: &s.data,
                })
                .collect(),
        );
    }
    let fragment_tracks: Vec<isobmff::writer::FragmentTrack<'_>> = tracks
        .iter()
        .enumerate()
        .map(|(i, ft)| isobmff::writer::FragmentTrack {
            track_id: broadcast_core::ids::TrackId::new(ft.track_id.value()),
            base_decode_time: ft.base_media_decode_time,
            samples: &sample_sets[i],
            trex: Default::default(),
        })
        .collect();
    let styp = with_styp.then(cmaf_segment_brands);
    let options = isobmff::writer::FragmentOptions {
        sequence_number,
        styp: styp.as_ref(),
        events: emsgs,
        layout: None,
        position: 0,
    };
    Ok(isobmff::writer::fragmented_segment(&fragment_tracks, &options)?.bytes)
}

#[cfg(test)]
mod frame_rate_tests {
    use super::frame_rate_millihertz_from_timing;

    #[test]
    fn table() {
        assert_eq!(frame_rate_millihertz_from_timing(60000, 1001), Some(29970));
        assert_eq!(frame_rate_millihertz_from_timing(120000, 1001), Some(59940));
        assert_eq!(frame_rate_millihertz_from_timing(50, 1), Some(25000));
        assert_eq!(frame_rate_millihertz_from_timing(1, 0), None);
        // round half up
        assert_eq!(frame_rate_millihertz_from_timing(1, 3), Some(167));
    }
}

#[cfg(test)]
mod hevc_rate_rules_tests {
    use super::{FrameRateBasis, hevc_frame_rate_from_timing, hevc_timing_with_vps_fallback};
    use broadcast_bitstream::sps::{HevcInterlaceSps, HevcVpsTiming, HevcVuiTiming};

    fn t(
        num: u32,
        scale: u32,
        field_seq: bool,
        ffip: bool,
        ed: Option<u32>,
    ) -> Option<(u32, FrameRateBasis)> {
        hevc_frame_rate_from_timing(&HevcVuiTiming::new(num, scale, field_seq, ffip, ed))
    }

    const N: FrameRateBasis = FrameRateBasis::Normative;
    const C: FrameRateBasis = FrameRateBasis::Convention;

    #[test]
    fn tier_a_uses_the_elemental_duration() {
        assert_eq!(t(1, 25, false, false, Some(1)), Some((25_000, N)));
        // elemental_duration_in_tc_minus1 = 1 => interval doubles => half the rate
        assert_eq!(t(1, 25, false, false, Some(2)), Some((12_500, N)));
        // 1001/60000 tick, 2 ticks per picture => 29.970
        assert_eq!(t(1001, 60_000, false, false, Some(2)), Some((29_970, N)));
    }

    #[test]
    fn tier_a_field_sequence_halves_the_picture_rate() {
        assert_eq!(t(1, 50, true, true, Some(1)), Some((25_000, N)));
        assert_eq!(t(1, 50, true, true, Some(2)), Some((12_500, N)));
    }

    #[test]
    fn frame_field_info_without_field_seq_is_not_derivable() {
        // pic_struct (picture timing SEI) decides the cadence: no value, with or without HRD.
        assert_eq!(t(1, 25, false, true, Some(1)), None);
        assert_eq!(t(1, 25, false, true, None), None);
    }

    #[test]
    fn tier_b_is_the_clock_tick_convention_only_for_plain_frames() {
        assert_eq!(t(1, 25, false, false, None), Some((25_000, C)));
        assert_eq!(t(1001, 30_000, false, false, None), Some((29_970, C)));
        // field sequence without HRD fixed rate: not derivable
        assert_eq!(t(1, 25, true, true, None), None);
        assert_eq!(t(1, 25, true, false, None), None);
    }

    #[test]
    fn degenerate_inputs_give_none() {
        assert_eq!(t(0, 25, false, false, None), None);
        assert_eq!(t(0, 25, false, false, Some(1)), None);
        assert_eq!(t(1, 25, false, false, Some(0)), None);
        // 1000 * u32::MAX millihertz does not fit u32: overflow => None.
        assert_eq!(t(1, u32::MAX, false, false, None), None);
    }

    fn vps(num: u32, scale: u32) -> Option<HevcVpsTiming> {
        Some(HevcVpsTiming::new(num, scale))
    }

    #[test]
    fn vps_fallback_sps_wins() {
        let sps = Some(HevcVuiTiming::new(1, 25, false, false, None));
        let inter = HevcInterlaceSps::default();
        let vps = vps(1001, 30000);
        let t = hevc_timing_with_vps_fallback(sps, inter, vps).unwrap();
        let rate = hevc_frame_rate_from_timing(&t).unwrap();
        assert_eq!(rate, (25_000, FrameRateBasis::Convention));
    }

    #[test]
    fn vps_fallback_vps_only_convention() {
        let inter = HevcInterlaceSps::default();
        let vps = vps(1001, 30000);
        let t = hevc_timing_with_vps_fallback(None, inter, vps).unwrap();
        let rate = hevc_frame_rate_from_timing(&t).unwrap();
        assert_eq!(rate, (29_970, FrameRateBasis::Convention));
    }

    #[test]
    fn vps_fallback_none_none() {
        let inter = HevcInterlaceSps::default();
        assert!(hevc_timing_with_vps_fallback(None, inter, None).is_none());
    }

    #[test]
    fn vps_fallback_field_seq_none_rate() {
        let inter = HevcInterlaceSps::new(true, false);
        let vps = vps(1001, 30000);
        let t = hevc_timing_with_vps_fallback(None, inter, vps).unwrap();
        assert!(hevc_frame_rate_from_timing(&t).is_none());
    }

    #[test]
    fn vps_fallback_frame_field_info_none_rate() {
        let inter = HevcInterlaceSps::new(false, true);
        let vps = vps(1001, 30000);
        let t = hevc_timing_with_vps_fallback(None, inter, vps).unwrap();
        assert!(hevc_frame_rate_from_timing(&t).is_none());
    }

    #[test]
    fn vps_fallback_zero_units_none() {
        let inter = HevcInterlaceSps::default();
        let v0 = Some(HevcVpsTiming::new(0, 30000));
        assert!(hevc_timing_with_vps_fallback(None, inter, v0).is_none());
        let v1 = Some(HevcVpsTiming::new(1001, 0));
        assert!(hevc_timing_with_vps_fallback(None, inter, v1).is_none());
    }
}
