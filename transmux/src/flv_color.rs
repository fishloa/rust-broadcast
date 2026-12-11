//! The E-RTMP `colorInfo` metadata frame against the IR (Enhanced RTMP v2
//! "Metadata Frame", `private/specs-verified/rtmp/enhanced/enhanced-rtmp-v2-normative.md`):
//! `hdrMdcv` and `hdrCll` are the track's HDR static metadata
//! ([`TrackSpec::hdr`]), and `colorConfig`'s three ITU-T H.273 indices are the
//! colour description of its display geometry ([`TrackSpec::display`]).
//!
//! The units differ: `colorInfo` states chromaticity as a CIE 1931 `x`/`y`
//! number and luminance in cd/m2, while the IR keeps the H.265 D.3.28 /
//! D.3.35 integers (chromaticity in increments of 0.00002, mastering
//! luminance in 0.0001 cd/m2, light levels in 1 cd/m2). `bitDepth` restates
//! the codec configuration and is not kept.

use broadcast_bitstream::facts::{ColourDescription, VideoFormat, VideoSignalType};
use broadcast_bitstream::hdr::HdrStaticMetadata;
use isobmff::hdr_boxes::{ChromaticityXy, ContentLightLevel, MasteringDisplayColourVolume};
use rtmp_runtime::flv::ColorInfo;

use crate::ir::TrackSpec;

/// Chromaticity increments per unit (H.265 D.3.28: increments of 0.00002).
const CHROMATICITY_PER_UNIT: f64 = 50_000.0;
/// Mastering luminance increments per cd/m2 (H.265 D.3.28: 0.0001 cd/m2).
const MASTERING_LUMINANCE_PER_NIT: f64 = 10_000.0;
/// Content light level increments per cd/m2 (H.265 D.3.35: 1 cd/m2).
const LIGHT_LEVEL_PER_NIT: f64 = 1.0;
/// Added before truncation, so a scaled value rounds to the nearest integer.
const ROUNDING_BIAS: f64 = 0.5;

/// The `hdrMdcv` property names, primaries in the H.265 SEI order (green,
/// blue, red) then the white point.
const MDCV_PRIMARIES: [(&str, &str); 3] =
    [("greenX", "greenY"), ("blueX", "blueY"), ("redX", "redY")];
const MDCV_WHITE_POINT: (&str, &str) = ("whitePointX", "whitePointY");
const MDCV_MAX_LUMINANCE: &str = "maxLuminance";
const MDCV_MIN_LUMINANCE: &str = "minLuminance";

/// `value` times `scale`, rounded, when it is a finite, non-negative number
/// that fits `T`.
fn scaled<T: TryFrom<u64>>(value: f64, scale: f64) -> Option<T> {
    let scaled = value * scale + ROUNDING_BIAS;
    if !scaled.is_finite() || scaled < 0.0 {
        return None;
    }
    // A float-to-integer cast saturates, so a value past `u64` cannot fit `T`
    // and is refused by the conversion.
    T::try_from(scaled as u64).ok()
}

fn mdcv_value(info: &ColorInfo, name: &str) -> Option<f64> {
    info.mdcv
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| *value)
}

fn chromaticity(info: &ColorInfo, (x, y): (&str, &str)) -> Option<ChromaticityXy> {
    Some(ChromaticityXy {
        x: scaled::<u16>(mdcv_value(info, x)?, CHROMATICITY_PER_UNIT)?,
        y: scaled::<u16>(mdcv_value(info, y)?, CHROMATICITY_PER_UNIT)?,
    })
}

fn mastering_display(info: &ColorInfo) -> Option<MasteringDisplayColourVolume> {
    let [green, blue, red] = MDCV_PRIMARIES;
    Some(MasteringDisplayColourVolume {
        display_primaries: [
            chromaticity(info, green)?,
            chromaticity(info, blue)?,
            chromaticity(info, red)?,
        ],
        white_point: chromaticity(info, MDCV_WHITE_POINT)?,
        max_display_mastering_luminance: scaled(
            mdcv_value(info, MDCV_MAX_LUMINANCE)?,
            MASTERING_LUMINANCE_PER_NIT,
        )?,
        min_display_mastering_luminance: scaled(
            mdcv_value(info, MDCV_MIN_LUMINANCE)?,
            MASTERING_LUMINANCE_PER_NIT,
        )?,
    })
}

fn content_light_level(info: &ColorInfo) -> Option<ContentLightLevel> {
    Some(ContentLightLevel {
        max_content_light_level: scaled::<u16>(info.max_cll?, LIGHT_LEVEL_PER_NIT)?,
        max_pic_average_light_level: scaled::<u16>(info.max_fall?, LIGHT_LEVEL_PER_NIT)?,
    })
}

/// The HDR static metadata `info` states, merged with `base`: a stated
/// `hdrMdcv` or `hdrCll` replaces that part, and the other part stays from
/// the codec. A part that was stated but does not read in range is left as
/// the base had it.
pub(crate) fn merged_hdr_of(
    info: &ColorInfo,
    base: Option<&HdrStaticMetadata>,
) -> Option<HdrStaticMetadata> {
    let mdcv = (!info.mdcv.is_empty())
        .then(|| mastering_display(info))
        .flatten()
        .or_else(|| base.and_then(|hdr| hdr.mastering_display().copied()));
    let cll = (info.max_cll.is_some() || info.max_fall.is_some())
        .then(|| content_light_level(info))
        .flatten()
        .or_else(|| base.and_then(|hdr| hdr.content_light_level().copied()));
    let hdr = HdrStaticMetadata::new(mdcv, cll);
    (!hdr.is_empty()).then_some(hdr)
}

/// Whether `info` states HDR values that cannot be held: a stated part that
/// is incomplete or out of range. Values the codec already carries are not
/// lost, but the caller reports the refusal.
pub(crate) fn hdr_refused(info: &ColorInfo) -> bool {
    (!info.mdcv.is_empty() && mastering_display(info).is_none())
        || ((info.max_cll.is_some() || info.max_fall.is_some())
            && content_light_level(info).is_none())
}

fn index(value: Option<f64>) -> Option<u8> {
    scaled(value?, 1.0)
}

/// The colour description `info`'s `colorConfig` states, when it states all
/// three indices.
pub(crate) fn colour_of(info: &ColorInfo) -> Option<ColourDescription> {
    Some(ColourDescription::from_wire(
        index(info.color_primaries)?,
        index(info.transfer_characteristics)?,
        index(info.matrix_coefficients)?,
    ))
}

/// Whether `info` states any `colorConfig` index.
pub(crate) fn states_colour(info: &ColorInfo) -> bool {
    info.color_primaries.is_some()
        || info.transfer_characteristics.is_some()
        || info.matrix_coefficients.is_some()
}

/// Apply `colour` to `spec`'s display geometry when the codec signalled
/// none: the video signal type keeps a signalled format and range, or takes
/// the specification's inferred ones (format 5, limited range, H.264
/// §E.2.1). Whether it was applied: a track with no geometry, or whose
/// codec already states a colour description, keeps its own.
pub(crate) fn apply_colour(spec: &mut TrackSpec, colour: ColourDescription) -> bool {
    let Some(display) = spec.display.as_mut() else {
        return false;
    };
    if display.video_signal.is_some_and(|v| v.colour().is_some()) {
        return display.video_signal.and_then(|v| v.colour()) == Some(colour);
    }
    let (format, full_range) = display
        .video_signal
        .map_or((VideoFormat::inferred(), false), |v| {
            (v.video_format(), v.full_range())
        });
    display.video_signal = Some(VideoSignalType::new(format, full_range, Some(colour)));
    true
}

fn chromaticity_units(value: u16) -> f64 {
    f64::from(value) / CHROMATICITY_PER_UNIT
}

/// The `colorInfo` a video track's IR states: the signalled colour
/// description of its display geometry and its HDR static metadata. `None`
/// when it states neither.
#[must_use]
pub fn flv_color_info(spec: &TrackSpec) -> Option<ColorInfo> {
    let colour = spec
        .display
        .as_ref()
        .and_then(|d| d.video_signal)
        .and_then(|v| v.colour());
    let hdr = spec.hdr.as_ref();
    if colour.is_none() && hdr.is_none_or(HdrStaticMetadata::is_empty) {
        return None;
    }
    let mut info = ColorInfo::default();
    if let Some(colour) = colour {
        info.color_primaries = Some(f64::from(colour.primaries().code()));
        info.transfer_characteristics = Some(f64::from(colour.transfer().code()));
        info.matrix_coefficients = Some(f64::from(colour.matrix().code()));
    }
    if let Some(light) = hdr.and_then(HdrStaticMetadata::content_light_level) {
        info.max_cll = Some(f64::from(light.max_content_light_level) / LIGHT_LEVEL_PER_NIT);
        info.max_fall = Some(f64::from(light.max_pic_average_light_level) / LIGHT_LEVEL_PER_NIT);
    }
    if let Some(mastering) = hdr.and_then(HdrStaticMetadata::mastering_display) {
        let mut mdcv = alloc::vec::Vec::new();
        for ((x, y), point) in MDCV_PRIMARIES
            .iter()
            .chain(core::iter::once(&MDCV_WHITE_POINT))
            .zip(
                mastering
                    .display_primaries
                    .iter()
                    .chain(core::iter::once(&mastering.white_point)),
            )
        {
            mdcv.push(((*x).into(), chromaticity_units(point.x)));
            mdcv.push(((*y).into(), chromaticity_units(point.y)));
        }
        mdcv.push((
            MDCV_MAX_LUMINANCE.into(),
            f64::from(mastering.max_display_mastering_luminance) / MASTERING_LUMINANCE_PER_NIT,
        ));
        mdcv.push((
            MDCV_MIN_LUMINANCE.into(),
            f64::from(mastering.min_display_mastering_luminance) / MASTERING_LUMINANCE_PER_NIT,
        ));
        info.mdcv = mdcv;
    }
    Some(info)
}
