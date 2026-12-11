//! H.222.0 §2.4.2 T-STD main buffers: Bsys, the audio Bn, and the video
//! MBn/EBn pair.
//!
//! Reference transcription:
//! `private/specs-verified/itu/h222/h222-0-2023-08-2.4.2-tstd.md` (H.222.0
//! §2.4.2.3 to §2.4.2.7), with the extension clauses
//! `h222-0-2023-08-2.14.3-avc-tstd.md` (§2.14.3.1),
//! `h222-0-2023-08-2.17.2-hevc-tstd.md` (§2.17.2),
//! `h222-0-2023-08-2.23.2-vvc-tstd.md` (§2.23.2) and
//! `h222-0-2023-08-2.11-14496-tstd.md` (§2.11.2.2, ISO/IEC 14496-3 audio).
//! The DVB AC-3/Enhanced AC-3 and DTS main buffers are the values ETSI TS
//! 101 154 V2.10.1 §4.1.6.11 recommends (`private/specs/etsi_ts_101_154_v02.10.01_av_coding_in_dvb.pdf`).
//!
//! The model is sans-IO. Every time it is given is a time on the program's
//! system time clock (the `t(i)` and `tdn(j)` of §2.4.2.1), which the caller
//! reconstructs from PCR ([`crate::ConformanceMonitor`] does so with
//! equations 2-4 and 2-5). [`Tstd::advance_to`] removes every access unit
//! whose decoding time has passed, at that decoding time, whether or not any
//! byte arrives then, so a late access unit is found at `tdn(j)`.
//!
//! What the model covers:
//! - MBn -> EBn by the leak method at Rbxn, PES header bytes discarded as the
//!   following payload byte leaves MBn, no transfer while EBn is full.
//! - Removal of each access unit from EBn or Bn at its own `tdn(j)`; EBn holds
//!   payload only, Bn holds the access unit with its PES headers.
//! - Overflow of Bsys, Bn and MBn; underflow of EBn and Bn; the one-second
//!   MBn empty rule (MPEG-2 video, leak method); the per-stream data-delay
//!   limit (1 s, 10 s for ISO/IEC 14496, H.264, H.265 and H.266 data, 60 s
//!   for still pictures), measured from the first byte of each access unit.
//!
//! What it does not, each reported as [`Event::Unmodelled`] with a typed
//! reason or documented here:
//! - TBn and TBsys are the monitor's own model (`crate::tstd`); bytes enter
//!   MBn, Bn and Bsys here when their packet is complete.
//! - The `vbv_delay` method (equation 2-6) and HRD-managed transfer
//!   ([`Unmodelled::VbvDelayMethod`], [`Unmodelled::HrdScheme`]).
//! - The delayed removal of trick-mode B pictures ([`Unmodelled::TrickMode`]);
//!   an access unit flagged for trick mode may underflow.
//! - Each [`Tstd::begin_access_unit`] call is one access unit. The monitor
//!   opens one per PES packet for video and one per coded frame for MPEG-1/2
//!   audio, AC-3/Enhanced AC-3 and DTS, with each frame's decoding time
//!   carried on from the PES packet's PTS. ADTS and ISO/IEC 14496-3 audio
//!   are one access unit per PES packet.
//! - After an underflow the access unit is removed as soon as it is complete,
//!   as the low-delay re-examination of §2.4.2.4 does, instead of at
//!   two-field intervals.
//!
//! The codec level tables (Rmax, VBVmax, MaxBR, MaxCPB, CpbNalFactor,
//! BrNalFactor) are not in H.222.0 and are **caller-supplied** in
//! [`LevelValues`]; no size or rate is guessed.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_core::units::NANOS_PER_SEC;
use mpeg_ts::pid::Pid;

/// Bits per byte (H.222.0 §2.4.2.4 Note 2).
const BITS_PER_BYTE: u64 = broadcast_core::units::BITS_PER_BYTE as u64;
/// Note 2 of §2.4.2.4: bytes = (bits + 7) / 8.
const BITS_ROUND_UP: u64 = BITS_PER_BYTE - 1;
/// PID 0x0000, reported as the PID of Bsys findings.
const PID_SYSTEM: Pid = Pid::from_const(0x0000);

/// Bytes in the system buffer Bsys (H.222.0 §2.4.2.4).
pub const BS_SYS_SIZE: u64 = 1536;
/// Bytes in Bn for "other audio" (H.222.0 §2.4.2.4).
pub const BS_AUDIO_SIZE: u64 = 3584;
/// Bytes in Bn for 1..2-channel ADTS or ISO/IEC 14496-3 audio (§2.4.2.4,
/// §2.11.2.2).
pub const BS_ADTS_STEREO_SIZE: u64 = 3584;
/// Bytes in Bn for 3..8 channels (§2.4.2.4, §2.11.2.2).
pub const BS_ADTS_SURROUND_SIZE: u64 = 8976;
/// Bytes in Bn for 9..12 channels (§2.4.2.4, §2.11.2.2).
pub const BS_ADTS_MULTI_SIZE: u64 = 12804;
/// Bytes in Bn for 13..48 channels (§2.4.2.4, §2.11.2.2).
pub const BS_ADTS_WIDE_SIZE: u64 = 51216;
/// Bytes in Bn for AC-3 and Enhanced AC-3 in DVB: the value ETSI TS 101 154
/// §4.1.6.11 recommends ("It is recommended that ..."), not an H.222.0
/// requirement.
pub const BS_DVB_AC3_SIZE: u64 = 5696;
/// Bytes in Bn for DTS in DVB: the value ETSI TS 101 154 §4.1.6.11
/// recommends.
pub const BS_DVB_DTS_SIZE: u64 = 9088;
/// Highest channel count of the 1..2 row of the BSn table (§2.4.2.4).
const CHANNELS_STEREO_MAX: u8 = 2;
/// Highest channel count of the 3..8 row (§2.4.2.4).
const CHANNELS_SURROUND_MAX: u8 = 8;
/// Highest channel count of the 9..12 row (§2.4.2.4).
const CHANNELS_MULTI_MAX: u8 = 12;
/// Highest channel count of the 13..48 row (§2.4.2.4).
const CHANNELS_WIDE_MAX: u8 = 48;
/// Rsys floor: 80 000 bit/s (H.222.0 §2.4.2.4 equation 2-7).
pub const RSYS_FLOOR_BPS: u64 = 80_000;
/// Divisor of `transport_rate × 8` in equation 2-7.
pub const RSYS_TRANSPORT_DIVISOR: u64 = 500;
/// Rbxn = 1200 × MaxBR and EBSn = 1200 × MaxCPB for H.264 (H.222.0
/// §2.14.3.1): the NAL factor applied to the Table A-1 values.
pub const AVC_NAL_FACTOR: u64 = 1200;
/// BSmux and BSoh use at least 2 000 000 bit/s for H.264/H.265/H.266
/// (H.222.0 §2.14.3.1, §2.17.2, §2.23.2).
pub const OVERHEAD_FLOOR_BPS: u64 = 2_000_000;
/// BSmux = 0.004 s × rate: 4 000 µs (H.222.0 §2.4.2.4).
pub const BSMUX_MICROS: u64 = 4_000;
/// BSoh = (1/750) s × rate (H.222.0 §2.4.2.4).
pub const BSOH_DENOMINATOR: u64 = 750;
/// Microseconds per second, for BSmux.
const MICROS_PER_SEC: u64 = broadcast_core::units::MICROS_PER_SEC;
/// 1.05 = 21/20, the High and High-1440 level Rbxn factor (§2.4.2.4).
const HIGH_LEVEL_RBX_NUMERATOR: u64 = 21;
const HIGH_LEVEL_RBX_DENOMINATOR: u64 = 20;
/// Data-delay limit, one second (H.222.0 §2.4.2.7).
pub const DELAY_LIMIT: Duration = Duration::from_secs(1);
/// Still-picture data-delay limit, 60 s (H.222.0 §2.4.2.7).
pub const STILL_PICTURE_DELAY_LIMIT: Duration = Duration::from_secs(60);
/// ISO/IEC 14496, H.264, H.265 and H.266 data-delay limit, 10 s (H.222.0
/// §2.4.2.7, §2.14.3.1, §2.17.2).
pub const EXTENDED_DELAY_LIMIT: Duration = Duration::from_secs(10);
/// Interval of the MBn "shall empty at least once every second" rule
/// (H.222.0 §2.4.2.7).
pub const MBN_EMPTY_INTERVAL: Duration = Duration::from_secs(1);
/// `vbv_delay` value meaning "not coded" (H.222.0 §2.4.2.4).
pub const VBV_DELAY_NOT_CODED: u16 = 0xFFFF;

/// Video coding whose H.222.0 T-STD clause sizes MBn and EBn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum VideoCoding {
    /// H.262 | ISO/IEC 13818-2 video (H.222.0 §2.4.2.4).
    Mpeg2,
    /// H.264 | ISO/IEC 14496-10 video, Annex A profiles (H.222.0 §2.14.3.1).
    Avc,
    /// Single-layer H.265 | ISO/IEC 23008-2 video (H.222.0 §2.17.2).
    Hevc,
    /// H.266 | ISO/IEC 23090-3 video (H.222.0 §2.23.2).
    Vvc,
}
broadcast_core::impl_spec_display!(VideoCoding);

impl VideoCoding {
    /// Stable label for this coding.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mpeg2 => "mpeg2",
            Self::Avc => "avc",
            Self::Hevc => "hevc",
            Self::Vvc => "vvc",
        }
    }
}

/// Audio coding whose buffer size Bn applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum AudioCoding {
    /// ISO/IEC 11172-3 or 13818-3 audio: "other audio", 3584 bytes
    /// (H.222.0 §2.4.2.4).
    MpegAudio,
    /// ISO/IEC 13818-7 ADTS: the BSn row for the channel count (§2.4.2.4).
    Adts,
    /// ISO/IEC 14496-3 audio (LATM or raw): the BSn row for the channel
    /// count and the 10 s delay limit (§2.11.2.2, §2.4.2.7).
    Mpeg4Audio,
    /// AC-3 or Enhanced AC-3 in DVB: 5696 bytes, recommended by ETSI TS 101
    /// 154 §4.1.6.11.
    DvbAc3,
    /// DTS in DVB: 9088 bytes, recommended by ETSI TS 101 154 §4.1.6.11.
    DvbDts,
}
broadcast_core::impl_spec_display!(AudioCoding);

impl AudioCoding {
    /// Stable label for this coding.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::MpegAudio => "mpeg_audio",
            Self::Adts => "adts",
            Self::Mpeg4Audio => "mpeg4_audio",
            Self::DvbAc3 => "dvb_ac3",
            Self::DvbDts => "dvb_dts",
        }
    }
}

/// Whether a stream is decoded through MBn/EBn (video) or Bn (audio).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum StreamKind {
    /// A video stream with the given coding.
    Video(VideoCoding),
    /// An audio stream with the given coding.
    Audio(AudioCoding),
}
broadcast_core::impl_spec_display!(StreamKind);

impl StreamKind {
    /// Stable label for this kind.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Video(_) => "video",
            Self::Audio(_) => "audio",
        }
    }
}

/// Which T-STD buffer a finding concerns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Buffer {
    /// System-information buffer Bsys (H.222.0 §2.4.2.4).
    Bsys,
    /// Audio main buffer Bn (H.222.0 §2.4.2.4).
    Bn,
    /// Video multiplexing buffer MBn (H.222.0 §2.4.2.4).
    Mbn,
    /// Video elementary-stream buffer EBn (H.222.0 §2.4.2.4).
    Ebn,
}
broadcast_core::impl_spec_display!(Buffer);

impl Buffer {
    /// Stable label for this buffer.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Bsys => "Bsys",
            Self::Bn => "Bn",
            Self::Mbn => "MBn",
            Self::Ebn => "EBn",
        }
    }
}

/// Caller-supplied codec level values that H.222.0 does not carry.
///
/// There is no default: a value the caller does not know stays `None`, and a
/// stream that needs it is reported as [`Event::Unmodelled`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct LevelValues {
    /// `Rmax[profile, level]`, H.262 Table 8-13, in bit/s.
    pub mpeg2_rmax_bps: Option<u64>,
    /// `VBVmax[profile, level]`, H.262 Table 8-14, in bits.
    pub mpeg2_vbvmax_bits: Option<u64>,
    /// `MaxBR` of H.264 Table A-1 as tabulated (units of 1000 bit/s for the
    /// VCL); H.222.0 §2.14.3.1 multiplies it by [`AVC_NAL_FACTOR`] to bit/s.
    pub avc_max_br: Option<u64>,
    /// `MaxCPB` of H.264 Table A-1 as tabulated (units of 1000 bits for the
    /// VCL); H.222.0 §2.14.3.1 multiplies it by [`AVC_NAL_FACTOR`] to bits.
    pub avc_max_cpb: Option<u64>,
    /// `MaxBR[tier, level]` of H.265 Annex A as tabulated; multiplied by
    /// `hevc_br_nal_factor` to bit/s (H.222.0 §2.17.2).
    pub hevc_max_br: Option<u64>,
    /// `MaxCPB[tier, level]` of H.265 Annex A as tabulated; multiplied by
    /// `hevc_cpb_nal_factor` to bits (H.222.0 §2.17.2).
    pub hevc_max_cpb: Option<u64>,
    /// CpbNalFactor of H.265 Annex A for the stream's profile.
    pub hevc_cpb_nal_factor: Option<u64>,
    /// BrNalFactor of H.265 Annex A for the stream's profile.
    pub hevc_br_nal_factor: Option<u64>,
    /// `MaxBR[tier, level]` of H.266 Annex A as tabulated; multiplied by
    /// `vvc_br_nal_factor` to bit/s (H.222.0 §2.23.2).
    pub vvc_max_br: Option<u64>,
    /// `MaxCPB[tier, level]` of H.266 Annex A as tabulated; multiplied by
    /// `vvc_cpb_nal_factor` to bits (H.222.0 §2.23.2).
    pub vvc_max_cpb: Option<u64>,
    /// CpbNalFactor of H.266 Annex A for the stream's profile.
    pub vvc_cpb_nal_factor: Option<u64>,
    /// BrNalFactor of H.266 Annex A for the stream's profile.
    pub vvc_br_nal_factor: Option<u64>,
}

impl LevelValues {
    /// All level values unknown.
    #[must_use]
    pub const fn unknown() -> Self {
        Self {
            mpeg2_rmax_bps: None,
            mpeg2_vbvmax_bits: None,
            avc_max_br: None,
            avc_max_cpb: None,
            hevc_max_br: None,
            hevc_max_cpb: None,
            hevc_cpb_nal_factor: None,
            hevc_br_nal_factor: None,
            vvc_max_br: None,
            vvc_max_cpb: None,
            vvc_cpb_nal_factor: None,
            vvc_br_nal_factor: None,
        }
    }

    /// Set the H.262 `Rmax` (bit/s) and `VBVmax` (bits).
    #[must_use]
    pub const fn with_mpeg2(mut self, rmax_bps: u64, vbvmax_bits: u64) -> Self {
        self.mpeg2_rmax_bps = Some(rmax_bps);
        self.mpeg2_vbvmax_bits = Some(vbvmax_bits);
        self
    }

    /// Set the H.264 Table A-1 `MaxBR` and `MaxCPB` as tabulated.
    #[must_use]
    pub const fn with_avc(mut self, max_br: u64, max_cpb: u64) -> Self {
        self.avc_max_br = Some(max_br);
        self.avc_max_cpb = Some(max_cpb);
        self
    }

    /// Set the H.265 Annex A `MaxBR`, `MaxCPB`, CpbNalFactor and BrNalFactor.
    #[must_use]
    pub const fn with_hevc(
        mut self,
        max_br: u64,
        max_cpb: u64,
        cpb_nal_factor: u64,
        br_nal_factor: u64,
    ) -> Self {
        self.hevc_max_br = Some(max_br);
        self.hevc_max_cpb = Some(max_cpb);
        self.hevc_cpb_nal_factor = Some(cpb_nal_factor);
        self.hevc_br_nal_factor = Some(br_nal_factor);
        self
    }

    /// Set the H.266 Annex A `MaxBR`, `MaxCPB`, CpbNalFactor and BrNalFactor.
    #[must_use]
    pub const fn with_vvc(
        mut self,
        max_br: u64,
        max_cpb: u64,
        cpb_nal_factor: u64,
        br_nal_factor: u64,
    ) -> Self {
        self.vvc_max_br = Some(max_br);
        self.vvc_max_cpb = Some(max_cpb);
        self.vvc_cpb_nal_factor = Some(cpb_nal_factor);
        self.vvc_br_nal_factor = Some(br_nal_factor);
        self
    }
}

/// One stream's T-STD parameters, each from the wire or the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StreamConfig {
    /// Elementary PID.
    pub pid: Pid,
    /// Video or audio, with its coding.
    pub kind: StreamKind,
    /// Still-picture video: 60 s data-delay limit (H.222.0 §2.4.2.7).
    pub still_picture: bool,
    /// Audio channel count for the ADTS / ISO/IEC 14496-3 BSn table.
    pub audio_channels: Option<u8>,
    /// `vbv_buffer_size` of the H.262 sequence header, in bits.
    pub vbv_buffer_size_bits: Option<u64>,
    /// `cpb_size` from the H.264/H.265/H.266 NAL HRD parameters, in bits.
    pub cpb_size_bits: Option<u64>,
    /// `Res`, the H.262 sequence-header bit rate, in bit/s (High and
    /// High-1440 level Rbxn only).
    pub es_rate_bps: Option<u64>,
    /// An STD descriptor (H.222.0 §2.6.32) is present for the stream.
    pub std_descriptor_present: bool,
    /// The STD descriptor's `leak_valid_flag`.
    pub leak_valid: bool,
    /// H.262 High or High-1440 level: MBSn and Rbxn take the high-level forms.
    pub mpeg2_high_level: bool,
    /// A `vbv_delay` value coded in the video stream
    /// ([`VBV_DELAY_NOT_CODED`] means not coded).
    pub vbv_delay: Option<u16>,
    /// `low_delay` / `low_delay_hrd_flag`: EBn may underflow.
    pub low_delay: bool,
    /// A timing and HRD descriptor sets `hrd_management_valid_flag`.
    pub hrd_management: bool,
    /// The caller's level table.
    pub levels: LevelValues,
}

impl StreamConfig {
    /// A video stream with no coded sizes known.
    #[must_use]
    pub const fn video(pid: Pid, coding: VideoCoding) -> Self {
        Self::new(pid, StreamKind::Video(coding))
    }

    /// An audio stream with no channel count known.
    #[must_use]
    pub const fn audio(pid: Pid, coding: AudioCoding) -> Self {
        Self::new(pid, StreamKind::Audio(coding))
    }

    const fn new(pid: Pid, kind: StreamKind) -> Self {
        Self {
            pid,
            kind,
            still_picture: false,
            audio_channels: None,
            vbv_buffer_size_bits: None,
            cpb_size_bits: None,
            es_rate_bps: None,
            std_descriptor_present: false,
            leak_valid: false,
            mpeg2_high_level: false,
            vbv_delay: None,
            low_delay: false,
            hrd_management: false,
            levels: LevelValues::unknown(),
        }
    }

    /// Set the H.262 `vbv_buffer_size` in bits.
    #[must_use]
    pub const fn with_vbv_buffer_size_bits(mut self, bits: u64) -> Self {
        self.vbv_buffer_size_bits = Some(bits);
        self
    }

    /// Set the HRD `cpb_size` in bits.
    #[must_use]
    pub const fn with_cpb_size_bits(mut self, bits: u64) -> Self {
        self.cpb_size_bits = Some(bits);
        self
    }

    /// Set `Res`, the H.262 sequence-header bit rate, in bit/s.
    #[must_use]
    pub const fn with_es_rate_bps(mut self, bps: u64) -> Self {
        self.es_rate_bps = Some(bps);
        self
    }

    /// Record an STD descriptor and its `leak_valid_flag`.
    #[must_use]
    pub const fn with_std_descriptor(mut self, leak_valid: bool) -> Self {
        self.std_descriptor_present = true;
        self.leak_valid = leak_valid;
        self
    }

    /// Select the High and High-1440 level forms of §2.4.2.4.
    #[must_use]
    pub const fn with_mpeg2_high_level(mut self) -> Self {
        self.mpeg2_high_level = true;
        self
    }

    /// Record a `vbv_delay` value coded in the video stream.
    #[must_use]
    pub const fn with_vbv_delay(mut self, delay: u16) -> Self {
        self.vbv_delay = Some(delay);
        self
    }

    /// Allow EBn underflow (`low_delay` / `low_delay_hrd_flag`).
    #[must_use]
    pub const fn with_low_delay(mut self) -> Self {
        self.low_delay = true;
        self
    }

    /// Mark still-picture video (60 s delay limit).
    #[must_use]
    pub const fn with_still_picture(mut self) -> Self {
        self.still_picture = true;
        self
    }

    /// Record `hrd_management_valid_flag = 1` (reported unmodelled).
    #[must_use]
    pub const fn with_hrd_management(mut self) -> Self {
        self.hrd_management = true;
        self
    }

    /// Set the audio channel count for the BSn table.
    #[must_use]
    pub const fn with_audio_channels(mut self, channels: u8) -> Self {
        self.audio_channels = Some(channels);
        self
    }

    /// Set the caller's level table.
    #[must_use]
    pub const fn with_levels(mut self, levels: LevelValues) -> Self {
        self.levels = levels;
        self
    }
}

/// Why a stream's buffers are not modelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Unmodelled {
    /// A codec level value is missing from the caller's [`LevelValues`].
    MissingLevelValue,
    /// The coded buffer size (`vbv_buffer_size`) is not known.
    MissingBufferSize,
    /// The coded rate `Res` needed by a High-level Rbxn is not known.
    MissingRate,
    /// The audio channel count needed for BSn is not known.
    MissingChannelCount,
    /// The coding has no T-STD buffer rule in this model.
    UnsupportedCoding,
    /// HRD-managed MBn -> EBn transfer (codec Annex C) is not modelled.
    HrdScheme,
    /// The `vbv_delay` transfer method (equation 2-6) applies, or may apply
    /// because the stream's `vbv_delay` is not known.
    VbvDelayMethod,
    /// A PES packet carries no PTS or DTS (or its header cannot be read), so
    /// its bytes leave with the next timed access unit. Reported once per
    /// stream; modelling continues.
    UntimedAccessUnit,
    /// A trick-mode PES packet: delayed B-picture removal is not modelled.
    TrickMode,
    /// The PES packet is scrambled, so its header cannot be read.
    Scrambled,
    /// An audio frame header could not be read: the PES packet is marked
    /// damaged and frame timing resumes at the next PES packet. Reported once
    /// per stream; modelling continues.
    AudioFrameSync,
}
broadcast_core::impl_spec_display!(Unmodelled);

impl Unmodelled {
    /// Stable label for this reason.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::MissingLevelValue => "missing_level_value",
            Self::MissingBufferSize => "missing_buffer_size",
            Self::MissingRate => "missing_rate",
            Self::MissingChannelCount => "missing_channel_count",
            Self::UnsupportedCoding => "unsupported_coding",
            Self::HrdScheme => "hrd_scheme",
            Self::VbvDelayMethod => "vbv_delay_method",
            Self::UntimedAccessUnit => "untimed_access_unit",
            Self::TrickMode => "trick_mode",
            Self::Scrambled => "scrambled",
            Self::AudioFrameSync => "audio_frame_sync",
        }
    }
}

/// A finding of the T-STD main-buffer model (H.222.0 §2.4.2.7).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Event {
    /// Occupancy rose above the buffer size.
    Overflow {
        /// Affected buffer.
        buffer: Buffer,
        /// Elementary PID, or PID 0x0000 for Bsys.
        pid: Pid,
        /// Occupancy after the bytes that overflowed it.
        occupancy: u64,
        /// Buffer size in bytes.
        capacity: u64,
        /// System-time-clock time of the arrival.
        at: Duration,
    },
    /// Bytes of an access unit were not in EBn or Bn at its decoding time.
    Underflow {
        /// Affected buffer.
        buffer: Buffer,
        /// Elementary PID.
        pid: Pid,
        /// Bytes of the access unit not in the buffer at its decoding time.
        /// For an unbounded PES packet the verdict waits until the next PES
        /// packet fixes the access unit's size.
        missing: u64,
        /// The access unit's decoding time `tdn(j)`.
        at: Duration,
    },
    /// MBn held data throughout a one-second interval (leak method).
    NotEmptied {
        /// Elementary PID.
        pid: Pid,
        /// End of the interval.
        at: Duration,
    },
    /// Data stayed longer than the stream's limit.
    DataDelay {
        /// Affected buffer.
        buffer: Buffer,
        /// Elementary PID, or PID 0x0000 for Bsys.
        pid: Pid,
        /// `tdn(j) - t(i)` for the access unit's first byte, or the time the
        /// newest Bsys byte needs to drain.
        delay: Duration,
        /// The applicable limit.
        limit: Duration,
        /// System-time-clock time of the finding.
        at: Duration,
    },
    /// More packets of the program waited for a PCR than the caller's bound
    /// allows: they were timed at the last PCR rate (`timed`), or dropped
    /// because the program had given no rate yet, with each access unit they
    /// touched marked damaged.
    HoldLimit {
        /// The program's `PCR_PID`.
        pid: Pid,
        /// Packets held when the bound was reached.
        packets: u64,
        /// Whether they were timed at the last rate rather than dropped.
        timed: bool,
    },
    /// A stream is not modelled.
    Unmodelled {
        /// Elementary PID.
        pid: Pid,
        /// The buffer that cannot be modelled.
        buffer: Buffer,
        /// Typed reason.
        reason: Unmodelled,
    },
}
broadcast_core::impl_spec_display!(Event);

impl Event {
    /// Stable label for this finding.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Overflow { .. } => "overflow",
            Self::Underflow { .. } => "underflow",
            Self::NotEmptied { .. } => "not_emptied",
            Self::DataDelay { .. } => "data_delay",
            Self::HoldLimit { .. } => "hold_limit",
            Self::Unmodelled { .. } => "unmodelled",
        }
    }

    /// PID the finding concerns.
    #[must_use]
    pub const fn pid(&self) -> Pid {
        match self {
            Self::Overflow { pid, .. }
            | Self::Underflow { pid, .. }
            | Self::NotEmptied { pid, .. }
            | Self::DataDelay { pid, .. }
            | Self::HoldLimit { pid, .. }
            | Self::Unmodelled { pid, .. } => *pid,
        }
    }
}

/// The start of one PES packet, treated as one access unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AccessUnit {
    /// `tdn(j)` from the DTS (or PTS) on the system time clock; `None` when
    /// the PES header carries neither: its bytes then have no decoding time
    /// of their own and leave with the next timed access unit.
    pub decode_at: Option<Duration>,
    /// PES header bytes, from `packet_start_code_prefix` through the last
    /// header byte; they enter MBn or Bn with the first payload bytes.
    pub header_bytes: u64,
    /// Payload bytes declared by `PES_packet_length`, `None` when it is 0.
    pub payload_bytes: Option<u64>,
    /// `DSM_trick_mode_flag` is set.
    pub trick_mode: bool,
}

impl AccessUnit {
    /// An access unit with an unbounded length and no trick mode.
    #[must_use]
    pub const fn new(decode_at: Option<Duration>, header_bytes: u64) -> Self {
        Self {
            decode_at,
            header_bytes,
            payload_bytes: None,
            trick_mode: false,
        }
    }

    /// Set the payload length declared by `PES_packet_length`.
    #[must_use]
    pub const fn with_payload_bytes(mut self, bytes: u64) -> Self {
        self.payload_bytes = Some(bytes);
        self
    }

    /// Mark the PES packet as carrying `DSM_trick_mode_flag = 1`.
    #[must_use]
    pub const fn with_trick_mode(mut self) -> Self {
        self.trick_mode = true;
        self
    }
}

fn nanos(duration: Duration) -> u128 {
    duration.as_nanos()
}

fn bytes_from_bits(bits: u64) -> u64 {
    bits.saturating_add(BITS_ROUND_UP) / BITS_PER_BYTE
}

/// BSmux + BSoh in bits for a rate in bit/s (H.222.0 §2.4.2.4).
fn overhead_bits(rate_bps: u64) -> u64 {
    let mux = u128::from(rate_bps) * u128::from(BSMUX_MICROS) / u128::from(MICROS_PER_SEC);
    let oh = u128::from(rate_bps) / u128::from(BSOH_DENOMINATOR);
    u64::try_from(mux + oh).unwrap_or(u64::MAX)
}

/// Bytes that a constant `rate_bps` moves in `elapsed`, plus the carried
/// remainder in bit-nanoseconds.
fn bytes_at_rate(elapsed: Duration, rate_bps: u64, carry: u128) -> (u64, u128) {
    let budget = nanos(elapsed) * u128::from(rate_bps) + carry;
    let unit = u128::from(BITS_PER_BYTE) * u128::from(NANOS_PER_SEC);
    (
        u64::try_from(budget / unit).unwrap_or(u64::MAX),
        budget % unit,
    )
}

fn duration_for_bytes(bytes: u64, rate_bps: u64) -> Duration {
    if rate_bps == 0 {
        return Duration::MAX;
    }
    let ns = u128::from(bytes) * u128::from(BITS_PER_BYTE) * u128::from(NANOS_PER_SEC)
        / u128::from(rate_bps);
    Duration::from_nanos(u64::try_from(ns).unwrap_or(u64::MAX))
}

#[derive(Debug, Clone)]
struct Level {
    capacity: u64,
    occupancy: u64,
    peak: u64,
    over: bool,
}

impl Level {
    const fn new(capacity: u64) -> Self {
        Self {
            capacity,
            occupancy: 0,
            peak: 0,
            over: false,
        }
    }

    /// Set the occupancy; `true` when this starts an overflow episode.
    fn set(&mut self, occupancy: u64) -> bool {
        self.occupancy = occupancy;
        self.peak = self.peak.max(occupancy);
        if occupancy > self.capacity {
            !core::mem::replace(&mut self.over, true)
        } else {
            self.over = false;
            false
        }
    }
}

#[derive(Debug, Clone)]
struct Pending {
    start: u64,
    end: Option<u64>,
    decode_at: Duration,
    first_byte: Duration,
    trick_mode: bool,
    damaged: bool,
    examined: bool,
    deferred: Option<u64>,
}

#[derive(Debug, Clone)]
struct VideoPath {
    mb: Level,
    eb: Level,
    rbx_bps: u64,
    leak_last: Duration,
    carry: u128,
    arrived: u64,
    transferred: u64,
    removed: u64,
    headers: VecDeque<(u64, u64)>,
    header_bytes: u64,
    empty_rule: bool,
    emptied: bool,
    next_check: Option<Duration>,
}

impl VideoPath {
    fn mb_occupancy(&self) -> u64 {
        self.arrived - self.transferred + self.header_bytes
    }

    fn leak_to(&mut self, now: Duration) {
        if now <= self.leak_last {
            return;
        }
        let (budget, carry) = bytes_at_rate(now - self.leak_last, self.rbx_bps, self.carry);
        self.leak_last = now;
        let available = self.arrived - self.transferred;
        let room = self.eb.capacity.saturating_sub(self.eb.occupancy);
        let moved = budget.min(available).min(room);
        self.carry = if moved < budget { 0 } else { carry };
        if moved == 0 {
            return;
        }
        self.transferred += moved;
        while self
            .headers
            .front()
            .is_some_and(|&(offset, _)| offset < self.transferred)
        {
            if let Some((_, len)) = self.headers.pop_front() {
                self.header_bytes -= len;
            }
        }
        self.eb.set(self.transferred - self.removed);
        self.mb.set(self.mb_occupancy());
        if self.mb.occupancy == 0 {
            self.emptied = true;
        }
    }
}

#[derive(Debug, Clone)]
struct AudioPath {
    bn: Level,
    arrived: u64,
    removed: u64,
}

#[derive(Debug, Clone)]
enum Path {
    Video(VideoPath),
    Audio(AudioPath),
}

impl Path {
    fn position(&self) -> u64 {
        match self {
            Self::Video(video) => video.arrived,
            Self::Audio(audio) => audio.arrived,
        }
    }

    fn delivered(&self) -> u64 {
        match self {
            Self::Video(video) => video.transferred,
            Self::Audio(audio) => audio.arrived,
        }
    }

    fn buffer(&self) -> Buffer {
        match self {
            Self::Video(_) => Buffer::Ebn,
            Self::Audio(_) => Buffer::Bn,
        }
    }

    fn remove_to(&mut self, end: u64) {
        match self {
            Self::Video(video) => {
                video.removed = video.removed.max(end);
                video
                    .eb
                    .set(video.transferred.saturating_sub(video.removed));
            }
            Self::Audio(audio) => {
                audio.removed = audio.removed.max(end);
                audio.bn.set(audio.arrived.saturating_sub(audio.removed));
            }
        }
    }
}

#[derive(Debug, Clone)]
struct StreamState {
    config: StreamConfig,
    path: Option<Path>,
    queue: VecDeque<Pending>,
    delay_limit: Duration,
    underflow_permitted: bool,
    underflow_episode: bool,
    delay_episode: bool,
    noted: Vec<Unmodelled>,
}

fn audio_buffer(coding: AudioCoding, channels: Option<u8>) -> Result<u64, Unmodelled> {
    match coding {
        AudioCoding::MpegAudio => Ok(BS_AUDIO_SIZE),
        AudioCoding::DvbAc3 => Ok(BS_DVB_AC3_SIZE),
        AudioCoding::DvbDts => Ok(BS_DVB_DTS_SIZE),
        AudioCoding::Adts | AudioCoding::Mpeg4Audio => match channels {
            None | Some(0) => Err(Unmodelled::MissingChannelCount),
            Some(n) if n <= CHANNELS_STEREO_MAX => Ok(BS_ADTS_STEREO_SIZE),
            Some(n) if n <= CHANNELS_SURROUND_MAX => Ok(BS_ADTS_SURROUND_SIZE),
            Some(n) if n <= CHANNELS_MULTI_MAX => Ok(BS_ADTS_MULTI_SIZE),
            Some(n) if n <= CHANNELS_WIDE_MAX => Ok(BS_ADTS_WIDE_SIZE),
            Some(_) => Err(Unmodelled::UnsupportedCoding),
        },
    }
}

/// MBSn, EBSn and Rbxn for one video stream, in bytes, bytes and bit/s.
fn video_sizes(config: &StreamConfig, coding: VideoCoding) -> Result<(u64, u64, u64), Unmodelled> {
    let levels = &config.levels;
    match coding {
        VideoCoding::Mpeg2 => {
            let (Some(rmax), Some(vbvmax)) = (levels.mpeg2_rmax_bps, levels.mpeg2_vbvmax_bits)
            else {
                return Err(Unmodelled::MissingLevelValue);
            };
            let Some(vbv) = config.vbv_buffer_size_bits else {
                return Err(Unmodelled::MissingBufferSize);
            };
            if config.std_descriptor_present
                && !config.leak_valid
                && config.vbv_delay != Some(VBV_DELAY_NOT_CODED)
            {
                return Err(Unmodelled::VbvDelayMethod);
            }
            let overhead = overhead_bits(rmax);
            let (mb_bits, rbx) = if config.mpeg2_high_level {
                let Some(res) = config.es_rate_bps else {
                    return Err(Unmodelled::MissingRate);
                };
                let rbx = (res.saturating_mul(HIGH_LEVEL_RBX_NUMERATOR)
                    / HIGH_LEVEL_RBX_DENOMINATOR)
                    .min(rmax);
                (overhead, rbx)
            } else {
                (overhead.saturating_add(vbvmax).saturating_sub(vbv), rmax)
            };
            Ok((bytes_from_bits(mb_bits), bytes_from_bits(vbv), rbx))
        }
        VideoCoding::Avc => {
            let (Some(max_br), Some(max_cpb)) = (levels.avc_max_br, levels.avc_max_cpb) else {
                return Err(Unmodelled::MissingLevelValue);
            };
            nal_sizes(
                config,
                max_br.saturating_mul(AVC_NAL_FACTOR),
                max_cpb.saturating_mul(AVC_NAL_FACTOR),
            )
        }
        VideoCoding::Hevc | VideoCoding::Vvc => {
            let (max_br, max_cpb, cpb_factor, br_factor) = if coding == VideoCoding::Hevc {
                (
                    levels.hevc_max_br,
                    levels.hevc_max_cpb,
                    levels.hevc_cpb_nal_factor,
                    levels.hevc_br_nal_factor,
                )
            } else {
                (
                    levels.vvc_max_br,
                    levels.vvc_max_cpb,
                    levels.vvc_cpb_nal_factor,
                    levels.vvc_br_nal_factor,
                )
            };
            let (Some(max_br), Some(max_cpb), Some(cpb_factor), Some(br_factor)) =
                (max_br, max_cpb, cpb_factor, br_factor)
            else {
                return Err(Unmodelled::MissingLevelValue);
            };
            nal_sizes(
                config,
                max_br.saturating_mul(br_factor),
                max_cpb.saturating_mul(cpb_factor),
            )
        }
    }
}

/// H.222.0 §2.14.3.1 / §2.17.2 / §2.23.2: Rbxn = NAL MaxBR; EBSn = cpb_size,
/// or the NAL MaxCPB when the stream carries no NAL HRD parameters; MBSn =
/// BSmux + BSoh + NAL MaxCPB - cpb_size.
fn nal_sizes(
    config: &StreamConfig,
    rbx_bps: u64,
    max_cpb_bits: u64,
) -> Result<(u64, u64, u64), Unmodelled> {
    if config.hrd_management {
        return Err(Unmodelled::HrdScheme);
    }
    let cpb = config.cpb_size_bits.unwrap_or(max_cpb_bits);
    let mb_bits = overhead_bits(rbx_bps.max(OVERHEAD_FLOOR_BPS))
        .saturating_add(max_cpb_bits)
        .saturating_sub(cpb);
    Ok((bytes_from_bits(mb_bits), bytes_from_bits(cpb), rbx_bps))
}

fn delay_limit(config: &StreamConfig) -> Duration {
    match config.kind {
        _ if config.still_picture => STILL_PICTURE_DELAY_LIMIT,
        StreamKind::Video(VideoCoding::Mpeg2) => DELAY_LIMIT,
        StreamKind::Video(_) | StreamKind::Audio(AudioCoding::Mpeg4Audio) => EXTENDED_DELAY_LIMIT,
        StreamKind::Audio(_) => DELAY_LIMIT,
    }
}

fn build_path(config: &StreamConfig, now: Duration) -> Result<Path, (Buffer, Unmodelled)> {
    match config.kind {
        StreamKind::Video(coding) => {
            let (mb, eb, rbx_bps) =
                video_sizes(config, coding).map_err(|reason| (Buffer::Mbn, reason))?;
            Ok(Path::Video(VideoPath {
                mb: Level::new(mb),
                eb: Level::new(eb),
                rbx_bps,
                leak_last: now,
                carry: 0,
                arrived: 0,
                transferred: 0,
                removed: 0,
                headers: VecDeque::new(),
                header_bytes: 0,
                empty_rule: coding == VideoCoding::Mpeg2,
                emptied: true,
                next_check: None,
            }))
        }
        StreamKind::Audio(coding) => {
            let capacity = audio_buffer(coding, config.audio_channels)
                .map_err(|reason| (Buffer::Bn, reason))?;
            Ok(Path::Audio(AudioPath {
                bn: Level::new(capacity),
                arrived: 0,
                removed: 0,
            }))
        }
    }
}

#[derive(Debug, Clone)]
struct SystemBuffer {
    level: Level,
    last: Duration,
    carry: u128,
    delay_episode: bool,
}

/// A sans-IO H.222.0 §2.4.2 main-buffer model for one program.
///
/// Every time passed in is on the program's system time clock and must not
/// go backwards; no clock is read and no size or rate outside H.222.0 is
/// chosen by the model.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Tstd {
    bsys: SystemBuffer,
    transport_rate: u64,
    streams: BTreeMap<Pid, StreamState>,
    now: Duration,
    events: Vec<Event>,
}

impl Tstd {
    /// A model at `now` for a transport stream of `transport_rate` byte/s
    /// (equation 2-7).
    #[must_use]
    pub fn new(transport_rate: u64, now: Duration) -> Self {
        Self {
            bsys: SystemBuffer {
                level: Level::new(BS_SYS_SIZE),
                last: now,
                carry: 0,
                delay_episode: false,
            },
            transport_rate,
            streams: BTreeMap::new(),
            now,
            events: Vec::new(),
        }
    }

    /// Replace the transport rate in byte/s used by Rsys (equation 2-7).
    pub fn set_transport_rate(&mut self, bytes_per_sec: u64) {
        self.transport_rate = bytes_per_sec;
    }

    /// Rsys in bit/s: `max(80 000, transport_rate × 8 / 500)` (equation 2-7).
    #[must_use]
    pub fn rsys_bps(&self) -> u64 {
        (self.transport_rate.saturating_mul(BITS_PER_BYTE) / RSYS_TRANSPORT_DIVISOR)
            .max(RSYS_FLOOR_BPS)
    }

    /// Register (or replace) a stream. A stream that cannot be sized is
    /// reported once as [`Event::Unmodelled`] and gets no buffer.
    pub fn add_stream(&mut self, config: StreamConfig, now: Duration) {
        let path = match build_path(&config, now) {
            Ok(path) => Some(path),
            Err((buffer, reason)) => {
                self.events.push(Event::Unmodelled {
                    pid: config.pid,
                    buffer,
                    reason,
                });
                None
            }
        };
        let delay_limit = delay_limit(&config);
        let underflow_permitted = config.low_delay;
        self.streams.insert(
            config.pid,
            StreamState {
                config,
                path,
                queue: VecDeque::new(),
                delay_limit,
                underflow_permitted,
                underflow_episode: false,
                delay_episode: false,
                noted: Vec::new(),
            },
        );
    }

    /// Forget a stream.
    pub fn remove_stream(&mut self, pid: Pid) {
        self.streams.remove(&pid);
    }

    /// The configuration a stream was registered with.
    #[must_use]
    pub fn stream_config(&self, pid: Pid) -> Option<&StreamConfig> {
        self.streams.get(&pid).map(|state| &state.config)
    }

    /// Report, once per stream and reason, that part of a stream is not
    /// modelled; the stream stays modelled.
    pub fn note_unmodelled(&mut self, pid: Pid, reason: Unmodelled) {
        if let Some(state) = self.streams.get_mut(&pid) {
            note(pid, state, reason, &mut self.events);
        }
    }

    /// Stop modelling a stream and report why.
    pub fn mark_unmodelled(&mut self, pid: Pid, reason: Unmodelled) {
        let Some(state) = self.streams.get_mut(&pid) else {
            return;
        };
        let Some(path) = state.path.take() else {
            return;
        };
        state.queue.clear();
        self.events.push(Event::Unmodelled {
            pid,
            buffer: path.buffer(),
            reason,
        });
    }

    /// The newest access unit lost bytes in transit (a continuity-counter
    /// gap): it ends with the bytes already delivered, and its missing bytes
    /// are not reported as underflow, since they never reached the decoder.
    pub fn mark_damaged(&mut self, pid: Pid) {
        let Some(state) = self.streams.get_mut(&pid) else {
            return;
        };
        let Some(path) = state.path.as_ref() else {
            return;
        };
        let position = path.position();
        if let Some(last) = state.queue.back_mut() {
            last.damaged = true;
            last.end = Some(last.end.map_or(position, |end| end.min(position)));
        }
        judge_deferred(pid, state, &mut self.events);
    }

    /// Bring every buffer to `now`: leak MBn -> EBn, remove each access unit
    /// at its decoding time, and apply the one-second MBn rule.
    pub fn advance_to(&mut self, now: Duration) {
        let now = now.max(self.now);
        self.now = now;
        for (pid, state) in &mut self.streams {
            advance_stream(*pid, state, now, &mut self.events);
        }
    }

    /// The start of a PES packet on `pid` at `at`: its header bytes enter MBn
    /// or Bn and it becomes the newest access unit.
    pub fn begin_access_unit(&mut self, pid: Pid, unit: AccessUnit, at: Duration) {
        self.advance_to(at);
        let at = self.now;
        let Some(state) = self.streams.get_mut(&pid) else {
            return;
        };
        let Some(path) = state.path.as_mut() else {
            return;
        };
        let position = path.position();
        if let Some(last) = state.queue.back_mut() {
            last.end = Some(last.end.map_or(position, |end| end.min(position)));
        }
        if unit.trick_mode {
            note(pid, state, Unmodelled::TrickMode, &mut self.events);
        }
        let Some(path) = state.path.as_mut() else {
            return;
        };
        let (start, end) = match path {
            Path::Video(video) => {
                video.headers.push_back((video.arrived, unit.header_bytes));
                video.header_bytes += unit.header_bytes;
                let start = video.arrived;
                if video.mb.set(video.mb_occupancy()) {
                    push_overflow(&mut self.events, Buffer::Mbn, pid, &video.mb, at);
                }
                arm_empty_check(video, at);
                (start, unit.payload_bytes.map(|bytes| start + bytes))
            }
            Path::Audio(audio) => {
                let start = audio.arrived;
                audio.arrived += unit.header_bytes;
                if audio.bn.set(audio.arrived - audio.removed) {
                    push_overflow(&mut self.events, Buffer::Bn, pid, &audio.bn, at);
                }
                (
                    start,
                    unit.payload_bytes
                        .map(|bytes| start + unit.header_bytes + bytes),
                )
            }
        };
        judge_deferred(pid, state, &mut self.events);
        let Some(decode_at) = unit.decode_at else {
            note(pid, state, Unmodelled::UntimedAccessUnit, &mut self.events);
            advance_stream(pid, state, at, &mut self.events);
            return;
        };
        state.queue.push_back(Pending {
            start,
            end,
            decode_at,
            first_byte: at,
            trick_mode: unit.trick_mode,
            damaged: false,
            examined: false,
            deferred: None,
        });
        advance_stream(pid, state, at, &mut self.events);
    }

    /// `bytes` of PES payload on `pid` arrive at `at`.
    pub fn feed_es(&mut self, pid: Pid, bytes: u64, at: Duration) {
        self.advance_to(at);
        let at = self.now;
        let Some(state) = self.streams.get_mut(&pid) else {
            return;
        };
        match state.path.as_mut() {
            Some(Path::Video(video)) => {
                video.arrived += bytes;
                if video.mb.set(video.mb_occupancy()) {
                    push_overflow(&mut self.events, Buffer::Mbn, pid, &video.mb, at);
                }
                if bytes > 0 {
                    arm_empty_check(video, at);
                }
            }
            Some(Path::Audio(audio)) => {
                audio.arrived += bytes;
                if audio.bn.set(audio.arrived - audio.removed) {
                    push_overflow(&mut self.events, Buffer::Bn, pid, &audio.bn, at);
                }
            }
            None => return,
        }
        advance_stream(pid, state, at, &mut self.events);
    }

    /// `bytes` of system data (PAT, CAT and the program's PMT) enter Bsys at
    /// `at`; Bsys drains at Rsys whenever it holds a byte (§2.4.2.4).
    pub fn feed_system(&mut self, bytes: u64, at: Duration) {
        self.advance_to(at);
        let at = self.now;
        let rsys = self.rsys_bps();
        let bsys = &mut self.bsys;
        if at > bsys.last {
            let (drained, carry) = bytes_at_rate(at - bsys.last, rsys, bsys.carry);
            let kept = bsys.level.occupancy.saturating_sub(drained);
            bsys.carry = if drained > bsys.level.occupancy {
                0
            } else {
                carry
            };
            bsys.level.set(kept);
            bsys.last = at;
        }
        if bsys.level.set(bsys.level.occupancy.saturating_add(bytes)) {
            push_overflow(&mut self.events, Buffer::Bsys, PID_SYSTEM, &bsys.level, at);
        }
        let delay = duration_for_bytes(bsys.level.occupancy, rsys);
        if delay > DELAY_LIMIT {
            if !core::mem::replace(&mut bsys.delay_episode, true) {
                self.events.push(Event::DataDelay {
                    buffer: Buffer::Bsys,
                    pid: PID_SYSTEM,
                    delay,
                    limit: DELAY_LIMIT,
                    at,
                });
            }
        } else {
            bsys.delay_episode = false;
        }
    }

    /// Current occupancy of a buffer, `None` when it is not modelled.
    #[must_use]
    pub fn occupancy(&self, pid: Pid, buffer: Buffer) -> Option<u64> {
        self.level(pid, buffer).map(|level| level.occupancy)
    }

    /// Highest occupancy a buffer has reached.
    #[must_use]
    pub fn peak_occupancy(&self, pid: Pid, buffer: Buffer) -> Option<u64> {
        self.level(pid, buffer).map(|level| level.peak)
    }

    /// Size of a buffer in bytes, when modelled.
    #[must_use]
    pub fn buffer_capacity(&self, pid: Pid, buffer: Buffer) -> Option<u64> {
        self.level(pid, buffer).map(|level| level.capacity)
    }

    /// Whether a stream has a modelled buffer of this kind.
    #[must_use]
    pub fn is_modelled(&self, pid: Pid, buffer: Buffer) -> bool {
        self.level(pid, buffer).is_some()
    }

    /// Highest Bsys occupancy reached.
    #[must_use]
    pub fn bsys_peak(&self) -> u64 {
        self.bsys.level.peak
    }

    /// Leak rate Rbxn of a modelled video stream, in bit/s.
    #[must_use]
    pub fn leak_rate_bps(&self, pid: Pid) -> Option<u64> {
        match self.streams.get(&pid)?.path.as_ref()? {
            Path::Video(video) => Some(video.rbx_bps),
            Path::Audio(_) => None,
        }
    }

    /// Registered stream PIDs.
    pub fn stream_pids(&self) -> impl Iterator<Item = Pid> + '_ {
        self.streams.keys().copied()
    }

    /// Take every finding since the last call.
    pub fn take_events(&mut self) -> Vec<Event> {
        core::mem::take(&mut self.events)
    }

    fn level(&self, pid: Pid, buffer: Buffer) -> Option<&Level> {
        if buffer == Buffer::Bsys {
            return Some(&self.bsys.level);
        }
        match (self.streams.get(&pid)?.path.as_ref()?, buffer) {
            (Path::Video(video), Buffer::Mbn) => Some(&video.mb),
            (Path::Video(video), Buffer::Ebn) => Some(&video.eb),
            (Path::Audio(audio), Buffer::Bn) => Some(&audio.bn),
            _ => None,
        }
    }
}

fn note(pid: Pid, state: &mut StreamState, reason: Unmodelled, events: &mut Vec<Event>) {
    let Some(buffer) = state.path.as_ref().map(Path::buffer) else {
        return;
    };
    if !state.noted.contains(&reason) {
        state.noted.push(reason);
        events.push(Event::Unmodelled {
            pid,
            buffer,
            reason,
        });
    }
}

fn arm_empty_check(video: &mut VideoPath, at: Duration) {
    if video.empty_rule && video.next_check.is_none() && video.mb.occupancy > 0 {
        video.next_check = Some(at + MBN_EMPTY_INTERVAL);
        video.emptied = false;
    }
}

fn push_overflow(events: &mut Vec<Event>, buffer: Buffer, pid: Pid, level: &Level, at: Duration) {
    events.push(Event::Overflow {
        buffer,
        pid,
        occupancy: level.occupancy,
        capacity: level.capacity,
        at,
    });
}

/// Process, in time order up to `now`, every decoding time and MBn check of
/// one stream, removing each access unit that is due and complete.
fn advance_stream(pid: Pid, state: &mut StreamState, now: Duration, events: &mut Vec<Event>) {
    loop {
        let Some(path) = state.path.as_ref() else {
            return;
        };
        let decode = state
            .queue
            .iter()
            .position(|unit| !unit.examined)
            .map(|index| (index, state.queue[index].decode_at))
            .filter(|&(_, at)| at <= now);
        let check = match path {
            Path::Video(video) => video.next_check.filter(|&at| at <= now),
            Path::Audio(_) => None,
        };
        let step = match (decode, check) {
            (Some((index, at)), Some(check)) if at <= check => Step::Decode(index, at),
            (Some((index, at)), None) => Step::Decode(index, at),
            (_, Some(check)) => Step::Check(check),
            (None, None) => break,
        };
        match step {
            Step::Decode(index, at) => {
                leak_to(state, at);
                examine(pid, state, index, at, events);
                remove_due(pid, state, events);
            }
            Step::Check(at) => {
                leak_to(state, at);
                check_empty(pid, state, at, events);
                remove_due(pid, state, events);
            }
        }
    }
    leak_to(state, now);
    remove_due(pid, state, events);
}

enum Step {
    Decode(usize, Duration),
    Check(Duration),
}

fn leak_to(state: &mut StreamState, at: Duration) {
    if let Some(Path::Video(video)) = state.path.as_mut() {
        video.leak_to(at);
    }
}

/// H.222.0 §2.4.2.7: underflow when one or more bytes of An(j) are not in
/// EBn/Bn at tdn(j). One finding per run of underflowing access units.
fn examine(pid: Pid, state: &mut StreamState, index: usize, at: Duration, events: &mut Vec<Event>) {
    let Some(path) = state.path.as_ref() else {
        return;
    };
    let delivered = path.delivered();
    let unit = &mut state.queue[index];
    unit.examined = true;
    let Some(end) = unit.end else {
        unit.deferred = Some(delivered);
        return;
    };
    judge(pid, state, index, delivered, end, at, events);
}

/// The verdict of §2.4.2.7 for one access unit: `delivered` bytes were in
/// the buffer at its decoding time `at`, and it ends at `end`.
fn judge(
    pid: Pid,
    state: &mut StreamState,
    index: usize,
    delivered: u64,
    end: u64,
    at: Duration,
    events: &mut Vec<Event>,
) {
    let Some(buffer) = state.path.as_ref().map(Path::buffer) else {
        return;
    };
    let unit = &state.queue[index];
    if delivered >= end {
        state.underflow_episode = false;
        return;
    }
    if state.underflow_permitted || unit.trick_mode || unit.damaged {
        return;
    }
    if !core::mem::replace(&mut state.underflow_episode, true) {
        events.push(Event::Underflow {
            buffer,
            pid,
            missing: end - delivered.max(unit.start),
            at,
        });
    }
}

/// An unbounded PES packet's access unit examined before its size was known
/// is judged, at its decoding time, once the next PES packet ends it.
fn judge_deferred(pid: Pid, state: &mut StreamState, events: &mut Vec<Event>) {
    for index in 0..state.queue.len() {
        let unit = &mut state.queue[index];
        let (Some(delivered), Some(end)) = (unit.deferred, unit.end) else {
            continue;
        };
        unit.deferred = None;
        let at = unit.decode_at;
        judge(pid, state, index, delivered, end, at, events);
    }
}

/// Remove, oldest first, every examined access unit whose bytes are all in
/// EBn/Bn, and check its data delay.
fn remove_due(pid: Pid, state: &mut StreamState, events: &mut Vec<Event>) {
    loop {
        let Some(path) = state.path.as_mut() else {
            return;
        };
        let delivered = path.delivered();
        let buffer = path.buffer();
        let Some(front) = state.queue.front() else {
            return;
        };
        let Some(end) = front.end.filter(|&end| front.examined && delivered >= end) else {
            return;
        };
        path.remove_to(end);
        let delay = front.decode_at.saturating_sub(front.first_byte);
        let decode_at = front.decode_at;
        state.queue.pop_front();
        if delay > state.delay_limit {
            if !core::mem::replace(&mut state.delay_episode, true) {
                events.push(Event::DataDelay {
                    buffer,
                    pid,
                    delay,
                    limit: state.delay_limit,
                    at: decode_at,
                });
            }
        } else {
            state.delay_episode = false;
        }
    }
}

/// H.222.0 §2.4.2.7: under the leak method MBn shall empty at least once
/// every second.
fn check_empty(pid: Pid, state: &mut StreamState, at: Duration, events: &mut Vec<Event>) {
    let Some(Path::Video(video)) = state.path.as_mut() else {
        return;
    };
    let holding = video.mb.occupancy > 0;
    if holding && !video.emptied {
        events.push(Event::NotEmptied { pid, at });
    }
    video.emptied = !holding;
    video.next_check = holding.then_some(at + MBN_EMPTY_INTERVAL);
}
