//! The start of `vui_parameters()` that H.264 and H.265 lay out alike: aspect
//! ratio, overscan, video signal type with its colour description, chroma
//! sample location (H.264 §E.1.1, H.265 §E.2.1; the common syntax is in
//! `private/specs-verified/mpeg/transmux/codec/vui-colour-tables.md` and
//! `private/specs-verified/mpeg/display-geometry/SPEC-NOTES.md` §1). Both
//! codecs' VUI models hold one [`VuiPicture`] and carry on with their own
//! fields from `timing_info_present_flag` (H.264) or
//! `neutral_chroma_indication_flag` (H.265).

use crate::bitreader::BitReader;
use crate::error::{Error, Result};
use crate::facts::{
    AspectRatioIdc, ColourDescription, EXTENDED_SAR_IDC, VideoFormat, VideoSignalType,
};
use crate::ps_writer::RbspWriter;
use broadcast_core::error::InvalidValue;

const ASPECT_RATIO_IDC_BITS: usize = 8;
const SAR_DIMENSION_BITS: usize = 16;
const VIDEO_FORMAT_BITS: usize = 3;
const COLOUR_CODE_BITS: usize = 8;

/// Each field is `Some` exactly when its `*_present_flag` is 1 and the field was
/// read to its end, so a reader that stops early keeps the groups it finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct VuiPicture {
    pub(crate) aspect_ratio: Option<AspectRatioIdc>,
    pub(crate) overscan_appropriate: Option<bool>,
    pub(crate) video_signal: Option<VideoSignalType>,
    pub(crate) chroma_sample_loc: Option<ChromaSampleLoc>,
}

/// `chroma_sample_loc_type_top_field` and `chroma_sample_loc_type_bottom_field`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChromaSampleLoc {
    pub(crate) top_field: u32,
    pub(crate) bottom_field: u32,
}

pub(crate) fn read_aspect_ratio(r: &mut BitReader) -> Result<Option<AspectRatioIdc>> {
    if !r.read_flag("aspect_ratio_info_present_flag")? {
        return Ok(None);
    }
    let idc = r.read_bits(ASPECT_RATIO_IDC_BITS, "aspect_ratio_idc")? as u8;
    let extended = if idc == EXTENDED_SAR_IDC {
        let width = r.read_bits(SAR_DIMENSION_BITS, "sar_width")? as u16;
        let height = r.read_bits(SAR_DIMENSION_BITS, "sar_height")? as u16;
        Some((width, height))
    } else {
        None
    };
    Ok(Some(AspectRatioIdc::from_wire(idc, extended)))
}

pub(crate) fn read_overscan(r: &mut BitReader) -> Result<Option<bool>> {
    if !r.read_flag("overscan_info_present_flag")? {
        return Ok(None);
    }
    r.read_flag("overscan_appropriate_flag").map(Some)
}

pub(crate) fn read_video_signal(r: &mut BitReader) -> Result<Option<VideoSignalType>> {
    if !r.read_flag("video_signal_type_present_flag")? {
        return Ok(None);
    }
    let code = r.read_bits(VIDEO_FORMAT_BITS, "video_format")? as u8;
    let video_format = VideoFormat::from_wire(code).ok_or(Error::InvalidValue(
        InvalidValue::new("video_format", u64::from(code), "not a u(3) value"),
    ))?;
    let full_range = r.read_flag("video_full_range_flag")?;
    let colour = if r.read_flag("colour_description_present_flag")? {
        let primaries = r.read_bits(COLOUR_CODE_BITS, "colour_primaries")? as u8;
        let transfer = r.read_bits(COLOUR_CODE_BITS, "transfer_characteristics")? as u8;
        let matrix = r.read_bits(COLOUR_CODE_BITS, "matrix_coefficients")? as u8;
        Some(ColourDescription::from_wire(primaries, transfer, matrix))
    } else {
        None
    };
    Ok(Some(VideoSignalType::new(video_format, full_range, colour)))
}

pub(crate) fn read_chroma_sample_loc(r: &mut BitReader) -> Result<Option<ChromaSampleLoc>> {
    if !r.read_flag("chroma_loc_info_present_flag")? {
        return Ok(None);
    }
    Ok(Some(ChromaSampleLoc {
        top_field: r.read_ue_u32("chroma_sample_loc_type_top_field")?,
        bottom_field: r.read_ue_u32("chroma_sample_loc_type_bottom_field")?,
    }))
}

impl VuiPicture {
    /// Read the four groups in syntax order into `self`; on an error the groups
    /// read before it stay.
    #[cfg(feature = "hevc")]
    pub(crate) fn parse_into(&mut self, r: &mut BitReader) -> Result<()> {
        self.aspect_ratio = read_aspect_ratio(r)?;
        self.overscan_appropriate = read_overscan(r)?;
        self.video_signal = read_video_signal(r)?;
        self.chroma_sample_loc = read_chroma_sample_loc(r)?;
        Ok(())
    }

    pub(crate) fn write(&self, w: &mut RbspWriter) -> Result<()> {
        w.flag(
            self.aspect_ratio.is_some(),
            "aspect_ratio_info_present_flag",
        )?;
        if let Some(aspect) = &self.aspect_ratio {
            w.byte(aspect.idc(), "aspect_ratio_idc")?;
            if let AspectRatioIdc::ExtendedSar {
                sar_width,
                sar_height,
            } = aspect
            {
                w.bits(
                    u64::from(*sar_width),
                    SAR_DIMENSION_BITS as u32,
                    "sar_width",
                )?;
                w.bits(
                    u64::from(*sar_height),
                    SAR_DIMENSION_BITS as u32,
                    "sar_height",
                )?;
            }
        }
        w.flag(
            self.overscan_appropriate.is_some(),
            "overscan_info_present_flag",
        )?;
        if let Some(appropriate) = self.overscan_appropriate {
            w.flag(appropriate, "overscan_appropriate_flag")?;
        }
        w.flag(
            self.video_signal.is_some(),
            "video_signal_type_present_flag",
        )?;
        if let Some(signal) = &self.video_signal {
            w.bits(
                u64::from(signal.video_format().code()),
                VIDEO_FORMAT_BITS as u32,
                "video_format",
            )?;
            w.flag(signal.full_range(), "video_full_range_flag")?;
            w.flag(signal.colour().is_some(), "colour_description_present_flag")?;
            if let Some(colour) = signal.colour() {
                w.byte(colour.primaries().code(), "colour_primaries")?;
                w.byte(colour.transfer().code(), "transfer_characteristics")?;
                w.byte(colour.matrix().code(), "matrix_coefficients")?;
            }
        }
        w.flag(
            self.chroma_sample_loc.is_some(),
            "chroma_loc_info_present_flag",
        )?;
        if let Some(loc) = &self.chroma_sample_loc {
            w.ue(u64::from(loc.top_field), "chroma_sample_loc_type_top_field")?;
            w.ue(
                u64::from(loc.bottom_field),
                "chroma_sample_loc_type_bottom_field",
            )?;
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "hevc"))]
mod tests {
    use super::*;
    use test_fixtures::bits::BitWriter;

    fn parse(bytes: &[u8]) -> Result<VuiPicture> {
        let mut r = BitReader::from_rbsp(bytes, "VUI picture")?;
        let mut picture = VuiPicture::default();
        picture.parse_into(&mut r)?;
        Ok(picture)
    }

    #[test]
    fn every_wire_code_survives_parse_then_write() {
        let mut rng = 0x2545F4914F6CDD1Du64;
        let mut next = move |modulus: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng % modulus
        };
        for _ in 0..2000 {
            let mut s = BitWriter::new();
            let aspect = next(2) == 1;
            s.bit(aspect);
            if aspect {
                let idc = next(256);
                s.u(8, idc);
                if idc == u64::from(EXTENDED_SAR_IDC) {
                    s.u(16, next(65536));
                    s.u(16, next(65536));
                }
            }
            let overscan = next(2) == 1;
            s.bit(overscan);
            if overscan {
                s.bit(next(2) == 1);
            }
            let signal = next(2) == 1;
            s.bit(signal);
            if signal {
                s.u(3, next(8));
                s.bit(next(2) == 1);
                let colour = next(2) == 1;
                s.bit(colour);
                if colour {
                    s.u(8, next(256));
                    s.u(8, next(256));
                    s.u(8, next(256));
                }
            }
            let loc = next(2) == 1;
            s.bit(loc);
            if loc {
                s.ue(next(100));
                s.ue(next(100));
            }
            let nbits = s.bit_len();
            let bytes = s.trailing();
            let picture = parse(&bytes).expect("parses");
            let mut w = RbspWriter::new();
            picture.write(&mut w).expect("writes");
            assert_eq!(w.bits_written(), nbits);
            w.trailing_bits().expect("trailing");
            assert_eq!(
                parse(w.rbsp_bytes()).expect("re-parses"),
                picture,
                "{bytes:02x?}"
            );
        }
    }

    #[test]
    fn a_group_cut_short_is_not_kept_but_the_ones_before_it_are() {
        let mut s = BitWriter::new();
        s.bit(true).u(8, 1);
        s.bit(true).bit(true);
        s.bit(true).u(3, 1).bit(false);
        let bytes = s.finish();
        let mut r = BitReader::from_rbsp(&bytes, "VUI picture").expect("reader");
        let mut picture = VuiPicture::default();
        assert!(picture.parse_into(&mut r).is_err());
        assert_eq!(picture.aspect_ratio, Some(AspectRatioIdc::Square));
        assert_eq!(picture.overscan_appropriate, Some(true));
        assert_eq!(picture.video_signal, None);
        assert_eq!(picture.chroma_sample_loc, None);
    }
}
