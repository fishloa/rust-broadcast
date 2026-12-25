//! The checked values the headers are made of (RFC 7826 §20).

use core::fmt;
use core::time::Duration;

use url::Url;

use super::reader::{HeaderFault, Reader, header_value, quoted};
use crate::lex::VALUE_SEP;
use crate::lex::scan;
use crate::lex::{has_ctl, is_token};

const DECIMAL_RADIX: u32 = 10;
/// Fraction digits of `POS-FLOAT`, `npt-sec` and `utc-clock` (§20.1, §20.2.1).
const FRACTION_DIGITS: usize = 9;
const DECIMAL_POINT: char = '.';
/// Integer digits of `POS-FLOAT` (§20.1).
const DECIMAL_INTEGER_DIGITS: usize = 12;
/// The largest number of [`DECIMAL_INTEGER_DIGITS`] digits (§20.1).
const DECIMAL_MAX_UNITS: u64 = 999_999_999_999;
const NANOS_PER_UNIT: u32 = 1_000_000_000;
/// Digits of `cseq-nr` (§20.2.3).
const CSEQ_DIGITS: usize = 9;
/// The largest `cseq-nr` (§20.2.3).
const CSEQ_MAX: u32 = 999_999_999;
/// Digits of `startup-id` (§20.2.3).
const PIPELINE_ID_DIGITS: usize = 8;
/// The largest `startup-id` (§20.2.3).
const PIPELINE_ID_MAX: u32 = 99_999_999;
/// Digits of `delta-seconds` (§20.2.3), of `npt-sec` and of `npt-hh` (§20.2.1).
pub(super) const LONG_DIGITS: usize = 19;
/// The largest number of [`LONG_DIGITS`] digits (§20.2.1, §20.2.3).
pub(super) const LONG_MAX: u64 = 9_999_999_999_999_999_999;

/// `1*max_digits DIGIT ["." 1*9DIGIT]` as units and billionths.
pub(super) fn read_decimal(text: &str, max_digits: usize) -> Option<(u64, u32)> {
    match scan::halves(text, DECIMAL_POINT) {
        Some((units, fraction)) => {
            Some((scan::number(units, max_digits)?, read_fraction(fraction)?))
        }
        None => Some((scan::number(text, max_digits)?, 0)),
    }
}

/// `1*9DIGIT` after a decimal point, as billionths.
pub(super) fn read_fraction(text: &str) -> Option<u32> {
    let digits = u32::try_from(scan::number(text, FRACTION_DIGITS)?).ok()?;
    let missing = u32::try_from(FRACTION_DIGITS.checked_sub(text.len())?).ok()?;
    digits.checked_mul(DECIMAL_RADIX.checked_pow(missing)?)
}

/// `.` and the billionths without trailing zeros, or nothing when they are zero.
pub(super) fn write_fraction(f: &mut fmt::Formatter<'_>, nanos: u32) -> fmt::Result {
    if nanos == 0 {
        return Ok(());
    }
    let digits = format!("{nanos:0FRACTION_DIGITS$}");
    write!(f, "{DECIMAL_POINT}{}", digits.trim_end_matches('0'))
}

/// Text that can be written inside a quoted-string: no control character, HT included, since a
/// receiver may turn that into SP (§20.1).
pub(super) fn writable(text: String, what: &'static str) -> Result<String, HeaderFault> {
    if has_ctl(&text) {
        return Err(HeaderFault::Syntax(what));
    }
    Ok(text)
}

/// A non-negative decimal number, exact: the `POS-FLOAT` of RFC 7826 §20.1, at most twelve digits
/// before the point and nine after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Decimal {
    units: u64,
    nanos: u32,
}

impl Decimal {
    /// Zero.
    pub const ZERO: Self = Self { units: 0, nanos: 0 };
    /// One.
    pub const ONE: Self = Self { units: 1, nanos: 0 };

    /// `units + nanos / 1_000_000_000`.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] above twelve integer digits or nine fraction digits.
    pub const fn new(units: u64, nanos: u32) -> Result<Self, HeaderFault> {
        if units > DECIMAL_MAX_UNITS || nanos >= NANOS_PER_UNIT {
            return Err(HeaderFault::OutOfRange("decimal number"));
        }
        Ok(Self { units, nanos })
    }

    /// The part before the decimal point.
    #[must_use]
    pub const fn units(self) -> u64 {
        self.units
    }

    /// The part after the decimal point, in billionths.
    #[must_use]
    pub const fn nanos(self) -> u32 {
        self.nanos
    }

    /// Whether the number is zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.units == 0 && self.nanos == 0
    }

    /// The number as a count of seconds.
    #[must_use]
    pub const fn as_seconds(self) -> Duration {
        Duration::new(self.units, self.nanos)
    }

    pub(super) fn read(text: &str, what: &'static str) -> Result<Self, HeaderFault> {
        let (units, nanos) =
            read_decimal(text, DECIMAL_INTEGER_DIGITS).ok_or(HeaderFault::Syntax(what))?;
        Self::new(units, nanos)
    }
}

impl TryFrom<Duration> for Decimal {
    type Error = HeaderFault;

    /// The duration in seconds.
    fn try_from(seconds: Duration) -> Result<Self, HeaderFault> {
        Self::new(seconds.as_secs(), seconds.subsec_nanos())
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.units)?;
        write_fraction(f, self.nanos)
    }
}

/// A count of whole seconds, at most 19 digits: the `delta-seconds` of RFC 7826 §20.2.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeltaSeconds(u64);

impl DeltaSeconds {
    /// `seconds` whole seconds.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] above 19 digits.
    pub const fn new(seconds: u64) -> Result<Self, HeaderFault> {
        if seconds > LONG_MAX {
            return Err(HeaderFault::OutOfRange("delta-seconds"));
        }
        Ok(Self(seconds))
    }

    /// The number of seconds.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The span.
    #[must_use]
    pub const fn as_duration(self) -> Duration {
        Duration::from_secs(self.0)
    }

    pub(super) fn read(text: &str, what: &'static str) -> Result<Self, HeaderFault> {
        scan::number(text, LONG_DIGITS)
            .map(Self)
            .ok_or(HeaderFault::Syntax(what))
    }
}

impl fmt::Display for DeltaSeconds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The `CSeq` header (RFC 7826 §18.20): the number that pairs a response with its request, at most
/// nine digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CSeq(u32);

impl CSeq {
    /// Where §18.20 recommends a connection to start.
    pub(super) const FIRST: Self = Self(0);

    pub(super) fn next(self) -> Option<Self> {
        Self::new(self.0.checked_add(1)?).ok()
    }

    /// Sequence number `number`.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] above nine digits.
    pub const fn new(number: u32) -> Result<Self, HeaderFault> {
        if number > CSEQ_MAX {
            return Err(HeaderFault::OutOfRange("cseq-nr"));
        }
        Ok(Self(number))
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    pub(super) fn from_digits(text: &str) -> Result<Self, HeaderFault> {
        scan::number(text, CSEQ_DIGITS)
            .and_then(|number| u32::try_from(number).ok())
            .map(Self)
            .ok_or(HeaderFault::Syntax("cseq-nr"))
    }

    fn read(text: &str, _: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        Self::from_digits(text)
    }
}

header_value!(CSeq, CSeq);

impl fmt::Display for CSeq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The `Pipelined-Requests` header (RFC 7826 §18.33): names a session that has no id yet, unique
/// within one connection, at most eight digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PipelineId(u32);

impl PipelineId {
    pub(super) const FIRST: Self = Self(1);

    pub(super) fn next(self) -> Option<Self> {
        Self::new(self.0.checked_add(1)?).ok()
    }

    /// Identifier `id`.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] above eight digits.
    pub const fn new(id: u32) -> Result<Self, HeaderFault> {
        if id > PIPELINE_ID_MAX {
            return Err(HeaderFault::OutOfRange("startup-id"));
        }
        Ok(Self(id))
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    fn read(text: &str, _: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        scan::number(text, PIPELINE_ID_DIGITS)
            .and_then(|number| u32::try_from(number).ok())
            .map(Self)
            .ok_or(HeaderFault::Syntax("startup-id"))
    }
}

header_value!(PipelineId, PipelinedRequests);

impl fmt::Display for PipelineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A token RFC 7826 leaves open and does not define. Only the `TryFrom<&str>` of the enum that
/// holds it builds one, so it never spells a value the enum has a name for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExtensionToken(String);

impl ExtensionToken {
    pub(super) fn new(text: &str, what: &'static str) -> Result<Self, HeaderFault> {
        if !is_token(text) {
            return Err(HeaderFault::Syntax(what));
        }
        Ok(Self(text.to_owned()))
    }

    /// The token as written on the wire.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A parameter RFC 7826 leaves open: the `generic-param` of §20.1, `name[=value]`. `Debug` prints only
/// the length of the value: nobody knows what it is, and in a `Transport` it can be a key.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Parameter {
    identifier: String,
    value: Option<String>,
}

impl fmt::Debug for Parameter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parameter")
            .field("identifier", &self.identifier)
            .field("value_bytes", &unprinted(self.value.as_deref()))
            .finish()
    }
}

impl Parameter {
    /// A parameter without a value.
    ///
    /// # Errors
    /// [`HeaderFault::Syntax`] when `name` is not a token.
    pub fn flag(name: impl Into<String>) -> Result<Self, HeaderFault> {
        let identifier = name.into();
        if !is_token(&identifier) {
            return Err(HeaderFault::Syntax("generic-param"));
        }
        Ok(Self {
            identifier,
            value: None,
        })
    }

    /// `name=value`. The value is any text without control characters, and is quoted on the wire
    /// when it needs to be.
    ///
    /// # Errors
    /// [`HeaderFault::Syntax`] when `name` is not a token or `value` holds a control character.
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Result<Self, HeaderFault> {
        let value = writable(value.into(), "gen-value")?;
        Ok(Self {
            value: Some(value),
            ..Self::flag(name)?
        })
    }

    /// The name.
    #[must_use]
    pub fn identifier(&self) -> &str {
        &self.identifier
    }

    /// The value, unquoted.
    #[must_use]
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    /// This parameter, unless the header already gives `reserved` names a meaning.
    pub(super) fn unless_named(self, reserved: &[&str]) -> Result<Self, HeaderFault> {
        if reserved
            .iter()
            .any(|r| r.eq_ignore_ascii_case(&self.identifier))
        {
            return Err(HeaderFault::Conflict("generic-param"));
        }
        Ok(self)
    }

    pub(super) fn read(name: &str, value: Option<&str>) -> Result<Self, HeaderFault> {
        const WHAT: &str = "generic-param";
        match value {
            None => Self::flag(name),
            Some(bare) if is_token(bare) || super::Host::try_from(bare).is_ok() => {
                Self::new(name, bare)
            }
            Some(text) => Self::new(name, quoted(text, WHAT)?),
        }
    }
}

impl fmt::Display for Parameter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.identifier)?;
        match &self.value {
            None => Ok(()),
            Some(value) if is_token(value) => write!(f, "{VALUE_SEP}{value}"),
            Some(value) => write!(f, "{VALUE_SEP}{}", scan::quote(value)),
        }
    }
}

const REDACTED: &str = "redacted";

/// `uri` as it may be printed: user information holds a password and a query may hold the signature of a
/// signed URL.
fn veiled(uri: &Url) -> String {
    let mut shown = uri.clone();
    if shown.query().is_some() {
        shown.set_query(Some(REDACTED));
    }
    let has_userinfo = !shown.username().is_empty() || shown.password().is_some();
    let is_hidden =
        !has_userinfo || shown.set_password(None).is_ok() && shown.set_username(REDACTED).is_ok();
    if is_hidden {
        return shown.into();
    }
    REDACTED.to_owned()
}

/// A URI whose `Debug` hides the query and the user information.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Veiled(pub(super) Url);

impl core::ops::Deref for Veiled {
    type Target = Url;

    fn deref(&self) -> &Url {
        &self.0
    }
}

impl fmt::Debug for Veiled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        veiled(&self.0).fmt(f)
    }
}

/// `reference`, which may be a relative one, as it may be printed.
pub(super) fn veiled_reference(reference: &str) -> String {
    const USERINFO_END: char = '@';
    const QUERY: char = '?';
    if let Ok(uri) = Url::parse(reference) {
        return veiled(&uri);
    }
    match scan::halves(reference, QUERY) {
        _ if reference.contains(USERINFO_END) => REDACTED.to_owned(),
        Some((path, _)) => format!("{path}{QUERY}{REDACTED}"),
        None => reference.to_owned(),
    }
}

/// How long a text is that may hold a secret: all that `Debug` prints of it.
pub(super) fn unprinted(text: Option<&str>) -> Option<usize> {
    text.map(str::len)
}

/// The bytes of a message body, which may hold a secret: `Debug` prints only how many there are.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Unprinted(pub(super) Vec<u8>);

impl fmt::Debug for Unprinted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} bytes", self.0.len())
    }
}
