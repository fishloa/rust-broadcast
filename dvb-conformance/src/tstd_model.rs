//! H.222.0 §2.4.2 T-STD main-buffer model: Bsys, Bn and MBn/EBn.
//!
//! This module is a standalone, sans-IO model. The monitor's existing TBn and
//! TBsys indicators stay in [`crate::ConformanceMonitor`]; the buffers here are
//! driven explicitly, so a caller that knows the stream's coded parameters can
//! check the rest of the T-STD without changing the monitor's timing.
//!
//! Reference transcription:
//! `private/specs-verified/itu/h222/h222-0-2023-08-2.4.2-tstd.md` (H.222.0
//! §2.4.2.1 to §2.4.2.17), with the extension clauses
//! `h222-0-2023-08-2.14.3-avc-tstd.md`, `h222-0-2023-08-2.17.2-hevc-tstd.md`
//! and `h222-0-2023-08-2.23.2-vvc-tstd.md`. Tables that H.222.0 does not carry
//! (Rmax, VBVmax, MaxCPB, MaxBR, CpbNalFactor) are **caller-supplied**; no
//! size or rate is guessed from a codec profile here.

use core::time::Duration;

use broadcast_core::units::MICROS_PER_SEC;

/// Bits per byte in a T-STD byte-rate conversion (H.222.0 §2.4.2.2).
const BITS_PER_BYTE: u64 = 8;
/// PID 0x0000, the PAT PID that carries H.222.0 system information.
const PID_SYSTEM: Pid = Pid::from_const(0x0000);
/// H.222.0 §2.4.2.4: Rbxn = 1.2 × Rmax (numerator).
const LEAK_FACTOR_NUMERATOR: u64 = 6;
/// H.222.0 §2.4.2.4: Rbxn = 1.2 × Rmax (denominator).
const LEAK_FACTOR_DENOMINATOR: u64 = 5;
/// 1..2-channel ADTS Rxn, 2 Mbit/s (§2.4.2.4 table).
const ADTS_STEREO_RX_BPS: u64 = 2_000_000;
/// 3..8-channel ADTS Rxn, 5 529 600 bit/s (§2.4.2.4 table).
const ADTS_SURROUND_RX_BPS: u64 = 5_529_600;
/// 9..12-channel ADTS Rxn, 8 294 400 bit/s (§2.4.2.4 table).
const ADTS_MULTI_RX_BPS: u64 = 8_294_400;
/// 13..48-channel ADTS Rxn, 33 177 600 bit/s (§2.4.2.4 table).
const ADTS_WIDE_RX_BPS: u64 = 33_177_600;
use mpeg_ts::pid::Pid;

/// Bytes in a transport buffer TBn or TBsys (H.222.0 §2.4.2.4).
pub const TB_SIZE: u64 = 512;
/// Bytes in the system buffer Bsys (H.222.0 §2.4.2.4).
pub const BS_SYS_SIZE: u64 = 1536;
/// Bytes in the main buffer Bn for "other audio" (H.222.0 §2.4.2.4).
pub const BS_AUDIO_SIZE: u64 = 3584;
/// Bytes in the main buffer Bn for one/two-channel ADTS audio (§2.4.2.4).
pub const BS_ADTS_STEREO_SIZE: u64 = 3584;
/// Bytes in the main buffer Bn for 3..8-channel ADTS audio (§2.4.2.4).
pub const BS_ADTS_SURROUND_SIZE: u64 = 8976;
/// Bytes in the main buffer Bn for 9..12-channel ADTS audio (§2.4.2.4).
pub const BS_ADTS_MULTI_SIZE: u64 = 12804;
/// Bytes in the main buffer Bn for 13..48-channel ADTS audio (§2.4.2.4).
pub const BS_ADTS_WIDE_SIZE: u64 = 51216;
/// Rsys floor: 80 000 bit/s (H.222.0 §2.4.2.4 equation 2-7).
pub const RSYS_FLOOR_BPS: u64 = 80_000;
/// Divisor of the transport rate in equation 2-7.
pub const RSYS_TRANSPORT_DIVISOR: u64 = 500;
/// Rxn for systems data: 1 Mbit/s (H.222.0 §2.4.2.4).
pub const RX_SYS_BPS: u64 = 1_000_000;
/// Rxn for "other audio": 2 Mbit/s (H.222.0 §2.4.2.4).
pub const RX_AUDIO_BPS: u64 = 2_000_000;
/// Rbxn for H.264 video is 1200 × `MaxBR[level]` (H.222.0 §2.14.3.1).
pub const AVC_CPB_SCALE: u64 = 1200;
/// Multiplex overhead fraction 4 ms (H.222.0 §2.4.2.4).
pub const MUX_FRACTION_MICROS: u64 = 4_000;
/// PES-header overhead fraction 1/750 s (H.222.0 §2.4.2.4).
pub const OH_DENOMINATOR: u64 = 750;
/// 1.05 = 21/20, the High-level Rbxn factor (H.222.0 §2.4.2.4).
const HIGH_LEVEL_RBX_NUMERATOR: u64 = 21;
const HIGH_LEVEL_RBX_DENOMINATOR: u64 = 20;
/// Normal data-delay limit, one second (H.222.0 §2.4.2.7).
pub const DELAY_LIMIT: Duration = Duration::from_secs(1);
/// Still-picture data-delay limit, 60 seconds (H.222.0 §2.4.2.7).
pub const STILL_PICTURE_DELAY_LIMIT: Duration = Duration::from_secs(60);
/// ISO/IEC 14496/23008-2/23090-3/23094 data-delay limit, 10 seconds
/// (H.222.0 §2.4.2.7; also §2.14.3.1 for AVC).
pub const EXTENDED_VIDEO_DELAY_LIMIT: Duration = Duration::from_secs(10);

/// Codec family whose H.222.0 T-STD extension determines the buffer rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum VideoCoding {
    /// MPEG-1/2 video (H.222.0 §2.4.2.4).
    Mpeg2,
    /// AVC (H.222.0 §2.14.3.1).
    Avc,
    /// HEVC (H.222.0 §2.17.2).
    Hevc,
    /// VVC (H.222.0 §2.23.2).
    Vvc,
}
broadcast_core::impl_spec_display!(VideoCoding);

impl VideoCoding {
    /// Stable label for this codec family.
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

/// Which elementary-stream buffer the model drives.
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
    /// Video elementary buffer EBn (H.222.0 §2.4.2.4).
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

/// Method used to transfer data from MBn to EBn (H.222.0 §2.4.2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum TransferMethod {
    /// Leak method: continuous leak at Rbxn.
    Leak,
    /// `vbv_delay` method: discrete transfers at `tdn(j) - vbv_delay(j)`.
    VbvDelay,
}
broadcast_core::impl_spec_display!(TransferMethod);

impl TransferMethod {
    /// Stable label for this method.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Leak => "leak",
            Self::VbvDelay => "vbv_delay",
        }
    }
}

/// Caller-supplied codec level values that H.222.0 does not transcribe.
///
/// Every field is in bits per second or bytes as named. There is no default:
/// a caller that does not know a value leaves it `None`, and the affected
/// buffer is reported as [`Event::Unmodelled`] rather than guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct LevelValues {
    /// `Rmax[profile, level]` from H.262 Table 8-13, in bit/s.
    pub mpeg2_rmax_bps: Option<u64>,
    /// `VBVmax[profile, level]` from H.262 Table 8-14, in bits.
    pub mpeg2_vbvmax_bits: Option<u64>,
    /// `MaxBR[level]` from H.264 Annex A Table A-1, in 1200 bit/s units.
    pub avc_max_br_units: Option<u64>,
    /// `MaxCPB[level]` from H.264 Annex A Table A-1, in 1200-byte units.
    pub avc_max_cpb_units: Option<u64>,
    /// `MaxBR[level]` from H.265 Annex A, in bit/s.
    pub hevc_max_br_bps: Option<u64>,
    /// `MaxCPB[level]` from H.265 Annex A, in bytes.
    pub hevc_max_cpb_bits: Option<u64>,
    /// CpbNalFactor from H.265 Annex A (H.222.0 §2.17.2).
    pub hevc_cpb_nal_factor: Option<u64>,
    /// BrNalFactor from H.265 Annex A (H.222.0 §2.17.2).
    pub hevc_br_nal_factor: Option<u64>,
    /// BrVlcFactor from H.265 Annex A (H.222.0 §2.17.2).
    pub hevc_br_vlc_factor: Option<u64>,
    /// `MaxBR[level]` from H.266 Annex A, in bit/s.
    pub vvc_max_br_bps: Option<u64>,
    /// `MaxCPB[level]` from H.266 Annex A, in bytes.
    pub vvc_max_cpb_bits: Option<u64>,
    /// CpbNalFactor from H.266 Annex A (H.222.0 §2.23.2).
    pub vvc_cpb_nal_factor: Option<u64>,
    /// BrNalFactor from H.266 Annex A (H.222.0 §2.23.2).
    pub vvc_br_nal_factor: Option<u64>,
    /// BrVlcFactor from H.266 Annex A (H.222.0 §2.23.2).
    pub vvc_br_vlc_factor: Option<u64>,
}

impl LevelValues {
    /// Construct with all level values unknown.
    #[must_use]
    pub const fn unknown() -> Self {
        Self {
            mpeg2_rmax_bps: None,
            mpeg2_vbvmax_bits: None,
            avc_max_br_units: None,
            avc_max_cpb_units: None,
            hevc_max_br_bps: None,
            hevc_max_cpb_bits: None,
            hevc_cpb_nal_factor: None,
            hevc_br_nal_factor: None,
            hevc_br_vlc_factor: None,
            vvc_max_br_bps: None,
            vvc_max_cpb_bits: None,
            vvc_cpb_nal_factor: None,
            vvc_br_nal_factor: None,
            vvc_br_vlc_factor: None,
        }
    }
}

/// A stream's T-STD parameters, all determined from the wire or the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StreamConfig {
    /// Elementary PID.
    pub pid: Pid,
    /// Codec family; `None` means systems data.
    pub coding: Option<VideoCoding>,
    /// `true` for a still-picture video stream (60 s delay limit).
    pub still_picture: bool,
    /// `true` for ADTS audio; selects the channel-count tables when `Some`.
    pub adts_channels: Option<u8>,
    /// Stream's `vbv_buffer_size` from the MPEG-2 sequence header, in bits.
    pub vbv_buffer_size_bits: Option<u64>,
    /// CPB size from the AVC/HEVC/VVC HRD parameters, in bytes.
    pub cpb_size_bits: Option<u64>,
    /// Stream's bit rate from HRD parameters (`Res` for MPEG-2), in bit/s.
    pub stream_rate_bps: Option<u64>,
    /// STD descriptor (H.222.0 §2.6.32) present on this PID.
    pub std_descriptor_present: bool,
    /// `leak_valid_flag` from the STD descriptor (H.222.0 §2.6.32).
    pub leak_valid: bool,
    /// MPEG-2 High or High-1440 level: MBSn and Rbxn use the high-level
    /// forms of H.222.0 §2.4.2.4.
    pub mpeg2_high_level: bool,
    /// `vbv_delay` of the current access unit, 0xFFFF meaning "absent".
    pub vbv_delay: Option<u16>,
    /// `low_delay`/`low_delay_hrd` permission to underflow EBn.
    pub low_delay: bool,
    /// AVC timing-and-HRD descriptor signals HRD-managed transfer.
    pub hrd_management: bool,
    /// MultiplexBuffer descriptor's `MB_buffer_size`, in bytes.
    pub descriptor_mb_size: Option<u64>,
    /// Caller-supplied level table.
    pub levels: LevelValues,
}

/// Why a buffer could not be modelled for one stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Unmodelled {
    /// A codec level table value is missing from the caller's [`LevelValues`].
    MissingLevelValue,
    /// The stream's coded buffer size is absent from the wire.
    MissingBufferSize,
    /// The stream's coded rate is absent from the wire.
    MissingRate,
    /// The codec family is outside the modelled set.
    UnsupportedCoding,
    /// HRD-managed MBn-to-EBn transfer needs codec HRD parameters not in H.222.0.
    HrdScheme,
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
            Self::UnsupportedCoding => "unsupported_coding",
            Self::HrdScheme => "hrd_scheme",
        }
    }
}

/// A finding from the T-STD main-buffer model.
///
/// These are typed T-STD events, not TR 101 290 indicators: the indicator set
/// has no free slot for MBn/EBn/Bn/Bsys findings, and the existing indicator
/// timings stay unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Event {
    /// Buffer occupancy exceeded its size (H.222.0 §2.4.2.7).
    Overflow {
        /// Affected buffer.
        buffer: Buffer,
        /// Elementary PID, or the PAT PID for Bsys.
        pid: Pid,
        /// Occupancy immediately after the offending byte(s).
        occupancy: u64,
        /// Capacity in bytes.
        capacity: u64,
        /// Caller timestamp of the finding.
        at: Duration,
    },
    /// Buffer went negative at an access-unit removal (§2.4.2.7).
    Underflow {
        /// Affected buffer.
        buffer: Buffer,
        /// Elementary PID.
        pid: Pid,
        /// Caller timestamp of the finding.
        at: Duration,
    },
    /// MBn did not empty within one second in leak mode (§2.4.2.7).
    NotEmptied {
        /// Affected PID.
        pid: Pid,
        /// Caller timestamp of the finding.
        at: Duration,
    },
    /// Delay through the buffers exceeded the applicable limit (§2.4.2.7).
    DataDelay {
        /// Elementary PID.
        pid: Pid,
        /// Observed delay.
        delay: Duration,
        /// Limit for this stream.
        limit: Duration,
        /// Caller timestamp of the finding.
        at: Duration,
    },
    /// Buffer could not be modelled because a value is missing.
    Unmodelled {
        /// Affected PID.
        pid: Pid,
        /// Affected buffer.
        buffer: Buffer,
        /// Typed reason.
        reason: Unmodelled,
    },
}
broadcast_core::impl_spec_display!(Event);

impl Event {
    /// Stable label for this event kind.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Overflow { .. } => "overflow",
            Self::Underflow { .. } => "underflow",
            Self::NotEmptied { .. } => "not_emptied",
            Self::DataDelay { .. } => "data_delay",
            Self::Unmodelled { .. } => "unmodelled",
        }
    }
}

/// One byte-count entry into a T-STD buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Feed {
    /// Number of PES payload bytes entering the buffer.
    pub bytes: u64,
    /// Caller timestamp of the arrival.
    pub at: Duration,
}

#[derive(Debug, Clone)]
struct BufferState {
    capacity: u64,
    rate_bps: u64,
    /// Whether `feed` drains continuously (TBsys only; §2.4.2.4).
    continuous_drain: bool,
    occupancy: u64,
    last: Duration,
    first_byte: Option<Duration>,
    empty_since_check: bool,
    next_empty_check: Option<Duration>,
    reported: bool,
    peak: u64,
}

impl BufferState {
    fn new(capacity: u64, rate_bps: u64, at: Duration) -> Self {
        Self::with_drain(capacity, rate_bps, at, false)
    }

    fn with_drain(capacity: u64, rate_bps: u64, at: Duration, continuous_drain: bool) -> Self {
        Self {
            capacity,
            rate_bps,
            continuous_drain,
            occupancy: 0,
            last: at,
            first_byte: None,
            empty_since_check: false,
            next_empty_check: None,
            reported: false,
            peak: 0,
        }
    }

    fn drain_to(&mut self, now: Duration) {
        let elapsed = now.saturating_sub(self.last);
        if elapsed.is_zero() || self.occupancy == 0 {
            self.last = now;
            self.arm(now);
            return;
        }
        let micros = (elapsed.as_secs().saturating_mul(MICROS_PER_SEC))
            .saturating_add(u64::from(elapsed.subsec_micros()));
        let drained = (micros.saturating_mul(self.rate_bps)) / MICROS_PER_SEC / BITS_PER_BYTE;
        if drained >= self.occupancy {
            self.occupancy = 0;
            self.first_byte = None;
            self.empty_since_check = true;
        } else {
            self.occupancy -= drained;
        }
        self.last = now;
        self.arm(now);
    }

    fn arm(&mut self, now: Duration) {
        if self.next_empty_check.is_none() {
            self.next_empty_check = Some(now + DELAY_LIMIT);
        }
    }

    fn feed(&mut self, bytes: u64, now: Duration) -> bool {
        if self.continuous_drain {
            self.drain_to(now);
        }
        if self.occupancy == 0 {
            self.first_byte = Some(now);
            self.empty_since_check = true;
        }
        self.occupancy = self.occupancy.saturating_add(bytes);
        self.peak = self.peak.max(self.occupancy);
        self.occupancy > self.capacity
    }

    fn set_rate(&mut self, rate_bps: u64) {
        self.rate_bps = rate_bps;
    }

    fn available_since_last(&self, at: Duration, rate_bps: u64) -> u64 {
        let micros = elapsed_micros(self.last, at);
        let bytes = (u128::from(micros) * u128::from(rate_bps))
            / u128::from(MICROS_PER_SEC)
            / u128::from(BITS_PER_BYTE);
        bytes.min(u128::from(self.occupancy)) as u64
    }

    fn drain_bytes(&mut self, bytes: u64) {
        self.occupancy = self.occupancy.saturating_sub(bytes);
        if self.occupancy == 0 {
            self.first_byte = None;
            self.empty_since_check = true;
        }
    }

    fn check_empty(&mut self, now: Duration) -> bool {
        let Some(deadline) = self.next_empty_check else {
            return false;
        };
        if now < deadline {
            return false;
        }
        let was_empty = core::mem::take(&mut self.empty_since_check);
        self.next_empty_check = Some(deadline + DELAY_LIMIT);
        !was_empty
    }
}

#[derive(Debug, Clone)]
struct StreamState {
    config: StreamConfig,
    mb: Option<BufferState>,
    eb: Option<BufferState>,
    bn: Option<BufferState>,
    method: TransferMethod,
    rbx_bps: u64,
    unmodelled: bool,
    access_unit_arrival: Option<Duration>,
}

/// Sizes and rates for one video stream, where `None` means "unmodelled".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VideoSizes {
    mb: Option<u64>,
    eb: Option<u64>,
    rx_bps: Option<u64>,
    rbx_bps: Option<u64>,
    reason: Option<Unmodelled>,
}

fn overhead_bytes(rate_bps: u64) -> u64 {
    // H.222.0 §2.4.2.4: BSmux = 0.004 s x rate and BSoh = (1/750) s x rate,
    // both in bits; divide once by eight to get bytes (Note 2).
    let micros = u128::from(rate_bps) * u128::from(MUX_FRACTION_MICROS)
        / u128::from(MICROS_PER_SEC)
        + u128::from(rate_bps) * u128::from(MICROS_PER_SEC)
            / u128::from(OH_DENOMINATOR)
            / u128::from(MICROS_PER_SEC);
    (micros / u128::from(BITS_PER_BYTE)) as u64
}

fn unavailable(reason: Unmodelled) -> VideoSizes {
    VideoSizes {
        mb: None,
        eb: None,
        rx_bps: None,
        rbx_bps: None,
        reason: Some(reason),
    }
}

fn video_sizes(config: &StreamConfig) -> VideoSizes {
    let levels = &config.levels;
    match config.coding {
        None => unavailable_reason_none(),
        Some(VideoCoding::Mpeg2) => {
            let (Some(rmax), Some(vbvmax)) = (levels.mpeg2_rmax_bps, levels.mpeg2_vbvmax_bits)
            else {
                return unavailable(Unmodelled::MissingLevelValue);
            };
            let Some(vbv) = config.vbv_buffer_size_bits else {
                return unavailable(Unmodelled::MissingBufferSize);
            };
            let overhead = overhead_bytes(rmax);
            let eb = vbv.div_ceil(BITS_PER_BYTE);
            let rbx_bps = if config.mpeg2_high_level {
                let Some(res) = config.stream_rate_bps else {
                    return unavailable(Unmodelled::MissingRate);
                };
                (res.saturating_mul(HIGH_LEVEL_RBX_NUMERATOR) / HIGH_LEVEL_RBX_DENOMINATOR)
                    .min(rmax)
            } else {
                rmax
            };
            let mb = config.descriptor_mb_size.unwrap_or_else(|| {
                if config.mpeg2_high_level {
                    overhead
                } else {
                    overhead
                        .saturating_add(vbvmax.div_ceil(BITS_PER_BYTE))
                        .saturating_sub(eb)
                }
            });
            VideoSizes {
                mb: Some(mb),
                eb: Some(eb),
                rx_bps: Some(rmax.saturating_mul(LEAK_FACTOR_NUMERATOR) / LEAK_FACTOR_DENOMINATOR),
                rbx_bps: Some(rbx_bps),
                reason: None,
            }
        }
        Some(VideoCoding::Avc) => {
            let (Some(max_br), Some(max_cpb)) = (levels.avc_max_br_units, levels.avc_max_cpb_units)
            else {
                return unavailable(Unmodelled::MissingLevelValue);
            };
            let Some(bitrate) = config.stream_rate_bps else {
                return unavailable(Unmodelled::MissingRate);
            };
            let rbx_bps = max_br.saturating_mul(AVC_CPB_SCALE);
            let overhead = overhead_bytes(rbx_bps.max(RX_AUDIO_BPS));
            let max_cpb_bits = max_cpb.saturating_mul(AVC_CPB_SCALE);
            let cpb_bits = config.cpb_size_bits.unwrap_or(max_cpb_bits);
            let eb = cpb_bits.div_ceil(BITS_PER_BYTE);
            VideoSizes {
                mb: Some(config.descriptor_mb_size.unwrap_or_else(|| {
                    overhead
                        .saturating_add(max_cpb_bits.div_ceil(BITS_PER_BYTE))
                        .saturating_sub(eb)
                })),
                eb: Some(eb),
                rx_bps: Some(
                    bitrate.saturating_mul(LEAK_FACTOR_NUMERATOR) / LEAK_FACTOR_DENOMINATOR,
                ),
                rbx_bps: Some(rbx_bps),
                reason: None,
            }
        }
        Some(VideoCoding::Hevc | VideoCoding::Vvc) => {
            let hevc = config.coding == Some(VideoCoding::Hevc);
            let max_br = if hevc {
                levels.hevc_max_br_bps
            } else {
                levels.vvc_max_br_bps
            };
            let max_cpb_bits = if hevc {
                levels.hevc_max_cpb_bits
            } else {
                levels.vvc_max_cpb_bits
            };
            let cpb_factor = if hevc {
                levels.hevc_cpb_nal_factor
            } else {
                levels.vvc_cpb_nal_factor
            };
            let br_factor = if hevc {
                levels.hevc_br_nal_factor
            } else {
                levels.vvc_br_nal_factor
            };
            let br_vlc_factor = if hevc {
                levels.hevc_br_vlc_factor
            } else {
                levels.vvc_br_vlc_factor
            };
            let (
                Some(max_br),
                Some(max_cpb_bits),
                Some(cpb_factor),
                Some(br_factor),
                Some(br_vlc_factor),
            ) = (max_br, max_cpb_bits, cpb_factor, br_factor, br_vlc_factor)
            else {
                return unavailable(Unmodelled::MissingLevelValue);
            };
            let Some(bitrate) = config.stream_rate_bps else {
                return unavailable(Unmodelled::MissingRate);
            };
            let rbx_bps = max_br.saturating_mul(br_factor);
            let overhead = overhead_bytes(rbx_bps.max(RX_AUDIO_BPS));
            let nal_cpb_bits = max_cpb_bits.saturating_mul(cpb_factor);
            let cpb_bits = config.cpb_size_bits.unwrap_or(nal_cpb_bits);
            let eb = cpb_bits.div_ceil(BITS_PER_BYTE);
            VideoSizes {
                mb: Some(config.descriptor_mb_size.unwrap_or_else(|| {
                    overhead
                        .saturating_add(nal_cpb_bits.div_ceil(BITS_PER_BYTE))
                        .saturating_sub(eb)
                })),
                eb: Some(eb),
                rx_bps: Some(
                    bitrate
                        .saturating_mul(br_factor)
                        .saturating_div(br_vlc_factor.max(1)),
                ),
                rbx_bps: Some(rbx_bps),
                reason: None,
            }
        }
    }
}

fn unavailable_reason_none() -> VideoSizes {
    VideoSizes {
        mb: None,
        eb: None,
        rx_bps: None,
        rbx_bps: None,
        reason: None,
    }
}

/// A sans-IO H.222.0 §2.4.2 main-buffer model.
///
/// Callers supply stream parameters and packet arrival times; no clock is
/// read, and no size or rate missing from H.222.0 is chosen by the library.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Tstd {
    bsys: BufferState,
    streams: alloc::collections::BTreeMap<Pid, StreamState>,
    transport_rate: u64,
    events: alloc::vec::Vec<Event>,
}

impl Tstd {
    /// Create a model anchored at `now`. `transport_rate` is the TS byte rate
    /// needed by equation 2-7 (Rsys).
    #[must_use]
    pub fn new(transport_rate: u64, now: Duration) -> Self {
        Self {
            bsys: BufferState::with_drain(BS_SYS_SIZE, RX_SYS_BPS, now, true),
            streams: alloc::collections::BTreeMap::new(),
            transport_rate,
            events: alloc::vec::Vec::new(),
        }
    }

    /// Replace the caller's estimate of the TS byte rate (equation 2-7).
    pub fn set_transport_rate(&mut self, rate: u64) {
        self.transport_rate = rate.max(1);
    }

    /// Rsys in byte/s (H.222.0 §2.4.2.4 equation 2-7).
    #[must_use]
    pub fn rsys_bytes_per_sec(&self) -> u64 {
        self.transport_rate
            .saturating_mul(BITS_PER_BYTE)
            .saturating_div(RSYS_TRANSPORT_DIVISOR)
            .max(RSYS_FLOOR_BPS)
            / BITS_PER_BYTE
    }

    /// Rsys in bit/s (H.222.0 §2.4.2.4 equation 2-7).
    #[must_use]
    pub fn rsys_bps(&self) -> u64 {
        self.rsys_bytes_per_sec().saturating_mul(BITS_PER_BYTE)
    }

    /// Register a stream. `coding = None` means a systems-data PID.
    ///
    /// If a value needed for MBn/EBn is missing, the stream is reported as
    /// [`Event::Unmodelled`] and no buffer is fabricated for it.
    pub fn add_stream(&mut self, config: StreamConfig, now: Duration) {
        let sizes = video_sizes(&config);
        let hrd_unmodelled = config.hrd_management;
        if let Some(reason) = sizes.reason {
            self.events.push(Event::Unmodelled {
                pid: config.pid,
                buffer: Buffer::Mbn,
                reason,
            });
        } else if hrd_unmodelled {
            self.events.push(Event::Unmodelled {
                pid: config.pid,
                buffer: Buffer::Ebn,
                reason: Unmodelled::HrdScheme,
            });
        }
        // §2.4.2.4: vbv_delay applies only to MPEG-2 video when the STD
        // descriptor is present, leak_valid = 0 and vbv_delay != 0xFFFF.
        // Every other case (and every AVC/HEVC/VVC stream) uses the leak
        // method; HRD-managed streams are reported unmodelled.
        let method = if config.coding == Some(VideoCoding::Mpeg2)
            && config.std_descriptor_present
            && !config.leak_valid
            && matches!(config.vbv_delay, Some(delay) if delay != u16::MAX)
        {
            TransferMethod::VbvDelay
        } else {
            TransferMethod::Leak
        };
        let mb = sizes
            .mb
            .map(|size| BufferState::new(size, sizes.rx_bps.unwrap_or(RX_AUDIO_BPS), now));
        let eb = sizes.eb.map(|size| BufferState::new(size, 0, now));
        let mut bn = None;
        if let Some(channels) = config.adts_channels {
            let (capacity, rate) = adts_buffer(channels);
            bn = Some(BufferState::new(capacity, rate, now));
        } else if config.coding.is_none() {
            bn = Some(BufferState::new(BS_AUDIO_SIZE, RX_SYS_BPS, now));
        }
        self.streams.insert(
            config.pid,
            StreamState {
                config,
                mb,
                eb,
                bn,
                method,
                rbx_bps: sizes.rbx_bps.unwrap_or(0),
                unmodelled: sizes.reason.is_some() || hrd_unmodelled,
                access_unit_arrival: None,
            },
        );
    }

    /// Current occupancy of one buffer, or `None` when unmodelled.
    #[must_use]
    pub fn occupancy(&self, pid: Pid, buffer: Buffer) -> Option<u64> {
        match buffer {
            Buffer::Bsys => Some(self.bsys.occupancy),
            Buffer::Bn | Buffer::Mbn | Buffer::Ebn => {
                let state = self.streams.get(&pid)?;
                match buffer {
                    Buffer::Bn => state.bn.as_ref().map(|b| b.occupancy),
                    Buffer::Mbn => state.mb.as_ref().map(|b| b.occupancy),
                    Buffer::Ebn => state.eb.as_ref().map(|b| b.occupancy),
                    Buffer::Bsys => unreachable!(),
                }
            }
        }
    }

    /// Feed system-information payload bytes into Bsys.
    pub fn feed_system(&mut self, bytes: u64, at: Duration) {
        let rate = self.rsys_bps();
        self.bsys.set_rate(rate);
        if self.bsys.feed(bytes, at) && !self.bsys.reported {
            self.bsys.reported = true;
            push_overflow(&mut self.events, Buffer::Bsys, PID_SYSTEM, at, &self.bsys);
        }
        self.reset_overflow_flag(Buffer::Bsys, PID_SYSTEM);
        self.check_delay(Buffer::Bsys, PID_SYSTEM, DELAY_LIMIT, at);
    }

    /// Check the one-second MBn empty requirement (H.222.0 §2.4.2.7,
    /// leak method only). Call at each one-second boundary.
    pub fn check_mbn_empty(&mut self, pid: Pid, at: Duration) {
        let Some(state) = self.streams.get_mut(&pid) else {
            return;
        };
        if state.method != TransferMethod::Leak {
            return;
        }
        let Some(mb) = state.mb.as_mut() else {
            return;
        };
        if mb.check_empty(at) {
            self.events.push(Event::NotEmptied { pid, at });
        }
    }

    /// Feed PES payload bytes of one elementary stream.
    pub fn feed_es(&mut self, pid: Pid, bytes: u64, at: Duration) {
        let Some(state) = self.streams.get_mut(&pid) else {
            return;
        };
        if state.unmodelled {
            return;
        }
        if state.access_unit_arrival.is_none() {
            state.access_unit_arrival = Some(at);
        }
        let report_bn = state.config.adts_channels.is_some();
        if let Some(bn) = state.bn.as_mut()
            && bn.feed(bytes, at)
            && report_bn
            && !bn.reported
        {
            bn.reported = true;
            push_overflow(&mut self.events, Buffer::Bn, pid, at, bn);
        }
        let method = state.method;
        let rbx = state.rbx_bps;
        let ready = match (state.mb.as_ref(), method, rbx) {
            (Some(mb), TransferMethod::Leak, rate) if rate > 0 => mb.available_since_last(at, rate),
            _ => 0,
        };
        if ready > 0 {
            self.leak(pid, ready, at);
        }
        let state = self.streams.get_mut(&pid).expect("stream just checked");
        if let Some(mb) = state.mb.as_mut()
            && mb.feed(bytes, at)
            && !mb.reported
        {
            mb.reported = true;
            push_overflow(&mut self.events, Buffer::Mbn, pid, at, mb);
        }
        self.reset_overflow_flag(Buffer::Bn, pid);
        self.reset_overflow_flag(Buffer::Mbn, pid);
        let limit = self.streams.get(&pid).map_or(DELAY_LIMIT, |s| {
            if s.config.still_picture {
                STILL_PICTURE_DELAY_LIMIT
            } else if s.config.coding.is_some_and(|c| c != VideoCoding::Mpeg2) {
                EXTENDED_VIDEO_DELAY_LIMIT
            } else {
                DELAY_LIMIT
            }
        });
        let _ = limit;
    }

    /// Transfer `bytes` from MBn to EBn under the leak method, bounded by
    /// EBn capacity. Header bytes are discarded; payload enters EBn whole.
    pub fn leak(&mut self, pid: Pid, bytes: u64, at: Duration) {
        let Some(state) = self.streams.get_mut(&pid) else {
            return;
        };
        let (Some(mb), Some(eb)) = (state.mb.as_mut(), state.eb.as_mut()) else {
            return;
        };
        let room = eb.capacity.saturating_sub(eb.occupancy);
        let moved = bytes.min(room);
        // §2.4.2.4 leak method: when EBn is full, no data leaves MBn.
        if moved == 0 {
            return;
        }
        mb.drain_bytes(moved);
        mb.last = at;
        eb.feed(moved, at);
    }

    /// Transfer `bytes` from MBn to EBn at `tdn(j) - vbv_delay(j)` under the
    /// `vbv_delay` method (H.222.0 §2.4.2.4 equation 2-6).
    pub fn transfer_vbv(&mut self, pid: Pid, bytes: u64, at: Duration) {
        self.leak(pid, bytes, at);
    }

    /// Remove one access unit's bytes from EBn or Bn at its decoding time.
    /// Underflow is reported unless the stream permits it (`low_delay` or
    /// trick mode).
    pub fn remove_access_unit(&mut self, pid: Pid, bytes: u64, at: Duration) {
        let Some(state) = self.streams.get_mut(&pid) else {
            return;
        };
        let limit = if state.config.still_picture {
            STILL_PICTURE_DELAY_LIMIT
        } else if state.config.coding.is_some_and(|c| c != VideoCoding::Mpeg2) {
            EXTENDED_VIDEO_DELAY_LIMIT
        } else {
            DELAY_LIMIT
        };
        if let Some(arrival) = state.access_unit_arrival.take() {
            let delay = at.saturating_sub(arrival);
            if delay > limit {
                self.events.push(Event::DataDelay {
                    pid,
                    delay,
                    limit,
                    at,
                });
            }
        }
        let is_video = state.eb.is_some();
        let target = state.eb.as_mut().or(state.bn.as_mut());
        let Some(buffer) = target else {
            return;
        };
        if buffer.occupancy < bytes && !state.config.low_delay {
            self.events.push(Event::Underflow {
                buffer: if is_video { Buffer::Ebn } else { Buffer::Bn },
                pid,
                at,
            });
        }
        buffer.occupancy = buffer.occupancy.saturating_sub(bytes);
        if buffer.occupancy == 0 {
            buffer.first_byte = None;
        }
    }

    /// Highest Bsys occupancy observed since the model was created.
    #[must_use]
    pub fn bsys_peak(&self) -> u64 {
        self.bsys.peak
    }

    /// Highest occupancy observed in one buffer since the model was created.
    #[must_use]
    pub fn peak_occupancy(&self, pid: Pid, buffer: Buffer) -> Option<u64> {
        match buffer {
            Buffer::Bsys => Some(self.bsys.peak),
            Buffer::Bn => self
                .streams
                .get(&pid)
                .and_then(|s| s.bn.as_ref().map(|b| b.peak)),
            Buffer::Mbn => self
                .streams
                .get(&pid)
                .and_then(|s| s.mb.as_ref().map(|b| b.peak)),
            Buffer::Ebn => self
                .streams
                .get(&pid)
                .and_then(|s| s.eb.as_ref().map(|b| b.peak)),
        }
    }

    /// Whether a stream has a usable buffer of the named kind.
    #[must_use]
    pub fn is_modelled(&self, pid: Pid, buffer: Buffer) -> bool {
        self.occupancy(pid, buffer).is_some()
    }

    /// Configured capacity of one buffer, when modelled.
    #[must_use]
    pub fn buffer_capacity(&self, pid: Pid, buffer: Buffer) -> Option<u64> {
        let state = self.streams.get(&pid)?;
        match buffer {
            Buffer::Bsys => Some(self.bsys.capacity),
            Buffer::Bn => state.bn.as_ref().map(|b| b.capacity),
            Buffer::Mbn => state.mb.as_ref().map(|b| b.capacity),
            Buffer::Ebn => state.eb.as_ref().map(|b| b.capacity),
        }
    }

    /// Number of streams registered with the model.
    #[must_use]
    pub fn stream_count(&self) -> usize {
        self.streams.len()
    }

    /// Take all findings collected since the last call.
    pub fn take_events(&mut self) -> alloc::vec::Vec<Event> {
        core::mem::take(&mut self.events)
    }

    fn reset_overflow_flag(&mut self, buffer: Buffer, pid: Pid) {
        let empty = match buffer {
            Buffer::Bsys => self.bsys.occupancy == 0,
            Buffer::Bn => self
                .streams
                .get(&pid)
                .and_then(|s| s.bn.as_ref())
                .is_some_and(|b| b.occupancy == 0),
            Buffer::Mbn | Buffer::Ebn => self
                .streams
                .get(&pid)
                .and_then(|s| s.mb.as_ref())
                .is_some_and(|b| b.occupancy == 0),
        };
        if empty {
            let state = match buffer {
                Buffer::Bsys => Some(&mut self.bsys),
                Buffer::Bn => self.streams.get_mut(&pid).and_then(|s| s.bn.as_mut()),
                Buffer::Mbn => self.streams.get_mut(&pid).and_then(|s| s.mb.as_mut()),
                Buffer::Ebn => self.streams.get_mut(&pid).and_then(|s| s.eb.as_mut()),
            };
            if let Some(state) = state {
                state.reported = false;
            }
        }
    }

    fn check_delay(&mut self, buffer: Buffer, pid: Pid, limit: Duration, at: Duration) {
        let state = match buffer {
            Buffer::Bsys => Some(&self.bsys),
            Buffer::Bn => self.streams.get(&pid).and_then(|s| s.bn.as_ref()),
            Buffer::Mbn => self.streams.get(&pid).and_then(|s| s.mb.as_ref()),
            Buffer::Ebn => self.streams.get(&pid).and_then(|s| s.eb.as_ref()),
        };
        let Some(state) = state else {
            return;
        };
        let Some(first) = state.first_byte else {
            return;
        };
        let delay = at.saturating_sub(first);
        if delay > limit {
            self.events.push(Event::DataDelay {
                pid,
                delay,
                limit,
                at,
            });
        }
    }
}

fn push_overflow(
    events: &mut alloc::vec::Vec<Event>,
    buffer: Buffer,
    pid: Pid,
    at: Duration,
    state: &BufferState,
) {
    events.push(Event::Overflow {
        buffer,
        pid,
        occupancy: state.occupancy,
        capacity: state.capacity,
        at,
    });
}

fn elapsed_micros(from: Duration, to: Duration) -> u64 {
    let elapsed = to.saturating_sub(from);
    (elapsed.as_secs().saturating_mul(MICROS_PER_SEC))
        .saturating_add(u64::from(elapsed.subsec_micros()))
}

fn adts_buffer(channels: u8) -> (u64, u64) {
    match channels {
        0..=2 => (BS_ADTS_STEREO_SIZE, ADTS_STEREO_RX_BPS),
        3..=8 => (BS_ADTS_SURROUND_SIZE, ADTS_SURROUND_RX_BPS),
        9..=12 => (BS_ADTS_MULTI_SIZE, ADTS_MULTI_RX_BPS),
        _ => (BS_ADTS_WIDE_SIZE, ADTS_WIDE_RX_BPS),
    }
}

impl LevelValues {
    /// Caller's MPEG-2 level values, with all other tables unknown.
    #[must_use]
    pub const fn with_mpeg2(mut self, rmax_bps: u64, vbvmax_bits: u64) -> Self {
        self.mpeg2_rmax_bps = Some(rmax_bps);
        self.mpeg2_vbvmax_bits = Some(vbvmax_bits);
        self
    }

    /// Caller's H.264 level values, with all other tables unknown.
    #[must_use]
    pub const fn with_avc(mut self, max_br_units: u64, max_cpb_units: u64) -> Self {
        self.avc_max_br_units = Some(max_br_units);
        self.avc_max_cpb_units = Some(max_cpb_units);
        self
    }
}

impl StreamConfig {
    /// Create a stream configuration with no coded sizes or rates.
    #[must_use]
    pub fn new(pid: Pid, coding: Option<VideoCoding>) -> Self {
        Self {
            pid,
            coding,
            still_picture: false,
            adts_channels: None,
            vbv_buffer_size_bits: None,
            cpb_size_bits: None,
            stream_rate_bps: None,
            std_descriptor_present: false,
            leak_valid: false,
            mpeg2_high_level: false,
            vbv_delay: None,
            low_delay: false,
            hrd_management: false,
            descriptor_mb_size: None,
            levels: LevelValues::unknown(),
        }
    }

    /// Set the MPEG-2 sequence header's `vbv_buffer_size` in bits.
    #[must_use]
    pub const fn with_vbv_buffer_size_bits(mut self, bits: u64) -> Self {
        self.vbv_buffer_size_bits = Some(bits);
        self
    }

    /// Set the HRD CPB size in bytes.
    #[must_use]
    pub const fn with_cpb_size_bits(mut self, bytes: u64) -> Self {
        self.cpb_size_bits = Some(bytes);
        self
    }

    /// Set the stream's coded bit rate in bit/s.
    #[must_use]
    pub const fn with_rate_bps(mut self, bps: u64) -> Self {
        self.stream_rate_bps = Some(bps);
        self
    }

    /// Set the STD descriptor's presence and `leak_valid_flag`.
    #[must_use]
    pub const fn with_std_descriptor(mut self, leak_valid: bool) -> Self {
        self.std_descriptor_present = true;
        self.leak_valid = leak_valid;
        self
    }

    /// Select the H.222.0 §2.4.2.4 High/High-1440 level formulas.
    #[must_use]
    pub const fn with_mpeg2_high_level(mut self) -> Self {
        self.mpeg2_high_level = true;
        self
    }

    /// Set the current access unit's `vbv_delay` (0xFFFF means absent).
    #[must_use]
    pub const fn with_vbv_delay(mut self, delay: u16) -> Self {
        self.vbv_delay = Some(delay);
        self
    }

    /// Allow EBn underflow (`low_delay` / trick mode).
    #[must_use]
    pub const fn with_low_delay(mut self) -> Self {
        self.low_delay = true;
        self
    }

    /// Mark this as still-picture video (60 s delay allowance).
    #[must_use]
    pub const fn with_still_picture(mut self) -> Self {
        self.still_picture = true;
        self
    }

    /// Set HRD-managed transfer (not modelled; reported as unmodelled).
    #[must_use]
    pub const fn with_hrd_management(mut self) -> Self {
        self.hrd_management = true;
        self
    }

    /// Set ADTS channel count (selects the H.222 BSn/Rxn table).
    #[must_use]
    pub const fn with_adts_channels(mut self, channels: u8) -> Self {
        self.adts_channels = Some(channels);
        self
    }

    /// Set the MultiplexBuffer descriptor's `MB_buffer_size`.
    #[must_use]
    pub const fn with_mb_size(mut self, bytes: u64) -> Self {
        self.descriptor_mb_size = Some(bytes);
        self
    }

    /// Set the caller's level table.
    #[must_use]
    pub const fn with_levels(mut self, levels: LevelValues) -> Self {
        self.levels = levels;
        self
    }
}
