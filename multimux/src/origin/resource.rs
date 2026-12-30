//! The shared origin-level resource route: `init-*.mp4` / `seg-*.m4s` /
//! `part-*.m4s` byte serving, mounted **once per stream** by
//! [`crate::origin::router`] rather than per-`Output` — LL-HLS and DASH are
//! both fMP4/CMAF and reference the exact same bytes (resolved through the
//! route's shared [`hls_runtime::server::HlsOrigin`], the `ServedEgress`
//! every output's bytes resolve through — see [`crate::http`]), so serving
//! them per-output would duplicate the route (and previously caused an axum
//! panic: two `Output`s both mounting a `/:file` catch-all under the same
//! `/{stream}` nest — issue #663 P4's "multi-output nest collision" fix).
//!
//! Each [`crate::output::Output`] contributes only its manifest route(s)
//! (`master.m3u8`/`media.m3u8` for LL-HLS, `manifest.mpd` for DASH); this
//! module is the one thing every output shares.
//!
//! # Chunked-transfer whole-segment serving (issue #721)
//!
//! [`crate::output::ll_dash`]'s true low-latency DASH design addresses whole
//! segments (`seg-{track}-{seq}.m4s`, the same filenames
//! [`crate::output::dash`]'s regular MPD uses) but needs a segment's bytes to
//! start flowing *before* it closes. [`dynamic_file`] implements this: a
//! `seg-*.m4s` request that doesn't (yet) resolve to a closed segment falls
//! through to [`stream_in_progress_segment`], which re-fetches that
//! segment's `part-{track}-{seq}.{idx}.m4s` entries in order — the exact
//! bytes the route's `HlsOrigin` already produces for LL-HLS's own
//! preload-hint requests — and streams them as one HTTP
//! chunked-transfer-encoded response body, ending once a part index resolves
//! [`media_plane::egress::EgressResponse::NotFound`] (which only happens once
//! the segment has actually closed without that part, i.e. exactly the
//! segment's end). A genuinely future segment (nothing produced yet) blocks
//! the same bounded [`crate::http::BLOCKING_RELOAD_TIMEOUT`] on its first
//! part before giving up (404), mirroring the plain closed-segment/part
//! lookups below. LL-HLS itself never triggers this path: its playlist never
//! advertises an in-progress segment's whole-segment URI (RFC 8216bis
//! §4.4.4.9), so a well-behaved client never requests one.
//!
//! # One track of a resource
//!
//! `track-{track_id}-{name}` is the resource `{name}` with one of its tracks
//! ([`crate::origin::track`]): whole, in progress and of a replaced program
//! alike.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use broadcast_core::ids::TrackId;
use broadcast_hls::PartIndex;
use futures_util::stream;
use hls_runtime::server::{HlsBody, HlsOrigin, HlsRequest, InProgressSegment, ResourceFile};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::Trunk;

use crate::http::{self};
use crate::origin::limit;
use crate::origin::track;
use crate::route::{ProgramServing, RouteHandle};

pub(crate) const MP4_CONTENT_TYPE: &str = "video/mp4";

/// `Content-Type` for a whole MPEG-2 Transport Stream segment (a `ts_hls`
/// route's `seg-{track}-{seq}.ts`). RFC 3555 §4.3 registers `video/mp2t`
/// for MPEG-2 Transport Stream *data*, and a TS segment is exactly that —
/// serving it as `video/mp4` is a lie a strict player (or Apple's
/// `mediastreamvalidator`) rejects (audit run 7, W12).
pub(crate) const TS_CONTENT_TYPE: &str = "video/mp2t";

/// `Content-Type` for a fragmented-MP4 segment or part served with the `.m4s`
/// extension (Apple HLS authoring spec 10.4: `video/iso.segment`).
pub(crate) const ISO_SEGMENT_CONTENT_TYPE: &str = "video/iso.segment";

/// `Content-Type` for a WebVTT subtitle segment (`.vtt`), RFC 8216 §3.5 /
/// the `text/vtt` registration of W3C WebVTT.
pub(crate) const WEBVTT_CONTENT_TYPE: &str = "text/vtt";

/// The `Content-Type` a resource body must be served with, chosen from the
/// route's container AND the requested resource name (Apple HLS authoring
/// spec 10.4): MPEG-2 TS segments (`.ts`) are `video/mp2t`; fragmented-MP4
/// segments and parts (`.m4s`) are `video/iso.segment`; init segments
/// (`init-*.mp4`) and any other fMP4 resource are `video/mp4`.
///
/// `HlsBody::Resource` covers init segments too (`init-{track}.mp4`), but
/// a `MpegTs` container serves no init resource at all, so a resource on an
/// `MpegTs` route is a `.ts` segment in practice. Anything else falls back
/// to `video/mp4` for forward compatibility with a future container.
pub(crate) fn resource_content_type(container: transmux::Container, name: &str) -> &'static str {
    match container {
        transmux::Container::MpegTs => TS_CONTENT_TYPE,
        transmux::Container::WebVtt => WEBVTT_CONTENT_TYPE,
        _ if name.ends_with(".m4s") => ISO_SEGMENT_CONTENT_TYPE,
        _ => MP4_CONTENT_TYPE,
    }
}

/// Abuse bound for [`stream_in_progress_segment`]'s whole-segment number,
/// mirroring `hls_runtime::server::engine`'s own `ABUSE_MSN_FUTURE_BOUND`
/// (RFC 8216bis §6.2.5.2's abuse-prevention SHOULD, applied here to the
/// DASH-facing whole-segment lookup): a legitimate LL-DASH client only ever
/// requests the segment right after the one it already has, so a segment
/// number more than a few ahead of the current live edge is either a broken
/// client or abuse — reject it immediately (404) rather than tying up a
/// blocking-wait task and a connection slot for the full
/// [`BLOCKING_RELOAD_TIMEOUT`].
const SEGMENT_ABUSE_FUTURE_BOUND: u32 = 4;

/// RAII guard bumping/dropping [`crate::prometheus::ACTIVE_BLOCKING_REQUESTS`]
/// for the lifetime of a genuine blocking wait ([`crate::http::resolve_blocking`]'s
/// `on_enter_wait`, both here and in `output::hls`) — incremented on
/// construction, decremented on drop, so the gauge stays accurate even if the
/// awaited future is itself dropped (e.g. the client disconnects mid-wait),
/// not just on a normal return.
pub(crate) struct BlockingRequestGuard;

impl BlockingRequestGuard {
    pub(crate) fn new() -> Self {
        metrics::gauge!(crate::prometheus::ACTIVE_BLOCKING_REQUESTS).increment(1.0);
        BlockingRequestGuard
    }
}

impl Drop for BlockingRequestGuard {
    fn drop(&mut self) {
        metrics::gauge!(crate::prometheus::ACTIVE_BLOCKING_REQUESTS).decrement(1.0);
    }
}

/// Build the shared resource router for one stream: `GET /:file`, serving
/// `init-{track}.mp4` / `seg-{track}-{seq}.m4s` / `part-{track}-{seq}.{idx}.m4s`
/// via `route`'s `HlsOrigin`. Mounted once per stream by
/// [`crate::origin::router`], merged alongside every configured `Output`'s
/// manifest routes before the whole per-stream router is `.nest`ed — see
/// this module's docs.
///
/// `Cache-Control`/CORS headers are applied by the origin's shared
/// `add_response_headers` middleware (wrapping the *merged* per-stream
/// router, not this one alone), so every output's responses get the same
/// policy uniformly.
/// HTTP range requests (RFC 9110 section 13.1.5, 14.1-14.4, 15.3.7,
/// 15.5.17) are served through the shared helper in `crate::http`
/// (`range_response`, whose selection is
/// [`broadcast_net::range_request::select`]'s); the normative
/// transcription is
/// `private/specs-verified/hls/broadcast-hls/http-range-requests.md`.
pub(crate) fn router(route: Arc<RouteHandle>) -> Router {
    Router::new()
        .route("/{file}", get(dynamic_file).options(cors_preflight))
        .with_state(route)
}

/// `OPTIONS` preflight handler shared by every route this origin serves
/// (manifest and resource alike): browsers (hls.js/dash.js) send a CORS
/// preflight before the real `GET` for cross-origin requests with custom
/// headers. Returns `204 No Content` with no body; the origin's
/// `add_response_headers` middleware adds the actual
/// `Access-Control-Allow-*` headers to this response the same as every other
/// response.
pub(crate) async fn cors_preflight() -> StatusCode {
    StatusCode::NO_CONTENT
}

/// `GET /:file` — catch-all for the dynamic init/segment/part filenames
/// `route`'s `HlsOrigin` names (and the same filenames a DASH
/// `SegmentTemplate` references — see `crate::output::dash`).
///
/// A single catch-all (rather than three routes with per-filename literals)
/// because axum 0.7's `matchit`-based router cannot mix multiple params with
/// literal text in one path segment (e.g. `seg-:track-:seq.m4s`) — only one
/// param per segment is supported, capturing the whole segment. Parsing
/// `file` into a segment/part/init lookup — including the "block until a
/// preload-hinted part is produced" behaviour (RFC 8216bis §6.2.2, §6.3.1) —
/// is [`hls_runtime::server::HlsOrigin::resolve`]'s job; this handler
/// only drives the wait ([`http::resolve_blocking`]) and maps the outcome to
/// an HTTP response ([`http::into_response`]).
async fn dynamic_file(
    State(route): State<Arc<RouteHandle>>,
    headers: HeaderMap,
    Path(file): Path<String>,
) -> Response {
    let serving = match http::resolve_route_program(&route) {
        Ok(serving) => serving,
        Err(resp) => return *resp,
    };
    let (asked, name) = track::split_name(&file);
    let asked = asked.filter(|_| route.container() == transmux::Container::Fmp4);
    let file = if asked.is_some() {
        name.to_owned()
    } else {
        file
    };
    // Route to a sibling audio origin when the filename's leading track id
    // matches one of them (issue #1428 slice 2b).
    let mut container = route.container();
    let named_track = ResourceFile::parse(&file, container)
        .or_else(|| ResourceFile::parse(&file, transmux::Container::WebVtt))
        .map(|resource| resource.track_id());
    let (trunk, ll_hls) = if let Some(tid) = named_track
        && let Some(audio) = serving.audio_by_track(tid)
    {
        (audio.trunk.clone(), audio.origin.clone())
    } else if let Some(tid) = named_track
        && let Some(subtitle) = serving.subtitle_by_track(tid)
    {
        container = transmux::Container::WebVtt;
        (subtitle.trunk, subtitle.origin)
    } else {
        (serving.trunk(), serving.ll_hls())
    };
    let request = HlsRequest::Resource { name: file.clone() };
    let priority = ll_hls.http_priority(&request);
    let priority_value = header::HeaderValue::from_str(&format!("u={}", priority.urgency)).ok();
    let shed = Arc::new(parking_lot::Mutex::new(None));
    let shed_signal = Arc::new(tokio::sync::Notify::new());
    let on_enter_wait = {
        let (shed, shed_signal) = (Arc::clone(&shed), Arc::clone(&shed_signal));
        move || {
            if let Err(response) = limit::park() {
                *shed.lock() = Some(response);
                shed_signal.notify_one();
            }
            BlockingRequestGuard::new()
        }
    };
    let resp = tokio::select! {
        resp = http::resolve_blocking(
            &trunk,
            serving.warms(),
            &ll_hls,
            request.clone(),
            route.blocking_wait(),
            on_enter_wait,
        ) => resp,
        () = shed_signal.notified() => {
            if let Some(response) = shed.lock().take() {
                return *response;
            }
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    };
    let mut resp = match http::into_response(resp, StatusCode::NOT_FOUND, |body| {
        served_resource(
            &serving, &trunk, &ll_hls, &headers, body, container, &file, asked,
        )
    }) {
        // A resource that resolved NotFound might still be a whole-segment
        // filename the chunked-transfer path (issue #721) can serve while
        // its segment is still in progress -- try that before giving up.
        resp if resp.status() == StatusCode::NOT_FOUND => {
            if ll_hls.stream_in_progress_segment(&request).is_some()
                && let Err(shed) = limit::park()
            {
                return *shed;
            }
            if let Some(resp) = stream_in_progress_segment(
                Arc::clone(&serving),
                Arc::clone(&trunk),
                container,
                &file,
                asked,
                route.blocking_wait(),
            )
            .await
            {
                let mut resp = resp;
                if let Some(value) = priority_value.clone() {
                    resp.headers_mut().insert("priority", value);
                }
                return resp;
            }
            let mut resp =
                match retained_resource(&serving, &headers, &file, container, asked).await {
                    Some(resp) => resp,
                    None => StatusCode::NOT_FOUND.into_response(),
                };
            if let Some(value) = priority_value.clone() {
                resp.headers_mut().insert("priority", value);
            }
            resp
        }
        resp => resp,
    };
    if let Some(value) = priority_value {
        resp.headers_mut().insert("priority", value);
    }
    resp
}

/// `file` from a replaced program whose segments the DASH window still lists (see
/// `ProgramServing::dash_window_segments`): its segments and init segment stay available while
/// they are inside the advertised time-shift buffer (ISO/IEC 23009-1 §5.3.9.5.3,
/// `private/specs-verified/dash/23009-1-2026/05-3-9-5-segment-information-derivation.md`). Only what
/// such a program already holds is served; it is never waited on.
async fn retained_resource(
    serving: &ProgramServing,
    headers: &HeaderMap,
    file: &str,
    container: transmux::Container,
    asked: Option<TrackId>,
) -> Option<Response> {
    for retained in serving.retained_servings() {
        let trunk = retained.trunk();
        let resp = http::resolve_blocking(
            &trunk,
            retained.warms(),
            &retained.ll_hls(),
            HlsRequest::Resource {
                name: file.to_owned(),
            },
            std::time::Duration::ZERO,
            BlockingRequestGuard::new,
        )
        .await;
        if matches!(resp, media_plane::egress::EgressResponse::Ready { .. }) {
            return Some(http::into_response(resp, StatusCode::NOT_FOUND, |body| {
                let ll_hls = retained.ll_hls();
                served_resource(
                    &retained, &trunk, &ll_hls, headers, body, container, file, asked,
                )
            }));
        }
    }
    None
}

/// `body`, which `file` names, as served: a whole segment with its events, or
/// the one track `asked` of it. The events go with the video, whose
/// `AdaptationSet` declares them.
fn served_resource(
    serving: &ProgramServing,
    trunk: &Trunk,
    ll_hls: &HlsOrigin,
    headers: &HeaderMap,
    body: HlsBody,
    container: transmux::Container,
    file: &str,
    asked: Option<TrackId>,
) -> Response {
    let seq = segment_sequence(ll_hls, file, container);
    let mut with_events = seq;
    if let (Some(track), Some(seq)) = (asked, seq) {
        let specs = serving.track_specs_at(seq);
        let Some(spec) = specs.iter().find(|spec| spec.track_id == track) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        with_events = (!spec.config.is_audio()).then_some(seq);
    }
    let body = present_segment(trunk, &serving.spliced, with_events, body);
    let body = match (body, asked) {
        (HlsBody::Resource(bytes), Some(track)) => {
            match serving.track_segments.select(track, file, &bytes) {
                Some(bytes) => HlsBody::Resource(bytes),
                None => return StatusCode::NOT_FOUND.into_response(),
            }
        }
        (body, _) => body,
    };
    resource_body_response(headers, body, container, file)
}

fn resource_body_response(
    headers: &HeaderMap,
    body: hls_runtime::server::HlsBody,
    container: transmux::Container,
    name: &str,
) -> Response {
    match body {
        hls_runtime::server::HlsBody::Resource(bytes) => {
            http::range_response(headers, bytes, resource_content_type(container, name))
        }
        // A resource request never resolves to a rendered playlist body --
        // defensive, not reachable via `dynamic_file`'s own `HlsRequest::Resource`.
        hls_runtime::server::HlsBody::Playlist(_) => StatusCode::NOT_FOUND.into_response(),
        // `HlsBody` is `#[non_exhaustive]`; treat any future body variant
        // the same as the playlist case above -- not a resource body.
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The Trunk sequence of the whole segment `file` names, in `origin`'s own
/// numbering (the name carries the public Media Sequence Number): the origin
/// owned by this request ([`ProgramServing::ll_hls`], or a sibling audio or
/// subtitle origin's) presents a segment's resolved events with it. Parsed by
/// the crate that names the files (`hls_runtime::server::ResourceFile`), so
/// this module never spells the grammar again; `iframe-seg-…` is deliberately
/// not accepted, because the I-frame playlist's byte range is measured on the
/// stored bytes.
fn segment_sequence(
    origin: &HlsOrigin,
    file: &str,
    container: transmux::Container,
) -> Option<SegmentSeq> {
    let hls_runtime::server::ResourceFile::Segment(segment) =
        hls_runtime::server::ResourceFile::parse(file, container)?
    else {
        return None;
    };
    origin.internal_sequence(broadcast_hls::MediaSequence::new(segment.number))
}

/// `body` as served for the whole segment `seq` (its Trunk sequence number): a
/// segment of this origin has its resolved SCTE-35 events spliced in after its
/// `styp` (issue #969), the inband counterpart to `crate::output::dash`'s
/// `<InbandEventStream>` MPD declaration. `seq` is `None` for anything that is
/// not a whole `seg-…` resource of this origin (an init, a part, an
/// `iframe-seg-…` whose advertised byte range is measured on the stored
/// bytes), and those pass through unchanged, as does a segment with no
/// resolved event. The work is [`hls_runtime::server::event`]'s; this only
/// names the segment.
fn present_segment(
    trunk: &Trunk,
    cache: &SplicedSegments,
    seq: Option<SegmentSeq>,
    body: HlsBody,
) -> HlsBody {
    let HlsBody::Resource(bytes) = body else {
        return body;
    };
    let Some(seq) = seq else {
        return HlsBody::Resource(bytes);
    };
    let stored_len = bytes.len();
    let served = hls_runtime::server::event::present_segment(trunk, seq, bytes, cache);
    if served.len() == stored_len
        && !trunk.events_in_segment(seq).is_empty()
        && !EVENTS_WITHOUT_SEGMENT_START.swap(true, Ordering::Relaxed)
    {
        tracing::warn!(
            segment = seq.value(),
            "a segment's timed events were left out of the segment as served: the segment's \
             start on the trunk's timeline is unknown (it has rolled off the segment log); \
             logged once"
        );
    }
    HlsBody::Resource(served)
}

/// Whether the "timed events left out" warning has been logged, so it is
/// logged once and not for every request.
static EVENTS_WITHOUT_SEGMENT_START: AtomicBool = AtomicBool::new(false);

use crate::defaults::SPLICED_SEGMENTS_KEPT;

/// Segments with their SCTE-35 `emsg` boxes spliced in, kept per program so a
/// request does not copy the whole segment again for a segment and event set
/// already served.
pub(crate) type SplicedSegments = hls_runtime::server::event::SplicedSegments;

/// A spliced-segment cache keeping this program's [`SPLICED_SEGMENTS_KEPT`].
pub(crate) fn spliced_segments() -> SplicedSegments {
    SplicedSegments::new(
        std::num::NonZeroUsize::new(SPLICED_SEGMENTS_KEPT).unwrap_or(std::num::NonZeroUsize::MIN),
    )
}

/// Serve a not-yet-closed whole-segment filename (`seg-{track}-{seq}.m4s`)
/// over **HTTP chunked transfer-encoding**, streaming the parts of the segment
/// it names in order as they are produced (issue #721 -- see this module's
/// docs and `crate::output::ll_dash`).
///
/// The segment, and the part names it streams, are the origin's own
/// (`HlsOrigin::stream_in_progress_segment` / `InProgressSegment::part_name`);
/// [`dynamic_file`] asks only after the origin answered `NotFound` for the
/// name, so `None` here means the name is not a streaming candidate at all and
/// the caller answers `404`. The first part is fetched first: `None` from it
/// (a genuinely future segment, or a stalled/dead route) is also a `404`.
/// Once it arrives, `Some` commits to a `200 OK` streamed response that keeps
/// pulling subsequent parts (each wait bounded by
/// [`BLOCKING_RELOAD_TIMEOUT`]) until a part index resolves
/// [`media_plane::egress::EgressResponse::NotFound`] — which only happens once
/// the segment has actually closed (or been evicted) without that part, i.e.
/// exactly the segment's end — at which point the stream ends normally.
async fn stream_in_progress_segment(
    serving: Arc<ProgramServing>,
    trunk: Arc<Trunk>,
    container: transmux::Container,
    file: &str,
    asked: Option<TrackId>,
    wait: std::time::Duration,
) -> Option<Response> {
    let segment = serving
        .ll_hls()
        .stream_in_progress_segment(&HlsRequest::Resource {
            name: file.to_owned(),
        })?;
    if let Some(track) = asked
        && !serving.track_specs().iter().any(|s| s.track_id == track)
    {
        return None;
    }
    // Abuse/malformed-request bound (see `SEGMENT_ABUSE_FUTURE_BOUND`) --
    // checked before ever registering a blocking wait.
    let ext = container.segment_extension();
    let part = |idx: u32| segment.part_name(PartIndex::new(idx), ext);
    let (in_progress_seg_seq, _) = serving.latest_progress();
    let internal = serving.ll_hls().internal_sequence(segment.number)?;
    if in_progress_seg_seq
        .checked_add(SEGMENT_ABUSE_FUTURE_BOUND)
        .is_some_and(|limit| internal > limit)
    {
        return None;
    }

    let first = fetch_part(&serving, &trunk, part(0), asked, wait).await;
    let first_bytes = first?;

    let cursor = PartCursor {
        serving,
        trunk,
        segment,
        asked,
        ext: ext.to_owned(),
        wait,
        next_index: 1,
        pending_first: Some(first_bytes),
    };
    let body_stream = stream::unfold(cursor, |mut cursor| async move {
        if let Some(bytes) = cursor.pending_first.take() {
            return Some((Ok::<_, std::io::Error>(bytes), cursor));
        }
        loop {
            let name = cursor
                .segment
                .part_name(PartIndex::new(cursor.next_index), &cursor.ext);
            let bytes = fetch_part(
                &cursor.serving,
                &cursor.trunk,
                name,
                cursor.asked,
                cursor.wait,
            )
            .await?;
            cursor.next_index += 1;
            let track_has_no_sample = bytes.is_empty();
            if !track_has_no_sample {
                return Some((Ok(bytes), cursor));
            }
        }
    });

    let mut response = Response::new(Body::from_stream(body_stream));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(ISO_SEGMENT_CONTENT_TYPE),
    );
    Some(response)
}

/// Fetch one part's bytes, blocking (bounded) if it is a preload-hinted part
/// not yet produced — `None` once it can no longer appear (its segment
/// closed without it).
async fn fetch_part(
    serving: &Arc<ProgramServing>,
    trunk: &Arc<Trunk>,
    name: String,
    asked: Option<TrackId>,
    wait: std::time::Duration,
) -> Option<bytes::Bytes> {
    let resp = http::resolve_blocking(
        trunk,
        serving.warms(),
        &serving.ll_hls(),
        HlsRequest::Resource { name: name.clone() },
        wait,
        BlockingRequestGuard::new,
    )
    .await;
    match resp {
        media_plane::egress::EgressResponse::Ready {
            body: hls_runtime::server::HlsBody::Resource(bytes),
            ..
        } => match asked {
            Some(track) => serving.track_segments.select(track, &name, &bytes),
            None => Some(bytes),
        },
        _ => None,
    }
}

/// Streaming state for [`stream_in_progress_segment`]'s `futures_util::stream::unfold`.
struct PartCursor {
    serving: Arc<ProgramServing>,
    trunk: Arc<Trunk>,
    segment: InProgressSegment,
    asked: Option<TrackId>,
    ext: String,
    wait: std::time::Duration,
    /// The 0-based index of the next part to fetch once `pending_first` is
    /// drained.
    next_index: u32,
    /// Part 0's bytes, already fetched by the caller to decide whether to
    /// commit to a streamed response at all -- yielded first so it isn't
    /// fetched twice.
    pending_first: Option<bytes::Bytes>,
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use crate::route::RouteConfig;
    use std::time::Duration;

    /// How many distinct segments `cache` actually spliced (each splice
    /// stores exactly one entry, and entries are only ever appended or
    /// dropped from the front).
    fn splice_count(cache: &SplicedSegments) -> usize {
        cache.len()
    }

    /// `segment_of` accepts the legacy and the instance-named
    /// segment forms (issue #1422: before, only the legacy form parsed, so
    /// SCTE-35 `emsg` injection never ran for the origin's real names) and
    /// refuses everything else — in particular the I-frame family, whose
    /// byte range is measured on the unmodified stored bytes.
    #[test]
    fn segment_of_forms() {
        let route = route_numbered_from(0);
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        let origin = route.ll_hls(crate::route::SPTS_PROGRAM_ID).expect("origin");
        assert_eq!(
            segment_sequence(&origin, "seg-1-7.m4s", Container::Fmp4),
            Some(SegmentSeq::new(7))
        );
        assert_eq!(
            segment_sequence(&origin, "seg-1-1792634126579-3.m4s", Container::Fmp4),
            Some(SegmentSeq::new(3))
        );
        assert_eq!(
            segment_sequence(&origin, "seg-2-9-12.m4s", Container::Fmp4),
            Some(SegmentSeq::new(12))
        );
        // I-frame resources are a different family and never match.
        assert_eq!(
            segment_sequence(&origin, "iframe-seg-1-1792634126579-3.m4s", Container::Fmp4),
            None
        );
        // Wrong extension, extra field, non-numeric parts, parts, init.
        assert_eq!(
            segment_sequence(&origin, "seg-1-7.ts", Container::Fmp4),
            None
        );
        assert_eq!(
            segment_sequence(&origin, "seg-1-2-3-4.m4s", Container::Fmp4),
            None
        );
        assert_eq!(
            segment_sequence(&origin, "seg-1-x-3.m4s", Container::Fmp4),
            None
        );
        assert_eq!(
            segment_sequence(&origin, "seg-1-2-y.m4s", Container::Fmp4),
            None
        );
        assert_eq!(
            segment_sequence(&origin, "seg-x-2.m4s", Container::Fmp4),
            None
        );
        assert_eq!(
            segment_sequence(&origin, "part-1-2.0.m4s", Container::Fmp4),
            None
        );
        assert_eq!(
            segment_sequence(&origin, "init-1-2-1.mp4", Container::Fmp4),
            None
        );

        let shifted = route_numbered_from(300);
        shifted.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        let shifted = shifted
            .ll_hls(crate::route::SPTS_PROGRAM_ID)
            .expect("origin");
        assert_eq!(
            segment_sequence(&shifted, "seg-1-307.m4s", Container::Fmp4),
            Some(SegmentSeq::new(7))
        );
        assert_eq!(
            segment_sequence(&shifted, "seg-1-7.m4s", Container::Fmp4),
            None,
            "a number below the offset names no segment of this origin"
        );
    }

    use super::*;
    use crate::route::RouteHandle;
    use bytes::Bytes;
    use isobmff::emsg::EmsgBox;
    use media_plane::trunk::EventAnchor;
    use timed_metadata::{MediaTime, TimeAnchor};
    use transmux::Container;
    use transmux::ll_hls::{PartInfo, SegmentInfo};

    fn part(seq: u32, idx: u32) -> PartInfo {
        PartInfo::new(
            vec![0x10 + idx as u8; 4],
            Duration::from_millis(500),
            seq,
            broadcast_hls::PartIndex::new(idx),
        )
        .with_independent(idx == 0)
    }

    fn seg(seq: u32) -> SegmentInfo {
        SegmentInfo::new(vec![0x20 + seq as u8; 8], Duration::from_secs(4), seq).with_part_count(2)
    }

    /// A populated route: a closed segment 1, plus two live parts of
    /// in-progress segment 2 -- so `latest_progress()` treats it as `(2, 2)`.
    /// Publishes `SPTS_PROGRAM_ID` into the registry first
    /// (`publish_new_program`, issue #805 tasks 3/6) so
    /// `dynamic_file`/`fetch_part`'s `resolve_route_program` lookup sees
    /// `Found`, and so there is a `ProgramServing` bundle to write into.
    fn make_route() -> Arc<RouteHandle> {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 8]);
        route
            .add_segment(crate::route::SPTS_PROGRAM_ID, seg(1))
            .expect("add_segment");
        route.add_part(crate::route::SPTS_PROGRAM_ID, part(2, 0));
        route.add_part(crate::route::SPTS_PROGRAM_ID, part(2, 1));
        route
    }

    async fn body_bytes(resp: Response) -> Vec<u8> {
        axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    #[tokio::test]
    async fn dynamic_file_init_present() {
        let route = make_route();
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("init-1.mp4".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_bytes(resp).await, vec![0xAA; 8]);
    }

    #[tokio::test]
    async fn dynamic_file_segment_present_and_absent() {
        let route = make_route();
        let ok = dynamic_file(
            State(route.clone()),
            HeaderMap::new(),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(content_type(&ok), "video/iso.segment");
        assert_eq!(body_bytes(ok).await, vec![0x21; 8]);

        let missing = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("seg-1-99.m4s".to_string()),
        )
        .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    /// Audit run 7, W12: a `ts_hls` route (`Container::MpegTs`) serves
    /// whole MPEG-2 TS segments, so the resource route must answer
    /// `video/mp2t`, not the `video/mp4` it hard-coded before — a strict
    /// player (and Apple's `mediastreamvalidator`) rejects the mismatch.
    #[tokio::test]
    async fn ts_route_segment_is_served_as_video_mp2t() {
        let route = Arc::new(
            RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(std::time::Duration::from_millis(500))
                    .with_window_segments(4),
            )
            .with_container(Container::MpegTs),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route
            .add_segment(crate::route::SPTS_PROGRAM_ID, ts_seg(1))
            .expect("add_segment");

        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("seg-1-1.ts".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            content_type(&resp),
            "video/mp2t",
            "a TS segment must not be advertised as video/mp4"
        );
        assert_eq!(body_bytes(resp).await, vec![0x47; 188]);
    }

    fn content_type(resp: &Response) -> String {
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }

    /// A minimal but real MPEG-2 TS segment: one 188-byte packet whose
    /// sync byte is `0x47` — the same byte ffprobe/mediastreamvalidator key
    /// their container detection on.
    fn ts_seg(seq: u32) -> SegmentInfo {
        SegmentInfo::new(vec![0x47; 188], Duration::from_secs(4), seq)
    }

    #[tokio::test]
    async fn dynamic_file_part_present() {
        let route = make_route();
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("part-1-2.0.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        // Apple HLS authoring spec 10.4: an fMP4 part (`.m4s`) is served as
        // `video/iso.segment`.
        assert_eq!(content_type(&resp), "video/iso.segment");
        assert_eq!(body_bytes(resp).await, vec![0x10; 4]);
    }

    /// Apple HLS authoring spec 10.4: the resource content type follows the
    /// **extension**, not the track type — an audio-only fMP4 part (`.m4s`)
    /// is still `video/iso.segment`, same as a video segment. Exercises the
    /// part path on a route with no video track at all.
    #[tokio::test]
    async fn audio_only_fmp4_part_is_video_iso_segment() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 8]);
        route.add_part(crate::route::SPTS_PROGRAM_ID, part(1, 0));
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("part-1-1.0.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            content_type(&resp),
            "video/iso.segment",
            "an fMP4 part is video/iso.segment regardless of the track's media type"
        );
    }

    #[tokio::test]
    async fn dynamic_file_part_blocks_until_available_then_serves() {
        // part-1-2.2 is the preload-hinted next part of in-progress segment 2
        // (which currently has parts .0 and .1). The request must BLOCK until
        // the part is produced, not 404 immediately. Produce it after a short
        // delay from another task, then assert the handler returned its bytes.
        let route = make_route();
        let route_for_task = route.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            route_for_task.add_part(crate::route::SPTS_PROGRAM_ID, part(2, 2));
        });
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("part-1-2.2.m4s".to_string()),
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "part request must block until the part is produced, not 404"
        );
        assert_eq!(body_bytes(resp).await, vec![0x12; 4]); // 0x10 + idx(2)
    }

    #[tokio::test]
    async fn dynamic_file_part_404_promptly_when_segment_closes_without_it() {
        // part-1-2.9 will never be produced. When segment 2 closes (advancing
        // the in-progress segment), the handler must 404 promptly — not hang
        // until the blocking timeout.
        let route = make_route();
        let route_for_task = route.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            route_for_task
                .add_segment(crate::route::SPTS_PROGRAM_ID, seg(2))
                .expect("add_segment"); // closes segment 2
        });
        let started = std::time::Instant::now();
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("part-1-2.9.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert!(
            started.elapsed() < crate::defaults::BLOCKING_WAIT_TIMEOUT,
            "must 404 promptly on segment close, not wait out the timeout"
        );
    }

    #[tokio::test]
    async fn dynamic_file_part_served_after_close() {
        // Segment 2 has live parts .0 and .1; close it. Its final part must
        // still be served -- the in-flight preload-hint request that races
        // the segment close must not 404. Both behaviours below shipped as
        // multimux 0.2.1/0.2.2 bug fixes and are now asserted directly
        // against the live camera's own regression shape (see
        // `hls-runtime/src/server/engine/mod.rs`'s own tests for the same
        // property at the `ServedEgress` layer; this test proves the axum
        // adapter preserves it end to end).
        let route = make_route();
        route
            .add_segment(crate::route::SPTS_PROGRAM_ID, seg(2))
            .expect("add_segment"); // close segment 2
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("part-1-2.1.m4s".to_string()),
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "a just-closed segment's part must still be served, not 404"
        );
        assert_eq!(body_bytes(resp).await, vec![0x11; 4]); // part(2,1): 0x10 + idx(1)
    }

    #[tokio::test]
    async fn dynamic_file_part_of_old_closed_segment_404() {
        // Segment 1 closed in make_route() with no parts recorded, so a
        // request for one of its parts 404s without blocking (it will never
        // be produced and isn't individually addressable anymore).
        let route = make_route();
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("part-1-1.0.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn dynamic_file_unmatched_filename_404() {
        let route = make_route();
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("not-a-thing.txt".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    // --- issue #721: chunked-transfer whole-segment serving ---

    #[tokio::test]
    async fn dynamic_file_in_progress_segment_streams_concatenated_parts_and_completes_on_close() {
        // Only part 0 exists when the request is made -- part 1 doesn't
        // land, and the segment doesn't close, until *after* the handler has
        // returned its streamed response (it can only ever see part 0 at call
        // time); the publishes are sequenced after the response, not timed. This proves genuine incremental
        // streaming, not "wait for everything, then answer once": if the
        // handler eagerly required the whole segment up front, this request
        // would have nothing to serve yet and would 404/block differently.
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 8]);
        route.add_part(crate::route::SPTS_PROGRAM_ID, part(2, 0));

        let resp = dynamic_file(
            State(route.clone()),
            HeaderMap::new(),
            Path("seg-1-2.m4s".to_string()),
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "an in-progress whole-segment request must stream, not 404"
        );
        assert_eq!(
            content_type(&resp),
            "video/iso.segment",
            "streamed in-progress segment is an .m4s resource"
        );
        route.add_part(crate::route::SPTS_PROGRAM_ID, part(2, 1));
        route
            .add_segment(crate::route::SPTS_PROGRAM_ID, seg(2))
            .expect("add_segment");
        assert_eq!(
            body_bytes(resp).await,
            [vec![0x10; 4], vec![0x11; 4]].concat(),
            "streamed body must be part 0 + part 1 concatenated in order, \
             including the part that only landed after the response started"
        );
    }

    fn route_numbered_from(floor: u64) -> Arc<RouteHandle> {
        Arc::new(
            RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(std::time::Duration::from_millis(500))
                    .with_window_segments(4),
            )
            .with_archive_floor(broadcast_hls::MediaSequence::new(floor)),
        )
    }

    async fn assert_open_and_closed_segments_serve(route: &Arc<RouteHandle>, offset: u64) {
        let program = crate::route::SPTS_PROGRAM_ID;
        let closed = dynamic_file(
            State(route.clone()),
            HeaderMap::new(),
            Path(format!("seg-1-{}.m4s", offset + 1)),
        )
        .await;
        assert_eq!(closed.status(), StatusCode::OK, "offset {offset}: closed");
        assert_eq!(body_bytes(closed).await, vec![0x21; 8]);

        let open = dynamic_file(
            State(route.clone()),
            HeaderMap::new(),
            Path(format!("seg-1-{}.m4s", offset + 2)),
        )
        .await;
        assert_eq!(
            open.status(),
            StatusCode::OK,
            "offset {offset}: the open segment streams"
        );
        route.add_part(program, part(2, 1));
        route.add_segment(program, seg(2)).expect("add_segment");
        assert_eq!(
            body_bytes(open).await,
            [vec![0x10; 4], vec![0x11; 4]].concat(),
            "offset {offset}"
        );

        let beyond = dynamic_file(
            State(route.clone()),
            HeaderMap::new(),
            Path(format!("seg-1-{}.m4s", offset + 99)),
        )
        .await;
        assert_eq!(
            beyond.status(),
            StatusCode::NOT_FOUND,
            "offset {offset}: the abuse bound still applies"
        );
    }

    /// R11-h (#4711): an in-progress whole segment is served whatever Media
    /// Sequence offset the route runs at (an archive floor, or a source
    /// reconnect continuing the numbering).
    #[tokio::test]
    async fn dynamic_file_in_progress_segment_streams_at_every_offset() {
        let program = crate::route::SPTS_PROGRAM_ID;
        for offset in [0u64, 1, 2, 3, 300] {
            let route = route_numbered_from(offset);
            route.publish_new_program(program);
            route.set_init(program, vec![0xAA; 8]);
            route.add_segment(program, seg(1)).expect("add_segment");
            route.add_part(program, part(2, 0));
            assert_open_and_closed_segments_serve(&route, offset).await;
        }
    }

    #[tokio::test]
    async fn dynamic_file_in_progress_segment_streams_after_a_source_reconnect() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let route = route_numbered_from(0);
        let first = route.publish_new_program(program);
        route.add_segment(program, seg(1)).expect("add_segment");
        route.add_segment(program, seg(2)).expect("add_segment");
        let offset = route
            .ll_hls(program)
            .expect("origin")
            .next_media_sequence()
            .value();
        route.release_program(program, &first);
        route.publish_new_program(program);
        route.set_init(program, vec![0xAA; 8]);
        assert_eq!(
            route
                .ll_hls(program)
                .expect("origin")
                .media_sequence_offset(),
            offset
        );
        route.add_segment(program, seg(1)).expect("add_segment");
        route.add_part(program, part(2, 0));
        assert_open_and_closed_segments_serve(&route, offset).await;
    }

    /// R11-h: the SCTE-35 events of a segment are looked up by its Trunk
    /// sequence, not by the public number its name carries.
    #[tokio::test]
    async fn a_whole_segment_is_spliced_with_its_own_events_at_a_media_sequence_offset() {
        const OFFSET: u64 = 300;
        let program = crate::route::SPTS_PROGRAM_ID;
        let route = route_numbered_from(OFFSET);
        let trunk = route.publish_new_program(program);
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![crate::testutil::video_spec(
            broadcast_core::ids::TrackId::new(1),
        )]);
        let seg_writer = trunk.segment_writer().expect("segment writer");
        seg_writer.set_time_anchor(TimeAnchor {
            pts_90k: 0,
            utc_epoch_ms: 1_000_000_000_000,
        });
        let splice_bytes = test_fixtures::read("scte35/splice-insert-2002.bin");
        let mut timeline = timed_metadata::Timeline::default();
        let ev = timeline.push_scte35(&splice_bytes).unwrap();
        writer.publish_event(
            ev.clone(),
            EventAnchor::Media(ev.at.unwrap_or(MediaTime::from_90khz_ticks(0))),
        );
        seg_writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(0));
        seg_writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(4_000_000));
        let mut raw = vec![0, 0, 0, 12, b's', b't', b'y', b'p', b'm', b's', b'd', b'h'];
        raw.extend_from_slice(b"moof_placeholder");
        seg_writer
            .try_publish_segment(media_plane::trunk::SegmentEntry::new(
                Bytes::from(raw.clone()),
                SegmentSeq::new(1),
                std::time::Duration::from_secs(4),
                broadcast_core::stage::Instant::from_nanos(0),
                false,
            ))
            .expect("publish segment");

        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path(format!("seg-1-{}.m4s", OFFSET + 1)),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let served = body_bytes(resp).await;
        assert!(
            served.len() > raw.len(),
            "segment 1's event is spliced in at offset {OFFSET}"
        );
    }

    #[tokio::test]
    async fn dynamic_file_future_segment_within_bound_blocks_then_streams_once_started() {
        // Segment 3 hasn't started at all (latest_progress() == (2, 2), so 3
        // is the very next segment -- within SEGMENT_ABUSE_FUTURE_BOUND).
        // The request must block (not immediately 404) until the segment's
        // first part lands, then stream from it.
        let route = make_route();
        let route_for_start = route.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            route_for_start.add_part(
                crate::route::SPTS_PROGRAM_ID,
                PartInfo::new(
                    vec![0x77; 4],
                    Duration::from_millis(500),
                    3,
                    broadcast_hls::PartIndex::new(0),
                )
                .with_independent(true),
            );
        });

        let started = std::time::Instant::now();
        let resp = dynamic_file(
            State(route.clone()),
            HeaderMap::new(),
            Path("seg-1-3.m4s".to_string()),
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "a near-future segment must be waited for, not rejected"
        );
        assert!(
            started.elapsed() < crate::defaults::BLOCKING_WAIT_TIMEOUT,
            "must resolve once the part lands, not idle out the full timeout"
        );
        // Only one part exists so far; the response completes once segment 3
        // eventually closes. Close it now so the body finishes.
        route
            .add_segment(crate::route::SPTS_PROGRAM_ID, seg(3))
            .expect("add_segment");
        assert_eq!(body_bytes(resp).await, vec![0x77; 4]);
    }

    /// R11-k (#4711): the wait for a part that does not exist yet ends at the
    /// route's configured blocking wait, not a fixed 5 s.
    #[tokio::test]
    async fn a_parked_part_wait_ends_at_the_configured_blocking_wait() {
        const WAIT: std::time::Duration = std::time::Duration::from_millis(200);
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4)
                .with_blocking_wait(WAIT),
        ));
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 8]);
        route
            .add_segment(crate::route::SPTS_PROGRAM_ID, seg(1))
            .expect("add_segment");
        let part_uri = "part-1-2.0.m4s".to_string();
        let started = std::time::Instant::now();
        let resp = dynamic_file(State(route), HeaderMap::new(), Path(part_uri)).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert!(started.elapsed() >= WAIT && started.elapsed() < std::time::Duration::from_secs(3));
    }

    #[tokio::test]
    async fn dynamic_file_far_future_segment_beyond_abuse_bound_404_promptly() {
        // latest_progress() == (2, 2); segment 99 is far beyond
        // SEGMENT_ABUSE_FUTURE_BOUND ahead of the live edge -- must reject
        // immediately (no blocking wait at all), unlike a legitimate
        // near-future segment.
        let route = make_route();
        let started = std::time::Instant::now();
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("seg-1-99.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "an abusive far-future segment number must 404 promptly, not block: {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn dynamic_file_closed_segment_still_served_whole_not_streamed() {
        // Regression: a segment that is ALREADY closed must still take the
        // plain, non-streaming fast path (whole bytes, never falling through
        // to `stream_in_progress_segment`) -- proven by the exact byte match
        // ([0x21; 8] is `seg`'s literal whole-segment fixture bytes, not a
        // concatenation of any parts).
        let route = make_route();
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_bytes(resp).await, vec![0x21; 8]);
    }

    /// MUTATION VERIFIED (issue #805 task 4): a route with no program
    /// announced yet (a bare `RouteHandle::new`, never
    /// `publish_new_program`/`publish_program`d) must answer `503`, not
    /// `404` -- see `output::hls`'s identical test for the mutation this
    /// guards (`http::resolve_route_program`'s `NotYetAnnounced` arm).
    #[tokio::test]
    async fn dynamic_file_not_yet_announced_is_503_not_404() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("init-1.mp4".to_string()),
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "a route with no program announced yet must be 503 (not ready), not 404 (gone)"
        );
    }

    /// The workspace's existing `make_route` builds a `RouteHandle`, whose
    /// `Trunk` is reachable through `ProgramServing::trunk()` — but a plain
    /// closed-segment route carries no events in its event log, so for the
    /// `inject_segment_events` unit tests below we build a bare `Trunk`
    /// directly and publish a SCTE-35 event into it.
    fn event_trunk() -> Arc<Trunk> {
        let nz = |n: usize| std::num::NonZeroUsize::new(n).unwrap();
        let config = crate::source::base_trunk_config()
            .with_timed_capacity(nz(8))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(8));
        let trunk = Trunk::new(config);
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![crate::testutil::video_spec(
            broadcast_core::ids::TrackId::new(1),
        )]);
        let seg_writer = trunk.segment_writer().expect("segment writer");

        seg_writer.set_time_anchor(TimeAnchor {
            pts_90k: 0,
            utc_epoch_ms: 1_000_000_000_000,
        });

        // Parse a real SCTE-35 splice (a program-splice, so `at` is None) and
        // publish it as a Media-anchored event at the start of segment 1.
        let splice_bytes = test_fixtures::read("scte35/splice-insert-2002.bin");
        let mut timeline = timed_metadata::Timeline::default();
        let ev = timeline.push_scte35(&splice_bytes).unwrap();
        writer.publish_event(
            ev.clone(),
            EventAnchor::Media(ev.at.unwrap_or(MediaTime::from_90khz_ticks(0))),
        );

        // Segment boundaries: segment 1 spans [0, 4_000_000), segment 2 from
        // 4_000_000 on. The event at pts 0 falls inside segment 1.
        seg_writer.note_segment_start(
            media_plane::ids::SegmentSeq::new(1),
            MediaTime::from_90khz_ticks(0),
        );
        seg_writer.note_segment_start(
            media_plane::ids::SegmentSeq::new(2),
            MediaTime::from_90khz_ticks(4_000_000),
        );
        seg_writer
            .try_publish_segment(media_plane::trunk::SegmentEntry::new(
                Bytes::from_static(b"segment"),
                media_plane::ids::SegmentSeq::new(1),
                std::time::Duration::from_secs(4),
                broadcast_core::stage::Instant::from_nanos(0),
                false,
            ))
            .expect("publish segment");
        trunk
    }

    /// A segment already spliced for its events is not copied and spliced again
    /// for the next request; a different segment is.
    #[test]
    fn a_segment_is_spliced_once_for_repeated_requests() {
        const REQUESTS: usize = 8;
        let trunk = event_trunk();
        let cache = spliced_segments();
        let styp = [
            0u8, 0, 0, 12, b's', b't', b'y', b'p', b'm', b's', b'd', b'h',
        ];
        let mut seg = styp.to_vec();
        seg.extend_from_slice(b"moof_placeholder");
        let body = HlsBody::Resource(Bytes::from(seg));
        let splice = |body: &HlsBody| {
            present_segment(&trunk, &cache, Some(SegmentSeq::new(1)), body.clone())
        };
        let first = splice(&body);
        assert_ne!(
            first, body,
            "the first request splices the segment's event in"
        );
        for _ in 0..REQUESTS {
            assert_eq!(splice(&body), first);
        }
        assert_eq!(splice_count(&cache), 1);
    }

    #[test]
    fn inject_segment_events_prepends_emsg_after_styp() {
        // issue #969: a segment filename with a resolved SCTE-35 event must
        // come back with a `[styp][emsg][moof]` shape -- emsg after styp.
        let trunk = event_trunk();

        // Minimal fake segment: styp box (12 bytes: size + "styp" + brand) + a
        // moof placeholder.
        let styp: [u8; 12] = [
            0, 0, 0, 12, // size = 12
            b's', b't', b'y', b'p', //
            b'm', b's', b'd', b'h', // major brand
        ];
        let moof = b"moof_placeholder";
        let mut seg_bytes = Vec::new();
        seg_bytes.extend_from_slice(&styp);
        seg_bytes.extend_from_slice(moof);

        let body = HlsBody::Resource(Bytes::from(seg_bytes));
        let result = present_segment(&trunk, &spliced_segments(), Some(SegmentSeq::new(1)), body);

        let HlsBody::Resource(result_bytes) = result else {
            panic!("expected Resource body");
        };

        // The result is larger (an emsg box was injected after styp).
        assert!(
            result_bytes.len() > 12 + moof.len(),
            "emsg should have been injected"
        );
        // styp is still the leading box.
        assert_eq!(&result_bytes[4..8], b"styp");
        // The emsg box begins right after styp's 12-byte box: bytes [12..15].
        assert_eq!(
            &result_bytes[16..20],
            b"emsg",
            "emsg box should be immediately after styp"
        );
    }

    /// Two SCTE-35 `time_signal` events (no `splice_event_id`, so
    /// `TimedEvent::id == None`) in one segment must get DISTINCT `emsg` ids
    /// — DASH clients de-duplicate by `(scheme, value, id)` (ISO/IEC
    /// 23009-1 §5.10.3.3) and would drop the second pre-fix, when both
    /// resolved to id 0.
    ///
    /// Biting test: restore `id: entry.event.id.unwrap_or(0)` and both boxes
    /// carry id 0, failing the distinctness assertion.
    #[test]
    fn inject_segment_events_gives_id_less_events_distinct_ids() {
        let nz = |n: usize| std::num::NonZeroUsize::new(n).unwrap();
        let trunk = Trunk::new(
            crate::source::base_trunk_config()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![crate::testutil::video_spec(
            broadcast_core::ids::TrackId::new(1),
        )]);
        let seg_writer = trunk.segment_writer().expect("segment writer");
        seg_writer.set_time_anchor(TimeAnchor {
            pts_90k: 0,
            utc_epoch_ms: 1_000_000_000_000,
        });

        // Build one id-less event from the real SCTE-35 fixture the crate's
        // own tests use, then publish it twice at different anchors — the
        // id-less shape (`TimedEvent::id == None`) that a `time_signal`
        // produces.
        let sb = test_fixtures::read("scte35/splice-insert-2002.bin");
        let mut timeline = timed_metadata::Timeline::default();
        let mut ev = timeline.push_scte35(&sb).unwrap();
        ev.id = None; // force the id-less shape under test
        assert_eq!(ev.id, None, "this test needs an id-less event");

        let mut a = ev.clone();
        a.id = None;
        let mut b = ev.clone();
        b.id = None;
        writer.publish_event(a, EventAnchor::Media(MediaTime::from_90khz_ticks(0)));
        writer.publish_event(
            b,
            EventAnchor::Media(MediaTime::from_90khz_ticks(1_000_000)),
        );
        seg_writer.note_segment_start(
            media_plane::ids::SegmentSeq::new(1),
            MediaTime::from_90khz_ticks(0),
        );
        seg_writer.note_segment_start(
            media_plane::ids::SegmentSeq::new(2),
            MediaTime::from_90khz_ticks(4_000_000),
        );
        seg_writer
            .try_publish_segment(media_plane::trunk::SegmentEntry::new(
                Bytes::from_static(b"segment"),
                media_plane::ids::SegmentSeq::new(1),
                std::time::Duration::from_secs(4),
                broadcast_core::stage::Instant::from_nanos(0),
                false,
            ))
            .expect("publish segment");

        let styp: [u8; 12] = [0, 0, 0, 12, b's', b't', b'y', b'p', b'm', b's', b'd', b'h'];
        let mut seg_bytes = Vec::new();
        seg_bytes.extend_from_slice(&styp);
        seg_bytes.extend_from_slice(b"moof_placeholder");
        let result = present_segment(
            &trunk,
            &spliced_segments(),
            Some(SegmentSeq::new(1)),
            HlsBody::Resource(Bytes::from(seg_bytes)),
        );
        let HlsBody::Resource(out) = result else {
            panic!("expected Resource");
        };
        // Collect every emsg id in the output.
        let parsed: Vec<EmsgBox<'_>> = parse_emsg_boxes(&out);
        assert_eq!(parsed.len(), 2, "two emsg boxes must parse");
        assert_ne!(
            parsed[0].id, parsed[1].id,
            "id-less events must not collide on id 0 — DASH clients drop the later one"
        );
    }

    /// Parse every `emsg` box in `bytes` (a small `#[cfg(all(test, feature = "whip", feature = "whep"))]` helper so the
    /// ids can be asserted literally without re-decoding by hand).
    fn parse_emsg_boxes(bytes: &[u8]) -> Vec<EmsgBox<'_>> {
        let mut out = Vec::new();
        let mut i = 0usize;
        while i + 8 <= bytes.len() {
            let size =
                u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as usize;
            if size < 8 || i + size > bytes.len() {
                break;
            }
            if &bytes[i + 4..i + 8] == b"emsg"
                && let Ok(e) = EmsgBox::parse(&bytes[i..i + size])
            {
                out.push(e);
            }
            i += size;
        }
        out
    }

    #[test]
    fn inject_segment_events_passthrough_for_init_and_eventless_segment() {
        // Non-segment resources (init) and segments with no events pass
        // through byte-identical.
        let trunk = event_trunk();

        let init_body = HlsBody::Resource(Bytes::from(vec![0xAA; 8]));
        let init_result = present_segment(&trunk, &spliced_segments(), None, init_body);
        let HlsBody::Resource(init_bytes) = init_result else {
            panic!("init expected Resource body");
        };
        assert_eq!(&init_bytes[..], &[0xAA; 8]);

        // Segment 2 contains no events (the only event is in segment 1).
        let seg_body = HlsBody::Resource(Bytes::from(vec![
            0x00, 0x00, 0x00, 0x0C, b's', b't', b'y', b'p', 0, 0, 0, 0,
        ]));
        let seg_result = present_segment(
            &trunk,
            &spliced_segments(),
            Some(SegmentSeq::new(2)),
            seg_body,
        );
        let HlsBody::Resource(seg_bytes) = seg_result else {
            panic!("segment expected Resource body");
        };
        assert_eq!(seg_bytes.len(), 12);
    }

    /// A segment whose events cannot be placed because the segment's start
    /// on the trunk's timeline is unknown (the segment rolled off the segment
    /// log and its bytes carry no track timing) is served unchanged, and the
    /// fact is logged once rather than silently dropped.
    #[test]
    fn events_left_out_for_an_unknown_segment_start_are_logged_once() {
        let nz = |n: usize| std::num::NonZeroUsize::new(n).unwrap();
        let trunk = Trunk::new(
            crate::source::base_trunk_config()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![crate::testutil::video_spec(
            broadcast_core::ids::TrackId::new(1),
        )]);
        let seg_writer = trunk.segment_writer().expect("segment writer");
        let splice_bytes = test_fixtures::read("scte35/splice-insert-2002.bin");
        let mut timeline = timed_metadata::Timeline::default();
        let ev = timeline.push_scte35(&splice_bytes).unwrap();
        writer.publish_event(
            ev.clone(),
            EventAnchor::Media(ev.at.unwrap_or(MediaTime::from_90khz_ticks(0))),
        );
        seg_writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(0));
        seg_writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(4_000_000));
        for seq in 1..=2u32 {
            seg_writer
                .try_publish_segment(media_plane::trunk::SegmentEntry::new(
                    Bytes::from_static(b"segment"),
                    SegmentSeq::new(seq),
                    std::time::Duration::from_secs(4),
                    broadcast_core::stage::Instant::from_nanos(0),
                    false,
                ))
                .expect("publish segment");
        }
        assert!(
            trunk.segment(SegmentSeq::new(1)).is_none(),
            "segment 1 rolled off the segment log"
        );
        assert!(
            !trunk.events_in_segment(SegmentSeq::new(1)).is_empty(),
            "the event is still attributed to segment 1"
        );

        let (log, _guard) = crate::source::damage_log_tests::capture();
        let bytes = Bytes::from_static(&[
            0, 0, 0, 12, b's', b't', b'y', b'p', b'm', b's', b'd', b'h', b'm', b'o', b'o', b'f',
        ]);
        let count = || {
            log.all_lines()
                .iter()
                .filter(|l| l.contains("timed events were left out"))
                .count()
        };
        for _ in 0..2 {
            let body = HlsBody::Resource(bytes.clone());
            let out = present_segment(&trunk, &spliced_segments(), Some(SegmentSeq::new(1)), body);
            let HlsBody::Resource(served) = out else {
                panic!("expected resource");
            };
            assert_eq!(served, bytes, "the bytes are served unchanged");
        }
        assert_eq!(
            count(),
            1,
            "the warning is logged once: {:?}",
            log.all_lines()
        );
    }

    fn range_route() -> Arc<RouteHandle> {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 8]);
        route
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                SegmentInfo::new((0..100u8).collect(), Duration::from_secs(4), 1),
            )
            .expect("add_segment");
        route
    }

    fn hdr(name: &str, val: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            axum::http::header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            axum::http::HeaderValue::from_str(val).unwrap(),
        );
        h
    }

    #[tokio::test]
    async fn range_no_range_returns_200_full_with_accept_ranges() {
        let route = range_route();
        let resp = dynamic_file(
            State(route),
            HeaderMap::new(),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let ar = resp
            .headers()
            .get(axum::http::header::ACCEPT_RANGES)
            .unwrap();
        assert_eq!(ar, "bytes");
        let body = body_bytes(resp).await;
        assert_eq!(body.len(), 100);
        assert_eq!(body, (0..100u8).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn range_single_returns_206_exact() {
        let route = range_route();
        let resp = dynamic_file(
            State(route),
            hdr("range", "bytes=0-99"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        let cr = resp
            .headers()
            .get(axum::http::header::CONTENT_RANGE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(cr, "bytes 0-99/100");
        let cl = resp
            .headers()
            .get(axum::http::header::CONTENT_LENGTH)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(cl, "100");
        let ar = resp
            .headers()
            .get(axum::http::header::ACCEPT_RANGES)
            .unwrap();
        assert_eq!(ar, "bytes");
        let body = body_bytes(resp).await;
        assert_eq!(body, (0..100u8).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn range_middle_suffix_openended() {
        let route = range_route();
        // middle
        let resp = dynamic_file(
            State(route.clone()),
            hdr("range", "bytes=10-19"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CONTENT_RANGE)
                .unwrap()
                .to_str()
                .unwrap(),
            "bytes 10-19/100"
        );
        assert_eq!(body_bytes(resp).await, (10..20u8).collect::<Vec<_>>());

        // suffix
        let resp = dynamic_file(
            State(route.clone()),
            hdr("range", "bytes=-50"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CONTENT_RANGE)
                .unwrap()
                .to_str()
                .unwrap(),
            "bytes 50-99/100"
        );
        assert_eq!(body_bytes(resp).await, (50..100u8).collect::<Vec<_>>());

        // open-ended
        let resp = dynamic_file(
            State(route),
            hdr("range", "bytes=90-"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CONTENT_RANGE)
                .unwrap()
                .to_str()
                .unwrap(),
            "bytes 90-99/100"
        );
        assert_eq!(body_bytes(resp).await, (90..100u8).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn range_unsatisfiable_416() {
        let route = range_route();
        let resp = dynamic_file(
            State(route),
            hdr("range", "bytes=100-"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CONTENT_RANGE)
                .unwrap()
                .to_str()
                .unwrap(),
            "bytes */100"
        );
    }

    #[tokio::test]
    async fn range_explicit_start_at_total_is_416_not_a_panic() {
        // First byte position == total length (100): unsatisfiable (RFC 9110 §14.1.2) even with an
        // explicit, larger last-pos — the case where clamping `last` to `total - 1` would put it
        // BELOW `first`. Also 101-/200 start beyond the end.
        for spec in ["bytes=100-105", "bytes=100-100", "bytes=101-200"] {
            let route = range_route();
            let resp = dynamic_file(
                State(route),
                hdr("range", spec),
                Path("seg-1-1.m4s".to_string()),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE, "{spec}");
            assert_eq!(
                resp.headers()
                    .get(axum::http::header::CONTENT_RANGE)
                    .unwrap()
                    .to_str()
                    .unwrap(),
                "bytes */100",
                "{spec}"
            );
        }
    }

    #[tokio::test]
    async fn range_one_byte_and_clamped() {
        let route = range_route();
        // one byte
        let resp = dynamic_file(
            State(route.clone()),
            hdr("range", "bytes=0-0"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CONTENT_RANGE)
                .unwrap()
                .to_str()
                .unwrap(),
            "bytes 0-0/100"
        );
        assert_eq!(body_bytes(resp).await, vec![0u8]);

        // clamped end
        let resp = dynamic_file(
            State(route),
            hdr("range", "bytes=95-1000"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CONTENT_RANGE)
                .unwrap()
                .to_str()
                .unwrap(),
            "bytes 95-99/100"
        );
        assert_eq!(body_bytes(resp).await, (95..100u8).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn range_multi_returns_200_full() {
        let route = range_route();
        let resp = dynamic_file(
            State(route),
            hdr("range", "bytes=0-9,20-29"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_bytes(resp).await;
        assert_eq!(body.len(), 100);
    }

    #[tokio::test]
    async fn range_invalid_unit_or_garbage_returns_200_full() {
        let route = range_route();
        // non-bytes unit
        let resp = dynamic_file(
            State(route.clone()),
            hdr("range", "items=0-9"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_bytes(resp).await.len(), 100);

        // garbage
        let resp = dynamic_file(
            State(route),
            hdr("range", "bytes=abc"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_bytes(resp).await.len(), 100);
    }

    #[tokio::test]
    async fn range_if_range_returns_200_full() {
        let route = range_route();
        let mut h = hdr("range", "bytes=0-9");
        h.insert(
            axum::http::header::IF_RANGE,
            axum::http::HeaderValue::from_static("\"x\""),
        );
        let resp = dynamic_file(State(route), h, Path("seg-1-1.m4s".to_string())).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_bytes(resp).await.len(), 100);
    }

    /// A range the request did make is answered exactly: the span's bytes
    /// with `206` and its `Content-Range`, never an empty body standing in
    /// for a span outside the resource.
    #[tokio::test]
    async fn range_answered_is_the_spans_own_bytes() {
        let route = range_route();
        let resp = dynamic_file(
            State(route),
            hdr("range", "bytes=90-99"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        let cr = resp
            .headers()
            .get(axum::http::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert_eq!(cr, "bytes 90-99/100");
        assert_eq!(body_bytes(resp).await, (90..100u8).collect::<Vec<_>>());
    }

    /// The body handed to a range answer is the resource's whole bytes: a
    /// short body would answer a span it does not hold.
    #[tokio::test]
    async fn a_range_answer_carries_the_span_out_of_the_whole_body() {
        let body = Bytes::from((0..100u8).collect::<Vec<_>>());
        let mut h = hdr("range", "bytes=90-99");
        let resp = http::range_response(&h, body.clone(), "video/mp4");
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(body_bytes(resp).await, (90..100u8).collect::<Vec<_>>());

        h.insert(
            axum::http::header::RANGE,
            axum::http::HeaderValue::from_static("bytes=100-199"),
        );
        let unsatisfiable = http::range_response(&h, body, "video/mp4");
        assert_eq!(unsatisfiable.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    }

    #[tokio::test]
    async fn range_404_resource_with_range_still_404() {
        let route = range_route();
        let resp = dynamic_file(
            State(route),
            hdr("range", "bytes=0-9"),
            Path("seg-1-99.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn range_applies_to_spliced_bytes() {
        // A segment the origin presents with its event boxes spliced in: the
        // range is measured on the bytes actually served.
        // We test the helper directly with spliced bytes.
        let trunk = event_trunk();
        let styp: [u8; 12] = [0, 0, 0, 12, b's', b't', b'y', b'p', b'm', b's', b'd', b'h'];
        let mut seg_bytes = Vec::new();
        seg_bytes.extend_from_slice(&styp);
        seg_bytes.extend_from_slice(b"moof_placeholder");
        let body = HlsBody::Resource(Bytes::from(seg_bytes.clone()));
        let spliced = present_segment(&trunk, &spliced_segments(), Some(SegmentSeq::new(1)), body);
        let HlsBody::Resource(spliced_bytes) = spliced else {
            panic!("expected resource");
        };
        assert!(spliced_bytes.len() > seg_bytes.len());
        // Range into spliced bytes
        let h = hdr("range", "bytes=0-11");
        let resp = http::range_response(&h, spliced_bytes.clone(), "video/mp4");
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        let cr = resp
            .headers()
            .get(axum::http::header::CONTENT_RANGE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(cr, format!("bytes 0-11/{}", spliced_bytes.len()));
        assert_eq!(body_bytes(resp).await, spliced_bytes[..12].to_vec());
    }

    #[tokio::test]
    async fn range_dynamic_file_applies_to_spliced_bytes() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        let trunk = route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 8]);
        let styp: [u8; 12] = [0, 0, 0, 12, b's', b't', b'y', b'p', b'm', b's', b'd', b'h'];
        let mut seg_bytes = Vec::new();
        seg_bytes.extend_from_slice(&styp);
        seg_bytes.extend_from_slice(b"moof_placeholder");

        // publish a SCTE-35 event into segment 1 so inject_segment_events changes bytes
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![crate::testutil::video_spec(
            broadcast_core::ids::TrackId::new(1),
        )]);
        let seg_writer = trunk.segment_writer().expect("segment writer");
        seg_writer.set_time_anchor(TimeAnchor {
            pts_90k: 0,
            utc_epoch_ms: 1_000_000_000_000,
        });
        let splice_bytes = test_fixtures::read("scte35/splice-insert-2002.bin");
        let mut timeline = timed_metadata::Timeline::default();
        let ev = timeline.push_scte35(&splice_bytes).unwrap();
        writer.publish_event(
            ev.clone(),
            EventAnchor::Media(ev.at.unwrap_or(MediaTime::from_90khz_ticks(0))),
        );
        seg_writer.note_segment_start(
            media_plane::ids::SegmentSeq::new(1),
            MediaTime::from_90khz_ticks(0),
        );
        seg_writer.note_segment_start(
            media_plane::ids::SegmentSeq::new(2),
            MediaTime::from_90khz_ticks(4_000_000),
        );

        let duration = std::time::Duration::from_secs(4);
        seg_writer
            .try_publish_segment(media_plane::trunk::SegmentEntry::new(
                Bytes::from(seg_bytes.clone()),
                media_plane::ids::SegmentSeq::new(1),
                duration,
                broadcast_core::stage::Instant::from_nanos(0),
                false,
            ))
            .expect("publish segment");

        // compute spliced bytes
        let body = HlsBody::Resource(Bytes::from(seg_bytes.clone()));
        let spliced = present_segment(&trunk, &spliced_segments(), Some(SegmentSeq::new(1)), body);
        let HlsBody::Resource(spliced_bytes) = spliced else {
            panic!("expected resource");
        };

        // Range into the emsg region (byte 12) must reflect spliced bytes, not original.
        let resp = dynamic_file(
            State(route),
            hdr("range", "bytes=12-12"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        let cr = resp
            .headers()
            .get(axum::http::header::CONTENT_RANGE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(cr, format!("bytes 12-12/{}", spliced_bytes.len()));
        let body = body_bytes(resp).await;
        assert_eq!(body, vec![spliced_bytes[12]]);
        // sanity: differs from the unspliced byte at offset 12 ('m' of moof)
        assert_ne!(spliced_bytes[12], b'm');
    }

    #[tokio::test]
    async fn range_last_less_than_first_is_ignored() {
        // RFC 9110 §14.1.1: first-pos <= last-pos is required, and §14.2: an
        // invalid Range is ignored, so the full body is served with 200.
        let route = range_route();
        let resp = dynamic_file(
            State(route),
            hdr("range", "bytes=5-3"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(
            resp.headers()
                .get(axum::http::header::CONTENT_RANGE)
                .is_none()
        );
    }

    #[tokio::test]
    async fn range_open_ended_full_returns_206_whole() {
        let route = range_route();
        let resp = dynamic_file(
            State(route),
            hdr("range", "bytes=0-"),
            Path("seg-1-1.m4s".to_string()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CONTENT_RANGE)
                .unwrap()
                .to_str()
                .unwrap(),
            "bytes 0-99/100"
        );
        assert_eq!(body_bytes(resp).await, (0..100u8).collect::<Vec<_>>());
    }

    /// Issue #2441: a window holding segments from two init generations must
    /// render one Period per generation, each naming its OWN versioned init
    /// URL, and each of those URLs must resolve to that generation's bytes.
    #[tokio::test]
    async fn a_window_spanning_two_init_generations_renders_a_period_per_init() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        route.publish_new_program(program);
        route.set_track_specs(
            program,
            vec![crate::testutil::video_spec(
                broadcast_core::ids::TrackId::new(1),
            )],
        );
        let first_init = vec![0xAA; 8];
        let second_init = vec![0xBB; 8];
        route.set_init(program, first_init.clone());
        for seq in 1..=2u32 {
            route
                .add_segment(
                    program,
                    SegmentInfo::new(
                        crate::testutil::video_segment(
                            seq,
                            Duration::from_secs(4) * (seq - 1),
                            Duration::from_secs(4),
                        ),
                        Duration::from_secs(4),
                        seq,
                    )
                    .with_part_count(2),
                )
                .expect("add_segment");
        }
        route.set_init(program, second_init.clone());
        for seq in 3..=4u32 {
            route
                .add_segment(
                    program,
                    SegmentInfo::new(
                        crate::testutil::video_segment(
                            seq,
                            Duration::from_secs(4) * (seq - 1),
                            Duration::from_secs(4),
                        ),
                        Duration::from_secs(4),
                        seq,
                    )
                    .with_part_count(2),
                )
                .expect("add_segment");
        }
        let ll_hls = route.ll_hls(program).expect("program published");
        let instance = ll_hls.instance();
        let initialization = |generation| {
            format!("initialization=\"init-$RepresentationID$-{instance}-{generation}.mp4\"")
        };

        let now = jiff::Timestamp::from_second(1_700_000_000).expect("in range");
        let mpd = crate::output::dash::render_mpd_at(&route, now).expect("renders");
        assert_eq!(mpd.matches("<Period ").count(), 2, "{mpd}");
        let (first, second) = mpd
            .split_once("<Period id=\"1\"")
            .expect("a second Period for the second init generation");
        assert!(first.contains(&initialization(1)), "{mpd}");
        assert!(!first.contains(&initialization(2)), "{mpd}");
        assert!(second.contains(&initialization(2)), "{mpd}");
        assert!(second.contains("startNumber=\"3\""), "{mpd}");

        for (generation, expected) in [(1u32, first_init), (2, second_init)] {
            let resp = dynamic_file(
                State(Arc::clone(&route)),
                HeaderMap::new(),
                Path(format!("init-1-{instance}-{generation}.mp4")),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK, "generation {generation}");
            assert_eq!(
                body_bytes(resp).await,
                expected,
                "generation {generation}'s own init bytes"
            );
        }
    }

    /// The gauge of genuine blocking waits rises while one is in flight and
    /// returns when the wait ends: a guard that never decrements leaks upward
    /// for the life of the process. The recorder is the test's own, so waits of
    /// other tests do not move it.
    #[test]
    fn the_blocking_request_gauge_tracks_its_guard() {
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        let gauge = || {
            handle
                .render()
                .lines()
                .find(|line| line.starts_with(crate::prometheus::ACTIVE_BLOCKING_REQUESTS))
                .and_then(|line| line.rsplit(' ').next()?.parse::<f64>().ok())
                .expect("the gauge is rendered")
        };
        metrics::with_local_recorder(&recorder, || {
            let guard = BlockingRequestGuard::new();
            assert_eq!(gauge(), 1.0);
            drop(guard);
            assert_eq!(gauge(), 0.0);
        });
    }

    /// `latest_progress` names the open segment (the one with parts), not the
    /// last closed one, and counts its parts: the in-progress abuse bound is
    /// measured from it.
    #[test]
    fn latest_progress_is_the_open_segment_with_its_parts() {
        let route = make_route();
        let serving = route
            .serving(crate::route::SPTS_PROGRAM_ID)
            .expect("program published");
        assert_eq!(
            serving.latest_progress(),
            (media_plane::ids::SegmentSeq::new(2), 2)
        );
    }
}
