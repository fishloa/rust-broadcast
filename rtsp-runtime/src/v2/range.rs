//! Media time and the headers that carry it: `Range` (RFC 7826 §18.40) and `Accept-Ranges`
//! (§18.5), over the formats of §4.4.

use core::fmt;
use core::time::Duration;

use super::reader::{HeaderFault, Reader, header_value, open_token, write_list};
use super::value::{
    ExtensionToken, LONG_DIGITS, LONG_MAX, read_decimal, read_fraction, write_fraction,
};
use crate::rfc2326_lex::scan;
use crate::rfc2326_lex::{RANGE_SEP, VALUE_SEP};

const TIME_SEP: char = ':';
const DECIMAL_POINT: char = '.';
const NOW: &str = "now";
const SECONDS_PER_MINUTE: u64 = 60;
const SECONDS_PER_HOUR: u64 = 3600;
/// Digits of every clock field: `npt-mm-comp`, `npt-ss-comp` and the fields of `smpte-time`.
const FIELD_DIGITS: usize = 2;
const LAST_SEXAGESIMAL: u8 = 59;
const HIGHEST_FIELD: u8 = 99;

/// A time format token (RFC 7826 §20.2.3 `range-unit`).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RangeFormat {
    /// Normal play time (§4.4.2).
    Npt,
    /// SMPTE time code with no type named, which is 30 drop (§4.4.1).
    Smpte,
    /// SMPTE 30 drop by name.
    Smpte30Drop,
    /// SMPTE 25.
    Smpte25,
    /// Absolute UTC time (§4.4.3).
    Clock,
    /// Any other format, including the `smpte` types RFC 7826 leaves to extensions.
    #[non_exhaustive]
    Extension(ExtensionToken),
}

impl RangeFormat {
    /// The RFC 7826 token, or `"extension"`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Npt => "npt",
            Self::Smpte => "smpte",
            Self::Smpte30Drop => "smpte-30-drop",
            Self::Smpte25 => "smpte-25",
            Self::Clock => "clock",
            Self::Extension(_) => "extension",
        }
    }
}

open_token!(
    RangeFormat,
    "range-unit",
    str::eq_ignore_ascii_case,
    [Npt, Smpte, Smpte30Drop, Smpte25, Clock]
);

impl fmt::Display for RangeFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The `Accept-Ranges` header (RFC 7826 §18.5): the time formats its sender can use.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AcceptRanges(Vec<RangeFormat>);

impl AcceptRanges {
    /// The formats, in order.
    ///
    /// # Errors
    /// [`HeaderFault::Empty`] for no format; the grammar wants one.
    pub fn new(formats: impl IntoIterator<Item = RangeFormat>) -> Result<Self, HeaderFault> {
        let formats: Vec<_> = formats.into_iter().collect();
        if formats.is_empty() {
            return Err(HeaderFault::Empty);
        }
        Ok(Self(formats))
    }

    /// The formats, in order.
    #[must_use]
    pub fn formats(&self) -> &[RangeFormat] {
        &self.0
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        Self::new(cx.list(text, |format, _| RangeFormat::try_from(format))?)
    }
}

header_value!(AcceptRanges, AcceptRanges);

impl fmt::Display for AcceptRanges {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_list(f, &self.0)
    }
}

/// The ends of a range. RFC 7826 §18.40 allows either to be implicit and not both; a format alone
/// asks for the current position.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Interval<T> {
    /// Only the format is given: the query form of GET_PARAMETER.
    Query,
    /// From `0` to the end of the media.
    From(T),
    /// From the pause point, or else the beginning, to `0`.
    Until(T),
    /// From the first to the second. The first is the later one when playing backwards.
    Between(T, T),
}

impl<T> Interval<T> {
    /// A short label for the form.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::From(_) => "from",
            Self::Until(_) => "until",
            Self::Between(..) => "between",
        }
    }

    /// The explicit start.
    pub const fn start(&self) -> Option<&T> {
        match self {
            Self::From(start) | Self::Between(start, _) => Some(start),
            Self::Query | Self::Until(_) => None,
        }
    }

    /// The explicit end.
    pub const fn end(&self) -> Option<&T> {
        match self {
            Self::Until(end) | Self::Between(_, end) => Some(end),
            Self::Query | Self::From(_) => None,
        }
    }

    fn read(
        value: Option<&str>,
        what: &'static str,
        time: impl Fn(&str) -> Result<T, HeaderFault>,
    ) -> Result<Self, HeaderFault> {
        let Some(value) = value else {
            return Ok(Self::Query);
        };
        match scan::halves(value, RANGE_SEP).ok_or(HeaderFault::Syntax(what))? {
            ("", "") => Err(HeaderFault::Syntax(what)),
            (start, "") => Ok(Self::From(time(start)?)),
            ("", end) => Ok(Self::Until(time(end)?)),
            (start, end) => Ok(Self::Between(time(start)?, time(end)?)),
        }
    }
}

impl<T: fmt::Display> Interval<T> {
    fn write(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Query => Ok(()),
            Self::From(start) => write!(f, "{VALUE_SEP}{start}{RANGE_SEP}"),
            Self::Until(end) => write!(f, "{VALUE_SEP}{RANGE_SEP}{end}"),
            Self::Between(start, end) => write!(f, "{VALUE_SEP}{start}{RANGE_SEP}{end}"),
        }
    }
}

/// A position on the normal play time line: whole seconds, at most 19 digits, and nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NptPosition(Duration);

impl NptPosition {
    /// The position `since_start` after the beginning of the presentation.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] above 19 digits of seconds.
    pub const fn new(since_start: Duration) -> Result<Self, HeaderFault> {
        if since_start.as_secs() > LONG_MAX {
            return Err(HeaderFault::OutOfRange("npt-time"));
        }
        Ok(Self(since_start))
    }

    /// The time since the beginning of the presentation.
    #[must_use]
    pub const fn get(self) -> Duration {
        self.0
    }
}

/// One end of an NPT range (RFC 7826 §4.4.2).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NptTime {
    /// `now`: the current instant of a live event.
    Now,
    /// A position.
    At(NptPosition),
}

impl NptTime {
    /// A short label for the form.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Now => NOW,
            Self::At(_) => "position",
        }
    }

    /// The position `since_start` after the beginning.
    ///
    /// # Errors
    /// As [`NptPosition::new`].
    pub fn at(since_start: Duration) -> Result<Self, HeaderFault> {
        NptPosition::new(since_start).map(Self::At)
    }

    fn read(text: &str) -> Result<Self, HeaderFault> {
        if text.eq_ignore_ascii_case(NOW) {
            return Ok(Self::Now);
        }
        Self::at(Self::read_position(text)?)
    }

    fn read_position(text: &str) -> Result<Duration, HeaderFault> {
        const WHAT: &str = "npt-time";
        let Some((hours, rest)) = scan::halves(text, TIME_SEP) else {
            let (seconds, nanos) =
                read_decimal(text, LONG_DIGITS).ok_or(HeaderFault::Syntax(WHAT))?;
            return Ok(Duration::new(seconds, nanos));
        };
        let (minutes, seconds) = scan::halves(rest, TIME_SEP).ok_or(HeaderFault::Syntax(WHAT))?;
        let hours = scan::number(hours, LONG_DIGITS).ok_or(HeaderFault::Syntax(WHAT))?;
        let minutes = scan::number(minutes, FIELD_DIGITS).ok_or(HeaderFault::Syntax(WHAT))?;
        let (seconds, nanos) =
            read_decimal(seconds, FIELD_DIGITS).ok_or(HeaderFault::Syntax(WHAT))?;
        if minutes >= SECONDS_PER_MINUTE || seconds >= SECONDS_PER_MINUTE {
            return Err(HeaderFault::OutOfRange(WHAT));
        }
        hours
            .checked_mul(SECONDS_PER_HOUR)
            .and_then(|total| total.checked_add(minutes * SECONDS_PER_MINUTE + seconds))
            .map(|total| Duration::new(total, nanos))
            .ok_or(HeaderFault::OutOfRange(WHAT))
    }
}

impl fmt::Display for NptTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Now => f.write_str(NOW),
            Self::At(position) => {
                write!(f, "{}", position.0.as_secs())?;
                write_fraction(f, position.0.subsec_nanos())
            }
        }
    }
}

/// The SMPTE time code types RFC 7826 §4.4.1 names.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SmpteRate {
    /// `smpte`: no type named, which means 30 drop.
    Unnamed,
    /// `smpte-30-drop`.
    Drop30,
    /// `smpte-25`.
    Fps25,
}

const LAST_FRAME_AT_30: u8 = 29;
const LAST_FRAME_AT_25: u8 = 24;

impl SmpteRate {
    /// The token on the wire.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unnamed => "smpte",
            Self::Drop30 => "smpte-30-drop",
            Self::Fps25 => "smpte-25",
        }
    }

    /// Whether frame numbers 0 and 1 are dropped at every minute that is not a tenth one, so that
    /// 30 numbers per second follow 29.97 frames per second. [`SmpteRate::Unnamed`] is drop too.
    #[must_use]
    pub const fn is_drop_frame(self) -> bool {
        matches!(self, Self::Unnamed | Self::Drop30)
    }

    /// The highest frame number in one second.
    #[must_use]
    pub const fn last_frame(self) -> u8 {
        match self {
            Self::Unnamed | Self::Drop30 => LAST_FRAME_AT_30,
            Self::Fps25 => LAST_FRAME_AT_25,
        }
    }
}

broadcast_core::impl_spec_display!(SmpteRate);

/// An SMPTE time code relative to the start of the clip (RFC 7826 §4.4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SmpteTime {
    hours: u8,
    minutes: u8,
    seconds: u8,
    frames: u8,
    subframes: u8,
}

impl SmpteTime {
    /// `hours:minutes:seconds`, frame 0. Hours go up to 99.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] for a field its two digits or the clock do not allow.
    pub const fn new(hours: u8, minutes: u8, seconds: u8) -> Result<Self, HeaderFault> {
        if hours > HIGHEST_FIELD || minutes > LAST_SEXAGESIMAL || seconds > LAST_SEXAGESIMAL {
            return Err(HeaderFault::OutOfRange("smpte-time"));
        }
        Ok(Self {
            hours,
            minutes,
            seconds,
            frames: 0,
            subframes: 0,
        })
    }

    /// The same second at `frames` and `subframes`, the latter in hundredths of a frame.
    /// [`SmpteRange::new`] checks the frame number against the rate. A frame number that 30 drop
    /// skips is accepted: `smpte=10:07:00-`, an example of §4.4.1, is one.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] above 99 for either.
    pub const fn with_frames(self, frames: u8, subframes: u8) -> Result<Self, HeaderFault> {
        if frames > HIGHEST_FIELD || subframes > HIGHEST_FIELD {
            return Err(HeaderFault::OutOfRange("smpte-time"));
        }
        Ok(Self {
            frames,
            subframes,
            ..self
        })
    }

    /// Hours.
    #[must_use]
    pub const fn hours(self) -> u8 {
        self.hours
    }

    /// Minutes.
    #[must_use]
    pub const fn minutes(self) -> u8 {
        self.minutes
    }

    /// Seconds.
    #[must_use]
    pub const fn seconds(self) -> u8 {
        self.seconds
    }

    /// Frame number within the second.
    #[must_use]
    pub const fn frames(self) -> u8 {
        self.frames
    }

    /// Hundredths of a frame.
    #[must_use]
    pub const fn subframes(self) -> u8 {
        self.subframes
    }

    fn read(text: &str) -> Result<Self, HeaderFault> {
        const WHAT: &str = "smpte-time";
        let field = |digits: &str| {
            scan::number(digits, FIELD_DIGITS)
                .and_then(|value| u8::try_from(value).ok())
                .ok_or(HeaderFault::Syntax(WHAT))
        };
        let (hours, rest) = scan::halves(text, TIME_SEP).ok_or(HeaderFault::Syntax(WHAT))?;
        let (minutes, rest) = scan::halves(rest, TIME_SEP).ok_or(HeaderFault::Syntax(WHAT))?;
        let (seconds, frames) = match scan::halves(rest, TIME_SEP) {
            Some((seconds, frames)) => (seconds, Some(frames)),
            None => (rest, None),
        };
        let time = Self::new(field(hours)?, field(minutes)?, field(seconds)?)?;
        let Some(frames) = frames else {
            return Ok(time);
        };
        match scan::halves(frames, DECIMAL_POINT) {
            Some((frames, subframes)) => time.with_frames(field(frames)?, field(subframes)?),
            None => time.with_frames(field(frames)?, 0),
        }
    }
}

impl fmt::Display for SmpteTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:0FIELD_DIGITS$}:{:0FIELD_DIGITS$}:{:0FIELD_DIGITS$}",
            self.hours, self.minutes, self.seconds
        )?;
        if self.frames != 0 || self.subframes != 0 {
            write!(f, "{TIME_SEP}{:0FIELD_DIGITS$}", self.frames)?;
        }
        if self.subframes != 0 {
            write!(f, "{DECIMAL_POINT}{:0FIELD_DIGITS$}", self.subframes)?;
        }
        Ok(())
    }
}

/// A range of SMPTE time codes whose frame numbers fit the rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SmpteRange {
    rate: SmpteRate,
    interval: Interval<SmpteTime>,
}

impl SmpteRange {
    /// `interval` in time codes of `rate`.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] for a frame number the rate does not have.
    pub fn new(rate: SmpteRate, interval: Interval<SmpteTime>) -> Result<Self, HeaderFault> {
        let ends = [interval.start(), interval.end()];
        if ends
            .into_iter()
            .flatten()
            .any(|time| time.frames > rate.last_frame())
        {
            return Err(HeaderFault::OutOfRange("smpte-time"));
        }
        Ok(Self { rate, interval })
    }

    /// The time code type.
    #[must_use]
    pub const fn rate(&self) -> SmpteRate {
        self.rate
    }

    /// The ends.
    #[must_use]
    pub const fn interval(&self) -> Interval<SmpteTime> {
        self.interval
    }
}

const DATE_DIGITS: usize = 8;
const CLOCK_DIGITS: usize = 6;
const FIRST_YEAR: i16 = 0;
/// Decimal weights of the first and the second field inside `YYYYMMDD` and `hhmmss`.
const LEADING_FIELD_WEIGHT: u64 = 10_000;
const MIDDLE_FIELD_WEIGHT: u64 = 100;

/// An absolute media time (RFC 7826 §4.4.3): UTC, `YYYYMMDDThhmmss[.fraction]Z`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UtcTime(jiff::Timestamp);

impl UtcTime {
    /// The instant `at`.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] before the year 0, which four digits cannot write.
    pub fn new(at: jiff::Timestamp) -> Result<Self, HeaderFault> {
        if civil(at).year() < FIRST_YEAR {
            return Err(HeaderFault::OutOfRange("utc-time"));
        }
        Ok(Self(at))
    }

    /// The instant.
    #[must_use]
    pub const fn get(self) -> jiff::Timestamp {
        self.0
    }

    pub(super) fn read(text: &str) -> Result<Self, HeaderFault> {
        const WHAT: &str = "utc-time";
        const ZULU: [char; 2] = ['Z', 'z'];
        let (date, clock) = text
            .strip_suffix(ZULU)
            .and_then(|local| scan::halves(local, 'T').or_else(|| scan::halves(local, 't')))
            .ok_or(HeaderFault::Syntax(WHAT))?;
        let (clock, nanos) = match scan::halves(clock, DECIMAL_POINT) {
            Some((clock, fraction)) => (
                clock,
                read_fraction(fraction).ok_or(HeaderFault::Syntax(WHAT))?,
            ),
            None => (clock, 0),
        };
        if date.len() != DATE_DIGITS || clock.len() != CLOCK_DIGITS {
            return Err(HeaderFault::Syntax(WHAT));
        }
        let date = scan::number(date, DATE_DIGITS).ok_or(HeaderFault::Syntax(WHAT))?;
        let clock = scan::number(clock, CLOCK_DIGITS).ok_or(HeaderFault::Syntax(WHAT))?;
        instant(date, clock, nanos).ok_or(HeaderFault::OutOfRange(WHAT))
    }
}

fn civil(at: jiff::Timestamp) -> jiff::civil::DateTime {
    jiff::tz::Offset::UTC.to_datetime(at)
}

/// `date` is `YYYYMMDD` and `clock` is `hhmmss`, each read as one number.
fn instant(date: u64, clock: u64, nanos: u32) -> Option<UtcTime> {
    let first = |number: u64| i8::try_from(number / LEADING_FIELD_WEIGHT).ok();
    let middle =
        |number: u64| i8::try_from(number / MIDDLE_FIELD_WEIGHT % MIDDLE_FIELD_WEIGHT).ok();
    let last = |number: u64| i8::try_from(number % MIDDLE_FIELD_WEIGHT).ok();
    let local = jiff::civil::DateTime::new(
        i16::try_from(date / LEADING_FIELD_WEIGHT).ok()?,
        middle(date)?,
        last(date)?,
        first(clock)?,
        middle(clock)?,
        last(clock)?,
        i32::try_from(nanos).ok()?,
    )
    .ok()?;
    jiff::tz::Offset::UTC.to_timestamp(local).ok().map(UtcTime)
}

impl fmt::Display for UtcTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at = civil(self.0);
        write!(
            f,
            "{:04}{:02}{:02}T{:02}{:02}{:02}",
            at.year(),
            at.month(),
            at.day(),
            at.hour(),
            at.minute(),
            at.second()
        )?;
        write_fraction(f, at.subsec_nanosecond().unsigned_abs())?;
        f.write_str("Z")
    }
}

/// A range in a format RFC 7826 does not define (`range-ext`, or an extension `smpte` type).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExtensionRange {
    format: ExtensionToken,
    value: Option<String>,
}

impl ExtensionRange {
    /// `format`, with the text after the `=` if there is one.
    ///
    /// # Errors
    /// [`HeaderFault::Conflict`] when RFC 7826 defines `format`, [`HeaderFault::Syntax`] when the
    /// format is not a token or the value is not `1*(rtsp-unreserved / quoted-string / ":")`.
    pub fn new(format: &str, value: Option<&str>) -> Result<Self, HeaderFault> {
        let RangeFormat::Extension(format) = RangeFormat::try_from(format)? else {
            return Err(HeaderFault::Conflict("extension-format"));
        };
        if value
            .is_some_and(|value| crate::rfc2326_lex::has_ctl(value) || !scan::is_range_value(value))
        {
            return Err(HeaderFault::Syntax("range-value"));
        }
        Ok(Self {
            format,
            value: value.map(str::to_owned),
        })
    }

    /// The format token.
    #[must_use]
    pub fn format(&self) -> &str {
        self.format.as_str()
    }

    /// The text after the `=`, as written.
    #[must_use]
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }
}

/// One range in one time format: the `Range` header (RFC 7826 §18.40), an element of `Media-Range`
/// (§18.30), and the value of the SDP attribute `a=range` (App. D.1.5).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TimeRange {
    /// Normal play time.
    Npt(Interval<NptTime>),
    /// SMPTE time codes.
    Smpte(SmpteRange),
    /// Absolute UTC time.
    Clock(Interval<UtcTime>),
    /// A format RFC 7826 does not define; a receiver that does not know it answers 456.
    Extension(ExtensionRange),
}

impl TimeRange {
    /// The token of the format, or `"extension"`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Npt(_) => "npt",
            Self::Smpte(range) => range.rate.name(),
            Self::Clock(_) => "clock",
            Self::Extension(_) => "extension",
        }
    }

    /// The format, as it is named in `Accept-Ranges`.
    #[must_use]
    pub fn format(&self) -> RangeFormat {
        match self {
            Self::Npt(_) => RangeFormat::Npt,
            Self::Smpte(range) => match range.rate {
                SmpteRate::Unnamed => RangeFormat::Smpte,
                SmpteRate::Drop30 => RangeFormat::Smpte30Drop,
                SmpteRate::Fps25 => RangeFormat::Smpte25,
            },
            Self::Clock(_) => RangeFormat::Clock,
            Self::Extension(range) => RangeFormat::Extension(range.format.clone()),
        }
    }

    /// Whether only the format is given, which asks for the current position.
    #[must_use]
    pub const fn is_query(&self) -> bool {
        match self {
            Self::Npt(interval) => matches!(interval, Interval::Query),
            Self::Smpte(range) => matches!(range.interval, Interval::Query),
            Self::Clock(interval) => matches!(interval, Interval::Query),
            Self::Extension(range) => range.value.is_none(),
        }
    }

    pub(super) fn read_spec(text: &str) -> Result<Self, HeaderFault> {
        let (format, value) = scan::name_value(text).ok_or(HeaderFault::Syntax("ranges-spec"))?;
        let smpte = |rate| {
            Interval::read(value, "smpte-range-spec", SmpteTime::read)
                .and_then(|interval| SmpteRange::new(rate, interval))
                .map(Self::Smpte)
        };
        match RangeFormat::try_from(format)? {
            RangeFormat::Npt => {
                Interval::read(value, "npt-range-spec", NptTime::read).map(Self::Npt)
            }
            RangeFormat::Smpte => smpte(SmpteRate::Unnamed),
            RangeFormat::Smpte30Drop => smpte(SmpteRate::Drop30),
            RangeFormat::Smpte25 => smpte(SmpteRate::Fps25),
            RangeFormat::Clock => {
                Interval::read(value, "utc-range-spec", UtcTime::read).map(Self::Clock)
            }
            RangeFormat::Extension(_) => ExtensionRange::new(format, value).map(Self::Extension),
        }
    }

    fn read(text: &str, _: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        Self::read_spec(text)
    }
}

header_value!(TimeRange, Range);

impl fmt::Display for TimeRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Npt(interval) => {
                f.write_str(self.name())?;
                interval.write(f)
            }
            Self::Smpte(range) => {
                f.write_str(self.name())?;
                range.interval.write(f)
            }
            Self::Clock(interval) => {
                f.write_str(self.name())?;
                interval.write(f)
            }
            Self::Extension(range) => {
                f.write_str(range.format.as_str())?;
                match &range.value {
                    Some(value) => write!(f, "{VALUE_SEP}{value}"),
                    None => Ok(()),
                }
            }
        }
    }
}
