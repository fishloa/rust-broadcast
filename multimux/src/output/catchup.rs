//! `CatchupOutput`: the HTTP surface for catch-up / time-shift /
//! VOD-from-live serving over the DVR archive (issue #900), a thin axum
//! adapter over [`dvr_runtime`]'s archive reading and merge planning,
//! mounted and gated exactly like every other [`crate::output::Output`] (so
//! it shares the output auth every other output gets from
//! `crate::origin::router`'s `output_auth_gate`).
//!
//! Requires the route's DVR archive to be enabled
//! (`crate::config::Route::dvr.enabled`) — `crate::config::Route::validate_standalone`
//! rejects a `"catchup"` output configured without it. The handlers still
//! check defensively (`RouteHandle::catchup_archive` returning `None`), in
//! case that invariant is ever bypassed.
//!
//! # Three routes, one archive
//!
//! - `GET /catchup.m3u8[?window_secs=N]` — a live-continuing playlist
//!   spanning the archive plus whatever the live `Trunk` has closed since the
//!   archive was last polled ([`dvr_runtime::read::merge`]). `window_secs`
//!   bounds it to the trailing N seconds.
//! - `GET /vod/p{N}.m3u8` — exactly one archived period's segments,
//!   `#EXT-X-ENDLIST` and `PLAYLIST-TYPE:VOD` once that period is
//!   definitively finished (a later period holds segments); otherwise the
//!   same still-growing shape, restricted to that one period.
//! - `GET /catchup/seg-{seq}.{ext}` — the resource route both playlists
//!   reference: archived bytes read off disk when `seq` is in the archive,
//!   or the still-unarchived tail from the same
//!   `hls_runtime::server::HlsOrigin` every other output resolves against.
//!   `GET /catchup/init-p{N}.mp4` serves an archived period's init, the byte
//!   range its playlist's `EXT-X-MAP` names.
//!
//! Every archive read runs on the blocking pool under the route's scan
//! semaphore, through the route's own [`dvr_runtime::fs::FsArchive`] of the
//! requested program.
//!
//! # Selecting a program
//!
//! On a multi-program (MPTS) route every program records into its own
//! archive (see `crate::dvr`). Each of the routes above takes an optional
//! `program` query parameter naming the program by its MPEG-2
//! `program_number` (the DVB `service_id`, `?program=1538`); absent (or `0`,
//! never a service's `program_number`) is the default program, exactly as on
//! a single-program route. Every URI a non-default program's playlists list
//! carries the same parameter, and the init of its still-live tail is served
//! under `catchup/` too (`catchup/init-….mp4?program=1538`), since the
//! route's shared resource route serves the default program only. A program
//! the route neither serves nor found archived answers as a route without an
//! archive does; a program with archived segments but no live program (gone
//! after a replace, or not yet announced since a restart) is served from the
//! archive alone.
//!
//! Mounted under `/catchup*`/`/vod/*` (two-segment paths), never at the
//! same single-segment `/:file` shape `crate::origin::resource`'s shared
//! catch-all owns.

#[cfg(all(test, feature = "whip", feature = "whep"))]
#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use broadcast_core::stage::Instant;
use dvr_runtime::PeriodNum;
use dvr_runtime::fs::FsArchive;
use dvr_runtime::read::{
    ArchiveScan, CatchupSegment, InitRef, LiveSegment, PlaylistError, ReadError,
};
use hls_runtime::server::{DEFAULT_TRACK_ID, HlsBody, HlsRequest};
use media_plane::egress::{AwaitPolicy, EgressResponse, ServedEgress};
use media_plane::ids::Generation;
use serde::Deserialize;
use transmux::Container;

use crate::dvr::ProgramArchive;
use crate::http;
use crate::origin::resource::cors_preflight;
use crate::output::{Output, OutputKind};
use crate::route::RouteHandle;

/// The catch-up/VOD-from-live [`Output`] — see the module docs.
#[derive(Debug, Default)]
pub struct CatchupOutput;

impl Output for CatchupOutput {
    fn kind(&self) -> OutputKind {
        OutputKind::Catchup
    }

    /// Routes (relative — mounted by the origin under `/{stream}/`):
    /// - `GET /catchup.m3u8`
    /// - `GET /vod/{period}` (`period` is `p{N}.m3u8`)
    /// - `GET /catchup/{file}` (`file` is `seg-{seq}.{ext}` or `init-p{N}.mp4`)
    fn manifest_routes(&self, route: Arc<RouteHandle>) -> Router {
        Router::new()
            .route(
                "/catchup.m3u8",
                get(catchup_playlist).options(cors_preflight),
            )
            .route("/vod/{period}", get(vod_playlist).options(cors_preflight))
            .route(
                "/catchup/{file}",
                get(catchup_resource).options(cors_preflight),
            )
            .with_state(route)
    }
}

/// How a catch-up playlist names an init: see [`init_uri_of`].
struct InitNaming {
    ll_hls: Option<Arc<hls_runtime::server::HlsOrigin>>,
    shared: bool,
    archive: dvr_runtime::ArchiveContainer,
}

/// The URIs of a catch-up playlist: segments are `catchup/seg-{seq}.{ext}`,
/// relative to where both playlist endpoints are served, each carrying the
/// program's query; the `#EXT-X-MAP` URI of an [`InitRef`] comes from `init`
/// (RFC 8216bis §4.4.4.5, required for fMP4), `None` for the `MpegTs`
/// container. It owns what it names, so a streamed body can carry it.
struct CatchupUris {
    ext: &'static str,
    program: ProgramSelector,
    init: Option<InitNaming>,
}

impl dvr_runtime::read::CatchupUris<Generation> for CatchupUris {
    fn segment(&self, seq: media_plane::ids::SegmentSeq, _duration: Duration) -> String {
        format!("catchup/seg-{seq}.{}{}", self.ext, self.program.uri_query())
    }

    fn map(&self, init: InitRef<Generation>) -> Option<String> {
        self.init.as_ref().and_then(|naming| {
            init_uri_of(
                naming.ll_hls.as_deref(),
                naming.shared,
                self.program,
                naming.archive,
                init,
            )
        })
    }
}

/// The dynamic-filename extension (without the leading `.`) for `route`'s
/// configured container: the one the origin itself names its segments and
/// parts with.
fn container_ext(container: Container) -> &'static str {
    container.segment_extension()
}

/// The `#EXT-X-MAP` URI of an [`InitRef`], relative to the catch-up
/// playlists (which sit at `/{stream}/`): an archived period's init is served
/// by this module's own resource route (`catchup/init-p{N}.mp4`), a segment
/// still in the live origin names the origin's versioned init resource
/// (`HlsOrigin::init_name`).
///
/// `None` when `archive` serves no init file at all (a non-fMP4 archive): the
/// segment is then listed without an `#EXT-X-MAP`, which a self-initialising
/// segment has none of either.
///
/// `shared` says whether the route's shared resource route serves the live
/// program (it serves the default program id only): when it does not, a live
/// init is named under `catchup/` with the program's query.
fn init_uri_of(
    ll_hls: Option<&hls_runtime::server::HlsOrigin>,
    shared: bool,
    program: ProgramSelector,
    archive: dvr_runtime::ArchiveContainer,
    init: InitRef<Generation>,
) -> Option<String> {
    let query = program.uri_query();
    let live = |name: String| {
        if shared {
            name
        } else {
            format!("catchup/{name}{query}")
        }
    };
    match init {
        InitRef::Live(generation) => Some(live(ll_hls.map_or_else(
            || hls_runtime::server::InitFile::current_name(DEFAULT_TRACK_ID),
            |o| o.init_name(DEFAULT_TRACK_ID, generation),
        ))),
        InitRef::Archived { period, .. } => dvr_runtime::layout::init_file_name(period, archive)
            .map(|name| format!("catchup/{name}{query}")),
        _ => Some(live(hls_runtime::server::InitFile::current_name(
            DEFAULT_TRACK_ID,
        ))),
    }
}

/// The program a catch-up request names (see
/// [the module docs](self#selecting-a-program)).
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct ProgramSelector {
    /// The program's `program_number`; omitted or `0` is the default program.
    program: Option<u16>,
}

impl ProgramSelector {
    /// The `program_number` named, if any (`0` names none).
    fn program_number(self) -> Option<u16> {
        self.program.filter(|&n| n != 0)
    }

    /// The archive this request reads on `route`: the default one with no
    /// program, or for the route's `dvb_service_id` (an alias of the
    /// default), `<route>@<program_number>` otherwise.
    fn archive(self, route: &RouteHandle) -> ProgramArchive {
        let service = route.dvr_config().and_then(|config| config.dvb_service_id);
        self.program_number()
            .map_or(ProgramArchive::Default, |program_number| {
                ProgramArchive::select(program_number, service, route.multi_program())
            })
    }

    fn is_default(self) -> bool {
        self.program_number().is_none()
    }

    /// The query string every URI of this program's playlists carries.
    fn uri_query(self) -> String {
        self.program_number()
            .map_or_else(String::new, |n| format!("?program={n}"))
    }
}

/// `p{N}.m3u8` -> `N`.
fn parse_period_filename(file: &str) -> Option<u32> {
    match dvr_runtime::layout::classify(file, dvr_runtime::ArchiveContainer::Fmp4) {
        Some(dvr_runtime::layout::ArchiveFile::Playlist(period)) => Some(period.value()),
        _ => None,
    }
}

#[derive(Debug, Default, Deserialize)]
/// Query parameters accepted by a catch-up playlist request: an optional trailing time window and programme selector.
pub struct CatchupPlaylistQuery {
    /// Bound the catch-up window to this many trailing seconds (see
    /// [`dvr_runtime::read::window`]). Omitted or `0`: the whole archive
    /// plus the live tail.
    window_secs: Option<u64>,
    /// The program's `program_number`; see [`ProgramSelector`].
    program: Option<u16>,
}

/// Log what a scan could not read; the readable periods are still served.
fn report_scan(route: &RouteHandle, scan: &ArchiveScan) {
    for (period, error) in &scan.unreadable {
        tracing::warn!(
            route = %route.name(),
            period = period.value(),
            %error,
            "catch-up: skipping an unreadable archive period"
        );
    }
    for conflict in &scan.conflicts {
        tracing::warn!(
            route = %route.name(),
            seq = conflict.seq.value(),
            kept = conflict.kept.value(),
            dropped = conflict.dropped.value(),
            "catch-up: two archive periods claim one sequence number; serving the earlier"
        );
    }
}

/// Read the newest archive periods covering `window` (the whole archive for
/// none) on the blocking pool under a scan permit.
async fn scan_archive(
    route: &RouteHandle,
    archive: Arc<FsArchive>,
    window: Option<Duration>,
) -> Result<ArchiveScan, ScanError> {
    let scan = run_scan(route, move || archive.scan_tail(window)).await??;
    report_scan(route, &scan);
    Ok(scan)
}

/// `GET /catchup.m3u8` — see the module docs.
async fn catchup_playlist(
    State(route): State<Arc<RouteHandle>>,
    Query(q): Query<CatchupPlaylistQuery>,
) -> Response {
    let program = ProgramSelector { program: q.program };
    let live_serving = http::resolution_response(route.resolve_archive(program.archive(&route)));
    let (Some(dvr), Some(archive)) = (
        route.dvr_config(),
        route.catchup_archive(program.archive(&route)),
    ) else {
        return match live_serving {
            Ok(_) => StatusCode::NOT_FOUND.into_response(),
            Err(resp) => *resp,
        };
    };
    let ext = container_ext(route.container());
    let window = q
        .window_secs
        .map(Duration::from_secs)
        .filter(|w| !w.is_zero());
    let (serving, live_error) = match live_serving {
        Ok(serving) => (Some(serving), None),
        Err(resp) => (None, Some(resp)),
    };
    // The live tail in the numbers the origin's playlist and the archive use
    // (the origin's offset plus the `Trunk`'s number, audit r07-C5, #1083).
    let ll_hls = serving.as_ref().map(|serving| serving.ll_hls());
    let live: Vec<LiveSegment<Generation>> = ll_hls
        .iter()
        .flat_map(|ll_hls| {
            let offset = ll_hls.media_sequence_offset();
            ll_hls.closed_segments().into_iter().filter_map(move |s| {
                LiveSegment::from_trunk(offset, s.sequence_number, s.duration, s.init_generation)
                    .map(|live| live.with_discontinuous(s.discontinuous))
            })
        })
        .collect();
    let shared = program.is_default() && serving.as_ref().is_some_and(|s| s.is_default_program());
    let uris = CatchupUris {
        ext,
        program,
        init: matches!(route.container(), Container::Fmp4).then_some(InitNaming {
            ll_hls,
            shared,
            archive: crate::dvr::archive_container(route.container()),
        }),
    };
    let retention_active = dvr.retention_active();
    let Some(window) = window else {
        return catchup_streamed(
            Arc::clone(&route),
            archive,
            uris,
            live,
            live_error,
            retention_active,
        )
        .await;
    };
    let (archived, leading_discontinuities) =
        match scan_archive(&route, archive, Some(window)).await {
            Ok(scan) => (scan.segments, scan.leading_discontinuities),
            Err(e) => {
                tracing::error!(error = %e, "catch-up: archive scan failed");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        };
    // No live program (gone after a replace, or not yet announced since a
    // restart): the archive alone, as the VOD route serves it.
    if let Some(resp) = live_error
        && archived.is_empty()
    {
        return *resp;
    }
    let combined = dvr_runtime::read::merge(&archived, &live);
    let windowed = dvr_runtime::read::window(&combined, Some(window));
    let Ok(body) = dvr_runtime::read::render_catchup(
        &windowed.segments,
        &uris,
        dvr_runtime::read::CatchupKind::Live {
            removes_leading: true,
            discontinuity_sequence: leading_discontinuities
                .saturating_add(windowed.dropped_discontinuities),
        },
    ) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    (
        [(header::CONTENT_TYPE, crate::http::PLAYLIST_CONTENT_TYPE)],
        body,
    )
        .into_response()
}

struct CatchupStream {
    route: Arc<RouteHandle>,
    archive: Arc<FsArchive>,
    periods: std::vec::IntoIter<PeriodNum>,
    fold: dvr_runtime::read::CatchupFold,
    live: Vec<LiveSegment<Generation>>,
    uris: CatchupUris,
    writer: dvr_runtime::read::CatchupWriter,
    stage: StreamStage,
}

#[derive(Clone, Copy)]
enum StreamStage {
    Header,
    Periods,
    Live,
    End,
    Done,
}

fn stream_failure(error: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::other(error.to_string())
}

impl CatchupStream {
    fn into_stream(self) -> impl futures_util::Stream<Item = Result<bytes::Bytes, std::io::Error>> {
        futures_util::stream::try_unfold(self, |mut state| async move {
            Ok::<_, std::io::Error>(
                state
                    .next_text()
                    .await?
                    .map(|text| (bytes::Bytes::from(text), state)),
            )
        })
    }

    async fn next_text(&mut self) -> Result<Option<String>, std::io::Error> {
        loop {
            match self.stage {
                StreamStage::Header => {
                    self.stage = StreamStage::Periods;
                    return self.writer.header().map(Some).map_err(stream_failure);
                }
                StreamStage::Periods => {
                    let Some(period) = self.periods.next() else {
                        self.stage = StreamStage::Live;
                        continue;
                    };
                    let playlist = match read_period(&self.route, &self.archive, period).await {
                        Ok(Some(playlist)) => playlist,
                        Ok(None) => continue,
                        Err(_) => return Err(stream_failure("archive scan failed")),
                    };
                    let chunk = self.fold.archived(&playlist.segments);
                    if chunk.is_empty() {
                        continue;
                    }
                    return self
                        .writer
                        .chunk(&chunk, &self.uris)
                        .map(Some)
                        .map_err(stream_failure);
                }
                StreamStage::Live => {
                    self.stage = StreamStage::End;
                    let chunk = self.fold.live(&self.live);
                    return self
                        .writer
                        .chunk(&chunk, &self.uris)
                        .map(Some)
                        .map_err(stream_failure);
                }
                StreamStage::End => {
                    self.stage = StreamStage::Done;
                    return self.writer.end().map(Some).map_err(stream_failure);
                }
                StreamStage::Done => return Ok(None),
            }
        }
    }
}

/// One period's parsed playlist, `None` (logged) when it cannot be read, and
/// the `500` response when the read task itself failed.
async fn read_period(
    route: &RouteHandle,
    archive: &Arc<FsArchive>,
    period: PeriodNum,
) -> Result<Option<Arc<dvr_runtime::read::PeriodPlaylist>>, Response> {
    let reader = Arc::clone(archive);
    match run_scan(route, move || reader.period(period)).await {
        Ok(Ok(playlist)) => Ok(Some(playlist)),
        Ok(Err(error)) => {
            tracing::warn!(
                route = %route.name(),
                period = period.value(),
                %error,
                "catch-up: skipping an unreadable archive period"
            );
            Ok(None)
        }
        Err(e) => {
            tracing::error!(error = %e, "catch-up: archive scan failed");
            Err(StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
    }
}

/// The whole-archive catch-up playlist, written period by period: a first
/// pass reads the periods in sequence order to learn what the header states
/// (target duration, first sequence number, version), a second streams the
/// records, so a request holds one period and the response writer's chunk,
/// never the archive. A period that was readable in the first pass and is
/// gone in the second is skipped: the segments after it are marked
/// discontinuous (they no longer follow their predecessor), every chunk
/// already written is whole segment records, so what was served stays a valid
/// Media Playlist that simply lacks that period.
async fn prepare_catchup_stream(
    route: Arc<RouteHandle>,
    archive: Arc<FsArchive>,
    uris: CatchupUris,
    live: Vec<LiveSegment<Generation>>,
    live_error: Option<Box<Response>>,
    removes_leading: bool,
) -> Result<CatchupStream, Response> {
    let numbers = match run_scan(&route, {
        let archive = Arc::clone(&archive);
        move || archive.periods()
    })
    .await
    {
        Ok(Ok(numbers)) => numbers,
        Ok(Err(e)) => {
            tracing::error!(error = %e, "catch-up: archive listing failed");
            return Err(StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
        Err(e) => {
            tracing::error!(error = %e, "catch-up: archive listing failed");
            return Err(StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
    };
    let mut order: Vec<(media_plane::ids::SegmentSeq, PeriodNum)> =
        Vec::with_capacity(numbers.len());
    for period in numbers {
        match read_period(&route, &archive, period).await {
            Ok(Some(playlist)) => {
                if let Some(first) = playlist.segments.first() {
                    order.push((first.seq, period));
                }
            }
            Ok(None) => {}
            Err(resp) => return Err(resp),
        }
    }
    order.sort_unstable();
    let mut fold = dvr_runtime::read::CatchupFold::new();
    let mut summary = dvr_runtime::read::CatchupSummary::new();
    let mut readable = Vec::with_capacity(order.len());
    for (_, period) in order {
        let Some(playlist) = read_period(&route, &archive, period).await? else {
            continue;
        };
        readable.push(period);
        let chunk = fold.archived::<Generation>(&playlist.segments);
        if summary.observe(&chunk, &uris).is_err() {
            return Err(StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
    }
    let archive_max = fold.archive_max();
    if let Some(resp) = live_error
        && archive_max.is_none()
    {
        return Err(*resp);
    }
    for conflict in fold.conflicts() {
        tracing::warn!(
            route = %route.name(),
            seq = conflict.seq.value(),
            kept = conflict.kept.value(),
            dropped = conflict.dropped.value(),
            "catch-up: two archive periods claim one sequence number; serving the earlier"
        );
    }
    let tail = fold.live(&live);
    if summary.observe(&tail, &uris).is_err() {
        return Err(StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    let discontinuity_sequence = match readable.first() {
        Some(&first) => {
            let archive = Arc::clone(&archive);
            match run_scan(&route, move || archive.period_discontinuity_base(first)).await {
                Ok(Ok(base)) => base,
                Ok(Err(e)) => {
                    tracing::error!(error = %e, "catch-up: discontinuity count unreadable");
                    return Err(StatusCode::INTERNAL_SERVER_ERROR.into_response());
                }
                Err(e) => {
                    tracing::error!(error = %e, "catch-up: discontinuity count unreadable");
                    return Err(StatusCode::INTERNAL_SERVER_ERROR.into_response());
                }
            }
        }
        None => 0,
    };
    let writer = dvr_runtime::read::CatchupWriter::new(
        &summary,
        dvr_runtime::read::CatchupKind::Live {
            removes_leading,
            discontinuity_sequence,
        },
    );
    Ok(CatchupStream {
        route,
        archive,
        periods: readable.into_iter(),
        fold: dvr_runtime::read::CatchupFold::bounded_to(archive_max),
        live,
        uris,
        writer,
        stage: StreamStage::Header,
    })
}

async fn catchup_streamed(
    route: Arc<RouteHandle>,
    archive: Arc<FsArchive>,
    uris: CatchupUris,
    live: Vec<LiveSegment<Generation>>,
    live_error: Option<Box<Response>>,
    removes_leading: bool,
) -> Response {
    let state =
        match prepare_catchup_stream(route, archive, uris, live, live_error, removes_leading).await
        {
            Ok(state) => state,
            Err(resp) => return resp,
        };
    (
        [(header::CONTENT_TYPE, crate::http::PLAYLIST_CONTENT_TYPE)],
        axum::body::Body::from_stream(state.into_stream()),
    )
        .into_response()
}

/// `GET /vod/p{N}.m3u8` — see the module docs.
async fn vod_playlist(
    State(route): State<Arc<RouteHandle>>,
    Path(period_file): Path<String>,
    Query(program): Query<ProgramSelector>,
) -> Response {
    let Some(archive) = route.catchup_archive(program.archive(&route)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(period) = parse_period_filename(&period_file).map(PeriodNum::new) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let ext = container_ext(route.container());
    let view = run_scan(&route, move || {
        let playlist = archive.period(period)?;
        let closed = archive.period_is_closed(period)?;
        Ok::<_, ReadError>((playlist, closed))
    })
    .await;
    let (playlist, closed) = match view {
        Ok(Ok(view)) => view,
        Ok(Err(ReadError::Playlist(PlaylistError::NotFound))) => {
            return StatusCode::NOT_FOUND.into_response();
        }
        Ok(Err(error)) => {
            count_archive_failure(&route);
            tracing::error!(route = %route.name(), period = period.value(), %error, "catch-up: period read failed");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        Err(e) => {
            tracing::error!(error = %e, "catch-up: period read task failed");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let segments: Vec<CatchupSegment<Generation>> =
        playlist.segments.iter().map(CatchupSegment::from).collect();
    if segments.is_empty() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let archive = crate::dvr::archive_container(route.container());
    let uris = CatchupUris {
        ext,
        program,
        init: matches!(route.container(), Container::Fmp4).then_some(InitNaming {
            ll_hls: None,
            shared: false,
            archive,
        }),
    };
    let Ok(body) = dvr_runtime::read::render_catchup(
        &segments,
        &uris,
        dvr_runtime::read::CatchupKind::Period { closed },
    ) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    (
        [(header::CONTENT_TYPE, crate::http::PLAYLIST_CONTENT_TYPE)],
        body,
    )
        .into_response()
}

/// How many archive reads of `route` run on the blocking pool at once, held
/// by all three catch-up paths: the route's `catchup_concurrent_scans`.
fn concurrent_scans(route: &RouteHandle) -> usize {
    route
        .dvr_config()
        .map_or(crate::dvr::DEFAULT_CATCHUP_CONCURRENT_SCANS, |config| {
            config.catchup_concurrent_scans
        })
}

/// The route's own scan pool, so one route's slow archive never holds the
/// permits another route's viewers wait for.
fn scan_permit(route: &RouteHandle) -> &Arc<tokio::sync::Semaphore> {
    route
        .catchup_scans()
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(concurrent_scans(route))))
}

#[derive(Debug, thiserror::Error)]
enum ScanError {
    #[error("scan pool closed")]
    Closed,
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
    #[error("archive cannot be read: {0}")]
    Read(#[from] ReadError),
}

/// Run `scan` on the blocking pool under a scan permit. The permit moves into
/// the blocking task, so a request dropped mid-scan (a client disconnect)
/// does not free the slot while the scan it bounds is still running.
async fn run_scan<T: Send + 'static>(
    route: &RouteHandle,
    scan: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ScanError> {
    run_scan_on(scan_permit(route), scan).await
}

async fn run_scan_on<T: Send + 'static>(
    pool: &Arc<tokio::sync::Semaphore>,
    scan: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ScanError> {
    let permit = Arc::clone(pool)
        .acquire_owned()
        .await
        .map_err(|_| ScanError::Closed)?;
    Ok(tokio::task::spawn_blocking(move || {
        let _permit = permit;
        scan()
    })
    .await?)
}

fn count_archive_failure(route: &RouteHandle) {
    metrics::counter!(
        crate::prometheus::DVR_ARCHIVE_READ_ERRORS_TOTAL,
        "route" => route.name().to_string(),
    )
    .increment(1);
}

/// Answer an archive read: the bytes, `404` for an absent or evicted period
/// or segment, `500` (logged and counted) for anything that may hold the
/// resource but cannot be read.
fn archive_read_response(
    route: &RouteHandle,
    name: &str,
    read: Result<Option<Result<bytes::Bytes, ReadError>>, ScanError>,
) -> Response {
    match read {
        Ok(Some(Ok(bytes))) => (
            [(
                header::CONTENT_TYPE,
                crate::origin::resource::resource_content_type(route.container(), name),
            )],
            bytes,
        )
            .into_response(),
        Ok(None | Some(Err(ReadError::Gone { .. }))) => StatusCode::NOT_FOUND.into_response(),
        Ok(Some(Err(e))) => {
            count_archive_failure(route);
            tracing::error!(route = %route.name(), error = %e, name, "catch-up: failed reading archived bytes");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, name, "catch-up: archive read task failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// `GET /catchup/seg-{seq}.{ext}` — archived bytes read from disk when `seq`
/// is archived; otherwise the live `Trunk`'s still-unarchived tail, resolved
/// through the same `HlsOrigin` the shared resource route uses for
/// `seg-{track}-{seq}.{ext}`. One filename grammar, either source.
async fn catchup_resource(
    State(route): State<Arc<RouteHandle>>,
    Path(file): Path<String>,
    Query(program): Query<ProgramSelector>,
) -> Response {
    let ext = container_ext(route.container());
    if let Some(period) = dvr_runtime::layout::parse_init_file_name(&file) {
        return catchup_init(&route, program.archive(&route), period).await;
    }
    if file.starts_with(LIVE_INIT_PREFIX) {
        return live_resource(&route, program.archive(&route), file);
    }
    let Some(seq) = parse_seg_filename(&file, ext) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(archive) = route.catchup_archive(program.archive(&route)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let found = run_scan(&route, move || {
        match archive.find(media_plane::ids::SegmentSeq::new(seq)) {
            Ok(found) => found.map(|segment| archive.read(&segment)),
            Err(error) => Some(Err(error)),
        }
    })
    .await;
    if !matches!(found, Ok(None)) {
        return archive_read_response(&route, &file, found);
    }

    // Not archived (yet): the still-live tail.
    live_resource(
        &route,
        program.archive(&route),
        hls_runtime::server::SegmentFile::legacy_name(
            hls_runtime::server::SEGMENT_PREFIX,
            DEFAULT_TRACK_ID,
            u64::from(seq),
            ext,
        ),
    )
}

/// The prefix of the live origin's init resource names a catch-up playlist
/// lists under `catchup/` when the shared resource route does not serve its
/// program.
const LIVE_INIT_PREFIX: &str = "init-";

/// `live_name` from `program`'s live origin. A one-shot, non-blocking
/// resolve: the client only requests a resource a playlist just listed.
fn live_resource(route: &RouteHandle, program: ProgramArchive, live_name: String) -> Response {
    let serving = match http::resolution_response(route.resolve_archive(program)) {
        Ok(serving) => serving,
        Err(resp) => return *resp,
    };
    let ll_hls = serving.ll_hls();
    let now = Instant::from_nanos(0);
    let policy = AwaitPolicy::new(now);
    let request = HlsRequest::Resource {
        name: live_name.clone(),
    };
    match ll_hls.resolve(request, now, policy) {
        EgressResponse::Ready {
            body: HlsBody::Resource(bytes),
            ..
        } => (
            [(
                header::CONTENT_TYPE,
                crate::origin::resource::resource_content_type(route.container(), &live_name),
            )],
            bytes,
        )
            .into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `GET /catchup/init-p{N}.mp4`: the init of archive period `N`, the byte
/// range its playlist's `EXT-X-MAP` names. `404` for a TS route, an unknown
/// or evicted period, or one with no segment yet; a playlist that exists but
/// cannot be read or is rejected is a `500`, never a `404`.
async fn catchup_init(route: &RouteHandle, program: ProgramArchive, period: PeriodNum) -> Response {
    let container = crate::dvr::archive_container(route.container());
    let Some(name) = dvr_runtime::layout::init_file_name(period, container) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(archive) = route.catchup_archive(program) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let read = run_scan(route, move || archive.period_init(period).transpose()).await;
    archive_read_response(route, &name, read)
}

fn parse_seg_filename(file: &str, ext: &str) -> Option<u32> {
    let suffix = format!(".{ext}");
    broadcast_net::canonical::decimal(file.strip_prefix("seg-")?.strip_suffix(&suffix)?)
}
