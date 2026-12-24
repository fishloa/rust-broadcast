//! What a presentation offers and how it is played: `Media-Properties` (RFC 7826 §18.29),
//! `Media-Range` (§18.30), `Scale` (§18.46), `Seek-Style` (§18.47) and `Speed` (§18.50).

use core::fmt;

use super::range::{TimeRange, UtcTime};
use super::reader::{HeaderFault, Reader, header_value, open_token, quoted, set_once, write_list};
use super::value::{Decimal, ExtensionToken, writable};
use crate::rfc2326_lex::is_token;
use crate::rfc2326_lex::scan;
use crate::rfc2326_lex::{RANGE_SEP, VALUE_SEP};

const SPAN_SEP: char = ':';

/// The `Scale` header (RFC 7826 §18.46): the view rate, where 1 is normal and a negative value plays
/// backwards. Zero has no meaning and cannot be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Scale {
    reverse: bool,
    rate: Decimal,
}

impl Scale {
    /// Normal play.
    pub const NORMAL: Self = Self {
        reverse: false,
        rate: Decimal::ONE,
    };

    /// Forwards at `rate`.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] for zero.
    pub const fn forward(rate: Decimal) -> Result<Self, HeaderFault> {
        Self::new(false, rate)
    }

    /// Backwards at `rate`.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] for zero.
    pub const fn backward(rate: Decimal) -> Result<Self, HeaderFault> {
        Self::new(true, rate)
    }

    const fn new(reverse: bool, rate: Decimal) -> Result<Self, HeaderFault> {
        if rate.is_zero() {
            return Err(HeaderFault::OutOfRange("scale-value"));
        }
        Ok(Self { reverse, rate })
    }

    /// Whether the media plays backwards.
    #[must_use]
    pub const fn is_reverse(self) -> bool {
        self.reverse
    }

    /// The rate without its sign.
    #[must_use]
    pub const fn rate(self) -> Decimal {
        self.rate
    }

    fn read_value(text: &str) -> Result<Self, HeaderFault> {
        let (reverse, rate) = match scan::halves(text, RANGE_SEP) {
            Some(("", rate)) => (true, rate),
            _ => (false, text),
        };
        Self::new(reverse, Decimal::read(rate, "scale-value")?)
    }

    fn read(text: &str, _: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        Self::read_value(text)
    }
}

header_value!(Scale, Scale);

impl fmt::Display for Scale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.reverse {
            write!(f, "{RANGE_SEP}")?;
        }
        write!(f, "{}", self.rate)
    }
}

/// The `Speed` header (RFC 7826 §18.50): the delivery speeds asked for, or in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Speed {
    lower: Decimal,
    upper: Decimal,
}

impl Speed {
    /// From `lower` to `upper`, both included.
    ///
    /// # Errors
    /// [`HeaderFault::OutOfRange`] when `lower` is zero or above `upper`.
    pub fn new(lower: Decimal, upper: Decimal) -> Result<Self, HeaderFault> {
        if lower.is_zero() || lower > upper {
            return Err(HeaderFault::OutOfRange("speed"));
        }
        Ok(Self { lower, upper })
    }

    /// The lowest speed.
    #[must_use]
    pub const fn lower(self) -> Decimal {
        self.lower
    }

    /// The highest speed.
    #[must_use]
    pub const fn upper(self) -> Decimal {
        self.upper
    }

    fn read(text: &str, _: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        const WHAT: &str = "speed";
        let (lower, upper) = scan::halves(text, RANGE_SEP).ok_or(HeaderFault::Syntax(WHAT))?;
        Self::new(
            Decimal::read(lower.trim_end(), WHAT)?,
            Decimal::read(upper.trim_start(), WHAT)?,
        )
    }
}

header_value!(Speed, Speed);

impl fmt::Display for Speed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{RANGE_SEP}{}", self.lower, self.upper)
    }
}

/// The `Seek-Style` header (RFC 7826 §18.47): where delivery starts relative to the requested time.
/// A receiver ignores a policy it does not know.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SeekStyle {
    /// From the closest earlier random access point.
    Rap,
    /// As [`SeekStyle::Rap`] when that point is closer than the pause point, else no seek.
    CoRap,
    /// From the media unit just before the requested time.
    FirstPrior,
    /// From the media unit just after the requested time.
    Next,
    /// A policy RFC 7826 does not define.
    #[non_exhaustive]
    Extension(ExtensionToken),
}

impl SeekStyle {
    /// The RFC 7826 token, or `"extension"`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Rap => "RAP",
            Self::CoRap => "CoRAP",
            Self::FirstPrior => "First-Prior",
            Self::Next => "Next",
            Self::Extension(_) => "extension",
        }
    }

    fn read(text: &str, _: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        Self::from_token(text)
    }
}

open_token!(
    SeekStyle,
    "seek style",
    str::eq_ignore_ascii_case,
    [Rap, CoRap, FirstPrior, Next]
);

impl fmt::Display for SeekStyle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
header_value!(SeekStyle, SeekStyle);

/// The `Media-Range` header (RFC 7826 §18.30): the ranges the media has now, lowest first. It can
/// hold several formats, and several ranges of one format when the media has gaps.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MediaRange(Vec<TimeRange>);

impl MediaRange {
    /// The empty value, which asks for the ranges in GET_PARAMETER.
    #[must_use]
    pub const fn query() -> Self {
        Self(Vec::new())
    }

    /// The ranges, in order. None at all is the [`query`](Self::query).
    #[must_use]
    pub fn new(ranges: impl IntoIterator<Item = TimeRange>) -> Self {
        Self(ranges.into_iter().collect())
    }

    /// The ranges, in order.
    #[must_use]
    pub fn ranges(&self) -> &[TimeRange] {
        &self.0
    }

    /// Whether this is the empty query form.
    #[must_use]
    pub fn is_query(&self) -> bool {
        self.0.is_empty()
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        if text.is_empty() {
            return Ok(Self::query());
        }
        cx.list(text, |range, _| TimeRange::read_spec(range))
            .map(Self)
    }
}

header_value!(MediaRange, MediaRange);

impl fmt::Display for MediaRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_list(f, &self.0)
    }
}

const RANDOM_ACCESS: &str = "Random-Access";
const BEGINNING_ONLY: &str = "Beginning-Only";
const NO_SEEKING: &str = "No-Seeking";
const IMMUTABLE: &str = "Immutable";
const DYNAMIC: &str = "Dynamic";
const TIME_PROGRESSING: &str = "Time-Progressing";
const UNLIMITED: &str = "Unlimited";
const TIME_LIMITED: &str = "Time-Limited";
const TIME_DURATION: &str = "Time-Duration";
const SCALES: &str = "Scales";
const PROPERTY_NAMES: [&str; 10] = [
    RANDOM_ACCESS,
    BEGINNING_ONLY,
    NO_SEEKING,
    IMMUTABLE,
    DYNAMIC,
    TIME_PROGRESSING,
    UNLIMITED,
    TIME_LIMITED,
    TIME_DURATION,
    SCALES,
];

/// Where the media can be sought (RFC 7826 §4.7.1).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RandomAccess {
    /// To many points; the longest distance between two of them in seconds, when it is given.
    Anywhere(Option<Decimal>),
    /// Only to the beginning.
    BeginningOnly,
    /// Nowhere.
    NoSeeking,
}

impl RandomAccess {
    /// The RFC 7826 token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Anywhere(_) => RANDOM_ACCESS,
            Self::BeginningOnly => BEGINNING_ONLY,
            Self::NoSeeking => NO_SEEKING,
        }
    }
}

impl fmt::Display for RandomAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())?;
        match self {
            Self::Anywhere(Some(distance)) => write!(f, "{VALUE_SEP}{distance}"),
            _ => Ok(()),
        }
    }
}

/// How the content can change (RFC 7826 §4.7.3).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContentModification {
    /// Not during the session.
    Immutable,
    /// Through an external trigger, announced by an update.
    Dynamic,
    /// New content appears as time passes.
    TimeProgressing,
}

impl ContentModification {
    /// The RFC 7826 token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Immutable => IMMUTABLE,
            Self::Dynamic => DYNAMIC,
            Self::TimeProgressing => TIME_PROGRESSING,
        }
    }
}

broadcast_core::impl_spec_display!(ContentModification);

/// How long the content stays available (RFC 7826 §4.7.2).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Retention {
    /// For the whole session.
    Unlimited,
    /// Until this time at least.
    TimeLimited(UtcTime),
    /// Each media unit for this many seconds.
    TimeDuration(Decimal),
}

impl Retention {
    /// The RFC 7826 token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unlimited => UNLIMITED,
            Self::TimeLimited(_) => TIME_LIMITED,
            Self::TimeDuration(_) => TIME_DURATION,
        }
    }
}

impl fmt::Display for Retention {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())?;
        match self {
            Self::Unlimited => Ok(()),
            Self::TimeLimited(until) => write!(f, "{VALUE_SEP}{until}"),
            Self::TimeDuration(seconds) => write!(f, "{VALUE_SEP}{seconds}"),
        }
    }
}

/// One entry of the `Scales` property (RFC 7826 §18.29).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScaleSpan {
    /// One supported scale.
    Single(Scale),
    /// Every scale between the two, in steps of at most a tenth.
    Between(Scale, Scale),
}

impl ScaleSpan {
    /// A short label for the form.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Single(_) => "single",
            Self::Between(..) => "between",
        }
    }

    fn read(text: &str) -> Result<Self, HeaderFault> {
        match scan::halves(text, SPAN_SEP) {
            Some((start, stop)) => Ok(Self::Between(
                Scale::read_value(start.trim_end())?,
                Scale::read_value(stop.trim_start())?,
            )),
            None => Scale::read_value(text).map(Self::Single),
        }
    }
}

impl fmt::Display for ScaleSpan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Single(scale) => write!(f, "{scale}"),
            Self::Between(start, stop) => write!(f, "{start}{SPAN_SEP}{stop}"),
        }
    }
}

/// A property RFC 7826 does not define (`media-prop-ext`). A receiver ignores one it does not know.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PropertyExtension {
    identifier: String,
    value: Option<String>,
}

impl PropertyExtension {
    /// `name`, with its value if it has one: any text without control characters.
    ///
    /// # Errors
    /// [`HeaderFault::Conflict`] when RFC 7826 defines `name`, [`HeaderFault::Syntax`] when it is
    /// not a token or the value holds a control character.
    pub fn new(name: impl Into<String>, value: Option<String>) -> Result<Self, HeaderFault> {
        let identifier = name.into();
        if !is_token(&identifier) {
            return Err(HeaderFault::Syntax("media-prop-ext"));
        }
        if PROPERTY_NAMES
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&identifier))
        {
            return Err(HeaderFault::Conflict("media-prop-ext"));
        }
        let value = value
            .map(|value| writable(value, "media-prop-ext"))
            .transpose()?;
        Ok(Self { identifier, value })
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

    fn read(name: &str, value: Option<&str>) -> Result<Self, HeaderFault> {
        let value = match value {
            Some(bare) if scan::is_rtsp_unreserved_text(bare) => Some(bare.to_owned()),
            Some(text) => Some(quoted(text, "media-prop-ext")?),
            None => None,
        };
        Self::new(name, value)
    }
}

impl fmt::Display for PropertyExtension {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.identifier)?;
        match &self.value {
            None => Ok(()),
            Some(bare) if scan::is_rtsp_unreserved_text(bare) => write!(f, "{VALUE_SEP}{bare}"),
            Some(value) => write!(f, "{VALUE_SEP}{}", scan::quote(value)),
        }
    }
}

/// One property of [`MediaProperties`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MediaProperty {
    /// The random access group.
    RandomAccess(RandomAccess),
    /// The content modification group.
    Content(ContentModification),
    /// The retention group.
    Retention(Retention),
    /// The supported scales, at least one.
    Scales(Vec<ScaleSpan>),
    /// A property RFC 7826 does not define.
    Extension(PropertyExtension),
}

impl MediaProperty {
    /// The group the property belongs to.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::RandomAccess(_) => "random access",
            Self::Content(_) => "content modification",
            Self::Retention(_) => "retention",
            Self::Scales(_) => SCALES,
            Self::Extension(_) => "extension",
        }
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let (name, value) =
            scan::name_value(text).ok_or(HeaderFault::Syntax("media-prop-value"))?;
        let Some(known) = PROPERTY_NAMES
            .into_iter()
            .find(|known| known.eq_ignore_ascii_case(name))
        else {
            return PropertyExtension::read(name, value).map(Self::Extension);
        };
        let flag = |property| match value {
            None => Ok(property),
            Some(_) => Err(HeaderFault::Syntax(known)),
        };
        let needed = || value.ok_or(HeaderFault::Syntax(known));
        match known {
            RANDOM_ACCESS => value
                .map(|distance| Decimal::read(distance, known))
                .transpose()
                .map(|distance| Self::RandomAccess(RandomAccess::Anywhere(distance))),
            BEGINNING_ONLY => flag(Self::RandomAccess(RandomAccess::BeginningOnly)),
            NO_SEEKING => flag(Self::RandomAccess(RandomAccess::NoSeeking)),
            IMMUTABLE => flag(Self::Content(ContentModification::Immutable)),
            DYNAMIC => flag(Self::Content(ContentModification::Dynamic)),
            TIME_PROGRESSING => flag(Self::Content(ContentModification::TimeProgressing)),
            UNLIMITED => flag(Self::Retention(Retention::Unlimited)),
            TIME_LIMITED => {
                UtcTime::read(needed()?).map(|until| Self::Retention(Retention::TimeLimited(until)))
            }
            TIME_DURATION => Decimal::read(needed()?, known)
                .map(|seconds| Self::Retention(Retention::TimeDuration(seconds))),
            _ => cx
                .list(&quoted(needed()?, SCALES)?, |span, _| ScaleSpan::read(span))
                .map(Self::Scales),
        }
    }
}

impl fmt::Display for MediaProperty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RandomAccess(property) => write!(f, "{property}"),
            Self::Content(property) => write!(f, "{property}"),
            Self::Retention(property) => write!(f, "{property}"),
            Self::Scales(spans) => {
                write!(f, "{SCALES}{VALUE_SEP}\"")?;
                write_list(f, spans)?;
                f.write_str("\"")
            }
            Self::Extension(property) => write!(f, "{property}"),
        }
    }
}

/// The `Media-Properties` header (RFC 7826 §18.29): at most one property per group, and any number
/// of extensions. No property at all is the query form of GET_PARAMETER.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MediaProperties {
    random_access: Option<RandomAccess>,
    content: Option<ContentModification>,
    retention: Option<Retention>,
    scales: Vec<ScaleSpan>,
    extensions: Vec<PropertyExtension>,
}

impl MediaProperties {
    /// The empty value, which asks for the properties in GET_PARAMETER.
    #[must_use]
    pub const fn query() -> Self {
        Self {
            random_access: None,
            content: None,
            retention: None,
            scales: Vec::new(),
            extensions: Vec::new(),
        }
    }

    /// The three properties that describe any media (RFC 7826 §4.7.5).
    #[must_use]
    pub const fn new(
        random_access: RandomAccess,
        content: ContentModification,
        retention: Retention,
    ) -> Self {
        let mut properties = Self::query();
        properties.random_access = Some(random_access);
        properties.content = Some(content);
        properties.retention = Some(retention);
        properties
    }

    /// The same properties and one more.
    ///
    /// # Errors
    /// [`HeaderFault::Duplicate`] when the group already has a value, [`HeaderFault::Empty`] for
    /// [`MediaProperty::Scales`] with no scale.
    pub fn with(mut self, property: MediaProperty) -> Result<Self, HeaderFault> {
        self.add(property)?;
        Ok(self)
    }

    fn add(&mut self, property: MediaProperty) -> Result<(), HeaderFault> {
        let group = property.name();
        match property {
            MediaProperty::RandomAccess(value) => set_once(&mut self.random_access, value, group),
            MediaProperty::Content(value) => set_once(&mut self.content, value, group),
            MediaProperty::Retention(value) => set_once(&mut self.retention, value, group),
            MediaProperty::Scales(spans) if spans.is_empty() => Err(HeaderFault::Empty),
            MediaProperty::Scales(_) if !self.scales.is_empty() => {
                Err(HeaderFault::Duplicate(group))
            }
            MediaProperty::Scales(spans) => {
                self.scales = spans;
                Ok(())
            }
            MediaProperty::Extension(extension) => {
                self.extensions.push(extension);
                Ok(())
            }
        }
    }

    /// Where the media can be sought.
    #[must_use]
    pub const fn random_access(&self) -> Option<RandomAccess> {
        self.random_access
    }

    /// How the content can change.
    #[must_use]
    pub const fn content(&self) -> Option<ContentModification> {
        self.content
    }

    /// How long the content stays.
    #[must_use]
    pub const fn retention(&self) -> Option<Retention> {
        self.retention
    }

    /// The supported scales; empty when the header does not say.
    #[must_use]
    pub fn scales(&self) -> &[ScaleSpan] {
        &self.scales
    }

    /// The properties RFC 7826 does not define.
    #[must_use]
    pub fn extensions(&self) -> &[PropertyExtension] {
        &self.extensions
    }

    /// Whether this is the empty query form.
    #[must_use]
    pub fn is_query(&self) -> bool {
        self.random_access.is_none()
            && self.content.is_none()
            && self.retention.is_none()
            && self.scales.is_empty()
            && self.extensions.is_empty()
    }

    /// Whether §18.30 makes `Media-Range` mandatory in every PLAY and PAUSE response for this
    /// media, as it is in every SETUP response.
    #[must_use]
    pub fn is_time_progressing(&self) -> bool {
        self.content == Some(ContentModification::TimeProgressing)
    }

    fn read(text: &str, cx: &mut Reader<'_>) -> Result<Self, HeaderFault> {
        let mut properties = Self::query();
        if text.is_empty() {
            return Ok(properties);
        }
        cx.list(text, |property, cx| {
            properties.add(MediaProperty::read(property, cx)?)
        })?;
        Ok(properties)
    }
}

header_value!(MediaProperties, MediaProperties);

impl fmt::Display for MediaProperties {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let known = [
            self.random_access.map(MediaProperty::RandomAccess),
            self.content.map(MediaProperty::Content),
            self.retention.map(MediaProperty::Retention),
            (!self.scales.is_empty()).then(|| MediaProperty::Scales(self.scales.clone())),
        ];
        let extensions = self
            .extensions
            .iter()
            .cloned()
            .map(MediaProperty::Extension);
        write_list(f, known.into_iter().flatten().chain(extensions))
    }
}
