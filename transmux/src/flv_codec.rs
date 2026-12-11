//! The codecs FLV carries and their configuration records, both ways: the
//! legacy Annex E pair (AVC `CodecID` 7, AAC `SoundFormat` 10) and the
//! Enhanced RTMP v2 FourCC codecs (Veovera "Enhanced RTMP (V2)",
//! `private/specs-verified/rtmp/enhanced/enhanced-rtmp-v2-normative.md`,
//! "Enhanced Video" and "Enhanced Audio": the `SequenceStart` record of each
//! FourCC).
//!
//! A `SequenceStart` body holds the codec's own configuration record:
//! `AVCDecoderConfigurationRecord`, `HEVCDecoderConfigurationRecord`,
//! `VVCDecoderConfigurationRecord`, `AV1CodecConfigurationRecord`,
//! `VPCodecConfigurationRecord`, the Opus ID header (`OpusHead`, RFC 7845
//! §5.1), the AAC `AudioSpecificConfig`, or `fLaC` followed by the FLAC
//! metadata blocks. AC-3, E-AC-3 and MP3 carry none; their configuration is
//! read from the first coded frame.
//!
//! `ffmpeg` writes the VP9 record with the four `vpcC` FullBox version and
//! flags bytes in front (de facto; the specification names the record). Both
//! forms are read; this crate writes the record the specification names.

use alloc::vec::Vec;

use broadcast_bitstream::MpegAudioLayer;
use broadcast_bitstream::aac_asc::AudioSpecificConfig;
use broadcast_bitstream::ac3_syncframe::{Ac3SyncframeInfo, Ec3SyncframeInfo};
use broadcast_bitstream::annexb::NAL_LENGTH_SIZE_MINUS_ONE;
use broadcast_bitstream::mpeg_audio::{MpegAudioFrameHeader, MpegAudioVersion};
use broadcast_bitstream::nalu_ext::HevcNalUnitCodecInfo;
use broadcast_core::{Parse, Serialize};
use isobmff::av1::Av1ConfigurationBox;
use isobmff::avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
use isobmff::flac::FlacSpecificBox;
use isobmff::hevc_config::{HEVCConfigurationBox, HEVCDecoderConfigurationRecord};
use isobmff::opus::OpusSpecificBox;
use isobmff::vp9::Vp9ConfigurationBox;
use isobmff::vvc_config::{VvcConfigurationBox, VvcDecoderConfigurationRecord};
use rtmp_runtime::flv::{AudioFourCc, VideoFourCc};

use crate::error::Error;
use crate::flv::{FlvError, asc_rate_hz, avc_dimensions, build_aac_esds};
use crate::ir::{AUDIO_SAMPLE_SIZE_BITS, CodecConfig};

/// Opus always decodes at 48 kHz (RFC 7845 §5.1, "Input Sample Rate").
const OPUS_OUTPUT_SAMPLE_RATE: u32 = 48_000;
/// The `vpcC` FullBox version and flags bytes (VP Codec ISO Media File
/// Format Binding: `FullBox('vpcC', version = 1, 0)`).
const VPCC_FULLBOX_PREFIX: [u8; 4] = [1, 0, 0, 0];
/// The `fLaC` signature a FLAC sequence start opens with (E-RTMP v2
/// "Enhanced Audio", `FlacSequenceHeader`).
const FLAC_SIGNATURE: &[u8; 4] = b"fLaC";
/// The `dfLa` FullBox version and flags (`FullBox('dfLa', 0, 0)`).
const DFLA_FULLBOX_PREFIX: [u8; 4] = [0, 0, 0, 0];
/// Bit offset of `sample rate` (20 bits) in FLAC STREAMINFO (RFC 9639
/// §8.2: after the 16-bit block sizes and the 24-bit frame sizes).
const STREAMINFO_RATE_BIT: usize = 80;
/// Width of the STREAMINFO `sample rate` field.
const STREAMINFO_RATE_BITS: u32 = 20;
/// Width of the STREAMINFO `number of channels - 1` field.
const STREAMINFO_CHANNELS_BITS: u32 = 3;
/// Width of the STREAMINFO `bits per sample - 1` field.
const STREAMINFO_BPS_BITS: u32 = 5;

// ── Demux: a sequence start to a track configuration ────────────────────

/// A video track's configuration and, for the length-prefixed NAL codecs,
/// the NAL length size its samples use before normalisation.
pub(crate) struct VideoCodec {
    pub(crate) config: CodecConfig,
    pub(crate) nal_length_size: Option<usize>,
}

/// The video configuration a `SequenceStart` record of `fourcc` states.
/// `fallback` is the coded size `onMetaData` states, used when the record
/// carries none (AV1, VP8, VP9). `None` for a FourCC this crate does not
/// map.
///
/// # Errors
/// [`ConfigError::Unreadable`] when the record does not parse, and
/// [`ConfigError::Hard`] for a dimension that does not fit 16 bits.
pub(crate) fn video_config(
    fourcc: VideoFourCc,
    record: &[u8],
    fallback: (u16, u16),
    av1_limits: &broadcast_bitstream::Av1Limits,
    findings: &mut broadcast_bitstream::Findings,
) -> Result<Option<VideoCodec>, ConfigError> {
    let (width, height) = fallback;
    let codec = match fourcc {
        VideoFourCc::Avc => {
            let mut record = AVCDecoderConfigurationRecord::parse(record).map_err(unreadable)?;
            record.require_sps().map_err(unreadable)?;
            let length = usize::from(record.length_size_minus_one) + 1;
            record.length_size_minus_one = NAL_LENGTH_SIZE_MINUS_ONE;
            let config = AVCConfigurationBox::new(record);
            let (width, height) = avc_dimensions(&config).map_err(ConfigError::Hard)?;
            VideoCodec {
                config: CodecConfig::Avc {
                    config,
                    width,
                    height,
                },
                nal_length_size: Some(length),
            }
        }
        VideoFourCc::Hevc => {
            let mut record = HEVCDecoderConfigurationRecord::parse(record).map_err(unreadable)?;
            let length = usize::from(record.length_size_minus_one) + 1;
            record.length_size_minus_one = NAL_LENGTH_SIZE_MINUS_ONE;
            let (width, height) = hevc_dimensions(&record)
                .map_err(ConfigError::Hard)?
                .unwrap_or(fallback);
            VideoCodec {
                config: CodecConfig::Hevc {
                    config: HEVCConfigurationBox::new(record),
                    width,
                    height,
                },
                nal_length_size: Some(length),
            }
        }
        VideoFourCc::Vvc => {
            let mut record = VvcDecoderConfigurationRecord::parse(record).map_err(unreadable)?;
            let length = usize::from(record.length_size_minus_one) + 1;
            record.length_size_minus_one = NAL_LENGTH_SIZE_MINUS_ONE;
            let (width, height) = if record.ptl_present {
                (record.max_picture_width, record.max_picture_height)
            } else {
                fallback
            };
            VideoCodec {
                config: CodecConfig::Vvc {
                    config: VvcConfigurationBox::new(record),
                    width,
                    height,
                },
                nal_length_size: Some(length),
            }
        }
        VideoFourCc::Av1 => {
            let config = Av1ConfigurationBox::parse(record).map_err(unreadable)?;
            let (width, height) = av1_dimensions(&config, av1_limits, findings)
                .map_err(ConfigError::Hard)?
                .unwrap_or(fallback);
            VideoCodec {
                config: CodecConfig::Av1 {
                    config,
                    width,
                    height,
                },
                nal_length_size: None,
            }
        }
        VideoFourCc::Vp9 => VideoCodec {
            config: CodecConfig::Vp9 {
                config: vpcc(record)?,
                width,
                height,
            },
            nal_length_size: None,
        },
        VideoFourCc::Vp8 => VideoCodec {
            config: CodecConfig::Vp8 {
                config: vpcc(record)?,
                width,
                height,
            },
            nal_length_size: None,
        },
        _ => return Ok(None),
    };
    Ok(Some(codec))
}

/// The coded size of an `hvcC`'s SPS, when it carries one that decodes.
fn hevc_dimensions(
    record: &HEVCDecoderConfigurationRecord,
) -> Result<Option<(u16, u16)>, FlvError> {
    let Some(info) = record
        .arrays
        .iter()
        .flat_map(|array| array.nalus.iter())
        .find_map(|nal| nal.decode_sps().ok().flatten())
    else {
        return Ok(None);
    };
    let fit = |value: u32, what: &'static str| {
        u16::try_from(value).map_err(|_| FlvError::Codec(Error::InvalidInput(what)))
    };
    Ok(Some((
        fit(info.width(), "FLV hvcC width does not fit 16 bits")?,
        fit(info.height(), "FLV hvcC height does not fit 16 bits")?,
    )))
}

/// The coded size the sequence header in an `av1C`'s `configOBUs` states,
/// when it carries one that reads under the caller's bounds. Structures the
/// walk skips are recorded in `findings`.
fn av1_dimensions(
    config: &Av1ConfigurationBox,
    limits: &broadcast_bitstream::Av1Limits,
    findings: &mut broadcast_bitstream::Findings,
) -> Result<Option<(u16, u16)>, FlvError> {
    let obus = broadcast_bitstream::walk_low_overhead(&config.config_obus, limits, findings);
    let Some(sequence) = obus
        .iter()
        .find(|obu| obu.header().obu_type() == broadcast_bitstream::ObuType::SequenceHeader)
    else {
        return Ok(None);
    };
    let Ok(sequence) = broadcast_bitstream::SequenceHeader::parse(sequence.payload(), limits)
    else {
        return Ok(None);
    };
    let width = sequence.max_frame_width();
    let height = sequence.max_frame_height();
    let fit = |value: u32, what: &'static str| {
        u16::try_from(value).map_err(|_| FlvError::Codec(Error::InvalidInput(what)))
    };
    Ok(Some((
        fit(width, "FLV av1C width does not fit 16 bits")?,
        fit(height, "FLV av1C height does not fit 16 bits")?,
    )))
}

/// A `vpcC` from a VP sequence start, in the specification's record form or
/// `ffmpeg`'s FullBox form (version 1 and zero flags in front). A record
/// cannot start with those four bytes: its third byte packs a bit depth,
/// which is never zero.
fn vpcc(record: &[u8]) -> Result<Vp9ConfigurationBox, ConfigError> {
    if record.starts_with(&VPCC_FULLBOX_PREFIX) {
        return Vp9ConfigurationBox::parse(record).map_err(unreadable);
    }
    let mut boxed = Vec::with_capacity(VPCC_FULLBOX_PREFIX.len() + record.len());
    boxed.extend_from_slice(&VPCC_FULLBOX_PREFIX);
    boxed.extend_from_slice(record);
    Vp9ConfigurationBox::parse(&boxed).map_err(unreadable)
}

/// The audio configuration a `SequenceStart` of `fourcc` states, or `None`
/// for a FourCC whose configuration is read from its frames or that this
/// crate does not map.
///
/// # Errors
/// [`ConfigError::Unreadable`] when the configuration does not parse.
pub(crate) fn audio_config(
    fourcc: AudioFourCc,
    record: &[u8],
) -> Result<Option<CodecConfig>, ConfigError> {
    match fourcc {
        AudioFourCc::Aac => aac_config(record).map(Some),
        AudioFourCc::Opus => {
            let config = OpusSpecificBox::from_opus_head(record).map_err(unreadable)?;
            Ok(Some(CodecConfig::Opus {
                channel_count: u16::from(config.output_channel_count),
                config,
                sample_rate: OPUS_OUTPUT_SAMPLE_RATE,
                sample_size: AUDIO_SAMPLE_SIZE_BITS,
            }))
        }
        AudioFourCc::Flac => flac_config(record).map(Some),
        _ => Ok(None),
    }
}

/// The AAC configuration an `AudioSpecificConfig` states (the legacy
/// `AACPacketType` 0 body and the `mp4a` sequence start alike).
///
/// # Errors
/// [`ConfigError::Unreadable`] when the `AudioSpecificConfig` does not parse.
pub(crate) fn aac_config(asc_bytes: &[u8]) -> Result<CodecConfig, ConfigError> {
    let asc = AudioSpecificConfig::parse(asc_bytes).map_err(|_| ConfigError::Unreadable)?;
    Ok(CodecConfig::Aac {
        esds: build_aac_esds(asc_bytes.to_vec()),
        channel_count: broadcast_bitstream::aac_asc::aac_channel_count(&asc),
        sample_rate: asc_rate_hz(&asc),
        sample_size: AUDIO_SAMPLE_SIZE_BITS,
    })
}

/// The FLAC configuration of `fLaC` followed by its metadata blocks.
fn flac_config(record: &[u8]) -> Result<CodecConfig, ConfigError> {
    let blocks = record
        .strip_prefix(FLAC_SIGNATURE.as_slice())
        .ok_or(ConfigError::Unreadable)?;
    let mut boxed = Vec::with_capacity(DFLA_FULLBOX_PREFIX.len() + blocks.len());
    boxed.extend_from_slice(&DFLA_FULLBOX_PREFIX);
    boxed.extend_from_slice(blocks);
    let config = FlacSpecificBox::parse(&boxed).map_err(unreadable)?;
    let streaminfo = config.streaminfo().ok_or(ConfigError::Unreadable)?;
    let mut bits = broadcast_core::bits::BitReader::new(streaminfo);
    bits.skip_bits(STREAMINFO_RATE_BIT, "STREAMINFO block sizes")
        .map_err(|_| ConfigError::Unreadable)?;
    let sample_rate = bits
        .read_bits(STREAMINFO_RATE_BITS, "STREAMINFO sample rate")
        .map_err(|_| ConfigError::Unreadable)?;
    let channels = bits
        .read_bits(STREAMINFO_CHANNELS_BITS, "STREAMINFO channels")
        .map_err(|_| ConfigError::Unreadable)?;
    let bits_per_sample = bits
        .read_bits(STREAMINFO_BPS_BITS, "STREAMINFO bits per sample")
        .map_err(|_| ConfigError::Unreadable)?;
    let narrow = |value: u64| u16::try_from(value + 1).unwrap_or(u16::MAX);
    Ok(CodecConfig::Flac {
        config,
        channel_count: narrow(channels),
        sample_rate: u32::try_from(sample_rate).unwrap_or(u32::MAX),
        sample_size: narrow(bits_per_sample),
    })
}

/// Whether `fourcc`'s configuration is read from its frames (AC-3, E-AC-3
/// and MP3 have no sequence start record).
pub(crate) fn configured_by_frames(fourcc: AudioFourCc) -> bool {
    matches!(
        fourcc,
        AudioFourCc::Ac3 | AudioFourCc::Eac3 | AudioFourCc::Mp3
    )
}

/// The configuration a coded frame of `fourcc` states for the codecs whose
/// sequence start carries none: AC-3, E-AC-3 and MP3.
///
/// # Errors
/// [`ConfigError::Unreadable`] when the frame does not open with a readable
/// header.
pub(crate) fn audio_config_from_frame(
    fourcc: AudioFourCc,
    frame: &[u8],
) -> Result<Option<CodecConfig>, ConfigError> {
    match fourcc {
        AudioFourCc::Ac3 => {
            let info = Ac3SyncframeInfo::from_es(frame).map_err(|_| ConfigError::Unreadable)?;
            Ok(Some(CodecConfig::ac3_from_syncframe(&info)))
        }
        AudioFourCc::Eac3 => {
            let frames = Ec3SyncframeInfo::from_es_first_au(frame);
            CodecConfig::eac3_from_syncframes(frames, frame)
                .map(Some)
                .ok_or(ConfigError::Unreadable)
        }
        AudioFourCc::Mp3 => {
            let header = MpegAudioFrameHeader::parse(frame).map_err(|_| ConfigError::Unreadable)?;
            Ok(Some(crate::ts_demux::mpeg_audio_config(
                &header,
                header.version() != MpegAudioVersion::Mpeg1,
            )))
        }
        _ => Ok(None),
    }
}

/// Why a configuration could not be read.
#[derive(Debug)]
pub(crate) enum ConfigError {
    /// The record does not parse: the sequence start is skipped metadata.
    Unreadable,
    /// The record parses but states what the IR cannot hold (a dimension
    /// past 16 bits): an error, never a truncation.
    Hard(FlvError),
}

fn unreadable(_: isobmff::Error) -> ConfigError {
    ConfigError::Unreadable
}

fn codec(error: isobmff::Error) -> FlvError {
    FlvError::Codec(error.into())
}

// ── Mux: a track configuration to its FLV carriage ──────────────────────

/// The MP3 sample rates the Annex E `SoundRate` codes 1 to 3 stand for.
const MP3_RATE_11K: u32 = 11_025;
/// See [`MP3_RATE_11K`].
const MP3_RATE_22K: u32 = 22_050;
/// See [`MP3_RATE_11K`].
const MP3_RATE_44K: u32 = 44_100;

/// Byte width of a FourCC.
const FOURCC_LEN: usize = 4;
/// How many FourCCs [`carriage`] writes.
const WRITTEN_FOURCC_COUNT: usize = 12;

/// Every FourCC [`carriage`] writes, video then audio (AVC and AAC are
/// `avc1`/`mp4a` when written as a further, multitrack, track).
pub(crate) fn written_fourccs() -> [[u8; FOURCC_LEN]; WRITTEN_FOURCC_COUNT] {
    [
        VideoFourCc::Avc.to_bytes(),
        VideoFourCc::Hevc.to_bytes(),
        VideoFourCc::Vvc.to_bytes(),
        VideoFourCc::Av1.to_bytes(),
        VideoFourCc::Vp9.to_bytes(),
        VideoFourCc::Vp8.to_bytes(),
        AudioFourCc::Aac.to_bytes(),
        AudioFourCc::Opus.to_bytes(),
        AudioFourCc::Flac.to_bytes(),
        AudioFourCc::Ac3.to_bytes(),
        AudioFourCc::Eac3.to_bytes(),
        AudioFourCc::Mp3.to_bytes(),
    ]
}

/// How one IR track is carried in FLV.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Carriage {
    /// Annex E AVC (`CodecID` 7).
    LegacyAvc,
    /// Annex E AAC (`SoundFormat` 10).
    LegacyAac,
    /// Annex E MP3 (`SoundFormat` 2), for the rates its `SoundRate` states.
    LegacyMp3,
    /// An E-RTMP video FourCC.
    Video(VideoFourCc),
    /// An E-RTMP audio FourCC.
    Audio(AudioFourCc),
}

impl Carriage {
    /// Whether the track is video.
    pub(crate) fn is_video(self) -> bool {
        matches!(self, Self::LegacyAvc | Self::Video(_))
    }

    /// Whether the Annex E layout carries the track, so a reader that knows
    /// no Enhanced RTMP can play it.
    pub(crate) fn is_legacy(self) -> bool {
        matches!(self, Self::LegacyAvc | Self::LegacyAac | Self::LegacyMp3)
    }
}

/// The Annex E `SoundRate` of an MP3 sample rate, for the three rates it
/// states (§E.4.2: 11, 22 and 44 kHz).
pub(crate) fn legacy_mp3_rate(sample_rate: u32) -> Option<rtmp_runtime::flv::SoundRate> {
    use rtmp_runtime::flv::SoundRate;
    match sample_rate {
        MP3_RATE_11K => Some(SoundRate::Khz11),
        MP3_RATE_22K => Some(SoundRate::Khz22),
        MP3_RATE_44K => Some(SoundRate::Khz44),
        _ => None,
    }
}

/// How FLV carries `config`, or `None` for a codec FLV has no tag for.
/// AVC and AAC keep the legacy Annex E layout every FLV reader knows; every
/// other carried codec is an E-RTMP FourCC.
pub(crate) fn carriage(config: &CodecConfig) -> Option<Carriage> {
    Some(match config {
        CodecConfig::Avc { .. } => Carriage::LegacyAvc,
        CodecConfig::Aac { .. } => Carriage::LegacyAac,
        CodecConfig::Hevc { .. } => Carriage::Video(VideoFourCc::Hevc),
        CodecConfig::Vvc { .. } => Carriage::Video(VideoFourCc::Vvc),
        CodecConfig::Av1 { .. } => Carriage::Video(VideoFourCc::Av1),
        CodecConfig::Vp9 { .. } => Carriage::Video(VideoFourCc::Vp9),
        CodecConfig::Vp8 { .. } => Carriage::Video(VideoFourCc::Vp8),
        CodecConfig::Opus { .. } => Carriage::Audio(AudioFourCc::Opus),
        CodecConfig::Flac { .. } => Carriage::Audio(AudioFourCc::Flac),
        CodecConfig::Ac3 { .. } => Carriage::Audio(AudioFourCc::Ac3),
        CodecConfig::Eac3 { .. } => Carriage::Audio(AudioFourCc::Eac3),
        CodecConfig::MpegAudio {
            layer: MpegAudioLayer::LayerIII,
            sample_rate,
            ..
        } => {
            if legacy_mp3_rate(*sample_rate).is_some() {
                Carriage::LegacyMp3
            } else {
                Carriage::Audio(AudioFourCc::Mp3)
            }
        }
        _ => return None,
    })
}

/// The `SequenceStart` record an E-RTMP track opens with, empty for the
/// codecs whose frames carry their configuration (AC-3, E-AC-3, MP3).
///
/// # Errors
/// [`FlvError::Codec`] when a record does not serialize.
pub(crate) fn sequence_start_record(config: &CodecConfig) -> Result<Vec<u8>, FlvError> {
    let bytes = match config {
        CodecConfig::Hevc { config, .. } => config.config.try_to_bytes().map_err(codec)?,
        CodecConfig::Vvc { config, .. } => config.config.try_to_bytes().map_err(codec)?,
        CodecConfig::Av1 { config, .. } => config.try_to_bytes().map_err(codec)?,
        CodecConfig::Vp9 { config, .. } | CodecConfig::Vp8 { config, .. } => {
            let boxed = config.try_to_bytes().map_err(codec)?;
            boxed
                .get(VPCC_FULLBOX_PREFIX.len()..)
                .map(<[u8]>::to_vec)
                .unwrap_or_default()
        }
        CodecConfig::Opus { config, .. } => config.to_opus_head(),
        CodecConfig::Flac { config, .. } => {
            let boxed = config.try_to_bytes().map_err(codec)?;
            let mut out = Vec::with_capacity(boxed.len());
            out.extend_from_slice(FLAC_SIGNATURE);
            out.extend_from_slice(boxed.get(DFLA_FULLBOX_PREFIX.len()..).unwrap_or_default());
            out
        }
        _ => Vec::new(),
    };
    Ok(bytes)
}

/// The coded size and sample description a track states for `onMetaData`.
pub(crate) fn audio_shape(config: &CodecConfig) -> (u32, u16) {
    match config {
        CodecConfig::Aac {
            sample_rate,
            channel_count,
            ..
        }
        | CodecConfig::Opus {
            sample_rate,
            channel_count,
            ..
        }
        | CodecConfig::Flac {
            sample_rate,
            channel_count,
            ..
        }
        | CodecConfig::Ac3 {
            sample_rate,
            channel_count,
            ..
        }
        | CodecConfig::Eac3 {
            sample_rate,
            channel_count,
            ..
        }
        | CodecConfig::MpegAudio {
            sample_rate,
            channel_count,
            ..
        } => (*sample_rate, *channel_count),
        _ => (0, 0),
    }
}

/// The coded size of a video track.
pub(crate) fn video_shape(config: &CodecConfig) -> (u16, u16) {
    match config {
        CodecConfig::Avc { width, height, .. }
        | CodecConfig::Hevc { width, height, .. }
        | CodecConfig::Vvc { width, height, .. }
        | CodecConfig::Av1 { width, height, .. }
        | CodecConfig::Vp9 { width, height, .. }
        | CodecConfig::Vp8 { width, height, .. } => (*width, *height),
        _ => (0, 0),
    }
}

#[cfg(test)]
#[path = "flv_codec_tests.rs"]
mod tests;
