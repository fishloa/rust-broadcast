use super::*;

/// Test 1: adding a route at runtime serves media, without restarting.
#[tokio::test]
async fn add_route_at_runtime_serves_media_without_restart() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    // `Config::validate` rejects an empty `routes` list, so start with one
    // real (but otherwise irrelevant) seed route already configured, then
    // add a brand-new second one at runtime -- exactly the real "add a
    // 41st camera without disturbing the other 40" scenario.
    let config = admin_config(
        media_addr,
        admin_addr,
        vec![unreachable_rtsp_route("seed", "seed")],
    );
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;

    let client = crate::support::http::client();
    let resp = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/routes",
        Some(ADMIN_TOKEN),
        Some(route_json(&instant_route("newcam"))),
    )
    .await;
    assert_eq!(resp.status(), reqwest::StatusCode::CREATED);

    // Never in `config.routes` at startup -- if this serves real media, the
    // admin API genuinely added it at runtime, no restart involved.
    let playlist = wait_until_live(&client, media_addr, "newcam").await;
    assert!(playlist.contains("#EXTINF:"));

    server.abort();
}
/// Test 2 (the one that matters most): deleting a route stops it, and every
/// OTHER route keeps serving completely uninterrupted.
#[tokio::test]
async fn delete_drains_route_without_disturbing_others() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config = admin_config(
        media_addr,
        admin_addr,
        vec![instant_route("cam1"), instant_route("cam2")],
    );
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;

    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "cam1").await;
    wait_until_live(&client, media_addr, "cam2").await;

    let cam2_before = admin_get(&client, admin_addr, "/admin/routes/cam2")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("cam2 status");

    let del = admin_json(
        &client,
        admin_addr,
        reqwest::Method::DELETE,
        "/admin/routes/cam1",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(del.status(), reqwest::StatusCode::NO_CONTENT);

    // cam1 stops serving immediately -- a new request 404s.
    let cam1_resp = client
        .get(media_playlist_url(media_addr, "cam1"))
        .send()
        .await
        .expect("GET cam1 after delete");
    assert_eq!(cam1_resp.status(), reqwest::StatusCode::NOT_FOUND);

    // cam2 is COMPLETELY unaffected: still serving, and its RouteHandle was
    // never touched (identical created_at -- proof it's the same instance,
    // not a coincidentally-successful restart).
    let cam2_playlist = client
        .get(media_playlist_url(media_addr, "cam2"))
        .send()
        .await
        .expect("GET cam2 after cam1 delete");
    assert_eq!(cam2_playlist.status(), reqwest::StatusCode::OK);
    assert!(cam2_playlist.text().await.unwrap().contains("#EXTINF:"));

    let cam2_after = admin_get(&client, admin_addr, "/admin/routes/cam2")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("cam2 status after");
    assert_eq!(
        created_at_nanos(&cam2_before),
        created_at_nanos(&cam2_after),
        "cam2's RouteHandle must be the exact same instance -- deleting cam1 must not touch it"
    );

    server.abort();
}
/// Audit r07-O5 (#1083): a deleted route must not stay `multimux_route_up 1`
/// (its supervisor was stopped without ever reporting a final state, so the
/// gauge kept its last value forever). Unique route names: the gauge is
/// process-wide and other tests in this binary use `cam1`/`cam2`.
#[tokio::test]
async fn deleted_route_is_no_longer_reported_up() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config = admin_config(
        media_addr,
        admin_addr,
        vec![hold_route("o5-gone"), hold_route("o5-stays")],
    );
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;

    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "o5-gone").await;
    wait_until_live(&client, media_addr, "o5-stays").await;
    assert_eq!(route_up(&client, media_addr, "o5-gone").await, Some(1.0));

    let del = admin_json(
        &client,
        admin_addr,
        reqwest::Method::DELETE,
        "/admin/routes/o5-gone",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(del.status(), reqwest::StatusCode::NO_CONTENT);

    assert_eq!(
        route_up(&client, media_addr, "o5-gone").await,
        Some(0.0),
        "a deleted route must not be reported up"
    );
    assert_eq!(
        route_up(&client, media_addr, "o5-stays").await,
        Some(1.0),
        "other routes are untouched"
    );

    server.abort();
}
/// Test 3: `POST` a duplicate name -> `409`, original route untouched and
/// still live.
#[tokio::test]
async fn post_duplicate_name_is_conflict_and_original_stays_live() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config = admin_config(media_addr, admin_addr, vec![instant_route("cam1")]);
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;

    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "cam1").await;
    let before = admin_get(&client, admin_addr, "/admin/routes/cam1")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("cam1 status");

    let dup = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/routes",
        Some(ADMIN_TOKEN),
        Some(route_json(&unreachable_rtsp_route("cam1", "dup"))),
    )
    .await;
    assert_eq!(dup.status(), reqwest::StatusCode::CONFLICT);

    let after = admin_get(&client, admin_addr, "/admin/routes/cam1")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("cam1 status after conflict");
    assert_eq!(
        created_at_nanos(&before),
        created_at_nanos(&after),
        "the original cam1 route must be completely untouched by the rejected duplicate POST"
    );

    let still_live = client
        .get(media_playlist_url(media_addr, "cam1"))
        .send()
        .await
        .expect("GET cam1 after conflict");
    assert_eq!(still_live.status(), reqwest::StatusCode::OK);

    server.abort();
}
/// Test 4: `DELETE` an unknown route -> `404`.
#[tokio::test]
async fn delete_unknown_route_is_not_found() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config = admin_config(media_addr, admin_addr, vec![instant_route("cam1")]);
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;

    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "cam1").await;

    let resp = admin_json(
        &client,
        admin_addr,
        reqwest::Method::DELETE,
        "/admin/routes/nope",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(resp.status(), reqwest::StatusCode::NOT_FOUND);

    server.abort();
}
/// #5243: a key no route has is a `400` that names it, says where it stands
/// and never prints its value; the route is not added.
#[tokio::test]
async fn an_unknown_key_in_a_route_body_is_bad_request_naming_it() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config = admin_config(media_addr, admin_addr, vec![instant_route("cam1")]);
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;
    let client = crate::support::http::client();

    for (input, outputs, start) in [
        (
            serde_json::json!({ "type": "srt", "listen": "127.0.0.1:0", "passphrase": "S3CRET" }),
            serde_json::json!(["llhls"]),
            "unknown key `input.passphrase`: multimux has no SRT encryption",
        ),
        (
            serde_json::json!({ "type": "srt", "listen": "127.0.0.1:0" }),
            serde_json::json!([{ "srt_push": { "url": "srt://h:1", "passphrase": "S3CRET" } }]),
            "unknown key `outputs[0].srt_push.passphrase`: multimux has no SRT encryption",
        ),
        (
            serde_json::json!({ "type": "rtmp", "listen": "127.0.0.1:0", "stream_key": ["S3CRET"] }),
            serde_json::json!(["llhls"]),
            "`input.stream_key` must be a string",
        ),
    ] {
        let response = admin_json(
            &client,
            admin_addr,
            reqwest::Method::POST,
            "/admin/routes",
            Some(ADMIN_TOKEN),
            Some(serde_json::json!({ "name": "srt", "input": input, "outputs": outputs })),
        )
        .await;
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
        let body: serde_json::Value = response.json().await.expect("an error body");
        let error = body["error"].as_str().expect("an error text");
        assert!(error.starts_with(start), "{error}");
        assert!(!error.contains("S3CRET"), "{error}");
    }
    let missing = admin_get(&client, admin_addr, "/admin/routes/srt").await;
    assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);

    server.abort();
}
/// Test 5: malformed route JSON -> `400`, origin state (the route list)
/// unchanged.
#[tokio::test]
async fn malformed_route_body_is_bad_request_and_state_unchanged() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config = admin_config(media_addr, admin_addr, vec![instant_route("cam1")]);
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;

    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "cam1").await;

    let before = admin_get(&client, admin_addr, "/admin/routes")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("route list before");

    // Structurally invalid against `Route`'s schema (missing `input`
    // entirely, and `name` is a number, not a string) -- axum's `Json`
    // extractor rejects this before the handler ever runs.
    let malformed = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/routes",
        Some(ADMIN_TOKEN),
        Some(serde_json::json!({ "name": 12345 })),
    )
    .await;
    assert_eq!(malformed.status(), reqwest::StatusCode::BAD_REQUEST);

    // Also exercise the semantic-validation 400 (structurally valid JSON,
    // but an empty `outputs` list): `validate_standalone` rejects it too.
    let semantically_invalid = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/routes",
        Some(ADMIN_TOKEN),
        Some(serde_json::json!({
            "name": "bad",
            "input": { "type": "rtsp", "url": "rtsp://127.0.0.1:1/x" },
            "outputs": []
        })),
    )
    .await;
    assert_eq!(
        semantically_invalid.status(),
        reqwest::StatusCode::BAD_REQUEST
    );

    // #3950: a DVR route one byte over `MAX_DVR_ROUTE_NAME_LEN` (249) is
    // refused at runtime as at startup: its program archives
    // (`<route>@<program_number>`) would not fit one path component.
    let dvr_name_too_long = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/routes",
        Some(ADMIN_TOKEN),
        Some(serde_json::json!({
            "name": "a".repeat(250),
            "input": { "type": "rtsp", "url": "rtsp://127.0.0.1:1/x" },
            "outputs": ["llhls"],
            "dvr": { "enabled": true, "archive_root": "/nonexistent-archive", "retention_periods": 2 }
        })),
    )
    .await;
    assert_eq!(dvr_name_too_long.status(), reqwest::StatusCode::BAD_REQUEST);

    let after = admin_get(&client, admin_addr, "/admin/routes")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("route list after");
    assert_eq!(
        before, after,
        "route list must be byte-for-byte identical after three rejected POSTs"
    );

    server.abort();
}
/// Test 7: the admin API is unreachable on the media listener port.
#[tokio::test]
async fn admin_api_unreachable_on_media_port() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config = admin_config(media_addr, admin_addr, vec![instant_route("cam1")]);
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;

    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "cam1").await;

    // Same path, same (correct) bearer token, but sent to the MEDIA port
    // instead of the admin port.
    let resp = client
        .get(format!("http://{media_addr}/admin/routes"))
        .bearer_auth(ADMIN_TOKEN)
        .send()
        .await
        .expect("GET /admin/routes on the media port");
    assert_eq!(
        resp.status(),
        reqwest::StatusCode::NOT_FOUND,
        "the media listener must have no notion of /admin/* routes at all"
    );

    // Confirm the *real* admin API, on its own port, does resolve the same
    // path -- proving the 404 above is "wrong port", not "broken route".
    let real = admin_get(&client, admin_addr, "/admin/routes").await;
    assert_eq!(real.status(), reqwest::StatusCode::OK);

    server.abort();
}
/// A case-only variant of a live route's name collides: both would share one
/// archive directory on a case-insensitive filesystem.
#[tokio::test]
async fn adding_a_case_variant_route_name_is_conflict() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config = admin_config(media_addr, admin_addr, vec![instant_route("cam")]);
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;
    let client = crate::support::http::client();
    let resp = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/routes",
        Some(ADMIN_TOKEN),
        Some(route_json(&instant_route("Cam"))),
    )
    .await;
    assert_eq!(resp.status(), reqwest::StatusCode::CONFLICT);
    assert_eq!(
        admin_get(&client, admin_addr, "/admin/routes/Cam")
            .await
            .status(),
        reqwest::StatusCode::NOT_FOUND
    );
    server.abort();
}
/// Re-publishing a program with the very same `Trunk` is an idempotent
/// no-op, not a second publisher: the repeated call must not take the
/// rejection path (which logs the rival-publisher warning).
#[test]
fn republishing_the_same_trunk_is_not_a_rival_publisher() {
    use crate::support::shared_it::{
        captured_events, clear_captured_events, install_tracing_capture, tracing_lock,
    };
    use media_plane::trunk::Trunk;

    let _guard = tracing_lock();
    install_tracing_capture();
    let route = RouteHandle::new(crate::route::RouteConfig::default());
    let trunk = Arc::new(Trunk::new(test_harness::plane::trunk_config()));
    route.publish_program(ProgramId::new(0), Arc::clone(&trunk));
    clear_captured_events();
    route.publish_program(ProgramId::new(0), Arc::clone(&trunk));
    let events = captured_events();
    assert!(
        !events.contains("second concurrent publisher"),
        "the same Trunk must not be treated as a rival publisher: {events}"
    );
}
/// A1: a route whose outputs panic the router build must NOT be left in the
/// registry. Pre-fix, `add_route` inserted into `inner` before
/// `rebuild_router`, so a build panic left the route registered (and every
/// later rebuild panicked too), plus leaked the supervisor/push/WHEP tasks
/// and their bound ports.
#[tokio::test]
async fn a_router_build_panic_does_not_register_the_route() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    // Bind the WHEP listen socket ourselves and hand it in via `Config::prebound`
    // (the admin POST's route consumes `base_config.prebound`) — never a probe
    // address the route then races to re-bind.
    let (whep_addr, whep_listener) = bind_tcp();
    let mut config = admin_config(
        media_addr,
        admin_addr,
        vec![unreachable_rtsp_route("seed", "seed")],
    );
    config
        .prebound
        .with_tcp(whep_addr.to_string(), whep_listener);
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(panicking_router_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;
    let client = crate::support::http::client();

    // The route carries a WHEP output (a real listen socket) *and* the
    // panicking Custom output, so a leak would show as the port staying
    // bound.
    let resp = client
        .post(format!("http://{admin_addr}/admin/routes"))
        .bearer_auth(ADMIN_TOKEN)
        .json(&serde_json::json!({
            "name": "boom",
            "input": { "type": "rtsp", "url": "rtsp://127.0.0.1:1/boom" },
            "outputs": [
                { "custom": { "type_tag": "boom" } },
                { "whep": { "listen": whep_addr.to_string() } }
            ],
        }))
        .send()
        .await
        .expect("admin POST completes");
    assert!(
        resp.status().is_client_error() || resp.status().is_server_error(),
        "a panicking router build must be a clean error, got {}",
        resp.status()
    );

    // The route must not be registered.
    let resp = admin_get(&client, admin_addr, "/admin/routes").await;
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let routes: serde_json::Value = resp.json().await.unwrap();
    let names: Vec<String> = routes
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        names,
        vec!["seed".to_string()],
        "only the seed route remains"
    );

    // An ordinary route must still be addable afterwards — the registry is
    // not left in a permanently-panicking state.
    let resp = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/routes",
        Some(ADMIN_TOKEN),
        Some(route_json(&instant_route("after"))),
    )
    .await;
    assert_eq!(
        resp.status(),
        reqwest::StatusCode::CREATED,
        "a valid add after the router-build panic must succeed"
    );

    // The WHEP listener the route consumed from `Config::prebound` must have
    // been released with the torn-down route — the port is free. Bind it
    // ourselves to prove it (no leaked listener holding the socket).
    //
    // Only meaningful with the `whep` feature: without it no WHEP output is
    // started, so nothing consumes the pre-bound socket from `Config::prebound`
    // and the server's own config keeps holding it (AddrInUse is then
    // expected, not a leak).
    if cfg!(feature = "whep") {
        let rebound = tokio::net::TcpListener::bind(whep_addr).await;
        assert!(
            rebound.is_ok(),
            "the WHEP port must be free after the failed add (no leaked listener): {:?}",
            rebound.err()
        );
        drop(rebound);
    }

    server.abort();
}
/// A2: a `Custom` input factory that spawns its driver task (which publishes
/// a program, unblocking the WHEP egress's `await_first_trunk`) and *then*
/// returns `Err`, makes `spawn_ingest` fail AFTER the push/WHEP tasks were
/// spawned. Pre-fix those ran forever — the WHEP listener bound its port for
/// a route that was never installed.
#[tokio::test]
async fn a_failed_route_does_not_leak_its_push_or_whep_tasks() {
    use crate::registry::InputFactory;

    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    // Bind the WHEP listen socket and hand it in via `Config::prebound`. The
    // `spawn-then-fail` factory below makes `spawn_ingest` fail BEFORE
    // `spawn_whep_outputs` runs, so the route must consume NOTHING from the map
    // — a consumed entry is exactly the pre-fix leak (the WHEP task took the
    // socket and kept it bound for a route that was never installed).
    let (whep_addr, whep_listener) = bind_tcp();
    let mut config = admin_config(
        media_addr,
        admin_addr,
        vec![unreachable_rtsp_route("seed", "seed")],
    );
    config
        .prebound
        .with_tcp(whep_addr.to_string(), whep_listener);
    // A clone shares the inner `Arc<Mutex<..>>`, so it observes the same slot
    // after the (moved) `config` has been consumed by the server.
    let prebound = config.prebound.clone();

    // A factory that spawns a real publisher (so `await_first_trunk`
    // resolves) and then fails, exactly the shape a broken third-party
    // scheme produces.
    let mut registry = instant_registry();
    registry.register_input(
        "spawn-then-fail",
        Arc::new(|ctx: InputCtx| {
            tokio::spawn(crate::supervise_driver(
                run_instant,
                ctx.store,
                Backoff::production_default(DEFAULT_HEALTHY_CONNECTION),
                ctx.name,
                ctx.cancel,
            ));
            Err(crate::MultimuxError::unknown_scheme(
                "input",
                "spawn-then-fail".to_string(),
            ))
        }) as InputFactory,
    );

    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(registry)
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;
    let client = crate::support::http::client();

    let resp = client
        .post(format!("http://{admin_addr}/admin/routes"))
        .bearer_auth(ADMIN_TOKEN)
        .json(&serde_json::json!({
            "name": "bad",
            "input": { "type": "custom", "type_tag": "spawn-then-fail" },
            "outputs": [ { "whep": { "listen": whep_addr.to_string() } } ],
        }))
        .send()
        .await
        .expect("admin POST completes");
    assert!(
        resp.status().is_client_error(),
        "a failing Custom input factory must be a clean error, got {}",
        resp.status()
    );

    // The pre-bound WHEP listener must NOT have been consumed: `spawn_ingest`
    // failed first, so `spawn_whep_outputs` never ran (pre-fix it ran first and
    // its detached task kept the socket, i.e. the entry was taken and never
    // released). Untouched == the WHEP egress never started for this route.
    assert!(
        prebound.tcp.lock().contains_key(&whep_addr.to_string()),
        "the failed route consumed the pre-bound WHEP listener -- its egress          started for a route that was never installed (leaked task)"
    );

    server.abort();
}

// --- W6/A1 (audit run 7): reload rollback + displaced drain ---
/// Admin-added routes inherit the origin's `program_date_time` default
/// (arrival): a freshly added route's media playlist carries
/// `#EXT-X-PROGRAM-DATE-TIME` without any per-route config knob.
#[tokio::test]
async fn admin_added_route_emits_pdt_by_default() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config = admin_config(
        media_addr,
        admin_addr,
        vec![unreachable_rtsp_route("seed", "seed")],
    );
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;

    let client = crate::support::http::client();
    let resp = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/routes",
        Some(ADMIN_TOKEN),
        Some(route_json(&instant_route("newcam"))),
    )
    .await;
    assert_eq!(resp.status(), reqwest::StatusCode::CREATED);

    let playlist = wait_until_live(&client, media_addr, "newcam").await;
    assert!(
        playlist.contains("EXT-X-PROGRAM-DATE-TIME"),
        "admin-added route must emit PDT by default:\\n{playlist}"
    );

    server.abort();
}
