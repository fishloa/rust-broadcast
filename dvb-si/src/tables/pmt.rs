//! Program Map Table — MPEG-2 ISO/IEC 13818-1 (H.222.0 08/2023) §2.4.4.9.
//!
//! PMT describes the elementary streams that make up one programme.
//! Carried on a per-programme PID signalled by the PAT, with table_id 0x02.
//! Descriptor parsing is out of scope for this commit — raw bytes only.

use crate::descriptors::DescriptorLoop;
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};
use mpeg_ts::pid::Pid;

/// PMT table_id (ISO/IEC 13818-1 Table 2-30).
pub const TABLE_ID: u8 = 0x02;
// PMT PIDs are programme-specific and signalled via PAT — there is no
// well-known PID to name here. A `PID` constant used to sit here as
// `0x0000`, but that value equals the real PAT PID, so any caller filtering
// on it would silently pick up PAT traffic instead (r02-W15). Removed
// rather than fixed to a different placeholder: PMT and DSM-CC PIDs are
// simply not signalled by a fixed constant.

const MIN_HEADER_LEN: usize = 3;
const EXTENSION_HEADER_LEN: usize = 5;
const PCR_PID_LEN: usize = 2;
const PROG_INFO_LEN_BYTES: usize = 2;
use super::CRC_LEN;

/// Width of the `reserved` above a PID.
pub const PMT_RESERVED_PID_BITS: u32 = 3;
/// Width of the `reserved` above a 12-bit length.
pub const PMT_RESERVED_LENGTH_BITS: u32 = 4;
/// Largest `program_info_length` / `ES_info_length`: ITU-T H.222.0 §2.4.4.9
/// requires the first two bits of each 12-bit field to be `'00'`, so the
/// descriptor loop is at most 1023 bytes. Parsing stays best effort.
pub const MAX_DESCRIPTOR_LOOP_LEN: usize = 0x3FF;
const MIN_SECTION_LEN: usize =
    MIN_HEADER_LEN + EXTENSION_HEADER_LEN + PCR_PID_LEN + PROG_INFO_LEN_BYTES + CRC_LEN;
const STREAM_HEADER_LEN: usize = 5;

/// Byte offsets in the PMT section header.
const PROGRAM_NUMBER_OFFSET: usize = 3;
const PCR_PID_OFFSET: usize = 8;
const PROGRAM_INFO_LEN_OFFSET: usize = 10;

fn check_descriptor_loop_len(len: usize, what: &'static str) -> Result<()> {
    if len > MAX_DESCRIPTOR_LOOP_LEN {
        return Err(broadcast_core::error::LimitExceeded::new(
            what,
            MAX_DESCRIPTOR_LOOP_LEN as u64,
            len as u64,
        )
        .into());
    }
    Ok(())
}

/// Byte offsets inside one stream header.
const ELEMENTARY_PID_HI_OFFSET: usize = 2;
const ES_INFO_LEN_OFFSET: usize = 3;

/// Stream type coding — Rec. ITU-T H.222.0 (06/2021) Table 2-34.
///
/// Identifies the elementary-stream type carried in the associated PID.
/// Values `0x80`–`0xFF` are user private; only well-established entries
/// cited to their own specs are named — the rest fall through to
/// [`UserPrivate`](Self::UserPrivate).
///
/// # Examples
/// ```
/// use dvb_si::tables::pmt::StreamType;
///
/// assert_eq!(StreamType::from_u8(0x02).name(), "MPEG-2 Video");
/// assert_eq!(StreamType::from_u8(0x1B).to_u8(), 0x1B); // H.264, lossless round-trip
/// ```
/// A parsed `PmtStream.stream_type` is already a `StreamType` — match on it directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum StreamType {
    /// 0x00 — ITU-T | ISO/IEC Reserved.
    Reserved,
    /// 0x01 — ISO/IEC 11172-2 Video (MPEG-1 video).
    Mpeg1Video,
    /// 0x02 — Rec. ITU-T H.262 | ISO/IEC 13818-2 Video (MPEG-2 video).
    Mpeg2Video,
    /// 0x03 — ISO/IEC 11172-3 Audio (MPEG-1 audio).
    Mpeg1Audio,
    /// 0x04 — ISO/IEC 13818-3 Audio (MPEG-2 audio).
    Mpeg2Audio,
    /// 0x05 — Rec. ITU-T H.222.0 | ISO/IEC 13818-1 private_sections.
    PrivateSections,
    /// 0x06 — Rec. ITU-T H.222.0 | ISO/IEC 13818-1 PES packets containing private data.
    PesPrivateData,
    /// 0x07 — ISO/IEC 13522 MHEG.
    Mheg,
    /// 0x08 — Rec. ITU-T H.222.0 | ISO/IEC 13818-1 Annex A DSM-CC.
    DsmCc,
    /// 0x09 — Rec. ITU-T H.222.1.
    H222_1,
    /// 0x0A — ISO/IEC 13818-6 type A.
    Iso13818_6TypeA,
    /// 0x0B — ISO/IEC 13818-6 type B.
    Iso13818_6TypeB,
    /// 0x0C — ISO/IEC 13818-6 type C.
    Iso13818_6TypeC,
    /// 0x0D — ISO/IEC 13818-6 type D.
    Iso13818_6TypeD,
    /// 0x0E — Rec. ITU-T H.222.0 | ISO/IEC 13818-1 auxiliary.
    Auxiliary,
    /// 0x0F — ISO/IEC 13818-7 Audio with ADTS transport syntax (AAC).
    AacAdts,
    /// 0x10 — ISO/IEC 14496-2 Visual (MPEG-4 video).
    Mpeg4Video,
    /// 0x11 — ISO/IEC 14496-3 Audio with LATM transport syntax (AAC LATM).
    AacLatm,
    /// 0x12 — ISO/IEC 14496-1 SL-packetized / FlexMux stream in PES.
    SlFlexMuxPes,
    /// 0x13 — ISO/IEC 14496-1 SL-packetized / FlexMux stream in sections.
    SlFlexMuxSections,
    /// 0x14 — ISO/IEC 13818-6 Synchronized Download Protocol.
    SyncDownload,
    /// 0x15 — Metadata carried in PES packets.
    MetadataPes,
    /// 0x16 — Metadata carried in metadata_sections.
    MetadataSections,
    /// 0x17 — Metadata carried in ISO/IEC 13818-6 Data Carousel.
    MetadataDataCarousel,
    /// 0x18 — Metadata carried in ISO/IEC 13818-6 Object Carousel.
    MetadataObjectCarousel,
    /// 0x19 — Metadata carried in ISO/IEC 13818-6 Synchronized Download Protocol.
    MetadataSyncDownload,
    /// 0x1A — IPMP stream (ISO/IEC 13818-11, MPEG-2 IPMP).
    Ipmp,
    /// 0x1B — AVC video stream (Rec. ITU-T H.264 | ISO/IEC 14496-10).
    H264,
    /// 0x1C — ISO/IEC 14496-3 Audio without additional transport syntax (DST, ALS, SLS).
    Iso14496_3Audio,
    /// 0x1D — ISO/IEC 14496-17 Text.
    Iso14496_17Text,
    /// 0x1E — Auxiliary video stream (ISO/IEC 23002-3).
    AuxiliaryVideo,
    /// 0x1F — SVC video sub-bitstream of an AVC video stream (H.264 Annex G).
    Svc,
    /// 0x20 — MVC video sub-bitstream of an AVC video stream (H.264 Annex H).
    Mvc,
    /// 0x21 — JPEG 2000 video (Rec. ITU-T T.800 | ISO/IEC 15444-1).
    Jpeg2000,
    /// 0x22 — Additional view H.262 | ISO/IEC 13818-2 video for service-compatible stereoscopic 3D.
    AdditionalViewH262,
    /// 0x23 — Additional view H.264 | ISO/IEC 14496-10 video for service-compatible stereoscopic 3D.
    AdditionalViewH264,
    /// 0x24 — Rec. ITU-T H.265 | ISO/IEC 23008-2 video (HEVC) or HEVC temporal sub-bitstream.
    Hevc,
    /// 0x25 — HEVC temporal video subset (H.265 Annex A profiles).
    HevcTemporalSubset,
    /// 0x26 — MVCD video sub-bitstream of an AVC video stream (H.264 Annex I).
    Mvcd,
    /// 0x27 — Timeline and External Media Information (TEMI, H.222.0 Annex U).
    Temi,
    /// 0x28 — HEVC enhancement sub-partition incl. TemporalId 0 (H.265 Annex G).
    HevcAnnexG,
    /// 0x29 — HEVC temporal enhancement sub-partition (H.265 Annex G).
    HevcAnnexGTemporal,
    /// 0x2A — HEVC enhancement sub-partition incl. TemporalId 0 (H.265 Annex H).
    HevcAnnexH,
    /// 0x2B — HEVC temporal enhancement sub-partition (H.265 Annex H).
    HevcAnnexHTemporal,
    /// 0x2C — Green access units carried in MPEG-2 sections.
    GreenAccessUnits,
    /// 0x2D — ISO/IEC 23008-3 Audio with MHAS transport syntax — main stream.
    MhasAudioMain,
    /// 0x2E — ISO/IEC 23008-3 Audio with MHAS transport syntax — auxiliary stream.
    MhasAudioAux,
    /// 0x2F — Quality access units carried in sections.
    QualityAccessUnits,
    /// 0x30 — Media Orchestration Access Units carried in sections.
    MediaOrchestration,
    /// 0x31 — MCTS substream of an H.265 | ISO/IEC 23008-2 video stream.
    MctsHevc,
    /// 0x32 — JPEG XS video stream (ISO/IEC 21122-2 profiles).
    JpegXs,
    /// 0x33 — VVC video stream (Rec. ITU-T H.266 | ISO/IEC 23090-3) or VVC temporal sub-bitstream.
    Vvc,
    /// 0x34 — VVC temporal video subset (H.266 Annex A profiles).
    VvcTemporalSubset,
    /// 0x35 — EVC video stream or EVC temporal sub-bitstream (ISO/IEC 23094-1).
    Evc,
    /// Rec. ITU-T H.222.0 reserved range `0x36`..=`0x7E`.
    ReservedRange(u8),
    /// 0x7F — IPMP stream (H.222.0 Table 2-34).
    IpmpHigh,
    /// 0x80 — China DTV closed-caption data PES (GY/T 270-2013 clause 6.2, Table 3:
    /// `cc_data()` in a dedicated PES, stream_id 0xBD). Elsewhere (ATSC/DigiCipher)
    /// that value is a different vendor-specific type; the meaning here is Chinese-DTV only.
    ChinaClosedCaption,
    /// 0x81 — ATSC AC-3 audio (A/52).
    Ac3,
    /// 0x86 — SCTE-35 splice_info_section (ANSI/SCTE 35).
    Scte35,
    /// 0x87 — ATSC E-AC-3 / Dolby Digital Plus audio (A/52B).
    EAc3,
    /// 0xD2 — AVS2 video elementary stream (GY/T 420-2025 clause 7.2.1 Table 2, with an
    /// AVS2_video_descriptor, tag 0x40).
    Avs2Video,
    /// 0xD3 — AVS2 audio elementary stream (T/AI 109.7-2024 clause 8.2; AATF framing,
    /// PES stream_id private_stream_1).
    Avs2Audio,
    /// 0xD4 — AVS3 video elementary stream (T/AI 109.6; ETSI TS 101 154 V2.10.1
    /// §4.1.8.31 "Encoding": stream_id `0xFD`, stream_id_extension `0x41`).
    /// Not to be confused with `0x33` (VVC).
    Avs3Video,
    /// 0xD5 — AVS3-P3 (immersive audio) elementary stream (T/AI 109.7 clause
    /// 8.1.2; ETSI TS 101 154 V2.10.1 §4.1.8.35: stream_id `0xFD`,
    /// stream_id_extension `0b100_1111`).
    Avs3Audio,
    /// User private range `0x80`..=`0xFF` (except named entries).
    UserPrivate(u8),
}

impl StreamType {
    /// Decode from the wire byte. Every byte maps to a variant (lossless).
    #[must_use]
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x00 => Self::Reserved,
            0x01 => Self::Mpeg1Video,
            0x02 => Self::Mpeg2Video,
            0x03 => Self::Mpeg1Audio,
            0x04 => Self::Mpeg2Audio,
            0x05 => Self::PrivateSections,
            0x06 => Self::PesPrivateData,
            0x07 => Self::Mheg,
            0x08 => Self::DsmCc,
            0x09 => Self::H222_1,
            0x0A => Self::Iso13818_6TypeA,
            0x0B => Self::Iso13818_6TypeB,
            0x0C => Self::Iso13818_6TypeC,
            0x0D => Self::Iso13818_6TypeD,
            0x0E => Self::Auxiliary,
            0x0F => Self::AacAdts,
            0x10 => Self::Mpeg4Video,
            0x11 => Self::AacLatm,
            0x12 => Self::SlFlexMuxPes,
            0x13 => Self::SlFlexMuxSections,
            0x14 => Self::SyncDownload,
            0x15 => Self::MetadataPes,
            0x16 => Self::MetadataSections,
            0x17 => Self::MetadataDataCarousel,
            0x18 => Self::MetadataObjectCarousel,
            0x19 => Self::MetadataSyncDownload,
            0x1A => Self::Ipmp,
            0x1B => Self::H264,
            0x1C => Self::Iso14496_3Audio,
            0x1D => Self::Iso14496_17Text,
            0x1E => Self::AuxiliaryVideo,
            0x1F => Self::Svc,
            0x20 => Self::Mvc,
            0x21 => Self::Jpeg2000,
            0x22 => Self::AdditionalViewH262,
            0x23 => Self::AdditionalViewH264,
            0x24 => Self::Hevc,
            0x25 => Self::HevcTemporalSubset,
            0x26 => Self::Mvcd,
            0x27 => Self::Temi,
            0x28 => Self::HevcAnnexG,
            0x29 => Self::HevcAnnexGTemporal,
            0x2A => Self::HevcAnnexH,
            0x2B => Self::HevcAnnexHTemporal,
            0x2C => Self::GreenAccessUnits,
            0x2D => Self::MhasAudioMain,
            0x2E => Self::MhasAudioAux,
            0x2F => Self::QualityAccessUnits,
            0x30 => Self::MediaOrchestration,
            0x31 => Self::MctsHevc,
            0x32 => Self::JpegXs,
            0x33 => Self::Vvc,
            0x34 => Self::VvcTemporalSubset,
            0x35 => Self::Evc,
            0x36..=0x7E => Self::ReservedRange(v),
            0x7F => Self::IpmpHigh,
            0x80 => Self::ChinaClosedCaption,
            0x81 => Self::Ac3,
            0x86 => Self::Scte35,
            0x87 => Self::EAc3,
            0xD2 => Self::Avs2Video,
            0xD3 => Self::Avs2Audio,
            0xD4 => Self::Avs3Video,
            0xD5 => Self::Avs3Audio,
            _ => Self::UserPrivate(v),
        }
    }

    /// Encode to the wire byte. Inverse of `from_u8`.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Reserved => 0x00,
            Self::Mpeg1Video => 0x01,
            Self::Mpeg2Video => 0x02,
            Self::Mpeg1Audio => 0x03,
            Self::Mpeg2Audio => 0x04,
            Self::PrivateSections => 0x05,
            Self::PesPrivateData => 0x06,
            Self::Mheg => 0x07,
            Self::DsmCc => 0x08,
            Self::H222_1 => 0x09,
            Self::Iso13818_6TypeA => 0x0A,
            Self::Iso13818_6TypeB => 0x0B,
            Self::Iso13818_6TypeC => 0x0C,
            Self::Iso13818_6TypeD => 0x0D,
            Self::Auxiliary => 0x0E,
            Self::AacAdts => 0x0F,
            Self::Mpeg4Video => 0x10,
            Self::AacLatm => 0x11,
            Self::SlFlexMuxPes => 0x12,
            Self::SlFlexMuxSections => 0x13,
            Self::SyncDownload => 0x14,
            Self::MetadataPes => 0x15,
            Self::MetadataSections => 0x16,
            Self::MetadataDataCarousel => 0x17,
            Self::MetadataObjectCarousel => 0x18,
            Self::MetadataSyncDownload => 0x19,
            Self::Ipmp => 0x1A,
            Self::H264 => 0x1B,
            Self::Iso14496_3Audio => 0x1C,
            Self::Iso14496_17Text => 0x1D,
            Self::AuxiliaryVideo => 0x1E,
            Self::Svc => 0x1F,
            Self::Mvc => 0x20,
            Self::Jpeg2000 => 0x21,
            Self::AdditionalViewH262 => 0x22,
            Self::AdditionalViewH264 => 0x23,
            Self::Hevc => 0x24,
            Self::HevcTemporalSubset => 0x25,
            Self::Mvcd => 0x26,
            Self::Temi => 0x27,
            Self::HevcAnnexG => 0x28,
            Self::HevcAnnexGTemporal => 0x29,
            Self::HevcAnnexH => 0x2A,
            Self::HevcAnnexHTemporal => 0x2B,
            Self::GreenAccessUnits => 0x2C,
            Self::MhasAudioMain => 0x2D,
            Self::MhasAudioAux => 0x2E,
            Self::QualityAccessUnits => 0x2F,
            Self::MediaOrchestration => 0x30,
            Self::MctsHevc => 0x31,
            Self::JpegXs => 0x32,
            Self::Vvc => 0x33,
            Self::VvcTemporalSubset => 0x34,
            Self::Evc => 0x35,
            Self::ReservedRange(v) => v,
            Self::IpmpHigh => 0x7F,
            Self::ChinaClosedCaption => 0x80,
            Self::Ac3 => 0x81,
            Self::Scte35 => 0x86,
            Self::EAc3 => 0x87,
            Self::Avs2Video => 0xD2,
            Self::Avs2Audio => 0xD3,
            Self::Avs3Video => 0xD4,
            Self::Avs3Audio => 0xD5,
            Self::UserPrivate(v) => v,
        }
    }

    /// Returns `true` if this stream_type carries a video elementary stream.
    ///
    /// Covers the video-coded stream types defined in Rec. ITU-T H.222.0 |
    /// ISO/IEC 13818-1 Table 2-34 (2021 edition):
    ///
    /// | Variant | Value | Spec |
    /// |---------|-------|------|
    /// | `Mpeg1Video` | 0x01 | ISO/IEC 11172-2 |
    /// | `Mpeg2Video` | 0x02 | ITU-T H.262 / ISO/IEC 13818-2 |
    /// | `Mpeg4Video` | 0x10 | ISO/IEC 14496-2 |
    /// | `H264` | 0x1B | ITU-T H.264 / ISO/IEC 14496-10 |
    /// | `AuxiliaryVideo` | 0x1E | ISO/IEC 23002-3 |
    /// | `Svc` | 0x1F | H.264 Annex G |
    /// | `Mvc` | 0x20 | H.264 Annex H |
    /// | `Jpeg2000` | 0x21 | ITU-T T.800 / ISO/IEC 15444-1 |
    /// | `AdditionalViewH262` | 0x22 | H.262 stereoscopic 3D |
    /// | `AdditionalViewH264` | 0x23 | H.264 stereoscopic 3D |
    /// | `Hevc` | 0x24 | ITU-T H.265 / ISO/IEC 23008-2 |
    /// | `HevcTemporalSubset` | 0x25 | H.265 Annex A |
    /// | `Mvcd` | 0x26 | H.264 Annex I |
    /// | `HevcAnnexG` | 0x28 | H.265 Annex G |
    /// | `HevcAnnexGTemporal` | 0x29 | H.265 Annex G |
    /// | `HevcAnnexH` | 0x2A | H.265 Annex H |
    /// | `HevcAnnexHTemporal` | 0x2B | H.265 Annex H |
    /// | `MctsHevc` | 0x31 | H.265 / ISO/IEC 23008-2 |
    /// | `JpegXs` | 0x32 | ISO/IEC 21122-2 |
    /// | `Vvc` | 0x33 | ITU-T H.266 / ISO/IEC 23090-3 |
    /// | `VvcTemporalSubset` | 0x34 | H.266 Annex A |
    /// | `Evc` | 0x35 | ISO/IEC 23094-1 |
    /// | `Avs2Video` | 0xD2 | GY/T 420-2025 clause 7.2.1 |
    /// | `Avs3Video` | 0xD4 | T/AI 109.6 (TS 101 154 V2.10.1) |
    ///
    /// **Note on `PesPrivateData` (0x06):** this stream_type alone does *not*
    /// identify the payload — AC-3, H.264, DVB subtitle, teletext, and others
    /// all share 0x06 and are disambiguated by component/registration descriptors
    /// per ETSI TS 101 154. `is_video` returns `false` for `PesPrivateData`;
    /// callers must inspect the ES_info descriptor loop to resolve the actual
    /// content type.
    #[must_use]
    pub fn is_video(self) -> bool {
        matches!(
            self,
            Self::Mpeg1Video
                | Self::Mpeg2Video
                | Self::Mpeg4Video
                | Self::H264
                | Self::AuxiliaryVideo
                | Self::Svc
                | Self::Mvc
                | Self::Jpeg2000
                | Self::AdditionalViewH262
                | Self::AdditionalViewH264
                | Self::Hevc
                | Self::HevcTemporalSubset
                | Self::Mvcd
                | Self::HevcAnnexG
                | Self::HevcAnnexGTemporal
                | Self::HevcAnnexH
                | Self::HevcAnnexHTemporal
                | Self::MctsHevc
                | Self::JpegXs
                | Self::Vvc
                | Self::VvcTemporalSubset
                | Self::Evc
                | Self::Avs2Video
                | Self::Avs3Video
        )
    }

    /// Returns `true` if this stream_type carries an audio elementary stream.
    ///
    /// Covers the audio-coded stream types defined in Rec. ITU-T H.222.0 |
    /// ISO/IEC 13818-1 Table 2-34 (2021 edition):
    ///
    /// | Variant | Value | Spec |
    /// |---------|-------|------|
    /// | `Mpeg1Audio` | 0x03 | ISO/IEC 11172-3 |
    /// | `Mpeg2Audio` | 0x04 | ISO/IEC 13818-3 |
    /// | `AacAdts` | 0x0F | ISO/IEC 13818-7 (AAC in ADTS) |
    /// | `AacLatm` | 0x11 | ISO/IEC 14496-3 (AAC in LATM) |
    /// | `Iso14496_3Audio` | 0x1C | ISO/IEC 14496-3 (raw, no transport syntax) |
    /// | `MhasAudioMain` | 0x2D | ISO/IEC 23008-3 MHAS main |
    /// | `MhasAudioAux` | 0x2E | ISO/IEC 23008-3 MHAS auxiliary |
    /// | `Ac3` | 0x81 | ATSC A/52 (AC-3) |
    /// | `EAc3` | 0x87 | ATSC A/52B (E-AC-3 / Dolby Digital Plus) |
    /// | `Avs2Audio` | 0xD3 | T/AI 109.7 clause 8.2 |
    /// | `Avs3Audio` | 0xD5 | T/AI 109.7 clause 8.1.2 |
    ///
    /// **Note on `PesPrivateData` (0x06):** this stream_type alone does *not*
    /// identify the payload — AC-3 carried over DVB uses 0x06 with an
    /// AC-3/enhanced AC-3 descriptor per ETSI TS 101 154. `is_audio` returns
    /// `false` for `PesPrivateData`; callers must inspect the ES_info descriptor
    /// loop to resolve the actual content type.
    #[must_use]
    pub fn is_audio(self) -> bool {
        matches!(
            self,
            Self::Mpeg1Audio
                | Self::Mpeg2Audio
                | Self::AacAdts
                | Self::AacLatm
                | Self::Iso14496_3Audio
                | Self::MhasAudioMain
                | Self::MhasAudioAux
                | Self::Ac3
                | Self::EAc3
                | Self::Avs2Audio
                | Self::Avs3Audio
        )
    }

    /// Returns `true` if this stream_type unambiguously carries subtitle/text
    /// content.
    ///
    /// Only `Iso14496_17Text` (0x1D, ISO/IEC 14496-17 timed text) is
    /// unambiguously identified as subtitle/text by the stream_type byte alone.
    ///
    /// **Note on `PesPrivateData` (0x06):** DVB bitmap subtitles (ETSI EN 300 743)
    /// and DVB teletext (ETSI EN 300 472) both use stream_type 0x06 and are
    /// identified by subtitling / teletext descriptors in the ES_info loop per
    /// ETSI TS 101 154. `is_subtitle` returns `false` for `PesPrivateData`;
    /// callers must inspect the ES_info descriptor loop to resolve the actual
    /// content type.
    #[must_use]
    pub fn is_subtitle(self) -> bool {
        matches!(self, Self::Iso14496_17Text)
    }

    /// Returns `true` if this stream_type carries data, private sections,
    /// signalling, or metadata — i.e. neither video, audio, nor subtitle.
    ///
    /// This includes:
    ///
    /// | Variant | Value | Notes |
    /// |---------|-------|-------|
    /// | `Reserved` | 0x00 | ITU-T / ISO reserved |
    /// | `PrivateSections` | 0x05 | private_sections (H.222.0 §2.4.4.10) |
    /// | `PesPrivateData` | 0x06 | descriptor-dependent; see note below |
    /// | `Mheg` | 0x07 | MHEG interactive |
    /// | `DsmCc` | 0x08 | DSM-CC (H.222.0 Annex A) |
    /// | `H222_1` | 0x09 | H.222.1 |
    /// | `Iso13818_6TypeA`–`TypeD` | 0x0A–0x0D | ISO/IEC 13818-6 carousel/download |
    /// | `Auxiliary` | 0x0E | H.222.0 auxiliary |
    /// | `SlFlexMuxPes` | 0x12 | SL/FlexMux in PES |
    /// | `SlFlexMuxSections` | 0x13 | SL/FlexMux in sections |
    /// | `SyncDownload` | 0x14 | ISO/IEC 13818-6 Synchronized Download Protocol |
    /// | `MetadataPes`–`MetadataSyncDownload` | 0x15–0x19 | metadata streams |
    /// | `Ipmp` | 0x1A | IPMP (ISO/IEC 13818-11) |
    /// | `Temi` | 0x27 | Timeline and External Media Information |
    /// | `GreenAccessUnits` | 0x2C | green access units |
    /// | `QualityAccessUnits` | 0x2F | quality access units |
    /// | `MediaOrchestration` | 0x30 | Media Orchestration |
    /// | `ReservedRange(_)` | 0x36–0x7E | reserved, treated conservatively as data |
    /// | `IpmpHigh` | 0x7F | IPMP (H.222.0 Table 2-34) |
    /// | `Scte35` | 0x86 | SCTE-35 splice_info_section |
    /// | `UserPrivate(_)` | 0x80–0xFF | user private, treated conservatively as data |
    ///
    /// **Note on `PesPrivateData` (0x06):** this stream_type is shared by many
    /// DVB content types — AC-3 audio, E-AC-3, DVB subtitles, teletext, and
    /// others — all identified via descriptors per ETSI TS 101 154. This
    /// predicate conservatively classifies 0x06 as data/unknown. Callers that
    /// need to classify 0x06 streams must inspect the ES_info descriptor loop.
    #[must_use]
    pub fn is_data(self) -> bool {
        !self.is_video() && !self.is_audio() && !self.is_subtitle()
    }

    /// Human-readable spec display name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Reserved => "Reserved",
            Self::Mpeg1Video => "MPEG-1 Video",
            Self::Mpeg2Video => "MPEG-2 Video",
            Self::Mpeg1Audio => "MPEG-1 Audio",
            Self::Mpeg2Audio => "MPEG-2 Audio",
            Self::PrivateSections => "Private Sections",
            Self::PesPrivateData => "PES Private Data",
            Self::Mheg => "MHEG",
            Self::DsmCc => "DSM-CC",
            Self::H222_1 => "H.222.1",
            Self::Iso13818_6TypeA => "ISO/IEC 13818-6 Type A",
            Self::Iso13818_6TypeB => "ISO/IEC 13818-6 Type B",
            Self::Iso13818_6TypeC => "ISO/IEC 13818-6 Type C",
            Self::Iso13818_6TypeD => "ISO/IEC 13818-6 Type D",
            Self::Auxiliary => "Auxiliary",
            Self::AacAdts => "AAC ADTS",
            Self::Mpeg4Video => "MPEG-4 Video",
            Self::AacLatm => "AAC LATM",
            Self::SlFlexMuxPes => "SL/FlexMux in PES",
            Self::SlFlexMuxSections => "SL/FlexMux in Sections",
            Self::SyncDownload => "Sync Download Protocol",
            Self::MetadataPes => "Metadata in PES",
            Self::MetadataSections => "Metadata in Sections",
            Self::MetadataDataCarousel => "Metadata Data Carousel",
            Self::MetadataObjectCarousel => "Metadata Object Carousel",
            Self::MetadataSyncDownload => "Metadata Sync Download",
            Self::Ipmp => "IPMP",
            Self::H264 => "H.264/AVC",
            Self::Iso14496_3Audio => "ISO/IEC 14496-3 Audio",
            Self::Iso14496_17Text => "ISO/IEC 14496-17 Text",
            Self::AuxiliaryVideo => "Auxiliary Video",
            Self::Svc => "SVC",
            Self::Mvc => "MVC",
            Self::Jpeg2000 => "JPEG 2000",
            Self::AdditionalViewH262 => "Additional View H.262 (3D)",
            Self::AdditionalViewH264 => "Additional View H.264 (3D)",
            Self::Hevc => "HEVC/H.265",
            Self::HevcTemporalSubset => "HEVC Temporal Subset",
            Self::Mvcd => "MVCD (H.264 Annex I)",
            Self::Temi => "TEMI",
            Self::HevcAnnexG => "HEVC Annex G",
            Self::HevcAnnexGTemporal => "HEVC Annex G Temporal",
            Self::HevcAnnexH => "HEVC Annex H",
            Self::HevcAnnexHTemporal => "HEVC Annex H Temporal",
            Self::GreenAccessUnits => "Green Access Units",
            Self::MhasAudioMain => "MHAS Audio Main",
            Self::MhasAudioAux => "MHAS Audio Aux",
            Self::QualityAccessUnits => "Quality Access Units",
            Self::MediaOrchestration => "Media Orchestration",
            Self::MctsHevc => "MCTS HEVC",
            Self::JpegXs => "JPEG XS",
            Self::Vvc => "VVC/H.266",
            Self::VvcTemporalSubset => "VVC Temporal Subset",
            Self::Evc => "EVC",
            Self::ReservedRange(_) => "Reserved",
            Self::IpmpHigh => "IPMP (0x7F)",
            Self::ChinaClosedCaption => "China Closed Caption (GY/T 270)",
            Self::Ac3 => "AC-3",
            Self::Scte35 => "SCTE-35",
            Self::EAc3 => "E-AC-3",
            Self::Avs2Video => "AVS2 Video",
            Self::Avs2Audio => "AVS2 Audio",
            Self::Avs3Video => "AVS3 Video",
            Self::Avs3Audio => "AVS3-P3 Audio",
            Self::UserPrivate(_) => "User Private",
        }
    }
}
broadcast_core::impl_spec_display!(StreamType, ReservedRange, UserPrivate);

/// One elementary stream entry in the PMT's ES loop.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct PmtStream<'a> {
    /// MPEG-2 stream_type byte (ISO/IEC 13818-1 Table 2-34).
    pub stream_type: StreamType,
    /// 13-bit elementary stream PID.
    pub elementary_pid: Pid,
    /// Raw ES_info descriptor bytes; parsing lives in crate::descriptors.
    /// Elementary-stream descriptor loop. Serializes as the typed descriptor
    /// sequence; `.raw()` yields the wire bytes.
    pub es_info: DescriptorLoop<'a>,
    /// `reserved(3)` before `elementary_PID` (ISO/IEC 13818-1 §2.4.4.9,
    /// `111` in every edition); preserved from the wire.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_pid: ReservedOnes<PMT_RESERVED_PID_BITS>,
    /// `reserved(4)` before `ES_info_length` (`1111`); preserved from the wire.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_es_info_length: ReservedOnes<PMT_RESERVED_LENGTH_BITS>,
}

impl<'a> PmtStream<'a> {
    /// Construct an entry with the spec `reserved` fill (all ones).
    #[must_use]
    pub fn new(stream_type: StreamType, elementary_pid: Pid, es_info: DescriptorLoop<'a>) -> Self {
        Self {
            stream_type,
            elementary_pid,
            es_info,
            reserved_pid: ReservedOnes::FILL,
            reserved_es_info_length: ReservedOnes::FILL,
        }
    }
}

/// Program Map Table.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct PmtSection<'a> {
    /// Programme number from the table_id_extension field.
    pub program_number: u16,
    /// 5-bit version_number.
    pub version_number: u8,
    /// current_next_indicator bit.
    pub current_next_indicator: bool,
    /// section_number in the sub-table sequence (ISO/IEC 13818-1 §2.4.4.9;
    /// shall be 0x00 for conformant PMTs but preserved for round-trip fidelity).
    pub section_number: u8,
    /// last_section_number in the sub-table sequence (ISO/IEC 13818-1 §2.4.4.9;
    /// shall be 0x00 for conformant PMTs but preserved for round-trip fidelity).
    pub last_section_number: u8,
    /// 13-bit PCR PID.
    pub pcr_pid: Pid,
    /// Raw program_info descriptor bytes.
    /// Program-info descriptor loop. Serializes as the typed descriptor
    /// sequence; `.raw()` yields the wire bytes.
    pub program_info: DescriptorLoop<'a>,
    /// Elementary streams in wire order.
    pub streams: Vec<PmtStream<'a>>,
    /// Header bit fields: the literal `'0'` after `section_syntax_indicator`
    /// and the `reserved(2)` pairs (default [`SectionBits::psi`](super::SectionBits::psi)).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub bits: super::SectionBits,
    /// `reserved(3)` before `PCR_PID` (`111`); preserved from the wire.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_pcr_pid: ReservedOnes<PMT_RESERVED_PID_BITS>,
    /// `reserved(4)` before `program_info_length` (`1111`); preserved.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_program_info_length: ReservedOnes<PMT_RESERVED_LENGTH_BITS>,
}

impl<'a> PmtSection<'a> {
    /// Construct a `PmtSection` from its fields.
    ///
    /// This is the canonical constructor for external code. `PmtSection` is
    /// `#[non_exhaustive]` so struct literal syntax is not available outside
    /// the crate; use this function instead.
    #[must_use]
    pub fn new(
        program_number: u16,
        section: crate::tables::SectionVersion,
        pcr_pid: Pid,
        program_info: DescriptorLoop<'a>,
        streams: Vec<PmtStream<'a>>,
    ) -> Self {
        Self {
            program_number,
            version_number: section.version_number,
            current_next_indicator: section.current_next_indicator,
            section_number: section.section_number,
            last_section_number: section.last_section_number,
            pcr_pid,
            program_info,
            streams,
            bits: super::SectionBits::psi(),
            reserved_pcr_pid: ReservedOnes::FILL,
            reserved_program_info_length: ReservedOnes::FILL,
        }
    }
}

impl<'a> Parse<'a> for PmtSection<'a> {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let min_len =
            MIN_HEADER_LEN + EXTENSION_HEADER_LEN + PCR_PID_LEN + PROG_INFO_LEN_BYTES + CRC_LEN;
        need_in(bytes, min_len, "PmtSection")?;
        if bytes[0] != TABLE_ID {
            return Err(Error::UnexpectedTableId {
                table_id: bytes[0],
                what: "PmtSection",
                expected: &[TABLE_ID],
            });
        }

        let section_length = super::section_length_of(bytes);
        let total = super::check_section_length(
            bytes.len(),
            MIN_HEADER_LEN,
            section_length,
            MIN_SECTION_LEN,
        )?;

        let program_number = crate::wire::be_u16(bytes, PROGRAM_NUMBER_OFFSET, "pmt")?;
        let version_number = super::version_number_of(bytes[super::VERSION_FLAGS_OFFSET]);
        let current_next_indicator = super::current_next_of(bytes[super::VERSION_FLAGS_OFFSET]);
        let section_number = bytes[super::SECTION_NUMBER_OFFSET];
        let last_section_number = bytes[super::LAST_SECTION_NUMBER_OFFSET];

        let pcr_pid = super::pid_of(bytes[PCR_PID_OFFSET], bytes[PCR_PID_OFFSET + 1]);
        let program_info_length = super::desc_loop_len_of(
            bytes[PROGRAM_INFO_LEN_OFFSET],
            bytes[PROGRAM_INFO_LEN_OFFSET + 1],
        );

        let prog_info_start =
            MIN_HEADER_LEN + EXTENSION_HEADER_LEN + PCR_PID_LEN + PROG_INFO_LEN_BYTES;
        let prog_info_end = prog_info_start + program_info_length;
        let stream_loop_end = total - CRC_LEN;
        if prog_info_end > stream_loop_end {
            return Err(Error::SectionLengthOverflow {
                declared: program_info_length,
                available: stream_loop_end.saturating_sub(prog_info_start),
            });
        }
        let program_info = DescriptorLoop::new(&bytes[prog_info_start..prog_info_end]);

        let mut streams = Vec::new();
        let mut pos = prog_info_end;
        while pos + STREAM_HEADER_LEN <= stream_loop_end {
            let stream_type = StreamType::from_u8(bytes[pos]);
            let elementary_pid =
                super::pid_of(bytes[pos + 1], bytes[pos + ELEMENTARY_PID_HI_OFFSET]);
            let es_info_length = super::desc_loop_len_of(
                bytes[pos + ES_INFO_LEN_OFFSET],
                bytes[pos + ES_INFO_LEN_OFFSET + 1],
            );
            let es_start = pos + STREAM_HEADER_LEN;
            let es_end = es_start + es_info_length;
            if es_end > stream_loop_end {
                return Err(Error::SectionLengthOverflow {
                    declared: es_info_length,
                    available: stream_loop_end.saturating_sub(es_start),
                });
            }
            streams.push(PmtStream {
                stream_type,
                elementary_pid,
                es_info: DescriptorLoop::new(&bytes[es_start..es_end]),
                reserved_pid: ReservedOnes::from_bits(u64::from(super::pid_reserved_of(
                    bytes[pos + 1],
                ))),
                reserved_es_info_length: ReservedOnes::from_bits(u64::from(
                    super::len_reserved_of(bytes[pos + ES_INFO_LEN_OFFSET]),
                )),
            });
            pos = es_end;
        }

        if pos != stream_loop_end {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    stream_loop_end - pos,
                    0,
                    "PmtSection trailing stream bytes",
                ),
            ));
        }

        Ok(PmtSection {
            program_number,
            version_number,
            current_next_indicator,
            section_number,
            last_section_number,
            pcr_pid,
            program_info,
            streams,
            bits: super::SectionBits::parse(bytes[1], Some(bytes[super::VERSION_FLAGS_OFFSET])),
            reserved_pcr_pid: ReservedOnes::from_bits(u64::from(super::pid_reserved_of(
                bytes[PCR_PID_OFFSET],
            ))),
            reserved_program_info_length: ReservedOnes::from_bits(u64::from(
                super::len_reserved_of(bytes[PROGRAM_INFO_LEN_OFFSET]),
            )),
        })
    }
}

impl Serialize for PmtSection<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        let streams_bytes: usize = self
            .streams
            .iter()
            .map(|s| STREAM_HEADER_LEN + s.es_info.len())
            .sum();
        MIN_HEADER_LEN
            + EXTENSION_HEADER_LEN
            + PCR_PID_LEN
            + PROG_INFO_LEN_BYTES
            + self.program_info.len()
            + streams_bytes
            + CRC_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        check_descriptor_loop_len(
            self.program_info.len(),
            "PMT program_info descriptor loop",
        )?;
        for stream in &self.streams {
            check_descriptor_loop_len(stream.es_info.len(), "PMT ES_info descriptor loop")?;
        }
        super::check_psi_section_length(len - MIN_HEADER_LEN)?;
        need_out(buf, len, "PmtSection")?;

        buf[0] = TABLE_ID;
        buf[1] = self.bits.b1()?;
        super::write_section_length(buf, len - MIN_HEADER_LEN)?;
        buf[PROGRAM_NUMBER_OFFSET..super::VERSION_FLAGS_OFFSET]
            .copy_from_slice(&self.program_number.to_be_bytes());
        buf[super::VERSION_FLAGS_OFFSET] = self
            .bits
            .b5(self.version_number, self.current_next_indicator)?;
        buf[super::SECTION_NUMBER_OFFSET] = self.section_number;
        buf[super::LAST_SECTION_NUMBER_OFFSET] = self.last_section_number;
        super::write_pid_r(
            &mut buf[PCR_PID_OFFSET..PROGRAM_INFO_LEN_OFFSET],
            self.pcr_pid,
            self.reserved_pcr_pid.get() as u8,
        )?;
        let pil = broadcast_core::len::fit_bits(
            self.program_info.len() as u64,
            super::DESC_LOOP_LEN_BITS,
            "program_info_length",
        )?;
        super::write_desc_loop_len_r(
            &mut buf[PROGRAM_INFO_LEN_OFFSET..PROGRAM_INFO_LEN_OFFSET + PROG_INFO_LEN_BYTES],
            pil as usize,
            self.reserved_program_info_length.get() as u8,
        )?;

        let prog_info_start =
            MIN_HEADER_LEN + EXTENSION_HEADER_LEN + PCR_PID_LEN + PROG_INFO_LEN_BYTES;
        buf[prog_info_start..prog_info_start + self.program_info.len()]
            .copy_from_slice(self.program_info.raw());

        let mut pos = prog_info_start + self.program_info.len();
        for stream in &self.streams {
            buf[pos] = stream.stream_type.to_u8();
            super::write_pid_r(
                &mut buf[pos + 1..pos + ELEMENTARY_PID_HI_OFFSET + 1],
                stream.elementary_pid,
                stream.reserved_pid.get() as u8,
            )?;
            let esl = broadcast_core::len::fit_bits(
                stream.es_info.len() as u64,
                super::DESC_LOOP_LEN_BITS,
                "es_info_length",
            )?;
            super::write_desc_loop_len_r(
                &mut buf[pos + ES_INFO_LEN_OFFSET..pos + STREAM_HEADER_LEN],
                esl as usize,
                stream.reserved_es_info_length.get() as u8,
            )?;
            let es_start = pos + STREAM_HEADER_LEN;
            buf[es_start..es_start + stream.es_info.len()].copy_from_slice(stream.es_info.raw());
            pos = es_start + stream.es_info.len();
        }

        let crc_pos = len - CRC_LEN;
        broadcast_common::crc32_mpeg2::seal(buf, crc_pos)?;
        Ok(len)
    }
}
impl<'a> crate::traits::TableDef<'a> for PmtSection<'a> {
    const TABLE_ID_RANGES: &'static [(u8, u8)] = &[(TABLE_ID, TABLE_ID)];
    const NAME: &'static str = "PROGRAM_MAP";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{string::ToString, vec};

    /// Build a PMT section with given fields. Placeholder CRC.
    fn build_pmt(
        program_number: u16,
        version: u8,
        pcr_pid: u16,
        program_info: &[u8],
        streams: &[(u8, u16, Vec<u8>)],
    ) -> Vec<u8> {
        let streams_bytes: usize = streams
            .iter()
            .map(|(_, _, es)| STREAM_HEADER_LEN + es.len())
            .sum();
        let section_length: u16 = (EXTENSION_HEADER_LEN
            + PCR_PID_LEN
            + PROG_INFO_LEN_BYTES
            + program_info.len()
            + streams_bytes
            + CRC_LEN) as u16;
        let mut v = Vec::new();
        v.push(TABLE_ID);
        v.push(super::super::SECTION_B1_FLAGS_PSI | ((section_length >> 8) as u8 & 0x0F));
        v.push((section_length & 0xFF) as u8);
        v.extend_from_slice(&program_number.to_be_bytes());
        v.push(0xC0 | ((version & 0x1F) << 1) | 0x01);
        v.push(0);
        v.push(0);
        v.push(0xE0 | ((pcr_pid >> 8) as u8 & 0x1F));
        v.push((pcr_pid & 0xFF) as u8);
        v.push(0xF0 | ((program_info.len() >> 8) as u8 & 0x0F));
        v.push((program_info.len() & 0xFF) as u8);
        v.extend_from_slice(program_info);
        for (stype, pid, es) in streams {
            v.push(*stype);
            v.push(0xE0 | ((pid >> 8) as u8 & 0x1F));
            v.push((pid & 0xFF) as u8);
            v.push(0xF0 | ((es.len() >> 8) as u8 & 0x0F));
            v.push((es.len() & 0xFF) as u8);
            v.extend_from_slice(es);
        }
        v.extend_from_slice(&[0, 0, 0, 0]);
        v
    }

    #[test]
    fn parse_extracts_pcr_pid_and_program_info() {
        let bytes = build_pmt(42, 5, 0x0100, &[0xAA, 0xBB], &[]);
        let pmt = PmtSection::parse(&bytes).unwrap();
        assert_eq!(pmt.program_number, 42);
        assert_eq!(pmt.version_number, 5);
        assert!(pmt.current_next_indicator);
        assert_eq!(pmt.pcr_pid, Pid::from_const(0x0100));
        assert_eq!(pmt.program_info.raw(), &[0xAA, 0xBB]);
        assert_eq!(pmt.streams.len(), 0);
    }

    #[test]
    fn parse_elementary_streams_and_es_info_slices() {
        let bytes = build_pmt(
            1,
            0,
            0x101,
            &[],
            &[(0x02, 0x102, vec![0x11, 0x22]), (0x1B, 0x103, vec![0x33])],
        );
        let pmt = PmtSection::parse(&bytes).unwrap();
        assert_eq!(pmt.streams.len(), 2);
        assert_eq!(pmt.streams[0].stream_type, StreamType::Mpeg2Video);
        assert_eq!(pmt.streams[0].elementary_pid, Pid::from_const(0x102));
        assert_eq!(pmt.streams[0].es_info.raw(), &[0x11, 0x22]);
        assert_eq!(pmt.streams[1].stream_type, StreamType::H264);
        assert_eq!(pmt.streams[1].elementary_pid, Pid::from_const(0x103));
        assert_eq!(pmt.streams[1].es_info.raw(), &[0x33]);
    }

    #[test]
    fn parse_rejects_wrong_table_id() {
        let mut bytes = build_pmt(1, 0, 0x100, &[], &[]);
        bytes[0] = 0x00;
        let err = PmtSection::parse(&bytes).unwrap_err();
        assert!(matches!(
            err,
            Error::UnexpectedTableId { table_id: 0x00, .. }
        ));
    }

    #[test]
    fn parse_rejects_short_buffer() {
        let err = PmtSection::parse(&[0x02, 0x00]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    #[test]
    fn serialize_round_trip_empty_program() {
        let pmt = PmtSection::new(
            1,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            Pid::from_const(0x100),
            DescriptorLoop::new(&[]),
            vec![],
        );
        let mut buf = vec![0u8; pmt.serialized_len()];
        pmt.serialize_into(&mut buf).unwrap();
        let re = PmtSection::parse(&buf).unwrap();
        assert_eq!(pmt, re);
    }

    #[test]
    fn serialize_round_trip_with_streams_and_descriptors() {
        let prog_info: [u8; 3] = [0x09, 0x01, 0xFF];
        let es1: [u8; 4] = [0x52, 0x02, 0xAA, 0xBB];
        let es2: [u8; 2] = [0x0A, 0x00];
        let pmt = PmtSection::new(
            0xABCD,
            crate::tables::SectionVersion::new(7, true, 0, 0),
            Pid::from_const(0x1F0),
            DescriptorLoop::new(&prog_info),
            vec![
                PmtStream::new(
                    StreamType::Mpeg2Video,
                    Pid::from_const(0x100),
                    DescriptorLoop::new(&es1),
                ),
                PmtStream::new(
                    StreamType::Mpeg1Audio,
                    Pid::from_const(0x101),
                    DescriptorLoop::new(&es2),
                ),
                PmtStream::new(
                    StreamType::H264,
                    Pid::from_const(0x102),
                    DescriptorLoop::new(&[]),
                ),
            ],
        );
        let mut buf = vec![0u8; pmt.serialized_len()];
        pmt.serialize_into(&mut buf).unwrap();
        let re = PmtSection::parse(&buf).unwrap();
        assert_eq!(pmt, re);
    }

    #[test]
    fn zero_elementary_streams_is_valid() {
        let bytes = build_pmt(99, 0, 0x0100, &[], &[]);
        let pmt = PmtSection::parse(&bytes).unwrap();
        assert_eq!(pmt.streams.len(), 0);
    }

    #[test]
    fn parse_preserves_raw_program_info_bytes() {
        let pi = vec![0x09, 0x04, 0x01, 0x02, 0x03, 0x04];
        let bytes = build_pmt(1, 0, 0x100, &pi, &[]);
        let pmt = PmtSection::parse(&bytes).unwrap();
        assert_eq!(pmt.program_info.raw(), &pi[..]);
    }

    #[test]
    fn parse_rejects_zero_section_length() {
        let mut buf = vec![0u8; 64];
        buf[0] = TABLE_ID;
        buf[1] = 0xF0;
        buf[2] = 0x00;
        for b in &mut buf[3..] {
            *b = 0xFF;
        }
        assert!(matches!(
            PmtSection::parse(&buf).unwrap_err(),
            Error::SectionLengthOverflow { .. }
        ));
    }

    /// ITU-T H.222.0 §2.4.4.9 / §2.4.4.6: a PMT section_length over 1021 is
    /// unencodable. Parsing remains best effort; only serialization refuses.
    #[test]
    fn serialize_enforces_psi_section_length_cap() {
        let pi = vec![0xAAu8; 1008];
        let pmt = PmtSection::new(
            1,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            Pid::from_const(0x100),
            DescriptorLoop::new(&pi),
            vec![],
        );
        assert_eq!(pmt.serialized_len() - MIN_HEADER_LEN, 1021);
        let mut buf = vec![0u8; pmt.serialized_len()];
        pmt.serialize_into(&mut buf).expect("boundary fits");

        let pi = vec![0xAAu8; 1009];
        let pmt = PmtSection::new(
            1,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            Pid::from_const(0x100),
            DescriptorLoop::new(&pi),
            vec![],
        );
        let mut buf = vec![0u8; pmt.serialized_len()];
        assert_eq!(
            pmt.serialize_into(&mut buf).unwrap_err(),
            Error::LimitExceeded(broadcast_core::error::LimitExceeded::new(
                "PSI section_length",
                1021,
                1022,
            ))
        );
    }

    /// ITU-T H.222.0 §2.4.4.9: the top two bits of `program_info_length` are
    /// `'00'`, so a loop of 1024 bytes is unencodable even though the 12-bit
    /// field would hold it. Serializing refuses; parsing stays best effort.
    #[test]
    fn serialize_rejects_program_info_past_1023() {
        let pi = vec![0xAAu8; MAX_DESCRIPTOR_LOOP_LEN + 1];
        let pmt = PmtSection::new(
            1,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            Pid::from_const(0x100),
            DescriptorLoop::new(&pi),
            vec![],
        );
        let mut buf = vec![0u8; pmt.serialized_len()];
        assert_eq!(
            pmt.serialize_into(&mut buf).unwrap_err(),
            Error::LimitExceeded(broadcast_core::error::LimitExceeded::new(
                "PMT program_info descriptor loop",
                MAX_DESCRIPTOR_LOOP_LEN as u64,
                MAX_DESCRIPTOR_LOOP_LEN as u64 + 1,
            ))
        );
    }

    /// Both descriptor loops have the same 10-bit maximum. The section cap
    /// makes a 1023-byte loop unencodable inside a whole PMT, so the boundary
    /// is checked on the loop rule itself (§2.4.4.9).
    #[test]
    fn descriptor_loop_len_accepts_1023_and_refuses_1024_for_both_loops() {
        for what in [
            "PMT program_info descriptor loop",
            "PMT ES_info descriptor loop",
        ] {
            check_descriptor_loop_len(MAX_DESCRIPTOR_LOOP_LEN, what).expect("boundary fits");
            assert_eq!(
                check_descriptor_loop_len(MAX_DESCRIPTOR_LOOP_LEN + 1, what).unwrap_err(),
                Error::LimitExceeded(broadcast_core::error::LimitExceeded::new(
                    what,
                    MAX_DESCRIPTOR_LOOP_LEN as u64,
                    MAX_DESCRIPTOR_LOOP_LEN as u64 + 1,
                ))
            );
        }
    }

    #[test]
    fn serialize_rejects_es_info_past_1023() {
        let es = vec![0xAAu8; MAX_DESCRIPTOR_LOOP_LEN + 1];
        let pmt = PmtSection::new(
            1,
            crate::tables::SectionVersion::new(0, true, 0, 0),
            Pid::from_const(0x100),
            DescriptorLoop::new(&[]),
            vec![PmtStream::new(
                StreamType::from_u8(0x02),
                Pid::from_const(0x101),
                DescriptorLoop::new(&es),
            )],
        );
        let mut buf = vec![0u8; pmt.serialized_len()];
        assert_eq!(
            pmt.serialize_into(&mut buf).unwrap_err(),
            Error::LimitExceeded(broadcast_core::error::LimitExceeded::new(
                "PMT ES_info descriptor loop",
                MAX_DESCRIPTOR_LOOP_LEN as u64,
                MAX_DESCRIPTOR_LOOP_LEN as u64 + 1,
            ))
        );
    }

    #[test]
    fn parse_rejects_trailing_slack_bytes() {
        // ETSI EN 300 468 / ISO 13818-1 §2.4.4.9: the stream loop runs to
        // stream_loop_end exactly. A truncated final entry (fewer than
        // STREAM_HEADER_LEN bytes of slack) must be rejected, not silently
        // dropped (mirrors EitSection's post-loop check).
        let mut bytes = build_pmt(1, 0, 0x100, &[], &[(0x02, 0x101, vec![])]);
        let sl = (bytes.len() - MIN_HEADER_LEN) as u16 + 2;
        bytes[1] = (bytes[1] & 0xF0) | ((sl >> 8) as u8 & 0x0F);
        bytes[2] = (sl & 0xFF) as u8;
        let crc_pos = bytes.len() - CRC_LEN;
        bytes.splice(crc_pos..crc_pos, [0xFF, 0xFF]);
        let err = PmtSection::parse(&bytes).unwrap_err();
        assert!(matches!(
            err,
            Error::BufferTooShort(broadcast_core::error::BufferTooShort {
                what: "PmtSection trailing stream bytes",
                ..
            })
        ));
    }

    #[test]
    fn parse_accepts_well_formed_stream_loop_with_no_slack() {
        let bytes = build_pmt(
            1,
            0,
            0x101,
            &[],
            &[(0x02, 0x102, vec![0x11, 0x22]), (0x1B, 0x103, vec![])],
        );
        let pmt = PmtSection::parse(&bytes).unwrap();
        assert_eq!(pmt.streams.len(), 2);
    }

    #[test]
    fn stream_type_full_range_round_trip() {
        for byte in 0u8..=0xFF {
            let st = StreamType::from_u8(byte);
            assert_eq!(
                st.to_u8(),
                byte,
                "StreamType round-trip failed for {byte:#04x}"
            );
        }
    }

    #[test]
    fn stream_type_reserved_range_is_not_user_private() {
        assert_eq!(StreamType::from_u8(0x36), StreamType::ReservedRange(0x36));
        assert_eq!(StreamType::from_u8(0x40), StreamType::ReservedRange(0x40));
        assert_eq!(StreamType::from_u8(0x7E), StreamType::ReservedRange(0x7E));
        assert_eq!(StreamType::from_u8(0x7F), StreamType::IpmpHigh);
        assert_eq!(StreamType::from_u8(0x80), StreamType::ChinaClosedCaption);
    }

    #[test]
    fn stream_type_named_values() {
        assert_eq!(StreamType::Mpeg2Video.to_u8(), 0x02);
        assert_eq!(StreamType::H264.to_u8(), 0x1B);
        assert_eq!(StreamType::Hevc.to_u8(), 0x24);
        assert_eq!(StreamType::Vvc.to_u8(), 0x33);
        assert_eq!(StreamType::MediaOrchestration.to_u8(), 0x30);
        assert_eq!(StreamType::Mvcd.to_u8(), 0x26);
        assert_eq!(StreamType::Temi.to_u8(), 0x27);
        assert_eq!(StreamType::AacAdts.to_u8(), 0x0F);
        assert_eq!(StreamType::IpmpHigh.to_u8(), 0x7F);
        assert_eq!(StreamType::Ac3.to_u8(), 0x81);
        assert_eq!(StreamType::Scte35.to_u8(), 0x86);
        assert_eq!(StreamType::EAc3.to_u8(), 0x87);
    }

    /// Every wire byte round-trips through `from_u8`/`to_u8` (lossless).
    #[test]
    fn stream_type_all_256_round_trip() {
        for v in 0..=255u8 {
            assert_eq!(StreamType::from_u8(v).to_u8(), v, "stream_type {v:#04x}");
        }
    }

    #[test]
    fn stream_type_names() {
        assert_eq!(StreamType::Mpeg2Video.name(), "MPEG-2 Video");
        assert_eq!(StreamType::H264.name(), "H.264/AVC");
        assert_eq!(StreamType::Hevc.name(), "HEVC/H.265");
        assert_eq!(StreamType::Vvc.name(), "VVC/H.266");
        assert_eq!(StreamType::MediaOrchestration.name(), "Media Orchestration");
        assert_eq!(StreamType::Mvcd.name(), "MVCD (H.264 Annex I)");
        assert_eq!(StreamType::Temi.name(), "TEMI");
        assert_eq!(StreamType::DsmCc.name(), "DSM-CC");
        assert_eq!(StreamType::Ac3.name(), "AC-3");
        assert_eq!(StreamType::Scte35.name(), "SCTE-35");
    }

    /// ETSI TS 101 154 V2.10.1 §4.1.8: AVS3 video is stream_type 0xD4 and
    /// AVS3-P3 audio is 0xD5 (T/AI 109.7 clause 8.1.2); 0x33 is VVC, not AVS3.
    #[test]
    fn avs3_stream_types() {
        assert_eq!(StreamType::from_u8(0xD2), StreamType::Avs2Video);
        assert_eq!(StreamType::from_u8(0xD3), StreamType::Avs2Audio);
        assert_eq!(StreamType::from_u8(0xD4), StreamType::Avs3Video);
        assert_eq!(StreamType::from_u8(0xD5), StreamType::Avs3Audio);
        assert_eq!(StreamType::Avs3Video.to_u8(), 0xD4);
        assert_eq!(StreamType::Avs3Audio.to_u8(), 0xD5);
        assert_eq!(StreamType::Avs3Video.name(), "AVS3 Video");
        assert_eq!(StreamType::Avs3Audio.to_string(), "AVS3-P3 Audio");
        assert_eq!(StreamType::from_u8(0x33), StreamType::Vvc);
        assert_eq!(StreamType::from_u8(0xD6), StreamType::UserPrivate(0xD6));
    }

    #[test]
    fn stream_type_wire_to_name() {
        assert_eq!(StreamType::from_u8(0x02).name(), "MPEG-2 Video");
        assert_eq!(StreamType::from_u8(0x1B).name(), "H.264/AVC");
        assert_eq!(StreamType::from_u8(0x24).name(), "HEVC/H.265");
        assert_eq!(StreamType::from_u8(0x00).name(), "Reserved");
        assert_eq!(StreamType::from_u8(0x81).name(), "AC-3");
    }

    // ── StreamType classifier predicates (#522) ────────────────────────────

    #[test]
    fn stream_type_is_video_known_types() {
        // Each video stream_type must be recognised.
        for (byte, label) in [
            (0x01_u8, "Mpeg1Video"),
            (0x02, "Mpeg2Video"),
            (0x10, "Mpeg4Video"),
            (0x1B, "H264"),
            (0x1E, "AuxiliaryVideo"),
            (0x1F, "Svc"),
            (0x20, "Mvc"),
            (0x21, "Jpeg2000"),
            (0x22, "AdditionalViewH262"),
            (0x23, "AdditionalViewH264"),
            (0x24, "Hevc"),
            (0x25, "HevcTemporalSubset"),
            (0x26, "Mvcd"),
            (0x28, "HevcAnnexG"),
            (0x29, "HevcAnnexGTemporal"),
            (0x2A, "HevcAnnexH"),
            (0x2B, "HevcAnnexHTemporal"),
            (0x31, "MctsHevc"),
            (0x32, "JpegXs"),
            (0x33, "Vvc"),
            (0x34, "VvcTemporalSubset"),
            (0x35, "Evc"),
            (0xD2, "Avs2Video"),
            (0xD4, "Avs3Video"),
        ] {
            let st = StreamType::from_u8(byte);
            assert!(st.is_video(), "{label} (0x{byte:02X}) should be is_video");
            assert!(
                !st.is_audio(),
                "{label} (0x{byte:02X}) must not be is_audio"
            );
            assert!(
                !st.is_subtitle(),
                "{label} (0x{byte:02X}) must not be is_subtitle"
            );
            assert!(!st.is_data(), "{label} (0x{byte:02X}) must not be is_data");
        }
    }

    /// GY/T 270-2013 clause 6.2 Table 3: the dedicated caption PES has stream_type 0x80.
    #[test]
    fn china_closed_caption_stream_type() {
        let st = StreamType::from_u8(0x80);
        assert_eq!(st, StreamType::ChinaClosedCaption);
        assert_eq!(st.to_u8(), 0x80);
        assert_eq!(st.name(), "China Closed Caption (GY/T 270)");
        assert!(!st.is_video() && !st.is_audio() && st.is_data());
    }

    #[test]
    fn stream_type_is_audio_known_types() {
        for (byte, label) in [
            (0x03_u8, "Mpeg1Audio"),
            (0x04, "Mpeg2Audio"),
            (0x0F, "AacAdts"),
            (0x11, "AacLatm"),
            (0x1C, "Iso14496_3Audio"),
            (0x2D, "MhasAudioMain"),
            (0x2E, "MhasAudioAux"),
            (0x81, "Ac3"),
            (0x87, "EAc3"),
            (0xD3, "Avs2Audio"),
            (0xD5, "Avs3Audio"),
        ] {
            let st = StreamType::from_u8(byte);
            assert!(st.is_audio(), "{label} (0x{byte:02X}) should be is_audio");
            assert!(
                !st.is_video(),
                "{label} (0x{byte:02X}) must not be is_video"
            );
            assert!(
                !st.is_subtitle(),
                "{label} (0x{byte:02X}) must not be is_subtitle"
            );
            assert!(!st.is_data(), "{label} (0x{byte:02X}) must not be is_data");
        }
    }

    #[test]
    fn stream_type_is_subtitle_known_types() {
        let st = StreamType::from_u8(0x1D); // Iso14496_17Text
        assert!(st.is_subtitle(), "Iso14496_17Text should be is_subtitle");
        assert!(!st.is_video(), "Iso14496_17Text must not be is_video");
        assert!(!st.is_audio(), "Iso14496_17Text must not be is_audio");
        assert!(!st.is_data(), "Iso14496_17Text must not be is_data");
    }

    #[test]
    fn stream_type_pes_private_data_is_data() {
        // 0x06 is descriptor-dependent; the conservative classification is is_data.
        let st = StreamType::from_u8(0x06);
        assert!(
            st.is_data(),
            "PesPrivateData (0x06) should classify as is_data"
        );
        assert!(!st.is_video(), "PesPrivateData must not be is_video");
        assert!(!st.is_audio(), "PesPrivateData must not be is_audio");
        assert!(!st.is_subtitle(), "PesPrivateData must not be is_subtitle");
    }

    #[test]
    fn stream_type_data_known_types() {
        for (byte, label) in [
            (0x00_u8, "Reserved"),
            (0x05, "PrivateSections"),
            (0x06, "PesPrivateData"),
            (0x07, "Mheg"),
            (0x08, "DsmCc"),
            (0x09, "H222_1"),
            (0x0A, "Iso13818_6TypeA"),
            (0x0B, "Iso13818_6TypeB"),
            (0x0C, "Iso13818_6TypeC"),
            (0x0D, "Iso13818_6TypeD"),
            (0x0E, "Auxiliary"),
            (0x12, "SlFlexMuxPes"),
            (0x13, "SlFlexMuxSections"),
            (0x14, "SyncDownload"),
            (0x15, "MetadataPes"),
            (0x16, "MetadataSections"),
            (0x17, "MetadataDataCarousel"),
            (0x18, "MetadataObjectCarousel"),
            (0x19, "MetadataSyncDownload"),
            (0x1A, "Ipmp"),
            (0x27, "Temi"),
            (0x2C, "GreenAccessUnits"),
            (0x2F, "QualityAccessUnits"),
            (0x30, "MediaOrchestration"),
            (0x7F, "IpmpHigh"),
            (0x86, "Scte35"),
        ] {
            let st = StreamType::from_u8(byte);
            assert!(st.is_data(), "{label} (0x{byte:02X}) should be is_data");
            assert!(
                !st.is_video(),
                "{label} (0x{byte:02X}) must not be is_video"
            );
            assert!(
                !st.is_audio(),
                "{label} (0x{byte:02X}) must not be is_audio"
            );
            assert!(
                !st.is_subtitle(),
                "{label} (0x{byte:02X}) must not be is_subtitle"
            );
        }
    }

    #[test]
    fn stream_type_classifier_partition_all_bytes() {
        // Every byte value is covered by exactly one predicate.
        for byte in 0u8..=0xFF {
            let st = StreamType::from_u8(byte);
            let n = u8::from(st.is_video())
                + u8::from(st.is_audio())
                + u8::from(st.is_subtitle())
                + u8::from(st.is_data());
            assert_eq!(
                n, 1,
                "stream_type 0x{byte:02X} must be in exactly one category, got {n}"
            );
        }
    }

    /// Regression test for #181: non-zero section_number/last_section_number must
    /// survive a serialize → parse round-trip. Before the fix, serialize_into
    /// hardcoded buf[6]=0 and buf[7]=0, so this test would fail.
    #[test]
    fn section_number_round_trip_nonzero() {
        let pmt = PmtSection::new(
            42,
            crate::tables::SectionVersion::new(1, true, 3, 7),
            Pid::from_const(0x0200),
            DescriptorLoop::new(&[]),
            vec![],
        );
        let mut buf = vec![0u8; pmt.serialized_len()];
        pmt.serialize_into(&mut buf).unwrap();
        // Wire bytes[6] and [7] must carry the encoded values.
        assert_eq!(buf[6], 3, "wire byte[6] must be section_number=3");
        assert_eq!(buf[7], 7, "wire byte[7] must be last_section_number=7");
        // Re-parse must recover the same values.
        let re = PmtSection::parse(&buf).unwrap();
        assert_eq!(re.section_number, 3);
        assert_eq!(re.last_section_number, 7);
        assert_eq!(pmt, re);
    }

    /// Each reserved field is width-limited by its type, so a wider value is
    /// unrepresentable and cannot spill into the adjacent PID/length bits.
    #[test]
    fn reserved_fields_cannot_hold_more_than_their_width() {
        let mut section = PmtSection::new(
            1,
            crate::tables::SectionVersion::new(1, true, 0, 0),
            Pid::from_const(0x100),
            DescriptorLoop::new(&[]),
            vec![],
        );
        section.reserved_pcr_pid = ReservedOnes::from_bits(0xFF);
        section.reserved_program_info_length = ReservedOnes::from_bits(0xFF);
        assert_eq!(section.reserved_pcr_pid.get(), 0x07);
        assert_eq!(section.reserved_program_info_length.get(), 0x0F);
    }
}
