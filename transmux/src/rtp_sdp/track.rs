//! One SDP media section read as a playable track (RFC 4566 §5.14/§6, RFC 3551 §3, RFC 6184 §8,
//! RFC 3640 §4.1); `std` because the section is an `SdpMedia`.

use super::{
    aac_config_from_fmtp, avc_config_from_fmtp, fmtp_param, hevc_config_from_fmtp,
    rtpmap_clock_rate,
};
use crate::pipeline::CodecConfig;
use alloc::vec::Vec;
use broadcast_common::sdp::SdpMedia;
use broadcast_core::timescale::Timescale;
use isobmff::avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
use isobmff::hevc_config::{HEVCConfigurationBox, HEVCDecoderConfigurationRecord};
use isobmff::nalu_types::HEVC_SPS_NUT;
use std::collections::{HashMap, HashSet};

/// `configurationVersion` of the placeholder `avcC` of a track whose parameter sets arrive in-band.
const AVC_CONFIGURATION_VERSION: u8 = 1;
/// Coded dimension of a track whose SPS the SDP does not carry.
const UNKNOWN_DIMENSION: u16 = 0;
/// Clock rate of an RTP video payload format (RFC 6184 §8.2.1) used when `a=rtpmap` is absent or
/// unparsable.
const DEFAULT_CLOCK_RATE_HZ: u32 = 90_000;
/// Highest RTP payload type in the static/dynamic range (RFC 3551 §6).
const RTP_PAYLOAD_TYPE_MAX: u8 = 127;
const ATTRIBUTE_RTPMAP: &str = "rtpmap";
const ATTRIBUTE_FMTP: &str = "fmtp";
const MEDIA_VIDEO: &str = "video";
const MEDIA_AUDIO: &str = "audio";
const ENCODING_H264: &str = "H264";
const ENCODING_H265: &str = "H265";
const ENCODING_AAC: &str = "MPEG4-GENERIC";
/// `tx-mode` of one bitstream in one RTP stream, the value when none is stated (RFC 7798 §7.1).
const TX_MODE_SRST: &str = "SRST";

/// One SDP media section read as a playable track: the single interpretation of an `m=` line plus
/// its `a=rtpmap`/`a=fmtp`/`a=control` attributes shared by every RTSP pull, raw RTP/UDP and
/// DESCRIBE consumer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdpTrack {
    /// Payload format of the chosen payload type.
    pub kind: crate::rtp::RtpMediaKind,
    /// Codec configuration from the chosen payload type's `a=fmtp`; a placeholder `avcC` or `hvcC`
    /// with no parameter sets when an H.264 or H.265 section carries none (RFC 6184 §8.2.1 and RFC
    /// 7798 §7.1 allow them in-band).
    pub config: CodecConfig,
    /// RTP clock rate in Hz, from the chosen payload type's `a=rtpmap` (RFC 4566 §6).
    pub clock_rate: Timescale,
    /// The chosen payload type (RFC 3551 §3: 7 bits; dynamic types 96-127); `None` when the
    /// `m=` line's token is not a number in `0..=255`.
    pub payload_type: Option<u8>,
    /// The section's first `a=control` value (RFC 2326 C.1.1), unresolved.
    pub control: Option<alloc::string::String>,
}

/// The value of the first `a=<name>:<payload type> ...` attribute of `media` whose format token
/// is `payload_type` (RFC 4566 §6: `a=rtpmap` and `a=fmtp` each name the payload type they
/// describe, so lookup is per payload type, never "the first attribute").
pub fn attribute_of_payload<'a>(
    media: &'a SdpMedia,
    name: &str,
    payload_type: &str,
) -> Option<&'a str> {
    media
        .attribute_values(name)
        .find(|value| payload_token(value) == Some(payload_type))
}

fn payload_token(value: &str) -> Option<&str> {
    value
        .split_whitespace()
        .next()
        .and_then(|first| first.split(';').next())
}

#[derive(Default)]
struct PayloadEntry<'a> {
    rtpmap: Option<&'a str>,
    fmtp: Option<&'a str>,
}

struct PayloadAttributes<'a>(HashMap<&'a str, PayloadEntry<'a>>);

impl<'a> PayloadAttributes<'a> {
    fn of(media: &'a SdpMedia) -> Self {
        let mut map: HashMap<&'a str, PayloadEntry<'a>> = HashMap::new();
        for attribute in &media.attributes {
            let Some(value) = attribute.value.as_deref() else {
                continue;
            };
            let Some(token) = payload_token(value) else {
                continue;
            };
            let is_rtpmap = match attribute.name.as_str() {
                ATTRIBUTE_RTPMAP => true,
                ATTRIBUTE_FMTP => false,
                _ => continue,
            };
            let entry = map.entry(token).or_default();
            let slot = if is_rtpmap {
                &mut entry.rtpmap
            } else {
                &mut entry.fmtp
            };
            slot.get_or_insert(value);
        }
        Self(map)
    }

    fn rtpmap(&self, payload_type: &str) -> Option<&'a str> {
        self.0.get(payload_type).and_then(|entry| entry.rtpmap)
    }

    fn fmtp(&self, payload_type: &str) -> Option<&'a str> {
        self.0.get(payload_type).and_then(|entry| entry.fmtp)
    }
}

fn distinct_payload_types(media: &SdpMedia) -> impl Iterator<Item = &str> {
    let mut seen = HashSet::new();
    media
        .formats
        .split_whitespace()
        .filter(move |payload_type| seen.insert(*payload_type))
}

/// The encoding name of an `a=rtpmap:<pt> <encoding name>/<clock rate>[/<parameters>]` value
/// (RFC 4566 §6).
pub fn rtpmap_encoding_name(rtpmap: &str) -> Option<&str> {
    rtpmap
        .split_whitespace()
        .nth(1)
        .and_then(|encoding| encoding.split('/').next())
}

/// The encoding name the first payload type of `media`'s `m=` line is mapped to, if it has an
/// `a=rtpmap`.
pub fn first_encoding_name(media: &SdpMedia) -> Option<&str> {
    media
        .formats
        .split_whitespace()
        .next()
        .and_then(|pt| attribute_of_payload(media, "rtpmap", pt))
        .and_then(rtpmap_encoding_name)
}

/// Whether `encoding_name` is the payload format [`sdp_track`] plays for `media_type` (`video`:
/// H.264, RFC 6184, or H.265, RFC 7798; `audio`: `MPEG4-GENERIC`, RFC 3640). Encoding names are
/// case-insensitive (RFC 4566 §6).
pub fn is_played_encoding(media_type: &str, encoding_name: &str) -> bool {
    match media_type {
        MEDIA_VIDEO => {
            encoding_name.eq_ignore_ascii_case(ENCODING_H264)
                || encoding_name.eq_ignore_ascii_case(ENCODING_H265)
        }
        MEDIA_AUDIO => encoding_name.eq_ignore_ascii_case(ENCODING_AAC),
        _ => false,
    }
}

/// The placeholder `avcC` of an H.264 track whose parameter sets arrive
/// in-band: an empty record at the connection's NALLengthSize and unknown
/// dimensions, for [`crate::complete_avc_config`] to fill from the first
/// keyframe's SPS and PPS.
#[must_use]
pub fn pending_avc_config() -> CodecConfig {
    CodecConfig::Avc {
        config: AVCConfigurationBox::new(AVCDecoderConfigurationRecord {
            configuration_version: AVC_CONFIGURATION_VERSION,
            profile_indication: 0,
            profile_compatibility: 0,
            level_indication: 0,
            length_size_minus_one: broadcast_bitstream::annexb::NAL_LENGTH_SIZE_MINUS_ONE,
            sps: Vec::new(),
            pps: Vec::new(),
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: Vec::new(),
        }),
        width: UNKNOWN_DIMENSION,
        height: UNKNOWN_DIMENSION,
    }
}

/// `configurationVersion` of the placeholder `hvcC` of a track whose parameter sets arrive in-band.
const HEVC_CONFIGURATION_VERSION: u8 = 1;

/// The placeholder `hvcC` of an H.265 track whose SPS arrives in band, holding the VPS and PPS its
/// session description does state (RFC 7798 §7.1) so the in-band SPS completes them.
fn pending_hevc_config(fmtp: Option<&str>) -> CodecConfig {
    let mut stated = crate::nal_params::ParameterSets::default();
    for key in ["sprop-vps", "sprop-pps"] {
        for token in fmtp
            .and_then(|fmtp| fmtp_param(fmtp, key))
            .into_iter()
            .flat_map(|list| list.split(','))
        {
            if let Ok(nal) = broadcast_common::base64::base64_decode_lenient(token.trim()) {
                stated.insert(broadcast_bitstream::nal::NalCodec::Hevc, &nal);
            }
        }
    }
    CodecConfig::Hevc {
        config: HEVCConfigurationBox::new(HEVCDecoderConfigurationRecord {
            reserved: isobmff::HvcCReserved::default(),
            configuration_version: HEVC_CONFIGURATION_VERSION,
            general_profile_space: 0,
            general_tier_flag: false,
            general_profile_idc: 0,
            general_profile_compatibility_flags: 0,
            general_constraint_indicator_flags: 0,
            general_level_idc: 0,
            min_spatial_segmentation_idc: 0,
            parallelism_type: 0,
            chroma_format_idc: 0,
            bit_depth_luma_minus8: 0,
            bit_depth_chroma_minus8: 0,
            avg_frame_rate: 0,
            constant_frame_rate: 0,
            num_temporal_layers: 0,
            temporal_id_nested: false,
            length_size_minus_one: broadcast_bitstream::annexb::NAL_LENGTH_SIZE_MINUS_ONE,
            arrays: stated.into_stated_arrays(),
        }),
        width: UNKNOWN_DIMENSION,
        height: UNKNOWN_DIMENSION,
    }
}

/// Why a media section of a played codec cannot be played: its RTP stream is sent in a mode the
/// depacketiser does not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UnsupportedRtpMode {
    /// H.265 with `sprop-max-don-diff` greater than 0 (RFC 7798 §7.1): the payloads carry decoding
    /// order numbers and may be sent out of decoding order (§4.6).
    H265DecodingOrder,
    /// H.265 with a `tx-mode` other than `SRST` (RFC 7798 §7.1): one bitstream over several RTP
    /// streams.
    H265MultiStream,
}

impl UnsupportedRtpMode {
    /// Stable label: the SDP parameter that states the mode.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::H265DecodingOrder => "h265 sprop-max-don-diff",
            Self::H265MultiStream => "h265 tx-mode",
        }
    }
}

broadcast_core::impl_spec_display!(UnsupportedRtpMode);

fn h265_unsupported_mode(fmtp: &str) -> Option<UnsupportedRtpMode> {
    if fmtp_param(fmtp, "tx-mode").is_some_and(|mode| !mode.eq_ignore_ascii_case(TX_MODE_SRST)) {
        return Some(UnsupportedRtpMode::H265MultiStream);
    }
    fmtp_param(fmtp, "sprop-max-don-diff")
        .is_some_and(|diff| diff.parse::<u32>() != Ok(0))
        .then_some(UnsupportedRtpMode::H265DecodingOrder)
}

/// The mode that keeps [`sdp_track`] from playing `media`, when that is why it does not: the first
/// listed payload type of a played codec whose `a=fmtp` states one. `None` for a playable section
/// and for one that is not playable for another reason.
pub fn unsupported_rtp_mode(media: &SdpMedia) -> Option<UnsupportedRtpMode> {
    if media.media_type.as_str() != MEDIA_VIDEO {
        return None;
    }
    let attributes = PayloadAttributes::of(media);
    if first_playable(media, &attributes).is_some() {
        return None;
    }
    distinct_payload_types(media).find_map(|payload_type| {
        attributes
            .rtpmap(payload_type)
            .and_then(rtpmap_encoding_name)
            .filter(|name| name.eq_ignore_ascii_case(ENCODING_H265))?;
        h265_unsupported_mode(attributes.fmtp(payload_type)?)
    })
}

fn track_of_payload(
    media: &SdpMedia,
    attributes: &PayloadAttributes<'_>,
    payload_type: &str,
) -> Option<SdpTrack> {
    use crate::rtp::RtpMediaKind;
    use rtp_packet::payload::aac::{INDEX_DELTA_LENGTH, INDEX_LENGTH, SIZE_LENGTH};

    let fmtp = attributes.fmtp(payload_type);
    let rtpmap = attributes.rtpmap(payload_type);
    let encoding = rtpmap.and_then(rtpmap_encoding_name);
    let rtpmap_present = rtpmap.is_some();
    let parsed_clock = rtpmap.and_then(rtpmap_clock_rate);
    let encoding_is =
        |expected: &str| encoding.is_none_or(|name| name.eq_ignore_ascii_case(expected));
    let (kind, config, clock_rate) = match media.media_type.as_str() {
        MEDIA_VIDEO if encoding_is(ENCODING_H264) => {
            // RFC 6184 §6.2-6.4: modes 0 (single NAL unit) and 1 (non-interleaved) only.
            if let Some(fmtp) = fmtp
                && let Some(mode) = fmtp_param(fmtp, "packetization-mode")
                && mode != "0"
                && mode != "1"
            {
                return None;
            }
            let config = match fmtp {
                None => encoding.map(|_| pending_avc_config())?,
                Some(fmtp) => match avc_config_from_fmtp(fmtp) {
                    Ok(avc) => {
                        let (width, height) = avc
                            .config
                            .sps
                            .first()
                            .and_then(|sps| crate::nal_params::avc_sps_dimensions(sps.get()))
                            .unwrap_or((UNKNOWN_DIMENSION, UNKNOWN_DIMENSION));
                        CodecConfig::Avc {
                            config: avc,
                            width,
                            height,
                        }
                    }
                    Err(_) if fmtp_param(fmtp, "sprop-parameter-sets").is_none() => {
                        pending_avc_config()
                    }
                    Err(_) => return None,
                },
            };
            let clock = match parsed_clock {
                Some(c) => c,
                None if rtpmap_present => return None,
                None => DEFAULT_CLOCK_RATE_HZ,
            };
            (RtpMediaKind::H264, config, clock)
        }
        MEDIA_VIDEO if encoding_is(ENCODING_H265) => {
            if fmtp.and_then(h265_unsupported_mode).is_some() {
                return None;
            }
            let config = match fmtp {
                None => encoding.map(|_| pending_hevc_config(None))?,
                Some(fmtp) if fmtp_param(fmtp, "sprop-sps").is_none() => {
                    pending_hevc_config(Some(fmtp))
                }
                Some(fmtp) => {
                    let config = hevc_config_from_fmtp(fmtp).ok()?;
                    let (width, height) = config
                        .config
                        .arrays
                        .iter()
                        .find(|array| array.nal_unit_type == HEVC_SPS_NUT)
                        .and_then(|array| array.nalus.first())
                        .and_then(|sps| crate::nal_params::hevc_sps_dimensions(sps.get()))
                        .unwrap_or((UNKNOWN_DIMENSION, UNKNOWN_DIMENSION));
                    CodecConfig::Hevc {
                        config,
                        width,
                        height,
                    }
                }
            };
            let clock = match parsed_clock {
                Some(c) => c,
                None if rtpmap_present => return None,
                None => DEFAULT_CLOCK_RATE_HZ,
            };
            (RtpMediaKind::H265, config, clock)
        }
        MEDIA_AUDIO if encoding_is(ENCODING_AAC) => {
            let fmtp = fmtp?;
            let config = aac_config_from_fmtp(fmtp).ok()?;
            let mode = fmtp_param(fmtp, "mode").unwrap_or("AAC-hbr");
            if !mode.eq_ignore_ascii_case("AAC-hbr") {
                return None;
            }
            let size_length: u32 = fmtp_param(fmtp, "sizeLength")?.parse().ok()?;
            let index_length: u32 = fmtp_param(fmtp, "indexLength")?.parse().ok()?;
            let index_delta_length: u32 = fmtp_param(fmtp, "indexDeltaLength")?.parse().ok()?;
            if size_length != SIZE_LENGTH
                || index_length != INDEX_LENGTH
                || index_delta_length != INDEX_DELTA_LENGTH
            {
                return None;
            }
            let clock = parsed_clock?; // AAC requires an rtpmap clock rate
            (RtpMediaKind::Aac, config, clock)
        }
        _ => return None,
    };
    Some(SdpTrack {
        kind,
        config,
        clock_rate: Timescale::try_new(clock_rate).ok()?,
        payload_type: payload_type
            .parse::<u8>()
            .ok()
            .filter(|&pt| pt <= RTP_PAYLOAD_TYPE_MAX),
        control: media
            .get_first_attribute_value("control")
            .flatten()
            .map(alloc::string::ToString::to_string),
    })
}

/// Reads one SDP media section as a playable track.
///
/// Of the payload types the `m=` line lists (RFC 4566 §5.14), the first whose own `a=rtpmap` and
/// `a=fmtp` (RFC 4566 §6; matched by payload type, never "the first attribute of the section")
/// describe a supported payload format is the one played: H.264 video (RFC 6184 §8.1), H.265 video
/// (RFC 7798 §7.1) or `MPEG4-GENERIC` AAC audio (RFC 3640 §4.1). A payload type with no `a=rtpmap` is a static or
/// unannounced one (RFC 3551 §3) and is taken to be the section's own media type. H.264 without
/// `sprop-parameter-sets`, or H.265 without `sprop-sps`, yields a placeholder configuration record
/// (parameter sets arrive in-band: [`crate::complete_avc_config`],
/// [`crate::complete_hevc_config`]); an H.265 mode that is not read is named by
/// [`unsupported_rtp_mode`]. AAC needs
/// its `config` and an explicit `indexDeltaLength=3` (RFC 3640 §3.3.6 fixes AAC-hbr at 13/3/3; the
/// §4.1 default of 0 would make every AU after the first in a packet 13 bits wide, which the
/// depacketiser's 16-bit AU headers cannot read). `None` when no listed payload type is playable.
pub fn sdp_track(media: &SdpMedia) -> Option<SdpTrack> {
    first_playable(media, &PayloadAttributes::of(media))
}

fn first_playable(media: &SdpMedia, attributes: &PayloadAttributes<'_>) -> Option<SdpTrack> {
    distinct_payload_types(media)
        .find_map(|payload_type| track_of_payload(media, attributes, payload_type))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtp::RtpMediaKind;
    use test_harness::values::timescale;

    const SPROP: &str = "Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==";
    const AAC_FMTP: &str =
        "mode=AAC-hbr; config=1208; sizeLength=13; indexLength=3; indexDeltaLength=3";

    fn media(body: &str) -> SdpMedia {
        let text = format!("v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n{body}");
        rtsp_runtime::sdp::SdpDescription::parse(&text)
            .unwrap()
            .medias
            .remove(0)
    }

    #[test]
    fn the_first_listed_payload_type_with_a_supported_mapping_is_played() {
        let m = media(&format!(
            "m=video 0 RTP/AVP 97 96\r\na=rtpmap:97 MPV/90000\r\na=rtpmap:96 H264/90000\r\n\
             a=fmtp:96 packetization-mode=1; sprop-parameter-sets={SPROP}\r\n"
        ));
        let track = sdp_track(&m).unwrap();
        assert_eq!(track.payload_type, Some(96));
        assert_eq!(track.kind, RtpMediaKind::H264);
        assert!(matches!(
            track.config,
            CodecConfig::Avc {
                width: 640,
                height: 480,
                ..
            }
        ));
    }

    #[test]
    fn a_payload_type_is_matched_to_its_own_attributes() {
        let m = media(&format!(
            "m=audio 0 RTP/AVP 97\r\na=rtpmap:96 H264/90000\r\na=rtpmap:97 mpeg4-generic/48000/2\r\n\
             a=fmtp:96 packetization-mode=1\r\na=fmtp:97 {AAC_FMTP}\r\n"
        ));
        let track = sdp_track(&m).unwrap();
        assert_eq!(track.kind, RtpMediaKind::Aac);
        assert_eq!(track.clock_rate, timescale(48_000));
    }

    #[test]
    fn h264_without_parameter_sets_is_a_placeholder_and_aac_without_config_is_not_playable() {
        let h264 = media("m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n");
        let Some(SdpTrack {
            config: CodecConfig::Avc { config, .. },
            ..
        }) = sdp_track(&h264)
        else {
            panic!("expected a placeholder avcC");
        };
        assert!(config.config.sps.is_empty());
        let aac = media("m=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/48000/2\r\n");
        assert_eq!(sdp_track(&aac), None);
    }

    #[test]
    fn another_codec_or_media_type_is_not_playable() {
        for body in [
            "m=audio 0 RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n",
            "m=video 0 RTP/AVP 98\r\na=rtpmap:98 MPV/90000\r\n",
            "m=text 0 RTP/AVP 98\r\na=rtpmap:98 t140/1000\r\n",
        ] {
            assert_eq!(sdp_track(&media(body)), None, "{body}");
        }
    }

    #[test]
    fn a_non_numeric_payload_type_has_no_payload_type_number() {
        let m = media(&format!(
            "m=video 0 RTP/AVP dyn\r\na=rtpmap:dyn H264/90000\r\n\
             a=fmtp:dyn sprop-parameter-sets={SPROP}\r\n"
        ));
        assert_eq!(sdp_track(&m).unwrap().payload_type, None);
    }

    #[test]
    fn fmtp_param_names_are_case_insensitive() {
        let m = media(
            "m=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/48000/2\r\n\
             a=fmtp:97 streamtype=5; Mode=AAC-hbr; Config=1190; SizeLength=13; IndexLength=3; IndexDeltaLength=3\r\n",
        );
        let track = sdp_track(&m).unwrap();
        assert_eq!(track.kind, RtpMediaKind::Aac);
    }

    #[test]
    fn aac_lbr_mode_is_not_playable() {
        let m = media(
            "m=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/48000/2\r\n\
             a=fmtp:97 mode=AAC-lbr; config=1190; sizeLength=6; indexLength=2; indexDeltaLength=2\r\n",
        );
        assert_eq!(sdp_track(&m), None);
    }

    #[test]
    fn aac_without_index_delta_length_is_not_playable() {
        let m = media(
            "m=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/44100/2\r\n\
             a=fmtp:97 streamtype=5;profile-level-id=1;mode=AAC-hbr;sizelength=13;indexlength=3;config=1190\r\n",
        );
        assert_eq!(sdp_track(&m), None);
    }

    #[test]
    fn aac_wrong_sizes_are_not_playable() {
        let m = media(
            "m=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/48000/2\r\n\
             a=fmtp:97 mode=AAC-hbr; config=1190; sizeLength=6; indexLength=2; indexDeltaLength=2\r\n",
        );
        assert_eq!(sdp_track(&m), None);
    }

    /// Each AAC-hbr header width is required on its own: a stream that deviates
    /// in exactly one of the 13/3/3 fields is not playable.
    #[test]
    fn aac_each_deviating_header_width_is_not_playable() {
        for fmtp in [
            "mode=AAC-hbr; config=1190; sizeLength=12; indexLength=3; indexDeltaLength=3",
            "mode=AAC-hbr; config=1190; sizeLength=13; indexLength=2; indexDeltaLength=3",
            "mode=AAC-hbr; config=1190; sizeLength=13; indexLength=3; indexDeltaLength=2",
        ] {
            let m = media(&format!(
                "m=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/48000/2\r\na=fmtp:97 {fmtp}\r\n"
            ));
            assert_eq!(sdp_track(&m), None, "{fmtp}");
        }
        let standard = media(&format!(
            "m=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/48000/2\r\na=fmtp:97 {AAC_FMTP}\r\n"
        ));
        assert!(sdp_track(&standard).is_some(), "13/3/3 is playable");
    }

    #[test]
    fn h264_packetization_mode_2_is_not_playable() {
        let m = media(&format!(
            "m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
             a=fmtp:96 packetization-mode=2; sprop-parameter-sets={SPROP}\r\n"
        ));
        assert_eq!(sdp_track(&m), None);
    }

    #[test]
    fn h264_packetization_modes_0_and_1_are_playable() {
        for mode in ["0", "1"] {
            let m = media(&format!(
                "m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
                 a=fmtp:96 packetization-mode={mode}; sprop-parameter-sets={SPROP}\r\n"
            ));
            assert!(sdp_track(&m).is_some(), "mode {mode}");
        }
        let m = media(&format!(
            "m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
             a=fmtp:96 sprop-parameter-sets={SPROP}\r\n"
        ));
        assert!(sdp_track(&m).is_some());
    }

    #[test]
    fn zero_clock_rate_is_invalid() {
        let m = media("m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/0\r\n");
        assert_eq!(sdp_track(&m), None);
    }

    #[test]
    fn aac_without_rtpmap_is_not_playable() {
        let m = media(
            "m=audio 0 RTP/AVP 97\r\na=fmtp:97 mode=AAC-hbr; config=1190; sizeLength=13; indexLength=3; indexDeltaLength=3\r\n",
        );
        assert_eq!(sdp_track(&m), None);
    }

    #[test]
    fn payload_type_above_127_has_no_number() {
        let m = media(&format!(
            "m=video 0 RTP/AVP 200\r\na=rtpmap:200 H264/90000\r\n\
             a=fmtp:200 sprop-parameter-sets={SPROP}\r\n"
        ));
        let track = sdp_track(&m).unwrap();
        assert_eq!(track.payload_type, None);
    }

    #[test]
    fn the_first_matching_attribute_wins_and_the_token_ends_at_a_semicolon() {
        let m = media(
            "m=video 0 RTP/AVP 96 x\r\na=rtpmap:96 H264/90000\r\na=rtpmap:96 H265/90000\r\n\
             a=fmtp:96;extra packetization-mode=1\r\na=fmtp:96 packetization-mode=5\r\n\
             a=rtpmap:x H264/90000\r\n",
        );
        for name in ["rtpmap", "fmtp"] {
            for token in ["96", "x", "97", ""] {
                assert_eq!(
                    PayloadAttributes::of(&m)
                        .0
                        .get(token)
                        .and_then(|e| { if name == "rtpmap" { e.rtpmap } else { e.fmtp } }),
                    attribute_of_payload(&m, name, token),
                    "{name} {token}"
                );
            }
        }
        assert_eq!(
            attribute_of_payload(&m, "rtpmap", "96"),
            Some("96 H264/90000")
        );
        assert_eq!(
            attribute_of_payload(&m, "fmtp", "96"),
            Some("96;extra packetization-mode=1")
        );
        assert_eq!(first_encoding_name(&m), Some("H264"));
    }

    #[test]
    fn a_hostile_section_costs_work_in_proportion_to_its_size() {
        const ENTRIES: usize = 100_000;
        let mut body = String::from("m=video 0 RTP/AVP");
        for pt in 0..ENTRIES {
            body.push_str(&format!(" {}", 1000 + pt));
        }
        body.push_str(" 96 96 96\r\n");
        for pt in 0..ENTRIES {
            body.push_str(&format!("a=rtpmap:{} MPV/90000\r\n", 1000 + pt));
        }
        body.push_str("a=rtpmap:96 H264/90000\r\n");
        let m = media(&body);
        let started = std::time::Instant::now();
        let track = sdp_track(&m).unwrap();
        assert_eq!(track.payload_type, Some(96));
        assert!(unsupported_rtp_mode(&m).is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }
}
