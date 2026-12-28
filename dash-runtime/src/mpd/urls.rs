//! BaseURL alternates and URL resolution (ISO/IEC 23009-1 5.6).
//!
//! Resolution is RFC 3986 5.2 through [`crate::mpd::base_url::resolve_chain`]
//! (which also rejects control characters), never string concatenation
//! (5.6.4 informative note). Alternates (5.6.5) are ordered by DVB `@priority`
//! (ETSI TS 103 285 10.8.2.1, default 1) then document order; `@weight` is
//! parsed but not used, because weighted random choice needs a random source
//! and this core is deterministic.

use std::collections::{BTreeMap, BTreeSet};

use url::Url;

use broadcast_dash::descriptors::SCHEME_URLPARAM;
use broadcast_dash::{
    AdaptationSet, BaseUrl, Descriptor, Mpd, Period, Representation, RequestParam, UrlQueryInfo,
};

/// ETSI TS 103 285 10.8.2.1: the `@dvb:priority` default.
pub const DEFAULT_BASE_PRIORITY: u32 = 1;
const QUERY_PART_TEMPLATE: &str = "$querypart$";

/// One way of reaching the content: a chain of `BaseURL` texts, one per
/// level that declared any, outermost first.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct BaseCandidate {
    /// The `BaseURL` texts, outermost first.
    pub chain: Vec<String>,
    /// `@serviceLocation` of the entry with the absolute URL, or of the
    /// outermost one when all are relative to the MPD's own URL.
    pub service_location: Option<String>,
    /// `@dvb:priority` (default 1) of the same entry (ETSI TS 103 285
    /// 10.8.2.1).
    pub priority: u32,
    /// Sum of `@availabilityTimeOffset` over the chain, seconds.
    pub availability_time_offset_s: f64,
}

impl BaseCandidate {
    fn root() -> Self {
        Self {
            chain: Vec::new(),
            service_location: None,
            priority: DEFAULT_BASE_PRIORITY,
            availability_time_offset_s: 0.0,
        }
    }

    fn extended_by(&self, base: &BaseUrl) -> Self {
        let mut chain = self.chain.clone();
        chain.push(base.url.clone());
        let absolute = is_absolute(base);
        let inherited = self.service_location.clone().filter(|_| !absolute);
        Self {
            chain,
            service_location: inherited.or_else(|| base.service_location.clone()),
            priority: if absolute {
                priority_of(base)
            } else {
                self.priority
            },
            availability_time_offset_s: self.availability_time_offset_s
                + base.availability_time_offset.unwrap_or(0.0),
        }
    }

    /// Resolve `reference` through this candidate onto the MPD's own URL.
    ///
    /// # Errors
    /// [`ResolveError`](super::base_url::ResolveError) when an entry or the
    /// reference is unusable.
    pub fn resolve(
        &self,
        document_url: Option<&Url>,
        reference: &str,
    ) -> Result<super::base_url::ResolvedRef, super::base_url::ResolveError> {
        super::base_url::resolve_chain(document_url, &self.chain, reference)
    }
}

fn priority_of(base: &BaseUrl) -> u32 {
    base.priority.unwrap_or(DEFAULT_BASE_PRIORITY)
}

/// Whether `base` stands on its own, whatever the levels above say.
pub(super) fn is_absolute(base: &BaseUrl) -> bool {
    Url::parse(&base.url).is_ok()
}

/// Which `bases` go under which of the levels above them, given by `parents`
/// as their `@serviceLocation`s: `(parent, base)` index pairs, the first
/// parent's first, at most `max` of them. A relative one goes under each
/// parent, or under those of its own `@serviceLocation` when there are any; an
/// absolute one stands on its own and is listed once, with the first parent.
pub(super) fn combinations(
    parents: &[Option<&str>],
    bases: &[&BaseUrl],
    max: usize,
) -> Vec<(usize, usize)> {
    let known: BTreeSet<&str> = parents.iter().copied().flatten().collect();
    let mut alone = Vec::new();
    let mut anywhere = Vec::new();
    let mut located: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, base) in bases.iter().enumerate() {
        match base.service_location.as_deref() {
            _ if is_absolute(base) => alone.push(index),
            Some(own) if known.contains(own) => located.entry(own).or_default().push(index),
            _ => anywhere.push(index),
        }
    }
    let mut out = Vec::new();
    for (parent, location) in parents.iter().enumerate() {
        let here = location.and_then(|l| located.get(l)).into_iter().flatten();
        let mut under: Vec<usize> = core::mem::take(&mut alone)
            .into_iter()
            .chain(here.copied())
            .chain(anywhere.iter().copied())
            .take(max - out.len())
            .collect();
        under.sort_unstable();
        out.extend(under.into_iter().map(|base| (parent, base)));
        if out.len() == max {
            break;
        }
    }
    out
}

/// The candidate locations for the `levels` of base URLs (MPD, Period,
/// AdaptationSet, Representation; a level without `BaseURL` is skipped), best
/// first. A relative `BaseURL` extends every candidate above (5.6.5), or only
/// the one of its `@serviceLocation` where there is one; an absolute one
/// stands on its own. The priority is that of the absolute URL (ETSI TS 103
/// 285 10.8.2.1). At most `max_candidates` are kept per level.
#[must_use]
pub fn base_candidates(levels: &[&[BaseUrl]], max_candidates: usize) -> Vec<BaseCandidate> {
    let mut candidates = vec![BaseCandidate::root()];
    for level in levels.iter().filter(|l| !l.is_empty()) {
        let mut ordered: Vec<&BaseUrl> = level.iter().collect();
        ordered.sort_by_key(|b| priority_of(b));
        ordered.truncate(max_candidates);
        let locations: Vec<Option<&str>> = candidates
            .iter()
            .map(|c| c.service_location.as_deref())
            .collect();
        let mut next: Vec<BaseCandidate> = combinations(&locations, &ordered, max_candidates)
            .into_iter()
            .map(|(parent, base)| candidates[parent].extended_by(ordered[base]))
            .collect();
        next.sort_by_key(|c| c.priority);
        candidates = next;
    }
    candidates
}

/// The candidates for one Representation.
#[must_use]
pub fn representation_candidates(
    mpd: &Mpd,
    period: &Period,
    set: &AdaptationSet,
    rep: &Representation,
    max_candidates: usize,
) -> Vec<BaseCandidate> {
    base_candidates(
        &[
            &mpd.base_urls,
            &period.base_urls,
            &set.base_urls,
            &rep.base_urls,
        ],
        max_candidates,
    )
}

/// The `urn:mpeg:dash:urlparam:2014` query of a Representation was written in
/// a form this core does not interpret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("urlparam descriptor uses a queryTemplate this core does not understand")]
#[non_exhaustive]
pub struct UrlQueryNotUnderstood;

/// Append `query` to `url`: `?` when it has none, `&` when it has one
/// (Annex I.2.3 step 4).
#[must_use]
pub fn append_query(url: &str, query: &str) -> String {
    let (base, fragment) = match url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (url, None),
    };
    let sep = if base.contains('?') { '&' } else { '?' };
    let mut out = format!("{base}{sep}{query}");
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

/// One instantiated Annex I parameter (I.3.4/I.3.5).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Param {
    kinds: Vec<String>,
    same_origin_only: bool,
    output: ParamOutput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParamOutput {
    Query(String),
    Header(String, String),
}

/// Parameters Annex I attaches to a request (I.3.5). Each element keeps its
/// own `@includeInRequests` and `@sameOriginOnly`; nothing is ORed globally.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct RequestParams {
    entries: Vec<Param>,
}

impl RequestParams {
    /// Add one parameter with its own scope (crate-internal).
    fn push(&mut self, param: Param) {
        self.entries.push(param);
    }

    /// Whether at least one entry applies to `kind` (I.3.6).
    #[must_use]
    pub fn includes(&self, kind: &str) -> bool {
        self.entries.iter().any(|p| request_applies(&p.kinds, kind))
    }

    /// The query string of the entries that survive origin filtering.
    #[must_use]
    pub fn query(&self) -> Option<String> {
        let parts: Vec<&str> = self
            .entries
            .iter()
            .filter_map(|entry| match &entry.output {
                ParamOutput::Query(text) => Some(text.as_str()),
                ParamOutput::Header(_, _) => None,
            })
            .collect();
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(&PARAMETER_SEPARATOR.to_string()))
        }
    }

    /// Header name/value pairs in hierarchical order (I.3.5.3).
    #[must_use]
    pub fn headers(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .filter_map(|entry| match &entry.output {
                ParamOutput::Header(name, value) => Some((name.clone(), value.clone())),
                ParamOutput::Query(_) => None,
            })
            .collect()
    }

    /// Filter by request kind and origin, returning only applicable entries.
    #[must_use]
    pub fn for_request(&self, kind: &str, target: &Url, mpd_url: &Url) -> Self {
        let mut out = Self::default();
        for entry in &self.entries {
            if !request_applies(&entry.kinds, kind) {
                continue;
            }
            if entry.same_origin_only && origin(target) != origin(mpd_url) {
                continue;
            }
            out.entries.push(entry.clone());
        }
        out
    }

    /// Filter by origin alone (used by tests and callers with no kind).
    #[must_use]
    pub fn for_origin(&self, target: &Url, mpd_url: &Url) -> Self {
        let mut out = Self::default();
        for entry in &self.entries {
            if entry.same_origin_only && origin(target) != origin(mpd_url) {
                continue;
            }
            out.entries.push(entry.clone());
        }
        out
    }
}

/// The scheme/host/port triplet of RFC 6454 section 5.
fn origin(url: &Url) -> (String, String, Option<u16>) {
    (
        url.scheme().to_owned(),
        url.host_str().unwrap_or_default().to_owned(),
        url.port(),
    )
}

/// Table I.4 request types this core issues or can forward. `*` means all
/// Table I.4 types; `index` is a byte-range `segment` request.
const REQUEST_SEGMENT: &str = "segment";
const REQUEST_INIT: &str = "init";
/// Table I.4 `mpd`: every MPD request.
pub const REQUEST_MPD: &str = "mpd";
/// Table I.4 `altmpd`: every request for an alternative MPD (5.16).
pub const REQUEST_ALT_MPD: &str = "altmpd";
/// Table I.4 `mpdlink`: every request for an MPD a Linked Period imports.
pub const REQUEST_MPD_LINK: &str = "mpdlink";
const PARAMETER_SEPARATOR: char = '&';
const HEADER_SEPARATOR: &str = ", ";
const DEFAULT_INCLUDE: &str = REQUEST_SEGMENT;
const ALL_TYPES: &str = "*";
const TABLE_I4_TYPES: &[&str] = &[
    REQUEST_SEGMENT,
    REQUEST_INIT,
    "xlink",
    REQUEST_MPD,
    "callback",
    "chaining",
    "fallback",
    "sbd",
    "steering",
    "mpdpatch",
    REQUEST_ALT_MPD,
    REQUEST_MPD_LINK,
];

pub(crate) fn request_applies(kinds: &[String], kind: &str) -> bool {
    kinds
        .iter()
        .any(|k| k == ALL_TYPES || k == kind || (k == REQUEST_SEGMENT && kind == "index"))
}

fn parse_initial(text: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for pair in text.split(PARAMETER_SEPARATOR) {
        if let Some((name, value)) = pair.split_once('=')
            && !name.is_empty()
        {
            if let Some(slot) = pairs
                .iter_mut()
                .find(|(n, _): &&mut (String, String)| n == name)
            {
                slot.1 = value.to_owned();
            } else {
                pairs.push((name.to_owned(), value.to_owned()));
            }
        }
    }
    pairs
}

/// Substitute Table I.2 identifiers in a query template, taking the last
/// value of a repeated parameter (I.2.3.3).
fn substitute_template(template: &str, initial: &str, state: &State<'_>) -> String {
    let pairs = parse_initial(initial);
    let lookup = |name: &str| {
        pairs
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map_or(String::new(), |(_, v)| v.clone())
    };
    if template == QUERY_PART_TEMPLATE {
        return initial.to_owned();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        if let Some(after) = tail.strip_prefix('$') {
            out.push('$');
            rest = after;
            continue;
        }
        let Some(end) = tail.find('$') else {
            out.push('$');
            out.push_str(tail);
            return out;
        };
        let name = &tail[..end];
        if name == QUERY_PART_TEMPLATE.trim_matches('$') {
            out.push_str(initial);
        } else if let Some(param) = name.strip_prefix("query:") {
            out.push_str(&lookup(param));
        } else if name.starts_with("urn:") {
            out.push_str(&state(name).unwrap_or_else(|| SCHEME_UNKNOWN.to_owned()));
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The values the client knows for Annex I.4 scheme identifiers
/// (`urn:mpeg:dash:state:...`); `None` writes `<null>` (I.2.3.3).
pub type State<'a> = dyn Fn(&str) -> Option<String> + 'a;

/// A [`State`] that knows nothing.
pub fn no_state(_: &str) -> Option<String> {
    None
}

/// Scheme-defined identifiers in `@queryString` that the client does not know
/// become `<null>` (I.2.3.3); `$query:x$` there is not an input selector.
fn literal_schemes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let Some(end) = tail.find('$') else {
            out.push_str(rest);
            return out;
        };
        let name = &tail[..end];
        if name.starts_with("urn:") {
            out.push_str(SCHEME_UNKNOWN);
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

const SCHEME_UNKNOWN: &str = "<null>";

fn initial_query(info: &UrlQueryInfo, mpd_query: Option<&str>) -> String {
    let mut parts = Vec::new();
    if info.use_mpd_url_query
        && let Some(q) = mpd_query.filter(|q| !q.is_empty())
    {
        parts.push(q.to_owned());
    }
    if let Some(q) = info.query_string.as_deref().filter(|q| !q.is_empty()) {
        parts.push(literal_schemes(q));
    }
    parts.join(&PARAMETER_SEPARATOR.to_string())
}

/// Whether every `$` of `template` is closed: `$$` is an escape and the
/// text between two other `$` is an identifier. An opening `$` with no closing
/// `$` makes the template undefined (ISO/IEC 23009-1:2026 I.2.2.2).
fn template_dollars_closed(template: &str) -> bool {
    let mut rest = template;
    while let Some(at) = rest.find('$') {
        let tail = &rest[at + 1..];
        if let Some(after) = tail.strip_prefix('$') {
            rest = after;
            continue;
        }
        let Some(end) = tail.find('$') else {
            return false;
        };
        rest = &tail[end + 1..];
    }
    true
}

fn final_query(
    info: &UrlQueryInfo,
    mpd_query: Option<&str>,
    state: &State<'_>,
) -> Result<String, UrlQueryNotUnderstood> {
    let initial = initial_query(info, mpd_query);
    match info.query_template.as_deref() {
        Some(template) => {
            if !template_dollars_closed(template) {
                return Err(UrlQueryNotUnderstood);
            }
            Ok(substitute_template(template, &initial, state))
        }
        None => Ok(initial),
    }
}

pub(crate) fn request_types(text: Option<&str>) -> Vec<String> {
    let text = text.unwrap_or(DEFAULT_INCLUDE);
    if text.split_whitespace().any(|k| k == ALL_TYPES) {
        return TABLE_I4_TYPES.iter().map(|s| (*s).to_owned()).collect();
    }
    text.split_whitespace()
        .filter(|k| TABLE_I4_TYPES.contains(k))
        .map(str::to_owned)
        .collect()
}

fn push_param(
    param: &RequestParam,
    mpd_query: Option<&str>,
    state: &State<'_>,
    out: &mut RequestParams,
) -> Result<(), UrlQueryNotUnderstood> {
    if param
        .header_param_source
        .as_deref()
        .is_some_and(|s| !s.is_empty())
    {
        return Err(UrlQueryNotUnderstood);
    }
    let query = final_query(&param.query, mpd_query, state)?;
    if query.is_empty() {
        return Ok(());
    }
    let output = match &param.header {
        Some(name) => ParamOutput::Header(
            name.clone(),
            query.replace(PARAMETER_SEPARATOR, HEADER_SEPARATOR),
        ),
        None => ParamOutput::Query(query),
    };
    out.push(Param {
        kinds: request_types(param.include_in_requests.as_deref()),
        same_origin_only: param.same_origin_only.unwrap_or(false),
        output,
    });
    Ok(())
}

/// One level of the MPD hierarchy that can carry Annex I signalling.
struct Level<'a> {
    params: &'a [RequestParam],
    essential: &'a [Descriptor],
    supplemental: &'a [Descriptor],
}

impl<'a> Level<'a> {
    fn descriptors(&self) -> impl Iterator<Item = &'a Descriptor> {
        self.essential.iter().chain(self.supplemental)
    }
}

/// I.3.4.3: `RequestParam` elements and the 2016/2025 descriptors
/// concatenate in hierarchical order (MPD first); I.2.3.3: the 2014
/// `UrlQueryInfo` descriptors concatenate Representation level first and
/// MPD level last.
fn collect(
    levels: &[Level<'_>],
    mpd_query: Option<&str>,
    state: &State<'_>,
) -> Result<RequestParams, UrlQueryNotUnderstood> {
    let mut out = RequestParams::default();
    for level in levels {
        for param in level.params {
            push_param(param, mpd_query, state, &mut out)?;
        }
        for descriptor in level.descriptors() {
            for param in &descriptor.request_params {
                push_param(param, mpd_query, state, &mut out)?;
            }
        }
    }
    for level in levels.iter().rev() {
        for descriptor in level.descriptors() {
            if descriptor.scheme_id_uri == SCHEME_URLPARAM
                && let Some(info) = descriptor.url_query.as_ref()
            {
                let mut param = RequestParam::default();
                param.query = info.clone();
                param.include_in_requests = Some(REQUEST_SEGMENT.to_owned());
                push_param(&param, mpd_query, state, &mut out)?;
            }
        }
    }
    Ok(out)
}

fn mpd_level(mpd: &Mpd) -> Level<'_> {
    Level {
        params: &mpd.request_params,
        essential: &mpd.essential_properties,
        supplemental: &mpd.supplemental_properties,
    }
}

fn period_level(period: &Period) -> Level<'_> {
    Level {
        params: &period.request_params,
        essential: &period.essential_properties,
        supplemental: &period.supplemental_properties,
    }
}

/// The Annex I parameters for one Representation, the end point of a
/// Segment request (I.3.4.3).
///
/// # Errors
/// [`UrlQueryNotUnderstood`] for an unreadable template or a
/// `headerParamSource` this core does not implement.
pub fn request_params(
    mpd: &Mpd,
    period: &Period,
    set: &AdaptationSet,
    rep: &Representation,
    mpd_query: Option<&str>,
) -> Result<RequestParams, UrlQueryNotUnderstood> {
    collect(
        &[
            mpd_level(mpd),
            period_level(period),
            Level {
                params: &set.request_params,
                essential: &set.essential_properties,
                supplemental: &set.supplemental_properties,
            },
            Level {
                params: &rep.request_params,
                essential: &rep.essential_properties,
                supplemental: &rep.supplemental_properties,
            },
        ],
        mpd_query,
        &no_state,
    )
}

/// The Annex I parameters whose end point is the MPD level: MPD requests
/// (Table I.4 `mpd`), whose concatenation ends at the MPD (I.3.4.3).
///
/// # Errors
/// As [`request_params`].
pub fn mpd_request_params(
    mpd: &Mpd,
    mpd_query: Option<&str>,
) -> Result<RequestParams, UrlQueryNotUnderstood> {
    collect(&[mpd_level(mpd)], mpd_query, &no_state)
}

/// The Annex I parameters whose end point is a Period: the request for the
/// MPD a Linked Period imports (Table I.4 `mpdlink`).
///
/// # Errors
/// As [`request_params`].
pub fn period_request_params(
    mpd: &Mpd,
    period: &Period,
    mpd_query: Option<&str>,
) -> Result<RequestParams, UrlQueryNotUnderstood> {
    collect(
        &[mpd_level(mpd), period_level(period)],
        mpd_query,
        &no_state,
    )
}

/// The `finalQueryString` (I.3.5) of the first MPD-level `RequestParam` or
/// `ExtUrlQueryInfo` whose `@includeInRequests` names `include`, a URN
/// request type such as `urn:mpeg:dash:cmcd#sid` (Annex K Table K.8).
#[must_use]
pub(crate) fn mpd_final_query_for(
    mpd: &Mpd,
    include: &str,
    mpd_query: Option<&str>,
) -> Option<String> {
    let level = mpd_level(mpd);
    level
        .params
        .iter()
        .chain(level.descriptors().flat_map(|d| d.request_params.iter()))
        .find(|p| {
            p.include_in_requests
                .as_deref()
                .is_some_and(|t| t.split_whitespace().any(|k| k == include))
        })
        .and_then(|p| final_query(&p.query, mpd_query, &no_state).ok())
        .filter(|q| !q.is_empty())
}

/// The Annex I parameters of a request for an alternative MPD (Table I.4
/// `altmpd`, 5.16): the hierarchy ends at the `EventStream` that carries the
/// Alternative MPD event, whose `RequestParam` children apply after the MPD
/// and Period levels (I.3.4.3). `state` answers the `urn:mpeg:dash:state:`
/// identifiers, such as `execution-delta#<id>` (I.4.2).
///
/// # Errors
/// As [`request_params`].
pub fn alternative_mpd_request_params(
    mpd: &Mpd,
    period: &Period,
    stream: &broadcast_dash::EventStream,
    mpd_query: Option<&str>,
    state: &State<'_>,
) -> Result<RequestParams, UrlQueryNotUnderstood> {
    collect(
        &[
            mpd_level(mpd),
            period_level(period),
            Level {
                params: &stream.request_params,
                essential: &stream.essential_properties,
                supplemental: &stream.supplemental_properties,
            },
        ],
        mpd_query,
        state,
    )
}
