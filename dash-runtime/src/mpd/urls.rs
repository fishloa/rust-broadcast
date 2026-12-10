//! BaseURL alternates and URL resolution (ISO/IEC 23009-1 5.6).
//!
//! Resolution is RFC 3986 5.2 through [`crate::mpd::base_url::resolve_chain`]
//! (which also rejects control characters), never string concatenation
//! (5.6.4 informative note). Alternates (5.6.5) are ordered by DVB `@priority`
//! (ETSI TS 103 285 10.8.2.1, default 1) then document order; `@weight` is
//! parsed but not used, because weighted random choice needs a random source
//! and this core is deterministic.

use url::Url;

use broadcast_dash::descriptors::SCHEME_URLPARAM;
use broadcast_dash::{
    AdaptationSet, BaseUrl, Descriptor, Mpd, Period, Representation, RequestParam, UrlQueryInfo,
};

/// ETSI TS 103 285 10.8.2.1: the `@dvb:priority` default.
pub const DEFAULT_BASE_PRIORITY: u32 = 1;
const QUERY_SEPARATOR: char = '&';
const QUERY_PART_TEMPLATE: &str = "$querypart$";

/// One way of reaching the content: a chain of `BaseURL` texts, one per
/// level that declared any, outermost first.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct BaseCandidate {
    /// The `BaseURL` texts, outermost first.
    pub chain: Vec<String>,
    /// `@serviceLocation` of the innermost entry.
    pub service_location: Option<String>,
    /// `@dvb:priority` of the innermost entry (default 1).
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

/// The candidate locations for the `levels` of base URLs (MPD, Period,
/// AdaptationSet, Representation; a level without `BaseURL` is skipped), best
/// first. Candidates sharing a `@serviceLocation` pair up across levels;
/// otherwise a level's alternates extend the best candidate above. At most
/// `max_candidates` are kept per level.
#[must_use]
pub fn base_candidates(levels: &[&[BaseUrl]], max_candidates: usize) -> Vec<BaseCandidate> {
    let mut candidates = vec![BaseCandidate::root()];
    for level in levels.iter().filter(|l| !l.is_empty()) {
        let mut ordered: Vec<&BaseUrl> = level.iter().collect();
        ordered.sort_by_key(|b| b.priority.unwrap_or(DEFAULT_BASE_PRIORITY));
        let mut next = Vec::with_capacity(ordered.len());
        for b in ordered {
            let parent = candidates
                .iter()
                .find(|c| c.service_location.is_some() && c.service_location == b.service_location)
                .unwrap_or(&candidates[0]);
            let mut chain = parent.chain.clone();
            chain.push(b.url.clone());
            next.push(BaseCandidate {
                chain,
                service_location: b.service_location.clone(),
                priority: b.priority.unwrap_or(DEFAULT_BASE_PRIORITY),
                availability_time_offset_s: parent.availability_time_offset_s
                    + b.availability_time_offset.unwrap_or(0.0),
            });
            if next.len() >= max_candidates {
                break;
            }
        }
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

fn level_query(
    descriptors: &[&[Descriptor]],
    mpd_query: Option<&str>,
    out: &mut Vec<String>,
) -> Result<(), UrlQueryNotUnderstood> {
    for list in descriptors {
        for d in list.iter().filter(|d| d.scheme_id_uri == SCHEME_URLPARAM) {
            let Some(info) = d.url_query.as_ref() else {
                continue;
            };
            if let Some(t) = &info.query_template
                && t != QUERY_PART_TEMPLATE
            {
                return Err(UrlQueryNotUnderstood);
            }
            push_query(info, mpd_query, out);
        }
    }
    Ok(())
}

fn push_query(info: &UrlQueryInfo, mpd_query: Option<&str>, out: &mut Vec<String>) {
    let mut parts: Vec<&str> = Vec::new();
    if info.use_mpd_url_query
        && let Some(q) = mpd_query.filter(|q| !q.is_empty())
    {
        parts.push(q);
    }
    if let Some(s) = info.query_string.as_deref().filter(|s| !s.is_empty()) {
        parts.push(s);
    }
    if !parts.is_empty() {
        out.push(parts.join(&QUERY_SEPARATOR.to_string()));
    }
}

/// The query to append to every Media Segment URL of `rep` (Annex I.2.3):
/// Representation level, then AdaptationSet, Period, MPD, joined with `&`.
///
/// `mpd_query` is the query of the MPD's own URL. `None` when no descriptor
/// asks for one. An `urn:mpeg:dash:urlparam:2016` property is not understood
/// (callers treat an essential one as dropping the Representation, a
/// supplemental one as ignored).
///
/// # Errors
/// [`UrlQueryNotUnderstood`] for a `@queryTemplate` other than `$querypart$`.
pub fn segment_url_query(
    mpd: &Mpd,
    period: &Period,
    set: &AdaptationSet,
    rep: &Representation,
    mpd_query: Option<&str>,
) -> Result<Option<String>, UrlQueryNotUnderstood> {
    let mut parts = Vec::new();
    level_query(
        &[&rep.essential_properties, &rep.supplemental_properties],
        mpd_query,
        &mut parts,
    )?;
    level_query(
        &[&set.essential_properties, &set.supplemental_properties],
        mpd_query,
        &mut parts,
    )?;
    level_query(
        &[
            &period.essential_properties,
            &period.supplemental_properties,
        ],
        mpd_query,
        &mut parts,
    )?;
    level_query(
        &[&mpd.essential_properties, &mpd.supplemental_properties],
        mpd_query,
        &mut parts,
    )?;
    if parts.is_empty() {
        Ok(None)
    } else {
        Ok(Some(parts.join(&QUERY_SEPARATOR.to_string())))
    }
}

/// Append `query` to `url`: `?` when it has none, `&` when it has one
/// (Annex I.2.3 step 4).
#[must_use]
pub fn append_query(url: &str, query: &str) -> String {
    let (base, fragment) = match url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (url, None),
    };
    let sep = if base.contains('?') {
        QUERY_SEPARATOR
    } else {
        '?'
    };
    let mut out = format!("{base}{sep}{query}");
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

/// Parameters Annex I attaches to a request (I.3.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct RequestParams {
    /// The final query string, appended to the request URL.
    pub query: Option<String>,
    /// Header name/value pairs, in hierarchical order (I.3.5.3).
    pub headers: Vec<(String, String)>,
    /// Request types `@includeInRequests` names.
    pub(crate) kinds: Vec<String>,
    /// Whether `@sameOriginOnly` was set.
    pub(crate) same_origin_only: bool,
}

impl RequestParams {
    /// Whether these parameters apply to a request of `kind` (I.3.6).
    #[must_use]
    pub fn includes(&self, kind: &str) -> bool {
        self.kinds.iter().any(|k| k == kind)
    }

    /// Drop parameters bound to another origin (`@sameOriginOnly`, I.3.2).
    #[must_use]
    pub fn for_origin(&self, target: &Url, mpd_url: &Url) -> Self {
        let mut out = self.clone();
        if self.same_origin_only && origin(target) != origin(mpd_url) {
            out.query = None;
            out.headers.clear();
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

/// Request types this core issues and therefore can parameterise (I.3.6).
const REQUEST_SEGMENT: &str = "segment";
const REQUEST_INIT: &str = "init";
const REQUEST_INDEX: &str = "index";
const PARAMETER_SEPARATOR: char = '&';
const HEADER_SEPARATOR: &str = ", ";
const DEFAULT_INCLUDE: &str = REQUEST_SEGMENT;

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

/// Substitute the Table I.2 identifiers of a query template, taking the last
/// value of a repeated parameter (I.2.3.3).
fn substitute_template(template: &str, initial: &str) -> String {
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
        if let Some(param) = name.strip_prefix("query:") {
            out.push_str(&lookup(param));
        } else if let Some(header) = name.strip_prefix("header:") {
            out.push_str(&lookup(header));
        } else {
            // An unknown scheme is replaced with an empty string (I.2.3.3).
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

fn initial_query(info: &UrlQueryInfo, mpd_query: Option<&str>) -> String {
    let mut parts = Vec::new();
    if info.use_mpd_url_query
        && let Some(q) = mpd_query.filter(|q| !q.is_empty())
    {
        parts.push(q.to_owned());
    }
    if let Some(q) = info.query_string.as_deref().filter(|q| !q.is_empty()) {
        parts.push(q.to_owned());
    }
    parts.join(&PARAMETER_SEPARATOR.to_string())
}

fn final_query(info: &UrlQueryInfo, mpd_query: Option<&str>) -> String {
    let initial = initial_query(info, mpd_query);
    let computed = substitute_template(&initial, mpd_query.unwrap_or_default());
    match info.query_template.as_deref() {
        Some(template) => substitute_template(template, &computed),
        None => computed,
    }
}

fn request_types(text: Option<&str>) -> Vec<String> {
    text.unwrap_or(DEFAULT_INCLUDE)
        .split_whitespace()
        .filter(|k| {
            matches!(
                *k,
                REQUEST_SEGMENT
                    | REQUEST_INIT
                    | REQUEST_INDEX
                    | "xlink"
                    | "mpd"
                    | "callback"
                    | "chaining"
                    | "fallback"
                    | "sbd"
                    | "steering"
                    | "mpdpatch"
                    | "altmpd"
                    | "mpdlink"
            )
        })
        .map(str::to_owned)
        .collect()
}

fn from_param(
    param: &RequestParam,
    mpd_query: Option<&str>,
    out: &mut RequestParams,
) -> Result<(), UrlQueryNotUnderstood> {
    let query = final_query(&param.query, mpd_query);
    if query.is_empty() {
        return Ok(());
    }
    if let Some(name) = &param.header {
        out.headers.push((
            name.clone(),
            query.replace(PARAMETER_SEPARATOR, HEADER_SEPARATOR),
        ));
    } else {
        out.query = Some(match out.query.take() {
            Some(previous) => format!("{previous}{PARAMETER_SEPARATOR}{query}"),
            None => query,
        });
    }
    Ok(())
}

/// The Annex I parameters for one Representation (I.3.4.3: hierarchical
/// order is Representation, AdaptationSet, Period, MPD; the MPD URL query is
/// appended first at each level).
///
/// # Errors
/// [`UrlQueryNotUnderstood`] for a `@queryTemplate` this core cannot read.
pub fn request_params(
    mpd: &Mpd,
    period: &Period,
    set: &AdaptationSet,
    rep: &Representation,
    mpd_query: Option<&str>,
) -> Result<RequestParams, UrlQueryNotUnderstood> {
    let mut out = RequestParams {
        kinds: request_types(None),
        ..RequestParams::default()
    };
    for group in [
        &rep.request_params[..],
        &set.request_params[..],
        &period.request_params[..],
        &mpd.request_params[..],
    ] {
        for param in group {
            if let Some(kinds) = Some(request_types(param.include_in_requests.as_deref())) {
                out.kinds = kinds;
            }
            out.same_origin_only |= param.same_origin_only.unwrap_or(false);
            from_param(param, mpd_query, &mut out)?;
        }
    }
    for group in [
        &rep.essential_properties[..],
        &rep.supplemental_properties[..],
        &set.essential_properties[..],
        &set.supplemental_properties[..],
        &period.essential_properties[..],
        &period.supplemental_properties[..],
        &mpd.essential_properties[..],
        &mpd.supplemental_properties[..],
    ] {
        for descriptor in group {
            if descriptor.scheme_id_uri == SCHEME_URLPARAM
                && let Some(info) = descriptor.url_query.as_ref()
            {
                let mut param = RequestParam::default();
                param.query = info.clone();
                out.kinds = request_types(None);
                from_param(&param, mpd_query, &mut out)?;
            }
            for param in &descriptor.request_params {
                out.kinds = request_types(param.include_in_requests.as_deref());
                out.same_origin_only |= param.same_origin_only.unwrap_or(false);
                from_param(param, mpd_query, &mut out)?;
            }
        }
    }
    Ok(out)
}
