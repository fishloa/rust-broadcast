//! SPS-dependent NAL helpers that build on the bitstream layer.
//!
//! These functions decode an SPS to answer a question about it, so they need
//! [`broadcast_bitstream::sps`]. The NAL classification they build on is
//! [`broadcast_bitstream::nal`].

use broadcast_bitstream::annexb::iter_length_prefixed_nals;
use broadcast_bitstream::nal::{AVC_NAL_SPS, NalCodec, nal_unit_type};
use isobmff::hevc_config::HEVCConfigurationBox;
use isobmff::nalu_types::{HEVC_PPS_NUT, HEVC_SPS_NUT, HEVC_VPS_NUT, HevcNalUnit};

use crate::error::{Error, Result};
use crate::pipeline::{CodecConfig, Sample};
use alloc::vec::Vec;

/// Output-rectangle `(width, height)` of an H.264 SPS NAL, clamped to `u16`.
///
/// This is the rule the TS demuxer applies to `TrackSpec` dimensions: the
/// luma size after frame cropping (`decode_avc_sps`), `None` if the SPS does
/// not decode.
pub fn avc_sps_dimensions(sps: &[u8]) -> Option<(u16, u16)> {
    let info = broadcast_bitstream::sps::decode_avc_sps(sps).ok()?;
    Some((
        info.width().min(u32::from(u16::MAX)) as u16,
        info.height().min(u32::from(u16::MAX)) as u16,
    ))
}

/// Dimensions from the first decodable SPS (type 7) in a 4-byte length-prefixed
/// H.264 access unit, per [`avc_sps_dimensions`]. `None` if the buffer is
/// malformed or carries no decodable SPS.
pub fn avc_access_unit_dimensions(au: &[u8]) -> Option<(u16, u16)> {
    iter_length_prefixed_nals(au)
        .ok()?
        .into_iter()
        .filter(|nal| nal_unit_type(NalCodec::Avc, nal) == Some(AVC_NAL_SPS))
        .find_map(avc_sps_dimensions)
}

/// Completes an AVC track's placeholder configuration from an in-band access
/// unit: once `config` carries a real `avcC` it is left alone and `true` is
/// returned; otherwise a complete SPS (type 7) + PPS (type 8) pair in `sample`
/// is turned into the decoder configuration record
/// ([`broadcast_bitstream::avc_config_from_sps_pps`]) and installed, and
/// `true` is returned. `false` means `config` still has no complete pair: the
/// sample is not usable yet, or no parameter sets could be built into a
/// record. Dimensions already on `config` are kept.
///
/// One rule for every RTP-delivered AVC source: RFC 6184 §8.2 carries the
/// parameter sets out of band (`sprop-parameter-sets`) or §5.1 in band as
/// STAP-A ahead of an IDR, and a sender may use either.
pub fn complete_avc_config(config: &mut CodecConfig, sample: &Sample) -> bool {
    let CodecConfig::Avc { config: avc, .. } = config else {
        return true;
    };
    if !avc.config.sps.is_empty() {
        return true;
    }
    let (sps, pps) = broadcast_bitstream::avc_access_unit_parameter_sets(sample.data.as_ref());
    if sps.is_empty() || pps.is_empty() {
        return false;
    }
    let Ok(record) = broadcast_bitstream::avc_config_from_sps_pps(
        sps.into_iter().map(Into::into).collect(),
        pps.into_iter().map(Into::into).collect(),
    ) else {
        return false;
    };
    *avc = record;
    true
}

/// Output-rectangle `(width, height)` of an H.265 SPS NAL, clamped to `u16`,
/// by the rule of [`avc_sps_dimensions`].
pub fn hevc_sps_dimensions(sps: &[u8]) -> Option<(u16, u16)> {
    let info = broadcast_bitstream::sps::decode_hevc_sps(sps).ok()?;
    Some((
        u16::try_from(info.width()).unwrap_or(u16::MAX),
        u16::try_from(info.height()).unwrap_or(u16::MAX),
    ))
}

/// H.265 parameter sets by kind, each a whole NAL unit.
#[derive(Default)]
pub(crate) struct HevcParameterSets {
    pub(crate) vps: Vec<Vec<u8>>,
    pub(crate) sps: Vec<Vec<u8>>,
    pub(crate) pps: Vec<Vec<u8>>,
}

impl HevcParameterSets {
    fn of_kind(&mut self, kind: u8) -> Option<&mut Vec<Vec<u8>>> {
        match kind {
            HEVC_VPS_NUT => Some(&mut self.vps),
            HEVC_SPS_NUT => Some(&mut self.sps),
            HEVC_PPS_NUT => Some(&mut self.pps),
            _ => None,
        }
    }

    fn from_access_unit(au: &[u8]) -> Self {
        let mut sets = Self::default();
        for nal in iter_length_prefixed_nals(au).unwrap_or_default() {
            if let Some(list) =
                nal_unit_type(NalCodec::Hevc, nal).and_then(|kind| sets.of_kind(kind))
                && !list.iter().any(|kept| kept == nal)
            {
                list.push(nal.to_vec());
            }
        }
        sets
    }

    fn fill_missing_from(&mut self, config: &HEVCConfigurationBox) {
        for array in &config.config.arrays {
            if let Some(list) = self.of_kind(array.nal_unit_type)
                && list.is_empty()
            {
                list.extend(array.nalus.iter().map(|nal| nal.get().to_vec()));
            }
        }
    }

    /// The `hvcC` that carries every set; the first SPS decides its profile,
    /// tier, level and chroma format.
    pub(crate) fn into_config(self) -> Result<HEVCConfigurationBox> {
        let Self { vps, sps, pps } = self;
        let first_sps = sps
            .first()
            .cloned()
            .ok_or(Error::InvalidInput("no H.265 SPS"))?;
        let mut config = broadcast_bitstream::codec_config_ext::hevc_config_from_sps_pps_vps(
            vps.first().cloned(),
            first_sps,
            pps.first().cloned(),
            Vec::new(),
        )?;
        for (kind, sets) in [
            (HEVC_VPS_NUT, vps),
            (HEVC_SPS_NUT, sps),
            (HEVC_PPS_NUT, pps),
        ] {
            if let Some(array) = config
                .config
                .arrays
                .iter_mut()
                .find(|array| array.nal_unit_type == kind)
            {
                array.nalus = sets.into_iter().map(HevcNalUnit::new).collect();
            }
        }
        Ok(config)
    }
}

/// Completes an H.265 track's configuration from an in-band access unit, as
/// [`complete_avc_config`] does for H.264: `true` when `config` holds a VPS, an
/// SPS and a PPS, taken from the session description or from `sample` (RFC 7798
/// §7.1 lets a sender state none, some or all of them out of band). A set
/// `sample` carries replaces the stated ones of its kind. Unknown dimensions
/// are read from the SPS. `true` for a track of another codec.
pub fn complete_hevc_config(config: &mut CodecConfig, sample: &Sample) -> bool {
    complete_hevc_config_from(config, sample.data.as_ref())
}

pub(crate) fn complete_hevc_config_from(config: &mut CodecConfig, au: &[u8]) -> bool {
    if video_config_is_complete(config) {
        return true;
    }
    let CodecConfig::Hevc {
        config: hevc,
        width,
        height,
    } = config
    else {
        return true;
    };
    let mut sets = HevcParameterSets::from_access_unit(au);
    sets.fill_missing_from(hevc);
    if sets.vps.is_empty() || sets.pps.is_empty() {
        return false;
    }
    let dimensions = sets.sps.first().and_then(|sps| hevc_sps_dimensions(sps));
    let (Some((sps_width, sps_height)), Ok(record)) = (dimensions, sets.into_config()) else {
        return false;
    };
    *hevc = record;
    *width = sps_width;
    *height = sps_height;
    true
}

/// Whether a video track's configuration holds the parameter sets a decoder
/// needs: an SPS for H.264; a VPS, an SPS and a PPS for H.265. `true` for every
/// other codec.
#[must_use]
pub fn video_config_is_complete(config: &CodecConfig) -> bool {
    match config {
        CodecConfig::Avc { config, .. } => !config.config.sps.is_empty(),
        CodecConfig::Hevc { config, .. } => {
            [HEVC_VPS_NUT, HEVC_SPS_NUT, HEVC_PPS_NUT]
                .iter()
                .all(|&kind| {
                    config
                        .config
                        .arrays
                        .iter()
                        .any(|array| array.nal_unit_type == kind && !array.nalus.is_empty())
                })
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_bitstream::{
        AvcPictureParameterSet, AvcSequenceParameterSet, avc_access_unit_parameter_sets,
    };

    /// Verbatim H.264 High SPS NAL from a real stream (see `sps.rs` tests).
    const REAL_AVC_SPS: &[u8] = &[
        0x67, 0x64, 0x00, 0x0D, 0xAC, 0xD9, 0x41, 0x41, 0xFB, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00,
        0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xF1, 0x42, 0x99, 0x60,
    ];

    /// Concatenate NAL units into the 4-byte big-endian length-prefixed form
    /// an access unit uses in `mdat`.
    fn length_prefixed_au(nals: &[&[u8]]) -> Vec<u8> {
        let mut au = Vec::new();
        for nal in nals {
            au.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            au.extend_from_slice(nal);
        }
        au
    }

    #[test]
    fn avc_access_unit_scan_reports_the_sps_dimensions_and_parameter_sets() {
        let pps = [0x68u8, 0xCE, 0x3C, 0x80];
        let sei = [0x06u8, 0x05, 0x01, 0xAA, 0x80];
        let idr = [0x65u8, 0x88];
        let au = length_prefixed_au(&[&sei, REAL_AVC_SPS, &pps, &idr]);

        assert_eq!(
            avc_access_unit_dimensions(&au),
            Some((320, 240)),
            "the in-band SPS's real geometry"
        );
        assert_eq!(
            avc_access_unit_dimensions(&au),
            avc_sps_dimensions(REAL_AVC_SPS)
        );

        let (sps, pps_out) = avc_access_unit_parameter_sets(&au);
        assert_eq!(
            sps,
            alloc::vec![AvcSequenceParameterSet::new(REAL_AVC_SPS.to_vec())]
        );
        assert_eq!(
            pps_out,
            alloc::vec![AvcPictureParameterSet::new(pps.to_vec())]
        );
    }

    #[test]
    fn avc_access_unit_without_an_sps_has_no_dimensions() {
        let pps = [0x68u8, 0xCE, 0x3C, 0x80];
        let idr = [0x65u8, 0x88];
        let au = length_prefixed_au(&[&pps, &idr]);
        assert_eq!(avc_access_unit_dimensions(&au), None);
        let (sps, pps_out) = avc_access_unit_parameter_sets(&au);
        assert!(sps.is_empty());
        assert_eq!(
            pps_out,
            alloc::vec![AvcPictureParameterSet::new(pps.to_vec())]
        );
    }

    #[test]
    fn malformed_avc_access_unit_yields_none_and_no_parameter_sets() {
        // Declares a 99-byte NAL in a 5-byte buffer.
        let malformed = [0x00u8, 0x00, 0x00, 0x63, 0x67];
        assert_eq!(avc_access_unit_dimensions(&malformed), None);
        let (sps, pps) = avc_access_unit_parameter_sets(&malformed);
        assert!(sps.is_empty());
        assert!(pps.is_empty());
    }

    /// The record [`complete_avc_config`] starts from on an RTP track whose
    /// SDP carried no parameter sets: `avcC` with nothing in it.
    fn placeholder_avc(width: u16, height: u16) -> CodecConfig {
        CodecConfig::Avc {
            config: isobmff::AVCConfigurationBox::new(isobmff::AVCDecoderConfigurationRecord {
                configuration_version: 1,
                profile_indication: 0,
                profile_compatibility: 0,
                level_indication: 0,
                length_size_minus_one: 3,
                sps: Vec::new(),
                pps: Vec::new(),
                chroma_format: None,
                bit_depth_luma_minus8: None,
                bit_depth_chroma_minus8: None,
                sps_ext: Vec::new(),
            }),
            width,
            height,
        }
    }

    fn avc_sps_of(config: &CodecConfig) -> &[isobmff::AvcSps] {
        match config {
            CodecConfig::Avc { config, .. } => &config.config.sps,
            other => panic!("an AVC config, got {other:?}"),
        }
    }

    #[test]
    fn complete_avc_config_installs_a_real_record_from_an_in_band_pair() {
        let pps = [0x68u8, 0xCE, 0x3C, 0x80];
        let idr = [0x65u8, 0x88];
        let au = length_prefixed_au(&[REAL_AVC_SPS, &pps, &idr]);
        let sample = Sample::new(au, Some(0), Some(0), None, true).expect("valid timing");
        let mut config = placeholder_avc(0, 0);

        assert!(complete_avc_config(&mut config, &sample));
        assert_eq!(avc_sps_of(&config).len(), 1);
        assert_eq!(avc_sps_of(&config)[0].get(), REAL_AVC_SPS);
        match &config {
            CodecConfig::Avc {
                config,
                width,
                height,
            } => {
                assert_eq!(config.config.pps.len(), 1);
                assert_eq!(config.config.pps[0].get(), pps);
                assert_eq!((*width, *height), (0, 0), "the caller's geometry is kept");
            }
            other => panic!("an AVC config, got {other:?}"),
        }
    }

    #[test]
    fn complete_avc_config_completes_an_empty_record_to_the_out_of_band_one() {
        let out_of_band = out_of_band_record(&test_fixtures::read("hls/cmaf-fmp4/init.mp4"));
        assert!(!out_of_band.sps.is_empty(), "the fixture names its SPS");
        let media = crate::collect::media_from_mp4(
            &init_and_segment(
                &test_fixtures::read("hls/cmaf-fmp4/init.mp4"),
                &test_fixtures::read("hls/cmaf-fmp4/index0.m4s"),
            ),
            crate::collect::CollectMode::Seekable,
        )
        .expect("the fragment parses");
        let track = media
            .tracks
            .iter()
            .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
            .expect("an AVC fragment");
        let keyframe = track
            .samples
            .iter()
            .find(|s| s.flags.is_sync)
            .expect("a keyframe carrying the in-band parameter sets")
            .clone();

        let mut config = placeholder_avc(0, 0);
        assert!(complete_avc_config(&mut config, &keyframe));
        let CodecConfig::Avc {
            config: completed, ..
        } = &config
        else {
            panic!("an AVC config");
        };
        assert_eq!(completed.config.sps, out_of_band.sps);
        assert_eq!(completed.config.pps, out_of_band.pps);
        assert_eq!(
            completed.config.profile_indication,
            out_of_band.profile_indication
        );
        assert_eq!(
            completed.config.level_indication,
            out_of_band.level_indication
        );
        assert_eq!(
            avc_sps_dimensions(completed.config.sps[0].get()),
            avc_sps_dimensions(out_of_band.sps[0].get()),
        );
    }

    /// The `avcC` a real fMP4 init segment carries out of band (ISO/IEC
    /// 14496-15:2017 §5.3.3.1), for the single AVC track it describes.
    fn out_of_band_record(init: &[u8]) -> isobmff::AVCDecoderConfigurationRecord {
        let media = crate::collect::media_from_mp4(init, crate::collect::CollectMode::Seekable)
            .expect("the init segment parses");
        let track = media
            .tracks
            .iter()
            .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
            .expect("an AVC track");
        match &track.spec.config {
            CodecConfig::Avc { config, .. } => config.config.clone(),
            other => panic!("an AVC track, got {other:?}"),
        }
    }

    /// The init segment followed by one media segment, as a single fMP4 image.
    fn init_and_segment(init: &[u8], segment: &[u8]) -> Vec<u8> {
        let mut image = init.to_vec();
        image.extend_from_slice(segment);
        image
    }

    #[test]
    fn complete_avc_config_refuses_a_pair_that_cannot_build_a_record() {
        let pps = [0x68u8, 0xCE, 0x3C, 0x80];
        // A conforming SPS header with no profile/level bytes behind it.
        let stunted_sps = [0x67u8];
        let au = length_prefixed_au(&[&stunted_sps, &pps]);
        let sample = Sample::new(au, Some(0), Some(0), None, true).expect("valid timing");
        let mut config = placeholder_avc(640, 360);

        assert!(!complete_avc_config(&mut config, &sample));
        assert!(
            avc_sps_of(&config).is_empty(),
            "the placeholder is untouched"
        );
        match &config {
            CodecConfig::Avc { width, height, .. } => assert_eq!((*width, *height), (640, 360)),
            other => panic!("an AVC config, got {other:?}"),
        }
    }
}
