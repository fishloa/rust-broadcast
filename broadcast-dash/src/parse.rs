//! MPD element tree to typed model (ISO/IEC 23009-1 clause 5.3, Annex B).

use std::time::Duration;

use broadcast_common::xml::{Elem, Namespace, read_tree};
use broadcast_core::ParseWith;
use broadcast_core::timescale::Timescale;

use crate::descriptors::XLINK_RESOLVE_TO_ZERO;
use crate::duration::parse_iso8601_duration;
use crate::error::{Limit, MpdError, Unsupported};
use crate::limits::Limits;
use crate::model::*;
use crate::utc_timing::UtcScheme;
use crate::xs_datetime::parse_xs_datetime;

const PROFILE_SEPARATOR: char = ',';
pub(crate) const INFINITY_TOKEN: &str = "INF";
pub(crate) const NEGATIVE_INFINITY_TOKEN: &str = "-INF";
const MAX_START_WITH_SAP: u8 = 6;
const NS_MPD_ROOT: &str = "MPD";

/// ISO/IEC 23009-1 clause 5.3.1 / Annex B: the MPD schema namespace.
pub const NS_MPD: &str = "urn:mpeg:dash:schema:mpd:2011";
/// ETSI TS 103 285 clause 10.8.2: DVB DASH extension namespace.
pub const NS_DVB: &str = "urn:dvb:dash:dash-extensions:2014-1";
/// ISO/IEC 23001-7: `cenc` attribute namespace (`cenc:default_KID`).
pub const NS_CENC: &str = "urn:mpeg:cenc:2013";
/// XLink namespace of `@xlink:href`/`@xlink:actuate` (5.5.3).
pub const NS_XLINK: &str = "http://www.w3.org/1999/xlink";
/// ISO/IEC 23009-1 Annex I.2: URL parameter namespace.
pub const NS_URLPARAM: &str = "urn:mpeg:dash:schema:urlparam:2014";

/// The namespaces the model reads; anything else is [`Ns::Other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ns {
    /// No namespace.
    None,
    /// The MPD schema namespace ([`NS_MPD`]).
    Mpd,
    /// The DVB DASH extensions namespace ([`NS_DVB`]).
    Dvb,
    /// The `cenc` attribute namespace ([`NS_CENC`]).
    Cenc,
    /// The XLink namespace ([`NS_XLINK`]).
    Xlink,
    /// The URL parameter namespace ([`NS_URLPARAM`]).
    UrlParam,
    /// Any other namespace.
    Other,
}

impl Namespace for Ns {
    const TARGET: Self = Self::Mpd;
    const NONE: Self = Self::None;

    fn classify(uri: &str) -> Self {
        match uri {
            NS_MPD => Self::Mpd,
            NS_DVB => Self::Dvb,
            NS_CENC => Self::Cenc,
            NS_XLINK => Self::Xlink,
            NS_URLPARAM => Self::UrlParam,
            _ => Self::Other,
        }
    }

    fn keeps_uri(self) -> bool {
        false
    }
}

fn invalid(what: &'static str, detail: impl Into<String>) -> MpdError {
    MpdError::Invalid {
        what,
        detail: detail.into(),
    }
}

fn opt_str(e: &Elem<Ns>, name: &str) -> Option<String> {
    e.attr(name).map(str::to_owned)
}

fn opt_parse<T: core::str::FromStr>(
    e: &Elem<Ns>,
    name: &'static str,
) -> Result<Option<T>, MpdError> {
    match e.attr(name) {
        None => Ok(None),
        Some(v) => v
            .trim()
            .parse::<T>()
            .map(Some)
            .map_err(|_| invalid(name, v)),
    }
}

fn opt_u64(e: &Elem<Ns>, name: &'static str) -> Result<Option<u64>, MpdError> {
    opt_parse(e, name)
}

fn opt_u32(e: &Elem<Ns>, name: &'static str) -> Result<Option<u32>, MpdError> {
    opt_parse(e, name)
}

fn opt_timescale(e: &Elem<Ns>) -> Result<Option<Timescale>, MpdError> {
    opt_u32(e, "timescale")?
        .map(|v| {
            Timescale::try_new(v).map_err(|_| invalid("timescale", "must be greater than zero"))
        })
        .transpose()
}

fn opt_i64(e: &Elem<Ns>, name: &'static str) -> Result<Option<i64>, MpdError> {
    opt_parse(e, name)
}

fn positive_u64(e: &Elem<Ns>, name: &'static str) -> Result<Option<u64>, MpdError> {
    match opt_u64(e, name)? {
        Some(0) => Err(invalid(name, "must be greater than zero")),
        other => Ok(other),
    }
}

fn parse_bool(name: &'static str, v: &str) -> Result<bool, MpdError> {
    match v.trim() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        other => Err(invalid(name, other)),
    }
}

fn opt_bool(e: &Elem<Ns>, name: &'static str) -> Result<Option<bool>, MpdError> {
    e.attr(name).map(|v| parse_bool(name, v)).transpose()
}

fn opt_f64(e: &Elem<Ns>, name: &'static str) -> Result<Option<f64>, MpdError> {
    let Some(v) = e.attr(name) else {
        return Ok(None);
    };
    let v = v.trim();
    if v == INFINITY_TOKEN {
        return Ok(Some(f64::INFINITY));
    }
    if v == NEGATIVE_INFINITY_TOKEN {
        return Ok(Some(f64::NEG_INFINITY));
    }
    match v.parse::<f64>() {
        Ok(x) if x.is_finite() => Ok(Some(x)),
        _ => Err(invalid(name, v)),
    }
}

fn opt_duration(e: &Elem<Ns>, name: &'static str) -> Result<Option<Duration>, MpdError> {
    e.attr(name)
        .map(|v| parse_iso8601_duration(v).map_err(|_| invalid(name, v)))
        .transpose()
}

fn opt_time(e: &Elem<Ns>, name: &'static str) -> Result<Option<jiff::Timestamp>, MpdError> {
    e.attr(name)
        .map(|v| {
            parse_xs_datetime(v)
                .map(|t| t.unix)
                .map_err(|_| invalid(name, v))
        })
        .transpose()
}

pub(crate) fn parse_range(name: &'static str, v: &str) -> Result<ByteRangeSpec, MpdError> {
    let v = v.trim();
    let (first, last) = v.split_once('-').ok_or_else(|| invalid(name, v))?;
    let first = first.parse::<u64>().map_err(|_| invalid(name, v))?;
    let last = if last.is_empty() {
        None
    } else {
        Some(last.parse::<u64>().map_err(|_| invalid(name, v))?)
    };
    if let Some(l) = last
        && l < first
    {
        return Err(invalid(name, v));
    }
    Ok(ByteRangeSpec { first, last })
}

fn opt_range(e: &Elem<Ns>, name: &'static str) -> Result<Option<ByteRangeSpec>, MpdError> {
    e.attr(name).map(|v| parse_range(name, v)).transpose()
}

fn xlink(e: &Elem<Ns>) -> Result<Option<Xlink>, MpdError> {
    let Some(href) = e.attr_in(Ns::Xlink, "href") else {
        return Ok(None);
    };
    let actuate = match e.attr_in(Ns::Xlink, "actuate") {
        None | Some("onRequest") => Actuate::OnRequest,
        Some("onLoad") => Actuate::OnLoad,
        Some(other) => return Err(invalid("xlink:actuate", other)),
    };
    Ok(Some(Xlink {
        href: href.to_owned(),
        actuate,
    }))
}

fn is_resolve_to_zero(x: &Option<Xlink>) -> bool {
    x.as_ref().is_some_and(|x| x.href == XLINK_RESOLVE_TO_ZERO)
}

struct Ctx<'a> {
    limits: &'a Limits,
    features: MpdFeatures,
}

fn check_count(count: usize, max: usize, limit: Limit) -> Result<(), MpdError> {
    if count > max {
        Err(MpdError::TooLarge { limit, max })
    } else {
        Ok(())
    }
}

fn url_query_info(q: &Elem<Ns>) -> Result<UrlQueryInfo, MpdError> {
    Ok(UrlQueryInfo {
        use_mpd_url_query: opt_bool(q, "useMPDUrlQuery")?.unwrap_or(false),
        query_string: opt_str(q, "queryString"),
        query_template: opt_str(q, "queryTemplate"),
    })
}

fn descriptor(e: &Elem<Ns>) -> Result<Descriptor, MpdError> {
    let scheme_id_uri = e
        .attr("schemeIdUri")
        .ok_or_else(|| invalid("schemeIdUri", format!("missing on {}", e.name)))?
        .to_owned();
    let url_query = e
        .children
        .iter()
        .find(|c| c.ns == Ns::UrlParam && c.name == "UrlQueryInfo")
        .map(url_query_info)
        .transpose()?;
    let pssh = e
        .children
        .iter()
        .find(|c| c.ns == Ns::Cenc && c.name == "pssh")
        .map(|c| c.text.trim().to_owned());
    let mut request_params = Vec::new();
    for child in &e.children {
        let header = match child.name.as_str() {
            "ExtUrlQueryInfo" => None,
            "ExtHttpHeaderInfo" => Some("MPEG-DASH-Param".to_owned()),
            _ => continue,
        };
        request_params.push(RequestParam {
            query: url_query_info(child)?,
            xlink: None,
            include_in_requests: opt_str(child, "includeInRequests"),
            header_param_source: opt_str(child, "headerParamSource"),
            same_origin_only: opt_bool(child, "sameOriginOnly")?,
            header,
        });
    }
    Ok(Descriptor {
        scheme_id_uri,
        value: opt_str(e, "value"),
        id: opt_str(e, "id"),
        default_kid: e.attr_in(Ns::Cenc, "default_KID").map(str::to_owned),
        pssh,
        request_params,
        url_query,
        sup_video_info: e
            .children
            .iter()
            .find(|c| c.name == SUP_VIDEO_INFO)
            .map(|c| SupVideoInfo {
                processing_info: opt_str(c, "processingInfo"),
            }),
        timescale: opt_timescale(e)?,
        presentation_time_offset: opt_u64(e, "presentationTimeOffset")?,
    })
}

fn descriptors(e: &Elem<Ns>, name: &str) -> Result<Vec<Descriptor>, MpdError> {
    e.children_named(name).map(descriptor).collect()
}

fn base_urls(e: &Elem<Ns>, ctx: &mut Ctx<'_>) -> Result<Vec<BaseUrl>, MpdError> {
    let mut out = Vec::new();
    for b in e.children_named("BaseURL") {
        check_count(out.len() + 1, ctx.limits.max_base_urls, Limit::BaseUrls)?;
        let ato = opt_f64(b, "availabilityTimeOffset")?;
        let complete = opt_bool(b, "availabilityTimeComplete")?;
        if ato.is_some() || complete == Some(false) {
            ctx.features.low_latency = true;
        }
        out.push(BaseUrl {
            url: b.text.trim().to_owned(),
            service_location: opt_str(b, "serviceLocation"),
            priority: dvb_u32(b, "priority")?,
            weight: dvb_u32(b, "weight")?,
            availability_time_offset: ato,
            availability_time_complete: complete,
            time_shift_buffer_depth: opt_duration(b, "timeShiftBufferDepth")?,
            byte_range: opt_str(b, "byteRange"),
            range_access: opt_bool(b, "rangeAccess")?,
        });
    }
    Ok(out)
}

fn dvb_u32(e: &Elem<Ns>, name: &'static str) -> Result<Option<u32>, MpdError> {
    e.attr_in(Ns::Dvb, name)
        .map(|v| v.trim().parse::<u32>().map_err(|_| invalid(name, v)))
        .transpose()
}

fn url_type(e: &Elem<Ns>) -> Result<UrlType, MpdError> {
    Ok(UrlType {
        source_url: opt_str(e, "sourceURL"),
        range: opt_range(e, "range")?,
    })
}

fn base_info(e: &Elem<Ns>, ctx: &mut Ctx<'_>) -> Result<BaseInfo, MpdError> {
    let ato = opt_f64(e, "availabilityTimeOffset")?;
    let complete = opt_bool(e, "availabilityTimeComplete")?;
    if ato.is_some() || complete == Some(false) {
        ctx.features.low_latency = true;
    }
    Ok(BaseInfo {
        timescale: opt_timescale(e)?,
        presentation_time_offset: opt_u64(e, "presentationTimeOffset")?,
        ept_delta: opt_i64(e, "eptDelta")?,
        pd_delta: opt_i64(e, "pdDelta")?,
        presentation_duration: opt_u64(e, "presentationDuration")?,
        time_shift_buffer_depth: opt_duration(e, "timeShiftBufferDepth")?,
        index_range: opt_range(e, "indexRange")?,
        index_range_exact: opt_bool(e, "indexRangeExact")?,
        availability_time_offset: ato,
        availability_time_complete: complete,
        initialization: e.child("Initialization").map(url_type).transpose()?,
        representation_index: e.child("RepresentationIndex").map(url_type).transpose()?,
    })
}

fn pattern(e: &Elem<Ns>) -> Result<Pattern, MpdError> {
    let id = opt_u64(e, "id")?.ok_or_else(|| invalid("Pattern@id", "missing"))?;
    let mut runs = Vec::new();
    for pe in e.children_named("P") {
        runs.push(PatternRun {
            d: opt_u64(pe, "d")?,
            r: opt_u64(pe, "r")?.unwrap_or(0),
            k: opt_u64(pe, "k")?,
            ssp: opt_u64(pe, "ssp")?,
        });
    }
    if runs.is_empty() {
        return Err(invalid("Pattern", "no P element"));
    }
    Ok(Pattern { id, runs })
}

fn timeline(e: &Elem<Ns>, ctx: &Ctx<'_>) -> Result<SegmentTimeline, MpdError> {
    let mut out = SegmentTimeline::default();
    for pe in e.children_named("Pattern") {
        let pattern = pattern(pe)?;
        if pattern.runs.iter().any(|r| r.ssp.is_some()) {
            out.unsupported = Some(Unsupported::NestedSegmentSequencePattern);
        } else if out.unsupported.is_none()
            && pattern.runs.iter().any(|r| r.k.is_some_and(|k| k > 1))
        {
            out.unsupported = Some(Unsupported::SegmentSequence);
        }
        out.patterns.push(pattern);
    }
    for s in e.children_named("S") {
        check_count(
            out.entries.len() + 1,
            ctx.limits.max_timeline_entries,
            Limit::TimelineEntries,
        )?;
        let d = opt_u64(s, "d")?;
        let p = opt_u64(s, "p")?;
        let ssp = opt_u64(s, "ssp")?;
        if d.is_none() && p.is_none() && ssp.is_none() {
            return Err(invalid("S@d", "none of @d, @p and @ssp is present"));
        }
        if d.is_some() && p.is_some() {
            return Err(invalid("S@p", "present together with @d"));
        }
        if d == Some(0) {
            return Err(invalid("S@d", "must be greater than zero"));
        }
        let k = opt_u64(s, "k")?;
        if out.unsupported.is_none() && (k.is_some_and(|k| k > 1) || ssp.is_some()) {
            out.unsupported = Some(Unsupported::SegmentSequence);
        }
        out.entries.push(TimelineEntry {
            t: opt_u64(s, "t")?,
            n: opt_u64(s, "n")?,
            d,
            r: opt_i64(s, "r")?.unwrap_or(0),
            k,
            p,
            p_e: opt_u64(s, "pE")?,
            ssp,
        });
    }
    Ok(out)
}

fn multi_info(e: &Elem<Ns>, ctx: &mut Ctx<'_>) -> Result<MultiInfo, MpdError> {
    Ok(MultiInfo {
        base: base_info(e, ctx)?,
        duration: positive_u64(e, "duration")?,
        start_number: opt_u64(e, "startNumber")?,
        end_number: opt_u64(e, "endNumber")?,
        k: opt_u64(e, "k")?,
        end_sub_number: opt_u64(e, "endSubNumber")?,
        tolerance: opt_parse(e, "tolerance")?,
        timeline: e
            .child("SegmentTimeline")
            .map(|t| timeline(t, ctx))
            .transpose()?,
        bitstream_switching: e.child("BitstreamSwitching").map(url_type).transpose()?,
    })
}

fn segment_layer(e: &Elem<Ns>, ctx: &mut Ctx<'_>) -> Result<SegmentLayer, MpdError> {
    let mut layer = SegmentLayer::default();
    let count = ["SegmentBase", "SegmentList", "SegmentTemplate"]
        .iter()
        .map(|n| e.children_named(n).count())
        .sum::<usize>();
    if count > 1 {
        return Err(invalid(
            "Segment information",
            format!(
                "more than one of SegmentBase/SegmentList/SegmentTemplate in {}",
                e.name
            ),
        ));
    }
    if let Some(b) = e.child("SegmentBase") {
        layer.base = Some(SegmentBase {
            info: base_info(b, ctx)?,
        });
    }
    if let Some(l) = e.child("SegmentList") {
        let mut urls = Vec::new();
        for u in l.children_named("SegmentURL") {
            check_count(
                urls.len() + 1,
                ctx.limits.max_segment_urls,
                Limit::SegmentUrls,
            )?;
            urls.push(SegmentUrl {
                media: opt_str(u, "media"),
                media_range: opt_range(u, "mediaRange")?,
                index: opt_str(u, "index"),
                index_range: opt_range(u, "indexRange")?,
            });
        }
        layer.list = Some(SegmentList {
            multi: multi_info(l, ctx)?,
            xlink: xlink(l)?,
            urls,
        });
    }
    if let Some(t) = e.child("SegmentTemplate") {
        layer.template = Some(SegmentTemplate {
            multi: multi_info(t, ctx)?,
            media: opt_str(t, "media"),
            index: opt_str(t, "index"),
            initialization: opt_str(t, "initialization"),
            bitstream_switching: opt_str(t, "bitstreamSwitching"),
        });
    }
    Ok(layer)
}

fn common(e: &Elem<Ns>) -> Result<CommonAttributes, MpdError> {
    Ok(CommonAttributes {
        profiles: opt_str(e, "profiles"),
        width: opt_u32(e, "width")?,
        height: opt_u32(e, "height")?,
        sar: opt_str(e, "sar"),
        frame_rate: opt_str(e, "frameRate"),
        audio_sampling_rate: opt_str(e, "audioSamplingRate"),
        mime_type: opt_str(e, "mimeType"),
        codecs: opt_str(e, "codecs"),
        max_playout_rate: opt_f64(e, "maxPlayoutRate")?,
        coding_dependency: opt_bool(e, "codingDependency")?,
    })
}

fn representation(e: &Elem<Ns>, ctx: &mut Ctx<'_>) -> Result<Representation, MpdError> {
    let id = e
        .attr("id")
        .ok_or_else(|| invalid("Representation@id", "missing"))?
        .to_owned();
    let bandwidth = opt_u64(e, "bandwidth")?
        .ok_or_else(|| invalid("Representation@bandwidth", format!("missing on {id}")))?;
    Ok(Representation {
        id,
        bandwidth,
        quality_ranking: opt_u32(e, "qualityRanking")?,
        dependency_ids: e
            .attr("dependencyId")
            .map(|v| v.split_ascii_whitespace().map(str::to_owned).collect())
            .unwrap_or_default(),
        common: common(e)?,
        base_urls: base_urls(e, ctx)?,
        request_params: request_params(e)?,
        segment: segment_layer(e, ctx)?,
        content_protections: descriptors(e, "ContentProtection")?,
        essential_properties: descriptors(e, "EssentialProperty")?,
        supplemental_properties: descriptors(e, "SupplementalProperty")?,
        audio_channel_configurations: descriptors(e, "AudioChannelConfiguration")?,
        inband_event_streams: descriptors(e, "InbandEventStream")?,
        producer_reference_times: producer_reference_times(e)?,
        resyncs: resyncs(e)?,
        segment_sequence_properties: segment_sequence_properties(e)?,
    })
}

fn conditional(name: &'static str, e: &Elem<Ns>) -> Result<bool, MpdError> {
    match e.attr(name) {
        None => Ok(false),
        Some(v) => match v.trim() {
            "true" => Ok(true),
            "false" => Ok(false),
            digits => digits
                .parse::<u64>()
                .map(|n| n != 0)
                .map_err(|_| invalid(name, digits)),
        },
    }
}

fn adaptation_set(e: &Elem<Ns>, ctx: &mut Ctx<'_>) -> Result<Option<AdaptationSet>, MpdError> {
    let link = xlink(e)?;
    if is_resolve_to_zero(&link) {
        return Ok(None);
    }
    let start_with_sap = sap_type(e, "startWithSAP")?;
    let mut representations = Vec::new();
    for r in e.children_named("Representation") {
        check_count(
            representations.len() + 1,
            ctx.limits.max_representations,
            Limit::Representations,
        )?;
        representations.push(representation(r, ctx)?);
    }
    Ok(Some(AdaptationSet {
        id: opt_u64(e, "id")?,
        group: opt_u64(e, "group")?,
        lang: opt_str(e, "lang"),
        content_type: opt_str(e, "contentType"),
        par: opt_str(e, "par"),
        min_bandwidth: opt_u32(e, "minBandwidth")?,
        max_bandwidth: opt_u32(e, "maxBandwidth")?,
        min_width: opt_u32(e, "minWidth")?,
        max_width: opt_u32(e, "maxWidth")?,
        min_height: opt_u32(e, "minHeight")?,
        max_height: opt_u32(e, "maxHeight")?,
        min_frame_rate: opt_str(e, "minFrameRate"),
        max_frame_rate: opt_str(e, "maxFrameRate"),
        segment_alignment: conditional("segmentAlignment", e)?,
        subsegment_alignment: conditional("subsegmentAlignment", e)?,
        subsegment_starts_with_sap: sap_type(e, "subsegmentStartsWithSAP")?,
        selection_priority: opt_u32(e, "selectionPriority")?,
        start_with_sap,
        bitstream_switching: opt_bool(e, "bitstreamSwitching")?,
        common: common(e)?,
        xlink: link,
        roles: descriptors(e, "Role")?,
        accessibilities: descriptors(e, "Accessibility")?,
        labels: labels(e, "Label")?,
        base_urls: base_urls(e, ctx)?,
        request_params: request_params(e)?,
        segment: segment_layer(e, ctx)?,
        content_protections: descriptors(e, "ContentProtection")?,
        essential_properties: descriptors(e, "EssentialProperty")?,
        supplemental_properties: descriptors(e, "SupplementalProperty")?,
        audio_channel_configurations: descriptors(e, "AudioChannelConfiguration")?,
        inband_event_streams: descriptors(e, "InbandEventStream")?,
        producer_reference_times: producer_reference_times(e)?,
        resyncs: resyncs(e)?,
        segment_sequence_properties: segment_sequence_properties(e)?,
        representations,
    }))
}

fn period(e: &Elem<Ns>, ctx: &mut Ctx<'_>) -> Result<Option<Period>, MpdError> {
    let link = xlink(e)?;
    if is_resolve_to_zero(&link) {
        return Ok(None);
    }
    let mut sets = Vec::new();
    for a in e.children_named("AdaptationSet") {
        check_count(
            sets.len() + 1,
            ctx.limits.max_adaptation_sets,
            Limit::AdaptationSets,
        )?;
        if let Some(set) = adaptation_set(a, ctx)? {
            sets.push(set);
        }
    }
    let mut event_streams = Vec::new();
    for s in e.children_named("EventStream") {
        event_streams.push(event_stream(s, ctx)?);
    }
    Ok(Some(Period {
        id: opt_str(e, "id"),
        start: opt_duration(e, "start")?,
        duration: opt_duration(e, "duration")?,
        min_buffer_time: opt_duration(e, "minBufferTime")?,
        bitstream_switching: opt_bool(e, "bitstreamSwitching")?.unwrap_or(false),
        xlink: link,
        base_urls: base_urls(e, ctx)?,
        request_params: request_params(e)?,
        segment: segment_layer(e, ctx)?,
        asset_identifier: e.child("AssetIdentifier").map(descriptor).transpose()?,
        event_streams,
        imported_mpd: e.child("ImportedMPD").map(imported_mpd).transpose()?,
        essential_properties: descriptors(e, "EssentialProperty")?,
        supplemental_properties: descriptors(e, "SupplementalProperty")?,
        service_descriptions: e
            .children_named("ServiceDescription")
            .map(service_description)
            .collect::<Result<Vec<_>, _>>()?,
        adaptation_sets: sets,
        preselections: e
            .children_named("Preselection")
            .map(preselection)
            .collect::<Result<Vec<_>, _>>()?,
    }))
}

/// `ImportedMPD` (ISO/IEC 23009-1:2026 5.3.2.6, Table 5).
fn imported_mpd(e: &Elem<Ns>) -> Result<ImportedMpd, MpdError> {
    Ok(ImportedMpd {
        url: e.text.trim().to_owned(),
        earliest_resolution_time_offset: opt_f64(e, "earliestResolutionTimeOffset")?,
    })
}

fn service_description(e: &Elem<Ns>) -> Result<ServiceDescription, MpdError> {
    Ok(ServiceDescription {
        id: opt_u64(e, "id")?,
        scopes: descriptors(e, "Scope")?,
        latencies: e
            .children_named("Latency")
            .map(latency)
            .collect::<Result<_, _>>()?,
        playback_rates: e
            .children_named("PlaybackRate")
            .map(|p| PlaybackRate {
                min: opt_str(p, "min"),
                max: opt_str(p, "max"),
            })
            .collect(),
        operating_qualities: e
            .children_named("OperatingQuality")
            .map(operating_quality)
            .collect::<Result<_, _>>()?,
        operating_bandwidths: e
            .children_named("OperatingBandwidth")
            .map(operating_bandwidth)
            .collect::<Result<_, _>>()?,
        content_steerings: e
            .children_named("ContentSteering")
            .map(content_steering)
            .collect::<Result<_, _>>()?,
        client_data_reportings: e
            .children_named("ClientDataReporting")
            .map(client_data_reporting)
            .collect::<Result<_, _>>()?,
        playback_restrictions: e
            .children_named("PlaybackRestrictions")
            .map(|r| {
                Ok(PlaybackRestrictions {
                    skip_after: opt_duration(r, "skipAfter")?,
                })
            })
            .collect::<Result<_, MpdError>>()?,
    })
}

fn latency(l: &Elem<Ns>) -> Result<Latency, MpdError> {
    Ok(Latency {
        target: opt_u64(l, "target")?,
        min: opt_u64(l, "min")?,
        max: opt_u64(l, "max")?,
        reference_id: opt_u32(l, "referenceId")?,
        quality_latencies: l
            .children_named("QualityLatency")
            .map(|q| {
                Ok(QualityLatency {
                    values: q
                        .text
                        .split_whitespace()
                        .map(|v| v.parse::<u32>().map_err(|_| invalid("QualityLatency", v)))
                        .collect::<Result<_, MpdError>>()?,
                    kind: opt_str(q, "type"),
                })
            })
            .collect::<Result<_, MpdError>>()?,
    })
}

fn operating_quality(q: &Elem<Ns>) -> Result<OperatingQuality, MpdError> {
    Ok(OperatingQuality {
        media_type: opt_str(q, "mediaType"),
        min: opt_u32(q, "min")?,
        max: opt_u32(q, "max")?,
        target: opt_u32(q, "target")?,
        kind: opt_str(q, "type"),
        max_difference: opt_u32(q, "maxDifference")?,
    })
}

fn operating_bandwidth(b: &Elem<Ns>) -> Result<OperatingBandwidth, MpdError> {
    Ok(OperatingBandwidth {
        media_type: opt_str(b, "mediaType"),
        min: opt_u32(b, "min")?,
        max: opt_u32(b, "max")?,
        target: opt_u32(b, "target")?,
    })
}

fn words(e: &Elem<Ns>, name: &str) -> Option<Vec<String>> {
    e.attr(name)
        .map(|v| v.split_whitespace().map(str::to_owned).collect())
}

fn client_data_reporting(c: &Elem<Ns>) -> Result<ClientDataReporting, MpdError> {
    Ok(ClientDataReporting {
        descriptor: descriptor(c)?,
        service_locations: words(c, "serviceLocations"),
        adaptation_sets: c
            .attr("adaptationSets")
            .map(|v| {
                v.split_whitespace()
                    .map(|id| id.parse::<u32>().map_err(|_| invalid("adaptationSets", id)))
                    .collect::<Result<_, _>>()
            })
            .transpose()?,
        cmcd_parameters: c
            .children_named("CMCDParameters")
            .map(|p| {
                Ok(CmcdParameters {
                    version: opt_u32(p, "version")?,
                    mode: opt_str(p, "mode"),
                    include_in_requests: words(p, "includeInRequests"),
                    keys: words(p, "keys").unwrap_or_default(),
                    content_id: opt_str(p, "contentID"),
                    session_id: opt_str(p, "sessionID"),
                })
            })
            .collect::<Result<_, MpdError>>()?,
    })
}

fn utc_timing(e: &Elem<Ns>) -> Result<UtcTiming, MpdError> {
    let scheme_id_uri = e
        .attr("schemeIdUri")
        .ok_or_else(|| invalid("schemeIdUri", "missing on UTCTiming"))?
        .to_owned();
    Ok(UtcTiming {
        scheme: UtcScheme::from_scheme_id_uri(&scheme_id_uri),
        scheme_id_uri,
        value: e.attr("value").unwrap_or_default().to_owned(),
        id: opt_str(e, "id"),
    })
}

fn sap_type(e: &Elem<Ns>, name: &'static str) -> Result<Option<u8>, MpdError> {
    opt_u32(e, name)?
        .map(|v| {
            u8::try_from(v)
                .ok()
                .filter(|v| *v <= MAX_START_WITH_SAP)
                .ok_or_else(|| invalid(name, "out of range"))
        })
        .transpose()
}

fn event(e: &Elem<Ns>) -> Result<StreamEvent, MpdError> {
    let status = match e.attr("status") {
        None => None,
        Some("none") => Some(EventStatus::None),
        Some("update") => Some(EventStatus::Update),
        Some("repeat") => Some(EventStatus::Repeat),
        Some(other) => return Err(invalid("Event@status", other)),
    };
    let unsupported = e
        .children
        .iter()
        .any(|c| {
            c.ns != Ns::Mpd
                || !matches!(
                    c.name.as_str(),
                    "SupplementalProperty"
                        | "EssentialProperty"
                        | "ServiceDescription"
                        | SELECTION_INFO
                        | INSERT_PRESENTATION
                        | REPLACE_PRESENTATION
                )
        })
        .then_some(Unsupported::EventXmlPayload);
    let (payload, unsupported) = match event_payload(e) {
        Ok(p) => (p, unsupported),
        Err(_) => (None, unsupported.or(Some(Unsupported::EventPayloadInvalid))),
    };
    Ok(StreamEvent {
        presentation_time: opt_u64(e, "presentationTime")?.unwrap_or(0),
        duration: opt_u64(e, "duration")?,
        id: opt_u64(e, "id")?,
        status,
        message_data: opt_str(e, "messageData"),
        text: e.text.trim().to_owned(),
        supplemental_properties: descriptors(e, "SupplementalProperty")?,
        essential_properties: descriptors(e, "EssentialProperty")?,
        service_descriptions: e
            .children_named("ServiceDescription")
            .map(service_description)
            .collect::<Result<Vec<_>, _>>()?,
        payload,
        unsupported,
    })
}

const SELECTION_INFO: &str = "SelectionInfo";
const INSERT_PRESENTATION: &str = "InsertPresentation";
const REPLACE_PRESENTATION: &str = "ReplacePresentation";
const SUP_VIDEO_INFO: &str = "SupVideoInfo";

fn event_payload(e: &Elem<Ns>) -> Result<Option<EventPayload>, MpdError> {
    let Some(c) = e.children.iter().find(|c| {
        c.ns == Ns::Mpd
            && matches!(
                c.name.as_str(),
                SELECTION_INFO | INSERT_PRESENTATION | REPLACE_PRESENTATION
            )
    }) else {
        return Ok(None);
    };
    Ok(Some(match c.name.as_str() {
        SELECTION_INFO => EventPayload::SelectionInfo(selection_info(c)?),
        INSERT_PRESENTATION => EventPayload::InsertPresentation(alternative_mpd(c)?),
        _ => EventPayload::ReplacePresentation(ReplacePresentation {
            alternative: alternative_mpd(c)?,
            return_offset: opt_u64(c, "returnOffset")?,
            clip: opt_bool(c, "clip")?,
            start_with_offset: opt_bool(c, "startWithOffset")?,
        }),
    }))
}

/// 5.16.5 Table 63. A document that names the MPD in `@url` instead of the
/// schema's `@uri` is read, and the attribute is recorded.
fn alternative_mpd(c: &Elem<Ns>) -> Result<AlternativeMpd, MpdError> {
    let (uri, uri_attribute) = match (
        c.attr(UriAttribute::Uri.name()),
        c.attr(UriAttribute::Url.name()),
    ) {
        (Some(u), _) => (u, UriAttribute::Uri),
        (None, Some(u)) => (u, UriAttribute::Url),
        (None, None) => {
            return Err(invalid(
                "AlternativeMPDEventType@uri",
                format!("missing on {}", c.name),
            ));
        }
    };
    Ok(AlternativeMpd {
        uri: uri.to_owned(),
        uri_attribute,
        earliest_resolution_time_offset: opt_u64(c, "earliestResolutionTimeOffset")?,
        service_description_id: opt_u32(c, "serviceDescriptionId")?,
        max_duration: opt_u64(c, "maxDuration")?,
        execute_once: opt_bool(c, "executeOnce")?,
        no_jump: opt_i64(c, "noJump")?,
        skip_after: opt_duration(c, "skipAfter")?,
        supplemental_properties: descriptors(c, "SupplementalProperty")?,
    })
}

fn content_encoding(c: &Elem<Ns>, name: &'static str) -> Result<Option<ContentEncoding>, MpdError> {
    match c.attr(name) {
        None => Ok(None),
        Some(v) if v == ContentEncoding::Base64.name() => Ok(Some(ContentEncoding::Base64)),
        Some(other) => Err(invalid(name, other)),
    }
}

/// Annex L.3.4.2/L.3.4.3, Annex B `SelectionInfoType`/`SelectionType`.
fn selection_info(c: &Elem<Ns>) -> Result<SelectionInfo, MpdError> {
    Ok(SelectionInfo {
        selection_info: opt_str(c, "selectionInfo"),
        contact_url: c
            .attr("contactURL")
            .ok_or_else(|| invalid("SelectionInfo@contactURL", "missing"))?
            .to_owned(),
        selections: c
            .children_named("Selection")
            .map(|s| {
                Ok(Selection {
                    data_encoding: content_encoding(s, "dataEncoding")?,
                    parameter: s
                        .attr("parameter")
                        .ok_or_else(|| invalid("Selection@parameter", "missing"))?
                        .to_owned(),
                    data: opt_str(s, "data"),
                })
            })
            .collect::<Result<_, MpdError>>()?,
    })
}

fn event_stream(e: &Elem<Ns>, ctx: &mut Ctx<'_>) -> Result<EventStream, MpdError> {
    Ok(EventStream {
        xlink: xlink(e)?,
        scheme_id_uri: e
            .attr("schemeIdUri")
            .ok_or_else(|| invalid("schemeIdUri", "missing on EventStream"))?
            .to_owned(),
        value: opt_str(e, "value"),
        timescale: opt_timescale(e)?,
        presentation_time_offset: opt_u64(e, "presentationTimeOffset")?,
        events: e
            .children_named("Event")
            .map(event)
            .collect::<Result<Vec<_>, _>>()?,
        base_urls: base_urls(e, ctx)?,
        request_params: e
            .children_named("RequestParam")
            .map(request_param)
            .collect::<Result<Vec<_>, _>>()?,
        essential_properties: descriptors(e, "EssentialProperty")?,
        supplemental_properties: descriptors(e, "SupplementalProperty")?,
    })
}

fn request_param(e: &Elem<Ns>) -> Result<RequestParam, MpdError> {
    Ok(RequestParam {
        query: url_query_info(e)?,
        xlink: xlink(e)?,
        include_in_requests: opt_str(e, "includeInRequests"),
        header_param_source: opt_str(e, "headerParamSource"),
        same_origin_only: opt_bool(e, "sameOriginOnly")?,
        header: opt_str(e, "header"),
    })
}

fn producer_reference_time(e: &Elem<Ns>) -> Result<ProducerReferenceTime, MpdError> {
    let kind = match e.attr("type") {
        None | Some("encoder") => ProducerReferenceKind::Encoder,
        Some("captured") => ProducerReferenceKind::Captured,
        Some("application") => ProducerReferenceKind::Application,
        Some(other) => return Err(invalid("ProducerReferenceTime@type", other)),
    };
    Ok(ProducerReferenceTime {
        id: opt_u32(e, "id")?.ok_or_else(|| invalid("ProducerReferenceTime@id", "missing"))?,
        inband: opt_bool(e, "inband")?.unwrap_or(false),
        kind,
        application_scheme: opt_str(e, "applicationScheme"),
        wall_clock_time: e
            .attr("wallClockTime")
            .ok_or_else(|| invalid("ProducerReferenceTime@wallClockTime", "missing"))?
            .to_owned(),
        presentation_time: opt_u64(e, "presentationTime")?
            .ok_or_else(|| invalid("ProducerReferenceTime@presentationTime", "missing"))?,
        utc_timing: e.child("UTCTiming").map(utc_timing).transpose()?,
    })
}

fn producer_reference_times(e: &Elem<Ns>) -> Result<Vec<ProducerReferenceTime>, MpdError> {
    e.children_named("ProducerReferenceTime")
        .map(producer_reference_time)
        .collect()
}

fn request_params(e: &Elem<Ns>) -> Result<Vec<RequestParam>, MpdError> {
    e.children_named("RequestParam")
        .map(request_param)
        .collect()
}

fn segment_sequence_properties(e: &Elem<Ns>) -> Result<Vec<SegmentSequenceProperties>, MpdError> {
    e.children_named("SegmentSequenceProperties")
        .map(|c| {
            let cadence = opt_u32(c, "cadence")?.unwrap_or(1);
            if cadence == 0 {
                return Err(invalid(
                    "SegmentSequenceProperties@cadence",
                    "must be at least 1",
                ));
            }
            Ok(SegmentSequenceProperties {
                cadence,
                sap_type: sap_type(c, "sapType")?.unwrap_or(0),
                event: opt_bool(c, "event")?.unwrap_or(true),
                alignment: c
                    .attr("alignment")
                    .map(|v| v.split_ascii_whitespace().map(str::to_owned).collect())
                    .unwrap_or_default(),
            })
        })
        .collect()
}

fn resyncs(e: &Elem<Ns>) -> Result<Vec<Resync>, MpdError> {
    e.children_named("Resync")
        .map(|r| {
            Ok(Resync {
                kind: sap_type(r, "type")?.unwrap_or(0),
                dt: opt_u32(r, "dT")?,
                d_imax: opt_f64(r, "dImax")?,
                d_imin: opt_f64(r, "dImin")?,
                marker: opt_bool(r, "marker")?.unwrap_or(false),
            })
        })
        .collect()
}

fn preselection(e: &Elem<Ns>) -> Result<Preselection, MpdError> {
    let order = match e.attr("order") {
        None => None,
        Some("undefined") => Some(PreselectionOrder::Undefined),
        Some("time-ordered") => Some(PreselectionOrder::TimeOrdered),
        Some("fully-ordered") => Some(PreselectionOrder::FullyOrdered),
        Some(other) => return Err(invalid("Preselection@order", other)),
    };
    let unsupported = e
        .children
        .iter()
        .any(|c| {
            c.ns == Ns::Mpd
                && matches!(
                    c.name.as_str(),
                    "Switching" | "RandomAccess" | "ContentPopularityRate"
                )
        })
        .then_some(Unsupported::RepresentationBaseChild);
    Ok(Preselection {
        id: opt_str(e, "id"),
        preselection_components: e
            .attr("preselectionComponents")
            .ok_or_else(|| invalid("Preselection@preselectionComponents", "missing"))?
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect(),
        lang: opt_str(e, "lang"),
        order,
        common: common(e)?,
        audio_channel_configurations: descriptors(e, "AudioChannelConfiguration")?,
        essential_properties: descriptors(e, "EssentialProperty")?,
        supplemental_properties: descriptors(e, "SupplementalProperty")?,
        accessibilities: descriptors(e, "Accessibility")?,
        roles: descriptors(e, "Role")?,
        ratings: descriptors(e, "Rating")?,
        viewpoints: descriptors(e, "Viewpoint")?,
        tag: opt_str(e, "tag"),
        selection_priority: opt_u32(e, "selectionPriority")?,
        start_with_sap: sap_type(e, "startWithSAP")?,
        scan_type: opt_str(e, "scanType"),
        segment_profiles: opt_str(e, "segmentProfiles"),
        container_profiles: opt_str(e, "containerProfiles"),
        maximum_sap_period: opt_f64(e, "maximumSAPPeriod")?,
        frame_packings: descriptors(e, "FramePacking")?,
        content_protections: descriptors(e, "ContentProtection")?,
        output_protection: e.child("OutputProtection").map(descriptor).transpose()?,
        inband_event_streams: descriptors(e, "InbandEventStream")?,
        group_labels: labels(e, "GroupLabel")?,
        labels: labels(e, "Label")?,
        producer_reference_times: producer_reference_times(e)?,
        resyncs: resyncs(e)?,
        segment_sequence_properties: segment_sequence_properties(e)?,
        unsupported,
    })
}

fn labels(e: &Elem<Ns>, name: &str) -> Result<Vec<Label>, MpdError> {
    e.children_named(name)
        .map(|l| {
            Ok(Label {
                id: opt_u32(l, "id")?.unwrap_or_default(),
                lang: opt_str(l, "lang"),
                text: l.text.trim().to_owned(),
            })
        })
        .collect()
}

fn patch_location(e: &Elem<Ns>) -> Result<PatchLocation, MpdError> {
    Ok(PatchLocation {
        url: e.text.trim().to_owned(),
        service_location: opt_str(e, "serviceLocation"),
        ttl: opt_f64(e, "ttl")?,
    })
}

fn content_steering(e: &Elem<Ns>) -> Result<ContentSteering, MpdError> {
    Ok(ContentSteering {
        url: e.text.trim().to_owned(),
        default_service_location: opt_str(e, "defaultServiceLocation"),
        query_before_start: opt_bool(e, "queryBeforeStart")?.unwrap_or(false),
        client_requirement: opt_bool(e, "clientRequirement")?,
    })
}

fn retains_inband_event_stream(periods: &[Period]) -> bool {
    periods.iter().any(|p| {
        p.preselections
            .iter()
            .any(|pre| !pre.inband_event_streams.is_empty())
            || p.adaptation_sets.iter().any(|a| {
                !a.inband_event_streams.is_empty()
                    || a.representations
                        .iter()
                        .any(|r| !r.inband_event_streams.is_empty())
            })
    })
}

fn params_resolve_to_zero(params: &[RequestParam]) -> bool {
    params.iter().any(|rp| is_resolve_to_zero(&rp.xlink))
}

fn retains_resolve_to_zero(mpd_params: &[RequestParam], periods: &[Period]) -> bool {
    params_resolve_to_zero(mpd_params)
        || periods.iter().any(|p| {
            is_resolve_to_zero(&p.xlink)
                || params_resolve_to_zero(&p.request_params)
                || layer_resolves_to_zero(&p.segment)
                || p.event_streams.iter().any(|es| {
                    is_resolve_to_zero(&es.xlink)
                        || es
                            .request_params
                            .iter()
                            .any(|rp| is_resolve_to_zero(&rp.xlink))
                })
                || p.adaptation_sets.iter().any(|a| {
                    is_resolve_to_zero(&a.xlink)
                        || params_resolve_to_zero(&a.request_params)
                        || layer_resolves_to_zero(&a.segment)
                        || a.representations.iter().any(|r| {
                            params_resolve_to_zero(&r.request_params)
                                || layer_resolves_to_zero(&r.segment)
                        })
                })
        })
}

fn layer_resolves_to_zero(layer: &SegmentLayer) -> bool {
    layer
        .list
        .as_ref()
        .is_some_and(|l| is_resolve_to_zero(&l.xlink))
}

fn retains_service_description(
    service_descriptions: &[ServiceDescription],
    periods: &[Period],
) -> bool {
    !service_descriptions.is_empty()
        || periods.iter().any(|p| {
            !p.service_descriptions.is_empty()
                || p.event_streams.iter().any(|es| {
                    es.events
                        .iter()
                        .any(|ev| !ev.service_descriptions.is_empty())
                })
        })
}

impl Mpd {
    /// Parse an MPD document and name what the model did not hold: every
    /// element and attribute present in the document and absent from
    /// [`Self::to_xml`]'s output of its model, as [`crate::Dropped`] names.
    ///
    /// # Errors
    /// As [`ParseWith::parse_with`].
    pub fn parse_with_dropped(
        bytes: &[u8],
        limits: &Limits,
    ) -> Result<(Self, Vec<crate::Dropped>), MpdError> {
        let root = read_tree::<Ns>(bytes, NS_MPD_ROOT, &limits.xml)?;
        let model = parse_root(&root, limits)?;
        let dropped = match model.to_xml() {
            Ok(xml) => match read_tree::<Ns>(xml.as_bytes(), NS_MPD_ROOT, &limits.xml) {
                Ok(written) => crate::dropped::diff(&root, &written),
                Err(_) => Vec::new(),
            },
            Err(_) => Vec::new(),
        };
        Ok((model, dropped))
    }
}

impl ParseWith<'_> for Mpd {
    type Limits = Limits;
    type Error = MpdError;

    /// Parse an MPD document under the caller's [`Limits`].
    ///
    /// # Errors
    /// [`MpdError`] for malformed XML, a non-MPD root, a schema violation the
    /// core relies on, an exceeded bound, or an out-of-scope presentation type.
    fn parse_with(bytes: &[u8], limits: &Limits) -> Result<Self, MpdError> {
        let root = read_tree::<Ns>(bytes, NS_MPD_ROOT, &limits.xml)?;
        parse_root(&root, limits)
    }
}

/// Parse an `MPD` element already read from its document.
pub(crate) fn parse_root(root: &Elem<Ns>, limits: &Limits) -> Result<Mpd, MpdError> {
    let mut ctx = Ctx {
        limits,
        features: MpdFeatures::default(),
    };
    let kind = match root.attr("type") {
        None | Some("static") => PresentationType::Static,
        Some("dynamic") => PresentationType::Dynamic,
        Some("list") => PresentationType::List,
        Some(other) => return Err(invalid("MPD@type", other)),
    };
    let mut periods = Vec::new();
    for p in root.children_named("Period") {
        check_count(periods.len() + 1, limits.max_periods, Limit::Periods)?;
        if let Some(period) = period(p, &mut ctx)? {
            periods.push(period);
        }
    }
    let utc_timings = root
        .children_named("UTCTiming")
        .map(utc_timing)
        .collect::<Result<Vec<_>, _>>()?;
    let base = base_urls(root, &mut ctx)?;
    let service_descriptions = root
        .children_named("ServiceDescription")
        .map(service_description)
        .collect::<Result<Vec<_>, _>>()?;
    let mut features = ctx.features;
    features.inband_event_stream = retains_inband_event_stream(&periods);
    features.service_description = retains_service_description(&service_descriptions, &periods);
    let mpd_params = request_params(root)?;
    features.xlink_resolve_to_zero = retains_resolve_to_zero(&mpd_params, &periods);
    Ok(Mpd {
        id: opt_str(root, "id"),
        profiles: root
            .attr("profiles")
            .map(|p| {
                p.split(PROFILE_SEPARATOR)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        kind,
        availability_start_time: opt_time(root, "availabilityStartTime")?,
        availability_end_time: opt_time(root, "availabilityEndTime")?,
        publish_time: opt_time(root, "publishTime")?,
        media_presentation_duration: opt_duration(root, "mediaPresentationDuration")?,
        minimum_update_period: opt_duration(root, "minimumUpdatePeriod")?,
        min_buffer_time: opt_duration(root, "minBufferTime")?,
        time_shift_buffer_depth: opt_duration(root, "timeShiftBufferDepth")?,
        suggested_presentation_delay: opt_duration(root, "suggestedPresentationDelay")?,
        max_segment_duration: opt_duration(root, "maxSegmentDuration")?,
        max_subsegment_duration: opt_duration(root, "maxSubsegmentDuration")?,
        base_urls: base,
        locations: root
            .children_named("Location")
            .map(|l| Location {
                url: l.text.trim().to_owned(),
                service_location: opt_str(l, "serviceLocation"),
            })
            .collect(),
        request_params: mpd_params,
        patch_locations: root
            .children_named("PatchLocation")
            .map(patch_location)
            .collect::<Result<Vec<_>, _>>()?,
        service_descriptions,
        utc_timings,
        essential_properties: descriptors(root, "EssentialProperty")?,
        supplemental_properties: descriptors(root, "SupplementalProperty")?,
        content_steering: root
            .child("ContentSteering")
            .map(content_steering)
            .transpose()?,
        periods,
        features,
    })
}
