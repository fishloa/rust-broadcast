//! DTS-HD extension substreams — ETSI TS 102 114 V1.6.1 §7.5.2 (extension
//! substream header, Table 7-2) and §7.5.3 (audio asset descriptor, Tables
//! 7-5 to 7-7): the sample rate, bit depth, channel count, coding mode
//! (lossless or not), frame duration and asset sizes an extension substream
//! states.
//!
//! Transcription: `private/specs-verified/mpeg/transmux/codec/dts-hd-extension-substream.md`
//! (PDF pages 96-118 of `private/specs/etsi_ts_102_114_v01.06.01_dts_coherent_acoustics.pdf`;
//! Annex B CRC on page 204: G(x) = x^16 + x^12 + x^5 + 1, initial value
//! 0xFFFF). The tables cited below are the pages of that transcription.
//!
//! The header lays the fields out bit by bit (not byte-aligned): the reader
//! here is a bit cursor over the substream frame. A `SYNCEXTSSH` sync word
//! (`0x64582025`) opens each extension substream frame.
//!
//! Checked against the text of the standard only: no real DTS-HD file was available, so a value read
//! here has not been compared with another reader.

use crate::bitreader::BitReader;
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;

/// A loudspeaker mask is counted in channels: one channel for these speaker
/// bits (Table 7-10, page 108).
const SPEAKER_SINGLE_CHANNEL_MASK_BITS: [u8; 7] = [0, 3, 4, 7, 8, 12, 14];
/// Two channels for these speaker bits (Table 7-10).
const SPEAKER_PAIR_MASK_BITS: [u8; 9] = [1, 2, 5, 6, 9, 10, 11, 13, 15];
/// Channels of a two-channel speaker bit pair (Table 7-10).
const SPEAKER_PAIR_CHANNELS: u32 = 2;
/// Header size widths: `bHeaderSizeType` 1 (`nuBits4Header` 12, `nuBits4ExSSFsize` 20).
const EXTENDED_HEADER_SIZE_BITS: (usize, usize) = (12, 20);
/// Header size widths: `bHeaderSizeType` 0 (`nuBits4Header` 8, `nuBits4ExSSFsize` 16).
const SHORT_HEADER_SIZE_BITS: (usize, usize) = (8, 16);
/// Shift of `nLSB` in `nuTimeStamp` (Table 7-2: 36 bits, 32 + 4).
const TIME_STAMP_LSB_SHIFT: u32 = 4;
/// `nuExSSFrameDurationCode = 512 * (code + 1)` (Table 7-2, page 96).
const FRAME_DURATION_UNIT: u32 = 512;
/// The low-bit code of `nuBits4MixOutMask` is shifted by 2: `(code + 1) << 2`.
const MIX_OUT_MASK_SHIFT: u32 = 2;
/// Bits in a byte.
const BITS_PER_BYTE: usize = 8;
/// The header ends with the 16-bit CRC (Table 7-2).
const HEADER_CRC_BITS: usize = 16;
/// The largest `nuNumBits4SAMask` value, 16 bits: the field is `(code + 1) << 2`
/// with a 2-bit code (ETSI TS 102 114 Table 7-5, page 107).
const SPEAKER_MASK_BITS_MAX: usize = 16;
/// Chunk of reserved bits read at a time.
const RESERVED_BITS_CHUNK: usize = 32;
/// `nuInfoTextByteSize` is a 10-bit field plus 1, so the text is at most 1024
/// bytes (ETSI TS 102 114 Table 7-5, page 102).
const INFO_TEXT_CAPACITY_CAP: usize = 1024;
/// Embedded stereo downmix is signalled above two channels (page 106).
const EMBEDDED_STEREO_CHANNELS_MIN: u16 = 2;
/// Embedded six-channel downmix is signalled above six channels (page 107).
const EMBEDDED_SURROUND_MIN_CH: u16 = 6;
/// Channel count of the embedded six-channel downmix (page 103, Table 7-6).
const EMBEDDED_SURROUND_CHANNELS: u32 = 6;
/// Channel count of the embedded stereo downmix (page 103, Table 7-6).
const EMBEDDED_STEREO_CHANNELS: u32 = 2;
/// `nuControlMixerDRC` below this value carries `nuLimit4EmbeddedDRC` (Table 7-6).
const MIXER_DRC_CUSTOM_CODE: u64 = 3;
/// A mix map mask is at most 16 bits wide (ETSI TS 102 114 Table 7-10,
/// `nuBits4MixOutMask` 4, 8, 12 or 16; page 100), so at most 16 coefficients
/// can be set.
const MIX_OUT_CHANNELS_MAX: u32 = 32;
/// `nRev2_DRCs = nuExSSFrameDurationCode / 256` (page 118).
const REV2_DRC_SAMPLES: u32 = 256;
/// `StreamConstruction` codes of Table E-2 (page 282): row 17, 18 (LBR only), 19-21 (core in the extension).
const STREAM_CONSTRUCTION_CORE_IN_EXSS: u8 = 19;
/// Table E-2 row 20: extension core and XXCH.
const STREAM_CONSTRUCTION_CORE_XXCH: u8 = 20;
/// Table E-2 row 21: extension core and XLL.
const STREAM_CONSTRUCTION_CORE_XLL: u8 = 21;
/// Table E-2 row 17: XLL only.
const STREAM_CONSTRUCTION_XLL_ONLY: u8 = 17;
/// Table E-2 row 18: LBR only.
const STREAM_CONSTRUCTION_LBR_ONLY: u8 = 18;
/// Table E-2 row 14: core and extension XLL.
const STREAM_CONSTRUCTION_CORE_EXT_XLL: u8 = 14;
/// Table E-2 row 16: core, core X96 and extension XLL.
const STREAM_CONSTRUCTION_CORE_X96_XLL: u8 = 16;
/// Table E-2 row 6: core and extension XBR.
const STREAM_CONSTRUCTION_CORE_EXT_XBR: u8 = 6;
/// Table E-2 row 9: core, extension XXCH and XBR.
const STREAM_CONSTRUCTION_CORE_EXT_XXCH_XBR: u8 = 9;
/// Table E-2 row 13: core, extension XXCH and X96.
const STREAM_CONSTRUCTION_CORE_EXT_XXCH_X96: u8 = 13;
/// Table E-2 row 5: core and extension XXCH.
const STREAM_CONSTRUCTION_CORE_EXT_XXCH: u8 = 5;
/// Table E-2 row 10: core and extension X96.
const STREAM_CONSTRUCTION_CORE_EXT_X96: u8 = 10;
/// PCM sample depths of a `ddts` box (Annex E.2.2.3.1, page 281).
#[cfg(feature = "isobmff")]
const PCM_SAMPLE_DEPTH_16: u8 = 16;
/// PCM sample depth 24 bits (Annex E.2.2.3.1).
#[cfg(feature = "isobmff")]
const PCM_SAMPLE_DEPTH_24: u8 = 24;

// Field widths of the syntax elements, as their descriptors state.
const DRCCOEFF_REV2_BITS: usize = 8;
const DRCVERSION_REV2_BITS: usize = 4;
const IGNORE_BITS: usize = 16;
const INFOTEXTSTRING_BITS: usize = 8;
const LANGUAGEDESCRIPTOR_BITS: usize = 24;
const NCRC16EXTSSHEADER_BITS: usize = 16;
const NEXTSSINDEX_BITS: usize = 2;
const NLSB_BITS: usize = 4;
const NUACTIVEASSETMASK_BITS: usize = 8;
const NUASSETDESCRIPTFSIZE_BITS: usize = 9;
const NUASSETINDEX_BITS: usize = 3;
const NUASSETTYPEDESCRIPTOR_BITS: usize = 4;
const NUAUXCODECID_BITS: usize = 8;
const NUBCCOREASSETINDEX_BITS: usize = 3;
const NUBCCOREEXTSSINDEX_BITS: usize = 2;
const NUBITRESOLUTION_BITS: usize = 5;
const NUBITS4MIXOUTMASK_BITS: usize = 2;
const NUBITSINITDECDLY_BITS: usize = 5;
const NUCODINGMODE_BITS: usize = 2;
const NUCONTROLMIXERDRC_BITS: usize = 2;
const NUCOREEXTENSIONMASK_BITS: usize = 12;
const NUCUSTOMDRCCODE_BITS: usize = 8;
const NUDIALNORMCODE_BITS: usize = 5;
const NUDRC2CHDMIXCODE_BITS: usize = 8;
const NUDRCCODE_BITS: usize = 8;
const NUDTSHDSTREAMID_BITS: usize = 3;
const NUEXSSAUXFSIZE_BITS: usize = 14;
const NUEXSSAUXSYNCDISTINFRAMES_BITS: usize = 3;
const NUEXSSCOREFSIZE_BITS: usize = 14;
const NUEXSSCORESYNCDISTINFRAMES_BITS: usize = 2;
const NUEXSSFRAMEDURATIONCODE_BITS: usize = 3;
const NUEXSSLBRFSIZE_BITS: usize = 14;
const NUEXSSLBRSYNCDISTINFRAMES_BITS: usize = 2;
const NUEXSSX96FSIZE_BITS: usize = 12;
const NUEXSSXBRFSIZE_BITS: usize = 14;
const NUEXSSXXCHFSIZE_BITS: usize = 14;
const NUINFOTEXTBYTESIZE_BITS: usize = 10;
const NULIMIT4EMBEDDEDDRC_BITS: usize = 3;
const NUMAINAUDIOSCALECODE_BITS: usize = 6;
const NUMAXSAMPLERATE_BITS: usize = 4;
const NUMIXCOEFFS_BITS: usize = 6;
const NUMIXMETADATAADJLEVEL_BITS: usize = 2;
const NUNUMASSETS_BITS: usize = 3;
const NUNUMAUDIOPRESNT_BITS: usize = 3;
const NUNUMBITS4SAMASK_BITS: usize = 2;
const NUNUMDECCH4REMAP_BITS: usize = 5;
const NUNUMMIXOUTCONFIGS_BITS: usize = 2;
const NUNUMSPKRREMAPSETS_BITS: usize = 3;
const NUPEAKBRCNTRLBUFFSZKB_BITS: usize = 4;
const NUPOSTMIXGAINADJCODE_BITS: usize = 6;
const NUREFCLOCKCODE_BITS: usize = 2;
const NUREPRESENTATIONTYPE_BITS: usize = 3;
const NUSPKRREMAPCODES_BITS: usize = 5;
const NUTIMESTAMP_BITS: usize = 32;
const NUTOTALNUMCHS_BITS: usize = 8;
const SYNCEXTSSH_BITS: usize = 32;
const USERDEFINEDBITS_BITS: usize = 8;

/// `SYNCEXTSSH`, the extension substream sync word (Table 7-2, page 96).
pub const DTS_HD_SYNC_WORD: u32 = 0x6458_2025;
/// `SYNCEXTSSHXLL` / XLL sync word (Table F-1, page 286): opens an XLL frame.
pub const DTS_HD_XLL_SYNC_WORD: u32 = 0x41A2_9547;

/// `nuRefClockCode` to reference clock period in Hz (Table 7-3, page 98);
/// code 3 is unused.
fn ref_clock_hz(code: u8) -> Option<u32> {
    match code {
        0 => Some(32_000),
        1 => Some(44_100),
        2 => Some(48_000),
        _ => None,
    }
}

/// `nuMaxSampleRate` to source sample frequency in Hz (Table 7-9, page 106).
fn max_sample_rate_hz(code: u8) -> u32 {
    const RATES: [u32; 16] = [
        8_000, 16_000, 32_000, 64_000, 128_000, 22_050, 44_100, 88_200, 176_400, 352_800, 12_000,
        24_000, 48_000, 96_000, 192_000, 384_000,
    ];
    RATES.get(usize::from(code)).copied().unwrap_or(0)
}

/// `NumSpkrTableLookUp(mask)`: the number of channels in a loudspeaker mask
/// (Table 7-10, page 108): 1 channel for C, LFE1, Cs, Ch, Oh, LFE2, Chr; 2 for
/// the left/right pairs.
fn speaker_mask_channels(mask: u32) -> u32 {
    const SINGLE_MASK: [u8; 7] = SPEAKER_SINGLE_CHANNEL_MASK_BITS;
    const PAIR_MASK: [u8; 9] = SPEAKER_PAIR_MASK_BITS;
    let mut channels = 0u32;
    for bit in SINGLE_MASK {
        if mask >> bit & 1 == 1 {
            channels += 1;
        }
    }
    for bit in PAIR_MASK {
        if mask >> bit & 1 == 1 {
            channels += SPEAKER_PAIR_CHANNELS;
        }
    }
    channels
}

/// `nuCodingMode` (Table 7-14, page 112).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum DtsHdCodingMode {
    /// 0: DTS-HD coding mode that may contain multiple coding components.
    #[default]
    DtsHd,
    /// 1: DTS-HD loss-less coding mode without a CBR component.
    Lossless,
    /// 2: DTS-HD low bit-rate mode.
    LowBitRate,
    /// 3: Auxiliary coding mode.
    Auxiliary,
}

impl DtsHdCodingMode {
    fn from_code(code: u64) -> Self {
        match code {
            0 => Self::DtsHd,
            1 => Self::Lossless,
            2 => Self::LowBitRate,
            _ => Self::Auxiliary,
        }
    }

    /// The wire code 0..=3.
    pub fn code(&self) -> u8 {
        match self {
            Self::DtsHd => 0,
            Self::Lossless => 1,
            Self::LowBitRate => 2,
            Self::Auxiliary => 3,
        }
    }

    /// The `nuCodingMode` name.
    pub fn name(&self) -> &'static str {
        match self {
            Self::DtsHd => "DTS-HD",
            Self::Lossless => "DTS-HD lossless",
            Self::LowBitRate => "DTS-HD low bit rate",
            Self::Auxiliary => "auxiliary",
        }
    }
}

broadcast_core::impl_spec_display!(DtsHdCodingMode);

/// `nuCoreExtensionMask` bits (Table 7-15, page 113).
pub mod dts_hd_mask {
    /// `DTS_CORESUB_STREAM_CORE`.
    pub const CORESUB_STREAM_CORE: u16 = 0x001;
    /// `DTS_BCCORE_XXCH`.
    pub const BCCORE_XXCH: u16 = 0x002;
    /// `DTS_BCCORE_X96`.
    pub const BCCORE_X96: u16 = 0x004;
    /// `DTS_BCCORE_XCH`.
    pub const BCCORE_XCH: u16 = 0x008;
    /// `DTS_EXSUB_STREAM_CORE`.
    pub const EXSUB_STREAM_CORE: u16 = 0x010;
    /// `DTS_EXSUB_STREAM_XBR`.
    pub const EXSUB_STREAM_XBR: u16 = 0x020;
    /// `DTS_EXSUB_STREAM_XXCH`.
    pub const EXSUB_STREAM_XXCH: u16 = 0x040;
    /// `DTS_EXSUB_STREAM_X96`.
    pub const EXSUB_STREAM_X96: u16 = 0x080;
    /// `DTS_EXSUB_STREAM_LBR`.
    pub const EXSUB_STREAM_LBR: u16 = 0x100;
    /// `DTS_EXSUB_STREAM_XLL`: lossless extension within the extension substream.
    pub const EXSUB_STREAM_XLL: u16 = 0x200;
    /// `RESERVED_1`.
    pub const RESERVED_1: u16 = 0x400;
    /// `RESERVED_2`.
    pub const RESERVED_2: u16 = 0x800;
}

/// One audio asset of an extension substream (Tables 7-5 to 7-7).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DtsHdAsset {
    /// `nuAssetDescriptFsize` (bytes, descriptor size).
    pub(crate) asset_descript_fsize: u16,
    /// `nuAssetIndex`.
    pub(crate) asset_index: u8,
    /// `bAssetTypeDescrPresent` / `nuAssetTypeDescriptor` (Table 7-8).
    pub(crate) asset_type_descriptor: Option<u8>,
    /// `bLanguageDescrPresent` / `LanguageDescriptor` (ISO 639-2, 24 bits).
    pub(crate) language_descriptor: Option<u32>,
    /// `bInfoTextPresent` / `InfoTextString` (Latin-1 bytes).
    pub(crate) info_text: Option<Vec<u8>>,
    /// `nuBitResolution` (bits, 1..=32).
    pub(crate) bit_resolution: u8,
    /// `nuMaxSampleRate` code (Table 7-9) and its Hz value.
    pub(crate) max_sample_rate_code: u8,
    /// `nuMaxSampleRate` in Hz (Table 7-9).
    pub(crate) max_sample_rate: u32,
    /// `nuTotalNumChs` (channels, 1..=256).
    pub(crate) total_num_chs: u16,
    /// `bOne2OneMapChannels2Speakers`.
    pub(crate) one_to_one_map_channels_to_speakers: bool,
    /// `bEmbeddedStereoFlag`.
    pub(crate) embedded_stereo_flag: bool,
    /// `bEmbeddedSixChFlag`.
    pub(crate) embedded_six_ch_flag: bool,
    /// `bSpkrMaskEnabled` / `nuSpkrActivityMask`.
    pub(crate) spkr_activity_mask: Option<u16>,
    /// `nuRepresentationType` (Table 7-11), when no speaker feed is used.
    pub(crate) representation_type: Option<u8>,
    /// `bDRCCoefPresent` / `nuDRCCode`.
    pub(crate) drc_code: Option<u8>,
    /// `bDialNormPresent` / `nuDialNormCode`.
    pub(crate) dial_norm_code: Option<u8>,
    /// `nuDRC2ChDmixCode`.
    pub(crate) drc_2ch_dmix_code: Option<u8>,
    /// `nuCodingMode` (Table 7-14).
    pub(crate) coding_mode: DtsHdCodingMode,
    /// `nuCoreExtensionMask` (Table 7-15), present for `nuCodingMode` 0.
    pub(crate) core_extension_mask: Option<u16>,
    /// `nuExSSCoreFsize` (bytes).
    pub(crate) ex_ss_core_fsize: Option<u32>,
    /// `nuExSSXBRFsize` (bytes).
    pub(crate) ex_ss_xbr_fsize: Option<u32>,
    /// `nuExSSXXCHFsize` (bytes).
    pub(crate) ex_ss_xxch_fsize: Option<u32>,
    /// `nuExSSX96Fsize` (bytes).
    pub(crate) ex_ss_x96_fsize: Option<u32>,
    /// `nuExSSLBRFsize` (bytes).
    pub(crate) ex_ss_lbr_fsize: Option<u32>,
    /// `nuExSSXLLFsize` (bytes).
    pub(crate) ex_ss_xll_fsize: Option<u32>,
    /// `nuExSSAuxFsize` (bytes).
    pub(crate) ex_ss_aux_fsize: Option<u32>,
    /// `nuAuxCodecID`.
    pub(crate) aux_codec_id: Option<u8>,
    /// `nuDTSHDStreamID`: present when the XLL component is in the asset.
    pub(crate) dts_hd_stream_id: Option<u8>,
    /// `bDecodeAssetInSecondaryDecoder`.
    pub(crate) decode_asset_in_secondary_decoder: bool,
    /// `bDRCMetadataRev2Present` / `DRCversion_Rev2`.
    pub(crate) drc_version_rev2: Option<u8>,
    /// `DRCCoeff_Rev2` values (one per 256 samples of the frame duration).
    pub(crate) drc_coeff_rev2: Vec<u8>,
}

impl DtsHdAsset {
    /// Whether the asset is lossless: `nuCodingMode` 1 ("DTS-HD loss-less
    /// coding mode without CBR component", Table 7-14) or `nuCodingMode` 0
    /// with the XLL bit of `nuCoreExtensionMask` set (Table 7-15).
    pub fn is_lossless(&self) -> bool {
        self.coding_mode == DtsHdCodingMode::Lossless
            || (self.coding_mode == DtsHdCodingMode::DtsHd
                && self
                    .core_extension_mask
                    .is_some_and(|m| m & dts_hd_mask::EXSUB_STREAM_XLL != 0))
    }
}

/// The extension substream header (Table 7-2, pages 96-97).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DtsHdExtensionSubstream {
    /// `SYNCEXTSSH` (0x64582025).
    pub(crate) sync_word: u32,
    /// `UserDefinedBits` (8 bits, not in the metadata CRC).
    pub(crate) user_defined_bits: u8,
    /// `nExtSSIndex` (0..=3).
    pub(crate) ext_ss_index: u8,
    /// `bHeaderSizeType`.
    pub(crate) header_size_type: bool,
    /// `nuExtSSHeaderSize` (bytes, sync word through CRC inclusive).
    pub(crate) ext_ss_header_size: u16,
    /// `nuExtSSFsize` (bytes of the extension substream frame).
    pub(crate) ext_ss_fsize: u32,
    /// `bStaticFieldsPresent`.
    pub(crate) static_fields_present: bool,
    /// `nuRefClockCode` (Table 7-3).
    pub(crate) ref_clock_code: Option<u8>,
    /// `nuExSSFrameDurationCode`: 512 * (code + 1) clock cycles.
    pub(crate) frame_duration_code: Option<u32>,
    /// `bTimeStampFlag` / `nuTimeStamp` (36 bits).
    pub(crate) timestamp: Option<u64>,
    /// `nuNumAudioPresnt` (1..=8).
    pub(crate) num_audio_presnt: u8,
    /// `nuNumAssets` (1..=8).
    pub(crate) num_assets: u8,
    /// `nuActiveExSSMask[nAuPr]`.
    pub(crate) active_ex_ss_mask: Vec<u8>,
    /// `nuActiveAssetMask[nAuPr][nSS]`.
    pub(crate) active_asset_mask: Vec<Vec<u8>>,
    /// `bMixMetadataEnbl`.
    pub(crate) mix_metadata_enbl: bool,
    /// `nuMixOutChMask[ns]`.
    pub(crate) mix_out_ch_mask: Vec<u16>,
    /// `nuAssetFsize[nAst]` (bytes of each asset's coded data).
    pub(crate) asset_fsize: Vec<u32>,
    /// The assets (`AssetDescriptor{}`, Tables 7-5 to 7-7).
    pub(crate) assets: Vec<DtsHdAsset>,
    /// `bBcCorePresent[nAuPr]`.
    pub(crate) bc_core_present: Vec<bool>,
    /// `nCRC16ExtSSHeader`, when the header carries it (after the reserved
    /// bits and byte alignment).
    pub(crate) crc16: u16,
}

impl DtsHdExtensionSubstream {
    /// Parse the extension substream header at the start of `data` (a sync
    /// word `0x64582025` is expected; `start` positions past any prefix the
    /// caller scanned).
    ///
    /// The header is bit-packed; this reads it through the asset descriptors
    /// (Tables 7-5 to 7-7). Syntax the parser does not cover — the mixing
    /// metadata tables, or an asset whose reserved extension bits make the
    /// next descriptor's position unreadable — is reported as
    /// [`Error::Unsupported`].
    pub fn parse(data: &[u8], start: usize) -> Result<Self> {
        let mut r = BitReader::from_rbsp(data.get(start..).unwrap_or(&[]), "DTS-HD EXSS")?;
        let mut out = Self {
            sync_word: r.read_bits(SYNCEXTSSH_BITS, "SYNCEXTSSH")? as u32,
            ..Self::default()
        };
        if out.sync_word != DTS_HD_SYNC_WORD {
            return Err(Error::InvalidValue(InvalidValue::new(
                "SYNCEXTSSH",
                u64::from(out.sync_word),
                "not the DTS-HD extension substream sync word 0x64582025",
            )));
        }
        out.user_defined_bits = r.read_bits(USERDEFINEDBITS_BITS, "UserDefinedBits")? as u8;
        out.ext_ss_index = r.read_bits(NEXTSSINDEX_BITS, "nExtSSIndex")? as u8;
        out.header_size_type = r.read_flag("bHeaderSizeType")?;
        let (header_bits, fsize_bits) = if out.header_size_type {
            EXTENDED_HEADER_SIZE_BITS
        } else {
            SHORT_HEADER_SIZE_BITS
        };
        out.ext_ss_header_size = r.read_bits(header_bits, "nuExtSSHeaderSize")? as u16 + 1;
        out.ext_ss_fsize = r.read_bits(fsize_bits, "nuExtSSFsize")? as u32 + 1;
        out.static_fields_present = r.read_flag("bStaticFieldsPresent")?;
        let bits4_exss_fsize = fsize_bits as u32;
        if out.static_fields_present {
            out.ref_clock_code = Some(r.read_bits(NUREFCLOCKCODE_BITS, "nuRefClockCode")? as u8);
            out.frame_duration_code = Some(
                FRAME_DURATION_UNIT
                    * (r.read_bits(NUEXSSFRAMEDURATIONCODE_BITS, "nuExSSFrameDurationCode")?
                        as u32
                        + 1),
            );
            if r.read_flag("bTimeStampFlag")? {
                let high = r.read_bits(NUTIMESTAMP_BITS, "nuTimeStamp")?;
                let lsb = r.read_bits(NLSB_BITS, "nLSB")?;
                out.timestamp = Some((high << TIME_STAMP_LSB_SHIFT) | lsb);
            }
            out.num_audio_presnt =
                r.read_bits(NUNUMAUDIOPRESNT_BITS, "nuNumAudioPresnt")? as u8 + 1;
            out.num_assets = r.read_bits(NUNUMASSETS_BITS, "nuNumAssets")? as u8 + 1;
            let mask_bits = u64::from(out.ext_ss_index) + 1;
            for _ in 0..out.num_audio_presnt {
                out.active_ex_ss_mask
                    .push(r.read_bits(mask_bits as usize, "nuActiveExSSMask")? as u8);
            }
            for n_au_pr in 0..out.num_audio_presnt {
                let mask = out.active_ex_ss_mask[usize::from(n_au_pr)];
                let mut assets = Vec::new();
                for n_ss in 0..=out.ext_ss_index {
                    if mask >> n_ss & 1 == 1 {
                        assets
                            .push(r.read_bits(NUACTIVEASSETMASK_BITS, "nuActiveAssetMask")? as u8);
                    } else {
                        assets.push(0);
                    }
                }
                out.active_asset_mask.push(assets);
            }
            out.mix_metadata_enbl = r.read_flag("bMixMetadataEnbl")?;
            if out.mix_metadata_enbl {
                let _ = r.read_bits(NUMIXMETADATAADJLEVEL_BITS, "nuMixMetadataAdjLevel")?;
                let mix_bits = (r.read_bits(NUBITS4MIXOUTMASK_BITS, "nuBits4MixOutMask")? + 1)
                    << MIX_OUT_MASK_SHIFT;
                let configs = r.read_bits(NUNUMMIXOUTCONFIGS_BITS, "nuNumMixOutConfigs")? + 1;
                for _ in 0..configs {
                    out.mix_out_ch_mask
                        .push(r.read_bits(mix_bits as usize, "nuMixOutChMask")? as u16);
                }
            }
        } else {
            out.num_audio_presnt = 1;
            out.num_assets = 1;
        }
        for _ in 0..out.num_assets {
            out.asset_fsize
                .push(r.read_bits(bits4_exss_fsize as usize, "nuAssetFsize")? as u32 + 1);
        }
        for _ in 0..out.num_assets {
            let asset_start = r.bit_position();
            let asset = DtsHdAsset::parse(
                &mut r,
                out.static_fields_present,
                out.mix_metadata_enbl,
                out.frame_duration_code.unwrap_or(0),
                bits4_exss_fsize,
                out.mix_out_ch_mask.as_slice(),
            )?;
            let asset_end = asset_start + usize::from(asset.asset_descript_fsize) * BITS_PER_BYTE;
            if r.bit_position() > asset_end {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "nuAssetDescriptFsize",
                    u64::from(asset.asset_descript_fsize),
                    "the descriptor fields run past its declared size",
                )));
            }
            r.seek(asset_end);
            out.assets.push(asset);
        }
        let mut bc_core_present = Vec::new();
        for _ in 0..out.num_audio_presnt {
            bc_core_present.push(r.read_flag("bBcCorePresent")?);
        }
        for &present in &bc_core_present {
            if present {
                let _ = r.read_bits(NUBCCOREEXTSSINDEX_BITS, "nuBcCoreExtSSIndex")?;
                let _ = r.read_bits(NUBCCOREASSETINDEX_BITS, "nuBcCoreAssetIndex")?;
            }
        }
        out.bc_core_present = bc_core_present;
        let header_bits_so_far = r.bit_position();
        let header_end = usize::from(out.ext_ss_header_size) * BITS_PER_BYTE;
        if header_bits_so_far + HEADER_CRC_BITS <= header_end {
            // Reserved bits up to the alignment before the CRC.
            let pad_bits = header_end - HEADER_CRC_BITS - header_bits_so_far;
            if pad_bits > 0 {
                let mut left = pad_bits;
                while left > 0 {
                    let step = left.min(RESERVED_BITS_CHUNK);
                    let _ = r.read_bits(step, "Reserved")?;
                    left -= step;
                }
            }
            out.crc16 = r.read_bits(NCRC16EXTSSHEADER_BITS, "nCRC16ExtSSHeader")? as u16;
        }
        Ok(out)
    }

    /// The number of channels of the first asset, `nuTotalNumChs` (1..=256).
    pub fn channels(&self) -> Option<u16> {
        self.assets.first().map(|a| a.total_num_chs)
    }

    /// The maximum sample rate of the first asset in Hz (Table 7-9).
    pub fn sample_rate(&self) -> Option<u32> {
        self.assets.first().map(|a| a.max_sample_rate)
    }

    /// The PCM bit resolution of the first asset (`nuBitResolution`).
    pub fn bit_depth(&self) -> Option<u8> {
        self.assets.first().map(|a| a.bit_resolution)
    }

    /// Whether the first asset is lossless.
    pub fn is_lossless(&self) -> bool {
        self.assets.first().is_some_and(DtsHdAsset::is_lossless)
    }

    /// The frame duration in clock cycles (`nuExSSFrameDurationCode`), and the
    /// duration in seconds from the reference clock (Table 7-3).
    pub fn frame_duration_seconds(&self) -> Option<(u64, u32)> {
        let cycles = u64::from(self.frame_duration_code?);
        let hz = ref_clock_hz(self.ref_clock_code?)?;
        Some((cycles, hz))
    }
}

impl DtsHdAsset {
    fn parse(
        r: &mut BitReader,
        static_fields: bool,
        mix_metadata_enbl: bool,
        frame_duration_code: u32,
        bits4_exss_fsize: u32,
        mix_out_ch_mask: &[u16],
    ) -> Result<Self> {
        let mut out = Self {
            asset_descript_fsize: r.read_bits(NUASSETDESCRIPTFSIZE_BITS, "nuAssetDescriptFsize")?
                as u16
                + 1,
            asset_index: r.read_bits(NUASSETINDEX_BITS, "nuAssetIndex")? as u8,
            ..Self::default()
        };
        let mut one_to_one = false;
        let mut num_bits_sa_mask = 0usize;
        let mut num_spkr_remap_sets = 0u64;
        if static_fields {
            if r.read_flag("bAssetTypeDescrPresent")? {
                out.asset_type_descriptor =
                    Some(r.read_bits(NUASSETTYPEDESCRIPTOR_BITS, "nuAssetTypeDescriptor")? as u8);
            }
            if r.read_flag("bLanguageDescrPresent")? {
                out.language_descriptor =
                    Some(r.read_bits(LANGUAGEDESCRIPTOR_BITS, "LanguageDescriptor")? as u32);
            }
            if r.read_flag("bInfoTextPresent")? {
                let size = r.read_bits(NUINFOTEXTBYTESIZE_BITS, "nuInfoTextByteSize")? as usize + 1;
                let mut text = Vec::with_capacity(size.min(INFO_TEXT_CAPACITY_CAP));
                for _ in 0..size {
                    text.push(r.read_bits(INFOTEXTSTRING_BITS, "InfoTextString")? as u8);
                }
                out.info_text = Some(text);
            }
            out.bit_resolution = r.read_bits(NUBITRESOLUTION_BITS, "nuBitResolution")? as u8 + 1;
            out.max_sample_rate_code = r.read_bits(NUMAXSAMPLERATE_BITS, "nuMaxSampleRate")? as u8;
            out.max_sample_rate = max_sample_rate_hz(out.max_sample_rate_code);
            out.total_num_chs = r.read_bits(NUTOTALNUMCHS_BITS, "nuTotalNumChs")? as u16 + 1;
            one_to_one = r.read_flag("bOne2OneMapChannels2Speakers")?;
            out.one_to_one_map_channels_to_speakers = one_to_one;
            if one_to_one {
                if out.total_num_chs > EMBEDDED_STEREO_CHANNELS_MIN {
                    out.embedded_stereo_flag = r.read_flag("bEmbeddedStereoFlag")?;
                }
                if out.total_num_chs > EMBEDDED_SURROUND_MIN_CH {
                    out.embedded_six_ch_flag = r.read_flag("bEmbeddedSixChFlag")?;
                }
                let spkr_mask_enabled = r.read_flag("bSpkrMaskEnabled")?;
                if spkr_mask_enabled {
                    num_bits_sa_mask =
                        ((r.read_bits(NUNUMBITS4SAMASK_BITS, "nuNumBits4SAMask")? as usize + 1)
                            << MIX_OUT_MASK_SHIFT)
                            .min(SPEAKER_MASK_BITS_MAX);
                    out.spkr_activity_mask =
                        Some(r.read_bits(num_bits_sa_mask, "nuSpkrActivityMask")? as u16);
                }
                num_spkr_remap_sets = r.read_bits(NUNUMSPKRREMAPSETS_BITS, "nuNumSpkrRemapSets")?;
                for _ in 0..num_spkr_remap_sets {
                    let mask = r.read_bits(
                        if spkr_mask_enabled {
                            num_bits_sa_mask
                        } else {
                            0
                        },
                        "nuStndrSpkrLayoutMask",
                    )? as u32;
                    let speakers = speaker_mask_channels(mask);
                    let dec_channels = r.read_bits(NUNUMDECCH4REMAP_BITS, "nuNumDecCh4Remap")? + 1;
                    for _ in 0..speakers {
                        let remap_mask =
                            r.read_bits(dec_channels as usize, "nuRemapDecChMask")? as u32;
                        let coefs = remap_mask.count_ones();
                        for _ in 0..coefs {
                            let _ = r.read_bits(NUSPKRREMAPCODES_BITS, "nuSpkrRemapCodes")?;
                        }
                    }
                }
            } else {
                out.representation_type =
                    Some(r.read_bits(NUREPRESENTATIONTYPE_BITS, "nuRepresentationType")? as u8);
            }
        }
        let drc_coef_present = r.read_flag("bDRCCoefPresent")?;
        if drc_coef_present {
            out.drc_code = Some(r.read_bits(NUDRCCODE_BITS, "nuDRCCode")? as u8);
        }
        if r.read_flag("bDialNormPresent")? {
            out.dial_norm_code = Some(r.read_bits(NUDIALNORMCODE_BITS, "nuDialNormCode")? as u8);
        }
        if drc_coef_present && out.embedded_stereo_flag {
            out.drc_2ch_dmix_code =
                Some(r.read_bits(NUDRC2CHDMIXCODE_BITS, "nuDRC2ChDmixCode")? as u8);
        }
        let mix_metadata_present = if mix_metadata_enbl {
            r.read_flag("bMixMetadataPresent")?
        } else {
            false
        };
        if mix_metadata_present {
            let _external_mix = r.read_flag("bExternalMixFlag")?;
            let _ = r.read_bits(NUPOSTMIXGAINADJCODE_BITS, "nuPostMixGainAdjCode")?;
            let control_mixer_drc = r.read_bits(NUCONTROLMIXERDRC_BITS, "nuControlMixerDRC")?;
            if control_mixer_drc < MIXER_DRC_CUSTOM_CODE {
                let _ = r.read_bits(NULIMIT4EMBEDDEDDRC_BITS, "nuLimit4EmbeddedDRC")?;
            } else {
                let _ = r.read_bits(NUCUSTOMDRCCODE_BITS, "nuCustomDRCCode")?;
            }
            let per_ch = r.read_flag("bEnblPerChMainAudioScale")?;
            for &mask in mix_out_ch_mask {
                let channels = speaker_mask_channels(u32::from(mask));
                let count = if per_ch { channels } else { 1 };
                for _ in 0..count.max(1) {
                    let _ = r.read_bits(NUMAINAUDIOSCALECODE_BITS, "nuMainAudioScaleCode")?;
                }
            }
            let mut embedded = alloc::vec![u32::from(out.total_num_chs)];
            if out.embedded_six_ch_flag {
                embedded.push(EMBEDDED_SURROUND_CHANNELS);
            }
            if out.embedded_stereo_flag {
                embedded.push(EMBEDDED_STEREO_CHANNELS);
            }
            for &mask in mix_out_ch_mask {
                let mix_out_channels = speaker_mask_channels(u32::from(mask));
                for &channels in &embedded {
                    for _ in 0..channels {
                        let map_mask =
                            r.read_bits(mix_out_channels as usize, "nuMixMapMask")? as u32;
                        for _ in 0..map_mask.count_ones().min(MIX_OUT_CHANNELS_MAX) {
                            let _ = r.read_bits(NUMIXCOEFFS_BITS, "nuMixCoeffs")?;
                        }
                    }
                }
            }
        }
        let _ = (num_spkr_remap_sets, num_bits_sa_mask);
        out.coding_mode =
            DtsHdCodingMode::from_code(r.read_bits(NUCODINGMODE_BITS, "nuCodingMode")?);
        match out.coding_mode {
            DtsHdCodingMode::DtsHd => {
                let mask = r.read_bits(NUCOREEXTENSIONMASK_BITS, "nuCoreExtensionMask")? as u16;
                out.core_extension_mask = Some(mask);
                if mask & dts_hd_mask::EXSUB_STREAM_CORE != 0 {
                    out.ex_ss_core_fsize =
                        Some(r.read_bits(NUEXSSCOREFSIZE_BITS, "nuExSSCoreFsize")? as u32 + 1);
                    if r.read_flag("bExSSCoreSyncPresent")? {
                        let _ = r.read_bits(
                            NUEXSSCORESYNCDISTINFRAMES_BITS,
                            "nuExSSCoreSyncDistInFrames",
                        )?;
                    }
                }
                if mask & dts_hd_mask::EXSUB_STREAM_XBR != 0 {
                    out.ex_ss_xbr_fsize =
                        Some(r.read_bits(NUEXSSXBRFSIZE_BITS, "nuExSSXBRFsize")? as u32 + 1);
                }
                if mask & dts_hd_mask::EXSUB_STREAM_XXCH != 0 {
                    out.ex_ss_xxch_fsize =
                        Some(r.read_bits(NUEXSSXXCHFSIZE_BITS, "nuExSSXXCHFsize")? as u32 + 1);
                }
                if mask & dts_hd_mask::EXSUB_STREAM_X96 != 0 {
                    out.ex_ss_x96_fsize =
                        Some(r.read_bits(NUEXSSX96FSIZE_BITS, "nuExSSX96Fsize")? as u32 + 1);
                }
                if mask & dts_hd_mask::EXSUB_STREAM_LBR != 0 {
                    out.ex_ss_lbr_fsize =
                        Some(r.read_bits(NUEXSSLBRFSIZE_BITS, "nuExSSLBRFsize")? as u32 + 1);
                    if r.read_flag("bExSSLBRSyncPresent")? {
                        let _ = r.read_bits(
                            NUEXSSLBRSYNCDISTINFRAMES_BITS,
                            "nuExSSLBRSyncDistInFrames",
                        )?;
                    }
                }
                if mask & dts_hd_mask::EXSUB_STREAM_XLL != 0 {
                    Self::parse_xll(r, &mut out, bits4_exss_fsize)?;
                }
                if mask & dts_hd_mask::RESERVED_1 != 0 {
                    let _ = r.read_bits(IGNORE_BITS, "Ignore")?;
                }
                if mask & dts_hd_mask::RESERVED_2 != 0 {
                    let _ = r.read_bits(IGNORE_BITS, "Ignore")?;
                }
            }
            DtsHdCodingMode::Lossless => {
                Self::parse_xll(r, &mut out, bits4_exss_fsize)?;
            }
            DtsHdCodingMode::LowBitRate => {
                out.ex_ss_lbr_fsize =
                    Some(r.read_bits(NUEXSSLBRFSIZE_BITS, "nuExSSLBRFsize")? as u32 + 1);
                if r.read_flag("bExSSLBRSyncPresent")? {
                    let _ =
                        r.read_bits(NUEXSSLBRSYNCDISTINFRAMES_BITS, "nuExSSLBRSyncDistInFrames")?;
                }
            }
            DtsHdCodingMode::Auxiliary => {
                out.ex_ss_aux_fsize =
                    Some(r.read_bits(NUEXSSAUXFSIZE_BITS, "nuExSSAuxFsize")? as u32 + 1);
                out.aux_codec_id = Some(r.read_bits(NUAUXCODECID_BITS, "nuAuxCodecID")? as u8);
                if r.read_flag("bExSSAuxSyncPresent")? {
                    let _ =
                        r.read_bits(NUEXSSAUXSYNCDISTINFRAMES_BITS, "nuExSSAuxSyncDistInFrames")?;
                }
            }
        }
        let xll = out.coding_mode == DtsHdCodingMode::Lossless
            || (out.coding_mode == DtsHdCodingMode::DtsHd
                && out
                    .core_extension_mask
                    .is_some_and(|m| m & dts_hd_mask::EXSUB_STREAM_XLL != 0));
        if xll {
            out.dts_hd_stream_id =
                Some(r.read_bits(NUDTSHDSTREAMID_BITS, "nuDTSHDStreamID")? as u8);
        }
        if one_to_one && mix_metadata_enbl && !mix_metadata_present {
            let one_to_one_mixing = r.read_flag("bOnetoOneMixingFlag")?;
            if one_to_one_mixing {
                let per_ch = r.read_flag("bEnblPerChMainAudioScale")?;
                for &mask in mix_out_ch_mask {
                    let channels = speaker_mask_channels(u32::from(mask));
                    let count = if per_ch { channels } else { 1 };
                    for _ in 0..count.max(1) {
                        let _ = r.read_bits(NUMAINAUDIOSCALECODE_BITS, "nuMainAudioScaleCode")?;
                    }
                }
            }
        }
        out.decode_asset_in_secondary_decoder = r.read_flag("bDecodeAssetInSecondaryDecoder")?;
        if r.read_flag("bDRCMetadataRev2Present")? {
            let version = r.read_bits(DRCVERSION_REV2_BITS, "DRCversion_Rev2")? as u8;
            out.drc_version_rev2 = Some(version);
            let count = frame_duration_code / REV2_DRC_SAMPLES;
            for _ in 0..count {
                out.drc_coeff_rev2
                    .push(r.read_bits(DRCCOEFF_REV2_BITS, "DRCCoeff_Rev2")? as u8);
            }
        }
        Ok(out)
    }

    fn parse_xll(r: &mut BitReader, out: &mut Self, bits4_exss_fsize: u32) -> Result<()> {
        out.ex_ss_xll_fsize =
            Some(r.read_bits(bits4_exss_fsize as usize, "nuExSSXLLFsize")? as u32 + 1);
        if r.read_flag("bExSSXLLSyncPresent")? {
            let _ = r.read_bits(NUPEAKBRCNTRLBUFFSZKB_BITS, "nuPeakBRCntrlBuffSzkB")?;
            let bits_init_dec_dly = r.read_bits(NUBITSINITDECDLY_BITS, "nuBitsInitDecDly")? + 1;
            let _ = r.read_bits(bits_init_dec_dly as usize, "nuInitLLDecDlyFrames")?;
            let _ = r.read_bits(bits4_exss_fsize as usize, "nuExSSXLLSyncOffset")?;
        }
        Ok(())
    }
}

/// Find the first extension substream header (`SYNCEXTSSH`, 0x64582025) in an
/// elementary stream buffer: the byte offset of the sync word.
pub fn find_extension_substream_sync(data: &[u8]) -> Option<usize> {
    let needle = DTS_HD_SYNC_WORD.to_be_bytes();
    memchr::memmem::find(data, &needle)
}

/// Parse the first extension substream header found in `data`, if any.
pub fn parse_extension_substream(data: &[u8]) -> Result<Option<DtsHdExtensionSubstream>> {
    let Some(offset) = find_extension_substream_sync(data) else {
        return Ok(None);
    };
    DtsHdExtensionSubstream::parse(data, offset).map(Some)
}

impl DtsHdExtensionSubstream {
    /// `StreamConstruction` (Table E-2, page 282) of the stream this header
    /// describes, with `core_in_core_substream` saying whether the core
    /// substream precedes it. `None` when the components do not match a row of
    /// Table E-2 (StreamConstruction 0: the coding name defaults to `dtsh`).
    pub fn stream_construction(&self, core_in_core_substream: bool) -> Option<u8> {
        let asset = self.assets.first()?;
        let mask = asset.core_extension_mask.unwrap_or(0);
        let ex_xxch = mask & dts_hd_mask::EXSUB_STREAM_XXCH != 0;
        let ex_x96 = mask & dts_hd_mask::EXSUB_STREAM_X96 != 0;
        let ex_xbr = mask & dts_hd_mask::EXSUB_STREAM_XBR != 0;
        let ex_xll = mask & dts_hd_mask::EXSUB_STREAM_XLL != 0;
        let ex_core = mask & dts_hd_mask::EXSUB_STREAM_CORE != 0;
        let ex_lbr = asset.coding_mode == DtsHdCodingMode::LowBitRate
            || mask & dts_hd_mask::EXSUB_STREAM_LBR != 0;
        match (
            core_in_core_substream,
            ex_xll,
            ex_lbr,
            ex_core,
            ex_xbr,
            ex_xxch,
            ex_x96,
        ) {
            (false, true, ..) => Some(STREAM_CONSTRUCTION_XLL_ONLY),
            (false, false, true, ..) => Some(STREAM_CONSTRUCTION_LBR_ONLY),
            (false, false, false, true, false, false, false) => {
                Some(STREAM_CONSTRUCTION_CORE_IN_EXSS)
            }
            (false, false, false, true, false, true, false) => Some(STREAM_CONSTRUCTION_CORE_XXCH),
            (false, false, false, true, false, false, true) => Some(STREAM_CONSTRUCTION_CORE_XLL),
            (true, true, false, false, false, false, false) => {
                Some(STREAM_CONSTRUCTION_CORE_EXT_XLL)
            }
            (true, true, false, false, false, true, false) => None,
            (true, true, false, false, false, false, true) => {
                Some(STREAM_CONSTRUCTION_CORE_X96_XLL)
            }
            (true, false, false, false, true, false, false) => {
                Some(STREAM_CONSTRUCTION_CORE_EXT_XBR)
            }
            (true, false, false, false, true, true, false) => {
                Some(STREAM_CONSTRUCTION_CORE_EXT_XXCH_XBR)
            }
            (true, false, false, false, true, false, true) => {
                Some(STREAM_CONSTRUCTION_CORE_EXT_XXCH_X96)
            }
            (true, false, false, false, false, true, false) => {
                Some(STREAM_CONSTRUCTION_CORE_EXT_XXCH)
            }
            (true, false, false, false, false, false, true) => {
                Some(STREAM_CONSTRUCTION_CORE_EXT_X96)
            }
            _ => None,
        }
    }

    /// `FrameDuration` code of the `ddts` box (0 = 512 ... 3 = 4096 samples at
    /// `sampling_frequency`), from the frame duration in clock cycles of the
    /// reference clock (Table 7-3) and `sampling_frequency` (Table 7-9).
    pub fn ddts_frame_duration(&self, sampling_frequency: u32) -> Option<u8> {
        let (cycles, clock) = self.frame_duration_seconds()?;
        let samples = u64::from(sampling_frequency) * cycles / u64::from(clock);
        let code = match samples {
            512 => 0,
            1024 => 1,
            2048 => 2,
            4096 => 3,
            _ => return None,
        };
        Some(code)
    }
}

#[cfg(feature = "isobmff")]
impl DtsHdExtensionSubstream {
    /// The `ddts` box of a DTS-HD stream (ETSI TS 102 114 Annex E.2.2.3) from
    /// this extension substream header and the core frame before it:
    /// `DTSSamplingFrequency` is the maximum sampling frequency of the stream
    /// (core and asset, page 281), `pcmSampleDepth` the asset's
    /// `nuBitResolution`, `FrameDuration` from the extension substream's frame
    /// duration, `StreamConstruction` from Table E-2, `ChannelLayout` the
    /// asset's speaker activity mask (Table 7-10), `MultiAssetFlag` when the
    /// substream carries more than one asset (page 281).
    pub fn into_ddts(
        &self,
        core: &crate::dts_core::DtsCoreFrameInfo,
    ) -> isobmff::dts::DtsSpecificBox {
        let mut ddts = core.into_ddts();
        let asset = self.assets.first();
        if let Some(asset) = asset {
            let sampling = ddts.dts_sampling_frequency.max(asset.max_sample_rate);
            ddts.dts_sampling_frequency = sampling;
            if matches!(
                asset.bit_resolution,
                PCM_SAMPLE_DEPTH_16 | PCM_SAMPLE_DEPTH_24
            ) {
                ddts.pcm_sample_depth = asset.bit_resolution;
            }
            if let Some(code) = self.ddts_frame_duration(sampling) {
                ddts.frame_duration = code;
            }
            if let Some(construction) = self.stream_construction(true) {
                ddts.stream_construction = construction;
            }
            if let Some(mask) = asset.spkr_activity_mask {
                ddts.channel_layout = mask;
            }
            ddts.stereo_downmix = asset.embedded_stereo_flag;
            ddts.multi_asset_flag = self.num_assets > 1;
        }
        ddts
    }
}

impl DtsHdAsset {
    /// `asset_descript_fsize`.
    pub fn asset_descript_fsize(&self) -> u16 {
        self.asset_descript_fsize
    }
    /// `asset_index`.
    pub fn asset_index(&self) -> u8 {
        self.asset_index
    }
    /// `asset_type_descriptor`.
    pub fn asset_type_descriptor(&self) -> Option<u8> {
        self.asset_type_descriptor
    }
    /// `language_descriptor`.
    pub fn language_descriptor(&self) -> Option<u32> {
        self.language_descriptor
    }
    /// `info_text`.
    pub fn info_text(&self) -> &Option<Vec<u8>> {
        &self.info_text
    }
    /// `bit_resolution`.
    pub fn bit_resolution(&self) -> u8 {
        self.bit_resolution
    }
    /// `max_sample_rate_code`.
    pub fn max_sample_rate_code(&self) -> u8 {
        self.max_sample_rate_code
    }
    /// `max_sample_rate`.
    pub fn max_sample_rate(&self) -> u32 {
        self.max_sample_rate
    }
    /// `total_num_chs`.
    pub fn total_num_chs(&self) -> u16 {
        self.total_num_chs
    }
    /// `one_to_one_map_channels_to_speakers`.
    pub fn one_to_one_map_channels_to_speakers(&self) -> bool {
        self.one_to_one_map_channels_to_speakers
    }
    /// `embedded_stereo_flag`.
    pub fn embedded_stereo_flag(&self) -> bool {
        self.embedded_stereo_flag
    }
    /// `embedded_six_ch_flag`.
    pub fn embedded_six_ch_flag(&self) -> bool {
        self.embedded_six_ch_flag
    }
    /// `spkr_activity_mask`.
    pub fn spkr_activity_mask(&self) -> Option<u16> {
        self.spkr_activity_mask
    }
    /// `representation_type`.
    pub fn representation_type(&self) -> Option<u8> {
        self.representation_type
    }
    /// `drc_code`.
    pub fn drc_code(&self) -> Option<u8> {
        self.drc_code
    }
    /// `dial_norm_code`.
    pub fn dial_norm_code(&self) -> Option<u8> {
        self.dial_norm_code
    }
    /// `drc_2ch_dmix_code`.
    pub fn drc_2ch_dmix_code(&self) -> Option<u8> {
        self.drc_2ch_dmix_code
    }
    /// `coding_mode`.
    pub fn coding_mode(&self) -> DtsHdCodingMode {
        self.coding_mode
    }
    /// `core_extension_mask`.
    pub fn core_extension_mask(&self) -> Option<u16> {
        self.core_extension_mask
    }
    /// `ex_ss_core_fsize`.
    pub fn ex_ss_core_fsize(&self) -> Option<u32> {
        self.ex_ss_core_fsize
    }
    /// `ex_ss_xbr_fsize`.
    pub fn ex_ss_xbr_fsize(&self) -> Option<u32> {
        self.ex_ss_xbr_fsize
    }
    /// `ex_ss_xxch_fsize`.
    pub fn ex_ss_xxch_fsize(&self) -> Option<u32> {
        self.ex_ss_xxch_fsize
    }
    /// `ex_ss_x96_fsize`.
    pub fn ex_ss_x96_fsize(&self) -> Option<u32> {
        self.ex_ss_x96_fsize
    }
    /// `ex_ss_lbr_fsize`.
    pub fn ex_ss_lbr_fsize(&self) -> Option<u32> {
        self.ex_ss_lbr_fsize
    }
    /// `ex_ss_xll_fsize`.
    pub fn ex_ss_xll_fsize(&self) -> Option<u32> {
        self.ex_ss_xll_fsize
    }
    /// `ex_ss_aux_fsize`.
    pub fn ex_ss_aux_fsize(&self) -> Option<u32> {
        self.ex_ss_aux_fsize
    }
    /// `aux_codec_id`.
    pub fn aux_codec_id(&self) -> Option<u8> {
        self.aux_codec_id
    }
    /// `dts_hd_stream_id`.
    pub fn dts_hd_stream_id(&self) -> Option<u8> {
        self.dts_hd_stream_id
    }
    /// `decode_asset_in_secondary_decoder`.
    pub fn decode_asset_in_secondary_decoder(&self) -> bool {
        self.decode_asset_in_secondary_decoder
    }
    /// `drc_version_rev2`.
    pub fn drc_version_rev2(&self) -> Option<u8> {
        self.drc_version_rev2
    }
    /// `drc_coeff_rev2`.
    pub fn drc_coeff_rev2(&self) -> &[u8] {
        &self.drc_coeff_rev2
    }
}

impl DtsHdExtensionSubstream {
    /// `sync_word`.
    pub fn sync_word(&self) -> u32 {
        self.sync_word
    }
    /// `user_defined_bits`.
    pub fn user_defined_bits(&self) -> u8 {
        self.user_defined_bits
    }
    /// `ext_ss_index`.
    pub fn ext_ss_index(&self) -> u8 {
        self.ext_ss_index
    }
    /// `header_size_type`.
    pub fn header_size_type(&self) -> bool {
        self.header_size_type
    }
    /// `ext_ss_header_size`.
    pub fn ext_ss_header_size(&self) -> u16 {
        self.ext_ss_header_size
    }
    /// `ext_ss_fsize`.
    pub fn ext_ss_fsize(&self) -> u32 {
        self.ext_ss_fsize
    }
    /// `static_fields_present`.
    pub fn static_fields_present(&self) -> bool {
        self.static_fields_present
    }
    /// `ref_clock_code`.
    pub fn ref_clock_code(&self) -> Option<u8> {
        self.ref_clock_code
    }
    /// `frame_duration_code`.
    pub fn frame_duration_code(&self) -> Option<u32> {
        self.frame_duration_code
    }
    /// `timestamp`.
    pub fn timestamp(&self) -> Option<u64> {
        self.timestamp
    }
    /// `num_audio_presnt`.
    pub fn num_audio_presnt(&self) -> u8 {
        self.num_audio_presnt
    }
    /// `num_assets`.
    pub fn num_assets(&self) -> u8 {
        self.num_assets
    }
    /// `active_ex_ss_mask`.
    pub fn active_ex_ss_mask(&self) -> &[u8] {
        &self.active_ex_ss_mask
    }
    /// `active_asset_mask`.
    pub fn active_asset_mask(&self) -> &[Vec<u8>] {
        &self.active_asset_mask
    }
    /// `mix_metadata_enbl`.
    pub fn mix_metadata_enbl(&self) -> bool {
        self.mix_metadata_enbl
    }
    /// `mix_out_ch_mask`.
    pub fn mix_out_ch_mask(&self) -> &[u16] {
        &self.mix_out_ch_mask
    }
    /// `asset_fsize`.
    pub fn asset_fsize(&self) -> &[u32] {
        &self.asset_fsize
    }
    /// `assets`.
    pub fn assets(&self) -> &[DtsHdAsset] {
        &self.assets
    }
    /// `bc_core_present`.
    pub fn bc_core_present(&self) -> &[bool] {
        &self.bc_core_present
    }
    /// `crc16`.
    pub fn crc16(&self) -> u16 {
        self.crc16
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_fixtures::bits::BitWriter;

    /// A synthetic extension substream header (Table 7-2, pages 96-97) with one
    /// 96 kHz / 24-bit / 6-channel lossless asset (Tables 7-5 to 7-7),
    /// hand-built from the syntax: `bHeaderSizeType` 0, `nuBits4ExSSFsize` 16.
    /// `header_size` is written with the size the header body gives it; the
    /// asset descriptor states its own 9-byte size and is zero padded to it.
    pub(super) fn header_with_size() -> Vec<u8> {
        let header_bits = {
            let mut w = BitWriter::new();
            w.u(32, u64::from(DTS_HD_SYNC_WORD))
                .u(8, 0x5A)
                .u(2, 0)
                .u(1, 0)
                .u(8, 0)
                .u(16, 0x27);
            write_after_header_size(&mut w);
            w.bit_len()
        };
        let size_bytes = header_bits.div_ceil(8);
        let mut w = BitWriter::new();
        w.u(32, u64::from(DTS_HD_SYNC_WORD));
        w.u(8, 0x5A); // UserDefinedBits
        w.u(2, 0); // nExtSSIndex
        w.u(1, 0); // bHeaderSizeType = 0 -> 8/16-bit sizes
        w.u(8, (size_bytes - 1) as u64); // nuExtSSHeaderSize
        write_after_header_size(&mut w);
        w.align_zero();
        w.u(16, 0); // nCRC16ExtSSHeader
        w.finish()
    }

    fn write_after_header_size(w: &mut BitWriter) {
        w.u(16, 0x27); // nuExtSSFsize = 0x28
        w.u(1, 1); // bStaticFieldsPresent
        w.u(2, 2); // nuRefClockCode = 48 kHz
        w.u(3, 1); // nuExSSFrameDurationCode = 512 * 2 = 1024
        w.u(1, 0); // bTimeStampFlag
        w.u(3, 0); // nuNumAudioPresnt = 1
        w.u(3, 0); // nuNumAssets = 1
        w.u(1, 1); // nuActiveExSSMask[0]
        w.u(8, 0x01); // nuActiveAssetMask[0][0]
        w.u(1, 0); // bMixMetadataEnbl
        w.u(16, 0x0FFF); // nuAssetFsize[0] = 0x1000
        // Asset descriptor, Table 7-5.
        w.u(9, 9); // nuAssetDescriptFsize = 10 bytes (with Reserved and the zero pad)
        w.u(3, 0); // nuAssetIndex
        w.u(1, 0); // bAssetTypeDescrPresent
        w.u(1, 0); // bLanguageDescrPresent
        w.u(1, 0); // bInfoTextPresent
        w.u(5, 23); // nuBitResolution = 24
        w.u(4, 13); // nuMaxSampleRate = 96000 (Table 7-9)
        w.u(8, 5); // nuTotalNumChs = 6
        w.u(1, 1); // bOne2OneMapChannels2Speakers
        w.u(1, 0); // bEmbeddedStereoFlag (channels > 2)
        // total channels 6 is not > 6: bEmbeddedSixChFlag is not present
        w.u(1, 0); // bSpkrMaskEnabled
        w.u(3, 0); // nuNumSpkrRemapSets
        // Dynamic metadata, Table 7-6.
        w.u(1, 0); // bDRCCoefPresent
        w.u(1, 1); // bDialNormPresent
        w.u(5, 16); // nuDialNormCode = 16
        // bMixMetadataPresent is absent (bMixMetadataEnbl 0).
        // Decoder navigation, Table 7-7: nuCodingMode 1 = lossless only.
        w.u(2, 1); // nuCodingMode
        w.u(16, 0x001F); // nuExSSXLLFsize = 0x20 (nuBits4ExSSFsize 16)
        w.u(1, 0); // bExSSXLLSyncPresent
        w.u(3, 2); // nuDTSHDStreamID
        w.u(1, 0); // bDecodeAssetInSecondaryDecoder
        w.u(1, 0); // bDRCMetadataRev2Present
        w.u(4, 0xF); // Reserved (Table 7-7), inside the descriptor size
        w.u(3, 0); // ZeroPadForFsize (Table 7-7)
        w.u(1, 0); // bBcCorePresent[0]
    }

    #[test]
    fn ddts_carries_the_extension_substream_values() {
        let bytes = header_with_size();
        let exss = DtsHdExtensionSubstream::parse(&bytes, 0).expect("parse the header");
        // Table E-2: core + extension XLL = StreamConstruction 14 (dtsh).
        let mut asset = exss.assets[0].clone();
        asset.core_extension_mask = Some(dts_hd_mask::EXSUB_STREAM_XLL);
        asset.coding_mode = DtsHdCodingMode::DtsHd;
        let mut exss = exss;
        exss.assets[0] = asset;
        assert_eq!(exss.stream_construction(true), Some(14));
        assert_eq!(exss.ddts_frame_duration(96_000), Some(2));
        // 1024 cycles of the 48 kHz reference clock at 96 kHz = 2048 samples.
        assert_eq!(exss.ddts_frame_duration(48_000), Some(1));
    }

    #[test]
    fn extension_substream_header_reads_the_asset_facts() {
        let bytes = header_with_size();
        let exss = DtsHdExtensionSubstream::parse(&bytes, 0).expect("parse the header");
        assert_eq!(exss.sync_word, DTS_HD_SYNC_WORD);
        assert_eq!(exss.asset_fsize, alloc::vec![0x1000]);
        assert_eq!(exss.channels(), Some(6));
        assert_eq!(exss.sample_rate(), Some(96_000));
        assert_eq!(exss.bit_depth(), Some(24));
        assert!(exss.is_lossless());
        assert_eq!(exss.frame_duration_seconds(), Some((1024, 48_000)));
        assert_eq!(exss.bc_core_present(), [false]);
        let asset = &exss.assets[0];
        assert_eq!(asset.asset_descript_fsize, 10);
        assert_eq!(asset.dial_norm_code, Some(16));
        assert_eq!(asset.coding_mode, DtsHdCodingMode::Lossless);
        assert_eq!(asset.dts_hd_stream_id, Some(2));
        assert_eq!(asset.ex_ss_xll_fsize, Some(0x20));
    }
}
