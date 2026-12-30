//! `DashOutput`: the DASH [`crate::output::Output`] implementation (issue
//! #663 P4) — an HTTP adapter over `dash_runtime::server`'s live-origin
//! engine, which plans the Periods of the program's window and assembles
//! `manifest.mpd` (issue #4229). This module keeps only the route: it
//! resolves the program, hands the engine the route's window, track specs,
//! target/part targets and the presentation origin, and turns a `None` render
//! into `503`, through the same one adapter every other output uses
//! (`crate::http::resolve_blocking`/`crate::http::into_response`).
//! Init/segment byte ranges are the origin's *shared* resource route
//! (`crate::origin::resource`) — the exact same bytes [`crate::output::hls`]
//! serves; this module only serves the manifest (see `crate::output` module
//! docs for why the byte-serving is shared, not per-output).
//!
//! # Addressing (why `$Number$`, not `$Time$`)
//!
//! The shared resource route names closed segments `seg-{track}-{seq}.m4s`,
//! where `{seq}` is a plain monotonic sequence number — **not** a
//! cumulative-duration timestamp, so `SegmentTemplate`'s `$Time$` would not
//! match those filenames. The engine renders `$Number$` and states each
//! segment of the window in a `SegmentTimeline`: `S@t` where the track's samples
//! in it start, `S@d` how long they last, and `SegmentTemplate@startNumber` the
//! number of the oldest segment of the Period (issue #5385).
//!
//! # One `AdaptationSet` per track
//!
//! The segments of a program with audio and video carry both, for HLS. A
//! `Representation` holds one track (DASH-IF IOP 4.3 3.2.1), and a browser
//! refuses a segment with a track its `Representation` does not name, so each
//! audio and video track of such a program is an `AdaptationSet` of its own,
//! whose resources (`track-{id}-init-1-….mp4`, `track-{id}-seg-1-<N>.m4s`) are
//! that one track of the shared segments (`crate::origin::track`).
//!
//! A program whose segments hold one track is served as it is: one
//! `Representation`, from the program's recorded
//! [`transmux::TrackSpec`]s, with its `track_id` forced to
//! `dash_runtime::server::DEFAULT_REPRESENTATION_TRACK` so the DASH client's
//! `$RepresentationID$` substitution produces the same
//! `init-1-….mp4`/`seg-1-<N>.m4s` filenames the shared resource route
//! serves, regardless of the source's own track numbering.
//!
//! # Track selection (issue #776)
//!
//! A routine DVB multiplex's first elementary stream is often teletext,
//! DSM-CC or SCTE-35 — an opaque data track with no derivable RFC 6381 codec
//! string — and rejecting the whole route for it served a **permanent**
//! `503` while a representable video/audio track sat behind it in the PMT's
//! track list. `dash_runtime::server::select_representable_track` skips to
//! the first track (preferring video) that the real `transmux::DashPackager`
//! accepts. Only a track set with genuinely **no** representable track is
//! still a `503`.
//!
//! # One adapter, two flavours
//!
//! The same adapter serves `manifest.mpd` and the LL-DASH `manifest-ll.mpd`:
//! `DashFlavour` selects whether the engine adds the low-latency fields to
//! the same document (the route itself is mounted by
//! [`crate::output::ll_dash`], issue #663 P4.2 / #721 / #2448).

use jiff::Timestamp;
use std::sync::Arc;

#[cfg(all(test, feature = "whip", feature = "whep"))]
use broadcast_core::ids::TrackId;

use axum::Router;
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use media_plane::egress::{AwaitPolicy, CachePolicy, EgressResponse, ServedEgress};
use transmux::TrackSpec;

use crate::http::{self};
use crate::origin::resource::cors_preflight;
use crate::output::{Output, OutputKind};
use crate::route::RouteHandle;

/// `pub(crate)` (not private) since issue #663 P4.2: `crate::output::ll_dash`
/// serves the same `application/dash+xml` content type for its LL-DASH
/// manifest and reuses this constant rather than duplicating the literal.
pub(crate) const DASH_MANIFEST_CONTENT_TYPE: &str = "application/dash+xml";

/// The DASH [`Output`]: `manifest.mpd` only. Init/segment bytes are the
/// origin's shared resource route — see the module docs.
pub struct DashOutput;

impl Output for DashOutput {
    fn kind(&self) -> OutputKind {
        OutputKind::Dash
    }

    /// Routes (relative — mounted by the origin under `/{stream}/`):
    /// - `GET /manifest.mpd` — the live MPD.
    fn manifest_routes(&self, route: Arc<RouteHandle>) -> Router {
        Router::new()
            .route("/manifest.mpd", get(manifest).options(cors_preflight))
            .with_state(route)
    }
}

/// `GET /manifest.mpd` — held until the route has an MPD to state (its first segment has
/// closed), then answered; `503` with `Retry-After` when the hold runs out.
async fn manifest(State(route): State<Arc<RouteHandle>>) -> Response {
    serve_mpd(route, DashFlavour::Standard).await
}

/// The shared DASH/LL-DASH manifest handler: resolves `route`'s program and serves whatever
/// `render` produces. A request made before there is an MPD (the program is not announced, no
/// segment has closed, or a replaced route's old segments have expired) is held like a cold
/// HLS playlist; a hold that runs out is a `503` with `Retry-After`.
pub(crate) async fn serve_mpd(route: Arc<RouteHandle>, flavour: DashFlavour) -> Response {
    let serving = match http::resolve_route_program_held(&route).await {
        Ok(serving) => serving,
        Err(resp) => return *resp,
    };
    let trunk = serving.trunk();
    let wait = route.blocking_wait();
    let origin = Arc::new(MpdOrigin { route, flavour });
    let resp = http::resolve_blocking(&trunk, serving.warms(), &origin, (), wait, || ()).await;
    http::into_playlist_response(resp, true, |body| {
        ([(header::CONTENT_TYPE, DASH_MANIFEST_CONTENT_TYPE)], body).into_response()
    })
}

/// The DASH/LL-DASH manifest [`ServedEgress`]: a render of `route`'s current window and track
/// specs. Where there is nothing to state yet it answers [`EgressResponse::Await`] when the route
/// holds cold playlist requests, so the request waits for the next segment like the same request
/// on an HLS playlist. Routed through the same one adapter as every other output, so a manifest
/// route can never drift into its own ad hoc HTTP-mapping logic — see `crate::http`'s own module
/// doc.
struct MpdOrigin {
    route: Arc<RouteHandle>,
    flavour: DashFlavour,
}

impl ServedEgress for MpdOrigin {
    type Request = ();
    type Body = String;

    fn resolve(
        &self,
        _request: (),
        now: broadcast_core::stage::Instant,
        await_policy: AwaitPolicy,
    ) -> EgressResponse<String> {
        match render_mpd_cached(&self.route, self.flavour) {
            Some(body) => EgressResponse::Ready {
                body,
                cache: CachePolicy::NoCache,
            },
            None if self.route.holds_cold_playlist() => {
                EgressResponse::pending(await_policy, now, now)
            }
            None => EgressResponse::NotFound,
        }
    }
}

/// Which manifest flavour the shared renderer produces: the DASH origin
/// engine's `DashFlavour`, re-exported so this crate's routes name one type.
pub(crate) use dash_runtime::server::DashFlavour;

/// The live MPD of `flavour`, served from the program's cache when nothing it
/// depends on has changed since it was rendered.
fn render_mpd_cached(route: &RouteHandle, flavour: DashFlavour) -> Option<String> {
    let serving = route.serving(crate::route::SPTS_PROGRAM_ID)?;
    let origin = route.presentation_origin(crate::route::SPTS_PROGRAM_ID)?;
    serving.cached_mpd(flavour, || {
        render_mpd_at_with_flavour(route, origin, Timestamp::now(), flavour)
    })
}

/// Render `route`'s current window as the low-latency flavour of the MPD with
/// an explicit presentation `origin` for `availabilityStartTime`, so a test can
/// freeze the wall-clock value.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) fn render_ll_dash_mpd_at(route: &RouteHandle, origin: Timestamp) -> Option<String> {
    render_mpd_at_with_flavour(route, origin, origin, DashFlavour::LowLatency)
}

/// Render the MPD with an explicit presentation `origin` for
/// `availabilityStartTime`, so a golden can freeze the wall-clock value.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) fn render_mpd_at(route: &RouteHandle, origin: Timestamp) -> Option<String> {
    render_mpd_at_with_flavour(route, origin, origin, DashFlavour::Standard)
}

/// `MPD@minBufferTime` every MPD this origin renders declares.
const MPD_MIN_BUFFER_TIME: core::time::Duration = core::time::Duration::from_secs(2);

/// Render the MPD with an explicit presentation `origin` and `flavour` — the
/// route glue around `dash_runtime::server`'s period planning, MPD assembly
/// and Period identity rules, which do all the work.
fn render_mpd_at_with_flavour(
    route: &RouteHandle,
    origin: Timestamp,
    published: Timestamp,
    flavour: DashFlavour,
) -> Option<String> {
    let program = crate::route::SPTS_PROGRAM_ID;
    let serving = route.serving(program)?;
    let context = RouteDash {
        serving: &serving,
        retained: serving.retained_servings(),
    };
    let window = serving.dash_window_segments();
    serving.estimate_rates();
    dash_runtime::server::render_mpd_at(
        route.name(),
        serving.dash_state(),
        &window,
        origin,
        published,
        route.target_duration(),
        route.part_target(),
        MPD_MIN_BUFFER_TIME,
        flavour,
        Some(&context),
        &broadcast_client::Config::for_profile(
            broadcast_core::Profile::Server,
            broadcast_client::SourceKind::Auto,
        )
        .dash_limits,
    )
    .unwrap_or_else(|error| {
        tracing::warn!(route = route.name(), %error, "DASH MPD refused");
        None
    })
}

/// This route's answer to `dash_runtime::server::DashServing`: the retained
/// replaced programs and the program's own first Period.
struct RouteDash<'a> {
    serving: &'a crate::route::ProgramServing,
    /// Held from before the window is read until the MPD is rendered.
    retained: Vec<Arc<crate::route::ProgramServing>>,
}

impl dash_runtime::server::DashServing for RouteDash<'_> {
    fn retained_track_specs_at(
        &self,
        instance: u64,
        segment: media_plane::ids::SegmentSeq,
    ) -> Option<Vec<TrackSpec>> {
        self.retained
            .iter()
            .find(|retained| retained.ll_hls().instance() == instance)
            .map(|retained| retained.track_specs_at(segment))
    }

    fn open_segment(&self) -> Option<dash_runtime::server::OpenSegment> {
        self.serving.open_segment()
    }

    fn serves_tracks(&self) -> bool {
        true
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use broadcast_core::ParseWith;

    use crate::route::RouteConfig;
    use crate::testutil::video_spec;

    use hls_runtime::server::DEFAULT_TRACK_ID;
    use std::time::Duration;
    use test_harness::values::timescale;
    use transmux::CodecConfig;
    use transmux::ir::DataIdentity;
    use transmux::ll_hls::SegmentInfo;

    const CONCURRENT_MANIFESTS: usize = 64;

    /// #2526: concurrent manifest requests at one stamp share one render, and
    /// a publish makes the next request render again.
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_manifest_requests_render_once_until_a_publish() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let app = crate::testutil::app_with(&route, Arc::new(DashOutput));
        let _first = crate::testutil::ingest_run(&route, 4).await;
        let serving = route
            .serving(crate::route::SPTS_PROGRAM_ID)
            .expect("program published");
        let renders = || {
            serving
                .mpd_renders
                .load(std::sync::atomic::Ordering::Relaxed)
        };

        let requests: Vec<_> = (0..CONCURRENT_MANIFESTS)
            .map(|_| {
                let app = app.clone();
                tokio::spawn(
                    async move { crate::testutil::get_bytes(&app, "/cam/manifest.mpd").await },
                )
            })
            .collect();
        let mut bodies = Vec::new();
        for request in requests {
            let (status, body) = request.await.expect("request task");
            assert_eq!(status, StatusCode::OK);
            bodies.push(body);
        }
        assert!(bodies.iter().all(|body| *body == bodies[0]));
        assert_eq!(renders(), 1, "one render serves every concurrent request");

        let (_, again) = crate::testutil::get_bytes(&app, "/cam/manifest.mpd").await;
        assert_eq!(again, bodies[0]);
        assert_eq!(renders(), 1, "nothing changed, so the cache is served");

        let _second = crate::testutil::ingest_run(&route, 6).await;
        let (status, _) = crate::testutil::get_bytes(&app, "/cam/manifest.mpd").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(renders(), 2, "new segments must invalidate the cache");
    }

    #[tokio::test]
    async fn dash_continues_across_a_source_reconnect() {
        crate::testutil::assert_dash_continues_across_a_reconnect(
            Arc::new(DashOutput),
            "/cam/manifest.mpd",
            false,
        )
        .await;
    }

    fn without_publish_time(mpd: &str) -> String {
        let at = mpd.find(" publishTime=\"").expect("publishTime present");
        let close = at + " publishTime=\"".len();
        let end = close + mpd[close..].find('"').expect("closing quote") + 1;
        format!("{}{}", &mpd[..at], &mpd[end..])
    }

    /// Main wrote `bandwidth="1"` whatever the stream (#5276); the rate stated
    /// since is folded back to it, for the same comparisons.
    fn without_bandwidth(mpd: &str) -> String {
        let key = "bandwidth=\"";
        let at = mpd.find(key).expect("bandwidth present") + key.len();
        let end = at + mpd[at..].find('"').expect("closing quote");
        assert_ne!(&mpd[at..end], "1", "the rate is stated");
        format!("{}1{}", &mpd[..at], &mpd[end..])
    }

    /// Main stated every segment with the target duration in `@duration`; a timeline
    /// of equal segments is folded back to it, for the same comparisons.
    fn as_nominal(mpd: &str) -> String {
        let open = mpd.find("<SegmentTimeline>").expect("a SegmentTimeline");
        let close = mpd.find("</SegmentTemplate>").expect("a closing template");
        let timeline = &mpd[open..close];
        let key = "d=\"";
        let at = timeline.find(key).expect("S@d") + key.len();
        let ticks = &timeline[at..at + timeline[at..].find('"').expect("closing quote")];
        let head = mpd[..open].trim_end();
        let head = head.strip_suffix('>').expect("template tag");
        let head = head.replacen(
            "<SegmentTemplate timescale=\"90000\"",
            &format!("<SegmentTemplate timescale=\"90000\" duration=\"{ticks}\""),
            1,
        );
        let tail = &mpd[close + "</SegmentTemplate>".len()..];
        format!("{head}/>{tail}")
    }

    /// Folds the per-init-generation `initialization` template (issue #2441)
    /// back to main's bare `init-$RepresentationID$.mp4`, so the `*-main.golden`
    /// comparisons hold a *historical* pin of main and still differ from it by
    /// only the token each of them is about.
    fn without_init_generation(mpd: &str) -> String {
        let key = "$RepresentationID$";
        let mut out = mpd.to_string();
        while let Some(at) = out.find(key) {
            let rest = &out[at + key.len()..];
            let Some(suffix) = rest.strip_prefix("-INSTANCE-") else {
                break;
            };
            let Some(close) = suffix.find(".mp4") else {
                break;
            };
            out.replace_range(
                at + key.len()..at + key.len() + "-INSTANCE-".len() + close + ".mp4".len(),
                ".mp4",
            );
        }
        out
    }

    /// The live MPD for `route`'s current window (its own presentation
    /// origin), the same render the manifest route serves.
    fn render_mpd(route: &RouteHandle) -> Option<String> {
        render_mpd_at(
            route,
            route.presentation_origin(crate::route::SPTS_PROGRAM_ID)?,
        )
    }

    /// A teletext-shaped opaque track — no derivable RFC 6381 codec string
    /// (issue #776's regression case: a routine DVB multiplex's first
    /// elementary stream, ahead of the video/audio tracks in PMT order).
    fn teletext_spec(track_id: TrackId) -> TrackSpec {
        TrackSpec::new(
            track_id,
            timescale(90_000),
            CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x06,
                    descriptors: Vec::new(),
                    carriage: transmux::ir::DataCarriage::Pes,
                },
            },
        )
    }

    fn seg(seq: u32, duration: Duration) -> SegmentInfo {
        seg_from(seq, duration * (seq - 1), duration)
    }

    fn seg_from(seq: u32, start: Duration, duration: Duration) -> SegmentInfo {
        seg_of_track(TrackId::new(1), seq, start, duration)
    }

    fn seg_of_track(track: TrackId, seq: u32, start: Duration, duration: Duration) -> SegmentInfo {
        SegmentInfo::new(
            crate::testutil::segment_of_track(track, seq, start, duration),
            duration,
            seq,
        )
        .with_part_count(1)
    }

    fn gap_seg(seq: u32, duration: Duration) -> SegmentInfo {
        {
            let mut s = seg(seq, duration);
            s.bytes = Vec::new();
            s
        }
    }

    #[test]
    fn a_gap_ends_the_period_and_the_next_segments_open_a_new_one() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        );
        route.publish_new_program(program);
        route.set_track_specs(program, vec![video_spec(TrackId::new(1))]);
        for info in [
            seg(1, Duration::from_secs(4)),
            seg(2, Duration::from_secs(4)),
            gap_seg(3, Duration::from_secs(4)),
            seg(4, Duration::from_secs(4)),
        ] {
            route.add_segment(program, info).expect("add_segment");
        }
        let now = Timestamp::from_second(1_700_000_000).expect("in range");
        let mpd = render_mpd_at(&route, now).expect("renders");
        assert_eq!(mpd.matches("<Period ").count(), 2, "{mpd}");
        assert!(
            mpd.contains("<Period id=\"0\" start=\"PT0S\" duration=\"PT8S\">"),
            "{mpd}"
        );
        assert!(mpd.contains("<Period id=\"1\" start=\"PT12S\">"), "{mpd}");
        assert!(mpd.contains("startNumber=\"4\""), "{mpd}");
    }

    /// Byte-for-byte golden of the whole rendered MPD with the `now`-dependent
    /// `availabilityStartTime` frozen, so the jiff migration (SP5) is proved
    /// to change no wire byte. `GOLDEN_BLESS=<dir>` writes instead of compares.
    #[test]
    fn render_mpd_matches_frozen_now_golden() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(2),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![video_spec(TrackId::new(1))],
        );
        route
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                seg(1, Duration::from_secs(4)),
            )
            .expect("add_segment");
        route
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                seg(2, Duration::from_secs(4)),
            )
            .expect("add_segment");
        let now = Timestamp::from_second(1_700_000_000).expect("in range");
        let instance = route
            .serving(crate::route::SPTS_PROGRAM_ID)
            .unwrap()
            .ll_hls()
            .instance()
            .to_string();
        let actual = render_mpd_at(&route, now)
            .expect("renders")
            .replace(&instance, "INSTANCE");
        let file = "golden/dash/dash-mpd.golden";
        if let Ok(dir) = std::env::var("GOLDEN_BLESS") {
            std::fs::create_dir_all(&dir).expect("create golden dir");
            std::fs::write(std::path::Path::new(&dir).join(file), &actual).expect("write");
            return;
        }
        let path = test_fixtures::path(file);
        let expected = std::fs::read_to_string(&path).expect("read golden");
        assert_eq!(actual, expected, "{file} differs from the golden output");
    }

    /// A window large enough that `@timeShiftBufferDepth` is >= 60 s (4 s x 15
    /// segments), golden-pinned so the >= 60 s spelling is a checked wire byte,
    /// not an untested assumption. The pre-jiff code printed `PT{secs}S`
    /// (`PT60S`); the jiff spelling balances to `PT1M`. This crate keeps the
    /// jiff (balanced) spelling — one rule, shared with `transmux`'s DASH
    /// writer (W1-T) — and the difference is recorded in the CHANGELOG.
    /// `GOLDEN_BLESS=<dir>` writes instead of compares.
    #[test]
    fn render_mpd_window_over_60s_matches_frozen_now_golden() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(15),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![video_spec(TrackId::new(1))],
        );
        for seq in 1..=15u32 {
            route
                .add_segment(
                    crate::route::SPTS_PROGRAM_ID,
                    seg(seq, Duration::from_secs(4)),
                )
                .expect("add_segment");
        }
        let now = Timestamp::from_second(1_700_000_000).expect("in range");
        let instance = route
            .serving(crate::route::SPTS_PROGRAM_ID)
            .unwrap()
            .ll_hls()
            .instance()
            .to_string();
        let actual = render_mpd_at(&route, now)
            .expect("renders")
            .replace(&instance, "INSTANCE");
        // A 15-segment x 4 s window => timeShiftBufferDepth = 60 s.
        assert!(
            actual.contains("timeShiftBufferDepth=\"PT1M\""),
            "a 60 s window must spell the balanced jiff xs:duration PT1M: {actual}"
        );
        let file = "golden/dash/dash-mpd-window60.golden";
        if let Ok(dir) = std::env::var("GOLDEN_BLESS") {
            std::fs::create_dir_all(&dir).expect("create golden dir");
            std::fs::write(std::path::Path::new(&dir).join(file), &actual).expect("write");
            return;
        }
        let path = test_fixtures::path(file);
        let expected = std::fs::read_to_string(&path).expect("read golden");
        assert_eq!(actual, expected, "{file} differs from the golden output");
    }

    /// The deliberate >= 60 s wire change vs main, pinned against a golden
    /// **captured from `origin/main`** (`dash-mpd-window60-main.golden`): main
    /// prints `PT60S`, this crate prints the balanced `PT1M` — and the two
    /// golden files must differ by EXACTLY that one token, nothing else. This
    /// is the "pin the intended difference" gate: a future change that alters
    /// any other byte, or that silently reverts to `PT60S`, fails here.
    /// A FRACTIONAL target duration (`0.1` s x 3 segments) pinned against
    /// main's captured bytes (`dash-mpd-frac-main.golden`): main printed raw
    /// `f64` (`timeShiftBufferDepth="PT0.30000000000000004S"`), this crate's
    /// jiff form prints `PT0.3S`. The integral-second goldens above cannot see
    /// this, so this is the fractional-target guard — the two must differ by
    /// exactly that one token. `GOLDEN_BLESS=<dir>` writes our side instead of
    /// comparing.
    #[test]
    fn the_fractional_target_differs_from_main_by_exactly_the_rounded_token() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_millis(100))
                .with_part_target(Duration::from_millis(30))
                .with_window_segments(3),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![video_spec(TrackId::new(1))],
        );
        for seq in 1..=3u32 {
            route
                .add_segment(
                    crate::route::SPTS_PROGRAM_ID,
                    seg(seq, Duration::from_millis(100)),
                )
                .expect("add_segment");
        }
        let now = Timestamp::from_second(1_700_000_000).expect("in range");
        let instance = route
            .serving(crate::route::SPTS_PROGRAM_ID)
            .unwrap()
            .ll_hls()
            .instance()
            .to_string();
        let ours = render_mpd_at(&route, now)
            .expect("renders")
            .replace(&instance, "INSTANCE");
        assert!(
            ours.contains("timeShiftBufferDepth=\"PT0.3S\""),
            "a 0.3 s window must spell the jiff PT0.3S, not main's raw f64: {ours}"
        );
        let file = "golden/dash/dash-mpd-frac.golden";
        if let Ok(bless) = std::env::var("GOLDEN_BLESS") {
            std::fs::create_dir_all(&bless).expect("create golden dir");
            std::fs::write(std::path::Path::new(&bless).join(file), &ours).expect("write");
            return;
        }
        let ours_file =
            std::fs::read_to_string(test_fixtures::path(file)).expect("read our frac golden");
        let main =
            std::fs::read_to_string(test_fixtures::path("golden/dash/dash-mpd-frac-main.golden"))
                .expect("read main's frac golden");
        assert_eq!(
            ours, ours_file,
            "the live render must match our frac golden"
        );
        assert_ne!(
            ours, main,
            "the jiff spelling must differ from main's raw f64"
        );
        assert!(
            main.contains("timeShiftBufferDepth=\"PT0.30000000000000004S\""),
            "main's frac golden must carry the raw f64 depth: {main}"
        );
        assert_eq!(
            without_init_generation(&without_bandwidth(&without_publish_time(&as_nominal(
                &ours
            ))))
            .replace(
                "timeShiftBufferDepth=\"PT0.3S\"",
                "timeShiftBufferDepth=\"PT0.30000000000000004S\""
            )
            .replace(
                "minimumUpdatePeriod=\"PT0S\"",
                "minimumUpdatePeriod=\"PT0.1S\""
            ),
            main,
            "our fractional MPD must differ from main's by ONLY PT0.30000000000000004S -> PT0.3S"
        );
    }

    #[test]
    fn the_over_60s_window_differs_from_main_by_exactly_the_balanced_token() {
        // Render a live 60 s window and compare it to main's captured golden
        // (also check the two committed golden FILES agree) — so a code
        // regression to `PT60S` fails here, not just a golden edit.
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(15),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![video_spec(TrackId::new(1))],
        );
        for seq in 1..=15u32 {
            route
                .add_segment(
                    crate::route::SPTS_PROGRAM_ID,
                    seg(seq, Duration::from_secs(4)),
                )
                .expect("add_segment");
        }
        let now = Timestamp::from_second(1_700_000_000).expect("in range");
        let instance = route
            .serving(crate::route::SPTS_PROGRAM_ID)
            .unwrap()
            .ll_hls()
            .instance()
            .to_string();
        let ours = render_mpd_at(&route, now)
            .expect("renders")
            .replace(&instance, "INSTANCE");

        let ours_file =
            std::fs::read_to_string(test_fixtures::path("golden/dash/dash-mpd-window60.golden"))
                .expect("read our window60 golden");
        let main = std::fs::read_to_string(test_fixtures::path(
            "golden/dash/dash-mpd-window60-main.golden",
        ))
        .expect("read main's window60 golden");
        assert_eq!(ours, ours_file, "the live render must match our golden");
        assert_ne!(
            ours, main,
            "the jiff spelling must differ from main's PT60S"
        );
        assert!(
            main.contains("timeShiftBufferDepth=\"PT60S\""),
            "main's golden must carry PT60S: {main}"
        );
        // Exactly the one intended substitution: PT60S -> PT1M.
        assert_eq!(
            without_init_generation(&without_bandwidth(&without_publish_time(&as_nominal(
                &ours
            ))))
            .replace(
                "timeShiftBufferDepth=\"PT1M\"",
                "timeShiftBufferDepth=\"PT60S\""
            )
            .replace(
                "minimumUpdatePeriod=\"PT0S\"",
                "minimumUpdatePeriod=\"PT4S\""
            ),
            main,
            "our 60 s MPD must differ from main's by ONLY PT60S -> PT1M"
        );
    }

    /// The >= 3600 s wire change vs main, on a real 900-segment window
    /// (4 s x 900 = 3600 s) — main's golden is `PT3600S`, ours is `PT1H`, and
    /// again the two differ by exactly that token.
    #[test]
    fn the_over_an_hour_window_differs_from_main_by_exactly_the_balanced_token() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(900),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![video_spec(TrackId::new(1))],
        );
        for seq in 1..=900u32 {
            route
                .add_segment(
                    crate::route::SPTS_PROGRAM_ID,
                    seg(seq, Duration::from_secs(4)),
                )
                .expect("add_segment");
        }
        let now = Timestamp::from_second(1_700_000_000).expect("in range");
        let instance = route
            .serving(crate::route::SPTS_PROGRAM_ID)
            .unwrap()
            .ll_hls()
            .instance()
            .to_string();
        let ours = render_mpd_at(&route, now)
            .expect("renders")
            .replace(&instance, "INSTANCE");
        assert!(
            ours.contains("timeShiftBufferDepth=\"PT1H\""),
            "a 3600 s window must spell PT1H: {ours}"
        );
        let main = std::fs::read_to_string(test_fixtures::path(
            "golden/dash/dash-mpd-window3600-main.golden",
        ))
        .expect("read main's window3600 golden");
        assert!(
            main.contains("timeShiftBufferDepth=\"PT3600S\""),
            "main's golden must carry PT3600S: {main}"
        );
        assert_eq!(
            without_init_generation(&without_bandwidth(&without_publish_time(&as_nominal(
                &ours
            ))))
            .replace(
                "timeShiftBufferDepth=\"PT1H\"",
                "timeShiftBufferDepth=\"PT3600S\""
            )
            .replace(
                "minimumUpdatePeriod=\"PT0S\"",
                "minimumUpdatePeriod=\"PT4S\""
            ),
            main,
            "our 3600 s MPD must differ from main's by ONLY PT3600S -> PT1H"
        );
    }

    /// `render_mpd_at` takes the presentation `origin` it is handed as
    /// `availabilityStartTime`, so a golden can freeze it; the program's own
    /// origin is the route's `presentation_origin` (see
    /// `render_mpd_carries_live_attributes`).
    #[test]
    fn availability_start_time_is_the_renderers_origin_argument() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(2))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let created = route.created_at();
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![video_spec(TrackId::new(1))],
        );
        route
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                seg(1, Duration::from_secs(2)),
            )
            .expect("add_segment");
        let origin = route
            .presentation_origin(crate::route::SPTS_PROGRAM_ID)
            .expect("program registered");
        assert!(origin >= created, "the origin starts with ingest");
        let mpd = render_mpd_at(&route, origin).unwrap();
        let want = format!(
            "availabilityStartTime=\"{}\"",
            dash_runtime::server::format_iso8601(origin).expect("renders")
        );
        let stale = format!(
            "availabilityStartTime=\"{}\"",
            dash_runtime::server::format_iso8601(created).expect("renders")
        );
        assert!(mpd.contains(&want), "want {want}: {mpd}");
        assert_ne!(want, stale, "origin must differ from creation time");
        assert!(!mpd.contains(&stale), "route creation time leaked: {mpd}");
        // No program, no origin, no MPD (rather than a made-up AST).
        assert!(
            route
                .presentation_origin(media_plane::ingress::ProgramId::new(99))
                .is_none()
        );
    }

    #[test]
    fn render_mpd_carries_live_attributes() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(2))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![video_spec(TrackId::new(1))],
        );
        route
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                seg(1, Duration::from_secs(2)),
            )
            .expect("add_segment");
        let mpd = render_mpd(&route).unwrap();
        assert!(mpd.contains("availabilityStartTime="), "{mpd}");
        assert!(mpd.contains("minimumUpdatePeriod=\"PT0S\""), "{mpd}");
        assert!(mpd.contains("timeShiftBufferDepth=\"PT8S\""), "{mpd}");
    }

    // --- issue #776: a leading opaque track must not 503 the whole route ---

    /// An opaque track (teletext/DSM-CC/SCTE-35) has no derivable RFC 6381
    /// codec string, so it is not representable; a video track is. The
    /// predicate must actually trial-package, not assume.
    /// With no track spec recorded yet there is nothing to describe, so the
    /// engine renders nothing and the route answers its `503`.
    #[test]
    fn render_mpd_none_without_track_specs() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        assert!(
            render_mpd(&route).is_none(),
            "no track specs recorded yet -> nothing to describe"
        );
        assert_eq!(
            render_ll_dash_mpd_at(
                &route,
                Timestamp::from_second(1_700_000_000).expect("in range")
            ),
            None
        );
    }

    /// Track specs known, but the window is still empty (no segment has closed
    /// yet): there is nothing to state, so no MPD (`503`), not one naming segments by guess.
    #[test]
    fn render_mpd_is_none_before_any_segment_closes() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![video_spec(TrackId::new(7))],
        );
        assert_eq!(render_mpd(&route), None);
        assert_eq!(
            render_ll_dash_mpd_at(
                &route,
                Timestamp::from_second(1_700_000_000).expect("in range"),
            ),
            None
        );
    }

    /// The source's own track_id (7) must NOT leak into the Representation
    /// @id: it is forced to the default track so `$RepresentationID$`
    /// substitution matches the shared resource route's
    /// `init-1-….mp4`/`seg-1-<N>.m4s` filenames.
    #[test]
    fn render_mpd_forces_representation_id_to_default_track() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![video_spec(TrackId::new(7))],
        );
        route
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                seg_of_track(TrackId::new(7), 1, Duration::ZERO, Duration::from_secs(4)),
            )
            .expect("add_segment");
        let mpd = render_mpd(&route).unwrap();
        assert!(
            mpd.contains(&format!("id=\"{DEFAULT_TRACK_ID}\"")),
            "Representation @id must be the DEFAULT_TRACK_ID, not the source's own \
             track_id (7): {mpd}"
        );
        assert!(
            !mpd.contains("id=\"7\""),
            "source track_id must not leak into the MPD: {mpd}"
        );
    }

    /// A track set with no representable track at all is still a genuine
    /// `503` (an opaque track behind another is covered above).
    #[test]
    fn render_mpd_none_when_every_track_is_opaque() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![
                teletext_spec(TrackId::new(1)),
                teletext_spec(TrackId::new(2)),
            ],
        );
        assert!(render_mpd(&route).is_none(), "nothing to describe");
    }

    #[test]
    fn an_opaque_track_is_not_representable() {
        assert!(
            dash_runtime::server::select_representable_track(&[teletext_spec(TrackId::new(1))])
                .is_none()
        );
        assert!(
            dash_runtime::server::select_representable_track(&[video_spec(TrackId::new(2))])
                .is_some()
        );
    }

    /// `startNumber` is the epoch's first number, not a constant: a route
    /// whose numbering begins above 1 (an archive floor, a replacement)
    /// advertises its own first number.
    #[test]
    fn start_number_is_the_epoch_first_number() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(4))
                .with_window_segments(4),
        )
        .with_archive_floor(broadcast_hls::MediaSequence::new(5));
        route.publish_program(
            crate::route::SPTS_PROGRAM_ID,
            media_plane::trunk::Trunk::new(crate::source::base_trunk_config()),
        );
        assert_eq!(
            route
                .epoch(crate::route::SPTS_PROGRAM_ID)
                .map(|epoch| epoch.first_number),
            Some(6)
        );
        assert_eq!(
            route
                .epoch(crate::route::SPTS_PROGRAM_ID)
                .map(|e| e.first_number),
            Some(6)
        );
    }

    #[test]
    fn select_representable_track_skips_leading_opaque_track() {
        let specs = vec![teletext_spec(TrackId::new(1)), video_spec(TrackId::new(2))];
        let selected = dash_runtime::server::select_representable_track(&specs)
            .expect("the video track must be selected");
        assert_eq!(selected.track_id, TrackId::new(2));
    }

    /// MUTATION VERIFIED: reverting `render_mpd` to `specs.remove(0)`
    /// unconditionally (the pre-#776 behaviour) makes this test fail: with
    /// teletext first in the recorded track list, `DashPackager::render`
    /// rejects the opaque `CodecConfig::Data` track and `render_mpd` returns
    /// `None` instead of `Some`, so `manifest` would 503 despite a
    /// perfectly representable video track sitting right behind it.
    /// Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn render_mpd_skips_leading_opaque_track_instead_of_503ing() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![teletext_spec(TrackId::new(1)), video_spec(TrackId::new(2))],
        );
        route
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                seg_of_track(TrackId::new(2), 1, Duration::ZERO, Duration::from_secs(4)),
            )
            .expect("add_segment");
        let mpd = render_mpd(&route)
            .expect("a representable track behind an opaque one must still render");
        assert!(
            mpd.contains(&format!("id=\"{DEFAULT_TRACK_ID}\"")),
            "the selected (video) track's @id must still be forced to DEFAULT_TRACK_ID: {mpd}"
        );
    }

    /// Publishes its own program first (`publish_new_program`) so this
    /// isolates the "no representable track yet" 503 (issue #776) from the
    /// registry-level "not yet announced" 503 (issue #805 task 4) — both
    /// currently render the same status here, but only publishing first
    /// proves this test is actually exercising `render_mpd`'s `None` path,
    /// not short-circuiting on `http::resolve_route_program` before ever
    /// reaching it.
    #[tokio::test]
    async fn manifest_handler_503_before_track_specs_known() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        let resp = manifest(State(route)).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn manifest_handler_200_with_dash_content_type() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![video_spec(TrackId::new(1))],
        );
        route
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                seg(1, Duration::from_secs(4)),
            )
            .expect("add_segment");
        let resp = manifest(State(route)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            DASH_MANIFEST_CONTENT_TYPE
        );
    }

    /// MUTATION VERIFIED (issue #805 task 4): a route with no program
    /// announced yet must answer `503`, not `404` — see
    /// `output::hls`'s identical test for the mutation this guards
    /// (`http::resolve_route_program`'s `NotYetAnnounced` arm).
    #[tokio::test]
    async fn manifest_not_yet_announced_is_503_not_404() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        let resp = manifest(State(route)).await;
        assert_eq!(
            resp.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "a route with no program announced yet must be 503 (not ready), not 404 (gone)"
        );
    }

    #[test]
    fn render_mpd_declares_scte35_inband_event_stream() {
        // issue #969: the MPD must advertise SCTE-35 as an inband event
        // stream so DASH clients know segments may carry `emsg` boxes with
        // this scheme (ANSI/SCTE 214-1:2024 §7.7.3, `private/specs-verified/scte/dash/scte-214-1-2024.md`).
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        route.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![video_spec(TrackId::new(1))],
        );
        route
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                seg(1, Duration::from_secs(4)),
            )
            .expect("add_segment");
        let mpd = render_mpd(&route).unwrap();
        assert!(
            mpd.contains("<InbandEventStream"),
            "MPD must declare an InbandEventStream: {mpd}"
        );
        assert!(
            mpd.contains("urn:scte:scte35:2013:bin"),
            "InbandEventStream must use the SCTE-35 scheme URI: {mpd}"
        );
    }

    /// The facts of one rendered `Period` the issue #2611 rules are checked against.
    #[derive(Debug, Clone, PartialEq)]
    struct PeriodFacts {
        id: String,
        start: Duration,
        duration: Option<Duration>,
        start_number: u64,
        presentation_time_offset: Option<u64>,
        timescale: u64,
    }

    impl PeriodFacts {
        /// What an MPD update never changes: the number the window's oldest
        /// segment of the Period has moves with the window.
        fn identity(&self) -> PeriodFacts {
            PeriodFacts {
                start_number: 0,
                ..self.clone()
            }
        }
    }

    fn period_facts(mpd: &str) -> Vec<PeriodFacts> {
        let parsed = broadcast_dash::Mpd::parse_with(mpd.as_bytes(), &test_harness::limits::dash())
            .expect("the MPD parses");
        parsed
            .periods
            .iter()
            .map(|period| {
                let template = period.adaptation_sets[0].representations[0]
                    .segment
                    .template
                    .as_ref()
                    .expect("a SegmentTemplate");
                PeriodFacts {
                    id: period.id.clone().expect("Period@id"),
                    start: period.start.expect("Period@start"),
                    duration: period.duration,
                    start_number: template.multi.start_number.expect("startNumber"),
                    presentation_time_offset: template.multi.base.presentation_time_offset,
                    timescale: u64::from(template.multi.base.timescale.expect("timescale")),
                }
            })
            .collect()
    }

    fn validate_against_ed6_schema(mpd: &str, name: &str) {
        if let Some(schema) = test_fixtures::process::xsd::dash_mpd_schema("multimux dash") {
            test_fixtures::process::xsd::validate(&schema, name, mpd)
                .unwrap_or_else(|e| panic!("{name} fails the ISO ed6 MPD schema: {e}\n{mpd}"));
        }
    }

    fn reload_route() -> RouteHandle {
        RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(3),
        )
    }

    /// A route that published `init` and segments `1..=3`, and its replacement continuing it
    /// ([`RouteHandle::continue_from`]) with its program published and its init set to
    /// `new_init`, before its first segment.
    fn replaced(init: Vec<u8>, new_init: Vec<u8>) -> (RouteHandle, RouteHandle) {
        let program = crate::route::SPTS_PROGRAM_ID;
        let old = reload_route();
        old.publish_new_program(program);
        old.set_init(program, init);
        old.set_track_specs(program, vec![video_spec(TrackId::new(1))]);
        for seq in 1..=3 {
            old.add_segment(program, seg(seq, Duration::from_secs(4)))
                .expect("add_segment");
        }
        let new = reload_route();
        new.continue_from(&old);
        new.publish_new_program(program);
        new.set_init(program, new_init);
        new.set_track_specs(program, vec![video_spec(TrackId::new(1))]);
        (old, new)
    }

    const RELOAD_NOW_SECS: u64 = 1_700_000_000;

    /// Issue #2611, ISO/IEC 23009-1 §5.3.2.1/§5.3.9.5: a replacement whose init differs opens
    /// a new Period at its first segment. The Period's `@start` is that segment's MPD start on
    /// the presentation's numbering, so the replaced Period (open-ended in the old MPD) ends
    /// exactly there; `startNumber` is the segment's own number and `@presentationTimeOffset`
    /// its media start, so it presents at the Period start.
    #[test]
    fn a_replacement_with_a_different_init_opens_a_new_period_at_its_first_segment() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let now = Timestamp::from_second(i64::try_from(RELOAD_NOW_SECS).expect("fits"))
            .expect("in range");
        let (old, new) = replaced(vec![0xA1; 8], vec![0xB2; 8]);
        let before = period_facts(&render_mpd_at(&old, now).expect("old MPD"));
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].id, "0");
        assert_eq!(before[0].start, Duration::ZERO);

        new.add_segment(
            program,
            seg_from(1, Duration::from_secs(16), Duration::from_secs(4)),
        )
        .expect("add_segment");
        let mpd = render_mpd_at(&new, now).expect("new MPD");
        let after = period_facts(&mpd);
        assert_eq!(after.len(), 2, "the replaced Period stays listed: {mpd}");
        let (replaced_period, period) = (&after[0], &after[1]);
        assert_eq!(
            PeriodFacts {
                duration: None,
                ..replaced_period.clone()
            }
            .identity(),
            before[0].identity(),
            "the replaced Period keeps its identity: {mpd}"
        );
        assert_eq!(
            replaced_period.duration,
            Some(Duration::from_secs(12)),
            "the replaced Period ends with the last segment it closed (1..=3): {mpd}"
        );
        assert!(
            replaced_period.start + Duration::from_secs(12) <= period.start,
            "and before the new Period starts: {mpd}"
        );
        assert_ne!(period.id, before[0].id, "a new Period has a new id: {mpd}");
        assert_eq!(period.id, "1", "{mpd}");
        assert_eq!(
            period.start_number,
            new.window_segments(program)[0].public_seq,
            "startNumber is the first new segment's number: {mpd}"
        );
        assert!(
            period.start_number > 3,
            "the numbering continues past the replaced route's: {mpd}"
        );
        assert_eq!(
            period.start,
            Duration::from_secs(16),
            "Period@start is the first new segment's place after the replaced ones: {mpd}"
        );
        assert_eq!(
            period.presentation_time_offset,
            Some(16 * period.timescale),
            "@presentationTimeOffset is the first new segment's media start: {mpd}"
        );
        validate_against_ed6_schema(&mpd, "reload-new-period");
    }

    /// The MPD a replacement serves before its first segment states the replaced Period as it was,
    /// and the first segment adds a Period after it: no update ever shows the new init's
    /// Representation under the replaced Period's id (§5.4.1).
    #[test]
    fn before_its_first_segment_a_changed_replacement_keeps_the_replaced_period_as_it_was() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let now = Timestamp::from_second(i64::try_from(RELOAD_NOW_SECS).expect("fits"))
            .expect("in range");
        let (_old, new) = replaced(vec![0xA1; 8], vec![0xB2; 8]);
        let empty = period_facts(&render_mpd_at(&new, now).expect("MPD before a segment"));
        new.add_segment(
            program,
            seg_from(1, Duration::from_secs(16), Duration::from_secs(4)),
        )
        .expect("add_segment");
        let first = period_facts(&render_mpd_at(&new, now).expect("MPD after a segment"));
        let who = |facts: &[PeriodFacts]| {
            facts
                .iter()
                .map(|f| (f.id.clone(), f.start))
                .collect::<Vec<_>>()
        };
        assert_eq!(who(&empty), who(&first)[..1]);
        assert_eq!(who(&first).len(), 2, "{first:?}");
    }

    /// §5.4.1: `Period@id`, `@start` and `@presentationTimeOffset` never change in an MPD update,
    /// even once the window has slid past the Period's first segment; `startNumber` is the
    /// number of the oldest segment the window still lists.
    #[test]
    fn a_reload_period_keeps_its_identity_as_the_window_slides() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let now = Timestamp::from_second(i64::try_from(RELOAD_NOW_SECS).expect("fits"))
            .expect("in range");
        let (_old, new) = replaced(vec![0xA1; 8], vec![0xB2; 8]);
        new.add_segment(program, seg(1, Duration::from_secs(4)))
            .expect("add_segment");
        let opened = period_facts(&render_mpd_at(&new, now).expect("MPD"));
        assert_eq!(opened.len(), 2);
        let serving = new.serving(program).expect("published");
        for seq in 2..=6 {
            new.add_segment(program, seg(seq, Duration::from_secs(4)))
                .expect("add_segment");
            let mpd = render_mpd_at(&new, now).expect("MPD");
            let facts = period_facts(&mpd);
            assert_eq!(
                facts.last().map(PeriodFacts::identity),
                opened.last().map(PeriodFacts::identity),
                "after segment {seq}: {mpd}"
            );
            let replaced_listed = facts.len() == 2;
            if replaced_listed {
                assert_eq!(
                    facts[0].identity(),
                    opened[0].identity(),
                    "after segment {seq}: {mpd}"
                );
            }
            assert_eq!(
                serving.retained_servings().is_empty(),
                !replaced_listed,
                "the replaced program is retained exactly while its Period is listed: {mpd}"
            );
            validate_against_ed6_schema(&mpd, "reload-slide");
        }
        assert_eq!(
            period_facts(&render_mpd_at(&new, now).expect("MPD")).len(),
            1,
            "the replaced Period ages out with its last segment"
        );
    }

    /// The in-stream Periods keep their identity too: once the window has slid past the first
    /// Period entirely, the second is still `id="1"` starting at its own first segment, not
    /// renumbered to the window's front.
    #[test]
    fn an_init_change_period_keeps_its_identity_once_the_earlier_period_slid_out() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let now = Timestamp::from_second(i64::try_from(RELOAD_NOW_SECS).expect("fits"))
            .expect("in range");
        let route = reload_route();
        route.publish_new_program(program);
        route.set_init(program, vec![0xA1; 8]);
        route.set_track_specs(program, vec![video_spec(TrackId::new(1))]);
        for seq in 1..=2 {
            route
                .add_segment(program, seg(seq, Duration::from_secs(4)))
                .expect("add_segment");
        }
        route.set_init(program, vec![0xB2; 8]);
        route
            .add_segment(program, seg(3, Duration::from_secs(4)))
            .expect("add_segment");
        let both = period_facts(&render_mpd_at(&route, now).expect("MPD"));
        assert_eq!(both.len(), 2);
        assert_eq!(
            both[0].duration.map(|d| both[0].start + d),
            Some(both[1].start),
            "the earlier Period ends where the next one starts"
        );
        for seq in 4..=6 {
            route
                .add_segment(program, seg(seq, Duration::from_secs(4)))
                .expect("add_segment");
        }
        let mpd = render_mpd_at(&route, now).expect("MPD");
        let later = period_facts(&mpd);
        assert_eq!(later.len(), 1, "{mpd}");
        assert_eq!(later[0].identity(), both[1].identity(), "{mpd}");
        assert_eq!(later[0].start_number, 4, "{mpd}");
        validate_against_ed6_schema(&mpd, "slid-period");
    }

    /// Issue #2611's other half: a byte-identical init keeps the replaced Period's identity and
    /// init generation. Issue #2625: the replacement's numbering skips the number the replaced
    /// origin's open segment was shown with, which nothing serves, so the replaced Period is
    /// early terminated before it (§5.3.2.1) and the replacement continues in the next Period,
    /// period-connected to it with an equivalent `AssetIdentifier` (§5.3.2.4, §5.8.4.10).
    #[test]
    fn a_replacement_with_an_identical_init_stays_in_the_same_period() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let now = Timestamp::from_second(i64::try_from(RELOAD_NOW_SECS).expect("fits"))
            .expect("in range");
        let (old, new) = replaced(vec![0xA1; 8], vec![0xA1; 8]);
        let before = period_facts(&render_mpd_at(&old, now).expect("old MPD"));
        let first_new = new
            .window_segments(program)
            .first()
            .map_or(5, |s| s.public_seq);
        let skipped = first_new - 1;
        new.add_segment(
            program,
            seg_from(1, Duration::from_secs(16), Duration::from_secs(4)),
        )
        .expect("add_segment");
        let mpd = render_mpd_at(&new, now).expect("new MPD");
        let after = period_facts(&mpd);
        assert_eq!(after.len(), 2, "{mpd}");
        assert_eq!(
            PeriodFacts {
                duration: None,
                ..after[0].clone()
            }
            .identity(),
            before[0].identity(),
            "{mpd}"
        );
        assert_eq!(after[1].start_number, skipped + 1, "{mpd}");
        assert_eq!(after[0].duration, Some(Duration::from_secs(12)), "{mpd}");
        assert_eq!(after[1].start, Duration::from_secs(16), "{mpd}");
        let parsed = broadcast_dash::Mpd::parse_with(mpd.as_bytes(), &test_harness::limits::dash())
            .expect("parses");
        let connectivity = &parsed.periods[1].adaptation_sets[0].supplemental_properties;
        assert_eq!(connectivity.len(), 1, "{mpd}");
        assert_eq!(
            connectivity[0].scheme_id_uri,
            broadcast_dash::descriptors::SCHEME_PERIOD_CONNECTIVITY
        );
        assert_eq!(connectivity[0].value.as_deref(), Some("0"), "{mpd}");
        assert!(parsed.periods[0].asset_identifier.is_some(), "{mpd}");
        assert_eq!(
            parsed.periods[0].asset_identifier,
            parsed.periods[1].asset_identifier
        );
        assert_eq!(
            new.window_segments(program)[0].init_generation,
            media_plane::ids::Generation::new(1),
            "no new init generation"
        );
        validate_against_ed6_schema(&mpd, "reload-same-period");
    }

    /// The replacement's timeline starts where the replaced route's last segment ended, not
    /// where the target duration says it would have: segments longer than the target (a key
    /// frame every 6 s with a 4 s target) must not leave the Periods overlapping.
    #[test]
    fn a_replacement_starts_after_the_end_of_the_replaced_segments() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let now = Timestamp::from_second(i64::try_from(RELOAD_NOW_SECS).expect("fits"))
            .expect("in range");
        let long = Duration::from_secs(6);
        let old = reload_route();
        old.publish_new_program(program);
        old.set_init(program, vec![0xA1; 8]);
        old.set_track_specs(program, vec![video_spec(TrackId::new(1))]);
        for seq in 1..=3 {
            old.add_segment(program, seg(seq, long))
                .expect("add_segment");
        }
        let new = reload_route();
        new.continue_from(&old);
        new.publish_new_program(program);
        new.set_init(program, vec![0xB2; 8]);
        new.set_track_specs(program, vec![video_spec(TrackId::new(1))]);
        new.add_segment(program, seg_from(1, long * 3, long))
            .expect("add_segment");
        let mpd = render_mpd_at(&new, now).expect("MPD");
        let facts = period_facts(&mpd);
        assert_eq!(facts.len(), 2, "{mpd}");
        assert_eq!(facts[0].duration, Some(long * 3), "{mpd}");
        assert!(
            facts[1].start >= facts[0].start + long * 3,
            "the Periods overlap: {mpd}"
        );
    }

    /// §5.3.2.4: continuity and connectivity both need functionally equivalent Initialization
    /// Segments, which an init change rules out; and with no asset identity there is no
    /// `AssetIdentifier` (DASH-IF IOP 5.5.1). None of the three is written.
    #[test]
    fn a_period_opened_by_an_init_change_signals_no_continuity_connectivity_or_asset() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let now = Timestamp::from_second(i64::try_from(RELOAD_NOW_SECS).expect("fits"))
            .expect("in range");
        let (_old, new) = replaced(vec![0xA1; 8], vec![0xB2; 8]);
        new.add_segment(program, seg(1, Duration::from_secs(4)))
            .expect("add_segment");
        let parsed = broadcast_dash::Mpd::parse_with(
            render_mpd_at(&new, now).expect("MPD").as_bytes(),
            &test_harness::limits::dash(),
        )
        .expect("parses");
        for period in &parsed.periods {
            assert!(period.asset_identifier.is_none());
            assert!(period.supplemental_properties.is_empty());
            for adaptation_set in &period.adaptation_sets {
                assert!(adaptation_set.supplemental_properties.is_empty());
            }
        }
    }

    /// `availabilityStartTime` and `minimumUpdatePeriod` stay as they were across the hand-off (ISO/IEC 23009-1 §5.3.1.2, §5.4.1).
    #[test]
    fn a_reload_keeps_the_mpd_level_timing() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let now = Timestamp::from_second(i64::try_from(RELOAD_NOW_SECS).expect("fits"))
            .expect("in range");
        let (old, new) = replaced(vec![0xA1; 8], vec![0xB2; 8]);
        let before = broadcast_dash::Mpd::parse_with(
            render_mpd_at(&old, now).expect("old").as_bytes(),
            &test_harness::limits::dash(),
        )
        .expect("parses");
        new.add_segment(program, seg(1, Duration::from_secs(4)))
            .expect("add_segment");
        let after = broadcast_dash::Mpd::parse_with(
            render_mpd_at(&new, now).expect("new").as_bytes(),
            &test_harness::limits::dash(),
        )
        .expect("parses");
        assert_eq!(
            after.availability_start_time,
            before.availability_start_time
        );
        assert_eq!(after.minimum_update_period, before.minimum_update_period);
    }
    #[test]
    fn a_second_continue_from_the_same_route_keeps_the_retained_programs() {
        let program = crate::route::SPTS_PROGRAM_ID;
        let (_a, b) = replaced(vec![0xA1; 8], vec![0xB2; 8]);
        b.add_segment(program, seg(1, Duration::from_secs(4)))
            .expect("add_segment");
        let make = || {
            let c = reload_route();
            c.continue_from(&b);
            c.publish_new_program(program);
            c.set_init(program, vec![0xB2; 8]);
            c.set_track_specs(program, vec![video_spec(TrackId::new(1))]);
            c
        };
        let (c1, c2) = (make(), make());
        let first = c1
            .serving(program)
            .expect("first serving")
            .retained_servings();
        let second = c2
            .serving(program)
            .expect("second serving")
            .retained_servings();
        assert!(first.len() >= 2, "the earlier program must be retained");
        assert_eq!(first.len(), second.len(), "retained programs");
        for (a, b) in first.iter().zip(second.iter()) {
            assert!(std::sync::Arc::ptr_eq(a, b), "same retained serving");
        }
    }
}
