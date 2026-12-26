//! H.265 time code SEI message (payloadType 136) — ITU-T H.265 §D.2.27 syntax,
//! §D.3.27 semantics and Table D.11 (`counting_type`); see
//! `private/specs/itu_t_h265_hevc.pdf` (text in `private/specs-md/itu_t_h265_hevc.md`).
//!
//! Each of up to `num_clock_ts` sets states a clock timestamp: frame count,
//! optional seconds/minutes/hours, the counting method and a signed time
//! offset. The picture time they compute needs the VPS/VUI timing; this module
//! reports only what is written.

use crate::bitreader::BitReader;
use crate::error::{Error, Result};
use crate::findings::{Findings, ParseFinding};
use crate::nal::{HEVC_NAL_HEADER_LEN, HEVC_PREFIX_SEI_NUT, NalCodec, nal_unit_type, sei_messages};
use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;

/// `payloadType` of the time code SEI message (H.265 §D.2.1).
pub const SEI_PAYLOAD_TIME_CODE: u32 = 136;

const NUM_CLOCK_TS_BITS: usize = 2;
const COUNTING_TYPE_BITS: usize = 5;
const N_FRAMES_BITS: usize = 9;
const SECONDS_BITS: usize = 6;
const MINUTES_BITS: usize = 6;
const HOURS_BITS: usize = 5;
const TIME_OFFSET_LENGTH_BITS: usize = 5;

const COUNTING_NONE_NO_OFFSET: u8 = 0;
const COUNTING_NONE: u8 = 1;
const COUNTING_DROP_SINGLE_COUNT: u8 = 2;
const COUNTING_DROP_LAST_COUNT: u8 = 3;
const COUNTING_DROP_LOWEST_PAIR: u8 = 4;
const COUNTING_DROP_UNSPECIFIED_VALUES: u8 = 5;
const COUNTING_DROP_UNSPECIFIED_NUMBERS: u8 = 6;

/// `counting_type[i]` (H.265 Table D.11).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountingType {
    /// 0: `n_frames` count values are never dropped and `time_offset_value` is unused.
    NoDroppingNoOffset,
    /// 1: no dropping of `n_frames` count values.
    NoDropping,
    /// 2: dropping of individual zero values of `n_frames`.
    DropZero,
    /// 3: dropping of individual values of `n_frames` equal to `MaxFPS − 1`.
    DropMaxFpsMinusOne,
    /// 4: dropping of the two lowest `n_frames` counts (drop frame).
    DropTwo,
    /// 5: dropping of unspecified individual `n_frames` count values.
    DropUnspecifiedValues,
    /// 6: dropping of unspecified numbers of unspecified `n_frames` count values.
    DropUnspecifiedNumbers,
    /// 7..=31: reserved.
    Reserved(u8),
}

impl CountingType {
    /// Decode the 5-bit value.
    pub fn from_wire(code: u8) -> Self {
        match code {
            COUNTING_NONE_NO_OFFSET => Self::NoDroppingNoOffset,
            COUNTING_NONE => Self::NoDropping,
            COUNTING_DROP_SINGLE_COUNT => Self::DropZero,
            COUNTING_DROP_LAST_COUNT => Self::DropMaxFpsMinusOne,
            COUNTING_DROP_LOWEST_PAIR => Self::DropTwo,
            COUNTING_DROP_UNSPECIFIED_VALUES => Self::DropUnspecifiedValues,
            COUNTING_DROP_UNSPECIFIED_NUMBERS => Self::DropUnspecifiedNumbers,
            other => Self::Reserved(other),
        }
    }

    /// The Table D.11 meaning.
    pub fn name(&self) -> &'static str {
        match self {
            Self::NoDroppingNoOffset => "no dropping, no time offset",
            Self::NoDropping => "no dropping",
            Self::DropZero => "dropping of zero values",
            Self::DropMaxFpsMinusOne => "dropping of MaxFPS-1 values",
            Self::DropTwo => "dropping of the two lowest values",
            Self::DropUnspecifiedValues => "dropping of unspecified values",
            Self::DropUnspecifiedNumbers => "dropping of unspecified numbers of values",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(CountingType, Reserved);

/// One set of clock timestamp syntax elements (`clock_timestamp_flag[i]` 1).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockTimestamp {
    units_field_based: bool,
    counting_type: CountingType,
    full_timestamp: bool,
    discontinuity: bool,
    cnt_dropped: bool,
    n_frames: u16,
    seconds: Option<u8>,
    minutes: Option<u8>,
    hours: Option<u8>,
    time_offset: Option<i32>,
}

impl ClockTimestamp {
    /// `units_field_based_flag`.
    pub fn units_field_based(&self) -> bool {
        self.units_field_based
    }

    /// `counting_type`.
    pub fn counting_type(&self) -> CountingType {
        self.counting_type
    }

    /// `full_timestamp_flag`: seconds, minutes and hours are all present.
    pub fn full_timestamp(&self) -> bool {
        self.full_timestamp
    }

    /// `discontinuity_flag`.
    pub fn discontinuity(&self) -> bool {
        self.discontinuity
    }

    /// `cnt_dropped_flag`.
    pub fn cnt_dropped(&self) -> bool {
        self.cnt_dropped
    }

    /// `n_frames`.
    pub fn n_frames(&self) -> u16 {
        self.n_frames
    }

    /// `seconds_value` (0..=59), when stated.
    pub fn seconds(&self) -> Option<u8> {
        self.seconds
    }

    /// `minutes_value` (0..=59), when stated.
    pub fn minutes(&self) -> Option<u8> {
        self.minutes
    }

    /// `hours_value` (0..=23), when stated.
    pub fn hours(&self) -> Option<u8> {
        self.hours
    }

    /// `time_offset_value`, when `time_offset_length` is above zero.
    pub fn time_offset(&self) -> Option<i32> {
        self.time_offset
    }
}

/// The `time_code()` SEI message: the clock timestamps it states, in the order
/// of `i`.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeCodeSei {
    clock_timestamps: Vec<ClockTimestamp>,
}

impl TimeCodeSei {
    /// The sets whose `clock_timestamp_flag` is 1.
    pub fn clock_timestamps(&self) -> &[ClockTimestamp] {
        &self.clock_timestamps
    }

    /// Parse one `time_code()` payload (already unescaped).
    pub fn parse(payload: &[u8]) -> Result<Self> {
        let mut r = BitReader::from_rbsp(payload, "time_code SEI")?;
        let num_clock_ts = r.read_bits(NUM_CLOCK_TS_BITS, "num_clock_ts")?;
        let mut clock_timestamps = Vec::new();
        for _ in 0..num_clock_ts {
            if !r.read_flag("clock_timestamp_flag")? {
                continue;
            }
            clock_timestamps.push(read_clock_timestamp(&mut r)?);
        }
        Ok(Self { clock_timestamps })
    }
}

fn small_field(value: u64) -> Result<u8> {
    u8::try_from(value).map_err(|_| {
        Error::InvalidValue(InvalidValue::new(
            "counting_type",
            value,
            "does not fit 8 bits",
        ))
    })
}

fn read_clock_timestamp(r: &mut BitReader) -> Result<ClockTimestamp> {
    let units_field_based = r.read_flag("units_field_based_flag")?;
    let counting_type = r.read_bits(COUNTING_TYPE_BITS, "counting_type")?;
    let full_timestamp = r.read_flag("full_timestamp_flag")?;
    let discontinuity = r.read_flag("discontinuity_flag")?;
    let cnt_dropped = r.read_flag("cnt_dropped_flag")?;
    let n_frames = r.read_bits(N_FRAMES_BITS, "n_frames")?;
    let (mut seconds, mut minutes, mut hours) = (None, None, None);
    if full_timestamp {
        seconds = Some(r.read_bits(SECONDS_BITS, "seconds_value")?);
        minutes = Some(r.read_bits(MINUTES_BITS, "minutes_value")?);
        hours = Some(r.read_bits(HOURS_BITS, "hours_value")?);
    } else if r.read_flag("seconds_flag")? {
        seconds = Some(r.read_bits(SECONDS_BITS, "seconds_value")?);
        if r.read_flag("minutes_flag")? {
            minutes = Some(r.read_bits(MINUTES_BITS, "minutes_value")?);
            if r.read_flag("hours_flag")? {
                hours = Some(r.read_bits(HOURS_BITS, "hours_value")?);
            }
        }
    }
    let time_offset_length = r.read_bits(TIME_OFFSET_LENGTH_BITS, "time_offset_length")?;
    let time_offset = if time_offset_length > 0 {
        let width = usize::try_from(time_offset_length).unwrap_or(0);
        let raw = r.read_bits(width, "time_offset_value")?;
        let sign_bit = 1u64 << (width - 1);
        let value = i64::try_from(raw).unwrap_or(0);
        let signed = if raw & sign_bit != 0 {
            value - i64::try_from(sign_bit << 1).unwrap_or(0)
        } else {
            value
        };
        i32::try_from(signed).ok()
    } else {
        None
    };
    Ok(ClockTimestamp {
        units_field_based,
        counting_type: CountingType::from_wire(small_field(counting_type)?),
        full_timestamp,
        discontinuity,
        cnt_dropped,
        n_frames: u16::try_from(n_frames).unwrap_or(u16::MAX),
        seconds: seconds.and_then(|v| u8::try_from(v).ok()),
        minutes: minutes.and_then(|v| u8::try_from(v).ok()),
        hours: hours.and_then(|v| u8::try_from(v).ok()),
        time_offset,
    })
}

/// The `time_code()` messages of one HEVC prefix SEI NAL unit (2-byte NAL
/// header included). A message that does not parse is recorded in `findings`
/// and costs only itself.
pub fn time_codes_from_hevc_sei_nal(nal: &[u8], findings: &mut Findings) -> Vec<TimeCodeSei> {
    if nal.len() <= HEVC_NAL_HEADER_LEN
        || nal_unit_type(NalCodec::Hevc, nal) != Some(HEVC_PREFIX_SEI_NUT)
    {
        return Vec::new();
    }
    let mut found = Vec::new();
    for (payload_type, payload) in sei_messages(&nal[HEVC_NAL_HEADER_LEN..], findings) {
        if payload_type != SEI_PAYLOAD_TIME_CODE {
            continue;
        }
        match TimeCodeSei::parse(&payload) {
            Ok(message) => found.push(message),
            Err(_) => findings.push(ParseFinding::hdr_metadata(HEVC_NAL_HEADER_LEN)),
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_fixtures::bits::BitWriter;

    #[test]
    fn full_timestamp_with_a_negative_offset() {
        let mut w = BitWriter::new();
        w.u(2, 1); // num_clock_ts
        w.bit(true); // clock_timestamp_flag
        w.bit(true); // units_field_based_flag
        w.u(5, 4); // counting_type: drop frame
        w.bit(true); // full_timestamp_flag
        w.bit(false); // discontinuity_flag
        w.bit(true); // cnt_dropped_flag
        w.u(9, 29); // n_frames
        w.u(6, 58);
        w.u(6, 59);
        w.u(5, 23);
        w.u(5, 4); // time_offset_length
        w.u(4, 0b1110); // -2
        let bytes = w.finish();
        let sei = TimeCodeSei::parse(&bytes).unwrap();
        let ts = &sei.clock_timestamps()[0];
        assert_eq!(ts.counting_type(), CountingType::DropTwo);
        assert!(ts.units_field_based() && ts.cnt_dropped() && !ts.discontinuity());
        assert_eq!(
            (ts.n_frames(), ts.seconds(), ts.minutes(), ts.hours()),
            (29, Some(58), Some(59), Some(23))
        );
        assert_eq!(ts.time_offset(), Some(-2));
    }

    #[test]
    fn partial_timestamp_states_only_what_the_flags_say() {
        let mut w = BitWriter::new();
        w.u(2, 2);
        w.bit(false); // first set absent
        w.bit(true);
        w.bit(false);
        w.u(5, 1);
        w.bit(false); // not full
        w.bit(false);
        w.bit(false);
        w.u(9, 7);
        w.bit(true); // seconds_flag
        w.u(6, 12);
        w.bit(false); // minutes_flag
        w.u(5, 0);
        let sei = TimeCodeSei::parse(&w.finish()).unwrap();
        assert_eq!(sei.clock_timestamps().len(), 1);
        let ts = &sei.clock_timestamps()[0];
        assert_eq!(
            (ts.seconds(), ts.minutes(), ts.hours()),
            (Some(12), None, None)
        );
        assert_eq!(ts.time_offset(), None);
        assert_eq!(ts.counting_type(), CountingType::NoDropping);
    }

    #[test]
    fn a_damaged_message_is_a_finding_and_the_next_one_still_reads() {
        let mut good = BitWriter::new();
        good.u(2, 1);
        good.bit(true);
        good.bit(false);
        good.u(5, 1);
        good.bit(false);
        good.bit(false);
        good.bit(false);
        good.u(9, 3);
        good.bit(false);
        good.u(5, 0);
        let good = good.finish();
        let kind = u8::try_from(SEI_PAYLOAD_TIME_CODE).unwrap();
        let mut nal = alloc::vec![HEVC_PREFIX_SEI_NUT << 1, 1, kind, 1, 0x7F, kind];
        nal.push(u8::try_from(good.len()).unwrap());
        nal.extend_from_slice(&good);
        nal.push(0x80);
        let mut findings = Findings::new();
        let found = time_codes_from_hevc_sei_nal(&nal, &mut findings);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].clock_timestamps()[0].n_frames(), 3);
        assert_eq!(findings.len(), 1);
    }

    #[test]
    fn truncated_payload_is_an_error_not_a_panic() {
        for cut in 0..4 {
            let _ = TimeCodeSei::parse(&[0x7F, 0xFF, 0xFF, 0xFF][..cut]);
        }
        assert!(TimeCodeSei::parse(&[]).is_err());
    }
}
