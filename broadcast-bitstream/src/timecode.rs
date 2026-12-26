//! H.265 time code SEI message (payloadType 136) — ITU-T H.265 §D.2.27 syntax,
//! §D.3.27 semantics and Table D.11 (`counting_type`); see
//! `private/specs/itu_t_h265_hevc.pdf` (text in `private/specs-md/itu_t_h265_hevc.md`).
//!
//! Each of up to `num_clock_ts` sets states a clock timestamp: frame count,
//! optional seconds/minutes/hours, the counting method and a signed time
//! offset. The picture time they compute needs the VPS/VUI timing; this module
//! reports only what is written.
//!
//! H.264 carries the same clock timestamp syntax inside the picture timing SEI
//! message (payloadType 1) — ITU-T H.264 §D.1.3 syntax, §D.2.3 semantics and
//! Table D-3 (`counting_type`), see `private/specs/itu_t_h264_avc.pdf` (text in
//! `private/specs-md/itu_t_h264_avc.md`). Its field layout differs from the
//! H.265 time code message: the sets follow `pic_struct` and the two
//! HRD-gated delays, and each set starts with `ct_type` where H.265 has
//! `units_field_based_flag` (both are one bit, but H.264 states no
//! `units_field_based_flag`). How many sets follow is fixed by `pic_struct`
//! (Table D-1 `NumClockTS`), and whether the delays are present is fixed by
//! `CpbDpbDelaysPresentFlag` (a NAL or VCL `hrd_parameters()` in the active
//! SPS, §E.2.1) — both come from the parsed sequence parameter set, never
//! guessed.

use crate::bitreader::BitReader;
use crate::error::{Error, Result};
use crate::findings::{Findings, ParseFinding};
#[cfg(feature = "h264")]
use crate::nal::{AVC_NAL_HEADER_LEN, AVC_NAL_SEI};
use crate::nal::{HEVC_NAL_HEADER_LEN, HEVC_PREFIX_SEI_NUT, NalCodec, nal_unit_type, sei_messages};
#[cfg(feature = "h264")]
use crate::sps::{AvcPicTimingLayout, decode_avc_slice_sps};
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

/// `ct_type` of an H.264 clock timestamp — ITU-T H.264 Table D-2 (the scan
/// type of the source material). The H.265 time code message has no such
/// field; for it every timestamp reports [`CtType::NotStated`].
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CtType {
    /// No `ct_type` was written (the H.265 time code message).
    NotStated,
    /// 0: progressive.
    Progressive,
    /// 1: interlaced.
    Interlaced,
    /// 2: unknown.
    Unknown,
    /// 3: reserved.
    Reserved,
}

impl CtType {
    /// Decode the 2-bit `ct_type` (H.264 Table D-2).
    pub fn from_wire(code: u8) -> Self {
        match code {
            0 => Self::Progressive,
            1 => Self::Interlaced,
            2 => Self::Unknown,
            _ => Self::Reserved,
        }
    }

    /// The Table D-2 meaning; `"not stated"` for [`CtType::NotStated`].
    pub fn name(&self) -> &'static str {
        match self {
            Self::NotStated => "not stated",
            Self::Progressive => "progressive",
            Self::Interlaced => "interlaced",
            Self::Unknown => "unknown",
            Self::Reserved => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(CtType);

/// One set of clock timestamp syntax elements (`clock_timestamp_flag[i]` 1).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockTimestamp {
    ct_type: CtType,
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
    /// `ct_type` (H.264 D.2.3, Table D-2); [`CtType::NotStated`] for an H.265
    /// time code message.
    pub fn ct_type(&self) -> CtType {
        self.ct_type
    }

    /// `units_field_based_flag` (H.265 D.2.27); `false` for an H.264 picture
    /// timing message, which has no such flag (`ct_type` sits in that one bit
    /// position).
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
        ct_type: CtType::NotStated,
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

/// `payloadType` of the H.264 picture timing SEI message (H.264 §D.1.3).
#[cfg(feature = "h264")]
pub const SEI_PAYLOAD_PIC_TIMING: u32 = 1;

/// Width of `pic_struct` in the H.264 picture timing message (H.264 §D.1.3).
#[cfg(feature = "h264")]
const PIC_STRUCT_BITS: usize = 4;
/// Width of `ct_type` in an H.264 clock timestamp (H.264 §D.1.3).
#[cfg(feature = "h264")]
const CT_TYPE_BITS: usize = 2;
/// Width of `n_frames` in an H.264 clock timestamp (H.264 §D.1.3).
#[cfg(feature = "h264")]
const AVC_N_FRAMES_BITS: usize = 8;
/// `pic_struct` values with 1, 2 and 3 `NumClockTS` sets (H.264 Table D-1).
#[cfg(feature = "h264")]
const NUM_CLOCK_TS: [u8; 9] = [1, 1, 1, 2, 2, 3, 3, 2, 3];

/// The clock timestamps of one H.264 `pic_timing()` SEI message (payloadType
/// 1), read against the layout the active SPS states (H.264 §D.1.3, §D.2.3).
/// The sets are those whose `clock_timestamp_flag[i]` is 1, in the order of
/// `i`; a message with none states no time.
#[cfg(feature = "h264")]
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PictureTimingSei {
    pic_struct: Option<u8>,
    clock_timestamps: Vec<ClockTimestamp>,
}

#[cfg(feature = "h264")]
impl PictureTimingSei {
    /// `pic_struct` (H.264 Table D-1), when `pic_struct_present_flag` is 1.
    pub fn pic_struct(&self) -> Option<u8> {
        self.pic_struct
    }

    /// The sets whose `clock_timestamp_flag` is 1.
    pub fn clock_timestamps(&self) -> &[ClockTimestamp] {
        &self.clock_timestamps
    }
}

/// Read the clock timestamps of one H.264 `pic_timing()` payload (already
/// unescaped) against `layout` — the [`AvcPicTimingLayout`] of the active SPS,
/// which states `CpbDpbDelaysPresentFlag` and the two delay widths (H.264
/// §D.1.3, §E.2.1).
///
/// `Err` names the field when the payload ends before a field the layout says
/// is there (or carries a reserved `pic_struct`); a caller records it as a
/// finding and keeps the rest of the stream.
#[cfg(feature = "h264")]
pub fn parse_avc_picture_timing(
    payload: &[u8],
    layout: AvcPicTimingLayout,
) -> Result<PictureTimingSei> {
    let mut r = BitReader::from_rbsp(payload, "H.264 pic_timing SEI")?;
    if let Some((cpb_bits, dpb_bits)) = layout.delay_bits() {
        let _ = r.read_bits(usize::from(cpb_bits), "cpb_removal_delay")?;
        let _ = r.read_bits(usize::from(dpb_bits), "dpb_output_delay")?;
    }
    let pic_struct = r.read_bits(PIC_STRUCT_BITS, "pic_struct")?;
    let pic_struct = u8::try_from(pic_struct).map_err(|_| {
        Error::InvalidValue(InvalidValue::new(
            "pic_struct",
            pic_struct,
            "does not fit 8 bits",
        ))
    })?;
    let sets = *NUM_CLOCK_TS.get(usize::from(pic_struct)).ok_or_else(|| {
        Error::InvalidValue(InvalidValue::new(
            "pic_struct",
            u64::from(pic_struct),
            "a reserved Table D-1 value (0..=8)",
        ))
    })?;
    let mut clock_timestamps = Vec::new();
    for _ in 0..sets {
        if !r.read_flag("clock_timestamp_flag")? {
            continue;
        }
        clock_timestamps.push(read_avc_clock_timestamp(
            &mut r,
            layout.time_offset_length(),
        )?);
    }
    Ok(PictureTimingSei {
        pic_struct: Some(pic_struct),
        clock_timestamps,
    })
}

/// Read one H.264 clock timestamp set (§D.1.3): `ct_type`, `nuit_field_based_flag`,
/// `counting_type`, the timestamp flags, `n_frames`, the optional values and
/// the signed `time_offset` (`i(v)`), whose width is the SPS
/// `time_offset_length` (§E.2.2; not coded in the message).
#[cfg(feature = "h264")]
fn read_avc_clock_timestamp(r: &mut BitReader, time_offset_length: u8) -> Result<ClockTimestamp> {
    let ct_type = u8::try_from(r.read_bits(CT_TYPE_BITS, "ct_type")?)
        .map(CtType::from_wire)
        .unwrap_or(CtType::Reserved);
    let units_field_based = r.read_flag("nuit_field_based_flag")?;
    let counting_type = r.read_bits(COUNTING_TYPE_BITS, "counting_type")?;
    let full_timestamp = r.read_flag("full_timestamp_flag")?;
    let discontinuity = r.read_flag("discontinuity_flag")?;
    let cnt_dropped = r.read_flag("cnt_dropped_flag")?;
    let n_frames = r.read_bits(AVC_N_FRAMES_BITS, "n_frames")?;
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
    let time_offset = if time_offset_length > 0 {
        let width = usize::from(time_offset_length);
        let raw = r.read_bits(width, "time_offset")?;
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
        ct_type,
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

/// The `pic_timing()` message of one H.264 SEI NAL unit (1-byte NAL header
/// included), read against the `sps` (a raw SPS NAL unit) of the sequence the
/// access unit belongs to. The SPS states the layout: `pic_struct_present_flag`
/// and the HRD delay widths (`CpbDpbDelaysPresentFlag`), H.264 §E.2.1. A
/// message that does not parse is recorded in `findings` and costs only
/// itself. `None` when the SPS states no picture timing layout (no VUI,
/// `pic_struct_present_flag` 0, or a truncated VUI) or the NAL unit carries no
/// `pic_timing()` message.
#[cfg(feature = "h264")]
pub fn picture_timing_from_avc_sei_nal(
    nal: &[u8],
    sps_nal: &[u8],
    findings: &mut Findings,
) -> Option<PictureTimingSei> {
    if nal.len() <= AVC_NAL_HEADER_LEN || nal_unit_type(NalCodec::Avc, nal) != Some(AVC_NAL_SEI) {
        return None;
    }
    let layout = decode_avc_slice_sps(sps_nal).ok()?.pic_timing()?;
    let mut found = None;
    for (payload_type, payload) in sei_messages(&nal[AVC_NAL_HEADER_LEN..], findings) {
        if payload_type != SEI_PAYLOAD_PIC_TIMING || found.is_some() {
            continue;
        }
        match parse_avc_picture_timing(&payload, layout) {
            Ok(message) => found = Some(message),
            Err(_) => findings.push(ParseFinding::hdr_metadata(AVC_NAL_HEADER_LEN)),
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

    #[cfg(feature = "h264")]
    mod avc {
        use super::*;
        use crate::sps::AvcPicTimingLayout;

        #[test]
        fn no_delays_and_one_set_with_an_inferred_offset_length() {
            let mut w = BitWriter::new();
            w.u(4, 0); // pic_struct: progressive frame, NumClockTS 1
            w.bit(true); // clock_timestamp_flag[0]
            w.u(2, 1); // ct_type: interlaced
            w.bit(false); // nuit_field_based_flag
            w.u(5, 1); // counting_type
            w.bit(false); // full_timestamp_flag
            w.bit(false); // discontinuity_flag
            w.bit(false); // cnt_dropped_flag
            w.u(8, 5); // n_frames
            w.bit(true); // seconds_flag
            w.u(6, 30); // seconds_value
            w.bit(false); // minutes_flag
            w.u(24, 0x00FF_FFFF); // time_offset, 24 bits, -1
            let message =
                parse_avc_picture_timing(&w.finish(), AvcPicTimingLayout::new(None)).unwrap();
            assert_eq!(message.pic_struct(), Some(0));
            let set = &message.clock_timestamps()[0];
            assert_eq!(set.ct_type(), CtType::Interlaced);
            assert_eq!(set.n_frames(), 5);
            assert_eq!(
                (set.seconds(), set.minutes(), set.hours()),
                (Some(30), None, None)
            );
            assert_eq!(set.time_offset(), Some(-1));
        }

        #[test]
        fn the_delays_the_hrd_lengths_state_precede_pic_struct() {
            let mut w = BitWriter::new();
            w.u(6, 9); // cpb_removal_delay, 6 bits
            w.u(6, 3); // dpb_output_delay, 6 bits
            w.u(4, 3); // pic_struct: top field, bottom field, NumClockTS 2
            w.bit(false); // clock_timestamp_flag[0]
            w.bit(true); // clock_timestamp_flag[1]
            w.u(2, 0); // ct_type
            w.bit(true); // nuit_field_based_flag
            w.u(5, 0); // counting_type
            w.bit(true); // full_timestamp_flag
            w.bit(false); // discontinuity_flag
            w.bit(false); // cnt_dropped_flag
            w.u(8, 24); // n_frames
            w.u(6, 58);
            w.u(6, 59);
            w.u(5, 23);
            let layout = AvcPicTimingLayout {
                delay_bits: Some((6, 6)),
                time_offset_length: 0,
            };
            let message = parse_avc_picture_timing(&w.finish(), layout).unwrap();
            assert_eq!(message.pic_struct(), Some(3));
            assert_eq!(message.clock_timestamps().len(), 1);
            let set = &message.clock_timestamps()[0];
            assert!(set.full_timestamp());
            assert_eq!(
                (set.n_frames(), set.seconds(), set.minutes(), set.hours()),
                (24, Some(58), Some(59), Some(23))
            );
            assert_eq!(set.time_offset(), None, "time_offset_length 0");
        }

        #[test]
        fn a_reserved_pic_struct_or_a_short_payload_is_an_error() {
            let layout = AvcPicTimingLayout::new(None);
            assert!(parse_avc_picture_timing(&[0xFF, 0xFF], layout).is_err());
            assert!(parse_avc_picture_timing(&[], layout).is_err());
            let mut w = BitWriter::new();
            w.u(4, 9); // reserved Table D-1 value
            assert!(parse_avc_picture_timing(&w.finish(), layout).is_err());
        }
    }
}
