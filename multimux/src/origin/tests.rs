#[cfg(all(test, feature = "whip", feature = "whep"))]
mod origin_tests {
    use super::super::*;

    use crate::dvr::DvrConfig;
    use crate::output::hls::HlsOutput;
    use crate::route::HealthState;
    use crate::route::RouteHandle;
    use crate::testutil::body_string;

    use test_harness::values::timescale;
    use tower::ServiceExt;

    /// #3684: `/healthz` answers `200` with an empty body, without queueing,
    /// even while the ordinary budget is exhausted.
    #[tokio::test(start_paused = true)]
    async fn healthz_is_200_with_an_empty_body_and_never_queues() {
        let app = limit_budget_test_app(1, Duration::from_millis(50));
        let held = app
            .clone()
            .oneshot(
                axum::http::Request::get("/cam1/master.m3u8")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::get("/healthz")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_string(resp).await, "");
        drop(held);
    }

    fn make_state() -> Arc<AppState> {
        let store = Arc::new(
            RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(Duration::from_millis(500))
                    .with_window_segments(4),
            )
            .with_declared_bandwidth_bps(5_000_000),
        );
        // Issue #805 tasks 3/6: the migrated egress call sites (`dynamic_file`
        // et al.) now resolve through the registry, not a `RouteHandle`-owned
        // `Trunk` directly -- publish this bare-constructed test route's own
        // program first, exactly as a real driver-backed route's
        // `crate::source::report_driver_progress` call would for its own
        // driver-minted Trunk once live, so there is a `ProgramServing`
        // bundle for `set_init` to write into at all.
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        let mut streams = HashMap::new();
        streams.insert(
            "cam1".to_string(),
            (
                store,
                vec![Arc::new(HlsOutput::low_latency(
                    crate::output::hls::DEFAULT_PLAYLIST_NAME,
                )) as Arc<dyn Output>],
            ),
        );
        Arc::new(AppState::new(streams))
    }

    /// The I-frame playlist path is a `playlist` kind for the HTTP metrics,
    /// not an unclassified `other` (the label set is the dashboards' contract).
    #[test]
    fn classify_path_labels_the_iframe_playlist_as_a_playlist() {
        let state = make_state();
        assert_eq!(
            classify_path(&state, "/cam1/iframe.m3u8"),
            ("cam1".to_string(), "playlist")
        );
        assert_eq!(
            classify_path(&state, "/cam1/master.m3u8"),
            ("cam1".to_string(), "playlist")
        );
    }

    /// A body whose chunks the test releases one at a time.
    fn channel_body() -> (tokio::sync::mpsc::Sender<axum::body::Bytes>, Body) {
        let (tx, rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(4);
        let stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv()
                .await
                .map(|chunk| (Ok::<_, std::convert::Infallible>(chunk), rx))
        });
        (tx, Body::from_stream(stream))
    }

    /// The `multimux_bytes_served_total` value for `route`/`path`, from the
    /// process-wide Prometheus snapshot (`0` while the series is absent).
    fn bytes_served(state: &AppState, route: &str, kind: &str) -> u64 {
        let prefix = format!("{}{{", crate::prometheus::BYTES_SERVED_TOTAL);
        state
            .metrics_handle
            .render()
            .lines()
            .filter(|l| l.starts_with(&prefix))
            .filter(|l| l.contains(&format!("route=\"{route}\"")))
            .filter(|l| l.contains(&format!("path=\"{kind}\"")))
            .filter_map(|l| l.rsplit(' ').next()?.parse::<u64>().ok())
            .sum()
    }

    fn state_with_stream(name: &str) -> Arc<AppState> {
        let store = Arc::new(
            RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(Duration::from_millis(500))
                    .with_window_segments(4),
            )
            .with_declared_bandwidth_bps(5_000_000),
        );
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        let mut streams = HashMap::new();
        streams.insert(
            name.to_string(),
            (
                store,
                vec![Arc::new(HlsOutput::low_latency(
                    crate::output::hls::DEFAULT_PLAYLIST_NAME,
                )) as Arc<dyn Output>],
            ),
        );
        Arc::new(AppState::new(streams))
    }

    fn get(uri: &str) -> axum::http::Request<axum::body::Body> {
        axum::http::Request::builder()
            .uri(uri)
            .body(axum::body::Body::empty())
            .unwrap()
    }

    /// Sanity-checks real axum route dispatch (not just the handler
    /// functions in isolation): the static `master.m3u8`/`media.m3u8` routes
    /// must win over the `:file` catch-all registered for the same
    /// `/:stream/*` prefix, and the catch-all must still serve dynamic
    /// filenames.
    #[tokio::test]
    async fn router_dispatches_static_routes_over_catch_all() {
        let app = router(make_state());

        let resp = app.clone().oneshot(get("/cam1/master.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(
            String::from_utf8(bytes.to_vec())
                .unwrap()
                .contains("#EXT-X-STREAM-INF")
        );

        let resp = app.clone().oneshot(get("/cam1/init-1.mp4")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(bytes.to_vec(), vec![0xAA; 4]);

        let resp = app.oneshot(get("/cam1/no-such-file.bin")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::NOT_FOUND);
    }

    // --- "unknown stream" 404 tests, moved from `output::hls`'s handlers:
    // a stream name absent from `state.streams` matches no nested output
    // router at all, so every route under it 404s — same externally-visible
    // behaviour as the pre-refactor per-handler `contains_key` check, now
    // proven at the router-dispatch level since the handlers themselves no
    // longer know about stream names. ---

    #[tokio::test]
    async fn master_playlist_unknown_stream_404() {
        let app = router(make_state());
        let resp = app.oneshot(get("/nope/master.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn media_playlist_unknown_stream_404() {
        let app = router(make_state());
        let resp = app.oneshot(get("/nope/media.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn dynamic_file_unknown_stream_404() {
        let app = router(make_state());
        let resp = app.oneshot(get("/nope/init-1.mp4")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::NOT_FOUND);
    }

    // --- Observability endpoints (issue #663, P1c) ---

    /// Biting test 1: `GET /metrics` must actually serve a Prometheus text
    /// exposition body (not an empty/placeholder 200) — a request is made
    /// first so at least one `multimux_http_requests_total` series is
    /// guaranteed to exist by the time `/metrics` is rendered, regardless of
    /// whatever else has (or hasn't) run earlier in this process.
    #[tokio::test]
    async fn metrics_endpoint_serves_prometheus_exposition() {
        let app = router(make_state());

        let warm = app.clone().oneshot(get("/cam1/master.m3u8")).await.unwrap();
        assert_eq!(warm.status(), axum::http::StatusCode::OK);

        let resp = app.oneshot(get("/metrics")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CONTENT_TYPE)
                .unwrap(),
            "text/plain; version=0.0.4"
        );
        let body = body_string(resp).await;
        assert!(
            body.contains("multimux_"),
            "metrics body must contain at least one multimux_ metric: {body}"
        );
    }

    /// Biting test 2: `GET /healthz` is always 200 — liveness, independent
    /// of any route's ingest state.
    #[tokio::test]
    async fn healthz_always_200() {
        let app = router(make_state());
        let resp = app.oneshot(get("/healthz")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }

    /// Biting test 3a: `GET /readyz` must 503 when no route is `Live` —
    /// `make_state()`'s store defaults to `HealthState::Connecting` (never
    /// set `Live`). A `/readyz` that ignored health entirely (always 200)
    /// would fail this case.
    #[tokio::test]
    async fn readyz_503_when_no_route_live() {
        let app = router(make_state());
        let resp = app.oneshot(get("/readyz")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    /// Biting test 3b: `GET /readyz` must 200 once a route's `RouteHandle` is
    /// `Live` — the counterpart to 3a, proving `/readyz` actually reads
    /// `HealthState` rather than being hardcoded to one status.
    #[tokio::test]
    async fn readyz_200_when_a_route_is_live() {
        let store = Arc::new(
            RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(Duration::from_millis(500))
                    .with_window_segments(4),
            )
            .with_declared_bandwidth_bps(5_000_000),
        );
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        store.set_health(HealthState::Live);
        let mut streams = HashMap::new();
        streams.insert(
            "cam1".to_string(),
            (
                store,
                vec![Arc::new(HlsOutput::low_latency(
                    crate::output::hls::DEFAULT_PLAYLIST_NAME,
                )) as Arc<dyn Output>],
            ),
        );
        let app = router(Arc::new(AppState::new(streams)));
        let resp = app.oneshot(get("/readyz")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }

    /// A finished (`Ended`) route still serves its retained media, so
    /// `/readyz` reports it ready.
    ///
    /// Revert-check: comparing `health() == Live` in `readyz` fails this.
    #[tokio::test]
    async fn readyz_200_when_a_route_has_ended_but_is_still_served() {
        let store = Arc::new(
            RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(Duration::from_millis(500))
                    .with_window_segments(4),
            )
            .with_declared_bandwidth_bps(5_000_000),
        );
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_health(HealthState::Ended);
        let mut streams = HashMap::new();
        streams.insert(
            "vod".to_string(),
            (
                store,
                vec![Arc::new(HlsOutput::low_latency(
                    crate::output::hls::DEFAULT_PLAYLIST_NAME,
                )) as Arc<dyn Output>],
            ),
        );
        let app = router(Arc::new(AppState::new(streams)));
        let resp = app.oneshot(get("/readyz")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }

    /// Extract a rendered Prometheus metric's value: the first line starting
    /// with `metric` whose label set contains every string in `must_contain`,
    /// parsed as the trailing whitespace-separated value. `0.0` if no such
    /// line exists (a metric/label combination never recorded reads as
    /// "never incremented", the natural zero baseline for a delta assertion).
    fn metric_value(rendered: &str, metric: &str, must_contain: &[&str]) -> f64 {
        rendered
            .lines()
            .find(|l| l.starts_with(metric) && must_contain.iter().all(|s| l.contains(s)))
            .and_then(|l| l.rsplit(' ').next())
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0)
    }

    /// Biting test 4: serving real HTTP requests must actually move a
    /// metric's rendered *value*, not just cause its name to appear. Uses a
    /// stream name (`metrics-probe`) not touched by any other test in this
    /// file, so the before/after snapshot is a clean delta regardless of
    /// what other tests have recorded under other route labels. A no-op
    /// recorder (or a `track_http` that never actually calls
    /// `metrics::counter!`) would leave `after == before == 0.0` and fail
    /// this assertion.
    #[tokio::test]
    async fn http_requests_total_counter_increases_on_requests() {
        let store = Arc::new(
            RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(Duration::from_millis(500))
                    .with_window_segments(4),
            )
            .with_declared_bandwidth_bps(5_000_000),
        );
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        let mut streams = HashMap::new();
        streams.insert(
            "metrics-probe".to_string(),
            (
                store,
                vec![Arc::new(HlsOutput::low_latency(
                    crate::output::hls::DEFAULT_PLAYLIST_NAME,
                )) as Arc<dyn Output>],
            ),
        );
        let state = Arc::new(AppState::new(streams));
        let app = router(state.clone());

        let labels = [
            "route=\"metrics-probe\"",
            "path=\"playlist\"",
            "status=\"200\"",
        ];
        let before = metric_value(
            &state.metrics_handle.render(),
            "multimux_http_requests_total",
            &labels,
        );

        const REQUESTS: usize = 3;
        for _ in 0..REQUESTS {
            let resp = app
                .clone()
                .oneshot(get("/metrics-probe/master.m3u8"))
                .await
                .unwrap();
            assert_eq!(resp.status(), axum::http::StatusCode::OK);
        }

        let after = metric_value(
            &state.metrics_handle.render(),
            "multimux_http_requests_total",
            &labels,
        );
        assert_eq!(
            after - before,
            REQUESTS as f64,
            "multimux_http_requests_total must increase by exactly the number of requests made"
        );
    }

    // --- issue #663 P4: DASH alongside LL-HLS, from the shared store ---

    async fn body_bytes(resp: Response) -> Vec<u8> {
        axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    /// Well-formedness check on a namespace-aware `quick-xml` pull loop: every
    /// opening tag matches its closing tag (the reader's end-name check),
    /// entity references resolve, every prefix is declared, there is exactly
    /// one root element, and nothing is left open at the end. Genuinely
    /// biting: a mismatched/unclosed tag, an undeclared prefix or a stray `&`
    /// panics.
    fn assert_well_formed_xml(xml: &str) {
        use quick_xml::NsReader;
        use quick_xml::events::Event;
        use quick_xml::name::ResolveResult;

        let mut reader = NsReader::from_str(xml);
        let mut depth = 0usize;
        let mut roots = 0usize;
        loop {
            let (ns, event) = reader
                .read_resolved_event()
                .unwrap_or_else(|e| panic!("not well-formed XML: {e}"));
            assert!(
                !matches!(ns, ResolveResult::Unknown(_)),
                "undeclared namespace prefix"
            );
            match event {
                Event::Start(_) => {
                    if depth == 0 {
                        roots += 1;
                    }
                    depth += 1;
                }
                Event::Empty(_) if depth == 0 => roots += 1,
                Event::End(_) => depth -= 1,
                Event::Eof => break,
                _ => {}
            }
        }
        assert_eq!(depth, 0, "unclosed tags remain");
        assert_eq!(roots, 1, "exactly one root element");
    }

    /// The headline P4 test: one stream configured with **both** outputs
    /// serves LL-HLS's `media.m3u8` AND DASH's `manifest.mpd`, and the MPD's
    /// `SegmentTemplate` (once its `$RepresentationID$`/`$Number$` tokens are
    /// substituted exactly like a real DASH client would) names the *same*
    /// `seg-*.m4s` file the LL-HLS playlist already references — proving
    /// ingest-once/many-outputs from one shared `RouteHandle`, not a
    /// per-output re-mux.
    #[tokio::test]
    async fn both_outputs_serve_from_shared_segments_and_mpd_resolves() {
        let store = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        store.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![transmux::TrackSpec::new(
                TrackId::new(1),
                timescale(90_000),
                transmux::CodecConfig::Vp8 {
                    config: transmux::matroska_demux::webm_vpcc(),
                    width: 640,
                    height: 480,
                },
            )],
        );
        store
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                transmux::ll_hls::SegmentInfo::new(
                    crate::testutil::video_segment(1, Duration::ZERO, Duration::from_secs(4)),
                    Duration::from_secs(4),
                    1,
                )
                .with_part_count(1),
            )
            .expect("add_segment");

        let mut streams = HashMap::new();
        streams.insert(
            "cam1".to_string(),
            (
                store,
                vec![
                    Arc::new(HlsOutput::low_latency(
                        crate::output::hls::DEFAULT_PLAYLIST_NAME,
                    )) as Arc<dyn Output>,
                    Arc::new(crate::output::dash::DashOutput) as Arc<dyn Output>,
                ],
            ),
        );
        let app = router(Arc::new(AppState::new(streams)));

        // LL-HLS media playlist.
        let resp = app.clone().oneshot(get("/cam1/media.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let hls_body = body_string(resp).await;
        assert!(hls_body.contains("#EXTM3U"));
        assert!(
            hls_body
                .lines()
                .any(|l| l.starts_with("seg-1-") && l.ends_with("-1.m4s")),
            "hls body: {hls_body}"
        );

        // DASH manifest: well-formed XML, carrying the required DASH
        // elements (not just a non-empty body).
        let resp = app
            .clone()
            .oneshot(get("/cam1/manifest.mpd"))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CONTENT_TYPE)
                .unwrap(),
            "application/dash+xml"
        );
        let mpd_body = body_string(resp).await;
        assert_well_formed_xml(&mpd_body);
        assert!(mpd_body.contains("<MPD"), "{mpd_body}");
        assert!(
            mpd_body.contains(r#"xmlns="urn:mpeg:dash:schema:mpd:2011""#),
            "{mpd_body}"
        );
        assert!(mpd_body.contains(r#"type="dynamic""#), "{mpd_body}");
        assert!(mpd_body.contains("<Period"), "{mpd_body}");
        assert!(mpd_body.contains("<AdaptationSet"), "{mpd_body}");
        assert!(mpd_body.contains("<Representation"), "{mpd_body}");
        assert!(mpd_body.contains("<SegmentTemplate"), "{mpd_body}");
        assert!(mpd_body.contains(r#"startNumber="1""#), "{mpd_body}");
        assert!(
            mpd_body.contains("seg-$RepresentationID$-$Number$.m4s"),
            "{mpd_body}"
        );

        // Substitute the MPD's template tokens exactly like a real DASH
        // client would ($RepresentationID$ -> the Representation's own @id,
        // 1; $Number$ -> startNumber, 1 for the first/only segment) and
        // confirm the resolved filename is the SAME one the LL-HLS playlist
        // above referenced, AND that the shared resource route actually
        // serves it.
        let resolved_uri = "seg-1-1.m4s";
        // The LL-HLS playlist names the same segment (MSN 1) under its
        // instance-token form; both forms serve the same bytes through the
        // shared resource route.
        let hls_uri = hls_body
            .lines()
            .find(|l| l.starts_with("seg-1-") && l.ends_with("-1.m4s"))
            .unwrap_or_else(|| panic!("LL-HLS playlist must name segment 1: {hls_body}"))
            .to_string();
        for uri in [resolved_uri, hls_uri.as_str()] {
            let resp = app
                .clone()
                .oneshot(get(&format!("/cam1/{uri}")))
                .await
                .unwrap();
            assert_eq!(resp.status(), axum::http::StatusCode::OK, "{uri}");
            assert_eq!(
                body_bytes(resp).await,
                crate::testutil::video_segment(1, Duration::ZERO, Duration::from_secs(4)),
                "{uri}"
            );
        }
    }

    /// A DASH-only route (no LL-HLS output configured) never mounts the
    /// `master.m3u8`/`media.m3u8` routes — proves `manifest_routes` is
    /// genuinely per-output, not a hardcoded LL-HLS+DASH pair.
    #[tokio::test]
    async fn dash_only_route_has_no_llhls_routes() {
        let store = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![transmux::TrackSpec::new(
                TrackId::new(1),
                timescale(90_000),
                transmux::CodecConfig::Vp8 {
                    config: transmux::matroska_demux::webm_vpcc(),
                    width: 640,
                    height: 480,
                },
            )],
        );
        store
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                transmux::ll_hls::SegmentInfo::new(
                    crate::testutil::video_segment(1, Duration::ZERO, Duration::from_secs(4)),
                    Duration::from_secs(4),
                    1,
                )
                .with_part_count(1),
            )
            .expect("add_segment");
        let mut streams = HashMap::new();
        streams.insert(
            "cam1".to_string(),
            (
                store,
                vec![Arc::new(crate::output::dash::DashOutput) as Arc<dyn Output>],
            ),
        );
        let app = router(Arc::new(AppState::new(streams)));

        let resp = app
            .clone()
            .oneshot(get("/cam1/manifest.mpd"))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);

        let resp = app.oneshot(get("/cam1/master.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::NOT_FOUND);
    }

    /// Issue #663 P4.2 / #721: a route configured with all three outputs
    /// (`ll_hls`+`dash`+`ll_dash`) serves the LL-DASH `manifest-ll.mpd`
    /// alongside the regular `dash`/`ll_hls` manifests unchanged (the
    /// regression this story must not break), and the LL-DASH manifest's
    /// `SegmentTemplate` — a whole-segment `$Number$` template, exactly like
    /// `manifest.mpd`'s — resolves against the shared resource route via the
    /// **chunked-transfer** path while the segment is still in progress: the
    /// response body streams the segment's parts as they land and completes
    /// once the segment closes.
    #[tokio::test]
    async fn ll_dash_output_signals_and_resolves_alongside_dash_and_llhls() {
        let store = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        store.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![transmux::TrackSpec::new(
                TrackId::new(1),
                timescale(90_000),
                transmux::CodecConfig::Vp8 {
                    config: transmux::matroska_demux::webm_vpcc(),
                    width: 640,
                    height: 480,
                },
            )],
        );
        store
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                transmux::ll_hls::SegmentInfo::new(
                    crate::testutil::video_segment(1, Duration::ZERO, Duration::from_secs(4)),
                    Duration::from_secs(4),
                    1,
                )
                .with_part_count(2),
            )
            .expect("add_segment");
        // Live parts of the in-progress segment (seq 2) -- not yet closed.
        store.add_part(
            crate::route::SPTS_PROGRAM_ID,
            transmux::ll_hls::PartInfo::new(
                vec![0x50; 4],
                Duration::from_millis(500),
                2,
                broadcast_hls::PartIndex::new(0),
            )
            .with_independent(true),
        );
        store.add_part(
            crate::route::SPTS_PROGRAM_ID,
            transmux::ll_hls::PartInfo::new(
                vec![0x51; 4],
                Duration::from_millis(500),
                2,
                broadcast_hls::PartIndex::new(1),
            )
            .with_independent(false),
        );

        let mut streams = HashMap::new();
        streams.insert(
            "cam1".to_string(),
            (
                store.clone(),
                vec![
                    Arc::new(HlsOutput::low_latency(
                        crate::output::hls::DEFAULT_PLAYLIST_NAME,
                    )) as Arc<dyn Output>,
                    Arc::new(crate::output::dash::DashOutput) as Arc<dyn Output>,
                    Arc::new(crate::output::ll_dash::LlDashOutput) as Arc<dyn Output>,
                ],
            ),
        );
        let app = router(Arc::new(AppState::new(streams)));

        // --- Regression: standard DASH + LL-HLS unaffected. ---
        let resp = app
            .clone()
            .oneshot(get("/cam1/manifest.mpd"))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let dash_body = body_string(resp).await;
        assert_well_formed_xml(&dash_body);
        assert!(dash_body.contains("seg-$RepresentationID$-$Number$.m4s"));

        let resp = app.clone().oneshot(get("/cam1/media.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let hls_body = body_string(resp).await;
        assert!(hls_body.contains("#EXTM3U"));

        // --- The new LL-DASH manifest: true chunked-transfer design. ---
        let resp = app
            .clone()
            .oneshot(get("/cam1/manifest-ll.mpd"))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CONTENT_TYPE)
                .unwrap(),
            "application/dash+xml"
        );
        let ll_body = body_string(resp).await;
        assert_well_formed_xml(&ll_body);
        assert!(ll_body.contains("<MPD"), "{ll_body}");
        assert!(ll_body.contains(r#"type="dynamic""#), "{ll_body}");
        // True chunked design: availabilityTimeOffset is a real, non-zero
        // segment-minus-chunk figure (4.0 - 0.5 = 3.5), not the old
        // parts-signalling design's honest "0" -- see `output::ll_dash`'s
        // module docs.
        assert!(
            ll_body.contains("availabilityTimeOffset=\"3.5\""),
            "{ll_body}"
        );
        assert!(
            ll_body.contains("availabilityTimeComplete=\"false\""),
            "{ll_body}"
        );
        assert!(ll_body.contains("<ServiceDescription"), "{ll_body}");
        assert!(ll_body.contains("<Latency target="), "{ll_body}");
        assert!(
            ll_body.contains("seg-$RepresentationID$-$Number$.m4s"),
            "LL-DASH addresses whole segments, exactly like manifest.mpd \
             (parts are an internal chunked-transfer delivery detail, never \
             addressed by the MPD itself): {ll_body}"
        );
        assert!(
            !ll_body.contains("part-"),
            "no part-addressed URI in the MPD: {ll_body}"
        );

        // --- Fetch the in-progress segment (seq 2): must resolve via the
        // chunked-transfer path (no Content-Length -- the body streams),
        // completing once the segment closes with the concatenated part
        // bytes. Close the segment concurrently so the request completes
        // promptly instead of waiting out the blocking-reload timeout on a
        // part index that will never come.
        let store_for_close = store.clone();
        let closer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            store_for_close
                .add_segment(
                    crate::route::SPTS_PROGRAM_ID,
                    transmux::ll_hls::SegmentInfo::new(vec![0x99; 8], Duration::from_secs(1), 2)
                        .with_part_count(2), // distinct from the concatenated parts
                )
                .expect("add_segment");
        });
        let resp = app.oneshot(get("/cam1/seg-1-2.m4s")).await.unwrap();
        assert_eq!(
            resp.status(),
            axum::http::StatusCode::OK,
            "in-progress whole-segment request must stream, not 404"
        );
        let bytes = body_bytes(resp).await;
        assert_eq!(
            bytes,
            [vec![0x50; 4], vec![0x51; 4]].concat(),
            "streamed body must be the segment's parts concatenated in order"
        );
        closer.await.unwrap();
    }

    /// The shared response-header middleware treats `.mpd` the same as
    /// `.m3u8` (`no-cache`) and everything else as immutable — proving the
    /// generalisation from `output::hls`'s old per-output middleware
    /// (which only ever checked `.m3u8`) actually covers DASH too.
    #[tokio::test]
    async fn manifest_and_resource_responses_carry_expected_cache_control_and_cors() {
        let store = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        store.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![transmux::TrackSpec::new(
                TrackId::new(1),
                timescale(90_000),
                transmux::CodecConfig::Vp8 {
                    config: transmux::matroska_demux::webm_vpcc(),
                    width: 640,
                    height: 480,
                },
            )],
        );
        store
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                transmux::ll_hls::SegmentInfo::new(
                    crate::testutil::video_segment(1, Duration::ZERO, Duration::from_secs(4)),
                    Duration::from_secs(4),
                    1,
                )
                .with_part_count(1),
            )
            .expect("add_segment");
        let mut streams = HashMap::new();
        streams.insert(
            "cam1".to_string(),
            (
                store,
                vec![
                    Arc::new(HlsOutput::low_latency(
                        crate::output::hls::DEFAULT_PLAYLIST_NAME,
                    )) as Arc<dyn Output>,
                    Arc::new(crate::output::dash::DashOutput) as Arc<dyn Output>,
                ],
            ),
        );
        let app = router(Arc::new(AppState::new(streams)));

        for (uri, expected_cache) in [
            ("/cam1/media.m3u8", CACHE_CONTROL_MANIFEST),
            ("/cam1/manifest.mpd", CACHE_CONTROL_MANIFEST),
            ("/cam1/seg-1-1.m4s", CACHE_CONTROL_SHORT),
        ] {
            let resp = app.clone().oneshot(get(uri)).await.unwrap();
            assert_eq!(resp.status(), axum::http::StatusCode::OK, "{uri}");
            assert_eq!(
                resp.headers()
                    .get(axum::http::header::CACHE_CONTROL)
                    .unwrap(),
                expected_cache,
                "{uri}"
            );
            assert_eq!(
                resp.headers()
                    .get(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
                    .unwrap(),
                "*",
                "{uri}"
            );
        }
    }

    /// The MPD with the values of its wall-clock attributes replaced by a
    /// fixed token: `availabilityStartTime` is the presentation origin, whose
    /// fractional part, and so its spelling, varies per run (issue #4229).
    fn without_wall_clock_times(mpd: &str) -> String {
        let mut out = mpd.to_string();
        for attribute in ["availabilityStartTime", "publishTime"] {
            let needle = format!("{attribute}=\"");
            let mut from = 0;
            while let Some(found) = out[from..].find(&needle) {
                let start = from + found + needle.len();
                let end = start + out[start..].find('"').expect("a closed attribute value");
                out.replace_range(start..end, "T");
                from = start;
            }
        }
        out
    }

    /// Byte-for-byte golden of the origin's response HEADERS (W2a Task 1
    /// Step 1): one line per probe, `path<TAB>status<TAB>name: value`, the
    /// header names sorted. Taken from `main` BEFORE the axum 0.8 /
    /// tower-http 0.7 bump, because `add_response_headers` and `CorsLayer`
    /// both write the wire (see `fixtures/golden/http/PROVENANCE.md`).
    /// `GOLDEN_BLESS=<dir>` writes instead of comparing.
    #[tokio::test]
    async fn origin_response_headers_match_golden() {
        let store = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        store.set_track_specs(
            crate::route::SPTS_PROGRAM_ID,
            vec![transmux::TrackSpec::new(
                TrackId::new(1),
                timescale(90_000),
                transmux::CodecConfig::Vp8 {
                    config: transmux::matroska_demux::webm_vpcc(),
                    width: 640,
                    height: 480,
                },
            )],
        );
        store
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                transmux::ll_hls::SegmentInfo::new(
                    crate::testutil::video_segment(1, Duration::ZERO, Duration::from_secs(4)),
                    Duration::from_secs(4),
                    1,
                )
                .with_part_count(1),
            )
            .expect("add_segment");
        // Probe a real instance-named init resource (`init-{track}-{instance}-
        // {generation}.mp4`, the immutable-cache form) so the golden also
        // pins the instance-named branch of `cache_control_for`. The
        // instance token is a fresh wall-clock-seeded number per `HlsOrigin`
        // build, so it is captured here and normalised out of both the URI
        // and the golden file: the golden pins the header SET, not one
        // random token.
        let ll_hls = store
            .ll_hls(crate::route::SPTS_PROGRAM_ID)
            .expect("program published");
        let instance = ll_hls.instance().to_string();
        let init_uri = format!(
            "/cam1/{}",
            ll_hls.init_name(TrackId::new(1), media_plane::ids::Generation::new(1))
        );
        let mut streams = HashMap::new();
        streams.insert(
            "cam1".to_string(),
            (
                store,
                vec![
                    Arc::new(HlsOutput::low_latency(
                        crate::output::hls::DEFAULT_PLAYLIST_NAME,
                    )) as Arc<dyn Output>,
                    Arc::new(crate::output::dash::DashOutput) as Arc<dyn Output>,
                ],
            ),
        );
        let app = router(Arc::new(AppState::new(streams)));

        let probes = [
            "/cam1/master.m3u8",
            "/cam1/media.m3u8",
            init_uri.as_str(),
            "/cam1/seg-1-1.m4s",
            "/cam1/manifest.mpd",
            "/metrics",
            "/healthz",
        ];
        // The instance token is a fresh wall-clock-seeded number per
        // `HlsOrigin` build, so replace it with a stable placeholder before
        // comparing: the golden pins the header SET, not one random token.
        let mut actual = String::new();
        for uri in probes {
            let resp = app.clone().oneshot(get(uri)).await.unwrap();
            let status = resp.status().as_u16();
            let uri = uri.replace(&instance, "{instance}");
            actual.push_str(&format!("{uri}\t{status}\n"));
            let mut names: Vec<String> = resp
                .headers()
                .keys()
                .map(|n| n.as_str().to_string())
                .collect();
            names.sort();
            names.dedup();
            for name in names {
                // `/metrics`' body (and therefore its `Content-Length`) is a
                // process-global counter exposition that other tests in this
                // binary also increment, so it is not golden-able; every
                // other header of every probe is.
                if uri == "/metrics" && name == "content-length" {
                    continue;
                }
                // The DASH MPD's `availabilityStartTime` is the presentation
                // origin, a wall-clock instant whose fractional part varies
                // per run, so its body length is not golden-able either
                // (issue #4229); its header set is pinned as before.
                if uri == "/cam1/manifest.mpd" && name == "content-length" {
                    continue;
                }
                // `get_all`, not `get`: a multi-valued header (`Vary`) must
                // be pinned in full, or a dropped second value is invisible.
                for value in resp.headers().get_all(name.as_str()) {
                    let value = value.to_str().unwrap_or("<binary>");
                    actual.push_str(&format!("{uri}\t{status}\t{name}: {value}\n"));
                }
            }
            if uri == "/cam1/manifest.mpd" {
                let declared = resp
                    .headers()
                    .get(axum::http::header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<usize>().ok())
                    .expect("the MPD declares its length");
                let body = String::from_utf8(body_bytes(resp).await).expect("an MPD is UTF-8");
                assert_eq!(declared, body.len(), "content-length is the body length");
                actual.push_str(&format!(
                    "{uri}\t{status}\tbody-length-without-wall-clock-times: {}\n",
                    without_wall_clock_times(&body).len()
                ));
            }
        }

        if let Ok(dir) = std::env::var("GOLDEN_BLESS") {
            std::fs::create_dir_all(&dir).expect("create golden dir");
            std::fs::write(
                std::path::Path::new(&dir).join("golden/http/origin-response-headers.golden"),
                &actual,
            )
            .expect("write golden");
            return;
        }
        let path = test_fixtures::path("golden/http/origin-response-headers.golden");
        let expected = std::fs::read_to_string(&path).expect("read origin header golden");
        assert_eq!(
            actual, expected,
            "origin response headers differ from the golden; every wire-visible \
             change must be listed in the multimux CHANGELOG"
        );
    }

    // --- issue #663 P5: HTTP-layer resource limits (audit-concurrency #3) ---

    fn post_with_body(uri: &str, body: Vec<u8>) -> axum::http::Request<axum::body::Body> {
        axum::http::Request::builder()
            .method("POST")
            .uri(uri)
            .header(axum::http::header::CONTENT_LENGTH, body.len().to_string())
            .body(axum::body::Body::from(body))
            .unwrap()
    }

    /// Biting test 1: a request whose `Content-Length` exceeds
    /// [`HttpLimits::max_request_body_bytes`] must be rejected `413 Payload
    /// Too Large` — proving [`RequestBodyLimitLayer`] is actually wired into
    /// [`router`], not just configured and ignored. `tower_http`'s layer
    /// checks `Content-Length` synchronously (RFC 9110 §8.6), so this never
    /// even reaches a handler.
    #[tokio::test]
    async fn oversized_request_body_is_rejected_413() {
        const TINY_LIMIT: usize = 8;
        let app = router(Arc::new(AppState::new(make_state_streams()).with_limits(
            HttpLimits {
                max_request_body_bytes: TINY_LIMIT,
                ..HttpLimits::default()
            },
        )));

        let resp = app
            .oneshot(post_with_body(
                "/cam1/master.m3u8",
                vec![0u8; TINY_LIMIT + 1],
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::PAYLOAD_TOO_LARGE);
    }

    /// A request body within the cap must still succeed (not just "under the
    /// cap is untested") — the counterpart to
    /// `oversized_request_body_is_rejected_413`.
    #[tokio::test]
    async fn request_body_within_limit_still_succeeds() {
        const TINY_LIMIT: usize = 64;
        let app = router(Arc::new(AppState::new(make_state_streams()).with_limits(
            HttpLimits {
                max_request_body_bytes: TINY_LIMIT,
                ..HttpLimits::default()
            },
        )));
        let resp = app
            .oneshot(post_with_body("/cam1/master.m3u8", vec![0u8; TINY_LIMIT]))
            .await
            .unwrap();
        // POST isn't a route axum has registered for master.m3u8 (only GET/
        // OPTIONS), so this 404s — the point is it must NOT 413, proving the
        // body-size check passed and control reached routing.
        assert_ne!(resp.status(), axum::http::StatusCode::PAYLOAD_TOO_LARGE);
    }

    /// Biting test 2: [`TimeoutLayer`] must actually cut off a slow request —
    /// a legitimate, in-abuse-bound blocking `_HLS_msn` reload that never
    /// resolves (nothing ever closes the awaited segment) would otherwise sit
    /// out the LL-HLS engine's own 5 s `BLOCKING_RELOAD_TIMEOUT` before
    /// falling back to a `200`. A configured `request_timeout` far shorter
    /// than that must return `408 Request Timeout` well before 5 s elapses,
    /// proving the global timeout layer is wired into [`router`] and set
    /// *above* (not blind to) the LL-HLS blocking cap by default, but does
    /// still bind when configured tighter.
    #[tokio::test]
    async fn global_timeout_layer_cuts_off_a_slow_blocking_request() {
        let store = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        store
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                transmux::ll_hls::SegmentInfo::new(vec![0x20; 8], Duration::from_secs(4), 1)
                    .with_part_count(1),
            )
            .expect("add_segment");
        let mut streams = HashMap::new();
        streams.insert(
            "cam1".to_string(),
            (
                store,
                vec![Arc::new(HlsOutput::low_latency(
                    crate::output::hls::DEFAULT_PLAYLIST_NAME,
                )) as Arc<dyn Output>],
            ),
        );
        let app = router(Arc::new(AppState::new(streams).with_limits(HttpLimits {
            request_timeout: std::time::Duration::from_millis(50),
            ..HttpLimits::default()
        })));

        let started = std::time::Instant::now();
        // msn=2 is within ABUSE_MSN_FUTURE_BOUND of the current max (1), so
        // this is a genuine WouldBlock — not the fast-400 abuse-rejection
        // path — that nothing in this test ever satisfies.
        let resp = app
            .oneshot(get("/cam1/media.m3u8?_HLS_msn=2&_HLS_part=0"))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::REQUEST_TIMEOUT);
        // NOT a pure hang guard (issue #807): this must stay meaningfully
        // below the 5s internal LL-HLS blocking-reload cap it is
        // distinguishing from, or a broken `TimeoutLayer` (one that let the
        // request fall through to the 5s internal cap instead of cutting it
        // off at the configured 50ms) would still pass by coincidence.
        // Raised from 1s to 3s for scheduling headroom under load while
        // staying clearly below the 5s cap it must distinguish from.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "must be cut off by the 50ms configured timeout, not the 5s \
             internal LL-HLS blocking-reload cap: {:?}",
            started.elapsed()
        );
    }

    /// Audit run 7, B: a flood of LL-HLS blocking reloads (which park for up
    /// to the LL-HLS cap) must not starve an ordinary request to the SAME
    /// route. Driven with REAL HTTP clients against a REAL listener.
    ///
    /// The blocking-reload pool is separate from the ordinary pool, so with
    /// the ordinary bound at 1 a request to the same route still succeeds —
    /// which the pre-change per-route `ConcurrencyLimitLayer` could not do
    /// (its single per-route permit would be held by a parked reload).
    ///
    /// The reloads are confirmed to be PARKED before the ordinary request is
    /// sent (a handshake on the process-wide `ACTIVE_BLOCKING_REQUESTS`
    /// gauge), not by sleeping.
    #[tokio::test]
    async fn a_blocking_reload_flood_does_not_starve_ordinary_requests() {
        const BOUND: usize = 1;
        const FLOOD: usize = 8;
        let handle = crate::prometheus::install();
        let mut streams = HashMap::new();
        let store = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(8),
        ));
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        store
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                transmux::ll_hls::SegmentInfo::new(vec![0x20; 8], Duration::from_secs(4), 1)
                    .with_part_count(1),
            )
            .expect("add_segment");
        streams.insert(
            "cam1".to_string(),
            (
                store,
                vec![Arc::new(HlsOutput::low_latency(
                    crate::output::hls::DEFAULT_PLAYLIST_NAME,
                )) as Arc<dyn Output>],
            ),
        );
        let limits = HttpLimits {
            max_concurrent_requests: BOUND,
            queue_timeout: std::time::Duration::from_millis(50),
            request_timeout: std::time::Duration::from_secs(20),
            ..HttpLimits::default()
        };
        let app = router(Arc::new(AppState::new(streams).with_limits(limits)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = crate::source::client_host::http_client().expect("reqwest client");
        // msn=2 is within the future bound of the current max (1), so these
        // are genuine WouldBlock reloads that park until the LL-HLS cap.
        let reload_url = format!("http://{addr}/cam1/media.m3u8?_HLS_msn=2&_HLS_part=0");
        let floods = (0..FLOOD)
            .map(|_| {
                let c = client.clone();
                let u = reload_url.clone();
                tokio::spawn(async move { c.get(u).send().await.map(|r| r.status()) })
            })
            .collect::<Vec<_>>();

        // HANDSHAKE: wait until at least one reload is genuinely parked
        // (the gauge is bumped by the blocking-request guard), bounded so a
        // regression fails rather than hangs.
        let parked = |handle: &metrics_exporter_prometheus::PrometheusHandle| -> bool {
            handle.render().lines().any(|l| {
                l.starts_with(crate::prometheus::ACTIVE_BLOCKING_REQUESTS)
                    && l.rsplit(' ')
                        .next()
                        .and_then(|v| v.parse::<f64>().ok())
                        .is_some_and(|v| v >= 1.0)
            })
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if parked(&handle) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no blocking reload ever parked (the handshake never completed)"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        // The ordinary request to the SAME route must still be served.
        let ordinary = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            client.get(format!("http://{addr}/cam1/media.m3u8")).send(),
        )
        .await
        .expect("the ordinary request must not hang")
        .expect("ordinary request");
        assert_eq!(
            ordinary.status(),
            reqwest::StatusCode::OK,
            "an ordinary request to the same route must not be starved by a blocking-reload flood"
        );

        for h in floods {
            h.abort();
        }
        server.abort();
    }

    /// R11-b (#4711): requests parked on a part that does not exist yet (the
    /// preload hint every LL-HLS viewer keeps open) draw from the route's
    /// blocking pool, never the ordinary pool, so they cannot starve ordinary
    /// requests on their own route or on another, and the parked requests
    /// beyond the pool's bound are shed with `503` and `Retry-After`.
    #[tokio::test]
    async fn parked_preload_hint_parts_use_the_blocking_pool_and_never_starve_ordinary_requests() {
        const ORDINARY_BOUND: usize = 2;
        const BLOCKING_BOUND: usize = 2;
        let handle = crate::prometheus::install();
        let mut streams = HashMap::new();
        for name in ["cam1", "cam2"] {
            let store = Arc::new(RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(Duration::from_millis(500))
                    .with_window_segments(8),
            ));
            store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
            store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
            store
                .add_segment(
                    crate::route::SPTS_PROGRAM_ID,
                    transmux::ll_hls::SegmentInfo::new(vec![0x20; 8], Duration::from_secs(4), 1)
                        .with_part_count(1),
                )
                .expect("add_segment");
            streams.insert(
                name.to_string(),
                (
                    store,
                    vec![Arc::new(HlsOutput::low_latency(
                        crate::output::hls::DEFAULT_PLAYLIST_NAME,
                    )) as Arc<dyn Output>],
                ),
            );
        }
        let limits = HttpLimits {
            max_concurrent_requests: ORDINARY_BOUND,
            max_blocking_reloads_per_route: BLOCKING_BOUND,
            queue_timeout: std::time::Duration::from_millis(50),
            request_timeout: std::time::Duration::from_secs(20),
            ..HttpLimits::default()
        };
        let app = router(Arc::new(AppState::new(streams).with_limits(limits)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = crate::source::client_host::http_client().expect("reqwest client");
        let playlist = client
            .get(format!("http://{addr}/cam1/media.m3u8"))
            .send()
            .await
            .expect("playlist")
            .text()
            .await
            .expect("playlist text");
        let closed = playlist
            .lines()
            .find(|line| line.starts_with("seg-"))
            .expect("the closed segment's URI");
        let (stem, _) = closed.rsplit_once("-1.m4s").expect("segment 1");
        let part_url = format!(
            "http://{addr}/cam1/{}-2.0.m4s",
            stem.replacen("seg-", "part-", 1)
        );
        let parked_requests = (0..BLOCKING_BOUND)
            .map(|_| {
                let (c, u) = (client.clone(), part_url.clone());
                tokio::spawn(async move { c.get(u).send().await.map(|r| r.status()) })
            })
            .collect::<Vec<_>>();
        let gauge = |handle: &metrics_exporter_prometheus::PrometheusHandle| -> f64 {
            handle
                .render()
                .lines()
                .filter(|l| l.starts_with(crate::prometheus::ACTIVE_BLOCKING_REQUESTS))
                .filter_map(|l| l.rsplit(' ').next().and_then(|v| v.parse::<f64>().ok()))
                .fold(0.0, f64::max)
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while gauge(&handle) < BLOCKING_BOUND as f64 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the preload-hint requests never parked"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        for path in ["cam1/media.m3u8", "cam2/media.m3u8", "cam1/init-1.mp4"] {
            let ordinary = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                client.get(format!("http://{addr}/{path}")).send(),
            )
            .await
            .expect("the ordinary request must not hang")
            .expect("ordinary request");
            assert_ne!(
                ordinary.status(),
                reqwest::StatusCode::SERVICE_UNAVAILABLE,
                "{path}: parked parts must not take the ordinary pool"
            );
        }

        let over_the_bound = client.get(&part_url).send().await.expect("request");
        assert_eq!(
            over_the_bound.status(),
            reqwest::StatusCode::SERVICE_UNAVAILABLE
        );
        assert!(
            over_the_bound
                .headers()
                .contains_key(reqwest::header::RETRY_AFTER)
        );

        for parked in parked_requests {
            parked.abort();
        }
        server.abort();
    }

    /// Audit run 7, B: a flood beyond a pool's bound must shed the excess with
    /// `503` (with `Retry-After`), over REAL HTTP. The blocking-reload pool is
    /// `bound / DEFAULT_BLOCKING_RELOAD_DIVISOR` (here 1), so a burst of
    /// concurrent reloads must produce at least one `503` while at least one
    /// request is still admitted.
    #[tokio::test]
    async fn a_reload_flood_sheds_the_excess_with_503() {
        const BOUND: usize = 4;
        let mut streams = HashMap::new();
        let store = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        store
            .add_segment(
                crate::route::SPTS_PROGRAM_ID,
                transmux::ll_hls::SegmentInfo::new(vec![0x20; 8], Duration::from_secs(1), 1)
                    .with_part_count(1),
            )
            .expect("add_segment");
        streams.insert(
            "cam1".to_string(),
            (
                store,
                vec![Arc::new(HlsOutput::low_latency(
                    crate::output::hls::DEFAULT_PLAYLIST_NAME,
                )) as Arc<dyn Output>],
            ),
        );
        let limits = HttpLimits {
            max_concurrent_requests: BOUND,
            queue_timeout: std::time::Duration::from_millis(50),
            request_timeout: std::time::Duration::from_secs(20),
            ..HttpLimits::default()
        };
        let app = router(Arc::new(AppState::new(streams).with_limits(limits)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = crate::source::client_host::http_client().expect("reqwest client");
        let url = format!("http://{addr}/cam1/media.m3u8?_HLS_msn=2&_HLS_part=0");
        let floods = (0..12)
            .map(|_| {
                let c = client.clone();
                let u = url.clone();
                tokio::spawn(async move { c.get(u).send().await })
            })
            .collect::<Vec<_>>();

        let mut shed = 0usize;
        let mut ok = 0usize;
        for h in floods {
            // Bounded so a regression fails rather than hangs (a parked
            // reload still completes by the LL-HLS cap, so 20 s is generous).
            let resp = tokio::time::timeout(std::time::Duration::from_secs(20), h)
                .await
                .expect("every reload request must complete within the guard")
                .expect("join")
                .expect("request completes");
            let retry_after = resp.headers().contains_key(reqwest::header::RETRY_AFTER);
            match resp.status() {
                reqwest::StatusCode::SERVICE_UNAVAILABLE if retry_after => shed += 1,
                // A parked reload that never sees the requested segment
                // answers 503 once the blocking cap passes (RFC 8216bis
                // 6.2.5.2: "SHOULD return Service Unavailable"), but without
                // the Retry-After a shed carries - so it is not a shed - or a
                // 200 if a segment arrived.
                reqwest::StatusCode::OK | reqwest::StatusCode::SERVICE_UNAVAILABLE => ok += 1,
                other => panic!("unexpected status {other}"),
            }
        }
        assert!(
            shed >= 1,
            "a reload flood past the reload budget must shed at least one 503  \
            (ok={ok}, shed={shed})"
        );

        server.abort();
    }

    /// Item 7: `HttpLimits::from` must never panic on an unvalidated
    /// `Config` — a NaN/negative/overflowing timeout falls back to the
    /// default rather than `Duration::from_secs_f64`'s panic.
    ///
    /// An unvalidated config's zero (or otherwise unusable) timeout falls back
    /// to a positive default rather than a zero one. A `Duration` cannot be NaN
    /// or negative, so only zero and an absurd value remain reachable.
    #[test]
    fn http_limits_from_an_unvalidated_config_does_not_panic() {
        for bad in [std::time::Duration::ZERO, std::time::Duration::MAX] {
            let cfg = crate::config::Config {
                request_timeout: bad,
                concurrency_queue: bad,
                ..crate::config::Config::default()
            };
            let limits = HttpLimits::from(&cfg);
            assert!(
                limits.request_timeout > std::time::Duration::ZERO,
                "a bad request_timeout ({bad:?}) must fall back to a positive default"
            );
            assert!(
                limits.queue_timeout > std::time::Duration::ZERO,
                "a bad queue_timeout ({bad:?}) must fall back to a positive default"
            );
        }
    }

    /// Helper: a single populated `cam1` stream (mirrors [`make_state`]'s
    /// store, but returning the raw map so tests can attach their own
    /// [`HttpLimits`] via [`AppState::with_limits`], which [`make_state`]
    /// itself doesn't expose).
    fn make_state_streams() -> HashMap<String, StreamRoute> {
        let store = Arc::new(
            RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(Duration::from_millis(500))
                    .with_window_segments(4),
            )
            .with_declared_bandwidth_bps(5_000_000),
        );
        store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
        let mut streams = HashMap::new();
        streams.insert(
            "cam1".to_string(),
            (
                store,
                vec![Arc::new(HlsOutput::low_latency(
                    crate::output::hls::DEFAULT_PLAYLIST_NAME,
                )) as Arc<dyn Output>],
            ),
        );
        streams
    }

    // --- issue #663 "shared output auth" ---

    use broadcast_auth::{Credentials, RequestContext, respond};

    fn get_with_auth(uri: &str, authorization: &str) -> axum::http::Request<axum::body::Body> {
        axum::http::Request::builder()
            .uri(uri)
            .header(axum::http::header::AUTHORIZATION, authorization)
            .body(axum::body::Body::empty())
            .unwrap()
    }

    fn get_with_header(
        uri: &str,
        name: &str,
        value: &str,
    ) -> axum::http::Request<axum::body::Body> {
        axum::http::Request::builder()
            .uri(uri)
            .header(name, value)
            .body(axum::body::Body::empty())
            .unwrap()
    }

    fn basic_header(username: &str, password: &str) -> String {
        format!(
            "Basic {}",
            broadcast_common::base64::base64_encode(format!("{username}:{password}").as_bytes())
        )
    }

    /// A `cam1` app gated by `verifier` — every other stream/root behaviour
    /// unchanged from [`make_state_streams`].
    fn app_with_output_auth(verifier: Verifier) -> Router {
        router(Arc::new(
            AppState::new(make_state_streams()).with_output_auth(Arc::new(verifier)),
        ))
    }

    /// Biting test: with Basic `output_auth` configured, a request with no
    /// `Authorization` header must `401` and carry a `WWW-Authenticate:
    /// Basic realm=...` challenge.
    #[tokio::test]
    async fn output_auth_basic_missing_creds_401_with_challenge() {
        let app = app_with_output_auth(
            Verifier::new(
                Credentials::Basic {
                    username: "admin".into(),
                    password: "hunter2".into(),
                },
                OUTPUT_AUTH_REALM,
            )
            .expect("OS random source"),
        );
        let resp = app.oneshot(get("/cam1/master.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
        let challenge = resp
            .headers()
            .get(axum::http::header::WWW_AUTHENTICATE)
            .expect("401 must carry WWW-Authenticate")
            .to_str()
            .unwrap();
        assert!(challenge.starts_with("Basic realm="), "{challenge}");
    }

    /// Correct Basic credentials must `200`.
    #[tokio::test]
    async fn output_auth_basic_correct_creds_200() {
        let app = app_with_output_auth(
            Verifier::new(
                Credentials::Basic {
                    username: "admin".into(),
                    password: "hunter2".into(),
                },
                OUTPUT_AUTH_REALM,
            )
            .expect("OS random source"),
        );
        let resp = app
            .oneshot(get_with_auth(
                "/cam1/master.m3u8",
                &basic_header("admin", "hunter2"),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }

    /// Wrong Basic credentials must `401`.
    #[tokio::test]
    async fn output_auth_basic_wrong_creds_401() {
        let app = app_with_output_auth(
            Verifier::new(
                Credentials::Basic {
                    username: "admin".into(),
                    password: "hunter2".into(),
                },
                OUTPUT_AUTH_REALM,
            )
            .expect("OS random source"),
        );
        let resp = app
            .oneshot(get_with_auth(
                "/cam1/master.m3u8",
                &basic_header("admin", "WRONG"),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    }

    /// Biting test: with Digest `output_auth` configured, a request with no
    /// `Authorization` header must `401` and carry a `WWW-Authenticate:
    /// Digest realm=..., nonce=..., qop="auth", algorithm=MD5` challenge.
    #[tokio::test]
    async fn output_auth_digest_missing_creds_401_with_challenge() {
        let app = app_with_output_auth(
            broadcast_auth::Verifier::digest(
                "admin",
                "hunter2",
                OUTPUT_AUTH_REALM,
                crate::config::DEFAULT_DIGEST_LIMITS,
                jiff::Timestamp::now,
            )
            .expect("OS random source"),
        );
        let resp = app.oneshot(get("/cam1/master.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
        let challenge = resp
            .headers()
            .get(axum::http::header::WWW_AUTHENTICATE)
            .expect("401 must carry WWW-Authenticate")
            .to_str()
            .unwrap();
        assert!(challenge.starts_with("Digest "), "{challenge}");
        assert!(challenge.contains("nonce="), "{challenge}");
        assert!(challenge.contains("qop=\"auth\""), "{challenge}");
    }

    /// Correct Digest credentials, computed by a real `broadcast_auth`
    /// client answering the server's own challenge (round trip through the
    /// real production `Verifier`, not a hand-rolled header), must `200`.
    #[tokio::test]
    async fn output_auth_digest_correct_creds_200() {
        let verifier = broadcast_auth::Verifier::digest(
            "admin",
            "hunter2",
            OUTPUT_AUTH_REALM,
            crate::config::DEFAULT_DIGEST_LIMITS,
            jiff::Timestamp::now,
        )
        .expect("OS random source");
        let challenge = verifier.challenge();
        let app = router(Arc::new(
            AppState::new(make_state_streams()).with_output_auth(Arc::new(verifier)),
        ));
        let authorization = respond(
            &challenge,
            &RequestContext::new("GET", "/cam1/master.m3u8"),
            Credentials::new("admin", "hunter2"),
        )
        .unwrap();
        let resp = app
            .oneshot(get_with_auth("/cam1/master.m3u8", &authorization))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }

    /// Wrong Digest credentials must `401`.
    #[tokio::test]
    async fn output_auth_digest_wrong_creds_401() {
        let verifier = broadcast_auth::Verifier::digest(
            "admin",
            "hunter2",
            OUTPUT_AUTH_REALM,
            crate::config::DEFAULT_DIGEST_LIMITS,
            jiff::Timestamp::now,
        )
        .expect("OS random source");
        let challenge = verifier.challenge();
        let app = router(Arc::new(
            AppState::new(make_state_streams()).with_output_auth(Arc::new(verifier)),
        ));
        let authorization = respond(
            &challenge,
            &RequestContext::new("GET", "/cam1/master.m3u8"),
            Credentials::new("admin", "WRONG"),
        )
        .unwrap();
        let resp = app
            .oneshot(get_with_auth("/cam1/master.m3u8", &authorization))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    }

    /// Biting test for `output_auth_gate` switching from `Verifier::challenge`
    /// to `Verifier::challenge_for`: a request that correctly answers a
    /// Digest nonce which has since expired must `401` with a
    /// `WWW-Authenticate` that carries `stale=true` (RFC 7616 §3.3), not a
    /// bare fresh challenge — using `challenge()` here (as this middleware
    /// did before) would drop `stale=true`, and a compliant client only
    /// retries silently (without re-prompting for credentials) when it sees
    /// that flag. Drives the real production `output_auth_gate` middleware
    /// with a `Verifier::with_clock`-controlled clock, exactly like
    /// `broadcast_auth::server`'s own
    /// `digest_expired_nonce_is_rejected_with_stale_challenge` unit test.
    #[tokio::test]
    async fn output_auth_digest_expired_nonce_gets_stale_challenge() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        let now = Arc::new(AtomicU64::new(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        ));
        let clock_now = Arc::clone(&now);
        let verifier = broadcast_auth::Verifier::digest(
            "admin",
            "hunter2",
            OUTPUT_AUTH_REALM,
            crate::config::DEFAULT_DIGEST_LIMITS,
            move || {
                jiff::Timestamp::from_second(
                    i64::try_from(clock_now.load(Ordering::SeqCst)).unwrap(),
                )
                .unwrap()
            },
        )
        .expect("OS random source");

        let challenge = verifier.challenge();
        let authorization = respond(
            &challenge,
            &RequestContext::new("GET", "/cam1/master.m3u8"),
            Credentials::new("admin", "hunter2"),
        )
        .unwrap();

        // Advance the clock past the nonce lifetime before the client's
        // (otherwise-correct) answer ever reaches the server.
        now.fetch_add(
            crate::config::DEFAULT_DIGEST_LIMITS
                .nonce_lifetime
                .as_secs()
                + 1,
            Ordering::SeqCst,
        );

        let app = app_with_output_auth(verifier);
        let resp = app
            .oneshot(get_with_auth("/cam1/master.m3u8", &authorization))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
        let challenge = resp
            .headers()
            .get(axum::http::header::WWW_AUTHENTICATE)
            .expect("401 must carry WWW-Authenticate")
            .to_str()
            .unwrap();
        assert!(
            challenge.ends_with(", stale=true"),
            "expired-but-correctly-answered nonce must be flagged stale: {challenge}"
        );
    }

    /// Biting test: with Bearer `output_auth` configured, a request with no
    /// `Authorization` header must `401`.
    #[tokio::test]
    async fn output_auth_bearer_missing_creds_401() {
        let app = app_with_output_auth(
            Verifier::new(Credentials::bearer("secrettoken"), OUTPUT_AUTH_REALM)
                .expect("OS random source"),
        );
        let resp = app.oneshot(get("/cam1/master.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    }

    /// Correct Bearer token must `200`.
    #[tokio::test]
    async fn output_auth_bearer_correct_token_200() {
        let app = app_with_output_auth(
            Verifier::new(Credentials::bearer("secrettoken"), OUTPUT_AUTH_REALM)
                .expect("OS random source"),
        );
        let resp = app
            .oneshot(get_with_auth("/cam1/master.m3u8", "Bearer secrettoken"))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }

    /// Wrong Bearer token must `401`.
    #[tokio::test]
    async fn output_auth_bearer_wrong_token_401() {
        let app = app_with_output_auth(
            Verifier::new(Credentials::bearer("secrettoken"), OUTPUT_AUTH_REALM)
                .expect("OS random source"),
        );
        let resp = app
            .oneshot(get_with_auth("/cam1/master.m3u8", "Bearer WRONG"))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    }

    /// Biting test: `/healthz` (an ops endpoint) must stay `200` with **no**
    /// credentials even when `output_auth` is configured — load-balancer
    /// probes/scraping must never be gated. Reverting the "apply
    /// `output_auth_gate` only to the per-stream nests, not the merged root"
    /// wiring makes this fail (this same test would then also need
    /// credentials).
    #[tokio::test]
    async fn output_auth_configured_healthz_still_open() {
        let app = app_with_output_auth(
            Verifier::new(Credentials::bearer("secrettoken"), OUTPUT_AUTH_REALM)
                .expect("OS random source"),
        );
        let resp = app.oneshot(get("/healthz")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }

    /// With `output_auth` configured, `/metrics` is gated by it (audit 20
    /// finding 64: it renders every route name and counter) while the
    /// liveness probe stays open. MUTATION VERIFIED: mounting `/metrics`
    /// outside the gate serves the unauthenticated request `200`.
    #[tokio::test]
    async fn output_auth_configured_metrics_is_gated() {
        let app = app_with_output_auth(
            Verifier::new(Credentials::bearer("secrettoken"), OUTPUT_AUTH_REALM)
                .expect("OS random source"),
        );
        let unauthenticated = app.clone().oneshot(get("/metrics")).await.unwrap();
        assert_eq!(
            unauthenticated.status(),
            axum::http::StatusCode::UNAUTHORIZED,
            "an unauthenticated scrape must not see the metrics"
        );
        let authenticated = app
            .clone()
            .oneshot(get_with_auth("/metrics", "Bearer secrettoken"))
            .await
            .unwrap();
        assert_eq!(authenticated.status(), axum::http::StatusCode::OK);
        let body = body_string(authenticated).await;
        assert!(body.contains("multimux_"), "metrics body: {body}");

        let probe = app.oneshot(get("/healthz")).await.unwrap();
        assert_eq!(
            probe.status(),
            axum::http::StatusCode::OK,
            "liveness stays open regardless of output auth"
        );
    }

    /// `output_auth: None` (the default, via [`make_state_streams`]/`AppState::new`
    /// with no `with_output_auth` call) leaves the stream route open, exactly
    /// as every pre-#663 test in this module already assumes.
    #[tokio::test]
    async fn output_auth_none_stream_route_stays_open() {
        let app = router(Arc::new(AppState::new(make_state_streams())));
        let resp = app.oneshot(get("/cam1/master.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }

    // --- issue #663 extensibility wave part 1: Forwarded output-auth ---

    /// Biting test: with `Forwarded` `output_auth` configured, a request
    /// carrying `X-Forwarded-User` (non-empty) must `200` — the whole
    /// mechanism is trusting a fronting reverse proxy to have set it.
    #[tokio::test]
    async fn output_auth_forwarded_with_user_header_200() {
        let app = app_with_output_auth(Verifier::forwarded_from(
            "X-Forwarded-User",
            Some("X-Forwarded-For".to_string()),
            broadcast_auth::TrustedProxy::loopback(),
        ));
        let resp = app
            .oneshot(from_loopback(get_with_header(
                "/cam1/master.m3u8",
                "X-Forwarded-User",
                "alice",
            )))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }

    fn from_loopback(
        mut req: axum::http::Request<axum::body::Body>,
    ) -> axum::http::Request<axum::body::Body> {
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            "127.0.0.1:1".parse::<std::net::SocketAddr>().unwrap(),
        ));
        req
    }

    fn forwarded_spec(trusted_proxies: Option<Vec<&str>>) -> crate::config::OutputAuthSpec {
        crate::config::OutputAuthSpec::Forwarded {
            user_header: "X-Forwarded-User".into(),
            forwarded_for_header: None,
            trusted_proxies: trusted_proxies
                .map(|list| list.into_iter().map(String::from).collect()),
        }
    }

    async fn forwarded_status(
        spec: &crate::config::OutputAuthSpec,
        peer: &str,
    ) -> axum::http::StatusCode {
        let app = app_with_output_auth(spec.build_verifier(OUTPUT_AUTH_REALM).expect("verifier"));
        let mut req = get_with_header("/cam1/master.m3u8", "X-Forwarded-User", "alice");
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            peer.parse::<std::net::SocketAddr>().unwrap(),
        ));
        app.oneshot(req).await.unwrap().status()
    }

    /// Security: a spoofed `X-Forwarded-User` from a peer that is not a
    /// listed proxy is refused; loopback (default) and listed peers pass.
    #[tokio::test]
    async fn output_auth_forwarded_honours_the_header_only_from_trusted_proxies() {
        const OK: axum::http::StatusCode = axum::http::StatusCode::OK;
        const UNAUTHORIZED: axum::http::StatusCode = axum::http::StatusCode::UNAUTHORIZED;
        let default = forwarded_spec(None);
        assert_eq!(
            forwarded_status(&default, "203.0.113.9:1").await,
            UNAUTHORIZED
        );
        assert_eq!(forwarded_status(&default, "127.0.0.1:1").await, OK);
        assert_eq!(forwarded_status(&default, "[::1]:1").await, OK);
        assert_eq!(forwarded_status(&default, "[::ffff:127.0.0.1]:1").await, OK);

        let listed = forwarded_spec(Some(vec!["198.51.100.0/24"]));
        assert_eq!(forwarded_status(&listed, "198.51.100.4:1").await, OK);
        assert_eq!(
            forwarded_status(&listed, "[::ffff:198.51.100.4]:1").await,
            OK
        );
        assert_eq!(
            forwarded_status(&listed, "203.0.113.9:1").await,
            UNAUTHORIZED
        );
        assert_eq!(forwarded_status(&listed, "127.0.0.1:1").await, UNAUTHORIZED);
    }

    /// A request with no `ConnectInfo` (no transport peer) cannot be matched
    /// against the allow-list and is refused.
    #[tokio::test]
    async fn output_auth_forwarded_from_config_refuses_a_request_without_a_peer() {
        let app = app_with_output_auth(
            forwarded_spec(None)
                .build_verifier(OUTPUT_AUTH_REALM)
                .expect("verifier"),
        );
        let resp = app
            .oneshot(get_with_header(
                "/cam1/master.m3u8",
                "X-Forwarded-User",
                "alice",
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    }

    /// Biting test: with `Forwarded` `output_auth` configured, a request with
    /// no `X-Forwarded-User` header must `401` — a client hitting the origin
    /// directly (bypassing the trusted proxy) must not get in.
    #[tokio::test]
    async fn output_auth_forwarded_without_user_header_401() {
        let app = app_with_output_auth(Verifier::forwarded_from(
            "X-Forwarded-User",
            Some("X-Forwarded-For".to_string()),
            broadcast_auth::TrustedProxy::loopback(),
        ));
        let resp = app.oneshot(get("/cam1/master.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    }

    /// An empty `X-Forwarded-User` header must not count as authenticated
    /// (a misbehaving proxy forwarding a blank header must not silently
    /// grant access).
    #[tokio::test]
    async fn output_auth_forwarded_empty_user_header_401() {
        let app = app_with_output_auth(Verifier::forwarded_from(
            "X-Forwarded-User",
            Some("X-Forwarded-For".to_string()),
            broadcast_auth::TrustedProxy::loopback(),
        ));
        let resp = app
            .oneshot(from_loopback(get_with_header(
                "/cam1/master.m3u8",
                "X-Forwarded-User",
                "",
            )))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    }

    /// Two `Authorization` headers are ambiguous: `400`, not the first one
    /// silently winning.
    #[tokio::test]
    async fn output_auth_duplicate_authorization_headers_are_400() {
        let app = app_with_output_auth(
            Verifier::new(Credentials::bearer("secrettoken"), OUTPUT_AUTH_REALM)
                .expect("OS random source"),
        );
        let req = axum::http::Request::builder()
            .uri("/cam1/master.m3u8")
            .header("Authorization", "Bearer secrettoken")
            .header("Authorization", "Bearer other")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    /// Biting test: `output_auth_gate` reads `X-Forwarded-For` via
    /// `Verifier::forwarded_for` — confirmed here by checking the verifier
    /// resolves it from a `RequestContext` built the same way the gate
    /// builds one (headers collected from the request), rather than only
    /// asserting on the HTTP status (which a `Forwarded` scheme would return
    /// `200` for either way, since `X-Forwarded-For` is never part of the
    /// trust decision).
    #[tokio::test]
    async fn output_auth_forwarded_reads_x_forwarded_for() {
        let verifier = Verifier::forwarded_from(
            "X-Forwarded-User",
            Some("X-Forwarded-For".to_string()),
            broadcast_auth::TrustedProxy::loopback(),
        );
        let headers: &[(&str, &str)] = &[
            ("X-Forwarded-User", "alice"),
            ("X-Forwarded-For", "203.0.113.7"),
        ];
        let ctx = RequestContext::new("GET", "/cam1/master.m3u8").with_headers(headers);
        assert_eq!(verifier.forwarded_for(&ctx), Some("203.0.113.7"));

        // And the end-to-end request carrying both headers still `200`s —
        // `X-Forwarded-For` is read for observability, never gates access.
        let app = app_with_output_auth(verifier);
        let resp = app
            .oneshot(from_loopback(
                axum::http::Request::builder()
                    .uri("/cam1/master.m3u8")
                    .header("X-Forwarded-User", "alice")
                    .header("X-Forwarded-For", "203.0.113.7")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
    }

    /// The `401` response from `output_auth_gate` must still carry the same
    /// CORS header as a normal response — needed for a cross-origin browser
    /// client to see the `401`/`WWW-Authenticate` at all rather than an
    /// opaque failed-CORS network error.
    #[tokio::test]
    async fn output_auth_401_response_still_carries_cors_header() {
        let app = app_with_output_auth(
            Verifier::new(Credentials::bearer("secrettoken"), OUTPUT_AUTH_REALM)
                .expect("OS random source"),
        );
        let resp = app.oneshot(get("/cam1/master.m3u8")).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "*"
        );
    }

    /// Audit run 7, W18: a real cross-origin preflight for a request that
    /// sends `Authorization` must be answered with an
    /// `Access-Control-Allow-Headers` that names it — the Fetch spec's `*`
    /// wildcard never covers `Authorization`, so the pre-fix header failed the
    /// preflight for every browser player using output auth.
    #[tokio::test]
    async fn cors_preflight_allows_authorization_explicitly() {
        let app = app_with_output_auth(
            Verifier::new(Credentials::bearer("secrettoken"), OUTPUT_AUTH_REALM)
                .expect("OS random source"),
        );
        let req = Request::builder()
            .method("OPTIONS")
            .uri("/cam1/master.m3u8")
            .header("Origin", "https://player.example")
            .header("Access-Control-Request-Method", "GET")
            .header("Access-Control-Request-Headers", "authorization")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        let headers = resp.headers();
        let allow = headers
            .get(axum::http::header::ACCESS_CONTROL_ALLOW_HEADERS)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert!(
            allow.to_ascii_lowercase().contains("authorization"),
            "the preflight must name Authorization: {allow:?}"
        );
        // `Vary: Origin` so a shared cache never reuses a CORS-wrong response.
        assert_eq!(
            headers
                .get(axum::http::header::VARY)
                .and_then(|v| v.to_str().ok()),
            Some("Origin")
        );
        // The metadata a media client needs is exposed. Header NAMES are
        // case-insensitive (RFC 9110 §5.1) and `headers` renders them
        // lowercased, so compare case-insensitively.
        let expose = headers
            .get(axum::http::header::ACCESS_CONTROL_EXPOSE_HEADERS)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        for want in ["content-length", "content-range", "etag"] {
            assert!(expose.contains(want), "must expose {want}: {expose}");
        }
        // HEAD is allowed (a client may probe a segment's size).
        let methods = headers
            .get(axum::http::header::ACCESS_CONTROL_ALLOW_METHODS)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert!(methods.contains("HEAD"), "HEAD must be allowed: {methods}");
    }

    // --- issue #663 external scheme plugin registry ---

    /// A route naming a `Custom` input's `type_tag` (`"nope"`) with nothing
    /// registered for it must fail route setup with
    /// `MultimuxError::UnknownScheme` — not panic, and not block. This
    /// resolves (or errors) before `Server` ever binds the
    /// listener or enters axum's blocking accept loop, since the route-build
    /// loop runs first and returns via `?` on the first error, so this test
    /// can simply `.await` the whole call without a timeout wrapper.
    #[tokio::test]
    async fn serve_with_registry_unregistered_custom_input_tag_errors_not_panics() {
        let cfg = crate::config::Config {
            routes: vec![crate::config::Route {
                damage_policy: Default::default(),
                name: "cam1".into(),
                input: crate::config::InputSpec::Custom {
                    type_tag: "nope".into(),
                    params: serde_json::Value::Null,
                },
                outputs: vec![crate::output::OutputKind::LlHls],
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            bind: "127.0.0.1:0".into(),
            ..crate::config::Config::default()
        };
        let err = Server::new(ServeRequest::new(cfg).with_registry(SchemeRegistry::new()))
            .serve()
            .await
            .expect_err("an unregistered custom input tag must error, not silently succeed");
        match err {
            crate::MultimuxError::UnknownScheme { kind, tag } => {
                assert_eq!(kind, "input");
                assert_eq!(tag, "nope");
            }
            other => panic!("expected MultimuxError::UnknownScheme, got {other:?}"),
        }
    }

    /// Same property for a `Custom` output.
    #[tokio::test]
    async fn serve_with_registry_unregistered_custom_output_tag_errors_not_panics() {
        let cfg = crate::config::Config {
            routes: vec![crate::config::Route {
                damage_policy: Default::default(),
                name: "cam1".into(),
                input: crate::config::InputSpec::Rtsp {
                    url: "rtsp://host/stream".into(),
                    auth: None,
                    rtsp_version: Default::default(),
                    tls: Default::default(),
                },
                outputs: vec![crate::output::OutputKind::Custom {
                    type_tag: "webrtc".into(),
                    params: serde_json::Value::Null,
                }],
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            bind: "127.0.0.1:0".into(),
            ..crate::config::Config::default()
        };
        let err = Server::new(ServeRequest::new(cfg).with_registry(SchemeRegistry::new()))
            .serve()
            .await
            .expect_err("an unregistered custom output tag must error, not silently succeed");
        match err {
            crate::MultimuxError::UnknownScheme { kind, tag } => {
                assert_eq!(kind, "output");
                assert_eq!(tag, "webrtc");
            }
            other => panic!("expected MultimuxError::UnknownScheme, got {other:?}"),
        }
    }

    /// Same property for a `Custom` output-auth scheme.
    #[tokio::test]
    async fn serve_with_registry_unregistered_custom_auth_tag_errors_not_panics() {
        let cfg = crate::config::Config {
            routes: vec![crate::config::Route {
                damage_policy: Default::default(),
                name: "cam1".into(),
                input: crate::config::InputSpec::Rtsp {
                    url: "rtsp://host/stream".into(),
                    auth: None,
                    rtsp_version: Default::default(),
                    tls: Default::default(),
                },
                outputs: vec![crate::output::OutputKind::LlHls],
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            bind: "127.0.0.1:0".into(),
            output_auth: Some(crate::config::OutputAuthSpec::Custom {
                type_tag: "hmac".into(),
                params: serde_json::Value::Null,
            }),
            ..crate::config::Config::default()
        };
        let err = Server::new(ServeRequest::new(cfg).with_registry(SchemeRegistry::new()))
            .serve()
            .await
            .expect_err("an unregistered custom auth tag must error, not silently succeed");
        match err {
            crate::MultimuxError::UnknownScheme { kind, tag } => {
                assert_eq!(kind, "auth");
                assert_eq!(tag, "hmac");
            }
            other => panic!("expected MultimuxError::UnknownScheme, got {other:?}"),
        }
    }

    /// A registered custom input factory, once looked up out of a
    /// `SchemeRegistry` and invoked with an `InputCtx` — exactly the shape
    /// `Server`'s own `InputSpec::Custom` arm builds and passes
    /// — actually drives real state: the spawned task reads `ctx.params` and
    /// writes into `ctx.store`, proving the context multimux hands the
    /// factory is wired correctly end-to-end, not just that the factory is
    /// present in the map.
    #[tokio::test]
    async fn registered_custom_input_factory_runs_against_a_real_input_ctx() {
        let mut registry = SchemeRegistry::new();
        registry.register_input(
            "silence",
            Arc::new(|ctx: crate::registry::InputCtx| {
                assert_eq!(
                    ctx.params.get("marker").and_then(|v| v.as_str()),
                    Some("ok")
                );
                ctx.store.set_health(HealthState::Live);
                Ok(tokio::spawn(async move {
                    // Hold the shutdown token alive until told to stop,
                    // mirroring a real supervised connector task.
                    ctx.cancel.cancelled().await;
                }))
            }),
        );

        let store = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        let cancel = tokio_util::sync::CancellationToken::new();
        let factory = registry.input("silence").expect("factory registered above");
        let handle = factory(crate::registry::InputCtx {
            name: "cam1".into(),
            params: serde_json::json!({"marker": "ok"}),
            store: store.clone(),
            target_duration: std::time::Duration::from_secs(4),
            part_target: Duration::from_millis(500),
            cancel,
        })
        .expect("factory must succeed");

        // HANG GUARD (issue #807): the factory closure sets `Live`
        // synchronously before ever yielding, so this normally resolves on
        // its first 1ms poll. Raised for load tolerance -- only job is to
        // fail "never becomes Live" rather than hang, not a timing claim.
        let became_live = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if store.health() == HealthState::Live {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .is_ok();
        assert!(became_live, "factory-spawned task must reach the store");

        handle.abort();
    }

    /// Issue #805 task 2's own bite: a route configured with
    /// [`crate::config::InputSpec::TsUdp`] (one of the eight
    /// `media_plane`-ported input kinds) must actually ingest through
    /// [`spawn_ingest`]'s real wiring and become resolvable through the
    /// registry — not just compile against the new signatures.
    ///
    /// MUTATION VERIFIED: reverting `spawn_ingest`'s `InputSpec::TsUdp` arm
    /// (and the other seven driver-backed arms) to the pre-#805 combined stub
    /// (`{ tokio::spawn(async move { tracing::error!(..); }) }`, matching
    /// what every one of those eight `InputSpec` variants used to do) makes
    /// this test fail: `assert!(resolved, ...)` fails because
    /// `store.resolve_program` never leaves `ProgramResolution::NotYetAnnounced`
    /// within the 5 s timeout (the stub never touches `store` at all) —
    /// exactly the dead-route regression issue #805 exists to fix. Rebuilt
    /// and re-run to confirm the failure, then reverted.
    #[tokio::test]
    async fn ts_udp_input_ingests_and_becomes_resolvable_through_the_registry() {
        let reserved = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind the route's socket");
        let addr = reserved.local_addr().expect("local addr");

        let mut cfg = crate::config::Config {
            routes: vec![crate::config::Route {
                damage_policy: Default::default(),
                name: "cam1".into(),
                input: crate::config::InputSpec::TsUdp {
                    addr: addr.to_string(),
                    multicast_group: None,
                    socket: Default::default(),
                },
                outputs: vec![crate::output::OutputKind::LlHls],
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            bind: "127.0.0.1:0".into(),
            ..crate::config::Config::default()
        };
        cfg.prebound.with_udp(addr.to_string(), reserved);
        let store = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        let cancel = tokio_util::sync::CancellationToken::new();
        let handle = spawn_ingest(
            &cfg.routes[0],
            store.clone(),
            &cfg,
            &SchemeRegistry::new(),
            cancel,
        )
        .expect("spawn_ingest must accept a TsUdp route");

        // Real muxed TS bytes (the same fixture builder `ts_udp`'s own
        // loopback test uses), sent repeatedly so the supervisor's own
        // (asynchronous) socket bind has ample time to land before the first
        // datagram that matters arrives.
        let ts_bytes =
            media_plane::ts_session::test_support::build_ts_bytes(TrackId::new(1), 0xAB, 60);
        let sender = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind sender");
        let send_task = tokio::spawn(async move {
            loop {
                for chunk in ts_bytes.chunks(mpeg_ts::TS_BYTES_PER_DATAGRAM) {
                    let _ = sender.send_to(chunk, addr).await;
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        });

        // HANG GUARD (issue #807): real loopback UDP + real TS demux, so this
        // needs actual socket/scheduling time (unlike the in-process cases
        // elsewhere in this file), but still normally resolves in low tens
        // of ms given the sender retries every 5ms. Raised for load
        // tolerance -- only job is to fail "never ingests" rather than hang.
        let resolved = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if matches!(
                    store.resolve_program(crate::route::SPTS_PROGRAM_ID),
                    crate::route::ProgramResolution::Found(_)
                ) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .is_ok();

        assert!(
            resolved,
            "a TsUdp route must actually ingest and publish its program into the registry"
        );

        send_task.abort();
        handle.abort();
    }

    /// A minimal, `sdp-types`-parseable single-media SDP (mirrors
    /// `multimux/tests/it/rtsp_ingest.rs`'s own `sdp_body`) — just enough for
    /// [`crate::config::InputSpec::Rtp`]'s `sdp` field to be genuinely valid,
    /// so that variant's dispatch reaches its real "bind the UDP socket and
    /// wait for datagrams" path rather than failing earlier on SDP parsing.
    fn minimal_rtp_sdp() -> String {
        "v=0\r\n\
         o=- 0 0 IN IP4 127.0.0.1\r\n\
         s=-\r\n\
         t=0 0\r\n\
         m=video 0 RTP/AVP 96\r\n\
         a=rtpmap:96 H264/90000\r\n\
         a=control:streamid=0\r\n"
            .to_string()
    }

    /// Compile-time exhaustiveness net (issue #805 task 3): a **separate**
    /// exhaustive match from `spawn_ingest`'s own — that one only proves
    /// *production* wiring keeps pace with a newly-added `InputSpec` variant
    /// (it would fail to compile on its own); this one proves this
    /// **regression test's enumeration** does too. `InputSpec` is
    /// `#[non_exhaustive]`, so an external crate's `match` would be forced to
    /// carry a `_ =>` arm that silently swallows a new variant — this only
    /// works as a real compile-time net because this test lives in-crate
    /// (`multimux/src/origin/mod.rs`), not in `multimux/tests/*.rs`. Every
    /// arm returns the same value; the only thing under test is the *shape*
    /// of the match itself.
    fn every_input_spec_variant_is_named_here(spec: &crate::config::InputSpec) -> bool {
        match spec {
            crate::config::InputSpec::Rtsp { .. } => true,
            crate::config::InputSpec::Rtp { .. } => true,
            crate::config::InputSpec::TsUdp { .. } => true,
            crate::config::InputSpec::TsHttp { .. } => true,
            crate::config::InputSpec::Srt { .. } => true,
            crate::config::InputSpec::HlsPull { .. } => true,
            crate::config::InputSpec::DashPull { .. } => true,
            crate::config::InputSpec::SmoothPull { .. } => true,
            crate::config::InputSpec::Rtmp { .. } => true,
            #[cfg(feature = "whip")]
            crate::config::InputSpec::Whip { .. } => true,
            crate::config::InputSpec::DashifIngest { .. } => true,
            crate::config::InputSpec::DashifInterface2 { .. } => true,
            crate::config::InputSpec::File { .. } => true,
            crate::config::InputSpec::Custom { .. } => true,
        }
    }

    /// Issue #805 task 3's own regression net: **every** non-`Custom`
    /// [`crate::config::InputSpec`] variant — not just `TsUdp` (task 2's own
    /// bite, above) — must dispatch to a route that genuinely attempts
    /// ingest, not the pre-#805 combined stub arm that logged an error and
    /// spawned a no-op future for eight of nine variants while every gate
    /// (build/clippy/doc/5674 tests) stayed green.
    ///
    /// Every variant here is pointed at a deliberately dead/unreachable
    /// endpoint (a refused TCP connect, a UDP port nothing ever sends to, an
    /// SRT caller dialing nobody, or — for `Rtmp` — a listen port this test
    /// has already bound out from under it) so no real server is needed
    /// anywhere. A genuinely-wired route's supervisor (`supervise_driver`)
    /// completes one full attempt-and-fail cycle and transitions
    /// [`RouteHandle::health`] `Connecting` -> `Reconnecting`;
    /// the old combined stub arm never touched `route_handle` at all, so a
    /// regressed variant would still read `Connecting` at the hang guard.
    ///
    /// `Custom` is deliberately excluded from the dead-endpoint loop below —
    /// it resolves through [`SchemeRegistry`], not a built-in `run_*` entry
    /// point, and is already covered by
    /// `registered_custom_input_factory_runs_against_a_real_input_ctx` and
    /// the `serve_with_registry_unregistered_custom_*_errors_not_panics`
    /// tests above — but it is still named in
    /// [`every_input_spec_variant_is_named_here`]'s match, so the compile-time
    /// net covers the whole enum, not just the nine `run_*`-backed variants.
    ///
    /// MUTATION VERIFIED: replacing `spawn_ingest`'s `InputSpec::TsUdp` arm
    /// with the pre-#805 combined stub (`InputSpec::TsUdp { .. } =>
    /// tokio::spawn(async move { tracing::error!("ingest kind not yet
    /// wired"); })`) makes this test fail on the `TsUdp` iteration
    /// specifically: the 10 s hang-guard `reached_reconnecting` poll loop
    /// times out (`is_ok()` is `false`, since the stub never calls
    /// `route_handle.set_health` at all) and the very next
    /// `assert!(reached_reconnecting, ...)` — not the later `assert_eq!`,
    /// which the panic short-circuits before ever reaching — fires with:
    /// `variant TsUdp { addr: "127.0.0.1:58600", multicast_group: None }
    /// never left HealthState::Connecting within the hang guard (still
    /// Connecting) -- looks like a stubbed dispatch arm`. Rebuilt and re-ran
    /// to confirm this exact message, then reverted (confirmed green again
    /// afterwards).
    #[tokio::test]
    async fn every_input_spec_variant_dispatches_to_real_ingest_not_a_stub() {
        // Shrunk so the UDP-bind-but-no-data-arrives path (Rtp/TsUdp) and the
        // SRT-caller-dialing-nobody path resolve in well under a second
        // instead of waiting the production 30 s/10 s defaults.
        let config = crate::config::Config {
            ingest_connect_timeout: std::time::Duration::from_millis(200),
            ingest_read_timeout: std::time::Duration::from_millis(200),
            ..crate::config::Config::default()
        };

        // A TCP port nothing listens on: every HTTP/RTSP-based puller gets a
        // connection refused practically instantly.
        let refused_addr = std::net::SocketAddr::from((
            [127, 0, 0, 1],
            test_fixtures::process::refusing_tcp_port(),
        ));

        let reserve_udp = || {
            std::net::SocketAddr::from(([127, 0, 0, 1], test_fixtures::process::free_udp_port()))
        };
        let quiet_rtp_addr = reserve_udp();
        let quiet_ts_udp_addr = reserve_udp();
        let quiet_srt_addr = reserve_udp();

        // Steal an RTMP listen port so `AsyncRtmpServer::bind` itself fails
        // on every attempt -- no client connection needed at all, since
        // `RtmpRoute`'s accept-pump task (unlike every other variant here)
        // has no timeout of its own on `server.accept().await` and would
        // otherwise hang forever waiting for a publisher that never arrives.
        let rtmp_thief =
            std::net::TcpListener::bind("127.0.0.1:0").expect("steal an rtmp listen port");
        let rtmp_addr = rtmp_thief.local_addr().expect("local addr");

        let variants: Vec<crate::config::InputSpec> = vec![
            crate::config::InputSpec::Rtsp {
                url: format!("rtsp://{refused_addr}/x"),
                auth: None,
                rtsp_version: Default::default(),
                tls: Default::default(),
            },
            crate::config::InputSpec::Rtp {
                addr: quiet_rtp_addr.to_string(),
                sdp: minimal_rtp_sdp(),
                multicast_group: None,
                socket: Default::default(),
            },
            crate::config::InputSpec::TsUdp {
                addr: quiet_ts_udp_addr.to_string(),
                multicast_group: None,
                socket: Default::default(),
            },
            crate::config::InputSpec::TsHttp {
                url: format!("http://{refused_addr}/x"),
                auth: None,
            },
            crate::config::InputSpec::Srt {
                encryption: Default::default(),
                socket: crate::config::UdpSocketSpec::default(),
                listen: None,
                remote: Some(quiet_srt_addr.to_string()),
                stream_id: None,
                latency: None,
            },
            crate::config::InputSpec::HlsPull {
                url: format!("http://{refused_addr}/x"),
                auth: None,
            },
            crate::config::InputSpec::DashPull {
                url: format!("http://{refused_addr}/x"),
                auth: None,
                allow_cross_origin: false,
            },
            crate::config::InputSpec::SmoothPull {
                url: format!("http://{refused_addr}/x"),
                auth: None,
            },
            crate::config::InputSpec::Rtmp {
                listen: rtmp_addr.to_string(),
                app: None,
                stream_key: None,
            },
        ];
        assert_eq!(
            variants.len(),
            9,
            "every non-Custom InputSpec kind must be represented exactly once"
        );

        let cancel = tokio_util::sync::CancellationToken::new();
        let registry = SchemeRegistry::new();

        for spec in variants {
            assert!(
                every_input_spec_variant_is_named_here(&spec),
                "compile-time net: every match arm returns true"
            );

            let route = crate::config::Route {
                damage_policy: Default::default(),
                name: "cam".into(),
                input: spec.clone(),
                outputs: vec![crate::output::OutputKind::LlHls],
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            };
            let store = Arc::new(RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(config.target_duration)
                    .with_part_target(config.part_target)
                    .with_window_segments(config.window_segments),
            ));

            let handle = spawn_ingest(&route, store.clone(), &config, &registry, cancel.clone())
                .unwrap_or_else(|e| panic!("spawn_ingest must accept {spec:?}, got {e}"));

            // No `.await` has happened on this task yet since `store` was
            // constructed, so the spawned supervisor task has not had a
            // chance to run a single instruction -- this is a deterministic
            // check of `RouteHandle::new`'s own initial value, not a race.
            assert_eq!(
                store.health(),
                HealthState::Connecting,
                "variant {spec:?} must start Connecting"
            );

            // HANG GUARD (issue #807): every input variant here fails fast
            // (unreachable/invalid target) so this normally resolves in low
            // tens of ms. Raised for load tolerance -- only job is to fail
            // "never reaches Reconnecting" rather than hang.
            let reached_reconnecting = tokio::time::timeout(Duration::from_secs(60), async {
                loop {
                    if store.health() == HealthState::Reconnecting {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .is_ok();
            assert!(
                reached_reconnecting,
                "variant {spec:?} never left HealthState::Connecting within the hang guard \
                 (still {:?}) -- looks like a stubbed dispatch arm",
                store.health()
            );
            assert_eq!(
                store.health(),
                HealthState::Reconnecting,
                "variant {spec:?} must be Reconnecting after its first failed attempt"
            );

            handle.abort();
        }

        drop(rtmp_thief);
    }

    /// Audit r07-C10 (#1083): `track_http` must not collect the response
    /// body. The first chunk of a streamed response reaches the client while
    /// the producer is still holding the rest back (an in-progress LL-DASH
    /// segment); the buffering middleware never returned the response at all
    /// until the stream closed, so this times out against the old code. The
    /// bytes counter still ends up exact.
    #[tokio::test]
    async fn track_http_streams_the_body_and_counts_every_byte() {
        let state = state_with_stream("c10-stream");
        let (tx, body) = channel_body();
        let body = Arc::new(std::sync::Mutex::new(Some(body)));
        let app = Router::new()
            .route(
                "/c10-stream/seg-1-1.m4s",
                axum::routing::get(move || {
                    let body = body.lock().unwrap().take().expect("one request");
                    async move { body }
                }),
            )
            .layer(middleware::from_fn_with_state(state.clone(), track_http));
        let before = bytes_served(&state, "c10-stream", "segment");

        tx.send(axum::body::Bytes::from_static(b"first"))
            .await
            .unwrap();
        let resp = tokio::time::timeout(
            Duration::from_secs(10),
            app.oneshot(get("/c10-stream/seg-1-1.m4s")),
        )
        .await
        .expect("the response must be returned while its body is still open")
        .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let mut stream = resp.into_body().into_data_stream();
        let first = tokio::time::timeout(
            Duration::from_secs(10),
            futures_util::StreamExt::next(&mut stream),
        )
        .await
        .expect("first chunk must arrive before the second is produced")
        .expect("a chunk")
        .unwrap();
        assert_eq!(&first[..], b"first");

        tx.send(axum::body::Bytes::from_static(b"-second"))
            .await
            .unwrap();
        drop(tx);
        let rest = tokio::time::timeout(Duration::from_secs(10), async {
            let mut all = Vec::new();
            while let Some(chunk) = futures_util::StreamExt::next(&mut stream).await {
                all.extend_from_slice(&chunk.unwrap());
            }
            all
        })
        .await
        .expect("body must end once the producer is done");
        assert_eq!(rest, b"-second");
        drop(stream);
        assert_eq!(
            bytes_served(&state, "c10-stream", "segment") - before,
            12,
            "5 + 7 bytes were sent"
        );
    }

    /// A fully buffered body keeps the `Content-Length` hyper used to derive
    /// from it, even though the body is now re-wrapped as a stream.
    #[tokio::test]
    async fn track_http_keeps_content_length_of_a_sized_body() {
        let state = state_with_stream("c10-sized");
        let app = Router::new()
            .route("/c10-sized/x", axum::routing::get(|| async { "hello" }))
            .layer(middleware::from_fn_with_state(state, track_http));
        let resp = app.oneshot(get("/c10-sized/x")).await.unwrap();
        assert_eq!(
            resp.headers().get(header::CONTENT_LENGTH),
            Some(&HeaderValue::from_static("5"))
        );
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&body[..], b"hello");
    }

    /// Audit r07-C4 (#1083): an egress bound to the route's first `Trunk`
    /// must follow a source reconnect to the replacement `Trunk` — cancelled
    /// on the old one (its token fires) and started again on the new one —
    /// instead of draining a dead ring forever. Against the old
    /// `await_first_trunk`-once wiring the second start never happens.
    #[tokio::test]
    async fn egress_follows_a_replaced_trunk() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        let cancel = tokio_util::sync::CancellationToken::new();
        let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
        let (stopped_tx, mut stopped_rx) = tokio::sync::mpsc::unbounded_channel();
        let follower = tokio::spawn(follow_trunk(Arc::clone(&route), cancel.clone(), {
            move |trunk, token| {
                let (started_tx, stopped_tx) = (started_tx.clone(), stopped_tx.clone());
                async move {
                    started_tx.send(trunk).unwrap();
                    token.cancelled().await;
                    stopped_tx.send(()).unwrap();
                }
            }
        }));
        let wait = |secs| Duration::from_secs(secs);

        // Nothing published yet: nothing started.
        assert!(
            tokio::time::timeout(Duration::from_millis(100), started_rx.recv())
                .await
                .is_err()
        );

        let first = route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        let bound = tokio::time::timeout(wait(10), started_rx.recv())
            .await
            .expect("egress starts once a Trunk exists")
            .unwrap();
        assert!(Arc::ptr_eq(&bound, &first));

        // The source reconnects: its session is reaped (releasing the
        // publisher slot) and a fresh Trunk is published over the program.
        route.release_program(crate::route::SPTS_PROGRAM_ID, &first);
        let second = route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        assert!(!Arc::ptr_eq(&first, &second));

        tokio::time::timeout(wait(10), stopped_rx.recv())
            .await
            .expect("the egress on the dead Trunk is cancelled")
            .unwrap();
        let rebound = tokio::time::timeout(wait(10), started_rx.recv())
            .await
            .expect("egress restarts on the replacement Trunk")
            .unwrap();
        assert!(Arc::ptr_eq(&rebound, &second));

        // Route shutdown still ends the follower, and the running egress.
        cancel.cancel();
        tokio::time::timeout(wait(10), follower)
            .await
            .expect("follower ends on cancel")
            .unwrap();
        tokio::time::timeout(wait(10), stopped_rx.recv())
            .await
            .expect("the egress is cancelled with the route")
            .unwrap();
    }

    /// An egress that ends by itself ends the follower too (a permanently
    /// failed push must not be restarted in a loop), and cancelling before
    /// any `Trunk` exists returns without starting anything.
    #[tokio::test]
    async fn follower_ends_when_the_egress_ends_or_the_route_is_cancelled() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        route.publish_new_program(crate::route::SPTS_PROGRAM_ID);
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&runs);
        tokio::time::timeout(
            Duration::from_secs(10),
            follow_trunk(
                Arc::clone(&route),
                tokio_util::sync::CancellationToken::new(),
                move |_, _| {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    async {}
                },
            ),
        )
        .await
        .expect("an egress that returns ends the follower");
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);

        let empty = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ));
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        tokio::time::timeout(
            Duration::from_secs(10),
            follow_trunk(empty, cancel, |_, _| async { panic!("must not start") }),
        )
        .await
        .expect("cancelled before any Trunk exists");
    }

    /// Audit r07-C2 (#1030): `immutable` is for URIs that can never map to
    /// other bytes — not the bare current-init name, and not an error. The
    /// expected value is the RENDERED header (the typed `headers::CacheControl`
    /// serialises the directives in its own canonical order).
    #[test]
    fn cache_control_is_immutable_only_for_names_that_cannot_change() {
        use axum::http::StatusCode as S;
        let ok = S::OK;
        let render = |path: &str, status| {
            let mut map = axum::http::HeaderMap::new();
            headers::HeaderMapExt::typed_insert(&mut map, cache_control_for(path, status));
            map.get(axum::http::header::CACHE_CONTROL)
                .unwrap()
                .to_str()
                .unwrap()
                .to_string()
        };
        for (path, status, expected) in [
            (
                "/cam1/seg-1-1790000000000-7.m4s",
                ok,
                CACHE_CONTROL_IMMUTABLE,
            ),
            (
                "/cam1/part-1-1790000000000-7.2.m4s",
                ok,
                CACHE_CONTROL_IMMUTABLE,
            ),
            (
                "/cam1/seg-1-1790000000000-7.ts",
                ok,
                CACHE_CONTROL_IMMUTABLE,
            ),
            (
                "/cam1/init-1-1790000000000-3.mp4",
                ok,
                CACHE_CONTROL_IMMUTABLE,
            ),
            ("/cam1/seg-1-7.m4s", ok, CACHE_CONTROL_SHORT),
            ("/cam1/part-1-7.2.m4s", ok, CACHE_CONTROL_SHORT),
            ("/cam1/catchup/seg-12.m4s", ok, CACHE_CONTROL_SHORT),
            ("/cam1/init-1-3.mp4", ok, CACHE_CONTROL_MANIFEST),
            ("/cam1/init-1.mp4", ok, CACHE_CONTROL_MANIFEST),
            ("/cam1/media.m3u8", ok, CACHE_CONTROL_MANIFEST),
            ("/cam1/manifest.mpd", ok, CACHE_CONTROL_MANIFEST),
            // The extension alone makes a playlist a manifest, whatever the
            // numeric shape of the stem suggests.
            (
                "/cam1/seg-1-1790000000000-7.m3u8",
                ok,
                CACHE_CONTROL_MANIFEST,
            ),
            // An empty numeric field is not an instance token.
            ("/cam1/seg---.m4s", ok, CACHE_CONTROL_MANIFEST),
            (
                "/cam1/seg-1-1790000000000-7.m4s",
                S::NOT_FOUND,
                CACHE_CONTROL_MANIFEST,
            ),
            (
                "/cam1/part-1-7.2.m4s",
                S::SERVICE_UNAVAILABLE,
                CACHE_CONTROL_MANIFEST,
            ),
            (
                "/cam1/seg-1-1790000000000-7.m4s",
                S::UNAUTHORIZED,
                CACHE_CONTROL_MANIFEST,
            ),
            ("/cam1/something-else.bin", ok, CACHE_CONTROL_MANIFEST),
        ] {
            assert_eq!(render(path, status), expected, "{path} {status}");
        }
    }

    /// A client that disconnects mid-stream: the bytes already sent are
    /// counted exactly once when the body is dropped, never lost and never
    /// counted twice.
    #[tokio::test]
    async fn dropping_the_body_mid_stream_counts_the_bytes_sent_exactly_once() {
        let state = state_with_stream("c10-drop");
        let (tx, body) = channel_body();
        let body = Arc::new(std::sync::Mutex::new(Some(body)));
        let app = Router::new()
            .route(
                "/c10-drop/seg-1-1.m4s",
                axum::routing::get(move || {
                    let body = body.lock().unwrap().take().expect("one request");
                    async move { body }
                }),
            )
            .layer(middleware::from_fn_with_state(state.clone(), track_http));
        let before = bytes_served(&state, "c10-drop", "segment");

        tx.send(axum::body::Bytes::from_static(b"seven-b"))
            .await
            .unwrap();
        let resp = app.oneshot(get("/c10-drop/seg-1-1.m4s")).await.unwrap();
        let mut stream = resp.into_body().into_data_stream();
        let first = tokio::time::timeout(
            Duration::from_secs(10),
            futures_util::StreamExt::next(&mut stream),
        )
        .await
        .expect("first chunk")
        .expect("a chunk")
        .unwrap();
        assert_eq!(first.len(), 7);
        // The producer is still open (`tx` alive): the client just leaves.
        drop(stream);
        assert_eq!(bytes_served(&state, "c10-drop", "segment") - before, 7);
        // Late data into a closed channel changes nothing.
        let _ = tx.send(axum::body::Bytes::from_static(b"late")).await;
        assert_eq!(bytes_served(&state, "c10-drop", "segment") - before, 7);
    }

    // --- #2948: per-IP pruning, route classification and health handlers ---

    #[test]
    fn per_ip_pruning_keeps_a_connected_peer_and_drops_a_finished_one() {
        use std::net::{IpAddr, Ipv4Addr};

        const MAX_PER_IP: usize = 4;
        let mut table = std::collections::HashMap::new();
        let connected = Arc::new(tokio::sync::Semaphore::new(MAX_PER_IP));
        let _held = connected
            .clone()
            .try_acquire_owned()
            .expect("a permit is free");
        table.insert(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)), connected);
        table.insert(
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 3)),
            Arc::new(tokio::sync::Semaphore::new(MAX_PER_IP)),
        );

        retain_connected_peers(&mut table, MAX_PER_IP);

        assert!(
            table.contains_key(&IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))),
            "a peer holding a permit stays"
        );
        assert!(
            !table.contains_key(&IpAddr::V4(Ipv4Addr::new(127, 0, 0, 3))),
            "a peer holding no permit is pruned"
        );
    }

    #[test]
    fn classify_path_labels_the_ops_routes_without_a_route() {
        let state = make_state();
        assert_eq!(
            classify_path(&state, "/metrics"),
            ("-".to_string(), "metrics")
        );
        assert_eq!(
            classify_path(&state, "/healthz"),
            ("-".to_string(), "health")
        );
        assert_eq!(
            classify_path(&state, "/readyz"),
            ("-".to_string(), "health")
        );
        assert_eq!(
            classify_path(&state, "/cam1/media.m3u8"),
            ("cam1".to_string(), "playlist")
        );
        assert_eq!(
            classify_path(&state, "/nowhere/media.m3u8"),
            ("unknown".to_string(), "playlist")
        );
    }

    #[tokio::test]
    async fn healthz_answers_ok() {
        assert_eq!(healthz().await, StatusCode::OK);
    }

    #[test]
    fn local_addr_accessor_round_trip() {
        let address: std::net::SocketAddr = "127.0.0.1:8080".parse().unwrap();
        assert_eq!(LocalAddr::new(address).get(), address);
    }
    /// #4953: an h2 client that advertises a zero send window gets response
    /// headers but never lets hyper poll the body. The permit must be freed
    /// once the body has made no progress for the caller's idle-write timeout,
    /// so a legitimate HTTP/1.1 request is served instead of being shed with
    /// `503`.
    #[tokio::test]
    async fn zero_window_h2_streams_release_permits_after_the_idle_write_timeout() {
        const IDLE: Duration = Duration::from_millis(150);
        const QUEUE: Duration = Duration::from_millis(750);
        const BOUND: usize = 2;
        const STREAMS: usize = 4;

        let app = {
            let state = make_state();
            if let Some((store, _)) = state.streams.get("cam1") {
                store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
                store.set_init(crate::route::SPTS_PROGRAM_ID, vec![0xAA; 4]);
                store
                    .add_segment(
                        crate::route::SPTS_PROGRAM_ID,
                        transmux::ll_hls::SegmentInfo::new(
                            vec![0x20; 8],
                            Duration::from_secs(4),
                            1,
                        )
                        .with_part_count(1),
                    )
                    .expect("add segment");
            }
            let state = Arc::try_unwrap(state)
                .unwrap_or_else(|_| panic!("unique state"))
                .with_limits(HttpLimits {
                    max_concurrent_requests: BOUND,
                    queue_timeout: QUEUE,
                    ..HttpLimits::default()
                });
            let budget = limit::BudgetLimitLayer::new(BOUND, 1, QUEUE);
            router_with_budget(Arc::new(state), budget)
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let token = tokio_util::sync::CancellationToken::new();
        let policy = ServeConfig::from_limits(HttpLimits::default().with_idle_write_timeout(IDLE));
        let server = tokio::spawn(serve_hyper_util_with_config(
            listener,
            app,
            token.clone(),
            policy,
        ));

        let mut socket = tokio::net::TcpStream::connect(addr).await.expect("connect");
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let preface = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
        let mut knobs = Vec::new();
        knobs.extend_from_slice(&4_u16.to_be_bytes());
        knobs.extend_from_slice(&0_u32.to_be_bytes());
        let mut settings = vec![0, 0, 6, 4, 0, 0, 0, 0, 0];
        settings.extend_from_slice(&knobs);
        socket.write_all(preface).await.expect("preface");
        socket.write_all(&settings).await.expect("settings");

        let literal = |name: &str, value: &str| {
            let mut out = vec![0, name.len() as u8];
            out.extend_from_slice(name.as_bytes());
            out.push(value.len() as u8);
            out.extend_from_slice(value.as_bytes());
            out
        };
        let mut initial = [0u8; 256];
        let read = tokio::time::timeout(Duration::from_secs(1), socket.read(&mut initial))
            .await
            .expect("server settings")
            .expect("read");
        assert!(read > 0, "server closed before settings");
        let ack = [0u8; 9];
        let mut ack = ack;
        ack[3] = 4;
        ack[4] = 1;
        socket.write_all(&ack).await.expect("settings ack");

        let mut headers = literal(":method", "GET");
        headers.extend_from_slice(&literal(":scheme", "http"));
        headers.extend_from_slice(&literal(":path", "/cam1/media.m3u8"));
        headers.extend_from_slice(&literal(":authority", "127.0.0.1"));
        for stream in 0..STREAMS {
            let mut frame = vec![0, 0, headers.len() as u8, 1, 5];
            frame.extend_from_slice(&((stream * 2 + 1) as u32).to_be_bytes());
            frame.extend_from_slice(&headers);
            socket.write_all(&frame).await.expect("headers frame");
        }

        // The server's SETTINGS was acknowledged once above; a second ACK
        // would be a PROTOCOL_ERROR that closes the connection.
        let mut pending = Vec::new();
        let mut buf = [0u8; 1024];

        let mut seen = 0usize;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while seen < STREAMS && tokio::time::Instant::now() < deadline {
            if pending.len() < 9 {
                let read = tokio::time::timeout(Duration::from_millis(300), socket.read(&mut buf))
                    .await
                    .unwrap_or(Ok(0))
                    .expect("read");
                if read == 0 {
                    break;
                }
                pending.extend_from_slice(&buf[..read]);
                continue;
            }
            let len = usize::from(pending[0]) << 16
                | usize::from(pending[1]) << 8
                | usize::from(pending[2]);
            if pending.len() < 9 + len {
                let read = tokio::time::timeout(Duration::from_millis(300), socket.read(&mut buf))
                    .await
                    .unwrap_or(Ok(0))
                    .expect("read");
                if read == 0 {
                    break;
                }
                pending.extend_from_slice(&buf[..read]);
                continue;
            }
            let frame: Vec<u8> = pending.drain(..9 + len).collect();
            if frame[3] == 1 {
                seen += 1;
            }
            if frame[3] == 6 && frame[4] & 1 == 0 {
                let mut ack = vec![0, 0, 0, 6, 1];
                ack.extend_from_slice(&frame[9..]);
                socket.write_all(&ack).await.expect("ping ack");
            }
        }
        assert!(
            seen >= BOUND,
            "at least the ordinary bound of streams must be held, saw {seen}"
        );

        tokio::time::sleep(IDLE + Duration::from_millis(50)).await;
        let mut legitimate = tokio::net::TcpStream::connect(addr)
            .await
            .expect("legitimate connect");
        legitimate
            .write_all(b"GET /cam1/media.m3u8 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .expect("legitimate request");
        let mut answer = Vec::new();
        let status = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let count = legitimate.read_buf(&mut answer).await.expect("read answer");
                if count == 0 || answer.windows(4).any(|w| w == b"\r\n\r\n") {
                    return answer.clone();
                }
            }
        })
        .await
        .expect("the legitimate request must not wait for the queue timeout");
        assert!(
            status.starts_with(b"HTTP/1.1 200"),
            "legitimate request was shed: {}",
            String::from_utf8_lossy(&status)
                .lines()
                .next()
                .unwrap_or("")
        );

        // Releasing the permit alone is not enough: the stalled h2 streams
        // must actually end, or their pinned bodies stay in memory.
        let mut ended = false;
        let mut tail = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !ended && tokio::time::Instant::now() < deadline {
            let read = tokio::time::timeout(Duration::from_millis(300), socket.read(&mut buf))
                .await
                .unwrap_or(Ok(0))
                .expect("read");
            if read == 0 {
                ended = true;
                break;
            }
            tail.extend_from_slice(&buf[..read]);
            while tail.len() >= 9 {
                let len =
                    usize::from(tail[0]) << 16 | usize::from(tail[1]) << 8 | usize::from(tail[2]);
                if tail.len() < 9 + len {
                    break;
                }
                let frame: Vec<u8> = tail.drain(..9 + len).collect();
                if frame[3] == 3 || frame[3] == 7 {
                    ended = true;
                }
            }
        }
        assert!(
            ended,
            "the stalled h2 streams were not reset or closed after the deadline"
        );

        token.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }

    /// #4954: a peer that connects and sends no bytes must not hold a
    /// connection slot. After the caller's first-byte deadline the socket is
    /// closed and the per-IP permit is free for the next connection.
    #[tokio::test]
    async fn a_zero_byte_connection_is_closed_and_its_slot_released() {
        use std::sync::atomic::Ordering;
        const HEADER_READ: Duration = Duration::from_millis(80);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let token = tokio_util::sync::CancellationToken::new();
        let live = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut opts = ServeOptions::new(HEADER_READ, Duration::from_secs(1));
        opts.max_connections = 2;
        opts.max_per_ip = 1;
        opts.live_tasks = Some(Arc::clone(&live));
        let server = tokio::spawn(serve_hyper_util_with(
            listener,
            make_state_app(),
            token.clone(),
            opts,
            default_accept_source(),
        ));

        let mut idle = tokio::net::TcpStream::connect(addr).await.expect("connect");
        tokio::time::sleep(HEADER_READ + Duration::from_millis(150)).await;
        let mut eof = [0u8; 1];
        assert_eq!(
            tokio::time::timeout(Duration::from_millis(200), idle.read(&mut eof))
                .await
                .expect("idle socket must be closed")
                .expect("read"),
            0,
            "the idle socket stayed open past the first-byte deadline"
        );

        let mut legitimate = tokio::net::TcpStream::connect(addr)
            .await
            .expect("the per-IP slot must be free");
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        legitimate
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .expect("request");
        let mut answer = Vec::new();
        let status = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let count = legitimate.read_buf(&mut answer).await.expect("read answer");
                if count == 0 || answer.windows(4).any(|w| w == b"\r\n\r\n") {
                    return answer.clone();
                }
            }
        })
        .await
        .expect("the next connection must be served");
        assert!(
            status.starts_with(b"HTTP/1.1 200"),
            "the next connection was refused: {}",
            String::from_utf8_lossy(&status)
                .lines()
                .next()
                .unwrap_or("")
        );
        assert!(
            live.load(Ordering::Relaxed) <= 1,
            "the idle connection's task is still live"
        );

        token.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }

    fn make_state_app() -> axum::Router {
        router(make_state())
    }
    /// #4954: a client that sends a prefix of the h2 preface and then goes
    /// silent must not hold a connection slot while hyper-util waits for the
    /// rest of the sniff.
    #[tokio::test]
    async fn a_partial_h2_preface_is_closed_at_the_sniff_deadline() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const HEADER_READ: Duration = Duration::from_millis(80);
        const PARTIAL_LEN: usize = 20;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let token = tokio_util::sync::CancellationToken::new();
        let live = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut opts = ServeOptions::new(HEADER_READ, Duration::from_secs(1));
        opts.live_tasks = Some(Arc::clone(&live));
        let server = tokio::spawn(serve_hyper_util_with(
            listener,
            make_state_app(),
            token.clone(),
            opts,
            default_accept_source(),
        ));

        for prefix in [&H2_PREFACE[..1], &H2_PREFACE[..PARTIAL_LEN]] {
            let mut socket = tokio::net::TcpStream::connect(addr).await.expect("connect");
            socket.write_all(prefix).await.expect("partial preface");
            tokio::time::sleep(HEADER_READ + Duration::from_millis(150)).await;
            let mut eof = [0u8; 1];
            let read = tokio::time::timeout(Duration::from_millis(300), socket.read(&mut eof))
                .await
                .expect("the partial-preface socket must be closed");
            let closed = match read {
                Ok(0) => true,
                Ok(_) => false,
                Err(e) => e.kind() == std::io::ErrorKind::ConnectionReset,
            };
            assert!(
                closed,
                "a {}-byte h2 prefix stayed open past the sniff deadline",
                prefix.len()
            );
        }
        let mut legitimate = tokio::net::TcpStream::connect(addr).await.expect("connect");
        legitimate
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .expect("request");
        let mut answer = Vec::new();
        let status = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let count = legitimate.read_buf(&mut answer).await.expect("read answer");
                if count == 0 || answer.windows(4).any(|w| w == b"\r\n\r\n") {
                    return answer;
                }
            }
        })
        .await
        .expect("the connection slots must be free");
        assert!(
            status.starts_with(b"HTTP/1.1 200"),
            "the next connection was refused: {}",
            String::from_utf8_lossy(&status)
                .lines()
                .next()
                .unwrap_or("")
        );

        token.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }
    /// #4954: the sniff loop must re-arm between peeks. A partial preface
    /// leaves the socket readable forever, so a tight peek/readable loop
    /// would spin; this counts peeks over the deadline and bounds them.
    #[tokio::test]
    async fn a_partial_preface_costs_bounded_sniff_wakeups() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const HEADER_READ: Duration = Duration::from_millis(120);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let token = tokio_util::sync::CancellationToken::new();
        let peeks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut opts = ServeOptions::new(HEADER_READ, Duration::from_secs(1));
        opts.sniff_peeks = Some(Arc::clone(&peeks));
        let server = tokio::spawn(serve_hyper_util_with(
            listener,
            make_state_app(),
            token.clone(),
            opts,
            default_accept_source(),
        ));

        let mut socket = tokio::net::TcpStream::connect(addr).await.expect("connect");
        socket.write_all(b"P").await.expect("one preface byte");
        tokio::time::sleep(HEADER_READ + Duration::from_millis(200)).await;
        let count = peeks.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            count <= 16,
            "one partial-preface socket made {count} peeks; the sniff loop is spinning"
        );
        let mut eof = [0u8; 1];
        let closed = match tokio::time::timeout(Duration::from_millis(300), socket.read(&mut eof))
            .await
            .expect("the partial-preface socket must be closed")
        {
            Ok(0) => true,
            Ok(_) => false,
            Err(e) => e.kind() == std::io::ErrorKind::ConnectionReset,
        };
        assert!(closed, "the partial-preface socket stayed open");

        token.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }

    /// #4954: an h2 connection that keeps answering PINGs but opens no
    /// stream is closed at the caller's h2 idle deadline, releasing its
    /// connection slot.
    #[tokio::test]
    async fn an_idle_h2_connection_is_closed_even_when_pings_are_answered() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const IDLE: Duration = Duration::from_millis(120);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let token = tokio_util::sync::CancellationToken::new();
        let mut opts = ServeOptions::new(Duration::from_secs(1), Duration::from_secs(1));
        opts.h2_idle = IDLE;
        let server = tokio::spawn(serve_hyper_util_with(
            listener,
            make_state_app(),
            token.clone(),
            opts,
            default_accept_source(),
        ));

        let mut socket = tokio::net::TcpStream::connect(addr).await.expect("connect");
        socket.write_all(&H2_PREFACE).await.expect("preface");
        let mut settings = vec![0, 0, 0, 4, 0, 0, 0, 0, 0];
        socket.write_all(&settings).await.expect("settings");

        let mut buffer = [0u8; 1024];
        let mut pending = Vec::new();
        let mut closed = false;
        let mut goaway = false;
        let started = tokio::time::Instant::now();
        let deadline = started + Duration::from_secs(3);
        while !closed && tokio::time::Instant::now() < deadline {
            let read =
                match tokio::time::timeout(Duration::from_millis(300), socket.read(&mut buffer))
                    .await
                {
                    Ok(read) => read.expect("read"),
                    Err(_) => break,
                };
            if read == 0 {
                closed = true;
                break;
            }
            pending.extend_from_slice(&buffer[..read]);
            while pending.len() >= 9 {
                let len = usize::from(pending[0]) << 16
                    | usize::from(pending[1]) << 8
                    | usize::from(pending[2]);
                if pending.len() < 9 + len {
                    break;
                }
                let frame: Vec<u8> = pending.drain(..9 + len).collect();
                if frame[3] == 4 && frame[4] & 1 == 0 {
                    settings[4] = 1;
                    socket.write_all(&settings).await.expect("settings ack");
                }
                if frame[3] == 6 && frame[4] & 1 == 0 {
                    let mut ack = vec![0, 0, 0, 6, 1];
                    ack.extend_from_slice(&frame[9..]);
                    socket.write_all(&ack).await.expect("ping ack");
                }
                if frame[3] == 7 {
                    goaway = true;
                    closed = true;
                }
            }
        }
        let waited = started.elapsed();
        assert!(
            closed || goaway,
            "an h2 connection with no streams stayed open"
        );
        assert!(
            goaway,
            "the idle deadline must close the connection with GOAWAY"
        );
        assert!(
            waited < IDLE + Duration::from_millis(400),
            "idless h2 connection was closed after {waited:?}, not at the idle deadline"
        );

        token.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }
    /// #4953 (owner decision): the per-IP share is opt-in. With the config
    /// field absent one peer may hold the whole pool; when it is set, the same
    /// peer is shed past its share while the pool still has room.
    #[tokio::test]
    async fn the_per_ip_share_applies_only_when_configured() {
        const POOL: usize = 3;
        const SHARE: usize = 2;
        let request =
            || {
                let mut req = axum::http::Request::builder()
                    .uri("/cam1/media.m3u8")
                    .body(axum::body::Body::empty())
                    .unwrap();
                req.extensions_mut().insert(axum::extract::ConnectInfo(
                    std::net::SocketAddr::from(([10, 0, 0, 1], 1234)),
                ));
                req
            };
        for share in [None, Some(SHARE)] {
            let mut config = crate::config::Config {
                max_concurrent_requests: POOL,
                concurrency_queue: Duration::from_millis(50),
                ..crate::config::Config::default()
            };
            config.max_concurrent_requests_per_ip = share;
            let layer = budget_layer_for(HttpLimits::from(&config));
            let inner = tower::service_fn(|_req: axum::http::Request<axum::body::Body>| {
                std::future::ready(Ok::<_, std::convert::Infallible>(
                    axum::http::Response::new(axum::body::Body::empty()),
                ))
            });
            let mut svc = tower::Layer::layer(&layer, inner);
            let mut held = Vec::new();
            let mut statuses = Vec::new();
            for _ in 0..POOL {
                let resp = tower::Service::call(&mut svc, request())
                    .await
                    .expect("infallible");
                statuses.push(resp.status());
                held.push(resp);
            }
            let served = statuses.iter().filter(|s| **s == StatusCode::OK).count();
            match share {
                None => assert_eq!(
                    served, POOL,
                    "no share configured: one peer uses the whole pool"
                ),
                Some(share) => assert_eq!(served, share, "a configured share is enforced"),
            }
        }
    }

    /// Reads h2 frames from `socket`, answering PINGs, until a GOAWAY or EOF
    /// arrives or `within` passes; returns how long that took, or `None`.
    async fn await_h2_close(
        socket: &mut tokio::net::TcpStream,
        within: Duration,
    ) -> Option<Duration> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let started = tokio::time::Instant::now();
        let deadline = started + within;
        let mut pending = Vec::new();
        let mut buffer = [0u8; 1024];
        while tokio::time::Instant::now() < deadline {
            let read = match tokio::time::timeout_at(deadline, socket.read(&mut buffer)).await {
                Err(_) => return None,
                Ok(Ok(0)) | Ok(Err(_)) => return Some(started.elapsed()),
                Ok(Ok(read)) => read,
            };
            pending.extend_from_slice(&buffer[..read]);
            while pending.len() >= 9 {
                let len = usize::from(pending[0]) << 16
                    | usize::from(pending[1]) << 8
                    | usize::from(pending[2]);
                if pending.len() < 9 + len {
                    break;
                }
                let frame: Vec<u8> = pending.drain(..9 + len).collect();
                if frame[3] == 7 {
                    return Some(started.elapsed());
                }
                if frame[3] == 6 && frame[4] & 1 == 0 {
                    let mut ack = vec![0, 0, 0, 6, 1];
                    ack.extend_from_slice(&frame[9..]);
                    let _ = socket.write_all(&ack).await;
                }
            }
        }
        None
    }

    /// Opens an h2 connection: preface, empty SETTINGS, then one ACK of the
    /// server's SETTINGS.
    async fn open_h2(addr: std::net::SocketAddr) -> tokio::net::TcpStream {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut socket = tokio::net::TcpStream::connect(addr).await.expect("connect");
        socket.write_all(&H2_PREFACE).await.expect("preface");
        socket
            .write_all(&[0u8, 0, 0, 4, 0, 0, 0, 0, 0])
            .await
            .expect("settings");
        let mut buffer = [0u8; 256];
        let read = tokio::time::timeout(Duration::from_secs(2), socket.read(&mut buffer))
            .await
            .expect("server settings")
            .expect("read");
        assert!(read > 0, "server closed before settings");
        socket
            .write_all(&[0, 0, 0, 4, 1, 0, 0, 0, 0])
            .await
            .expect("settings ack");
        socket
    }

    /// #4953/#4954: the plain and admin-configured server entries must apply
    /// the SAME user config. Both servers are started from one `Config`
    /// through the real `ServeRequest` path; an idle h2 connection must be
    /// closed at the configured `h2_idle_timeout`, not at a default.
    #[tokio::test]
    async fn plain_and_admin_entry_points_apply_the_same_connection_policy() {
        const H2_IDLE: Duration = Duration::from_millis(300);
        const SLACK: Duration = Duration::from_secs(2);

        for admin in [false, true] {
            let name = if admin { "admin" } else { "plain" };
            let media = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind media");
            let media_addr = media.local_addr().expect("media addr");
            let udp = tokio::net::UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("bind the route's socket");
            let udp_addr = udp.local_addr().expect("udp addr");
            let mut config = crate::config::Config {
                routes: vec![crate::config::Route {
                    damage_policy: Default::default(),
                    name: "cam1".into(),
                    input: crate::config::InputSpec::TsUdp {
                        addr: udp_addr.to_string(),
                        multicast_group: None,
                        socket: Default::default(),
                    },
                    outputs: vec![crate::output::OutputKind::LlHls],
                    dvr: DvrConfig::default(),
                    ts_hls_cut: Default::default(),
                    ts_hls_idr_fallback: Default::default(),
                    declared_bandwidth_bps: None,
                    audio_renditions: Vec::new(),
                    audio_rendition_sources: Vec::new(),
                    closed_caption_overrides: Vec::new(),
                    audio_profiles: Vec::new(),
                    subtitles: true,
                }],
                bind: media_addr.to_string(),
                ..crate::config::Config::default()
            };
            config.h2_idle_timeout = H2_IDLE;
            config.prebound.with_udp(udp_addr.to_string(), udp);
            let request = if admin {
                let admin_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind admin");
                config.admin = Some(crate::config::AdminSpec {
                    bind: admin_listener.local_addr().expect("admin addr").to_string(),
                    auth: crate::config::OutputAuthSpec::Basic {
                        username: "admin".to_string(),
                        password: "secret-admin-password".to_string(),
                    },
                    allowed_roots: Vec::new(),
                });
                crate::ServeRequest::new(config).with_prebound_listeners(media, admin_listener)
            } else {
                crate::ServeRequest::new(config).with_prebound_media(media)
            };
            let server = tokio::spawn(crate::Server::new(request).serve());

            let started = tokio::time::Instant::now();
            let mut h2 = open_h2(media_addr).await;
            let closed = await_h2_close(&mut h2, H2_IDLE + SLACK).await;
            let waited = started.elapsed();
            server.abort();
            let _ = server.await;
            assert!(
                closed.is_some(),
                "{name}: idle h2 connection outlived the configured h2_idle_timeout"
            );
            assert!(
                waited >= H2_IDLE,
                "{name}: idle h2 connection closed after {waited:?}, before the configured idle"
            );
        }
    }

    /// #4954: a stream the client resets while its request is still pending
    /// (no response yet) must stop counting as open, so the connection is
    /// then closed at the h2 idle deadline.
    #[tokio::test]
    async fn a_stream_reset_before_its_response_lets_the_idle_close_fire() {
        use tokio::io::AsyncWriteExt;
        const IDLE: Duration = Duration::from_millis(200);
        const CANCEL: u32 = 8;
        let app = axum::Router::new().route(
            "/hang",
            axum::routing::get(std::future::pending::<&'static str>),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let token = tokio_util::sync::CancellationToken::new();
        let mut opts = ServeOptions::new(Duration::from_secs(1), Duration::from_secs(1));
        opts.h2_idle = IDLE;
        let server = tokio::spawn(serve_hyper_util_with(
            listener,
            app,
            token.clone(),
            opts,
            default_accept_source(),
        ));

        let mut socket = open_h2(addr).await;
        let literal = |name: &str, value: &str| {
            let mut out = vec![0, name.len() as u8];
            out.extend_from_slice(name.as_bytes());
            out.push(value.len() as u8);
            out.extend_from_slice(value.as_bytes());
            out
        };
        let mut headers = literal(":method", "GET");
        headers.extend_from_slice(&literal(":scheme", "http"));
        headers.extend_from_slice(&literal(":path", "/hang"));
        headers.extend_from_slice(&literal(":authority", "127.0.0.1"));
        let mut frame = vec![0, 0, headers.len() as u8, 1, 5, 0, 0, 0, 1];
        frame.extend_from_slice(&headers);
        socket.write_all(&frame).await.expect("headers");
        tokio::time::sleep(IDLE / 2).await;
        let mut reset = vec![0, 0, 4, 3, 0, 0, 0, 0, 1];
        reset.extend_from_slice(&CANCEL.to_be_bytes());
        socket.write_all(&reset).await.expect("rst_stream");

        let closed = await_h2_close(&mut socket, IDLE * 2 + Duration::from_secs(1)).await;
        assert!(
            closed.is_some(),
            "a reset pending stream kept the h2 connection open past the idle deadline"
        );
        token.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }

    /// #4954: shutdown must force-close connections still open at the drain
    /// deadline, on both the plain and the admin-configured server policy.
    #[tokio::test]
    async fn shutdown_force_closes_connections_at_the_drain_deadline() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const DRAIN: Duration = Duration::from_millis(200);
        const TICK: Duration = Duration::from_millis(20);
        const SLACK: Duration = Duration::from_secs(2);

        let mut config = crate::config::Config::default();
        config.admin = Some(crate::config::AdminSpec {
            bind: "127.0.0.1:0".to_string(),
            auth: crate::config::OutputAuthSpec::Basic {
                username: "admin".to_string(),
                password: "secret-admin-password".to_string(),
            },
            allowed_roots: Vec::new(),
        });
        let policies = [
            ("plain", ServeConfig::from_limits(HttpLimits::from(&config))),
            (
                "admin",
                crate::origin::admin::serve_config_from_admin(&config),
            ),
        ];
        for (name, policy) in policies {
            let app = axum::Router::new().route(
                "/trickle",
                axum::routing::get(|| async {
                    let ticks = futures_util::stream::unfold((), |()| async {
                        tokio::time::sleep(TICK).await;
                        Some((
                            Ok::<_, std::convert::Infallible>(axum::body::Bytes::from_static(b"x")),
                            (),
                        ))
                    });
                    axum::body::Body::from_stream(ticks)
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind loopback");
            let addr = listener.local_addr().expect("addr");
            let token = tokio_util::sync::CancellationToken::new();
            let server = tokio::spawn(serve_hyper_util_with_config(
                listener,
                app,
                token.clone(),
                policy.with_drain(DRAIN),
            ));

            let mut client = tokio::net::TcpStream::connect(addr).await.expect("connect");
            client
                .write_all(b"GET /trickle HTTP/1.1\r\nHost: x\r\n\r\n")
                .await
                .expect("request");
            let mut head = [0u8; 256];
            let read = tokio::time::timeout(Duration::from_secs(2), client.read(&mut head))
                .await
                .expect("response starts")
                .expect("read");
            assert!(
                head[..read].starts_with(b"HTTP/1.1 200"),
                "{name}: trickle not served"
            );

            let cancelled = tokio::time::Instant::now();
            token.cancel();
            let finished = tokio::time::timeout(DRAIN + SLACK, server).await;
            assert!(
                finished.is_ok(),
                "{name}: shutdown waited past the drain deadline for a trickling download"
            );
            assert!(
                cancelled.elapsed() >= DRAIN,
                "{name}: the download was cut before the drain deadline"
            );
        }
    }
}
