//! Codec-metadata extension methods over the ISOBMFF configuration records
//! (`isobmff` feature), and the parameter-set builder behind an `avcC`.
//!
//! The records themselves are pure box syntax; formatting their RFC 6381 codec
//! strings and reading their SPS-derived geometry needs this crate's bitstream
//! parsers. [`avc_config_from_sps_pps`] is the value-level building block an
//! SDP `sprop-parameter-sets` interpreter, or any caller holding parameter-set
//! NAL units, uses to produce the record. [`EsdsBoxCodecInfo`] is the audio
//! counterpart (`aac` feature): it parses the `AudioSpecificConfig` a `esds`
//! box's `DecoderSpecificInfo` carries.

#[cfg(feature = "aac")]
use crate::aac_asc::AudioSpecificConfig;
use crate::annexb::NAL_LENGTH_SIZE_MINUS_ONE;
use crate::error::{Error, Result};
#[cfg(feature = "hevc")]
use crate::rfc6381::rfc6381_hvc1;
#[cfg(feature = "vvc")]
use crate::rfc6381::rfc6381_vvc1;
#[cfg(feature = "hevc")]
use crate::sps::HevcSpsInfo;
use crate::sps::decode_avc_sps;
#[cfg(any(feature = "aac", feature = "hevc", feature = "vvc"))]
use alloc::string::String;
use alloc::vec::Vec;
#[cfg(feature = "aac")]
use broadcast_core::Parse;
use broadcast_core::len::need_in;
use isobmff::avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
#[cfg(feature = "hevc")]
use isobmff::hevc_config::{HEVCConfigurationBox, HEVCDecoderConfigurationRecord};
use isobmff::nalu_types::{AvcPps, AvcSps};
#[cfg(feature = "hevc")]
use isobmff::nalu_types::{HevcNalArray, HevcNalUnit};
#[cfg(feature = "vvc")]
use isobmff::vvc_config::{
    VvcConfigurationBox, VvcDecoderConfigurationRecord, VvcNalArray, VvcNalUnitType, VvcPtlRecord,
};

/// `pcmSampleDepth` is `bit_depth_minus8 + 8` — ISO/IEC 14496-15:2017 §E.3.
#[cfg(feature = "hevc")]
const BIT_DEPTH_OFFSET: u8 = 8;

/// Byte length of an SPS's `profile_idc`/`constraint_flags`/`level_idc` triple,
/// including the 1-byte NAL header (ISO/IEC 14496-10 §7.3.2.1.1).
const SPS_PROFILE_LEVEL_LEN: usize = 4;
/// Offset of `profile_idc` after the NAL header.
const SPS_PROFILE_IDC_OFFSET: usize = 1;
/// Offset of `constraint_set0..5_flag` + reserved bits after the NAL header.
const SPS_PROFILE_COMPATIBILITY_OFFSET: usize = 2;
/// Offset of `level_idc` after the NAL header.
const SPS_LEVEL_IDC_OFFSET: usize = 3;
/// `bit_depth_luma_minus8` is `bit_depth_luma - 8` (H.264 §7.3.2.1.1).
const BIT_DEPTH_LUMA_BIAS: u8 = 8;
/// `bit_depth_chroma_minus8` is `bit_depth_chroma - 8` (H.264 §7.3.2.1.1).
const BIT_DEPTH_CHROMA_BIAS: u8 = 8;

/// A built configuration box, refused when its own serializer cannot write it
/// (a count or length past its field, a bit depth the record cannot carry), so
/// no builder here returns a record that fails to serialize later.
fn checked<T: broadcast_core::Serialize<Error = isobmff::Error>>(config: T) -> Result<T> {
    config.try_to_bytes()?;
    Ok(config)
}

/// Build an `avcC` configuration box from already-classified SPS/PPS NAL
/// units (the value-level building block behind an SDP
/// `sprop-parameter-sets` interpreter).
///
/// `profile_indication`/`profile_compatibility`/`level_indication` are taken
/// from the first SPS's bytes `[1..4]` (after the NAL header) — at least one
/// SPS is required.
///
/// For a High profile SPS the record's `chroma_format`/
/// `bit_depth_luma_minus8`/`bit_depth_chroma_minus8` trailer is filled in
/// from the SPS itself: ISO/IEC 14496-15:2017 §5.3.3.1.2 makes those fields
/// **conditionally present** on `AVCProfileIndication ∈ {100, 110, 122, 244}`,
/// so an `avcC` built for a High profile stream without them is a
/// configuration record that a strict reader parses differently from the wire
/// (and an encoder's own SPS carries the values — [`decode_avc_sps`] already
/// decodes them). A non-High profile keeps `None` fields (the trailer is
/// absent from the wire).
pub fn avc_config_from_sps_pps(sps: Vec<AvcSps>, pps: Vec<AvcPps>) -> Result<AVCConfigurationBox> {
    let first_sps = sps
        .first()
        .ok_or(Error::InvalidInput("no SPS NAL unit supplied"))?;
    need_in(
        first_sps.get(),
        SPS_PROFILE_LEVEL_LEN,
        "SPS profile/level bytes",
    )?;
    let profile_indication = first_sps.get()[SPS_PROFILE_IDC_OFFSET];
    // Gate on the serializer's own emission set (the ISO/IEC 14496-15:2017
    // §5.3.3.1.2 condition for `profile_idc` 100/110/122/244), reached through
    // the shared `sps::is_high_profile` source of truth so the record and the
    // wire can never disagree about the trailer's presence. The SPS is decoded
    // rather than ignored on failure: it *is* the only place those three
    // values exist, so a decode error means the trailer cannot be written, and
    // writing the record without it would produce a configuration that a
    // strict reader parses differently from the stream (the defect the gate
    // exists to prevent). `is_high_profile` is the wider H.264 Table A-1 list
    // that governs *parsing* the SPS syntax; the trailer's own condition is
    // the narrower §5.3.3.1.2 set, so a profile in the wider list but outside
    // the trailer set keeps `None` without decoding anything.
    let ext = if AVCDecoderConfigurationRecord::has_high_profile_ext(profile_indication) {
        Some(decode_avc_sps(first_sps.get())?)
    } else {
        None
    };
    let record = AVCDecoderConfigurationRecord {
        configuration_version: 1,
        profile_indication,
        profile_compatibility: first_sps.get()[SPS_PROFILE_COMPATIBILITY_OFFSET],
        level_indication: first_sps.get()[SPS_LEVEL_IDC_OFFSET],
        length_size_minus_one: NAL_LENGTH_SIZE_MINUS_ONE,
        sps,
        pps,
        chroma_format: ext.as_ref().map(|i| i.chroma_format_idc()),
        bit_depth_luma_minus8: ext
            .as_ref()
            .map(|i| i.bit_depth_luma().saturating_sub(BIT_DEPTH_LUMA_BIAS)),
        bit_depth_chroma_minus8: ext
            .as_ref()
            .map(|i| i.bit_depth_chroma().saturating_sub(BIT_DEPTH_CHROMA_BIAS)),
        sps_ext: Vec::new(),
    };
    checked(AVCConfigurationBox::new(record))
}

/// The configuration box [`config_from_annexb_au`] builds.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum AnnexBConfig {
    /// An `avcC` box.
    Avc(AVCConfigurationBox),
    /// An `hvcC` box.
    #[cfg(feature = "hevc")]
    Hevc(HEVCConfigurationBox),
    /// A `vvcC` box.
    #[cfg(feature = "vvc")]
    Vvc(VvcConfigurationBox),
}

/// Build the `avcC`/`hvcC`/`vvcC` box of `codec` from the parameter sets one
/// Annex B access unit carries ([`parameter_sets`](crate::annexb::parameter_sets)),
/// through the same builders a caller holding the sets would use
/// ([`avc_config_from_sps_pps`], [`hevc_config_from_sps_pps_vps`],
/// `vvc_config_from_parameter_sets`).
///
/// `None` when the access unit lacks what the codec's record needs (an SPS and
/// a PPS for AVC, an SPS for HEVC and VVC; a VPS and PPS join the record when
/// present, the first set of each kind for HEVC and VVC) or the builder
/// refuses the sets.
#[must_use]
pub fn config_from_annexb_au(codec: crate::nal::NalCodec, au: &[u8]) -> Option<AnnexBConfig> {
    let sets = crate::annexb::parameter_sets(codec, au);
    match codec {
        crate::nal::NalCodec::Avc => {
            if sets.sps().is_empty() || sets.pps().is_empty() {
                return None;
            }
            let sps = sets.sps().iter().map(|nal| AvcSps::new(nal.to_vec()));
            let pps = sets.pps().iter().map(|nal| AvcPps::new(nal.to_vec()));
            avc_config_from_sps_pps(sps.collect(), pps.collect())
                .ok()
                .map(AnnexBConfig::Avc)
        }
        #[cfg(feature = "hevc")]
        crate::nal::NalCodec::Hevc => {
            let sps = sets.sps().first()?.to_vec();
            hevc_config_from_sps_pps_vps(
                sets.vps().first().map(|nal| nal.to_vec()),
                sps,
                sets.pps().first().map(|nal| nal.to_vec()),
                Vec::new(),
            )
            .ok()
            .map(AnnexBConfig::Hevc)
        }
        #[cfg(feature = "vvc")]
        crate::nal::NalCodec::Vvc => {
            let sps = sets.sps().first()?.to_vec();
            vvc_config_from_parameter_sets(
                sets.vps().first().map(|nal| nal.to_vec()),
                sps,
                sets.pps().first().map(|nal| nal.to_vec()),
            )
            .ok()
            .map(AnnexBConfig::Vvc)
        }
        #[cfg(not(feature = "hevc"))]
        crate::nal::NalCodec::Hevc => None,
        #[cfg(not(feature = "vvc"))]
        crate::nal::NalCodec::Vvc => None,
    }
}

/// `configurationVersion` of an `hvcC` record (ISO/IEC 14496-15:2017 §8.3.3.1.2).
#[cfg(feature = "hevc")]
const HVCC_CONFIGURATION_VERSION: u8 = 1;
/// `parallelismType` 0: the parallelism of the stream is unknown.
#[cfg(feature = "hevc")]
const HVCC_PARALLELISM_TYPE_UNKNOWN: u8 = 0;
/// `constantFrameRate` 0: the frame rate may not be constant.
#[cfg(feature = "hevc")]
const HVCC_CONSTANT_FRAME_RATE_UNSPEC: u8 = 0;
/// `avgFrameRate` 0: unspecified.
#[cfg(feature = "hevc")]
const HVCC_AVG_FRAME_RATE_UNSPEC: u16 = 0;
/// `min_spatial_segmentation_idc` 0: no limit signalled.
#[cfg(feature = "hevc")]
const HVCC_MIN_SPATIAL_SEGMENTATION_UNSPEC: u16 = 0;
/// `numTemporalLayers` of a record built from one SPS.
#[cfg(feature = "hevc")]
const HVCC_NUM_TEMPORAL_LAYERS: u8 = 1;
/// `bit_depth_luma_minus8` is `bit_depth_luma - 8` (H.265 §7.3.2.2.1).
#[cfg(feature = "hevc")]
const HEVC_BIT_DEPTH_BIAS: u8 = 8;

/// Build an `hvcC` configuration box from already-classified HEVC parameter
/// sets: the SPS decides the profile/tier/level, chroma format and bit depths;
/// the VPS and PPS, when seen, join it as complete arrays, and `prefix_sei`
/// (the declarative SEI NAL units a stream wants in the record, for example
/// HDR10 static metadata) forms one incomplete prefix-SEI array.
///
/// # Errors
/// The SPS does not decode.
#[cfg(feature = "hevc")]
pub fn hevc_config_from_sps_pps_vps(
    vps: Option<Vec<u8>>,
    sps: Vec<u8>,
    pps: Option<Vec<u8>>,
    prefix_sei: Vec<Vec<u8>>,
) -> Result<HEVCConfigurationBox> {
    use crate::nal::HEVC_PREFIX_SEI_NUT;
    use isobmff::nalu_types::{HEVC_PPS_NUT, HEVC_SPS_NUT, HEVC_VPS_NUT};

    let info = crate::sps::decode_hevc_sps(&sps)?;
    let mut arrays: Vec<HevcNalArray> = Vec::new();
    if let Some(vps) = vps {
        arrays.push(HevcNalArray::new(
            true,
            HEVC_VPS_NUT,
            alloc::vec![HevcNalUnit::new(vps)],
        ));
    }
    arrays.push(HevcNalArray::new(
        true,
        HEVC_SPS_NUT,
        alloc::vec![HevcNalUnit::new(sps)],
    ));
    if let Some(pps) = pps {
        arrays.push(HevcNalArray::new(
            true,
            HEVC_PPS_NUT,
            alloc::vec![HevcNalUnit::new(pps)],
        ));
    }
    if !prefix_sei.is_empty() {
        arrays.push(HevcNalArray::new(
            false,
            HEVC_PREFIX_SEI_NUT,
            prefix_sei.into_iter().map(HevcNalUnit::new).collect(),
        ));
    }
    checked(HEVCConfigurationBox::new(HEVCDecoderConfigurationRecord {
        reserved: isobmff::HvcCReserved::default(),
        configuration_version: HVCC_CONFIGURATION_VERSION,
        general_profile_space: info.general_profile_space(),
        general_tier_flag: info.general_tier_flag(),
        general_profile_idc: info.general_profile_idc(),
        general_profile_compatibility_flags: info.general_profile_compatibility_flags(),
        general_constraint_indicator_flags: info.general_constraint_indicator_flags(),
        general_level_idc: info.general_level_idc(),
        min_spatial_segmentation_idc: HVCC_MIN_SPATIAL_SEGMENTATION_UNSPEC,
        parallelism_type: HVCC_PARALLELISM_TYPE_UNKNOWN,
        chroma_format_idc: info.chroma_format_idc(),
        bit_depth_luma_minus8: info.bit_depth_luma().saturating_sub(HEVC_BIT_DEPTH_BIAS),
        bit_depth_chroma_minus8: info.bit_depth_chroma().saturating_sub(HEVC_BIT_DEPTH_BIAS),
        avg_frame_rate: HVCC_AVG_FRAME_RATE_UNSPEC,
        constant_frame_rate: HVCC_CONSTANT_FRAME_RATE_UNSPEC,
        num_temporal_layers: HVCC_NUM_TEMPORAL_LAYERS,
        temporal_id_nested: false,
        length_size_minus_one: NAL_LENGTH_SIZE_MINUS_ONE,
        arrays,
    }))
}

/// The `num_bytes_constraint_info` the builder writes, with a zero
/// `general_constraint_info` block: one byte, as FFmpeg and the MPEG
/// conformance files write (GPAC writes twelve zero bytes); see
/// `private/specs-verified/de-facto/isobmff/nal-video-isobmff.md`.
#[cfg(feature = "vvc")]
const VVC_PTL_CONSTRAINT_INFO_BYTES: u8 = 1;

/// Build a `vvcC` configuration box from in-band VVC parameter sets.
///
/// The record carries `ptl_present_flag` 1 with a `VvcPTLRecord` read from the
/// SPS (profile, tier, level, `ptl_frame_only_constraint_flag`,
/// `ptl_multilayer_enabled_flag`, no sublayer level, no constraint bytes),
/// `ols_idx` 0, `num_sublayers` from `sps_max_sublayers_minus1`, the chroma
/// format and bit depth, and the maximum picture size: the same shape GPAC,
/// FFmpeg and the MPEG conformance files write for a single-layer track, which
/// is what readers take profile, chroma and bit depth from
/// (`private/specs-verified/de-facto/isobmff/nal-video-isobmff.md`). The
/// frame-rate fields stay 0 (unspecified). An SPS whose bit depth lies behind
/// subpicture information, or that carries no PTL, gives a record with
/// `ptl_present_flag` 0 instead, holding only the parameter sets. The VPS (when
/// the stream has one) and PPS join the SPS as complete arrays in access-unit
/// order.
///
/// # Errors
/// The SPS does not decode.
#[cfg(feature = "vvc")]
pub fn vvc_config_from_parameter_sets(
    vps: Option<Vec<u8>>,
    sps: Vec<u8>,
    pps: Option<Vec<u8>>,
) -> Result<VvcConfigurationBox> {
    let info = crate::sps::decode_vvc_sps(&sps)?;
    let mut arrays = Vec::new();
    if let Some(vps) = vps {
        arrays.push(VvcNalArray::new(
            true,
            VvcNalUnitType::VPS,
            alloc::vec![vps],
        ));
    }
    arrays.push(VvcNalArray::new(
        true,
        VvcNalUnitType::SPS,
        alloc::vec![sps],
    ));
    if let Some(pps) = pps {
        arrays.push(VvcNalArray::new(
            true,
            VvcNalUnitType::PPS,
            alloc::vec![pps],
        ));
    }
    let has_ptl = info.general_profile_idc() != 0 || info.general_level_idc() != 0;
    let (ptl, bit_depth_minus8) = match info.bit_depth_minus8() {
        Some(depth) if has_ptl => (
            Some(VvcPtlRecord {
                num_bytes_constraint_info: VVC_PTL_CONSTRAINT_INFO_BYTES,
                general_profile_idc: info.general_profile_idc(),
                general_tier_flag: info.general_tier_flag(),
                general_level_idc: info.general_level_idc(),
                ptl_frame_only_constraint_flag: info.ptl_frame_only_constraint_flag(),
                ptl_multilayer_enabled_flag: info.ptl_multilayer_enabled_flag(),
                general_constraint_info: alloc::vec![0; usize::from(VVC_PTL_CONSTRAINT_INFO_BYTES)],
                sublayer_level_present: alloc::vec![
                    false;
                    usize::from(info.max_sublayers_minus1())
                ],
                sublayer_level_idc: Vec::new(),
                sub_profile_idc: Vec::new(),
            }),
            depth,
        ),
        _ => (None, 0),
    };
    let ptl_present = ptl.is_some();
    checked(VvcConfigurationBox::new(VvcDecoderConfigurationRecord {
        length_size_minus_one: NAL_LENGTH_SIZE_MINUS_ONE,
        ptl_present,
        ols_idx: 0,
        num_sublayers: if ptl_present {
            info.max_sublayers_minus1() + 1
        } else {
            0
        },
        constant_frame_rate: 0,
        chroma_format_idc: if ptl_present {
            info.chroma_format_idc()
        } else {
            0
        },
        bit_depth_minus8,
        ptl,
        max_picture_width: if ptl_present {
            u16::try_from(info.width()).unwrap_or(0)
        } else {
            0
        },
        max_picture_height: if ptl_present {
            u16::try_from(info.height()).unwrap_or(0)
        } else {
            0
        },
        avg_frame_rate: 0,
        arrays,
    }))
}

/// AudioSpecificConfig lookup for an `esds` box.
#[cfg(feature = "aac")]
pub trait EsdsBoxCodecInfo {
    /// Parse the `AudioSpecificConfig` carried in the `DecoderSpecificInfo`.
    fn audio_specific_config(&self) -> Result<AudioSpecificConfig>;
}

#[cfg(feature = "aac")]
impl EsdsBoxCodecInfo for isobmff::mp4esds::EsdsBox {
    fn audio_specific_config(&self) -> Result<AudioSpecificConfig> {
        AudioSpecificConfig::parse(self.require_decoder_specific_info()?)
    }
}

/// RFC 6381 codec string for an `hvcC` record.
#[cfg(feature = "hevc")]
pub trait HevcRecordCodecInfo {
    /// RFC 6381 codec string (`hvc1.A.B.C.constraints`) built from the
    /// profile/tier/level fields carried in this record — ISO/IEC 14496-15:2017
    /// §E.3.
    fn rfc6381(&self) -> String;
}

#[cfg(feature = "hevc")]
impl HevcRecordCodecInfo for HEVCDecoderConfigurationRecord {
    fn rfc6381(&self) -> String {
        rfc6381_hvc1(&HevcSpsInfo::from_record(
            self.general_profile_space,
            self.general_tier_flag,
            self.general_profile_idc,
            self.general_profile_compatibility_flags,
            self.general_constraint_indicator_flags,
            self.general_level_idc,
            self.chroma_format_idc,
            self.bit_depth_luma_minus8 + BIT_DEPTH_OFFSET,
            self.bit_depth_chroma_minus8 + BIT_DEPTH_OFFSET,
        ))
    }
}

/// Coded dimensions and RFC 6381 codec string for a `vvcC` record.
#[cfg(feature = "vvc")]
pub trait VvcRecordCodecInfo {
    /// Coded dimensions from the first SPS, if one is present and decodable.
    fn dimensions(&self) -> Option<(u32, u32)>;

    /// RFC 6381 codec string (`vvc1.…`) built from the profile/tier/level
    /// fields carried in this record.
    fn rfc6381(&self) -> String;
}

#[cfg(feature = "vvc")]
impl VvcRecordCodecInfo for VvcDecoderConfigurationRecord {
    fn dimensions(&self) -> Option<(u32, u32)> {
        let sps = self.sps()?;
        let info = crate::sps::decode_vvc_sps(sps).ok()?;
        Some((info.width(), info.height()))
    }

    fn rfc6381(&self) -> String {
        match &self.ptl {
            Some(ptl) => rfc6381_vvc1(
                ptl.general_profile_idc,
                ptl.general_tier_flag,
                ptl.general_level_idc,
                &ptl.general_constraint_info,
                ptl.num_bytes_constraint_info,
            ),
            // No PTL record: emit the bare sample-entry FourCC (RFC 6381 §3.3).
            None => String::from("vvc1"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "vvc")]
    use broadcast_core::Parse;
    use isobmff::nalu_types::{AvcPps, AvcSps};

    #[cfg(feature = "vvc")]
    fn fixture_vvcc_body() -> Vec<u8> {
        let hex = "00000000ff00655f010220800000014000f00000028f00010044\
007900ab02208000008028203c46a00527ffac2136563040827004a1164883521e8\
f56a4bc97a89422c81168412421c43425c8e54330463c50000003001000000300c1\
88900001000c0081000014101e22241f4100";
        test_fixtures::hex_bytes(hex)
    }

    #[cfg(feature = "vvc")]
    #[test]
    fn vvcc_dimensions_come_from_the_first_sps() {
        let body = fixture_vvcc_body();
        let record = VvcDecoderConfigurationRecord::parse(&body[4..]).unwrap();
        assert_eq!(record.dimensions(), Some((320, 240)));
    }

    #[cfg(feature = "vvc")]
    #[test]
    fn vvcc_built_from_the_real_parameter_sets_keeps_them_and_the_size() {
        use broadcast_core::Serialize;
        let body = fixture_vvcc_body();
        let source = VvcDecoderConfigurationRecord::parse(&body[4..]).unwrap();
        let nal = |kind: u8| {
            source
                .arrays
                .iter()
                .find(|a| a.nal_unit_type == kind)
                .and_then(|a| a.nalus.first().cloned())
        };
        let built = vvc_config_from_parameter_sets(
            nal(VvcNalUnitType::VPS),
            nal(VvcNalUnitType::SPS).unwrap(),
            nal(VvcNalUnitType::PPS),
        )
        .unwrap();
        assert!(built.config.ptl_present);
        let (built_ptl, source_ptl) = (
            built.config.ptl.as_ref().unwrap(),
            source.ptl.as_ref().unwrap(),
        );
        assert_eq!(
            built_ptl.general_profile_idc,
            source_ptl.general_profile_idc
        );
        assert_eq!(built_ptl.general_level_idc, source_ptl.general_level_idc);
        assert_eq!(built.config.chroma_format_idc, source.chroma_format_idc);
        assert_eq!(built.config.bit_depth_minus8, source.bit_depth_minus8);
        assert_eq!(built.config.num_sublayers, source.num_sublayers);
        assert_eq!(
            (
                built.config.max_picture_width,
                built.config.max_picture_height
            ),
            (source.max_picture_width, source.max_picture_height)
        );
        assert_eq!(built.config.dimensions(), Some((320, 240)));
        assert_eq!(built.config.sps(), source.sps());
        let mut bytes = alloc::vec![0u8; built.serialized_len()];
        built.serialize_into(&mut bytes).unwrap();
        let reparsed = VvcConfigurationBox::parse_body(&bytes[8..]).unwrap();
        assert_eq!(reparsed, built);
        assert!(vvc_config_from_parameter_sets(None, alloc::vec![0, 0x79], None).is_err());
    }

    #[cfg(feature = "vvc")]
    #[test]
    fn vvcc_rfc6381_cta_suffix_prints_the_constraint_payload() {
        let payload = [
            0x00u8, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xFC,
        ];
        assert_eq!(
            rfc6381_vvc1(1, false, 32, &payload, 12),
            "vvc1.1.L32.CTA-00112233445566778899AAFC"
        );
    }

    #[cfg(feature = "vvc")]
    #[test]
    fn vvcc_record_rfc6381_uses_the_ptl_record() {
        let body = fixture_vvcc_body();
        let record = VvcDecoderConfigurationRecord::parse(&body[4..]).unwrap();
        assert!(record.rfc6381().starts_with("vvc1."));

        let mut without_ptl = record.clone();
        without_ptl.ptl = None;
        assert_eq!(without_ptl.rfc6381(), "vvc1");
    }
    /// A High profile SPS whose body cannot be decoded must be an **error**,
    /// not a record silently missing §5.3.3.1.2's trailer: the trailer's three
    /// values exist only in the SPS, and a record written without them is one
    /// a strict reader parses differently from the stream.
    #[test]
    fn high_profile_sps_that_cannot_be_decoded_is_an_error() {
        // A High profile SPS (profile_idc 100) truncated immediately after its
        // profile/level bytes: everything the *record* copies is present, so
        // the record could be built — but the chroma/bit-depth fields after it
        // cannot be read.
        let sps = alloc::vec![0x67u8, 100, 0x00, 0x1E];
        let pps = alloc::vec![0x68u8, 0xCE, 0x3C, 0x80];
        let err =
            avc_config_from_sps_pps(alloc::vec![AvcSps::new(sps)], alloc::vec![AvcPps::new(pps)])
                .expect_err("a High profile SPS with no decodable body must not yield a record");
        assert!(
            matches!(err, Error::BufferTooShort(..) | Error::InvalidValue(..)),
            "must be a structured decode error, got {err:?}"
        );
    }

    /// H.264 lets `bit_depth_luma_minus8` reach 6, but an `avcC` trailer holds
    /// at most 4 (ISO/IEC 14496-15:2017 §5.3.3.1.3): the SPS decodes, the
    /// record it would fill cannot be written, so no record is built.
    #[test]
    fn an_sps_bit_depth_the_record_cannot_carry_gives_no_record() {
        let sps = alloc::vec![0x67u8, 0x64, 0x00, 0x1E, 0xA3, 0x18, 0xE8, 0x14, 0x1F, 0x90];
        assert_eq!(decode_avc_sps(&sps).expect("decodes").bit_depth_luma(), 13);
        let pps = alloc::vec![0x68u8, 0xCE, 0x3C, 0x80];
        let err =
            avc_config_from_sps_pps(alloc::vec![AvcSps::new(sps)], alloc::vec![AvcPps::new(pps)])
                .expect_err("a record that cannot serialize is not built");
        assert!(matches!(err, Error::Isobmff(..)), "{err:?}");
    }

    #[test]
    fn an_sps_longer_than_its_length_field_gives_no_record() {
        let mut sps = alloc::vec![0x67u8, 0x42, 0x00, 0x1E];
        sps.resize(usize::from(u16::MAX) + 1, 0xAA);
        let pps = alloc::vec![0x68u8, 0xCE, 0x3C, 0x80];
        assert!(
            avc_config_from_sps_pps(alloc::vec![AvcSps::new(sps)], alloc::vec![AvcPps::new(pps)])
                .is_err()
        );
    }

    #[cfg(feature = "aac")]
    #[test]
    fn esds_audio_specific_config_reads_the_decoder_specific_info() {
        use alloc::vec;
        use isobmff::mp4esds::EsdsBox;

        let esds = EsdsBox::new(isobmff::mp4esds::ESDescriptor::new(
            1,
            0,
            Some(isobmff::mp4esds::DecoderConfigDescriptor::new(
                0x40,
                5,
                false,
                0,
                0,
                0,
                Some(isobmff::mp4esds::DecoderSpecificInfo::new(vec![0x12, 0x10])),
            )),
            Some(isobmff::mp4esds::SLConfigDescriptor::predefined_two()),
        ));
        assert_eq!(esds.decoder_specific_info_data(), Some(&[0x12u8, 0x10][..]));
        assert!(esds.audio_specific_config().is_ok());
    }

    #[test]
    fn a_sps_is_required() {
        assert!(matches!(
            avc_config_from_sps_pps(Vec::new(), Vec::new()),
            Err(Error::InvalidInput(..))
        ));
    }
}
