//! SMPTE ST 2110-30:2025 PCM audio over RTP
//! (`private/specs/smpte_st2110-30_2025_pcm_audio_rtp.pdf`, transcribed in
//! `private/specs-verified/smpte/st2110/st2110-30-audio.md`).
//!
//! ST 2110-30 defines no payload header of its own (§6.2.1): the payload is
//! the linear PCM of AES67, which is `L16` (RFC 3551 §4.5.11,
//! `private/specs-verified/ietf/specs/rfc3551_rtp_av_profile.txt`) or `L24`
//! (RFC 3190 §4, `private/specs/rfc3190_rtp_24bit_audio.txt`): signed two's
//! complement samples, most significant octet first, the channels of one
//! sampling instant in consecutive octets and in the same packet (RFC 3190
//! §7). The RTP clock runs at the sampling rate (§6.1).
//!
//! This module holds that sample framing ([`decode_samples`],
//! [`encode_samples`]), the packet time of a stream ([`frames_per_packet`]),
//! the conformance levels of §7 Tables 2 and 3 ([`ConformanceLevel`]), the
//! `channel-order` parameter of §6.2.2 ([`AudioFmtp`], [`ChannelOrder`]) and a
//! reader that turns packets back into runs of samples ([`depacketise`]).
//! AES67 itself is not held; nothing here encodes a rule that only AES67
//! states.

use super::{FmtpParam, Reassembly, fmtp_entries, unit_dropped};
use crate::error::{Error, Result};
use crate::header::RtpPacket;
use crate::ids::SeqNo;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use broadcast_core::Parse;
use broadcast_core::damage::Damage;
use broadcast_core::error::InvalidValue;
use broadcast_core::wire::Reader;
use core::fmt;
use core::ops::Range;
use core::time::Duration;

fn invalid(field: &'static str, value: u64, reason: &'static str) -> Error {
    Error::InvalidValue(InvalidValue::new(field, value, reason))
}

/// SDP encoding name of 16-bit linear PCM (RFC 3551 §4.5.11).
pub const L16_ENCODING_NAME: &str = "L16";
/// SDP encoding name of 24-bit linear PCM (RFC 3190 §4).
pub const L24_ENCODING_NAME: &str = "L24";
/// Octets of one `L16` sample.
pub const L16_SAMPLE_OCTETS: usize = 2;
/// Octets of one `L24` sample.
pub const L24_SAMPLE_OCTETS: usize = 3;
const L24_MIN: i32 = -(1 << (L24_SAMPLE_OCTETS as u32 * u8::BITS - 1));
const L24_MAX: i32 = (1 << (L24_SAMPLE_OCTETS as u32 * u8::BITS - 1)) - 1;

/// The linear PCM sample format of a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PcmEncoding {
    /// 16-bit samples (RFC 3551 §4.5.11).
    L16,
    /// 24-bit samples (RFC 3190 §4).
    L24,
}

impl PcmEncoding {
    /// The SDP encoding name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::L16 => L16_ENCODING_NAME,
            Self::L24 => L24_ENCODING_NAME,
        }
    }

    /// The encoding an `a=rtpmap` encoding name names, if it is one of these.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::L16, Self::L24]
            .into_iter()
            .find(|encoding| encoding.name() == name)
    }

    /// Octets of one sample.
    #[must_use]
    pub const fn sample_octets(&self) -> usize {
        match self {
            Self::L16 => L16_SAMPLE_OCTETS,
            Self::L24 => L24_SAMPLE_OCTETS,
        }
    }

    const fn range(&self) -> (i32, i32) {
        match self {
            Self::L16 => (i16::MIN as i32, i16::MAX as i32),
            Self::L24 => (L24_MIN, L24_MAX),
        }
    }
}

broadcast_core::impl_spec_display!(PcmEncoding);

/// What a stream carries: the sample format, the sampling rate (which is also
/// the RTP clock rate, §6.1) and the channel count, as `a=rtpmap` states them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PcmFormat {
    encoding: PcmEncoding,
    sample_rate: u32,
    channels: u16,
}

impl PcmFormat {
    /// A format.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a zero sampling rate or channel count.
    pub fn new(encoding: PcmEncoding, sample_rate: u32, channels: u16) -> Result<Self> {
        if sample_rate == 0 {
            return Err(invalid(
                "pcm_sample_rate",
                0,
                "sampling rate must be non-zero",
            ));
        }
        if channels == 0 {
            return Err(invalid(
                "pcm_channels",
                0,
                "a stream carries at least one channel",
            ));
        }
        Ok(Self {
            encoding,
            sample_rate,
            channels,
        })
    }

    /// The sample format.
    #[must_use]
    pub const fn encoding(&self) -> PcmEncoding {
        self.encoding
    }

    /// The sampling rate in Hz, also the RTP clock rate.
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The channel count.
    #[must_use]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// Octets of one sampling instant: one sample of every channel.
    #[must_use]
    pub const fn frame_octets(&self) -> usize {
        self.encoding.sample_octets() * self.channels as usize
    }
}

/// The interleaved samples of a payload, channel by channel within each
/// sampling instant, sign-extended to `i32`.
///
/// # Errors
///
/// [`Error::InvalidValue`] (`pcm_payload_len`) when the payload is not a whole
/// number of sampling instants (RFC 3190 §7 keeps every channel of an instant
/// in one packet).
pub fn decode_samples(format: &PcmFormat, payload: &[u8]) -> Result<Vec<i32>> {
    if !payload.len().is_multiple_of(format.frame_octets()) {
        return Err(invalid(
            "pcm_payload_len",
            payload.len() as u64,
            "not a whole number of sampling instants",
        ));
    }
    let mut r = Reader::new(payload);
    let count = payload.len() / format.encoding.sample_octets();
    let samples = (0..count).map(|_| match format.encoding {
        PcmEncoding::L16 => r.i16(L16_ENCODING_NAME).map(i32::from),
        PcmEncoding::L24 => r.i24(L24_ENCODING_NAME),
    });
    Ok(samples.collect::<core::result::Result<Vec<_>, _>>()?)
}

/// Append the payload of interleaved `samples` to `out`; `out` is unchanged on
/// error.
///
/// # Errors
///
/// [`Error::InvalidValue`] when `samples` is not a whole number of sampling
/// instants (`pcm_samples_len`) or a sample is outside the encoding's range
/// (`pcm_sample`).
pub fn encode_samples(format: &PcmFormat, samples: &[i32], out: &mut Vec<u8>) -> Result<()> {
    if !samples.len().is_multiple_of(usize::from(format.channels)) {
        return Err(invalid(
            "pcm_samples_len",
            samples.len() as u64,
            "not a whole number of sampling instants",
        ));
    }
    let (min, max) = format.encoding.range();
    if let Some(&bad) = samples.iter().find(|&&s| s < min || s > max) {
        return Err(invalid(
            "pcm_sample",
            u64::from(bad.unsigned_abs()),
            "outside the encoding's range",
        ));
    }
    let octets = format.encoding.sample_octets();
    out.reserve(samples.len() * octets);
    for sample in samples {
        let be = sample.to_be_bytes();
        out.extend_from_slice(&be[be.len() - octets..]);
    }
    Ok(())
}

const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// Sampling instants per packet for a packet time (§7: the packet time of a
/// conformance level; one sampling-clock tick per instant, §6.1).
///
/// 1 ms at 44.1 kHz, which §6.1 recommends receivers also accept, is not a
/// whole number of instants; its packet size is an AES67 rule that is not
/// held here, so a caller states the instant count itself and uses
/// [`packet_frames`] and [`packet_time`].
///
/// # Errors
///
/// [`Error::InvalidValue`] (`pcm_packet_time`) when the packet time is not a
/// whole, non-zero number of sampling periods.
pub fn frames_per_packet(sample_rate: u32, packet_time: Duration) -> Result<u32> {
    let ticks = u128::from(sample_rate) * packet_time.as_nanos();
    if ticks == 0 || !ticks.is_multiple_of(NANOS_PER_SECOND) {
        return Err(invalid(
            "pcm_packet_time",
            u64::from(sample_rate),
            "not a whole number of sampling periods",
        ));
    }
    u32::try_from(ticks / NANOS_PER_SECOND)
        .map_err(|_| invalid("pcm_packet_time", 0, "too many sampling instants"))
}

/// The packet time of `frames` sampling instants at `sample_rate`, or `None`
/// when it is not a whole number of nanoseconds or the rate is zero.
#[must_use]
pub fn packet_time(sample_rate: u32, frames: u32) -> Option<Duration> {
    let nanos = u128::from(frames) * NANOS_PER_SECOND;
    let rate = u128::from(sample_rate);
    if rate == 0 || !nanos.is_multiple_of(rate) {
        return None;
    }
    u64::try_from(nanos / rate).ok().map(Duration::from_nanos)
}

/// The split of `total_frames` sampling instants into packets of
/// `frames_per_packet` instants, as ranges of instants; the RTP timestamp of a
/// packet advances by its range's start (§6.1: the RTP clock is the sampling
/// clock).
///
/// # Errors
///
/// [`Error::InvalidValue`] (`pcm_frames_per_packet`) for zero.
pub fn packet_frames(total_frames: usize, frames_per_packet: u32) -> Result<Vec<Range<usize>>> {
    if frames_per_packet == 0 {
        return Err(invalid(
            "pcm_frames_per_packet",
            0,
            "a packet carries at least one sampling instant",
        ));
    }
    Ok(super::chunks(total_frames, frames_per_packet as usize))
}

/// The base sampling rate every level uses, in Hz (§6.1: mandatory).
pub const BASE_SAMPLE_RATE: u32 = 48_000;
/// The higher sampling rate of the `X` levels, in Hz (§6.1, §7).
pub const HIGH_SAMPLE_RATE: u32 = 96_000;
/// The packet time of levels A and AX (§7 Tables 2 and 3).
pub const STANDARD_PACKET_TIME: Duration = Duration::from_micros(1_000);
/// The packet time of levels B, BX, C and CX (§7 Tables 2 and 3).
pub const SHORT_PACKET_TIME: Duration = Duration::from_micros(125);
const STEREO_GROUP_LIMIT: u16 = 4;
const SINGLE_STREAM_LIMIT: u16 = 8;
const FIRST_MULTICHANNEL: u16 = 9;
const HIGH_RATE_CHANNEL_LIMIT: u16 = 32;
const CHANNEL_LIMIT: u16 = 64;

/// One row of §7 Table 2 or Table 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct LevelRow {
    /// Sampling clock rate in Hz.
    pub sample_rate: u32,
    /// Packet time.
    pub packet_time: Duration,
    /// Fewest channels.
    pub min_channels: u16,
    /// Most channels.
    pub max_channels: u16,
}

const fn row(sample_rate: u32, packet_time: Duration, low: u16, high: u16) -> LevelRow {
    LevelRow {
        sample_rate,
        packet_time,
        min_channels: low,
        max_channels: high,
    }
}

const SENDER_A: [LevelRow; 1] = [row(
    BASE_SAMPLE_RATE,
    STANDARD_PACKET_TIME,
    1,
    SINGLE_STREAM_LIMIT,
)];
const SENDER_AX: [LevelRow; 1] = [row(
    HIGH_SAMPLE_RATE,
    STANDARD_PACKET_TIME,
    1,
    STEREO_GROUP_LIMIT,
)];
const SENDER_B: [LevelRow; 1] = [row(
    BASE_SAMPLE_RATE,
    SHORT_PACKET_TIME,
    1,
    SINGLE_STREAM_LIMIT,
)];
const SENDER_BX: [LevelRow; 1] = [row(
    HIGH_SAMPLE_RATE,
    SHORT_PACKET_TIME,
    1,
    SINGLE_STREAM_LIMIT,
)];
const SENDER_C: [LevelRow; 1] = [row(
    BASE_SAMPLE_RATE,
    SHORT_PACKET_TIME,
    FIRST_MULTICHANNEL,
    CHANNEL_LIMIT,
)];
const SENDER_CX: [LevelRow; 1] = [row(
    HIGH_SAMPLE_RATE,
    SHORT_PACKET_TIME,
    FIRST_MULTICHANNEL,
    HIGH_RATE_CHANNEL_LIMIT,
)];

const RECEIVER_A: [LevelRow; 1] = SENDER_A;
const RECEIVER_AX: [LevelRow; 2] = [
    row(
        BASE_SAMPLE_RATE,
        STANDARD_PACKET_TIME,
        1,
        SINGLE_STREAM_LIMIT,
    ),
    row(
        HIGH_SAMPLE_RATE,
        STANDARD_PACKET_TIME,
        1,
        STEREO_GROUP_LIMIT,
    ),
];
const RECEIVER_B: [LevelRow; 2] = [
    row(
        BASE_SAMPLE_RATE,
        STANDARD_PACKET_TIME,
        1,
        SINGLE_STREAM_LIMIT,
    ),
    row(BASE_SAMPLE_RATE, SHORT_PACKET_TIME, 1, SINGLE_STREAM_LIMIT),
];
const RECEIVER_BX: [LevelRow; 4] = [
    row(
        BASE_SAMPLE_RATE,
        STANDARD_PACKET_TIME,
        1,
        SINGLE_STREAM_LIMIT,
    ),
    row(BASE_SAMPLE_RATE, SHORT_PACKET_TIME, 1, SINGLE_STREAM_LIMIT),
    row(
        HIGH_SAMPLE_RATE,
        STANDARD_PACKET_TIME,
        1,
        STEREO_GROUP_LIMIT,
    ),
    row(HIGH_SAMPLE_RATE, SHORT_PACKET_TIME, 1, SINGLE_STREAM_LIMIT),
];
const RECEIVER_C: [LevelRow; 2] = [
    row(
        BASE_SAMPLE_RATE,
        STANDARD_PACKET_TIME,
        1,
        SINGLE_STREAM_LIMIT,
    ),
    row(BASE_SAMPLE_RATE, SHORT_PACKET_TIME, 1, CHANNEL_LIMIT),
];
const RECEIVER_CX: [LevelRow; 4] = [
    row(
        BASE_SAMPLE_RATE,
        STANDARD_PACKET_TIME,
        1,
        SINGLE_STREAM_LIMIT,
    ),
    row(BASE_SAMPLE_RATE, SHORT_PACKET_TIME, 1, CHANNEL_LIMIT),
    row(
        HIGH_SAMPLE_RATE,
        STANDARD_PACKET_TIME,
        1,
        STEREO_GROUP_LIMIT,
    ),
    row(
        HIGH_SAMPLE_RATE,
        SHORT_PACKET_TIME,
        1,
        HIGH_RATE_CHANNEL_LIMIT,
    ),
];

/// A conformance level of §7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ConformanceLevel {
    /// Level A: every sender and receiver conforms to it.
    A,
    /// Level AX.
    Ax,
    /// Level B.
    B,
    /// Level BX.
    Bx,
    /// Level C.
    C,
    /// Level CX.
    Cx,
}

impl ConformanceLevel {
    /// Every level, in table order.
    pub const ALL: [Self; 6] = [Self::A, Self::Ax, Self::B, Self::Bx, Self::C, Self::Cx];

    /// The level's name as the tables spell it.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::A => "A",
            Self::Ax => "AX",
            Self::B => "B",
            Self::Bx => "BX",
            Self::C => "C",
            Self::Cx => "CX",
        }
    }

    /// The level's rows of Table 2 (senders).
    #[must_use]
    pub const fn sender_rows(&self) -> &'static [LevelRow] {
        match self {
            Self::A => &SENDER_A,
            Self::Ax => &SENDER_AX,
            Self::B => &SENDER_B,
            Self::Bx => &SENDER_BX,
            Self::C => &SENDER_C,
            Self::Cx => &SENDER_CX,
        }
    }

    /// The level's rows of Table 3 (receivers): a receiver of the level
    /// accepts every combination each row admits.
    #[must_use]
    pub const fn receiver_rows(&self) -> &'static [LevelRow] {
        match self {
            Self::A => &RECEIVER_A,
            Self::Ax => &RECEIVER_AX,
            Self::B => &RECEIVER_B,
            Self::Bx => &RECEIVER_BX,
            Self::C => &RECEIVER_C,
            Self::Cx => &RECEIVER_CX,
        }
    }

    /// Whether a stream of this shape is one a sender of the level sends
    /// (Table 2).
    #[must_use]
    pub fn sender_admits(&self, shape: &StreamShape) -> bool {
        self.sender_rows().iter().any(|row| shape.fits(row))
    }

    /// Whether a receiver of the level must accept a stream of this shape
    /// (Table 3).
    #[must_use]
    pub fn receiver_accepts(&self, shape: &StreamShape) -> bool {
        self.receiver_rows().iter().any(|row| shape.fits(row))
    }
}

broadcast_core::impl_spec_display!(ConformanceLevel);

/// The three properties §7 classifies a stream by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct StreamShape {
    /// Sampling clock rate in Hz.
    pub sample_rate: u32,
    /// Packet time.
    pub packet_time: Duration,
    /// Channel count.
    pub channels: u16,
}

impl StreamShape {
    /// A shape.
    #[must_use]
    pub const fn new(sample_rate: u32, packet_time: Duration, channels: u16) -> Self {
        Self {
            sample_rate,
            packet_time,
            channels,
        }
    }

    fn fits(&self, row: &LevelRow) -> bool {
        self.sample_rate == row.sample_rate
            && self.packet_time == row.packet_time
            && (row.min_channels..=row.max_channels).contains(&self.channels)
    }

    /// The levels whose Table 2 row this stream fits, in table order.
    #[must_use]
    pub fn sender_levels(&self) -> Vec<ConformanceLevel> {
        ConformanceLevel::ALL
            .into_iter()
            .filter(|level| level.sender_admits(self))
            .collect()
    }
}

/// The `channel-order` convention §6.2.2 defines.
pub const SMPTE2110_CONVENTION: &str = "SMPTE2110";
const CHANNEL_ORDER_PARAM: &str = "channel-order";
const FMTP_SEPARATOR: &str = "; ";
const UNDEFINED_PREFIX: char = 'U';
const UNDEFINED_DIGITS: usize = 2;
const DECIMAL_RADIX: u32 = 10;
const MONO_CHANNELS: u8 = 1;
const PAIR_CHANNELS: u8 = 2;
const SDI_GROUP_CHANNELS: u8 = 4;
const SURROUND_51_CHANNELS: u8 = 6;
const SURROUND_71_CHANNELS: u8 = 8;
const SURROUND_222_CHANNELS: u8 = 24;
const MAX_UNDEFINED_CHANNELS: u8 = 64;

/// The channel count of an Undefined group, `1..=64` (`U01`…`U64`, Table 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct UndefinedChannels(u8);

impl UndefinedChannels {
    /// A count.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] outside `1..=64`.
    pub fn new(channels: u8) -> Result<Self> {
        if channels == 0 || channels > MAX_UNDEFINED_CHANNELS {
            return Err(invalid(
                "undefined_channels",
                u64::from(channels),
                "an Undefined group holds 1 to 64 channels",
            ));
        }
        Ok(Self(channels))
    }

    /// The count.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

/// A Channel Grouping Symbol of §6.2.2 Table 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ChannelGroup {
    /// `M`: one mono channel.
    Mono,
    /// `DM`: dual mono, M1, M2.
    DualMono,
    /// `ST`: standard stereo, Left, Right.
    Stereo,
    /// `LtRt`: matrix stereo, Left Total, Right Total.
    MatrixStereo,
    /// `51`: 5.1 surround, L, R, C, LFE, Ls, Rs.
    Surround51,
    /// `71`: 7.1 surround, L, R, C, LFE, Lss, Rss, Lrs, Rrs.
    Surround71,
    /// `222`: 22.2 surround, ordered per SMPTE ST 2036-2 Table 1.
    Surround222,
    /// `SGRP`: one SDI audio group, channels 1 to 4.
    SdiGroup,
    /// `Unn`: `nn` channels in no defined order.
    Undefined(UndefinedChannels),
}

const NAMED_GROUPS: [ChannelGroup; 8] = [
    ChannelGroup::Mono,
    ChannelGroup::DualMono,
    ChannelGroup::Stereo,
    ChannelGroup::MatrixStereo,
    ChannelGroup::Surround51,
    ChannelGroup::Surround71,
    ChannelGroup::Surround222,
    ChannelGroup::SdiGroup,
];

impl ChannelGroup {
    /// The symbol, `U` for an Undefined group (whose [`Display`](fmt::Display)
    /// adds the two-digit count).
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Mono => "M",
            Self::DualMono => "DM",
            Self::Stereo => "ST",
            Self::MatrixStereo => "LtRt",
            Self::Surround51 => "51",
            Self::Surround71 => "71",
            Self::Surround222 => "222",
            Self::SdiGroup => "SGRP",
            Self::Undefined(_) => "U",
        }
    }

    /// The channels the group holds.
    #[must_use]
    pub const fn channels(&self) -> u8 {
        match self {
            Self::Mono => MONO_CHANNELS,
            Self::DualMono | Self::Stereo | Self::MatrixStereo => PAIR_CHANNELS,
            Self::Surround51 => SURROUND_51_CHANNELS,
            Self::Surround71 => SURROUND_71_CHANNELS,
            Self::Surround222 => SURROUND_222_CHANNELS,
            Self::SdiGroup => SDI_GROUP_CHANNELS,
            Self::Undefined(n) => n.get(),
        }
    }

    /// The group a symbol names; symbols compare without regard to case
    /// (RFC 3190 §7).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] (`channel_group`) for an unknown symbol or an
    /// Undefined count outside `U01`…`U64`.
    pub fn from_symbol(symbol: &str) -> Result<Self> {
        if let Some(group) = NAMED_GROUPS
            .into_iter()
            .find(|group| group.name().eq_ignore_ascii_case(symbol))
        {
            return Ok(group);
        }
        let digits = symbol
            .strip_prefix(UNDEFINED_PREFIX)
            .or_else(|| symbol.strip_prefix(UNDEFINED_PREFIX.to_ascii_lowercase()))
            .filter(|d| d.len() == UNDEFINED_DIGITS && d.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| invalid("channel_group", 0, "not a Table 1 grouping symbol"))?;
        let count = u8::from_str_radix(digits, DECIMAL_RADIX)
            .map_err(|_| invalid("channel_group", 0, "not a Table 1 grouping symbol"))?;
        UndefinedChannels::new(count).map(Self::Undefined)
    }
}

impl fmt::Display for ChannelGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Undefined(n) => write!(f, "{UNDEFINED_PREFIX}{:02}", n.get()),
            other => f.write_str(other.name()),
        }
    }
}

/// The value of an RFC 3190 `channel-order` parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ChannelOrder {
    /// `SMPTE2110.(<group>,…)` (§6.2.2).
    Smpte2110(Vec<ChannelGroup>),
    /// Another convention (RFC 3190 defines `DV`), kept as written.
    Other {
        /// The `<convention>`.
        convention: String,
        /// The `<order>`.
        order: String,
    },
}

/// The `<convention>` [`ChannelOrder::name`] gives any convention but
/// `SMPTE2110`.
pub const OTHER_CONVENTION: &str = "other";

impl ChannelOrder {
    /// The convention: `SMPTE2110`, or `other` for any other (whose spelling
    /// [`Display`](fmt::Display) keeps).
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Smpte2110(_) => SMPTE2110_CONVENTION,
            Self::Other { .. } => OTHER_CONVENTION,
        }
    }

    /// The channels the order declares; `None` for another convention, whose
    /// count this module does not know.
    #[must_use]
    pub fn declared_channels(&self) -> Option<u32> {
        match self {
            Self::Smpte2110(groups) => Some(groups.iter().map(|g| u32::from(g.channels())).sum()),
            Self::Other { .. } => None,
        }
    }

    /// The group of every channel of a stream of `channels` channels; a
    /// channel the order does not declare is Undefined (§6.2.2), as is every
    /// channel of a group the stream does not carry whole, and every channel
    /// under another convention or no order at all. RFC 3190 §7 requires the
    /// order to match the channel count; compare
    /// [`declared_channels`](Self::declared_channels) with it to see a
    /// mismatch.
    #[must_use]
    pub fn channel_groups(order: Option<&Self>, channels: u16) -> Vec<Option<ChannelGroup>> {
        let total = usize::from(channels);
        let mut out: Vec<Option<ChannelGroup>> = Vec::with_capacity(total);
        if let Some(Self::Smpte2110(groups)) = order {
            for group in groups {
                let width = usize::from(group.channels());
                if out.len() + width > total {
                    break;
                }
                out.extend(core::iter::repeat_n(Some(*group), width));
            }
        }
        out.resize(total, None);
        out
    }

    fn parse(value: &str) -> Result<Self> {
        let (convention, order) = value
            .split_once('.')
            .ok_or_else(|| invalid("channel_order", 0, "no <convention>.<order> separator"))?;
        if !convention.eq_ignore_ascii_case(SMPTE2110_CONVENTION) {
            return Ok(Self::Other {
                convention: convention.into(),
                order: order.into(),
            });
        }
        let list = order
            .strip_prefix('(')
            .and_then(|o| o.strip_suffix(')'))
            .ok_or_else(|| invalid("channel_order", 0, "SMPTE2110 order is not parenthesised"))?;
        list.split(',')
            .map(str::trim)
            .filter(|symbol| !(list.trim().is_empty() && symbol.is_empty()))
            .map(ChannelGroup::from_symbol)
            .collect::<Result<Vec<_>>>()
            .map(Self::Smpte2110)
    }
}

impl fmt::Display for ChannelOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Smpte2110(groups) => {
                write!(f, "{SMPTE2110_CONVENTION}.(")?;
                for (i, group) in groups.iter().enumerate() {
                    if i > 0 {
                        f.write_str(",")?;
                    }
                    write!(f, "{group}")?;
                }
                f.write_str(")")
            }
            Self::Other { convention, order } => write!(f, "{convention}.{order}"),
        }
    }
}

/// The `a=fmtp` parameters of an ST 2110-30 stream: `channel-order`
/// (§6.2.2) typed, every other entry kept in order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AudioFmtp {
    /// `channel-order`; absent means every channel is Undefined.
    pub channel_order: Option<ChannelOrder>,
    /// Every other entry, in the order read.
    pub other_parameters: Vec<FmtpParam>,
}

impl AudioFmtp {
    /// Parse the parameter list of an `a=fmtp` line (the part after the
    /// payload type): `;`-separated `name=value` or bare `name` entries.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a malformed `channel-order` or one given
    /// twice.
    pub fn parse(params: &str) -> Result<Self> {
        let mut out = Self::default();
        for entry in fmtp_entries(params) {
            let param = FmtpParam::from_entry(entry);
            match (
                param.name.eq_ignore_ascii_case(CHANNEL_ORDER_PARAM),
                &param.value,
            ) {
                (true, Some(value)) => {
                    if out.channel_order.is_some() {
                        return Err(invalid(
                            "channel_order",
                            0,
                            "parameter given more than once",
                        ));
                    }
                    out.channel_order = Some(ChannelOrder::parse(value)?);
                }
                (true, None) => {
                    return Err(invalid("channel_order", 0, "no <convention>.<order> value"));
                }
                (false, _) => out.other_parameters.push(param),
            }
        }
        Ok(out)
    }

    /// The parameter list: `channel-order` first, then the other entries in
    /// order, joined by `"; "`; empty when nothing is set.
    #[must_use]
    pub fn to_param_string(&self) -> String {
        let order = self
            .channel_order
            .as_ref()
            .map(|order| alloc::format!("{CHANNEL_ORDER_PARAM}={order}"));
        order
            .into_iter()
            .chain(self.other_parameters.iter().map(ToString::to_string))
            .collect::<Vec<_>>()
            .join(FMTP_SEPARATOR)
    }
}

/// A run of samples from packets that followed each other without a gap.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PcmBlock {
    /// The RTP timestamp of the run's first sampling instant.
    pub timestamp: u32,
    /// Interleaved samples.
    pub samples: Vec<i32>,
}

const LOST_WHAT: &str = "PCM run broken by a lost or reordered RTP packet";
const PAYLOAD_WHAT: &str = "PCM packet that is not a whole number of sampling instants";

struct Run {
    block: PcmBlock,
    next_sequence: SeqNo,
    next_timestamp: u32,
}

/// Read packets in arrival order back into runs of samples.
///
/// A run continues while each packet has the next sequence number and the
/// timestamp one packet's worth of sampling instants on (§6.1). A sequence
/// gap starts a new run and is reported as [`Damage`] (samples were lost); a
/// timestamp jump between consecutive packets starts a new run, whose own
/// timestamp carries the jump, and is not damage (no sample was dropped). A
/// packet whose payload is not whole sampling instants is dropped, ends the
/// run and is reported.
///
/// # Errors
///
/// The RTP header's own error for an unparseable packet.
pub fn depacketise(format: &PcmFormat, packets: &[Vec<u8>]) -> Result<Reassembly<PcmBlock>> {
    let mut units = Vec::new();
    let mut damage: Vec<Damage> = Vec::new();
    let mut run: Option<Run> = None;
    for (index, packet) in packets.iter().enumerate() {
        let header = RtpPacket::parse(packet)?;
        let Ok(samples) = decode_samples(format, header.payload) else {
            damage.push(unit_dropped(PAYLOAD_WHAT, index));
            units.extend(run.take().map(|r| r.block));
            continue;
        };
        if let Some(current) = run.as_ref() {
            if current.next_sequence != header.sequence_number {
                damage.push(unit_dropped(LOST_WHAT, index));
                units.extend(run.take().map(|r| r.block));
            } else if current.next_timestamp != header.timestamp {
                units.extend(run.take().map(|r| r.block));
            }
        }
        let frames = (samples.len() / usize::from(format.channels)) as u32;
        let current = run.get_or_insert_with(|| Run {
            block: PcmBlock {
                timestamp: header.timestamp,
                samples: Vec::new(),
            },
            next_sequence: header.sequence_number,
            next_timestamp: header.timestamp,
        });
        current.block.samples.extend_from_slice(&samples);
        current.next_sequence = header.sequence_number.wrapping_next();
        current.next_timestamp = header.timestamp.wrapping_add(frames);
    }
    units.extend(run.map(|r| r.block));
    Ok(Reassembly { units, damage })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;
    use broadcast_core::Serialize;
    use broadcast_core::damage::DamageKind;

    fn l24_stereo() -> PcmFormat {
        PcmFormat::new(PcmEncoding::L24, BASE_SAMPLE_RATE, 2).unwrap()
    }

    #[test]
    fn l24_samples_sign_extend_and_round_trip() {
        let payload = [
            0x7F, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x01,
        ];
        let samples = decode_samples(&l24_stereo(), &payload).unwrap();
        assert_eq!(samples, vec![L24_MAX, L24_MIN, -1, 1]);
        let mut out = Vec::new();
        encode_samples(&l24_stereo(), &samples, &mut out).unwrap();
        assert_eq!(out, payload);
    }

    #[test]
    fn l16_samples_round_trip() {
        let format = PcmFormat::new(PcmEncoding::L16, BASE_SAMPLE_RATE, 1).unwrap();
        let payload = [0x80, 0x00, 0x7F, 0xFF, 0xFF, 0xFE];
        let samples = decode_samples(&format, &payload).unwrap();
        assert_eq!(samples, vec![-32768, 32767, -2]);
        let mut out = Vec::new();
        encode_samples(&format, &samples, &mut out).unwrap();
        assert_eq!(out, payload);
    }

    #[test]
    fn a_partial_sampling_instant_is_refused() {
        assert!(decode_samples(&l24_stereo(), &[0; 5]).is_err());
        let mut out = vec![9];
        assert!(encode_samples(&l24_stereo(), &[1, 2, 3], &mut out).is_err());
        assert!(encode_samples(&l24_stereo(), &[L24_MAX + 1, 0], &mut out).is_err());
        assert!(encode_samples(&l24_stereo(), &[L24_MIN - 1, 0], &mut out).is_err());
        assert_eq!(out, vec![9]);
    }

    #[test]
    fn format_refuses_zero_rate_or_channels() {
        assert!(PcmFormat::new(PcmEncoding::L24, 0, 2).is_err());
        assert!(PcmFormat::new(PcmEncoding::L24, BASE_SAMPLE_RATE, 0).is_err());
        let f = l24_stereo();
        assert_eq!(
            (
                f.encoding(),
                f.sample_rate(),
                f.channels(),
                f.frame_octets()
            ),
            (PcmEncoding::L24, 48_000, 2, 6)
        );
        assert_eq!(PcmEncoding::from_name("L16"), Some(PcmEncoding::L16));
        assert_eq!(PcmEncoding::from_name("L20"), None);
        assert_eq!(PcmEncoding::L24.to_string(), "L24");
    }

    /// 48 kHz x 1 ms = 48, 48 kHz x 125 us = 6, 96 kHz x 125 us = 12.
    #[test]
    fn packet_times_of_the_levels() {
        assert_eq!(frames_per_packet(48_000, STANDARD_PACKET_TIME).unwrap(), 48);
        assert_eq!(frames_per_packet(48_000, SHORT_PACKET_TIME).unwrap(), 6);
        assert_eq!(frames_per_packet(96_000, SHORT_PACKET_TIME).unwrap(), 12);
        assert_eq!(frames_per_packet(44_100, STANDARD_PACKET_TIME).ok(), None);
        assert_eq!(frames_per_packet(48_000, Duration::ZERO).ok(), None);
        assert_eq!(packet_time(48_000, 48), Some(STANDARD_PACKET_TIME));
        assert_eq!(packet_time(96_000, 12), Some(SHORT_PACKET_TIME));
        assert_eq!(packet_time(44_100, 1), None);
        assert_eq!(packet_time(0, 1), None);
    }

    #[test]
    fn packet_frames_split_and_refuse_zero() {
        assert_eq!(
            packet_frames(100, 48).unwrap(),
            vec![0..48, 48..96, 96..100]
        );
        assert!(packet_frames(100, 0).is_err());
    }

    fn shape(rate: u32, ptime: Duration, channels: u16) -> StreamShape {
        StreamShape {
            sample_rate: rate,
            packet_time: ptime,
            channels,
        }
    }

    /// Table 2: a stereo 48 kHz 1 ms stream is level A only; 16 channels at
    /// 48 kHz/125 us is level C only; 96 kHz/1 ms with 5 channels fits no
    /// sender level (AX stops at 4).
    #[test]
    fn sender_levels_follow_table_2() {
        use ConformanceLevel::*;
        assert_eq!(
            shape(48_000, STANDARD_PACKET_TIME, 2).sender_levels(),
            vec![A]
        );
        assert_eq!(shape(48_000, SHORT_PACKET_TIME, 8).sender_levels(), vec![B]);
        assert_eq!(shape(48_000, SHORT_PACKET_TIME, 9).sender_levels(), vec![C]);
        assert_eq!(
            shape(48_000, SHORT_PACKET_TIME, 64).sender_levels(),
            vec![C]
        );
        assert_eq!(
            shape(96_000, STANDARD_PACKET_TIME, 4).sender_levels(),
            vec![Ax]
        );
        assert_eq!(
            shape(96_000, SHORT_PACKET_TIME, 8).sender_levels(),
            vec![Bx]
        );
        assert_eq!(
            shape(96_000, SHORT_PACKET_TIME, 32).sender_levels(),
            vec![Cx]
        );
        assert!(
            shape(96_000, STANDARD_PACKET_TIME, 5)
                .sender_levels()
                .is_empty()
        );
        assert!(
            shape(96_000, SHORT_PACKET_TIME, 33)
                .sender_levels()
                .is_empty()
        );
        assert!(
            shape(48_000, STANDARD_PACKET_TIME, 0)
                .sender_levels()
                .is_empty()
        );
    }

    /// Table 3: a level-B receiver takes 1 ms and 125 us at 48 kHz but no
    /// 96 kHz; BX adds 96 kHz/1 ms up to 4 and 96 kHz/125 us up to 8.
    #[test]
    fn receiver_levels_follow_table_3() {
        use ConformanceLevel::*;
        let stereo_1ms = shape(48_000, STANDARD_PACKET_TIME, 2);
        assert!(
            ConformanceLevel::ALL
                .iter()
                .all(|l| l.receiver_accepts(&stereo_1ms))
        );
        assert!(B.receiver_accepts(&shape(48_000, SHORT_PACKET_TIME, 8)));
        assert!(!B.receiver_accepts(&shape(96_000, SHORT_PACKET_TIME, 2)));
        assert!(Bx.receiver_accepts(&shape(96_000, STANDARD_PACKET_TIME, 4)));
        assert!(!Bx.receiver_accepts(&shape(96_000, STANDARD_PACKET_TIME, 5)));
        assert!(Bx.receiver_accepts(&shape(96_000, SHORT_PACKET_TIME, 8)));
        assert!(!Ax.receiver_accepts(&shape(48_000, SHORT_PACKET_TIME, 2)));
        assert!(C.receiver_accepts(&shape(48_000, SHORT_PACKET_TIME, 64)));
        assert!(!C.receiver_accepts(&shape(48_000, STANDARD_PACKET_TIME, 9)));
        assert!(Cx.receiver_accepts(&shape(96_000, SHORT_PACKET_TIME, 32)));
        assert!(!Cx.receiver_accepts(&shape(96_000, SHORT_PACKET_TIME, 33)));
        assert!(!A.receiver_accepts(&shape(96_000, STANDARD_PACKET_TIME, 1)));
        assert_eq!(Cx.receiver_rows().len(), 4);
        assert_eq!(Cx.to_string(), "CX");
        assert_eq!(
            ConformanceLevel::ALL.map(|l| l.name()),
            ["A", "AX", "B", "BX", "C", "CX"]
        );
    }

    /// §6.2.2 Examples 1 and 2.
    #[test]
    fn channel_order_examples_round_trip() {
        for (params, groups, channels) in [
            ("channel-order=SMPTE2110.(51,ST)", vec!["51", "ST"], 8),
            (
                "channel-order=SMPTE2110.(M,M,M,M,ST,U02)",
                vec!["M", "M", "M", "M", "ST", "U02"],
                8,
            ),
        ] {
            let fmtp = AudioFmtp::parse(params).unwrap();
            let order = fmtp.channel_order.as_ref().unwrap();
            let ChannelOrder::Smpte2110(parsed) = order else {
                panic!("not SMPTE2110")
            };
            let symbols: Vec<String> = parsed.iter().map(|g| g.to_string()).collect();
            assert_eq!(symbols, groups);
            assert_eq!(order.declared_channels(), Some(channels));
            assert_eq!(fmtp.to_param_string(), params);
        }
    }

    #[test]
    fn every_table_1_symbol_parses_with_its_channel_count() {
        for (symbol, channels) in [
            ("M", 1),
            ("DM", 2),
            ("ST", 2),
            ("LtRt", 2),
            ("51", 6),
            ("71", 8),
            ("222", 24),
            ("SGRP", 4),
            ("U01", 1),
            ("U64", 64),
        ] {
            let group = ChannelGroup::from_symbol(symbol).unwrap();
            assert_eq!(group.channels(), channels, "{symbol}");
            assert_eq!(group.to_string(), symbol);
        }
        assert_eq!(
            ChannelGroup::from_symbol("ltrt").unwrap(),
            ChannelGroup::MatrixStereo
        );
        assert_eq!(ChannelGroup::from_symbol("u05").unwrap().channels(), 5);
        for bad in ["U00", "U65", "U5", "U005", "X", "", "U+5"] {
            assert!(ChannelGroup::from_symbol(bad).is_err(), "{bad}");
        }
        assert_eq!(
            ChannelGroup::Undefined(UndefinedChannels::new(3).unwrap()).name(),
            "U"
        );
    }

    #[test]
    fn undeclared_channels_are_undefined() {
        let order = ChannelOrder::Smpte2110(vec![ChannelGroup::Stereo]);
        assert_eq!(
            ChannelOrder::channel_groups(Some(&order), 3),
            vec![Some(ChannelGroup::Stereo), Some(ChannelGroup::Stereo), None]
        );
        assert_eq!(ChannelOrder::channel_groups(None, 2), vec![None, None]);
        let wide = ChannelOrder::Smpte2110(vec![ChannelGroup::Stereo, ChannelGroup::Surround51]);
        assert_eq!(
            ChannelOrder::channel_groups(Some(&wide), 4),
            vec![
                Some(ChannelGroup::Stereo),
                Some(ChannelGroup::Stereo),
                None,
                None
            ]
        );
    }

    #[test]
    fn other_conventions_and_malformed_orders() {
        let dv = AudioFmtp::parse("emphasis=50-15; channel-order=DV.LRCWO").unwrap();
        let order = dv.channel_order.unwrap();
        assert_eq!(order.declared_channels(), None);
        assert_eq!(order.to_string(), "DV.LRCWO");
        assert_eq!(order.name(), OTHER_CONVENTION);
        assert_eq!(ChannelOrder::Smpte2110(vec![]).name(), "SMPTE2110");
        assert_eq!(ChannelOrder::channel_groups(Some(&order), 1), vec![None]);
        let kept =
            AudioFmtp::parse("emphasis=50-15; channel-order=SMPTE2110.(ST); x-flag").unwrap();
        assert_eq!(
            kept.other_parameters,
            vec![
                FmtpParam::new("emphasis", Some("50-15")),
                FmtpParam::new("x-flag", None)
            ]
        );
        assert_eq!(
            kept.to_param_string(),
            "channel-order=SMPTE2110.(ST); emphasis=50-15; x-flag"
        );
        assert_eq!(AudioFmtp::parse(&kept.to_param_string()).unwrap(), kept);
        assert!(AudioFmtp::parse("channel-order").is_err());
        let empty = AudioFmtp {
            channel_order: Some(ChannelOrder::Smpte2110(vec![])),
            ..AudioFmtp::default()
        };
        assert_eq!(empty.to_param_string(), "channel-order=SMPTE2110.()");
        assert_eq!(AudioFmtp::parse(&empty.to_param_string()).unwrap(), empty);
        assert!(AudioFmtp::parse("channel-order=SMPTE2110.(ST,)").is_err());
        assert_eq!(AudioFmtp::default().to_param_string(), "");
        assert!(AudioFmtp::parse("channel-order=SMPTE2110").is_err());
        assert!(AudioFmtp::parse("channel-order=SMPTE2110.51,ST").is_err());
        assert!(AudioFmtp::parse("channel-order=SMPTE2110.(51,XX)").is_err());
        assert!(
            AudioFmtp::parse("channel-order=SMPTE2110.(ST); channel-order=SMPTE2110.(ST)").is_err()
        );
        let lower = AudioFmtp::parse("channel-order=smpte2110.(st)").unwrap();
        assert_eq!(lower.to_param_string(), "channel-order=SMPTE2110.(ST)");
    }

    fn packet(seq: u16, ts: u32, payload: &[u8]) -> Vec<u8> {
        RtpPacket {
            marker: false,
            payload_type: 97,
            sequence_number: SeqNo::new(seq),
            timestamp: ts,
            ssrc: crate::Ssrc::new(1),
            csrc: vec![],
            extension: None,
            padding: None,
            payload,
        }
        .try_to_bytes()
        .unwrap()
    }

    #[test]
    fn depacketise_joins_contiguous_packets_across_wraps() {
        let f = l24_stereo();
        let one = [0, 0, 1, 0, 0, 2];
        let packets = vec![
            packet(u16::MAX, u32::MAX, &one),
            packet(0, 0, &one),
            packet(1, 1, &one),
        ];
        let out = depacketise(&f, &packets).unwrap();
        assert!(out.damage.is_empty());
        assert_eq!(
            out.units,
            vec![PcmBlock {
                timestamp: u32::MAX,
                samples: vec![1, 2, 1, 2, 1, 2]
            }]
        );
    }

    #[test]
    fn depacketise_reports_gaps_jumps_and_bad_payloads() {
        let f = l24_stereo();
        let one = [0, 0, 1, 0, 0, 2];
        let packets = vec![
            packet(10, 100, &one),
            packet(12, 102, &one),
            packet(13, 200, &one),
            packet(14, 201, &[0; 5]),
            packet(15, 201, &one),
        ];
        let out = depacketise(&f, &packets).unwrap();
        let starts: Vec<u32> = out.units.iter().map(|b| b.timestamp).collect();
        assert_eq!(starts, vec![100, 102, 200, 201]);
        assert_eq!(out.units[2].samples.len(), 2);
        let what: Vec<&str> = out.damage.iter().map(|d| d.what()).collect();
        assert_eq!(what, vec![LOST_WHAT, PAYLOAD_WHAT]);
        let kinds: Vec<DamageKind> = out.damage.iter().map(|d| d.kind()).collect();
        assert_eq!(kinds, vec![DamageKind::MediaUnitDropped; 2]);
        let at: Vec<Option<u64>> = out.damage.iter().map(|d| d.location().ordinal()).collect();
        assert_eq!(at, vec![Some(1), Some(3)]);
        assert!(depacketise(&f, &[vec![0x40]]).is_err());
    }
}
