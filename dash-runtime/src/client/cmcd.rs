//! CMCD reporting of the DASH client (ISO/IEC 23009-1:2026 Annex K.3.7,
//! K.4.2.7.2, Tables K.7, K.8, K.16, K.17; CTA-5004-B Request mode).
//!
//! The MPD signals CMCD with a `ClientDataReporting` descriptor of scheme
//! `urn:mpeg:dash:cta-5004:2023` in a `ServiceDescription` that applies to
//! every client (no `Scope`, Table K.10; a Scope-limited description, such
//! as one an event activates, K.6, is not applied). Its `CMCDParameters`
//! choose the transmission (`@mode`), the request types (`@includeInRequests`),
//! the reported keys (`@keys`) and the content and session identities.
//!
//! The client reports only what it knows: the object type, the encoded,
//! top and lowest bitrates of the requested Representation's set, the object
//! duration, the next object, the streaming format and stream type, the
//! identities and the version. Values only the host knows (buffer length,
//! throughput, play state, ...) come from
//! [`DashClient::set_cmcd_values`](super::DashClient::set_cmcd_values) and are
//! sent as the host gave them; a key the client derives itself is never taken
//! from the host. A key nobody knows is left out (CTA-5004-B section 3).
//!
//! `@keys` filters what is reported, except `v`: CTA-5004-B section 4.1
//! rule 9 makes it required from version 2, and without it a server reads
//! the payload as version 1. `ot` is left out for `index` requests and for
//! sets that are neither audio nor video (muxed, text), whose type the
//! client does not know; `br` goes on init and segment requests, `tb` and
//! `lb` only on segment requests, because Table 1 ties them to the object
//! type requested and an init is `i`.
//!
//! Only CMCD version 2 (CTA-5004-B) is written, always with `v=2`. For
//! `@version` 1 (the schema default) the client sends version 2 data all
//! the same, as CTA-5004-B's mixed-version rules allow a server to read
//! (owner decision 2026-12-11), and
//! [`Notice::CmcdVersion1AnsweredWithVersion2`](super::Notice::CmcdVersion1AnsweredWithVersion2)
//! says so. A payload that would hold `v` alone is not sent.

use broadcast_dash::{AdaptationSet, CmcdParameters, Mpd, PresentationType};
use url::Url;

use crate::cmcd::{CmcdKey, CmcdKeyName, CmcdPayload, CmcdValue, VERSION};
use crate::mpd::urls::{mpd_final_query_for, request_applies, request_types};
use crate::selection::{SetClass, classify};

/// Table K.8: the CMCD reporting scheme.
pub const SCHEME_CTA_5004: &str = "urn:mpeg:dash:cta-5004:2023";
/// Table K.8: the `@includeInRequests` type of a content-id `ExtUrlQueryInfo`.
pub const CID_REQUEST_TYPE: &str = "urn:mpeg:dash:cmcd#cid";
/// Table K.8: the `@includeInRequests` type of a session-id `ExtUrlQueryInfo`.
pub const SID_REQUEST_TYPE: &str = "urn:mpeg:dash:cmcd#sid";
/// Table K.8 `@mode` value for header transmission.
const MODE_HEADER: &str = "header";
/// ISO/IEC 23009-1:2026 §K.3.7 Table K.8: `contentId` and `sessionID` are
/// at most 64 characters.
const MAX_ID_CHARS: usize = 64;
const BITS_PER_KILOBIT: u64 = 1000;
/// Half of [`BITS_PER_KILOBIT`]: kbps are rounded to the nearest integer.
const KBPS_ROUNDING_BIAS: u64 = 500;

/// Whether CMCD travels as a query argument or in headers (Table K.8 `mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transmission {
    Query,
    Header,
}

/// The CMCD configuration the MPD signals, resolved once per MPD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CmcdPlan {
    transmission: Transmission,
    request_types: Vec<String>,
    keys: Vec<String>,
    adaptation_sets: Option<Vec<u32>>,
    service_locations: Option<Vec<String>>,
    content_id: Option<String>,
    session_id: Option<String>,
    stream_type: &'static str,
}

/// What the MPD says about CMCD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Signalled {
    None,
    Plan(Box<CmcdPlan>, bool),
}

fn valid_id(v: &str) -> bool {
    !v.is_empty()
        && v.chars().count() <= MAX_ID_CHARS
        && v.chars().all(|c| (' '..='~').contains(&c))
}

/// The stream type token of `st` (CTA-5004-B Table 1): `v` for a static
/// presentation, `l` for a dynamic one and `ll` for a dynamic one with
/// low-latency addressing.
fn stream_type(mpd: &Mpd) -> &'static str {
    match (mpd.kind, mpd.features.low_latency) {
        (PresentationType::Dynamic, true) => "ll",
        (PresentationType::Dynamic, false) => "l",
        _ => "v",
    }
}

/// Resolve the CMCD configuration of `mpd` (Annex K.3.7). `session_id` is
/// the UUID the host generated for the session (Table K.8 step 2).
pub(crate) fn plan(mpd: &Mpd, mpd_query: Option<&str>, session_id: Option<&str>) -> Signalled {
    for sd in mpd
        .service_descriptions
        .iter()
        .filter(|sd| sd.scopes.is_empty())
    {
        for cdr in sd
            .client_data_reportings
            .iter()
            .filter(|c| c.descriptor.scheme_id_uri == SCHEME_CTA_5004)
        {
            if let Some(p) = cdr.cmcd_parameters.first() {
                let upgraded = p.version.unwrap_or(1) < VERSION;
                return Signalled::Plan(
                    Box::new(build(mpd, mpd_query, session_id, cdr, p)),
                    upgraded,
                );
            }
        }
    }
    Signalled::None
}

fn build(
    mpd: &Mpd,
    mpd_query: Option<&str>,
    session_id: Option<&str>,
    cdr: &broadcast_dash::ClientDataReporting,
    p: &CmcdParameters,
) -> CmcdPlan {
    let include = p.include_in_requests.as_ref().map(|v| v.join(" "));
    let content_id =
        p.content_id.clone().filter(|v| valid_id(v)).or_else(|| {
            mpd_final_query_for(mpd, CID_REQUEST_TYPE, mpd_query).filter(|v| valid_id(v))
        });
    let session_id = p
        .session_id
        .clone()
        .filter(|v| valid_id(v))
        .or_else(|| mpd_final_query_for(mpd, SID_REQUEST_TYPE, mpd_query).filter(|v| valid_id(v)))
        .or_else(|| session_id.filter(|v| valid_id(v)).map(str::to_owned));
    CmcdPlan {
        transmission: if p.mode.as_deref() == Some(MODE_HEADER) {
            Transmission::Header
        } else {
            Transmission::Query
        },
        request_types: request_types(include.as_deref()),
        keys: p.keys.clone(),
        adaptation_sets: cdr.adaptation_sets.clone(),
        service_locations: cdr.service_locations.clone(),
        content_id,
        session_id,
        stream_type: stream_type(mpd),
    }
}

/// One request the client is about to issue, as CMCD sees it.
#[derive(Debug, Clone, Default)]
pub(crate) struct CmcdRequest<'a> {
    /// Table I.4 request type: `mpd`, `init`, `index` or `segment`.
    pub kind: &'static str,
    /// The AdaptationSet the object belongs to (none for the MPD).
    pub set: Option<&'a AdaptationSet>,
    /// `Representation@bandwidth`, bits per second.
    pub bandwidth: Option<u64>,
    /// `@serviceLocation` of the BaseURL the request resolved against.
    pub service_location: Option<&'a str>,
    /// Playback duration of the object.
    pub duration: Option<core::time::Duration>,
    /// The next object the client expects to request.
    pub next: Option<Url>,
}

fn kbps(bits: u64) -> i64 {
    i64::try_from(bits.saturating_add(KBPS_ROUNDING_BIAS) / BITS_PER_KILOBIT).unwrap_or(i64::MAX)
}

/// CTA-5004-B Table 1 `ot` token of a set the client plays.
fn object_token(set: &AdaptationSet) -> Option<&'static str> {
    match classify(set) {
        SetClass::Video => Some("v"),
        SetClass::Audio => Some("a"),
        _ => None,
    }
}

/// The keys the client derives itself; a host value for one is ignored.
const CLIENT_KEYS: &[CmcdKey] = &[
    CmcdKey::Ot,
    CmcdKey::Br,
    CmcdKey::Tb,
    CmcdKey::Lb,
    CmcdKey::D,
    CmcdKey::Nor,
    CmcdKey::Sf,
    CmcdKey::St,
    CmcdKey::Sid,
    CmcdKey::Cid,
    CmcdKey::V,
];

impl CmcdPlan {
    /// Whether this request reports CMCD at all (Tables K.7 and K.8).
    fn applies(&self, req: &CmcdRequest<'_>) -> bool {
        if !request_applies(&self.request_types, req.kind) {
            return false;
        }
        if let (Some(ids), Some(set)) = (&self.adaptation_sets, req.set)
            && !set
                .id
                .is_some_and(|id| ids.iter().any(|i| u64::from(*i) == id))
        {
            return false;
        }
        if let Some(locations) = &self.service_locations
            && req.set.is_some()
            && !req
                .service_location
                .is_some_and(|l| locations.iter().any(|x| x == l))
        {
            return false;
        }
        true
    }

    /// The payload for `req`, or `None` when this request reports nothing.
    pub(crate) fn payload(
        &self,
        req: &CmcdRequest<'_>,
        url: &Url,
        host: &CmcdPayload,
    ) -> Option<CmcdPayload> {
        if !self.applies(req) {
            return None;
        }
        let mut p = CmcdPayload::new();
        for (key, value) in host.members() {
            if let CmcdKeyName::Reserved(k) = key
                && k.header().is_some()
                && !CLIENT_KEYS.contains(k)
            {
                p.insert(*k, value.clone());
            }
        }
        let token = req.set.and_then(object_token);
        let object = match req.kind {
            "mpd" => Some("m"),
            "init" => Some("i"),
            "segment" => token,
            _ => None,
        };
        if let Some(ot) = object {
            p.insert(CmcdKey::Ot, CmcdValue::token(ot));
        }
        if let Some(bw) = req.bandwidth {
            p.insert(CmcdKey::Br, CmcdValue::list(vec![(kbps(bw), token)]));
        }
        if req.kind == "segment"
            && let Some(set) = req.set
        {
            let rates = set.representations.iter().map(|r| r.bandwidth);
            if let Some(top) = rates.clone().max() {
                p.insert(CmcdKey::Tb, CmcdValue::list(vec![(kbps(top), token)]));
            }
            if let Some(low) = rates.min() {
                p.insert(CmcdKey::Lb, CmcdValue::list(vec![(kbps(low), token)]));
            }
            if let Some(d) = req.duration {
                let ms = i64::try_from(d.as_millis()).unwrap_or(i64::MAX);
                p.insert(CmcdKey::D, CmcdValue::integer(ms));
            }
        }
        if let Some(next) = req.next.as_ref().and_then(|n| url.make_relative(n)) {
            p.insert(CmcdKey::Nor, CmcdValue::string_list(vec![next]));
        }
        p.insert(CmcdKey::Sf, CmcdValue::token("d"));
        p.insert(CmcdKey::St, CmcdValue::token(self.stream_type));
        if let Some(sid) = &self.session_id {
            p.insert(CmcdKey::Sid, CmcdValue::string(sid));
        }
        if let Some(cid) = &self.content_id {
            p.insert(CmcdKey::Cid, CmcdValue::string(cid));
        }
        p.insert(CmcdKey::V, CmcdValue::integer(i64::from(VERSION)));
        p.retain(|k| {
            *k == CmcdKeyName::Reserved(CmcdKey::V) || self.keys.iter().any(|x| x == k.as_str())
        });
        (p.members().len() > 1).then_some(p)
    }

    /// Attach the payload for `req` to the request.
    pub(crate) fn decorate(
        &self,
        req: &CmcdRequest<'_>,
        host: &CmcdPayload,
        url: &mut Url,
        headers: &mut Vec<(String, String)>,
    ) {
        let Some(p) = self.payload(req, url, host) else {
            return;
        };
        match self.transmission {
            Transmission::Query => p.append_to_url(url),
            Transmission::Header => {
                if let Ok(h) = p.to_headers() {
                    headers.extend(h);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mpd(params: &str) -> Mpd {
        let xml = format!(
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"dynamic\" availabilityStartTime=\"2026-01-01T00:00:00Z\" minBufferTime=\"PT1S\"><ServiceDescription id=\"1\"><ClientDataReporting schemeIdUri=\"urn:mpeg:dash:cta-5004:2023\"><CMCDParameters {params}/></ClientDataReporting></ServiceDescription><Period id=\"0\"><AdaptationSet id=\"3\" contentType=\"video\" mimeType=\"video/mp4\"><Representation id=\"a\" bandwidth=\"2000000\"/><Representation id=\"b\" bandwidth=\"500000\"/></AdaptationSet></Period></MPD>"
        );
        broadcast_core::ParseWith::parse_with(
            xml.as_bytes(),
            &broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Server),
        )
        .unwrap()
    }

    #[test]
    fn header_mode_shards_the_payload_over_the_table_1_headers() {
        let mpd = mpd("version=\"2\" mode=\"header\" keys=\"br tb ot sf st v bl\"");
        let Signalled::Plan(plan, _) = plan(&mpd, None, None) else {
            panic!()
        };
        let set = &mpd.periods[0].adaptation_sets[0];
        let req = CmcdRequest {
            kind: "segment",
            set: Some(set),
            bandwidth: Some(2_000_000),
            ..CmcdRequest::default()
        };
        let mut host = CmcdPayload::new();
        host.insert(CmcdKey::Bl, CmcdValue::list(vec![(4000, Some("v"))]));
        let mut url = Url::parse("http://x/seg.m4s").unwrap();
        let mut headers = Vec::new();
        plan.decorate(&req, &host, &mut url, &mut headers);
        assert_eq!(url.as_str(), "http://x/seg.m4s");
        assert_eq!(
            headers,
            [
                ("CMCD-Request".to_owned(), "bl=(4000;v)".to_owned()),
                (
                    "CMCD-Object".to_owned(),
                    "br=(2000;v),ot=v,tb=(2000;v)".to_owned()
                ),
                ("CMCD-Session".to_owned(), "sf=d,st=l,v=2".to_owned()),
            ]
        );
    }

    #[test]
    fn the_mpd_request_reports_object_type_m_and_no_bitrate() {
        let mpd = mpd("version=\"2\" includeInRequests=\"mpd\" keys=\"ot br v\"");
        let Signalled::Plan(plan, _) = plan(&mpd, None, None) else {
            panic!()
        };
        let req = CmcdRequest {
            kind: "mpd",
            ..CmcdRequest::default()
        };
        let url = Url::parse("http://x/a.mpd").unwrap();
        let p = plan.payload(&req, &url, &CmcdPayload::new()).unwrap();
        assert_eq!(p.to_string(), "ot=m,v=2");
    }

    #[test]
    fn an_overlong_or_unprintable_id_is_not_used() {
        assert!(valid_id("a"));
        assert!(!valid_id(""));
        assert!(!valid_id(&"x".repeat(MAX_ID_CHARS + 1)));
        assert!(!valid_id("a\u{1}"));
    }
}
