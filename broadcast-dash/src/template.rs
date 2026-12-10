//! `SegmentTemplate` identifier scanning and substitution (ISO/IEC 23009-1
//! 5.3.9.4.4, Table 23).
//!
//! The scan is strict: a `$` that does not enclose a known identifier makes
//! the whole template invalid, which the spec resolves by dropping the
//! containing Representation (5.3.9.4.4 step 2). Format tags are `%0<width>d`
//! only. Substitution reads the same scanned parts the validator builds, so a
//! width is clamped once (to [`MAX_FORMAT_WIDTH`]) and `$$` is read once.

use broadcast_core::impl_spec_display;

const IDENT_RESERVED: &str = "RepresentationID";
const IDENT_NUMBER: &str = "Number";
const IDENT_TIME: &str = "Time";
const IDENT_BANDWIDTH: &str = "Bandwidth";
const IDENT_SUB_NUMBER: &str = "SubNumber";
const TAG_PADDING_FLAG: char = '0';
const TAG_CONVERSION: char = 'd';
const DELIMITER: char = '$';
const TAG_START: char = '%';

/// Solutions after which a template match is ambiguous and abandoned.
const AMBIGUOUS_SOLUTIONS: usize = 2;

/// Which identifiers a template contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct TemplateUse {
    /// `$RepresentationID$`.
    pub representation_id: bool,
    /// `$Number$`.
    pub number: bool,
    /// `$Time$`.
    pub time: bool,
    /// `$Bandwidth$`.
    pub bandwidth: bool,
    /// `$SubNumber$` (segment sequences, 5.3.9.7.2).
    pub sub_number: bool,
}

/// Why a template is invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TemplateFault {
    /// A `$` with no closing `$`.
    UnterminatedIdentifier,
    /// `$name$` where `name` is not in Table 23.
    UnknownIdentifier,
    /// A format tag on `$RepresentationID$`, which takes none.
    FormatOnRepresentationId,
    /// A format tag that is not `%0<width>d`.
    BadFormatTag,
    /// A width above the supported maximum.
    WidthTooLarge,
    /// `$Number$` and `$Time$` in one template.
    NumberAndTime,
    /// A media template with neither `$Number$` nor `$Time$`.
    MissingNumberOrTime,
    /// An `@initialization` template containing `$Number$` or `$Time$`.
    DynamicIdentifierInInitialization,
}

/// Cap on the `%0Nd` zero-padding width in a `$Number$`, `$Time$` or
/// `$Bandwidth$` substitution. A `u64` in decimal has at most 20 digits, so a
/// wider padding is meaningless and a hostile `$Number%9999999999d$` would
/// allocate or loop unboundedly.
pub const MAX_FORMAT_WIDTH: usize = 20;

/// Why [`substitute`] could not render a URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TemplateError {
    /// The template is invalid; the Representation is dropped.
    Invalid(TemplateFault),
    /// The template contains `$Number$` but no number was supplied.
    MissingNumber,
    /// The template contains `$Time$` but no time was supplied.
    MissingTime,
    /// The template contains `$SubNumber$` but no sub-number was supplied.
    MissingSubNumber,
}

impl TemplateError {
    /// The [`TemplateFault`] behind [`TemplateError::Invalid`]; a missing value
    /// is reported as [`TemplateFault::MissingNumberOrTime`], which is where
    /// 5.3.9.4.4 leaves a template the caller cannot render.
    #[must_use]
    pub fn fault(self) -> TemplateFault {
        match self {
            Self::Invalid(f) => f,
            Self::MissingNumber | Self::MissingTime | Self::MissingSubNumber => {
                TemplateFault::MissingNumberOrTime
            }
        }
    }

    /// Stable snake_case label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid",
            Self::MissingNumber => "missing_number",
            Self::MissingTime => "missing_time",
            Self::MissingSubNumber => "missing_sub_number",
        }
    }
}
impl_spec_display!(TemplateError);

impl TemplateFault {
    /// Stable snake_case label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::UnterminatedIdentifier => "unterminated_identifier",
            Self::UnknownIdentifier => "unknown_identifier",
            Self::FormatOnRepresentationId => "format_on_representation_id",
            Self::BadFormatTag => "bad_format_tag",
            Self::WidthTooLarge => "width_too_large",
            Self::NumberAndTime => "number_and_time",
            Self::MissingNumberOrTime => "missing_number_or_time",
            Self::DynamicIdentifierInInitialization => "dynamic_identifier_in_initialization",
        }
    }
}
impl_spec_display!(TemplateFault);

fn check_tag(tag: &str) -> Result<(), TemplateFault> {
    let inner = tag
        .strip_suffix(TAG_CONVERSION)
        .ok_or(TemplateFault::BadFormatTag)?;
    let digits = inner
        .strip_prefix(TAG_PADDING_FLAG)
        .ok_or(TemplateFault::BadFormatTag)?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TemplateFault::BadFormatTag);
    }
    if !digits.is_empty() {
        let width: usize = digits.parse().map_err(|_| TemplateFault::WidthTooLarge)?;
        if width > MAX_FORMAT_WIDTH {
            return Err(TemplateFault::WidthTooLarge);
        }
    }
    Ok(())
}

/// Scan `template` and report the identifiers it uses.
///
/// # Errors
/// [`TemplateFault`] for anything 5.3.9.4.4 leaves undefined.
pub fn scan(template: &str) -> Result<TemplateUse, TemplateFault> {
    let mut used = TemplateUse::default();
    let mut rest = template;
    while let Some(at) = rest.find(DELIMITER) {
        let tail = &rest[at + 1..];
        if let Some(after) = tail.strip_prefix(DELIMITER) {
            rest = after;
            continue;
        }
        let end = tail
            .find(DELIMITER)
            .ok_or(TemplateFault::UnterminatedIdentifier)?;
        let ident = &tail[..end];
        let (name, tag) = match ident.split_once(TAG_START) {
            Some((n, t)) => (n, Some(format!("{TAG_START}{t}"))),
            None => (ident, None),
        };
        match name {
            IDENT_RESERVED => {
                if tag.is_some() {
                    return Err(TemplateFault::FormatOnRepresentationId);
                }
                used.representation_id = true;
            }
            IDENT_NUMBER | IDENT_TIME | IDENT_BANDWIDTH | IDENT_SUB_NUMBER => {
                if let Some(t) = &tag {
                    check_tag(&t[TAG_START.len_utf8()..])?;
                }
                match name {
                    IDENT_NUMBER => used.number = true,
                    IDENT_TIME => used.time = true,
                    IDENT_BANDWIDTH => used.bandwidth = true,
                    _ => used.sub_number = true,
                }
            }
            _ => return Err(TemplateFault::UnknownIdentifier),
        }
        rest = &tail[end + 1..];
    }
    Ok(used)
}

/// Validate a media/index template: exactly one of `$Number$`/`$Time$`.
///
/// # Errors
/// [`TemplateFault`].
pub fn scan_media(template: &str) -> Result<TemplateUse, TemplateFault> {
    let used = scan(template)?;
    if used.number && used.time {
        return Err(TemplateFault::NumberAndTime);
    }
    if !used.number && !used.time {
        return Err(TemplateFault::MissingNumberOrTime);
    }
    if used.sub_number && !(used.number || used.time) {
        return Err(TemplateFault::MissingNumberOrTime);
    }
    Ok(used)
}

/// Validate an initialization template: neither `$Number$` nor `$Time$`.
///
/// # Errors
/// [`TemplateFault`].
pub fn scan_initialization(template: &str) -> Result<TemplateUse, TemplateFault> {
    let used = scan(template)?;
    if used.number || used.time {
        return Err(TemplateFault::DynamicIdentifierInInitialization);
    }
    Ok(used)
}

/// Substitute the identifiers of an already scanned template.
///
/// # Errors
/// [`TemplateError::Invalid`] when the template is not a valid 5.3.9.4.4
/// template, [`TemplateError::MissingNumber`] / [`TemplateError::MissingTime`]
/// when the template names a value the caller did not supply. A missing value
/// is never dropped silently: the URL would point at the wrong segment.
pub fn substitute(
    template: &str,
    representation_id: &str,
    number: Option<u64>,
    time: Option<u64>,
    bandwidth: u64,
) -> Result<String, TemplateError> {
    substitute_sequence(template, representation_id, number, time, None, bandwidth)
}

/// Substitute a template of a Segment Sequence (5.3.9.7.2), adding
/// `$SubNumber$` alongside the `$Number$` or `$Time$` of the Sequence.
///
/// # Errors
/// [`TemplateError`] as for [`substitute`], including
/// [`TemplateError::MissingSubNumber`] when the template names a partial
/// segment but the caller supplied no sub-number.
pub fn substitute_sequence(
    template: &str,
    representation_id: &str,
    number: Option<u64>,
    time: Option<u64>,
    sub_number: Option<u64>,
    bandwidth: u64,
) -> Result<String, TemplateError> {
    let parts = parts(template).map_err(TemplateError::Invalid)?;
    let mut out = String::with_capacity(template.len());
    for part in &parts {
        match part {
            Part::Literal(text) => out.push_str(text),
            Part::Escape => out.push(DELIMITER),
            Part::RepresentationId => out.push_str(representation_id),
            Part::Number(width) => {
                let value = number.ok_or(TemplateError::MissingNumber)?;
                out.push_str(&pad(value, *width));
            }
            Part::Time(width) => {
                let value = time.ok_or(TemplateError::MissingTime)?;
                out.push_str(&pad(value, *width));
            }
            Part::Bandwidth(width) => out.push_str(&pad(bandwidth, *width)),
            Part::SubNumber(width) => {
                let value = sub_number.ok_or(TemplateError::MissingSubNumber)?;
                out.push_str(&pad(value, *width));
            }
        }
    }
    Ok(out)
}

/// `value` in decimal, zero-padded to `width` (never truncated, never wider
/// than [`MAX_FORMAT_WIDTH`]).
fn pad(value: u64, width: Option<usize>) -> String {
    let digits = value.to_string();
    let width = width.unwrap_or(1).min(MAX_FORMAT_WIDTH);
    if width <= digits.len() {
        return digits;
    }
    let mut out = String::with_capacity(width);
    out.extend(core::iter::repeat_n('0', width - digits.len()));
    out.push_str(&digits);
    out
}

/// A template split into literals and Table 23 identifiers, with each
/// identifier's format width.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part<'a> {
    Literal(&'a str),
    Escape,
    RepresentationId,
    Number(Option<usize>),
    Time(Option<usize>),
    Bandwidth(Option<usize>),
    SubNumber(Option<usize>),
}

fn number_width(ident: &str) -> Option<usize> {
    let (_, digits) = ident.split_once(TAG_START)?;
    let digits = digits.strip_suffix(TAG_CONVERSION).unwrap_or(digits);
    digits.parse().ok().map(|w: usize| w.min(MAX_FORMAT_WIDTH))
}

fn parts(template: &str) -> Result<Vec<Part<'_>>, TemplateFault> {
    scan(template)?;
    let mut out: Vec<Part<'_>> = Vec::new();
    let mut rest = template;
    while let Some(at) = rest.find(DELIMITER) {
        if at > 0 {
            out.push(Part::Literal(&rest[..at]));
        }
        let tail = &rest[at + 1..];
        if let Some(after) = tail.strip_prefix(DELIMITER) {
            out.push(Part::Escape);
            rest = after;
            continue;
        }
        let end = tail
            .find(DELIMITER)
            .ok_or(TemplateFault::UnterminatedIdentifier)?;
        let ident = &tail[..end];
        let name = match ident.split_once(TAG_START) {
            Some((n, _)) => n,
            None => ident,
        };
        out.push(match name {
            IDENT_RESERVED => Part::RepresentationId,
            IDENT_NUMBER => Part::Number(number_width(ident)),
            IDENT_TIME => Part::Time(number_width(ident)),
            IDENT_BANDWIDTH => Part::Bandwidth(number_width(ident)),
            IDENT_SUB_NUMBER => Part::SubNumber(number_width(ident)),
            _ => return Err(TemplateFault::UnknownIdentifier),
        });
        rest = &tail[end + 1..];
    }
    if !rest.is_empty() {
        out.push(Part::Literal(rest));
    }
    Ok(out)
}

/// The identifiers a URL was matched against a template: the exact inverse of
/// [`substitute`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct TemplateMatch {
    /// The matched `$RepresentationID$` value (empty if the template carried
    /// none).
    pub representation_id: String,
    /// The matched `$Number$` value, if present.
    pub number: Option<u64>,
    /// The matched `$Time$` value, if present.
    pub time: Option<u64>,
    /// The matched `$Bandwidth$` value, if present.
    pub bandwidth: Option<u64>,
}

/// Recover the identifiers that [`substitute`] would have rendered as `url`.
///
/// `known_representation_ids` supplies the values `$RepresentationID$` may
/// take; they are tried longest-first and the whole `url` must match. Returns
/// `None` when the template is invalid (any [`TemplateFault`]), when a
/// `$SubNumber$` makes the reading undefined, or when the reading is not
/// unique.
#[must_use]
pub fn match_url(
    template: &str,
    url: &str,
    known_representation_ids: &[&str],
) -> Option<TemplateMatch> {
    let parts = parts(template).ok()?;
    if parts.iter().any(|p| matches!(p, Part::SubNumber(_))) {
        return None;
    }
    let mut ids: Vec<&str> = known_representation_ids.to_vec();
    ids.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    ids.dedup();
    let mut solutions: Vec<TemplateMatch> = Vec::new();
    let search = Search {
        parts: &parts,
        ids: &ids,
        url,
    };
    walk(&search, 0, 0, Reading::default(), &mut solutions);
    if solutions.len() == 1 {
        solutions.pop()
    } else {
        None
    }
}

#[derive(Debug, Clone, Default)]
struct Reading {
    matched: TemplateMatch,
    id: bool,
    number: bool,
    time: bool,
    bandwidth: bool,
}

#[derive(Clone, Copy)]
struct Search<'s, 'p> {
    parts: &'s [Part<'p>],
    ids: &'s [&'s str],
    url: &'s str,
}

fn walk(
    s: &Search<'_, '_>,
    pi: usize,
    pos: usize,
    current: Reading,
    solutions: &mut Vec<TemplateMatch>,
) {
    let Search {
        parts, ids, url, ..
    } = *s;
    if solutions.len() >= AMBIGUOUS_SOLUTIONS {
        return;
    }
    let Some(part) = parts.get(pi) else {
        if pos == url.len() {
            solutions.push(current.matched);
        }
        return;
    };
    let rest = &url[pos..];
    match part {
        Part::Literal(lit) => {
            if let Some(after) = rest.strip_prefix(*lit) {
                let at = url.len() - after.len();
                walk(s, pi + 1, at, current, solutions);
            }
        }
        Part::Escape => {
            if let Some(after) = rest.strip_prefix(DELIMITER) {
                let at = url.len() - after.len();
                walk(s, pi + 1, at, current, solutions);
            }
        }
        Part::RepresentationId => {
            for id in ids {
                let Some(after) = rest.strip_prefix(*id) else {
                    continue;
                };
                if current.id && current.matched.representation_id != *id {
                    continue;
                }
                let mut next = current.clone();
                next.id = true;
                next.matched.representation_id = (*id).to_owned();
                walk(s, pi + 1, url.len() - after.len(), next, solutions);
                if solutions.len() >= AMBIGUOUS_SOLUTIONS {
                    return;
                }
            }
        }
        Part::Number(width) => numeric(s, pi, pos, *width, &current, solutions, Field::Number),
        Part::Time(width) => numeric(s, pi, pos, *width, &current, solutions, Field::Time),
        Part::Bandwidth(width) => {
            numeric(s, pi, pos, *width, &current, solutions, Field::Bandwidth)
        }
        Part::SubNumber(_) => {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Number,
    Time,
    Bandwidth,
}

impl Reading {
    fn set(&mut self, field: Field, value: u64) -> Option<&mut Self> {
        let slot = match field {
            Field::Number => &mut self.matched.number,
            Field::Time => &mut self.matched.time,
            Field::Bandwidth => &mut self.matched.bandwidth,
        };
        match *slot {
            Some(seen) if seen != value => return None,
            _ => *slot = Some(value),
        }
        match field {
            Field::Number => self.number = true,
            Field::Time => self.time = true,
            Field::Bandwidth => self.bandwidth = true,
        }
        Some(self)
    }
}

fn digit_run(rest: &str) -> usize {
    rest.find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len())
}

/// `n` zero-padded to `width` digits (5.3.9.4.4 `%0<width>d`), the width
/// clamped to `1..=`[`MAX_FORMAT_WIDTH`].
#[must_use]
pub fn format_width(n: u64, width: usize) -> String {
    let width = width.clamp(1, MAX_FORMAT_WIDTH);
    let digits = n.to_string();
    if digits.len() >= width {
        digits
    } else {
        let mut out = String::with_capacity(width);
        for _ in 0..(width - digits.len()) {
            out.push('0');
        }
        out.push_str(&digits);
        out
    }
}

fn numeric(
    s: &Search<'_, '_>,
    pi: usize,
    pos: usize,
    width: Option<usize>,
    current: &Reading,
    solutions: &mut Vec<TemplateMatch>,
    field: Field,
) {
    let rest = &s.url[pos..];
    let max_len = digit_run(rest);
    let w = width.map_or(1, |w| w.clamp(1, MAX_FORMAT_WIDTH));
    let min_len = w.min(max_len).max(1);
    if max_len == 0 || min_len > max_len {
        return;
    }
    for len in (min_len..=max_len).rev() {
        let Some(sub) = rest.get(..len) else {
            continue;
        };
        let Ok(value) = sub.parse::<u64>() else {
            continue;
        };
        if format_width(value, w) != sub {
            continue;
        }
        let mut next = current.clone();
        if next.set(field, value).is_none() {
            continue;
        }
        walk(s, pi + 1, pos + len, next, solutions);
        if solutions.len() >= AMBIGUOUS_SOLUTIONS {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{TemplateError, TemplateFault, substitute};

    #[test]
    fn time_template_without_a_time_is_an_error() {
        assert_eq!(
            substitute("chunk-$Time$.m4s", "r1", None, None, 1),
            Err(TemplateError::MissingTime)
        );
        assert_eq!(
            substitute("chunk-$Time$.m4s", "r1", Some(3), None, 1),
            Err(TemplateError::MissingTime)
        );
    }

    #[test]
    fn number_template_without_a_number_is_an_error() {
        assert_eq!(
            substitute("chunk-$Number%05d$.m4s", "r1", None, None, 1),
            Err(TemplateError::MissingNumber)
        );
        assert_eq!(
            substitute("chunk-$Number%05d$.m4s", "r1", None, Some(3), 1),
            Err(TemplateError::MissingNumber)
        );
    }

    #[test]
    fn invalid_template_is_an_error() {
        assert_eq!(
            substitute("chunk-$Number.m4s", "r1", Some(1), None, 1),
            Err(TemplateError::Invalid(
                TemplateFault::UnterminatedIdentifier
            ))
        );
    }

    #[test]
    fn supplied_values_render() {
        assert_eq!(
            substitute("chunk-$Number%05d$-$Time$.m4s", "r1", Some(7), Some(11), 1),
            Ok("chunk-00007-11.m4s".to_owned())
        );
        assert_eq!(
            substitute("$RepresentationID$/init.mp4", "r1", None, None, 1),
            Ok("r1/init.mp4".to_owned())
        );
    }
}
