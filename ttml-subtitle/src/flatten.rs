//! Flatten a parsed document into timed paragraphs: W3C TTML2 §12 timing
//! semantics (`private/specs-verified/w3c/ttml-subtitle/ttml2-syntax.md` §3.7,
//! TTML2 §12.2 / §12.4), referential styling (§10.1) and inline text flow
//! (§8.1.5-§8.1.7), reduced to what a plain-text caption format can carry.
//!
//! [`flatten`] resolves every `<p>` to an absolute `[begin, end)` interval in
//! nanoseconds (nested `par`/`seq` containers, `begin`/`end`/`dur`, frame and
//! tick units against the document's `ttp:` parameters), the region it flows
//! into, the effective `tts:textAlign`, and its content as lines of styled
//! [`Run`]s. Anything it cannot carry is a typed [`Finding`], never dropped
//! silently.
//!
//! A `<div>` nested in a `<div>` is held by the document model as an unmodelled
//! subtree; this module reads it from there, after the typed paragraphs of the
//! enclosing `<div>` (the model does not keep their relative order, which only
//! matters inside a `seq` container, and is then reported as
//! [`FindingKind::NestedDivOrder`]).

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use alloc::{boxed::Box, format};
use core::fmt;

use crate::document::{
    BodyElement, DivElement, Document, InlineContent, NS_TT, NS_TTS, PElement, RegionElement,
    SpanElement, StyleAttributes, StyleElement, XmlSpace,
};
use crate::error::Error;
use crate::foreign::{UnknownElement, UnknownNode};
use crate::time::{TimeBase, TimeContext, TimeExpression, parse_time_expression};

const PERCENT_SCALE: i64 = 1000;
const PERCENT_DIGITS: usize = 3;
const DECIMAL_BASE: i64 = 10;

/// A percentage kept as an exact count of thousandths of a percent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub struct Percent {
    thousandths: i64,
}

impl Percent {
    /// The value in thousandths of a percent (`12.5%` is `12500`).
    #[must_use]
    pub fn thousandths(&self) -> i64 {
        self.thousandths
    }

    /// A percentage from thousandths of a percent.
    #[must_use]
    pub fn from_thousandths(thousandths: i64) -> Self {
        Percent { thousandths }
    }

    fn parse(s: &str) -> Option<Percent> {
        let body = s.strip_suffix('%')?;
        let (whole, frac) = match body.split_once('.') {
            Some((w, f)) => (w, f),
            None => (body, ""),
        };
        let negative = whole.starts_with('-');
        let whole_digits = whole.trim_start_matches(['-', '+']);
        if whole_digits.is_empty() && frac.is_empty() {
            return None;
        }
        if !whole_digits.bytes().all(|b| b.is_ascii_digit())
            || !frac.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let mut value: i64 = if whole_digits.is_empty() {
            0
        } else {
            whole_digits.parse().ok()?
        };
        value = value.checked_mul(PERCENT_SCALE)?;
        let mut scale = PERCENT_SCALE;
        let mut frac_value = 0i64;
        let mut round_up = false;
        for (i, b) in frac.bytes().enumerate() {
            let digit = i64::from(b - b'0');
            if i < PERCENT_DIGITS {
                scale /= DECIMAL_BASE;
                frac_value += digit * scale;
            } else if i == PERCENT_DIGITS {
                round_up = digit >= DECIMAL_BASE - digit;
            }
        }
        value = value
            .checked_add(frac_value)?
            .checked_add(i64::from(round_up))?;
        Some(Percent {
            thousandths: if negative { -value } else { value },
        })
    }
}

impl fmt::Display for Percent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.thousandths < 0 { "-" } else { "" };
        let abs = self.thousandths.unsigned_abs();
        let scale = PERCENT_SCALE.unsigned_abs();
        let (whole, frac) = (abs / scale, abs % scale);
        if frac == 0 {
            write!(f, "{sign}{whole}%")
        } else {
            let digits = format!("{frac:03}");
            write!(f, "{sign}{whole}.{}%", digits.trim_end_matches('0'))
        }
    }
}

/// `tts:textAlign` (TTML2 §10.2.42).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextAlign {
    /// `start`.
    Start,
    /// `left`.
    Left,
    /// `center`.
    Center,
    /// `end`.
    End,
    /// `right`.
    Right,
    /// `justify`.
    Justify,
}

impl TextAlign {
    /// Label for the #204 convention: the TTML value.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            TextAlign::Start => "start",
            TextAlign::Left => "left",
            TextAlign::Center => "center",
            TextAlign::End => "end",
            TextAlign::Right => "right",
            TextAlign::Justify => "justify",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "start" => TextAlign::Start,
            "left" => TextAlign::Left,
            "center" => TextAlign::Center,
            "end" => TextAlign::End,
            "right" => TextAlign::Right,
            "justify" => TextAlign::Justify,
            _ => return None,
        })
    }
}
broadcast_core::impl_spec_display!(TextAlign);

/// A run of text sharing one set of carried style flags.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Run {
    /// The text, whitespace already processed.
    pub text: String,
    /// `tts:fontWeight` bold.
    pub bold: bool,
    /// `tts:fontStyle` italic or oblique.
    pub italic: bool,
    /// `tts:textDecoration` underline.
    pub underline: bool,
}

/// The geometry of the region a paragraph flows into, in percentages of the
/// root container (the only unit carried; any other is a
/// [`FindingKind::RegionLengthUnit`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RegionGeometry {
    /// The region's `xml:id`.
    pub id: Option<String>,
    /// `tts:origin` as `(x, y)`.
    pub origin: Option<(Percent, Percent)>,
    /// `tts:extent` as `(width, height)`.
    pub extent: Option<(Percent, Percent)>,
}

/// One flattened `<p>`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Paragraph {
    /// The paragraph's `xml:id`.
    pub xml_id: Option<String>,
    /// Begin, nanoseconds from the start of the document's time scale.
    pub begin_ns: u128,
    /// End (exclusive), nanoseconds.
    pub end_ns: u128,
    /// The region it flows into, when it names one.
    pub region: Option<RegionGeometry>,
    /// The effective `tts:textAlign` when the document states one.
    pub text_align: Option<TextAlign>,
    /// Content: one `Vec<Run>` per line (a `<br/>` starts a line).
    pub lines: Vec<Vec<Run>>,
}

/// What a flatten could not carry or had to decide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FindingKind {
    /// A paragraph has no end: no `end`/`dur` on it or any container.
    UnboundedEnd,
    /// A paragraph in a `seq` container with no `end`/`dur` lasts zero time.
    ZeroDuration,
    /// A paragraph begins at or after the end of its container.
    NeverActive,
    /// A time expression could not be resolved (wallclock, rate of zero).
    UnresolvedTime,
    /// A `<span>` has its own timing; the whole paragraph's interval is used.
    SpanTiming,
    /// Ruby annotation text (`tts:ruby="text"`) dropped, base text kept.
    Ruby,
    /// A style property that is not carried.
    StyleNotCarried(&'static str),
    /// A region `tts:origin`/`tts:extent` not expressed in percentages.
    RegionLengthUnit,
    /// `<image>`/`<audio>` or an unmodelled element inside a paragraph.
    ContentNotCarried,
    /// Content hidden by `tts:display="none"` / `tts:visibility="hidden"`.
    Hidden,
    /// `ttp:timeBase="smpte"` timecodes read as offsets from zero.
    SmpteTimeBase,
    /// A `region` or `style` reference that names nothing.
    DanglingReference,
    /// Paragraphs of an enclosing `<div>` and its nested `<div>`s are read in
    /// that order, not document order, inside a `seq` container.
    NestedDivOrder,
    /// `tts:textAlign="justify"`, which a plain-text target cannot express.
    Justify,
    /// A `style` reference that leads back to a style already being
    /// resolved; the reference is skipped and the rest of the chain kept.
    StyleCycle,
    /// A chain of `style` references deeper than the caller's
    /// [`FlattenLimits::max_style_depth`]; the part past it is not followed.
    StyleChainTooDeep,
}

impl FindingKind {
    /// Label for the #204 convention.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            FindingKind::UnboundedEnd => "unbounded-end",
            FindingKind::ZeroDuration => "zero-duration",
            FindingKind::NeverActive => "never-active",
            FindingKind::UnresolvedTime => "unresolved-time",
            FindingKind::SpanTiming => "span-timing",
            FindingKind::Ruby => "ruby",
            FindingKind::StyleNotCarried(_) => "style-not-carried",
            FindingKind::RegionLengthUnit => "region-length-unit",
            FindingKind::ContentNotCarried => "content-not-carried",
            FindingKind::Hidden => "hidden",
            FindingKind::SmpteTimeBase => "smpte-time-base",
            FindingKind::DanglingReference => "dangling-reference",
            FindingKind::NestedDivOrder => "nested-div-order",
            FindingKind::Justify => "justify",
            FindingKind::StyleCycle => "style-cycle",
            FindingKind::StyleChainTooDeep => "style-chain-too-deep",
        }
    }
}
broadcast_core::impl_spec_display!(FindingKind);

/// A [`FindingKind`] with how often it happened and where it first did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Finding {
    /// What happened.
    pub kind: FindingKind,
    /// How many elements it happened on.
    pub occurrences: usize,
    /// The `xml:id` of the first element it happened on, when it had one.
    pub first_element: Option<String>,
}

/// The result of [`flatten`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Flattened {
    /// Paragraphs in display order (begin, then end; stable).
    pub paragraphs: Vec<Paragraph>,
    /// Everything not carried.
    pub findings: Vec<Finding>,
}

/// Everything borrowed: a style is copied into every element that inherits it.
#[derive(Clone, Copy, Default)]
struct Style<'a> {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    text_align: Option<TextAlign>,
    origin: Option<&'a str>,
    extent: Option<&'a str>,
    hidden: Option<bool>,
    ruby: Option<&'a str>,
    not_carried: NotCarried,
}

const TEXT_DECORATION: &str = "tts:textDecoration";

/// The properties reported as [`FindingKind::StyleNotCarried`], in report order.
const NOT_CARRIED: [&str; 13] = [
    "tts:backgroundColor",
    "tts:color",
    "tts:displayAlign",
    "tts:fontFamily",
    "tts:fontSize",
    "tts:lineHeight",
    "tts:opacity",
    TEXT_DECORATION,
    "tts:textEmphasis",
    "tts:textOutline",
    "tts:textShadow",
    "tts:wrapOption",
    "tts:writingMode",
];

/// Which of [`NOT_CARRIED`] a style states.
#[derive(Clone, Copy, Default)]
struct NotCarried([bool; NOT_CARRIED.len()]);

impl NotCarried {
    fn insert(&mut self, name: &str) {
        if let Some(at) = NOT_CARRIED.iter().position(|n| *n == name) {
            self.0[at] = true;
        }
    }

    fn extend(&mut self, other: NotCarried) {
        for (mine, theirs) in self.0.iter_mut().zip(other.0) {
            *mine |= theirs;
        }
    }

    fn iter(self) -> impl Iterator<Item = &'static str> {
        NOT_CARRIED
            .into_iter()
            .zip(self.0)
            .filter_map(|(name, stated)| stated.then_some(name))
    }
}

impl<'a> Style<'a> {
    fn set(&mut self, local: &str, value: &'a str) {
        let value = value.trim();
        match local {
            "fontWeight" => self.bold = Some(value == "bold"),
            "fontStyle" => self.italic = Some(matches!(value, "italic" | "oblique")),
            "textDecoration" => {
                let mut underline = None;
                for token in value.split_whitespace() {
                    match token {
                        "underline" => underline = Some(true),
                        "noUnderline" | "none" => underline = Some(false),
                        "lineThrough" | "overline" | "blink" => {
                            self.not_carried.insert(TEXT_DECORATION);
                        }
                        _ => {}
                    }
                }
                if underline.is_some() {
                    self.underline = underline;
                }
            }
            "textAlign" => self.text_align = TextAlign::parse(value),
            "origin" => self.origin = Some(value),
            "extent" => self.extent = Some(value),
            "display" if value == "none" => self.hidden = Some(true),
            "display" => self.hidden = Some(false),
            "visibility" if value == "hidden" => self.hidden = Some(true),
            "visibility" => self.hidden = Some(false),
            "ruby" => self.ruby = Some(value),
            other => {
                if let Some(name) = NOT_CARRIED
                    .iter()
                    .find(|name| name.strip_prefix("tts:") == Some(other))
                {
                    self.not_carried.insert(name);
                }
            }
        }
    }

    fn set_attributes(&mut self, a: &'a StyleAttributes) {
        let pairs = [
            ("fontWeight", &a.tts_font_weight),
            ("fontStyle", &a.tts_font_style),
            ("textDecoration", &a.tts_text_decoration),
            ("textAlign", &a.tts_text_align),
            ("origin", &a.tts_origin),
            ("extent", &a.tts_extent),
            ("display", &a.tts_display),
            ("visibility", &a.tts_visibility),
            ("ruby", &a.tts_ruby),
            ("color", &a.tts_color),
            ("backgroundColor", &a.tts_background_color),
            ("fontFamily", &a.tts_font_family),
            ("fontSize", &a.tts_font_size),
            ("lineHeight", &a.tts_line_height),
            ("textOutline", &a.tts_text_outline),
            ("textShadow", &a.tts_text_shadow),
            ("writingMode", &a.tts_writing_mode),
            ("displayAlign", &a.tts_display_align),
            ("opacity", &a.tts_opacity),
            ("textEmphasis", &a.tts_text_emphasis),
        ];
        for (name, value) in pairs {
            if let Some(v) = value {
                self.set(name, v);
            }
        }
        if let Some(v) = &a.tts_wrap_option {
            self.set("wrapOption", v);
        }
    }

    fn set_unknown(&mut self, el: &'a UnknownElement) {
        for a in &el.attributes {
            if a.namespace.as_deref() == Some(NS_TTS) {
                self.set(&a.local_name, &a.value);
            }
        }
    }

    fn overlay(&mut self, over: &Style<'a>) {
        macro_rules! take {
            ($($f:ident),*) => { $( if over.$f.is_some() { self.$f = over.$f; } )* };
        }
        take!(
            bold, italic, underline, text_align, origin, extent, hidden, ruby
        );
        self.not_carried.extend(over.not_carried);
    }
}

struct Timing<'a> {
    begin: Option<&'a str>,
    dur: Option<&'a str>,
    end: Option<&'a str>,
}

enum Inl<'a> {
    Text(&'a str),
    Br,
    Span(Box<SpanInfo<'a>>),
    Other,
}

struct SpanInfo<'a> {
    id: Option<&'a str>,
    refs: &'a str,
    style: Style<'a>,
    timed: bool,
    preserve: Option<bool>,
    children: Vec<Inl<'a>>,
}

fn space_preserve(s: Option<XmlSpace>) -> Option<bool> {
    s.map(|s| matches!(s, XmlSpace::Preserve))
}

fn unknown_attr<'a>(el: &'a UnknownElement, local: &str) -> Option<&'a str> {
    el.attributes
        .iter()
        .find(|a| a.namespace.is_none() && a.local_name == local)
        .map(|a| a.value.as_str())
}

fn unknown_space(el: &UnknownElement) -> Option<bool> {
    el.attributes
        .iter()
        .find(|a| {
            a.local_name == "space" && a.namespace.as_deref() == Some(crate::document::NS_XML)
        })
        .map(|a| a.value == "preserve")
}

fn unknown_id(el: &UnknownElement) -> Option<&str> {
    el.attributes
        .iter()
        .find(|a| a.local_name == "id" && a.namespace.as_deref() == Some(crate::document::NS_XML))
        .map(|a| a.value.as_str())
}

fn is_tt(el: &UnknownElement, local: &str) -> bool {
    el.namespace.as_deref() == Some(NS_TT) && el.local_name == local
}

fn inline_typed(content: &[InlineContent]) -> Vec<Inl<'_>> {
    content
        .iter()
        .map(|c| match c {
            InlineContent::Text(t) => Inl::Text(t),
            InlineContent::Br(_) => Inl::Br,
            InlineContent::Span(s) => Inl::Span(Box::new(span_typed(s))),
            _ => Inl::Other,
        })
        .collect()
}

fn span_typed(s: &SpanElement) -> SpanInfo<'_> {
    let mut style = Style::default();
    style.set_attributes(&s.style_attributes);
    SpanInfo {
        id: s.core.xml_id.as_deref(),
        refs: s.binding.style.as_deref().unwrap_or_default(),
        style,
        timed: s.timing.begin.is_some() || s.timing.end.is_some() || s.timing.dur.is_some(),
        preserve: space_preserve(s.core.xml_space),
        children: inline_typed(&s.content),
    }
}

fn inline_unknown(nodes: &[UnknownNode]) -> Vec<Inl<'_>> {
    nodes
        .iter()
        .map(|n| match n {
            UnknownNode::Text(t) => Inl::Text(t),
            UnknownNode::Element(e) if is_tt(e, "br") => Inl::Br,
            UnknownNode::Element(e) if is_tt(e, "span") => Inl::Span(Box::new(span_unknown(e))),
            UnknownNode::Element(e) if is_tt(e, "metadata") || is_tt(e, "set") => Inl::Text(""),
            UnknownNode::Element(_) => Inl::Other,
        })
        .collect()
}

fn span_unknown(e: &UnknownElement) -> SpanInfo<'_> {
    let mut style = Style::default();
    style.set_unknown(e);
    SpanInfo {
        id: unknown_id(e),
        refs: unknown_attr(e, "style").unwrap_or_default(),
        style,
        timed: ["begin", "end", "dur"]
            .iter()
            .any(|k| unknown_attr(e, k).is_some()),
        preserve: unknown_space(e),
        children: inline_unknown(&e.children),
    }
}

struct PArgs<'a> {
    id: Option<&'a str>,
    timing: Timing<'a>,
    own: Style<'a>,
    style_refs: &'a str,
    region_ref: Option<&'a str>,
    preserve: Option<bool>,
    content: Vec<Inl<'a>>,
}

#[derive(Clone, Copy)]
struct Frame<'a> {
    begin: u128,
    clip_end: Option<u128>,
    style: Style<'a>,
    region: Option<RegionRef>,
    preserve: bool,
    parent_seq: bool,
}

/// What a `region` attribute names: an index into [`Walk::regions`], or
/// nothing the document defines.
#[derive(Clone, Copy)]
enum RegionRef {
    Defined(usize),
    Dangling,
}

struct Region<'a> {
    element: &'a RegionElement,
    resolved: Option<ResolvedRegion<'a>>,
}

/// A region's style and geometry, worked out at its first use.
#[derive(Clone, Copy)]
struct ResolvedRegion<'a> {
    style: Style<'a>,
    origin: Option<(Percent, Percent)>,
    extent: Option<(Percent, Percent)>,
    /// References in the region's own `style` that name nothing.
    dangling: usize,
    /// Lengths not in percentages.
    lengths: usize,
}

struct Walk<'a> {
    max_style_depth: usize,
    ctx: TimeContext,
    style_index: BTreeMap<&'a str, &'a StyleElement>,
    resolved: BTreeMap<&'a str, Style<'a>>,
    region_index: BTreeMap<&'a str, usize>,
    regions: Vec<Region<'a>>,
    out: Flattened,
}

struct Interval {
    begin: u128,
    end: Option<u128>,
}

impl<'a> Walk<'a> {
    fn report(&mut self, kind: FindingKind, element: Option<&str>) {
        self.report_times(kind, 1, element);
    }

    fn report_times(&mut self, kind: FindingKind, occurrences: usize, element: Option<&str>) {
        if occurrences == 0 {
            return;
        }
        if let Some(f) = self.out.findings.iter_mut().find(|f| f.kind == kind) {
            f.occurrences += occurrences;
            return;
        }
        self.out.findings.push(Finding {
            kind,
            occurrences,
            first_element: element.map(str::to_string),
        });
    }

    fn resolve_refs(&mut self, refs: &'a str, element: Option<&str>, depth: usize) -> Style<'a> {
        let mut acc = Style::default();
        let mut visiting = Vec::new();
        for id in refs.split_whitespace() {
            let inherited = self.resolve_style(id, element, depth, &mut visiting);
            acc.overlay(&inherited);
        }
        acc
    }

    fn resolve_style(
        &mut self,
        id: &'a str,
        element: Option<&str>,
        depth: usize,
        visiting: &mut Vec<&'a str>,
    ) -> Style<'a> {
        if let Some(done) = self.resolved.get(id) {
            return *done;
        }
        let Some(style) = self.style_index.get(id).copied() else {
            self.report(FindingKind::DanglingReference, element);
            return Style::default();
        };
        if visiting.contains(&id) {
            self.report(FindingKind::StyleCycle, element);
            return Style::default();
        }
        if depth > self.max_style_depth {
            self.report(FindingKind::StyleChainTooDeep, element);
            return Style::default();
        }
        visiting.push(id);
        let mut acc = Style::default();
        if let Some(chain) = &style.style {
            for next in chain.split_whitespace() {
                let inherited = self.resolve_style(next, element, depth + 1, visiting);
                acc.overlay(&inherited);
            }
        }
        visiting.pop();
        let mut own = Style::default();
        own.set_attributes(&style.style_attributes);
        acc.overlay(&own);
        self.resolved.insert(id, acc);
        acc
    }

    fn timing_expr(&mut self, text: &str, element: Option<&str>) -> Option<u128> {
        let parsed = parse_time_expression(text, &self.ctx)
            .and_then(|e: TimeExpression| e.to_nanoseconds(&self.ctx));
        match parsed {
            Ok(ns) => Some(ns),
            Err(_) => {
                self.report(FindingKind::UnresolvedTime, element);
                None
            }
        }
    }

    fn interval(
        &mut self,
        t: &Timing<'_>,
        base: u128,
        frame: &Frame<'_>,
        leaf: bool,
        element: Option<&str>,
    ) -> Option<Interval> {
        let begin = match t.begin {
            Some(b) => base.checked_add(self.timing_expr(b, element)?)?,
            None => base,
        };
        let by_dur = match t.dur {
            Some(d) => Some(begin.checked_add(self.timing_expr(d, element)?)?),
            None => None,
        };
        let by_end = match t.end {
            Some(e) => Some(base.checked_add(self.timing_expr(e, element)?)?),
            None => None,
        };
        let mut end = match (by_dur, by_end) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if end.is_none() && leaf {
            end = if frame.parent_seq {
                Some(begin)
            } else {
                frame.clip_end
            };
        }
        if let (Some(e), Some(c)) = (end, frame.clip_end) {
            end = Some(e.min(c));
        }
        if let Some(c) = frame.clip_end
            && begin >= c
        {
            self.report(FindingKind::NeverActive, element);
            return None;
        }
        Some(Interval { begin, end })
    }

    fn region_ref(&self, id: &str) -> RegionRef {
        self.region_index
            .get(id)
            .map_or(RegionRef::Dangling, |at| RegionRef::Defined(*at))
    }

    fn resolve_region(
        &mut self,
        region: RegionRef,
        element: Option<&str>,
    ) -> Option<(&'a RegionElement, ResolvedRegion<'a>)> {
        let RegionRef::Defined(at) = region else {
            self.report(FindingKind::DanglingReference, element);
            return None;
        };
        let region = self.regions[at].element;
        if let Some(done) = self.regions[at].resolved {
            self.report_times(FindingKind::DanglingReference, done.dangling, element);
            self.report_times(FindingKind::RegionLengthUnit, done.lengths, element);
            return Some((region, done));
        }
        let refs = region.style.as_deref().unwrap_or("");
        let mut style = self.resolve_refs(refs, element, 0);
        let mut own = Style::default();
        own.set_attributes(&region.style_attributes);
        style.overlay(&own);
        let mut lengths = 0;
        let mut pair = |v: Option<&str>| -> Option<(Percent, Percent)> {
            let mut it = v?.split_whitespace();
            let (a, b) = (it.next()?, it.next()?);
            match (Percent::parse(a), Percent::parse(b), it.next()) {
                (Some(x), Some(y), None) => Some((x, y)),
                _ => {
                    lengths += 1;
                    None
                }
            }
        };
        let done = ResolvedRegion {
            style,
            origin: pair(style.origin),
            extent: pair(style.extent),
            dangling: refs
                .split_whitespace()
                .filter(|id| !self.style_index.contains_key(id))
                .count(),
            lengths,
        };
        self.report_times(FindingKind::RegionLengthUnit, lengths, element);
        self.regions[at].resolved = Some(done);
        Some((region, done))
    }

    fn walk_body(&mut self, body: &'a BodyElement) {
        let seq = body.timing.time_container.as_deref() == Some("seq");
        let t = Timing {
            begin: body.timing.begin.as_deref(),
            dur: body.timing.dur.as_deref(),
            end: body.timing.end.as_deref(),
        };
        let root = Frame {
            begin: 0,
            clip_end: None,
            style: Style::default(),
            region: None,
            preserve: false,
            parent_seq: false,
        };
        let id = body.core.xml_id.as_deref();
        let Some(iv) = self.interval(&t, 0, &root, false, id) else {
            return;
        };
        let mut style = self.resolve_refs(body.binding.style.as_deref().unwrap_or(""), id, 0);
        let mut own = Style::default();
        own.set_attributes(&body.style_attributes);
        style.overlay(&own);
        let frame = Frame {
            begin: iv.begin,
            clip_end: iv.end,
            style,
            region: body.binding.region.as_deref().map(|r| self.region_ref(r)),
            preserve: body.core.xml_space == Some(XmlSpace::Preserve),
            parent_seq: false,
        };
        let mut cursor = Some(iv.begin);
        for div in &body.divs {
            let base = if seq { cursor } else { Some(frame.begin) };
            let Some(base) = base else {
                self.report(FindingKind::NeverActive, div.core.xml_id.as_deref());
                continue;
            };
            let end = self.walk_div(div, &frame, base, seq);
            cursor = end;
        }
    }

    fn div_frame(
        &mut self,
        iv: &Interval,
        parent: &Frame<'a>,
        style_refs: &'a str,
        own: &Style<'a>,
        region: Option<&str>,
        preserve: Option<bool>,
        id: Option<&str>,
    ) -> Frame<'a> {
        let mut style = parent.style;
        let refs = self.resolve_refs(style_refs, id, 0);
        style.overlay(&refs);
        style.overlay(own);
        Frame {
            begin: iv.begin,
            clip_end: iv.end.or(parent.clip_end),
            style,
            region: region.map(|r| self.region_ref(r)).or(parent.region),
            preserve: preserve.unwrap_or(parent.preserve),
            parent_seq: false,
        }
    }

    fn walk_div(
        &mut self,
        div: &'a DivElement,
        parent: &Frame<'a>,
        base: u128,
        parent_seq: bool,
    ) -> Option<u128> {
        let seq = div.timing.time_container.as_deref() == Some("seq");
        let id = div.core.xml_id.as_deref();
        let t = Timing {
            begin: div.timing.begin.as_deref(),
            dur: div.timing.dur.as_deref(),
            end: div.timing.end.as_deref(),
        };
        let pf = Frame {
            parent_seq,
            ..*parent
        };
        let iv = self.interval(&t, base, &pf, false, id)?;
        let mut own = Style::default();
        own.set_attributes(&div.style_attributes);
        if own.hidden == Some(true) {
            self.report(FindingKind::Hidden, id);
            return iv.end;
        }
        for name in own.not_carried.iter() {
            self.report(FindingKind::StyleNotCarried(name), id);
        }
        let frame = self.div_frame(
            &iv,
            parent,
            div.binding.style.as_deref().unwrap_or(""),
            &own,
            div.binding.region.as_deref(),
            space_preserve(div.core.xml_space),
            id,
        );
        let mut cursor = Some(iv.begin);
        let mut last = iv.end;
        let mut max_end: Option<u128> = Some(iv.begin);
        let mut absorb = |e: Option<u128>, seq: bool, cursor: &mut Option<u128>| {
            *cursor = e;
            if seq {
                last = e;
            }
            max_end = match (max_end, e) {
                (Some(m), Some(e)) => Some(m.max(e)),
                _ => None,
            };
        };
        let nested: Vec<&'a UnknownElement> = div
            .unknown_children
            .iter()
            .filter(|e| is_tt(e, "div"))
            .collect();
        if seq && !nested.is_empty() && !div.paragraphs.is_empty() {
            self.report(FindingKind::NestedDivOrder, id);
        }
        for p in &div.paragraphs {
            let b = if seq { cursor } else { Some(frame.begin) };
            let Some(b) = b else {
                self.report(FindingKind::NeverActive, p.core.xml_id.as_deref());
                continue;
            };
            let e = self.walk_p_typed(p, &frame, b, seq);
            absorb(e, seq, &mut cursor);
        }
        for n in nested {
            let b = if seq { cursor } else { Some(frame.begin) };
            let Some(b) = b else {
                self.report(FindingKind::NeverActive, unknown_id(n));
                continue;
            };
            let e = self.walk_div_unknown(n, &frame, b, seq);
            absorb(e, seq, &mut cursor);
        }
        if iv.end.is_some() {
            iv.end
        } else if seq {
            last
        } else {
            max_end
        }
    }

    fn walk_div_unknown(
        &mut self,
        div: &'a UnknownElement,
        parent: &Frame<'a>,
        base: u128,
        parent_seq: bool,
    ) -> Option<u128> {
        let seq = unknown_attr(div, "timeContainer") == Some("seq");
        let id = unknown_id(div);
        let t = Timing {
            begin: unknown_attr(div, "begin"),
            dur: unknown_attr(div, "dur"),
            end: unknown_attr(div, "end"),
        };
        let pf = Frame {
            parent_seq,
            ..*parent
        };
        let iv = self.interval(&t, base, &pf, false, id)?;
        let mut own = Style::default();
        own.set_unknown(div);
        if own.hidden == Some(true) {
            self.report(FindingKind::Hidden, id);
            return iv.end;
        }
        for name in own.not_carried.iter() {
            self.report(FindingKind::StyleNotCarried(name), id);
        }
        let frame = self.div_frame(
            &iv,
            parent,
            unknown_attr(div, "style").unwrap_or(""),
            &own,
            unknown_attr(div, "region"),
            unknown_space(div),
            id,
        );
        let mut cursor = Some(iv.begin);
        let mut last = iv.end;
        let mut max_end: Option<u128> = Some(iv.begin);
        for child in &div.children {
            let UnknownNode::Element(c) = child else {
                continue;
            };
            let b = if seq { cursor } else { Some(frame.begin) };
            let Some(b) = b else {
                self.report(FindingKind::NeverActive, unknown_id(c));
                continue;
            };
            let e = if is_tt(c, "p") {
                self.walk_p_unknown(c, &frame, b, seq)
            } else if is_tt(c, "div") {
                self.walk_div_unknown(c, &frame, b, seq)
            } else {
                continue;
            };
            cursor = e;
            if seq {
                last = e;
            }
            max_end = match (max_end, e) {
                (Some(m), Some(e)) => Some(m.max(e)),
                _ => None,
            };
        }
        if iv.end.is_some() {
            iv.end
        } else if seq {
            last
        } else {
            max_end
        }
    }

    fn walk_p_typed(
        &mut self,
        p: &'a PElement,
        parent: &Frame<'a>,
        base: u128,
        parent_seq: bool,
    ) -> Option<u128> {
        let mut own = Style::default();
        own.set_attributes(&p.style_attributes);
        let t = Timing {
            begin: p.timing.begin.as_deref(),
            dur: p.timing.dur.as_deref(),
            end: p.timing.end.as_deref(),
        };
        let arg = PArgs {
            id: p.core.xml_id.as_deref(),
            timing: t,
            own,
            style_refs: p.binding.style.as_deref().unwrap_or(""),
            region_ref: p.binding.region.as_deref(),
            preserve: space_preserve(p.core.xml_space),
            content: inline_typed(&p.content),
        };
        self.emit_p(arg, parent, base, parent_seq)
    }

    fn walk_p_unknown(
        &mut self,
        p: &'a UnknownElement,
        parent: &Frame<'a>,
        base: u128,
        parent_seq: bool,
    ) -> Option<u128> {
        let mut own = Style::default();
        own.set_unknown(p);
        let t = Timing {
            begin: unknown_attr(p, "begin"),
            dur: unknown_attr(p, "dur"),
            end: unknown_attr(p, "end"),
        };
        let id = unknown_id(p);
        let arg = PArgs {
            id,
            timing: t,
            own,
            style_refs: unknown_attr(p, "style").unwrap_or(""),
            region_ref: unknown_attr(p, "region"),
            preserve: unknown_space(p),
            content: inline_unknown(&p.children),
        };
        self.emit_p(arg, parent, base, parent_seq)
    }

    fn emit_p(
        &mut self,
        arg: PArgs<'a>,
        parent: &Frame<'a>,
        base: u128,
        parent_seq: bool,
    ) -> Option<u128> {
        let PArgs {
            id,
            timing: t,
            own,
            style_refs,
            region_ref,
            preserve,
            content,
        } = arg;
        let t = &t;
        let pf = Frame {
            parent_seq,
            ..*parent
        };
        let iv = self.interval(t, base, &pf, true, id)?;
        let refs = self.resolve_refs(style_refs, id, 0);
        let region = region_ref
            .map(|r| self.region_ref(r))
            .or(parent.region)
            .and_then(|r| self.resolve_region(r, id));
        let mut style = region.map(|(_, r)| r.style).unwrap_or_default();
        style.overlay(&parent.style);
        style.overlay(&refs);
        style.overlay(&own);
        if own.hidden == Some(true) || refs.hidden == Some(true) {
            self.report(FindingKind::Hidden, id);
            return iv.end;
        }
        let Some(end) = iv.end else {
            self.report(FindingKind::UnboundedEnd, id);
            return None;
        };
        if end <= iv.begin {
            self.report(FindingKind::ZeroDuration, id);
            return Some(end);
        }
        let preserve = preserve.unwrap_or(parent.preserve);
        let mut flow = Flow::default();
        self.flow(&content, &style, preserve, false, id, &mut flow);
        let lines = flow.finish(preserve);
        for name in style.not_carried.iter() {
            self.report(FindingKind::StyleNotCarried(name), id);
        }
        if style.text_align == Some(TextAlign::Justify) {
            self.report(FindingKind::Justify, id);
        }
        if lines.iter().any(|l| !l.is_empty()) {
            self.out.paragraphs.push(Paragraph {
                xml_id: id.map(str::to_string),
                begin_ns: iv.begin,
                end_ns: end,
                region: region.map(|(element, resolved)| RegionGeometry {
                    id: element.core.xml_id.clone(),
                    origin: resolved.origin,
                    extent: resolved.extent,
                }),
                text_align: style.text_align,
                lines,
            });
        }
        Some(end)
    }

    fn flow(
        &mut self,
        content: &[Inl<'a>],
        style: &Style<'a>,
        preserve: bool,
        drop_text: bool,
        id: Option<&str>,
        flow: &mut Flow,
    ) {
        for node in content {
            match node {
                Inl::Text(t) if !drop_text => flow.text(t, style, preserve),
                Inl::Text(_) => {}
                Inl::Br => flow.line_break(),
                Inl::Other => self.report(FindingKind::ContentNotCarried, id),
                Inl::Span(span) => {
                    let mut s = *style;
                    let refs = self.resolve_refs(span.refs, span.id.or(id), 0);
                    s.overlay(&refs);
                    s.overlay(&span.style);
                    if span.timed {
                        self.report(FindingKind::SpanTiming, span.id.or(id));
                    }
                    if s.hidden == Some(true) {
                        self.report(FindingKind::Hidden, span.id.or(id));
                        continue;
                    }
                    let annotation = matches!(
                        span.style.ruby,
                        Some("text" | "textContainer" | "delimiter")
                    );
                    if annotation {
                        self.report(FindingKind::Ruby, span.id.or(id));
                    }
                    for name in span.style.not_carried.iter().chain(refs.not_carried.iter()) {
                        self.report(FindingKind::StyleNotCarried(name), span.id.or(id));
                    }
                    s.ruby = None;
                    let keep = span.preserve.unwrap_or(preserve);
                    self.flow(&span.children, &s, keep, drop_text || annotation, id, flow);
                }
            }
        }
    }
}

#[derive(Default)]
struct Flow {
    lines: Vec<Vec<Run>>,
}

impl Flow {
    fn current(&mut self) -> &mut Vec<Run> {
        if self.lines.is_empty() {
            self.lines.push(Vec::new());
        }
        let last = self.lines.len() - 1;
        &mut self.lines[last]
    }

    fn line_break(&mut self) {
        self.current();
        self.lines.push(Vec::new());
    }

    fn text(&mut self, text: &str, style: &Style<'_>, preserve: bool) {
        let (bold, italic, underline) = (
            style.bold.unwrap_or(false),
            style.italic.unwrap_or(false),
            style.underline.unwrap_or(false),
        );
        let pieces: Vec<&str> = if preserve {
            text.split('\n').collect()
        } else {
            alloc::vec![text]
        };
        for (i, piece) in pieces.into_iter().enumerate() {
            if i > 0 {
                self.line_break();
            }
            if piece.is_empty() {
                continue;
            }
            let line = self.current();
            match line.last_mut() {
                Some(r) if r.bold == bold && r.italic == italic && r.underline == underline => {
                    r.text.push_str(piece);
                }
                _ => line.push(Run {
                    text: piece.to_string(),
                    bold,
                    italic,
                    underline,
                }),
            }
        }
    }

    fn finish(mut self, preserve: bool) -> Vec<Vec<Run>> {
        if preserve {
            return self.lines;
        }
        for line in &mut self.lines {
            let mut previous_space = true;
            for run in line.iter_mut() {
                let mut collapsed = String::with_capacity(run.text.len());
                for c in run.text.chars() {
                    if c.is_whitespace() {
                        if !previous_space {
                            collapsed.push(' ');
                        }
                        previous_space = true;
                    } else {
                        collapsed.push(c);
                        previous_space = false;
                    }
                }
                run.text = collapsed;
            }
            while let Some(last) = line.last_mut() {
                let trimmed = last.text.trim_end().len();
                last.text.truncate(trimmed);
                if last.text.is_empty() {
                    line.pop();
                } else {
                    break;
                }
            }
        }
        self.lines
    }
}

/// Embedded: a short style chain on a small device. Provisional until measured (#4834): a TTML parse would exercise it.
const FLATTEN_MAX_STYLE_DEPTH_EMBEDDED: usize = 8;
/// Device: one service's style graph.
const FLATTEN_MAX_STYLE_DEPTH_DEVICE: usize = 16;
/// Server: a caption file from an unknown publisher.
const FLATTEN_MAX_STYLE_DEPTH_SERVER: usize = 32;
/// Headend: the deepest chain a full EPG caption set carries.
const FLATTEN_MAX_STYLE_DEPTH_HEADEND: usize = 64;

/// The caller's bound for [`flatten`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct FlattenLimits {
    /// Deepest chain of `style` references followed (a style that names
    /// another, and so on); a chain past it resolves to no style and is
    /// reported as [`FindingKind::StyleChainTooDeep`]. Each style is resolved
    /// once and the result reused, so the work is linear in the references;
    /// the cut falls on the path by which a style is first reached.
    pub max_style_depth: usize,
}

impl FlattenLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_style_depth: profile.select(
                FLATTEN_MAX_STYLE_DEPTH_EMBEDDED,
                FLATTEN_MAX_STYLE_DEPTH_DEVICE,
                FLATTEN_MAX_STYLE_DEPTH_SERVER,
                FLATTEN_MAX_STYLE_DEPTH_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_style_depth`].
    #[must_use]
    pub const fn with_max_style_depth(mut self, max_style_depth: usize) -> Self {
        self.max_style_depth = max_style_depth;
        self
    }
}

/// Flatten `doc` into timed paragraphs, following style chains as deep as
/// `limits` allows.
///
/// # Errors
///
/// [`Error::ConstraintViolation`] for `ttp:timeBase="clock"` and for an SMPTE
/// drop mode: neither gives an offset on the media timeline, so any time this
/// returned would be a guess.
pub fn flatten(doc: &Document, limits: FlattenLimits) -> Result<Flattened, Error> {
    let tt = &doc.tt;
    let ctx = tt.time_context();
    let mut out = Flattened::default();
    match ctx.time_base {
        TimeBase::Clock => {
            return Err(Error::ConstraintViolation {
                constraint: "ttp:timeBase".into(),
                detail: "clock time base has no media timeline".into(),
            });
        }
        TimeBase::Smpte => {
            if tt.ttp_drop_mode.as_deref().is_some_and(|m| m != "nonDrop") {
                return Err(Error::ConstraintViolation {
                    constraint: "ttp:dropMode".into(),
                    detail: "SMPTE drop-frame timecode is not converted".into(),
                });
            }
            out.findings.push(Finding {
                kind: FindingKind::SmpteTimeBase,
                occurrences: 1,
                first_element: None,
            });
        }
        _ => {}
    }
    let mut style_index = BTreeMap::new();
    let mut region_index = BTreeMap::new();
    let mut regions = Vec::new();
    if let Some(head) = &tt.head {
        if let Some(styling) = &head.styling {
            for style in &styling.styles {
                if let Some(id) = style.core.xml_id.as_deref() {
                    style_index.entry(id).or_insert(style);
                }
            }
        }
        if let Some(layout) = &head.layout {
            for element in &layout.regions {
                if let Some(id) = element.core.xml_id.as_deref() {
                    region_index.entry(id).or_insert(regions.len());
                }
                regions.push(Region {
                    element,
                    resolved: None,
                });
            }
        }
    }
    let mut walk = Walk {
        max_style_depth: limits.max_style_depth,
        ctx,
        style_index,
        resolved: BTreeMap::new(),
        region_index,
        regions,
        out,
    };
    if let Some(body) = &tt.body {
        walk.walk_body(body);
    }
    let mut out = walk.out;
    out.paragraphs.sort_by_key(|p| (p.begin_ns, p.end_ns));
    Ok(out)
}

#[cfg(test)]
mod flatten_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn presets_pin_the_server_and_headend_values() {
        assert_eq!(
            FlattenLimits::for_profile(Profile::Server).max_style_depth,
            32
        );
        assert_eq!(
            FlattenLimits::for_profile(Profile::Headend).max_style_depth,
            64
        );
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let depths = Profile::ALL.map(|p| FlattenLimits::for_profile(p).max_style_depth);
        assert!(depths.windows(2).all(|w| w[0] <= w[1]));
    }
}
