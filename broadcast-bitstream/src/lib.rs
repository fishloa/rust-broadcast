//! Codec bitstream parsers and stream-format conversion: the facts a muxer,
//! packager or analyser needs from coded video and audio, read without
//! decoding a single sample. It splits and classifies H.264/H.265/H.266 NAL
//! units, converts between Annex B and length-prefixed streams, splits access
//! units incrementally, decodes sequence parameter sets, H.264 and H.265
//! slice headers, interlace and HDR facts, extracts ATSC A/53 captions and
//! AFD/bar data, and reads the frame headers of AAC (ADTS and
//! `AudioSpecificConfig`), AC-3/E-AC-3, AC-4, DTS core, MPEG-H MHAS, MPEG-2
//! video and MPEG-1/2 audio. It also builds RFC 6381 codec strings and, behind
//! `isobmff`, the `avcC`/`hvcC`/`vvcC` and audio configuration boxes.
//!
//! The crate sits below the container crates: `transmux`, `container-probe`
//! and the demuxers depend on it, and it depends only on `broadcast-core`
//! (for bit I/O and the `Parse`/`Serialize` contract), `thiserror` and
//! `memchr`. It is `no_std` + `alloc` with every feature, never decodes or
//! encodes media, and is tolerant: where a stream is damaged the splitters
//! carry on and record what they skipped as a [`ParseFinding`] in a
//! [`Findings`] list. This version is facts-only for the types that do not
//! yet carry a serializer, a recorded exception to the workspace round-trip
//! rule. What can be written, and what each structure still lacks, is in
//! [`pages::editions`].
//!
//! # Reference pages
//!
//! - [`pages::examples`]: broadcast-bitstream examples
//! - [`pages::facts_only`]: The facts-only exception
//! - [`pages::modules`]: what each module holds
//! - [`pages::editions`]: what is read and written of each standard, and what is missing
//!
//! # Quickstart
//!
//! Split an Annex B access unit, read its sequence parameter set, and repack
//! it as the 4-byte length-prefixed form an MP4 sample uses (the SPS and PPS
//! are the first two NAL units of `fixtures/candidates/h264.annexb`):
//!
//! ```
//! use broadcast_bitstream::rfc6381::rfc6381_avc1;
//! use broadcast_bitstream::{
//!     AvcNalUnitType, NalCodec, access_unit_is_keyframe, annexb_to_length_prefixed,
//!     decode_avc_sps, iter_annexb_nals, length_prefixed_to_annexb, nal_unit_type,
//! };
//!
//! let annexb = [
//!     0x00, 0x00, 0x00, 0x01, 0x67, 0x4D, 0x40, 0x0D, 0xEC, 0xA0, 0xA0, 0xFD, 0x80, 0x88,
//!     0x00, 0x00, 0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x01, 0x90, 0x78, 0xA1, 0x4C, 0xB0,
//!     0x00, 0x00, 0x00, 0x01, 0x68, 0xEB, 0xE3, 0xCB, 0x20,
//!     0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x00,
//! ];
//!
//! let kinds: Vec<AvcNalUnitType> = iter_annexb_nals(&annexb)
//!     .filter_map(|nal| nal_unit_type(NalCodec::Avc, nal))
//!     .map(AvcNalUnitType::from_u8)
//!     .collect();
//! assert_eq!(
//!     kinds,
//!     [AvcNalUnitType::Sps, AvcNalUnitType::Pps, AvcNalUnitType::CodedSliceIdr]
//! );
//! assert!(access_unit_is_keyframe(NalCodec::Avc, &annexb, false));
//!
//! let sps = iter_annexb_nals(&annexb).next().expect("an SPS");
//! let info = decode_avc_sps(sps)?;
//! println!("{}x{}", info.width(), info.height());
//! let codecs = rfc6381_avc1(info.profile_idc(), info.constraint_flags(), info.level_idc());
//! assert_eq!(codecs, "avc1.4D400D");
//!
//! let sample = annexb_to_length_prefixed(&annexb);
//! assert_eq!(&sample[..4], &[0, 0, 0, 24]);
//! let back = length_prefixed_to_annexb(&sample)?;
//! assert_eq!(iter_annexb_nals(&back).count(), 3);
//! # Ok::<(), broadcast_bitstream::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Split an Annex B stream into NAL units and classify them:
//!   [`iter_annexb_nals`], [`nal_unit_type`], [`AvcNalUnitType`],
//!   `examples/split_annexb.rs`.
//! - Classify H.265 NAL units: [`nal_unit_type`], [`HevcNalUnitType`],
//!   `examples/decode_hevc_sps.rs`.
//! - Convert Annex B to length-prefixed and back:
//!   [`annexb_to_length_prefixed`], [`length_prefixed_to_annexb`],
//!   [`iter_length_prefixed_nals`], `examples/annexb_to_avcc.rs`.
//! - Split a byte stream into access units incrementally:
//!   [`AccessUnitSplitter`], `examples/print_capture_slices.rs`.
//! - Split a whole buffer into access units at once:
//!   [`split_access_units`]; no example yet.
//! - Tell whether an access unit is a key frame or random-access point:
//!   [`access_unit_is_keyframe`], [`access_unit_is_rap`],
//!   [`rap_kind_of_access_unit`]; the Quickstart above.
//! - Decode an H.264 SPS (profile, level, size, chroma, bit depth):
//!   [`decode_avc_sps`], [`AvcSpsInfo`], `examples/decode_capture_sps.rs`.
//! - Decode an H.265 SPS: [`decode_hevc_sps`], [`HevcSpsInfo`],
//!   `examples/decode_hevc_sps.rs`.
//! - Decode an H.266 SPS: [`decode_vvc_sps`], [`VvcSpsInfo`]; no example
//!   yet.
//! - Read display facts (sample aspect ratio, cropping, colour):
//!   [`decode_avc_display_facts`], [`decode_hevc_display_facts`],
//!   [`SpsDisplayFacts`], [`facts`]; no example yet.
//! - Read an H.264 slice header (slice type, frame or field):
//!   [`AvcParamSets`], [`AvcParamSets::parse_slice`],
//!   `examples/print_capture_slices.rs`.
//! - Pair the coded fields of one access unit: [`AvcFieldInfo`],
//!   [`parse_avc_slice_header`]; no example yet.
//! - Read interlace facts (`pic_struct`, scan type): [`avc_facts`],
//!   [`hevc_facts`], [`PictureFacts`]; no example yet.
//! - Cut a low-overhead AV1 stream into OBUs: [`LowOverheadObus`] (the one
//!   walk behind [`walk_low_overhead`], [`metadata_obus`] and
//!   [`sequence_colour_config`]); no example yet.
//! - Read the clock timestamps of a time code or picture timing SEI:
//!   [`timecode`] (`TimeCodeSei::parse`, `time_codes_from_hevc_sei_nal`,
//!   `parse_avc_picture_timing`, `picture_timing_from_avc_sei_nal`); no example
//!   yet.
//! - Read HDR10+ dynamic metadata from an HEVC SEI:
//!   [`Hdr10PlusMetadata::from_hevc_sei_nal`]; no example yet.
//! - Read HDR10 static metadata (mastering display, content light level):
//!   [`HdrStaticMetadata::absorb_hevc_sei_nal`] (`hevc` + `isobmff`); no
//!   example yet.
//! - Extract ATSC A/53 captions from SEI: [`caption_cc_data`]; no example yet.
//! - Read AFD and bar data: [`afd_from_t35_payload`],
//!   [`bar_data_from_t35_payload`], [`user_data`]; no example yet.
//! - Build an H.264 RFC 6381 codec string: [`rfc6381::rfc6381_avc1`],
//!   `examples/decode_capture_sps.rs`.
//! - Build an H.265 RFC 6381 codec string: [`rfc6381::rfc6381_hvc1`],
//!   `examples/decode_hevc_sps.rs`.
//! - Build an AAC RFC 6381 codec string: [`AudioSpecificConfig::rfc6381`],
//!   `examples/aac_config.rs`.
//! - Build an `mp4a` codec string from an object type alone:
//!   [`rfc6381::rfc6381_mp4a`]; no example yet.
//! - Parse and round-trip an AAC `AudioSpecificConfig`:
//!   [`AudioSpecificConfig`], [`HeAacSignaling`], `examples/aac_config.rs`.
//! - Walk ADTS frame headers: [`parse_adts_header`], [`adts_header_len`],
//!   `examples/print_adts_headers.rs`.
//! - Derive the ADTS header a configuration implies:
//!   [`AudioSpecificConfig::to_adts_header`], `examples/aac_config.rs`.
//! - Build an ADTS header from its fields: [`build_adts_header`]; no example
//!   yet.
//! - Split ADTS or AC-3 frames with the shared sync walk:
//!   [`split_frames_with_tail`], [`FrameSync`], `examples/split_audio_frames.rs`.
//! - Split AC-3 or E-AC-3 syncframes: [`split_ac3_syncframes`],
//!   [`split_eac3_syncframes`], [`Ec3SyncframeInfo`]; no example yet.
//! - Split DTS core frames: [`split_dts_core_frames`], [`DtsCoreFrameInfo`];
//!   no example yet.
//! - Read MPEG-1/2 audio (MP1/MP2/MP3) frame headers:
//!   [`MpegAudioFrameHeader`], `examples/print_mpeg_audio_headers.rs`.
//! - Find the MPEG-H `mpegh3daConfig()` in an MHAS stream:
//!   [`find_mpegh3da_config`], [`walk_mhas_packets`]; no example yet.
//! - Read an MPEG-2 video sequence header: [`Mpeg2SeqHeader`],
//!   [`SequenceHeaderGeometry`]; no example yet.
//! - Build an `avcC` from SPS and PPS (`isobmff`):
//!   [`avc_config_from_sps_pps`]; no example yet.
//! - Read Exp-Golomb fields or strip emulation prevention:
//!   [`bitreader::BitReader`], [`rbsp::unescape`]; no example yet.
//!
//! # Modules
//!
//! Bit-level reading: [`bitreader`] (RBSP reader with `ue(v)`/`se(v)`),
//! [`rbsp`] (emulation-prevention bytes).
//!
//! NAL streams: [`annexb`] (Annex B and length-prefixed iteration and
//! conversion), [`nal`] (NAL unit types, key-frame and random-access
//! classification, the SEI walk, A/53 captions), [`au`] (access-unit
//! splitting).
//!
//! Video parameter sets and pictures: [`sps`] (H.264/H.265/H.266 SPS and VUI
//! timing), [`facts`] (aspect ratio, cropping, colour and AFD codes),
//! [`slice_header`] (H.264 slice headers, `h264`), [`hevc_slice_header`]
//! (H.265 slice segment headers, `hevc`), [`interlace`] (scan mode and
//! per-picture field facts), [`user_data`] (AFD and bar data),
//! [`timecode`] (the clock timestamps of the H.265 time code and H.264 picture
//! timing SEI messages), [`mpeg2`] and [`h262`] (MPEG-2 video sequence header
//! and extensions, `mpeg2`).
//!
//! HDR: [`hdr10plus`] (SMPTE ST 2094-40 model, parser and serializer,
//! `hevc`), [`hdr`] (HDR10 static metadata and its SEI and box glue, `hevc` +
//! `isobmff`).
//!
//! Audio: [`aac_asc`] (`AudioSpecificConfig` and ADTS, `aac`),
//! [`ac3_syncframe`] (AC-3/E-AC-3 syncframes, `ac3`), [`ac4_syncframe`]
//! (AC-4 sync frames, `ac4`), [`ac4_toc`] and [`ac4_dsi`] (the AC-4 table of
//! contents, read and written, and its DSI, `ac4`), [`dts_core`] (DTS core frames, `dts`), [`mhas`]
//! (MPEG-H Audio Stream packets, `mpegh`), [`mpeg_audio`] (MPEG-1/2/2.5
//! audio frame headers, `mpeg-audio`), [`frame`] (the shared audio sync
//! walk).
//!
//! Codec signalling: [`rfc6381`] (codec strings), [`nalu_ext`] and
//! [`codec_config_ext`] (decoding and building ISOBMFF configuration
//! records, `isobmff`).
//!
//! Diagnostics: [`findings`] (what a tolerant parser skipped).
//!
//! # Feature flags
//!
//! - `std` (default): forwards `std` to the dependencies; the crate is
//!   `no_std` + `alloc` either way.
//! - `h264`, `hevc`, `vvc` (default): the per-codec NAL types, SPS decoders,
//!   slice headers and HDR code.
//! - `av1` (default): OBU headers, OBU walkers, sequence and frame header
//!   facts.
//! - `aac`, `ac3`, `ac4`, `dts`, `mpegh`, `mpeg-audio` (default): the audio
//!   parsers.
//! - `mpeg2` (default): the MPEG-2 video sequence header and extensions.
//! - `serde`: `Serialize` derives on the spec and field types.
//! - `isobmff`: the configuration-record glue over the `isobmff` box types
//!   and the HDR10 static metadata (implies `h264`).
//!
//! # Spec citations
//!
//! ITU-T H.264 (Annex B byte stream, §7.3/§7.4 NAL, SPS, PPS, slice header,
//! Annex D SEI, Annex E VUI); ITU-T H.265 (the same clauses for HEVC); ITU-T
//! H.266 §7.3.2.4 (VVC SPS); ITU-T H.262 / ISO/IEC 13818-2 (MPEG-2 video
//! sequence header and extensions); ISO/IEC 14496-3 §1.6.2.1
//! (`AudioSpecificConfig`); ISO/IEC 13818-7 (ADTS); ETSI TS 102 366 (AC-3, E-AC-3); ETSI TS 103
//! 190-1 V1.4.1 Annex G (AC-4 sync frames); ETSI TS 102 114 (DTS core); ISO/IEC
//! 23008-3 Clause 14 (MHAS); ISO/IEC 11172-3 and 13818-3 (MPEG audio);
//! SMPTE ST 2094-40 (HDR10+); ATSC A/53 Part 4 (caption SEI); RFC 6381
//! (codec strings); ISO/IEC 14496-15:2017 (configuration records). Each
//! module names its own clauses.
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(feature = "aac")]
pub mod aac_asc;
#[cfg(feature = "ac3")]
pub mod ac3_levels;
#[cfg(feature = "ac3")]
pub mod ac3_syncframe;
#[cfg(feature = "ac4")]
pub mod ac4_dsi;
#[cfg(feature = "ac4")]
pub mod ac4_syncframe;
#[cfg(feature = "ac4")]
pub mod ac4_toc;
pub mod annexb;
pub mod au;
#[cfg(feature = "av1")]
pub mod av1;
#[cfg(feature = "h264")]
pub mod avc_params;
#[cfg(any(feature = "av1", feature = "vp9"))]
mod bit_fields;
pub mod bitreader;
#[cfg(feature = "isobmff")]
pub mod codec_config_ext;
#[cfg(any(feature = "ac3", feature = "ac4"))]
mod crc;
#[cfg(feature = "dts")]
pub mod dts_core;
#[cfg(feature = "dts")]
pub mod dts_hd;
mod error;
pub mod facts;
pub mod findings;
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "ac4",
    feature = "dts",
    feature = "mpeg-audio"
))]
pub mod frame;
#[cfg(feature = "mpeg2")]
pub mod h262;
#[cfg(all(feature = "hevc", feature = "isobmff"))]
pub mod hdr;
#[cfg(feature = "hevc")]
pub mod hdr10plus;
#[cfg(feature = "hevc")]
pub mod hevc_params;
#[cfg(feature = "hevc")]
pub mod hevc_slice_header;
#[cfg(any(feature = "h264", feature = "hevc"))]
pub mod hrd;
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
mod id_table;
#[cfg(any(feature = "h264", feature = "hevc"))]
pub mod interlace;
#[cfg(feature = "mpegh")]
pub mod mhas;
#[cfg(feature = "mpeg2")]
pub mod mpeg2;
#[cfg(feature = "mpeg-audio")]
pub mod mpeg_audio;
pub mod nal;
#[cfg(feature = "isobmff")]
pub mod nalu_ext;
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
mod ps_writer;
pub mod rbsp;
pub mod rfc6381;
#[cfg(feature = "h264")]
pub mod slice_header;
pub mod sps;
#[cfg(any(feature = "h264", feature = "hevc"))]
pub mod timecode;
pub mod user_data;
#[cfg(feature = "vp9")]
pub mod vp9;
#[cfg(any(feature = "h264", feature = "hevc"))]
mod vui;
#[cfg(feature = "vvc")]
pub mod vvc;

#[cfg(feature = "aac")]
pub use aac_asc::{
    AAC_CHANNEL_COUNT_UNKNOWN, ADTS_BLOCK_POSITION_SIZE, ADTS_CRC_SIZE, ADTS_HEADER_SIZE,
    AdtsHeader, AudioObjectType, AudioSpecificConfig, ChannelConfiguration, HeAacProfile,
    HeAacSignaling, SamplingFrequencyIndex, aac_channel_count, adts_header_len, build_adts_header,
    parse_adts_header,
};
#[cfg(feature = "ac3")]
pub use ac3_syncframe::AC3_SYNCWORD_WIRE_BYTES;
#[cfg(all(feature = "ac3", feature = "isobmff"))]
pub use ac3_syncframe::ec3_specific_box_from_syncframes;
#[cfg(feature = "ac3")]
pub use ac3_syncframe::{
    AC3_SAMPLES_PER_SYNCFRAME, AC3_SYNCWORD, Ac3SyncframeInfo, Ec3SplitFrame, Ec3SyncframeInfo,
    SAMPLES_PER_AUDIO_BLOCK, ac3_crc16, split_ac3_syncframe_ranges, split_ac3_syncframes,
    split_ac3_syncframes_resyncing, split_eac3_syncframe_ranges, split_eac3_syncframes,
};
pub use annexb::{
    AnnexBNalIter, NAL_LENGTH_SIZE, NAL_LENGTH_SIZE_MINUS_ONE, ParameterSets,
    VALID_NAL_LENGTH_SIZES, annexb_to_length_prefixed, iter_annexb_nals, iter_length_prefixed_nals,
    iter_length_prefixed_nals_with, length_prefixed_to_annexb, normalise_nal_length_size,
    parameter_sets,
};
pub use au::{AccessUnitSplitter, split_access_units};
#[cfg(feature = "av1")]
pub use av1::{
    Av1Limits, ColorConfig, DecoderModelInfo, DecoderState, FrameHeader, FrameSize, FrameTracker,
    FrameType, LowOverheadObus, MetadataType, Obu, ObuExtension, ObuHeader, ObuType,
    OperatingPoint, RefSlot, SequenceHeader, TemporalUnitFacts, TileGroupLayout, TileInfo,
    TileSpan, TimingInfo, classify_temporal_units, metadata_obus, read_leb128,
    sequence_colour_config, walk_annex_b, walk_low_overhead, write_leb128,
};
#[cfg(all(feature = "aac", feature = "isobmff"))]
pub use codec_config_ext::EsdsBoxCodecInfo;
#[cfg(feature = "isobmff")]
pub use codec_config_ext::avc_config_from_sps_pps;
#[cfg(feature = "dts")]
pub use dts_core::{DTS_CORE_SYNC_WORD, DtsCoreFrame, DtsCoreFrameInfo, split_dts_core_frames};
pub use error::{Error, Result};
pub use findings::{Findings, ParseFinding};
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "ac4",
    feature = "dts",
    feature = "mpeg-audio"
))]
pub use frame::{FrameScan, FrameSplit, FrameSync, SyncParse, find_sync, split_frames_with_tail};
#[cfg(feature = "mpeg2")]
pub use h262::{SequenceDisplayExtension, SequenceHeaderGeometry};
#[cfg(all(feature = "hevc", feature = "isobmff"))]
pub use hdr::HdrStaticMetadata;
#[cfg(feature = "hevc")]
pub use hdr10plus::{
    AdditionalWindow, BezierToneMapping, ColorVolumeTransform, DistributionPoint,
    Hdr10PlusMetadata, OverlapProcessOption, PeakLuminanceTable, WindowRegion, WindowRegionBuilder,
};
#[cfg(feature = "hevc")]
pub use hevc_slice_header::{
    HevcParamSets, HevcSliceHeaderLen, HevcSlicePps, decode_hevc_slice_pps, hevc_slice_header_len,
};
#[cfg(feature = "h264")]
pub use interlace::avc_facts;
#[cfg(feature = "hevc")]
pub use interlace::hevc_facts;
#[cfg(any(feature = "h264", feature = "hevc"))]
pub use interlace::{PicStruct, PictureFacts, SourceScanType, VideoScan};
#[cfg(feature = "mpegh")]
pub use mhas::{MhasPacket, find_mpegh3da_config, walk_mhas_packets};
#[cfg(feature = "mpeg-audio")]
pub use mpeg_audio::{
    LameTag, MPEG_AUDIO_SYNCWORD, MpegAudioFrameHeader, MpegAudioLayer, MpegAudioVersion,
    parse_lame_tag,
};
#[cfg(feature = "mpeg2")]
pub use mpeg2::{Mpeg2SeqHeader, SEQUENCE_HEADER_CODE};
#[cfg(feature = "h264")]
pub use nal::AvcNalUnitType;
#[cfg(feature = "hevc")]
pub use nal::HevcNalUnitType;
pub use nal::{
    AvcPictureParameterSet, AvcRecoveryPoint, AvcSequenceParameterSet, NalCodec, RapKind,
    access_unit_is_idr, access_unit_is_keyframe, access_unit_is_rap,
    avc_access_unit_parameter_sets, caption_cc_data, is_idr_nal, is_keyframe_nal,
    is_leading_picture, nal_unit_type, rap_kind_of_access_unit, recovery_point_sei,
};
#[cfg(feature = "h264")]
pub use nal::{avc_pps_ids, avc_slice_pps_id, avc_sps_id};
#[cfg(feature = "hevc")]
pub use nal::{hevc_pps_id, hevc_pps_ids, hevc_slice_pps_id, hevc_sps_id, hevc_vps_id};
#[cfg(feature = "h264")]
pub use slice_header::{
    AvcFieldInfo, AvcParamSets, AvcPicture, AvcSliceHeader, AvcSliceHeaderLen, AvcSlicePps,
    avc_slice_header_len, decode_avc_slice_pps, parse_avc_slice_header,
};
#[cfg(any(feature = "h264", feature = "hevc"))]
pub use sps::SpsDisplayFacts;
#[cfg(feature = "h264")]
pub use sps::{
    AvcPicTimingLayout, AvcReorderDepth, AvcSliceSps, AvcSpsInfo, AvcVuiTiming,
    decode_avc_display_facts, decode_avc_reorder_depth, decode_avc_slice_sps, decode_avc_sps,
    decode_avc_vui_timing, is_high_profile,
};
#[cfg(feature = "hevc")]
pub use sps::{
    HevcInterlaceSps, HevcReorderDepth, HevcSliceSps, HevcSpsInfo, HevcVpsTiming, HevcVuiTiming,
    decode_hevc_display_facts, decode_hevc_reorder_depth, decode_hevc_slice_sps, decode_hevc_sps,
    decode_hevc_vps_timing, decode_hevc_vui_timing, decode_ptl,
};
#[cfg(feature = "vvc")]
pub use sps::{VvcSpsInfo, decode_vvc_sps};
pub use user_data::{AfdSignal, PictureUserData, afd_from_t35_payload, bar_data_from_t35_payload};

#[cfg(doc)]
/// Reference pages of this crate, the same files as `docs/` in the repository.
pub mod pages {
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/EXAMPLES.md")]
    pub mod examples {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/FACTS-ONLY.md")]
    pub mod facts_only {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/MODULES.md")]
    pub mod modules {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/STANDARDS.md")]
    pub mod editions {}
}
