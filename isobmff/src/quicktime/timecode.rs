//! The QuickTime timecode sample entry (`tmcd`) and its samples — read and written.
//!
//! Source: `private/specs-verified/apple/isobmff/quicktime-file-format-online.md`,
//! "Timecode sample description" and "Timecode media"; the sample-data record
//! layout is in `private/specs-verified/apple/isobmff/quicktime-file-format-2001.md`,
//! "Timecode Sample Data".

use alloc::vec::Vec;
use broadcast_core::Parse;
use broadcast_core::Serialize;
use broadcast_core::len::{fit_u16, need_in, need_out};
use broadcast_core::wire::Reader;

use crate::box_support::{OpaqueBox, capture_children};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE};
use crate::error::{Error, Result};

/// Four-CC of the timecode sample entry.
pub const TMCD: [u8; BOX_TYPE_SIZE] = *b"tmcd";
/// Four-CC of the optional source-tape name atom.
pub const NAME: [u8; BOX_TYPE_SIZE] = *b"name";

/// The SampleEntry `reserved[6]` width.
const SAMPLE_ENTRY_RESERVED_LEN: usize = 6;
/// Offset of the `data_reference_index` field.
const DATA_REFERENCE_INDEX_OFFSET: usize = 6;
/// Offset of the reserved 32-bit field.
const RESERVED_1_OFFSET: usize = 8;
/// Bytes of a `tmcd` body through `number_of_frames`.
const TMCD_FIXED_BODY_LEN: usize = 25;
/// Bytes of a `tmcd` body including the 24-bit reserved field.
const TMCD_RESERVED_BODY_LEN: usize = 28;
/// Offset of the flags field inside a `tmcd` body.
const FLAGS_OFFSET: usize = 12;
/// Offset of the time scale field inside a `tmcd` body.
const TIMESCALE_OFFSET: usize = 16;
/// Offset of the frame duration field inside a `tmcd` body.
const FRAME_DURATION_OFFSET: usize = 20;
/// Offset of the number-of-frames field inside a `tmcd` body.
const NUMBER_OF_FRAMES_OFFSET: usize = 24;
/// The `Counter` flag (0x0008).
pub const COUNTER_FLAG: u32 = 0x0008;
/// The `Drop frame` flag (0x0001).
pub const DROP_FRAME_FLAG: u32 = 0x0001;
/// Minutes per hour.
const MINUTES_PER_HOUR: u64 = 60;
/// Seconds per minute.
const SECONDS_PER_MINUTE: u64 = 60;
/// Minutes in the drop-frame cycle: no frame number is skipped on every tenth minute.
const DROP_CYCLE_MINUTES: u64 = 10;
/// Frames of the nominal rate for each frame number skipped at a drop-frame minute.
const NOMINAL_FRAMES_PER_DROPPED: u64 = 15;
/// Nominal rates whose drop-frame count is defined: 30 and 60 frames.
const DROP_FRAME_RATES: [u64; 2] = [30, 60];
/// Bytes of one timecode sample.
const TMCD_SAMPLE_LEN: usize = 4;
/// Bytes of a `name` atom's string length prefix.
const LENGTH_PREFIX_LEN: usize = 2;

/// A QuickTime timecode sample description.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TimecodeEntry {
    /// The SampleEntry `reserved[6]` bytes, kept verbatim.
    pub reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    /// `data_reference_index`.
    pub data_reference_index: u16,
    /// The reserved 32-bit field before `flags`.
    pub reserved_1: u32,
    /// The timecode characteristics flags.
    pub flags: u32,
    /// The timescale the frame duration is expressed in.
    pub timescale: u32,
    /// How long one frame lasts, in `timescale` units.
    pub frame_duration: u32,
    /// Frames per second of the timecode format.
    pub number_of_frames: u8,
    /// The reserved bytes between `number_of_frames` and the first child.
    /// QuickTime writers disagree on the count, so the wire length is kept.
    pub reserved_tail: Vec<u8>,
    /// The optional `name` atom's string bytes.
    pub name: Option<Vec<u8>>,
    /// Every other child, verbatim.
    pub others: Vec<OpaqueBox>,
    /// Bytes after the last complete child box, kept verbatim.
    pub trailing: Vec<u8>,
}

impl TimecodeEntry {
    /// Bytes of the fixed part before the children, the reserved tail
    /// included.
    pub(crate) fn fixed_len(&self) -> usize {
        TMCD_FIXED_BODY_LEN + self.reserved_tail.len()
    }

    /// Whether the `Counter` flag is set: the sample is an unsigned frame number
    /// instead of a signed one.
    #[must_use]
    pub const fn counter(&self) -> bool {
        self.flags & COUNTER_FLAG != 0
    }

    /// Whether the timecode is drop-frame.
    #[must_use]
    pub const fn drop_frame(&self) -> bool {
        self.flags & DROP_FRAME_FLAG != 0
    }

    /// The frames counted in one timecode second: `number_of_frames`, or, when
    /// that is zero, the time scale over the frame duration rounded up.
    /// `None` when neither names a rate.
    #[must_use]
    pub fn frames_per_second(&self) -> Option<u32> {
        if self.number_of_frames != 0 {
            return Some(u32::from(self.number_of_frames));
        }
        let duration = u64::from(self.frame_duration);
        if duration == 0 {
            return None;
        }
        u32::try_from(u64::from(self.timescale).div_ceil(duration))
            .ok()
            .filter(|rate| *rate != 0)
    }
}

impl<'a> Parse<'a> for TimecodeEntry {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE + TMCD_FIXED_BODY_LEN, "tmcd")?;
        let body = crate::box_types::box_body(bytes, TMCD_FIXED_BODY_LEN, "tmcd")?;
        let mut reserved = [0u8; SAMPLE_ENTRY_RESERVED_LEN];
        reserved.copy_from_slice(&body[..SAMPLE_ENTRY_RESERVED_LEN]);
        let mut name = None;
        let mut others = Vec::new();
        let child_at = TMCD_RESERVED_BODY_LEN.min(body.len());
        let reserved_tail = body
            .get(TMCD_FIXED_BODY_LEN..child_at)
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        let (children, trailing) =
            capture_children(body.get(child_at..).unwrap_or(&[])).into_parts();
        for child in children {
            if child.box_type == NAME {
                name = Some(pascal_or_short_string(&child.data)?);
            } else {
                others.push(child);
            }
        }
        Ok(Self {
            reserved,
            data_reference_index: Reader::at(body, DATA_REFERENCE_INDEX_OFFSET)
                .u16("data_reference_index")?,
            reserved_1: Reader::at(body, RESERVED_1_OFFSET).u32("reserved_1")?,
            flags: Reader::at(body, FLAGS_OFFSET).u32("flags")?,
            timescale: Reader::at(body, TIMESCALE_OFFSET).u32("timescale")?,
            frame_duration: Reader::at(body, FRAME_DURATION_OFFSET).u32("frame_duration")?,
            number_of_frames: body[NUMBER_OF_FRAMES_OFFSET],
            reserved_tail,
            name,
            others,
            trailing,
        })
    }
}

impl Serialize for TimecodeEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + self.fixed_len();
        if let Some(name) = &self.name {
            n += BOX_HEADER_MIN_SIZE + LENGTH_PREFIX_LEN + name.len();
        }
        for other in &self.others {
            n += other.serialized_len();
        }
        n += self.trailing.len();
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "TimecodeEntry")?;
        let mut c = crate::box_types::write_box_header(buf, &TMCD, need)?;
        let u16_len = core::mem::size_of::<u16>();
        let u32_len = core::mem::size_of::<u32>();
        buf[c..c + SAMPLE_ENTRY_RESERVED_LEN].copy_from_slice(&self.reserved);
        c += SAMPLE_ENTRY_RESERVED_LEN;
        buf[c..c + u16_len].copy_from_slice(&self.data_reference_index.to_be_bytes());
        c += u16_len;
        buf[c..c + u32_len].copy_from_slice(&self.reserved_1.to_be_bytes());
        c += u32_len;
        buf[c..c + u32_len].copy_from_slice(&self.flags.to_be_bytes());
        c += u32_len;
        buf[c..c + u32_len].copy_from_slice(&self.timescale.to_be_bytes());
        c += u32_len;
        buf[c..c + u32_len].copy_from_slice(&self.frame_duration.to_be_bytes());
        c += u32_len;
        buf[c] = self.number_of_frames;
        c += 1;
        buf[c..c + self.reserved_tail.len()].copy_from_slice(&self.reserved_tail);
        c += self.reserved_tail.len();
        if let Some(name) = &self.name {
            let child_len = BOX_HEADER_MIN_SIZE + LENGTH_PREFIX_LEN + name.len();
            c += crate::box_types::write_box_header(&mut buf[c..], &NAME, child_len)?;
            buf[c..c + u16_len]
                .copy_from_slice(&fit_u16(name.len(), "tmcd name length")?.to_be_bytes());
            c += u16_len;
            buf[c..c + name.len()].copy_from_slice(name);
            c += name.len();
        }
        for other in &self.others {
            c += other.serialize_into(&mut buf[c..])?;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        c += self.trailing.len();
        Ok(c)
    }
}

/// One decoded timecode value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Timecode {
    /// Hours.
    pub hours: u8,
    /// Minutes.
    pub minutes: u8,
    /// Seconds.
    pub seconds: u8,
    /// Frames.
    pub frames: u8,
    /// Whether the value is negative.
    pub negative: bool,
    /// The entry's drop-frame flag; the fields are then the drop-frame label.
    pub drop_frame: bool,
}

/// Decode a `tmcd` sample against its sample description.
///
/// The sample is a 32-bit frame number, whether or not the `Counter` flag is
/// set: the flag-clear form is a signed number (negative values give
/// `negative`), the counter form unsigned. ffmpeg and Apple's AVAssetWriter
/// both write the start of a clip this way, with the flag clear, where
/// `private/specs-verified/apple/isobmff/quicktime-file-format-2001.md`
/// ("Timecode Sample Data") describes packed hour, minute, second and frame
/// bytes for that case. A packed value cannot be told from a frame number, so
/// the frame number is the one reading.
///
/// The frame number becomes `HH:MM:SS:FF` at `frames_per_second`. With the
/// drop-frame flag set and a nominal rate of 30 or 60, the label skips the
/// numbers the drop-frame count skips (two or four at the start of each
/// minute except every tenth, ST 12-1 clause 5.2.2); any other rate counts
/// without dropping.
pub fn timecode_from_sample(entry: &TimecodeEntry, sample: &[u8]) -> Result<Timecode> {
    need_in(sample, TMCD_SAMPLE_LEN, "tmcd sample")?;
    let word = Reader::at(sample, 0).u32("tmcd sample")?;
    let (negative, count) = if entry.counter() {
        (false, u64::from(word))
    } else {
        let signed = word.cast_signed();
        (signed < 0, u64::from(signed.unsigned_abs()))
    };
    let rate = nominal_rate(entry)?;
    let label = if drops(entry, rate) {
        count + dropped_before(count, rate)
    } else {
        count
    };
    let frames = label % rate;
    let seconds_total = label / rate;
    let minutes_total = seconds_total / SECONDS_PER_MINUTE;
    let field = |value: u64| {
        u8::try_from(value)
            .map_err(|_| Error::InvalidInput("timecode counter leaves the 8-bit time fields"))
    };
    Ok(Timecode {
        hours: field(minutes_total / MINUTES_PER_HOUR)?,
        minutes: field(minutes_total % MINUTES_PER_HOUR)?,
        seconds: field(seconds_total % SECONDS_PER_MINUTE)?,
        frames: field(frames)?,
        negative,
        drop_frame: entry.drop_frame(),
    })
}

/// The sample that `timecode_from_sample` reads as `timecode`: a four-byte
/// frame number. A label the drop-frame count skips, a value past the 32-bit
/// number, or a negative value under the `Counter` flag is an error.
pub fn sample_from_timecode(
    entry: &TimecodeEntry,
    timecode: &Timecode,
) -> Result<[u8; TMCD_SAMPLE_LEN]> {
    let rate = nominal_rate(entry)?;
    let minutes_total = u64::from(timecode.hours) * MINUTES_PER_HOUR + u64::from(timecode.minutes);
    let label = (minutes_total * SECONDS_PER_MINUTE + u64::from(timecode.seconds)) * rate
        + u64::from(timecode.frames);
    let count = if drops(entry, rate) {
        let per_minute = rate / NOMINAL_FRAMES_PER_DROPPED;
        let skipped_label = timecode.seconds == 0
            && u64::from(timecode.minutes) % DROP_CYCLE_MINUTES != 0
            && u64::from(timecode.frames) < per_minute;
        if skipped_label {
            return Err(Error::InvalidInput("timecode label skipped by drop-frame"));
        }
        label - per_minute * (minutes_total - minutes_total / DROP_CYCLE_MINUTES)
    } else {
        label
    };
    let magnitude = u32::try_from(count)
        .map_err(|_| Error::InvalidInput("timecode leaves the 32-bit frame number"))?;
    if !timecode.negative {
        return Ok(magnitude.to_be_bytes());
    }
    if entry.counter() {
        return Err(Error::InvalidInput("a counter timecode is not negative"));
    }
    let signed = i32::try_from(magnitude)
        .map_err(|_| Error::InvalidInput("timecode leaves the 32-bit frame number"))?;
    Ok((-signed).to_be_bytes())
}

fn nominal_rate(entry: &TimecodeEntry) -> Result<u64> {
    entry
        .frames_per_second()
        .map(u64::from)
        .ok_or(Error::InvalidInput("tmcd frame rate is zero"))
}

fn drops(entry: &TimecodeEntry, rate: u64) -> bool {
    entry.drop_frame() && DROP_FRAME_RATES.contains(&rate)
}

fn dropped_before(count: u64, rate: u64) -> u64 {
    let per_minute = rate / NOMINAL_FRAMES_PER_DROPPED;
    let per_ten_minutes =
        rate * SECONDS_PER_MINUTE * DROP_CYCLE_MINUTES - per_minute * (DROP_CYCLE_MINUTES - 1);
    let per_minute_counted = rate * SECONDS_PER_MINUTE - per_minute;
    let cycles = count / per_ten_minutes;
    let within = count % per_ten_minutes;
    let extra = within.saturating_sub(per_minute) / per_minute_counted;
    per_minute * (DROP_CYCLE_MINUTES - 1) * cycles + per_minute * extra
}

/// A `name` atom string: a 16-bit length then the bytes.
fn pascal_or_short_string(payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() < LENGTH_PREFIX_LEN {
        return Ok(Vec::new());
    }
    let len = usize::from(Reader::at(payload, 0).u16("len")?);
    Ok(payload
        .get(LENGTH_PREFIX_LEN..LENGTH_PREFIX_LEN + len)
        .map(<[u8]>::to_vec)
        .unwrap_or_default())
}

impl Timecode {
    /// A timecode value; the fields are the entry's own, with no range applied beyond their
    /// widths.
    #[must_use]
    pub const fn new(
        hours: u8,
        minutes: u8,
        seconds: u8,
        frames: u8,
        negative: bool,
        drop_frame: bool,
    ) -> Self {
        Self {
            hours,
            minutes,
            seconds,
            frames,
            negative,
            drop_frame,
        }
    }
}
