//! UTC time as RTSP 2.0 writes it: `utc-time` (RFC 7826 §4.4.3) and the RFC 5322 date-time (§18.21).
//! Both can name a leap second and any day of the years 0 to 9999, which [`jiff::Timestamp`] cannot,
//! so the limit is in the conversion.

use core::fmt;
use core::time::Duration;

use jiff::civil::DateTime;
use jiff::fmt::rfc2822::DateTimeParser;
use jiff::tz::Offset;
use jiff::{SignedDuration, Timestamp};

use super::reader::HeaderFault;
use super::value::{read_fraction, write_fraction};
use crate::lex::scan;

const FIRST_YEAR: i16 = 0;
const LEAP_SECOND: u8 = 60;
const LAST_SECOND: i8 = 59;
const LAST_MINUTE: i8 = 59;
const LAST_HOUR: i8 = 23;
/// The Gregorian calendar repeats after this many years, weekdays included.
const CALENDAR_CYCLE_YEARS: i16 = 400;
/// The last year with four digits, and the same year one calendar cycle earlier.
const LAST_YEAR: &str = "9999";
const LAST_YEAR_A_CYCLE_EARLIER: &str = "9599";

/// One second of UTC. A leap second is kept as the second before it and a flag, which also sorts it
/// where it belongs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct UtcSecond {
    civil: DateTime,
    leap: bool,
}

impl UtcSecond {
    /// The second `at` is in, unless it is before the year 0.
    pub(super) fn containing(at: Timestamp) -> Option<Self> {
        let civil = Offset::UTC.to_datetime(at);
        let civil = civil.with().subsec_nanosecond(0).build().ok()?;
        (civil.year() >= FIRST_YEAR).then_some(Self { civil, leap: false })
    }

    /// The same second as the leap second after it. Leap seconds are inserted at the end of a UTC
    /// day only.
    fn leap_after(self) -> Option<Self> {
        let time = (self.civil.hour(), self.civil.minute(), self.civil.second());
        (time == (LAST_HOUR, LAST_MINUTE, LAST_SECOND)).then_some(Self { leap: true, ..self })
    }

    pub(super) const fn is_leap(self) -> bool {
        self.leap
    }

    /// Date and time, with second 59 for a leap second.
    pub(super) const fn civil(self) -> DateTime {
        self.civil
    }

    /// The second within the minute, up to 60.
    pub(super) fn second(self) -> u8 {
        if self.leap {
            LEAP_SECOND
        } else {
            self.civil.second().unsigned_abs()
        }
    }

    pub(super) fn timestamp(self) -> Result<Timestamp, HeaderFault> {
        if self.leap {
            return Err(HeaderFault::OutOfRange("leap second"));
        }
        Offset::UTC
            .to_timestamp(self.civil)
            .map_err(|_| HeaderFault::OutOfRange("timestamp"))
    }

    /// An RFC 5322 date-time, and whether its day of the week is the one of the date.
    pub(super) fn read_rfc5322(
        text: &str,
        what: &'static str,
    ) -> Result<(Self, bool), HeaderFault> {
        const OUT_OF_RANGE: fn(&'static str) -> HeaderFault = HeaderFault::OutOfRange;
        let bare = scan::without_comments(text).ok_or(HeaderFault::Syntax(what))?;
        let (second, weekday_matches) = if let Some((at, matches)) = parse_rfc5322(&bare) {
            (Self::containing(at).ok_or(OUT_OF_RANGE(what))?, matches)
        } else {
            Self::read_last_year(&bare, what)?
        };
        if !scan::names_second(&bare, LEAP_SECOND) {
            return Ok((second, weekday_matches));
        }
        let leap = second.leap_after().ok_or(OUT_OF_RANGE(what))?;
        Ok((leap, weekday_matches))
    }

    /// A date-time in the year 9999, whose end `Timestamp` cannot hold, read one calendar cycle
    /// earlier.
    fn read_last_year(bare: &str, what: &'static str) -> Result<(Self, bool), HeaderFault> {
        let earlier = bare.replacen(LAST_YEAR, LAST_YEAR_A_CYCLE_EARLIER, 1);
        let (at, weekday_matches) = parse_rfc5322(&earlier).ok_or(HeaderFault::Syntax(what))?;
        let civil = Offset::UTC.to_datetime(at);
        let civil = civil
            .year()
            .checked_add(CALENDAR_CYCLE_YEARS)
            .and_then(|year| civil.with().year(year).build().ok())
            .ok_or(HeaderFault::OutOfRange(what))?;
        Ok((Self { civil, leap: false }, weekday_matches))
    }
}

fn parse_rfc5322(text: &str) -> Option<(Timestamp, bool)> {
    const PARSER: DateTimeParser = DateTimeParser::new();
    if let Ok(at) = PARSER.parse_timestamp(text) {
        return Some((at, true));
    }
    let relaxed = PARSER.relaxed_weekday(true);
    relaxed.parse_timestamp(text).ok().map(|at| (at, false))
}

const DECIMAL_POINT: char = '.';
const DATE_DIGITS: usize = 8;
const CLOCK_DIGITS: usize = 6;
/// Decimal weights of the first and the second field inside `YYYYMMDD` and `hhmmss`.
const LEADING_FIELD_WEIGHT: u64 = 10_000;
const MIDDLE_FIELD_WEIGHT: u64 = 100;

/// An absolute media time (RFC 7826 §4.4.3): UTC, `YYYYMMDDThhmmss[.fraction]Z`. It holds every
/// date of the years 0 to 9999, and leap seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UtcTime {
    second: UtcSecond,
    nanos: u32,
}

impl UtcTime {
    /// The instant `at`.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] before the year 0, which four digits cannot write.
    pub fn new(at: Timestamp) -> Result<Self, HeaderFault> {
        let nanos = Offset::UTC.to_datetime(at).subsec_nanosecond();
        Ok(Self {
            second: UtcSecond::containing(at).ok_or(HeaderFault::OutOfRange("utc-time"))?,
            nanos: nanos.unsigned_abs(),
        })
    }

    /// Whether this is in a leap second, `235960`.
    #[must_use]
    pub const fn is_leap_second(self) -> bool {
        self.second.is_leap()
    }

    /// The instant.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] for the two values a [`jiff::Timestamp`] cannot hold: a leap
    /// second, and the last day or so of the year 9999.
    pub fn timestamp(self) -> Result<Timestamp, HeaderFault> {
        let nanos = Duration::from_nanos(u64::from(self.nanos));
        self.second
            .timestamp()?
            .checked_add(nanos)
            .map_err(|_| HeaderFault::OutOfRange("timestamp"))
    }

    /// The time since `earlier`, or nothing when that is not earlier.
    pub(super) fn after(self, earlier: UtcSecond) -> Duration {
        let seconds = |second: UtcSecond| SignedDuration::from_secs(i64::from(second.leap));
        let since = self.second.civil.duration_since(earlier.civil) + seconds(self.second)
            - seconds(earlier)
            + SignedDuration::new(0, self.nanos.cast_signed());
        Duration::try_from(since).unwrap_or_default()
    }

    pub(super) fn read(text: &str) -> Result<Self, HeaderFault> {
        const WHAT: &str = "utc-time";
        const ZULU: [char; 2] = ['Z', 'z'];
        let syntax = || HeaderFault::Syntax(WHAT);
        let (date, clock) = text
            .strip_suffix(ZULU)
            .and_then(|local| scan::halves(local, 'T').or_else(|| scan::halves(local, 't')))
            .ok_or_else(syntax)?;
        let (clock, nanos) = match scan::halves(clock, DECIMAL_POINT) {
            Some((clock, fraction)) => (clock, read_fraction(fraction).ok_or_else(syntax)?),
            None => (clock, 0),
        };
        if date.len() != DATE_DIGITS || clock.len() != CLOCK_DIGITS {
            return Err(syntax());
        }
        let date = scan::number(date, DATE_DIGITS).ok_or_else(syntax)?;
        let clock = scan::number(clock, CLOCK_DIGITS).ok_or_else(syntax)?;
        let second = utc_second(date, clock).ok_or(HeaderFault::OutOfRange(WHAT))?;
        Ok(Self { second, nanos })
    }
}

/// `date` is `YYYYMMDD` and `clock` is `hhmmss`, each read as one number.
fn utc_second(date: u64, clock: u64) -> Option<UtcSecond> {
    let first = |number: u64| i8::try_from(number / LEADING_FIELD_WEIGHT).ok();
    let middle =
        |number: u64| i8::try_from(number / MIDDLE_FIELD_WEIGHT % MIDDLE_FIELD_WEIGHT).ok();
    let last = |number: u64| i8::try_from(number % MIDDLE_FIELD_WEIGHT).ok();
    let second = last(clock)?;
    let is_leap = second.unsigned_abs() == LEAP_SECOND;
    let civil = DateTime::new(
        i16::try_from(date / LEADING_FIELD_WEIGHT).ok()?,
        middle(date)?,
        last(date)?,
        first(clock)?,
        middle(clock)?,
        if is_leap { LAST_SECOND } else { second },
        0,
    )
    .ok()?;
    let second = UtcSecond { civil, leap: false };
    if is_leap {
        second.leap_after()
    } else {
        Some(second)
    }
}

impl fmt::Display for UtcTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.second.civil.strftime("%Y%m%dT%H%M"))?;
        write!(f, "{:02}", self.second.second())?;
        write_fraction(f, self.nanos)?;
        f.write_str("Z")
    }
}
