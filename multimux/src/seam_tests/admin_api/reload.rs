use super::*;

/// Test 6 (the other one that matters most): reload converges added/
/// removed/changed routes, and a THIRD, unchanged route is never restarted.
#[tokio::test]
async fn reload_leaves_unchanged_route_running_restarts_changed_route() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();

    let config_path_scratch = test_fixtures::process::scratch_dir(&format!(
        "multimux-admin-api-test-reload-{}",
        admin_addr.port()
    ));
    let config_path = config_path_scratch.join("file.json");
    let initial = admin_config(
        media_addr,
        admin_addr,
        vec![
            instant_route("keep"),
            unreachable_rtsp_route("change-me", "before"),
            unreachable_rtsp_route("remove-me", "gone"),
        ],
    );
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&initial_as_json(&initial)).expect("serialize config"),
    )
    .expect("write initial config");

    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::from_json_file(config_path.clone())
                .unwrap()
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;

    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "keep").await;

    let keep_before = admin_get(&client, admin_addr, "/admin/routes/keep")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("keep status before reload");
    let change_before = admin_get(&client, admin_addr, "/admin/routes/change-me")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("change-me status before reload");

    // Rewrite the file: "keep" byte-for-byte identical, "change-me" gets a
    // different URL (same name), "remove-me" is dropped, "added-route" is
    // new.
    let updated = admin_config(
        media_addr,
        admin_addr,
        vec![
            instant_route("keep"),
            unreachable_rtsp_route("change-me", "after"),
            unreachable_rtsp_route("added-route", "new"),
        ],
    );
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&initial_as_json(&updated)).expect("serialize config"),
    )
    .expect("rewrite config");

    let reload_resp = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/reload",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(reload_resp.status(), reqwest::StatusCode::OK);
    let summary = reload_resp
        .json::<serde_json::Value>()
        .await
        .expect("reload summary");

    let as_name_set = |field: &str| -> std::collections::HashSet<String> {
        summary[field]
            .as_array()
            .unwrap_or_else(|| panic!("summary.{field} must be an array: {summary}"))
            .iter()
            .map(|v| v.as_str().expect("name string").to_string())
            .collect()
    };
    assert_eq!(
        as_name_set("added"),
        ["added-route".to_string()]
            .into_iter()
            .collect::<std::collections::HashSet<String>>()
    );
    assert_eq!(
        as_name_set("removed"),
        ["remove-me".to_string()]
            .into_iter()
            .collect::<std::collections::HashSet<String>>()
    );
    assert_eq!(
        as_name_set("changed"),
        ["change-me".to_string()]
            .into_iter()
            .collect::<std::collections::HashSet<String>>()
    );
    assert_eq!(
        as_name_set("unchanged"),
        ["keep".to_string()]
            .into_iter()
            .collect::<std::collections::HashSet<String>>()
    );

    // The headline assertion: "keep" was NEVER restarted.
    let keep_after = admin_get(&client, admin_addr, "/admin/routes/keep")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("keep status after reload");
    assert_eq!(
        created_at_nanos(&keep_before),
        created_at_nanos(&keep_after),
        "an unchanged route must not have been restarted by reload"
    );

    // "change-me" WAS restarted (different created_at).
    let change_after = admin_get(&client, admin_addr, "/admin/routes/change-me")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("change-me status after reload");
    assert_ne!(
        created_at_nanos(&change_before),
        created_at_nanos(&change_after),
        "a route whose config changed must have been restarted (new RouteHandle)"
    );

    // "remove-me" is gone; "added-route" exists.
    let removed = admin_get(&client, admin_addr, "/admin/routes/remove-me").await;
    assert_eq!(removed.status(), reqwest::StatusCode::NOT_FOUND);
    let added = admin_get(&client, admin_addr, "/admin/routes/added-route").await;
    assert_eq!(added.status(), reqwest::StatusCode::OK);

    // "keep" is still genuinely live and serving throughout.
    let keep_playlist = client
        .get(media_playlist_url(media_addr, "keep"))
        .send()
        .await
        .expect("GET keep after reload");
    assert_eq!(keep_playlist.status(), reqwest::StatusCode::OK);

    server.abort();
    let _ = std::fs::remove_file(&config_path);
}
/// A reload that fails after it has already stopped the changed routes starts
/// them again from their old configuration: the registry lists them and their
/// media is served, exactly as before the attempt.
#[tokio::test]
async fn a_failed_reload_restarts_the_routes_it_stopped() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config_path_scratch = test_fixtures::process::scratch_dir(&format!(
        "multimux-admin-api-test-failed-reload-{}",
        admin_addr.port()
    ));
    let config_path = config_path_scratch.join("file.json");
    let initial = admin_config(
        media_addr,
        admin_addr,
        vec![
            instant_route("keep"),
            unreachable_rtsp_route("break-me", "before"),
        ],
    );
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&initial_as_json(&initial)).expect("serialize config"),
    )
    .expect("write initial config");
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::from_json_file(config_path.clone())
                .unwrap()
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;
    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "keep").await;
    let keep_before = admin_get(&client, admin_addr, "/admin/routes/keep")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("keep status before the failed reload");

    // Both routes change, and the second now names an input scheme this
    // server does not have: it is stopped with the first, but cannot start.
    let mut changed_keep = instant_route("keep");
    changed_keep.input = InputSpec::Custom {
        type_tag: "instant".to_string(),
        params: serde_json::json!({ "changed": true }),
    };
    let mut broken = unreachable_rtsp_route("break-me", "after");
    broken.input = InputSpec::Custom {
        type_tag: "no-such-input-scheme".to_string(),
        params: serde_json::Value::Null,
    };
    let updated = admin_config(media_addr, admin_addr, vec![changed_keep, broken]);
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&initial_as_json(&updated)).expect("serialize config"),
    )
    .expect("rewrite config");

    let reload = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/reload",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert!(
        !reload.status().is_success(),
        "a route that cannot be started must fail the reload, got {}",
        reload.status()
    );

    let keep_after = admin_get(&client, admin_addr, "/admin/routes/keep").await;
    assert_eq!(
        keep_after.status(),
        reqwest::StatusCode::OK,
        "a stopped route was not started again after the failed reload"
    );
    let keep_after = keep_after
        .json::<serde_json::Value>()
        .await
        .expect("keep status after the failed reload");
    assert_ne!(
        created_at_nanos(&keep_before),
        created_at_nanos(&keep_after),
        "the route must run again as a fresh runtime"
    );
    let broken_after = admin_get(&client, admin_addr, "/admin/routes/break-me").await;
    assert_eq!(
        broken_after.status(),
        reqwest::StatusCode::OK,
        "every stopped route comes back, not only the first"
    );
    wait_until_live(&client, media_addr, "keep").await;

    server.abort();
    let _ = std::fs::remove_file(&config_path);
}
/// A reload that restarts a changed route never leaves its viewers without an answer: while it
/// runs, a loop requesting the route's media playlist and a viewer following it with LL-HLS
/// blocking reloads (`_HLS_msn`/`_HLS_part`, parked on the old route when it is replaced) see
/// only `200`s. The parked request is woken and served again against the replacement, which
/// answers it as soon as it has that segment.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reload_of_a_changed_route_never_answers_a_viewer_with_an_error() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config_path_scratch = test_fixtures::process::scratch_dir(&format!(
        "multimux-admin-api-test-gapless-{}",
        admin_addr.port()
    ));
    let config_path = config_path_scratch.join("file.json");
    let with_version = |version: u32| {
        let mut route = instant_route("live");
        route.input = InputSpec::Custom {
            type_tag: TAG_TICKER.to_string(),
            params: serde_json::json!({ "version": version }),
        };
        admin_config(media_addr, admin_addr, vec![route])
    };
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&initial_as_json(&with_version(1))).expect("serialize"),
    )
    .expect("write config");
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::from_json_file(config_path.clone())
                .unwrap()
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;
    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "live").await;
    let before = admin_get(&client, admin_addr, "/admin/routes/live")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("status before");

    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let answered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let viewer = tokio::spawn({
        let (client, stop, answered) = (client.clone(), Arc::clone(&stop), Arc::clone(&answered));
        let url = media_playlist_url(media_addr, "live");
        async move {
            let mut statuses = Vec::new();
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let status = client.get(&url).send().await.map(|r| r.status());
                statuses.push(status.map_err(|e| e.to_string()));
                answered.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                tokio::task::yield_now().await;
            }
            statuses
        }
    });

    let blocking_answered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let blocking_viewer = tokio::spawn({
        let (client, stop, answered) = (
            client.clone(),
            Arc::clone(&stop),
            Arc::clone(&blocking_answered),
        );
        let url = media_playlist_url(media_addr, "live");
        async move {
            let mut statuses = Vec::new();
            let mut next = url.clone();
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let Ok(resp) = client.get(&next).send().await else {
                    statuses.push(Err("transport error".to_string()));
                    break;
                };
                let status = resp.status();
                statuses.push(Ok(status));
                if status != reqwest::StatusCode::OK {
                    break;
                }
                answered.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let body = resp.text().await.unwrap_or_default();
                let first: u64 = body
                    .lines()
                    .find_map(|l| l.strip_prefix("#EXT-X-MEDIA-SEQUENCE:"))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let closed = body.lines().filter(|l| l.starts_with("#EXTINF")).count() as u64;
                next = format!("{url}?_HLS_msn={}&_HLS_part=0", first + closed);
            }
            statuses
        }
    });

    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&initial_as_json(&with_version(2))).expect("serialize"),
    )
    .expect("rewrite config");
    let reload = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/reload",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(reload.status(), reqwest::StatusCode::OK);
    let summary = reload.json::<serde_json::Value>().await.expect("summary");
    assert_eq!(summary["changed"], serde_json::json!(["live"]), "{summary}");
    wait_until_live(&client, media_addr, "live").await;
    let seen = answered.load(std::sync::atomic::Ordering::Relaxed);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while answered.load(std::sync::atomic::Ordering::Relaxed) < seen + 20 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the viewer stopped being answered"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let blocking_seen = blocking_answered.load(std::sync::atomic::Ordering::Relaxed);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while blocking_answered.load(std::sync::atomic::Ordering::Relaxed) < blocking_seen + 5 {
        if tokio::time::Instant::now() >= deadline {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let seen = blocking_viewer.await.expect("blocking viewer task");
            panic!("the blocking-reload viewer stopped being answered: {seen:?}");
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut statuses = viewer.await.expect("viewer task");
    statuses.extend(blocking_viewer.await.expect("blocking viewer task"));

    let after = admin_get(&client, admin_addr, "/admin/routes/live")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("status after");
    assert_ne!(
        created_at_nanos(&before),
        created_at_nanos(&after),
        "the route was restarted"
    );
    let bad: Vec<_> = statuses
        .iter()
        .filter(|s| !matches!(s, Ok(status) if *status == reqwest::StatusCode::OK))
        .collect();
    assert!(
        statuses.len() > 20 && bad.is_empty(),
        "{} requests, non-200 answers during the reload: {bad:?}",
        statuses.len()
    );

    server.abort();
    let _ = std::fs::remove_file(&config_path);
}
/// A blocking-reload viewer parked on a route that is then removed is served again against the
/// router that is live then, which has no route of that name: it ends with `404`, not with a `503`
/// after the blocking-reload timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_a_route_answers_a_parked_blocking_reload_with_404() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config_path_scratch = test_fixtures::process::scratch_dir(&format!(
        "multimux-admin-api-test-remove-parked-{}",
        admin_addr.port()
    ));
    let config_path = config_path_scratch.join("file.json");
    let mut route = instant_route("live");
    route.input = InputSpec::Custom {
        type_tag: TAG_TICKER.to_string(),
        params: serde_json::Value::Null,
    };
    let config = admin_config(media_addr, admin_addr, vec![route]);
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&initial_as_json(&config)).expect("serialize"),
    )
    .expect("write config");
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::from_json_file(config_path.clone())
                .unwrap()
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;
    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "live").await;

    let answered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let viewer = tokio::spawn({
        let (client, answered) = (client.clone(), Arc::clone(&answered));
        let url = media_playlist_url(media_addr, "live");
        async move {
            let mut next = url.clone();
            loop {
                let resp = client.get(&next).send().await.expect("answer");
                let status = resp.status();
                if status != reqwest::StatusCode::OK {
                    return status;
                }
                answered.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let body = resp.text().await.unwrap_or_default();
                let first: u64 = body
                    .lines()
                    .find_map(|l| l.strip_prefix("#EXT-X-MEDIA-SEQUENCE:"))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let closed = body.lines().filter(|l| l.starts_with("#EXTINF")).count() as u64;
                next = format!("{url}?_HLS_msn={}&_HLS_part=0", first + closed);
            }
        }
    });
    while answered.load(std::sync::atomic::Ordering::Relaxed) < 3 {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let removed = admin_json(
        &client,
        admin_addr,
        reqwest::Method::DELETE,
        "/admin/routes/live",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert!(removed.status().is_success(), "{}", removed.status());
    let ended = tokio::time::timeout(std::time::Duration::from_secs(20), viewer)
        .await
        .expect("the viewer is answered")
        .expect("viewer task");
    assert_eq!(ended, reqwest::StatusCode::NOT_FOUND);

    server.abort();
    let _ = std::fs::remove_file(&config_path);
}
/// A changed route's replacement continues the playlist the viewers follow: its media sequence
/// numbers climb on from the replaced route's, the first segment it publishes carries
/// `EXT-X-DISCONTINUITY` (and no other segment does), and `EXT-X-DISCONTINUITY-SEQUENCE` counts the
/// discontinuities the replaced route's playlist already showed (RFC 8216bis section 6.2.2).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_changed_routes_replacement_continues_numbering_with_a_discontinuity() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config_path_scratch = test_fixtures::process::scratch_dir(&format!(
        "multimux-admin-api-test-continue-{}",
        admin_addr.port()
    ));
    let config_path = config_path_scratch.join("file.json");
    let with_version = |version: u32| {
        let mut route = instant_route("live");
        route.outputs = vec![OutputKind::LlHls, OutputKind::Dash];
        route.input = InputSpec::Custom {
            type_tag: TAG_TICKER.to_string(),
            params: serde_json::json!({ "version": version }),
        };
        admin_config(media_addr, admin_addr, vec![route])
    };
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&initial_as_json(&with_version(1))).expect("serialize"),
    )
    .expect("write config");
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::from_json_file(config_path.clone())
                .unwrap()
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;
    let client = crate::support::http::client();
    let url = media_playlist_url(media_addr, "live");

    // Let the first route publish a few segments, then read its playlist as the viewers see it.
    let old = loop {
        let body = wait_until_live(&client, media_addr, "live").await;
        let playlist = broadcast_hls::MediaPlaylist::parse(&body, &test_harness::limits::hls())
            .expect("old playlist parses");
        if playlist.segments.len() >= 3 {
            break playlist;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let old_last = old.msn.value() + old.segments.len() as u64 - 1;
    let mpd_url = format!("http://{media_addr}/live/manifest.mpd");
    let old_mpd = client
        .get(&mpd_url)
        .send()
        .await
        .expect("old mpd")
        .text()
        .await
        .expect("old mpd body");
    let before = admin_get(&client, admin_addr, "/admin/routes/live")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("status before");

    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&initial_as_json(&with_version(2))).expect("serialize"),
    )
    .expect("rewrite config");
    let reload = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/reload",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(reload.status(), reqwest::StatusCode::OK);

    // The first segment the replacement closes.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let new = loop {
        let after = admin_get(&client, admin_addr, "/admin/routes/live")
            .await
            .json::<serde_json::Value>()
            .await
            .expect("status after");
        if created_at_nanos(&before) != created_at_nanos(&after)
            && let Ok(resp) = client.get(&url).send().await
            && resp.status() == reqwest::StatusCode::OK
            && let Ok(body) = resp.text().await
            && let Ok(playlist) =
                broadcast_hls::MediaPlaylist::parse(&body, &test_harness::limits::hls())
            && !playlist.segments.is_empty()
        {
            break (playlist, body);
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the replacement never published a segment"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    let (new, new_text) = new;

    assert!(
        new.msn.value() > old_last,
        "media sequence {} does not continue past the replaced route's {old_last}",
        new.msn
    );
    assert!(new.segments[0].discontinuous, "{new_text}");
    assert!(
        new.segments[1..]
            .iter()
            .all(|segment| !segment.discontinuous),
        "only the replacement's first segment is a discontinuity: {new_text}"
    );
    let old_tagged = old.segments.iter().filter(|s| s.discontinuous).count() as u64;
    assert_eq!(
        new.discontinuity_sequence,
        old.discontinuity_sequence + old_tagged,
        "{new_text}"
    );
    let lines: Vec<&str> = new_text.lines().collect();
    let tag_lines: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| **l == "#EXT-X-DISCONTINUITY")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        tag_lines.len(),
        1,
        "exactly one discontinuity tag: {new_text}"
    );
    let first_segment_line = lines
        .iter()
        .position(|l| *l == new.segments[0].uri)
        .expect("first segment line");
    let segment_lines_between = lines[tag_lines[0]..first_segment_line]
        .iter()
        .filter(|l| !l.starts_with('#'))
        .count();
    assert_eq!(
        segment_lines_between, 0,
        "the tag belongs to the first segment, with no other segment between: {new_text}"
    );
    // DASH: the replacement keeps the presentation origin and the start number, so the
    // timeline and the segment numbers carry on in the same single Period.
    let attribute = |text: &str, name: &str| -> String {
        let start = text.find(&format!("{name}=\"")).expect(name) + name.len() + 2;
        text[start..].split('"').next().expect("value").to_string()
    };
    let new_mpd = client
        .get(&mpd_url)
        .send()
        .await
        .expect("new mpd")
        .text()
        .await
        .expect("new mpd body");
    assert_eq!(
        attribute(&new_mpd, "availabilityStartTime"),
        attribute(&old_mpd, "availabilityStartTime"),
        "{new_mpd}"
    );
    assert_eq!(
        attribute(&new_mpd, "startNumber"),
        attribute(&old_mpd, "startNumber"),
        "{new_mpd}"
    );

    server.abort();
    let _ = std::fs::remove_file(&config_path);
}
/// Issue #2611: reloading a changed route onto a source whose init segment DIFFERS (another SPS
/// level, so another codec string) opens a new DASH Period at the replacement's first segment
/// (ISO/IEC 23009-1 §5.3.2: a Period has one fixed set of encoded versions).
///
/// - the new Period has a new, stable `@id` (§5.3.2.2, §5.4.1);
/// - its `@start` is the first new segment's MPD start on the replaced Period's numbering
///   (§5.3.2.1), its `startNumber` that segment's number, which continues past the replaced
///   route's, and `@presentationTimeOffset` that segment's media start, equal to the decode time
///   the segment itself carries (§5.3.9.5);
/// - the replaced Period stays listed, closed with `@duration` at the end of its last segment
///   and before the new `@start`, with its own `startNumber`, while its segments are inside the
///   time-shift buffer; each of those segments and its init segment keep answering with the
///   replaced route's bytes (§5.3.9.5.3);
/// - once its segments have aged out of the window the Period is gone and its URLs are `404`;
/// - `availabilityStartTime` is unchanged and `publishTime` later (§5.4.1, §5.3.1.2);
/// - no continuity, connectivity or `AssetIdentifier` signalling (§5.3.2.4, IOP 5.5.1);
/// - every MPD validates against the ISO ed6 schema.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reload_whose_init_changed_starts_a_new_dash_period() {
    let seen = observe_reload("dash-period", TAG_TICKER, TAG_TICKER_HI).await;
    let (old_mpd, new_mpd, text) = (&seen.old_mpd, &seen.new_mpd, &seen.new_mpd_text);
    assert_eq!(old_mpd.periods.len(), 1, "{}", seen.old_mpd_text);
    let old_period = &old_mpd.periods[0];
    assert_eq!(
        new_mpd.periods.len(),
        2,
        "the replaced Period stays listed: {text}"
    );
    let (replaced, period) = (&new_mpd.periods[0], &new_mpd.periods[1]);
    assert_eq!(replaced.id, old_period.id, "{text}");
    assert_eq!(replaced.start, old_period.start, "{text}");
    assert_eq!(
        template(replaced).multi.start_number,
        template(old_period).multi.start_number,
        "{text}"
    );
    assert_eq!(
        template(replaced).initialization,
        template(old_period).initialization,
        "{text}"
    );
    assert_ne!(
        period.id, old_period.id,
        "a new Period needs a new id: {text}"
    );
    assert_eq!(period.id.as_deref(), Some("1"), "{text}");

    let old_template = template(old_period);
    let new_template = template(period);
    let start_number = new_template.multi.start_number.expect("startNumber");
    assert_eq!(
        start_number,
        seen.new_playlist.msn.value(),
        "startNumber is the first new segment's number: {text}"
    );
    assert!(
        start_number > seen.old_last_number,
        "the numbering continues past the replaced route's {}: {text}",
        seen.old_last_number
    );
    let timescale = old_template.multi.base.timescale.expect("timescale");
    let ticks = (start_number - old_template.multi.start_number.expect("startNumber"))
        * old_template.multi.duration.expect("@duration");
    let start = period.start.expect("Period@start");
    assert_eq!(
        u128::from(ticks) * 1_000_000_000,
        start.as_nanos() * u128::from(timescale.get()),
        "Period@start is the first new segment's MPD start on the replaced numbering: {text}"
    );
    let replaced_end = replaced.start.expect("start") + replaced.duration.expect("closed");
    assert!(replaced_end <= start, "{text}");
    assert_eq!(new_template.multi.base.timescale, Some(timescale), "{text}");
    assert_eq!(
        new_template.multi.base.presentation_time_offset,
        Some(ticks),
        "@presentationTimeOffset is the first new segment's media start: {text}"
    );
    let mut init_and_segment = seen.new_init.clone();
    init_and_segment.extend_from_slice(&seen.new_first_segment);
    let media = test_harness::collect::media_from_mp4(
        &init_and_segment,
        test_harness::collect::CollectMode::Seekable,
    )
    .expect("the first new segment demuxes with the new init");
    let decode_time = media.tracks[0].samples[0]
        .timing
        .and_then(|t| t.dts())
        .expect("dts");
    assert_eq!(
        u64::try_from(decode_time).expect("non-negative"),
        ticks,
        "the segment's own decode time is the Period's @presentationTimeOffset"
    );
    assert_ne!(
        old_period.adaptation_sets[0].representations[0]
            .common
            .codecs,
        period.adaptation_sets[0].representations[0].common.codecs,
        "each Period carries its own source's codecs: {text}"
    );
    assert_ne!(seen.old_init, seen.new_init);
    assert_eq!(
        new_mpd.availability_start_time,
        old_mpd.availability_start_time
    );
    assert!(new_mpd.publish_time > old_mpd.publish_time, "{text}");
    for listed in &new_mpd.periods {
        assert!(listed.asset_identifier.is_none(), "{text}");
        assert!(listed.supplemental_properties.is_empty(), "{text}");
        assert!(
            listed.adaptation_sets[0].supplemental_properties.is_empty(),
            "{text}"
        );
    }
    validate_mpd(text, "reload-period-split");

    let checks = tokio::time::timeout(RELOAD_DEADLINE, async {
        let last_listed = start_number - 1;
        let available = available_numbers(new_mpd, replaced, 0..=last_listed);
        assert!(!available.is_empty(), "{text}");
        let mut compared = 0;
        for number in &available {
            let (status, body) = seen.status_and_body(&format!("seg-1-{number}.m4s")).await;
            assert_eq!(status, reqwest::StatusCode::OK, "segment {number}: {text}");
            if let Some((_, old)) = seen.old_segments.iter().find(|(n, _)| n == number) {
                assert_eq!(&body, old, "segment {number} is the replaced route's");
                compared += 1;
            }
        }
        assert!(
            compared > 0,
            "no listed segment was seen before the reload: {text}"
        );
        let old_init_name = template(replaced)
            .initialization
            .as_deref()
            .expect("initialization")
            .replace("$RepresentationID$", "1");
        let (status, body) = seen.status_and_body(&old_init_name).await;
        assert_eq!(status, reqwest::StatusCode::OK);
        assert_eq!(
            body, seen.old_init,
            "the replaced Period's init is the old init"
        );

        let (aged, aged_text) = loop {
            let (mpd, text) = seen.mpd().await;
            validate_mpd(&text, "reload-period-overlap");
            if mpd.periods.len() == 1 {
                break (mpd, text);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(aged.periods[0].id, period.id, "{aged_text}");
        assert_eq!(aged.periods[0].start, period.start, "{aged_text}");
        assert_eq!(
            template(&aged.periods[0]).multi.start_number,
            Some(start_number),
            "{aged_text}"
        );
        for number in &available {
            let (status, _) = seen.status_and_body(&format!("seg-1-{number}.m4s")).await;
            assert_eq!(status, reqwest::StatusCode::NOT_FOUND, "segment {number}");
        }
        let (status, _) = seen.status_and_body(&old_init_name).await;
        assert_eq!(status, reqwest::StatusCode::NOT_FOUND, "the replaced init");
    })
    .await;
    assert!(
        checks.is_ok(),
        "the aging-out checks exceeded {RELOAD_DEADLINE:?}"
    );
}
/// Issue #2611's other half: reloading onto a source whose init segment is BYTE-IDENTICAL keeps
/// the replaced Period's identity (§5.4.1), with no new init generation. Issue #2625: that Period
/// is early terminated at its last finished segment and the replacement continues in a
/// period-connected Period (see [`an_identical_init_reload_lists_only_served_dash_segments`]).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reload_whose_init_is_unchanged_keeps_its_dash_period() {
    let seen = observe_reload("dash-one-period", TAG_TICKER, TAG_TICKER).await;
    let (old_mpd, new_mpd, text) = (&seen.old_mpd, &seen.new_mpd, &seen.new_mpd_text);
    assert_eq!(new_mpd.periods.len(), 2, "{text}");
    let (old_period, period) = (&old_mpd.periods[0], &new_mpd.periods[0]);
    assert_eq!(period.id, old_period.id, "{text}");
    assert_eq!(period.start, old_period.start, "{text}");
    assert_eq!(old_period.duration, None, "{}", seen.old_mpd_text);
    assert!(period.duration.is_some(), "early terminated: {text}");
    assert_eq!(
        new_mpd.periods[1].adaptation_sets[0].supplemental_properties[0].scheme_id_uri,
        broadcast_dash::descriptors::SCHEME_PERIOD_CONNECTIVITY,
        "{text}"
    );
    assert_eq!(
        template(period).multi.start_number,
        template(old_period).multi.start_number,
        "{text}"
    );
    assert_eq!(
        template(period).multi.base.presentation_time_offset,
        None,
        "{text}"
    );
    assert!(
        template(period)
            .initialization
            .as_deref()
            .is_some_and(|name| name.ends_with("-1.mp4")),
        "still init generation 1: {text}"
    );
    assert_eq!(seen.new_init, seen.old_init, "the same init bytes");
    assert_eq!(
        new_mpd.availability_start_time,
        old_mpd.availability_start_time
    );
    validate_mpd(text, "reload-one-period");
    let checks = tokio::time::timeout(RELOAD_DEADLINE, async {
        let old_numbers = seen.old_segments.iter().map(|(number, _)| *number);
        let available = available_numbers(new_mpd, period, old_numbers);
        assert!(!available.is_empty(), "{text}");
        for number in &available {
            let (status, body) = seen.status_and_body(&format!("seg-1-{number}.m4s")).await;
            assert_eq!(status, reqwest::StatusCode::OK, "segment {number}: {text}");
            let old = seen.old_segments.iter().find(|(n, _)| n == number);
            assert_eq!(Some(&body), old.map(|(_, bytes)| bytes), "segment {number}");
        }
    })
    .await;
    assert!(
        checks.is_ok(),
        "the overlap checks exceeded {RELOAD_DEADLINE:?}"
    );
}
/// Issue #2625: across a reload onto a source whose init segment is BYTE-IDENTICAL, every Media
/// Segment any MPD lists inside the time-shift buffer answers `200` (ISO/IEC 23009-1
/// §5.3.9.5.3), including around the number of the replaced route's unfinished segment, which
/// no origin ever serves.
///
/// That number is not listed: the replaced Period is early terminated at the end of its last
/// finished segment (§5.3.2.1), and the replacement opens the next Period at its first segment
/// with `@startNumber` that segment's number and `@presentationTimeOffset` its media start (DASH-IF
/// IOP 4.3 4.11.4.2). Because the init is identical, the two Periods are associated (equivalent
/// `AssetIdentifier`s, the same `AdaptationSet@id` and `Representation@id`) and the new
/// Adaptation Set signals `urn:mpeg:dash:period-connectivity:2015` with the replaced Period's
/// `@id` (§5.3.2.4: connected, not continuous, as the skipped segment leaves the timestamps
/// non-continuous). Every MPD validates against the ISO ed6 schema.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_identical_init_reload_lists_only_served_dash_segments() {
    let seen = observe_reload("dash-identical-hole", TAG_TICKER, TAG_TICKER).await;
    let text = &seen.new_mpd_text;
    let start_number = seen.new_playlist.msn;
    let skipped = start_number.value() - 1;
    assert!(
        skipped > seen.old_last_number,
        "the replacement skips the replaced route's unfinished segment: {text}"
    );

    let checks = tokio::time::timeout(RELOAD_DEADLINE, async {
        let mut checked_skipped_window = false;
        let mut mpd_text = text.clone();
        loop {
            let mpd =
                broadcast_dash::Mpd::parse_with(mpd_text.as_bytes(), &test_harness::limits::dash())
                    .expect("MPD parses");
            validate_mpd(&mpd_text, "reload-identical-init");
            let mut oldest = u64::MAX;
            for index in 0..mpd.periods.len() {
                let init = template(&mpd.periods[index])
                    .initialization
                    .as_deref()
                    .expect("SegmentTemplate@initialization")
                    .replace("$RepresentationID$", "1");
                let (status, _) = seen.status_and_body(&init).await;
                assert_eq!(status, reqwest::StatusCode::OK, "{init}: {mpd_text}");
                for number in listed_available_numbers(&mpd, index) {
                    oldest = oldest.min(number);
                    if number == skipped {
                        checked_skipped_window = true;
                    }
                    let name = format!("seg-1-{number}.m4s");
                    let (status, _) = seen.status_and_body(&name).await;
                    assert_eq!(
                        status,
                        reqwest::StatusCode::OK,
                        "listed segment {number} (the replaced route's unfinished one is \
                         {skipped}): {mpd_text}"
                    );
                }
            }
            if oldest != u64::MAX && oldest > skipped {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            mpd_text = seen.mpd().await.1;
        }
        assert!(
            !checked_skipped_window,
            "the unfinished segment {skipped} was listed"
        );
    })
    .await;
    assert!(
        checks.is_ok(),
        "the listed-segment checks exceeded {RELOAD_DEADLINE:?}"
    );

    let mpd = &seen.new_mpd;
    assert_eq!(mpd.periods.len(), 2, "{text}");
    let (replaced, period) = (&mpd.periods[0], &mpd.periods[1]);
    let old_period = &seen.old_mpd.periods[0];
    assert_eq!(replaced.id, old_period.id, "{text}");
    assert_eq!(replaced.start, old_period.start, "{text}");
    let old_template = template(replaced);
    let new_template = template(period);
    assert_eq!(
        old_template.multi.start_number,
        template(old_period).multi.start_number,
        "{text}"
    );
    assert_eq!(
        new_template.multi.start_number,
        Some(start_number.value()),
        "{text}"
    );
    let timescale = old_template.multi.base.timescale.expect("timescale");
    let ticks = old_template.multi.duration.expect("@duration");
    let first = old_template.multi.start_number.expect("startNumber");
    let at = |number: u64| {
        Duration::from_nanos((number - first) * ticks * 1_000_000_000 / u64::from(timescale))
    };
    assert_eq!(
        replaced.start.expect("start") + replaced.duration.expect("early terminated"),
        at(skipped),
        "the replaced Period ends with its last finished segment: {text}"
    );
    assert_eq!(period.start, Some(at(start_number.value())), "{text}");
    assert_eq!(
        new_template.multi.base.presentation_time_offset,
        Some((start_number.value() - first) * ticks),
        "{text}"
    );
    let mut init_and_segment = seen.new_init.clone();
    init_and_segment.extend_from_slice(&seen.new_first_segment);
    let media = test_harness::collect::media_from_mp4(
        &init_and_segment,
        test_harness::collect::CollectMode::Seekable,
    )
    .expect("the first new segment demuxes with the new init");
    assert_eq!(
        u64::try_from(
            media.tracks[0].samples[0]
                .timing
                .and_then(|t| t.dts())
                .expect("dts")
        )
        .expect("non-negative"),
        (start_number.value() - first) * ticks,
        "@presentationTimeOffset is the first new segment's decode time"
    );
    assert_eq!(
        seen.new_init, seen.old_init,
        "functionally equivalent inits"
    );

    let (old_set, new_set) = (&replaced.adaptation_sets[0], &period.adaptation_sets[0]);
    assert_eq!(old_set.id, new_set.id, "{text}");
    assert_eq!(
        old_set.representations[0].id, new_set.representations[0].id,
        "{text}"
    );
    assert_eq!(
        old_set.representations[0].common.mime_type, new_set.representations[0].common.mime_type,
        "{text}"
    );
    let connectivity = new_set
        .supplemental_properties
        .iter()
        .filter(|d| d.scheme_id_uri == broadcast_dash::descriptors::SCHEME_PERIOD_CONNECTIVITY)
        .collect::<Vec<_>>();
    assert_eq!(connectivity.len(), 1, "{text}");
    assert_eq!(connectivity[0].value, replaced.id, "{text}");
    assert!(
        new_set
            .supplemental_properties
            .iter()
            .all(|d| d.scheme_id_uri != broadcast_dash::descriptors::SCHEME_PERIOD_CONTINUITY),
        "the skipped segment rules out period continuity: {text}"
    );
    assert!(old_set.supplemental_properties.is_empty(), "{text}");
    let asset = replaced.asset_identifier.as_ref().expect("AssetIdentifier");
    assert_eq!(period.asset_identifier.as_ref(), Some(asset), "{text}");
}
/// A reload whose file contains an unbuildable route must apply NOTHING: the
/// existing routes keep serving and the port a would-be-added WHEP listener
/// wanted is never left bound (the rollback cancels/aborts the prepared
/// runtimes — issue #1083, A2/G).
#[cfg(feature = "whep")]
#[tokio::test]
async fn a_failed_reload_rolls_back_and_leaves_no_bound_port() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    // Bind the WHEP listen socket the reloaded file's "keep" route names and
    // hand it in via `Config::prebound` (spliced into the file-loaded config by
    // the `_prebound` entry point) — never a probe address the route re-binds.
    let (whep_addr, whep_listener) = bind_tcp();
    let mut prebound = crate::config::PreboundBinds::default();
    prebound.with_tcp(whep_addr.to_string(), whep_listener);

    let config_path_scratch = test_fixtures::process::scratch_dir(&format!(
        "multimux-admin-api-test-reload-rollback-{}",
        admin_addr.port()
    ));
    let config_path = config_path_scratch.join("file.json");
    let initial = admin_config(media_addr, admin_addr, vec![instant_route("wide")]);
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&initial_as_json(&initial)).expect("serialize"),
    )
    .expect("write config");

    // A registry whose "fails-at-build" input factory *passes* standalone
    // validation but returns `Err` when `spawn_route` invokes it — so the
    // reload reaches the build loop and actually rolls back (an unknown tag
    // would instead be rejected at validation, before anything is built).
    let mut registry = instant_registry();
    registry.register_input(
        "fails-at-build",
        Arc::new(|_ctx: InputCtx| {
            Err(crate::MultimuxError::unknown_scheme(
                "input",
                "fails-at-build".to_string(),
            ))
        }) as InputFactory,
    );

    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::from_json_file(config_path.clone())
                .unwrap()
                .with_registry(registry)
                .with_prebound_binds(prebound)
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;
    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "wide").await;

    // A file that ADDS "keep" (carrying a WHEP output — a real listen socket a
    // pre-fix rollback would leak) and simultaneously CHANGES "wide" to an
    // input that fails while being built. Reload builds ADDED routes before
    // CHANGED ones, so "keep" is spawned (and consumes its pre-bound listener)
    // before "wide" fails — exercising the real rollback path.
    let mut cfg = initial_as_json(&admin_config(
        media_addr,
        admin_addr,
        vec![instant_route("wide")],
    ));
    cfg["routes"] = serde_json::json!([
        { "name": "keep",
          "input": { "type": "custom", "type_tag": "instant" },
          "outputs": [ { "whep": { "listen": whep_addr.to_string() } } ] },
        { "name": "wide",
          "input": { "type": "custom", "type_tag": "fails-at-build" },
          "outputs": [ "llhls" ] },
    ]);
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&cfg).expect("serialize"),
    )
    .expect("rewrite config");

    let resp = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/reload",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert!(
        resp.status().is_client_error(),
        "a reload with an unbuildable route must fail, got {}",
        resp.status()
    );

    // The original route still serves (rollback applied nothing).
    let playlist = wait_until_live(&client, media_addr, "wide").await;
    assert!(
        playlist.contains("#EXTINF:"),
        "the original route must survive"
    );

    // The rolled-back batch must have released the WHEP listener it consumed
    // from `Config::prebound` — the port is free. Poll so a torn-down task has
    // every chance to drop the socket.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        match tokio::net::TcpListener::bind(whep_addr).await {
            Ok(l) => {
                drop(l);
                break;
            }
            Err(e) => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the WHEP port must be free after a rolled-back reload: {e}"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }

    server.abort();
    let _ = std::fs::remove_file(&config_path);
}
/// A reload that RESTARTS a route (same name, changed config) must drain the
/// displaced runtime — its old WHEP listen port must be released and the new
/// one bound, rather than both lingering (issue #1083, A1/G).
#[cfg(feature = "whep")]
#[tokio::test]
async fn reloading_a_route_drains_the_displaced_runtime() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    // Bind BOTH WHEP listen sockets the two config revisions name and hand
    // them in via `Config::prebound` — never probe addresses the routes race
    // to re-bind.
    let (old_whep, old_listener) = bind_tcp();
    let (new_whep, new_listener) = bind_tcp();
    let mut prebound = crate::config::PreboundBinds::default();
    prebound.with_tcp(old_whep.to_string(), old_listener);
    prebound.with_tcp(new_whep.to_string(), new_listener);

    let config_path_scratch = test_fixtures::process::scratch_dir(&format!(
        "multimux-admin-api-test-reload-restart-{}",
        admin_addr.port()
    ));
    let config_path = config_path_scratch.join("file.json");
    let mut cfg = initial_as_json(&admin_config(
        media_addr,
        admin_addr,
        vec![instant_route("cam")],
    ));
    cfg["routes"] = serde_json::json!([
        { "name": "cam",
          "input": { "type": "custom", "type_tag": "instant" },
          "outputs": [ { "whep": { "listen": old_whep.to_string() } } ] },
    ]);
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&cfg).expect("serialize"),
    )
    .expect("write config");

    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::from_json_file(config_path.clone())
                .unwrap()
                .with_registry(instant_registry())
                .with_prebound_binds(prebound)
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;
    let client = crate::support::http::client();

    // Wait for the old WHEP listener to bind.
    wait_for_port(old_whep).await;

    // Change the route's WHEP listen address: the reload restarts it.
    cfg["routes"] = serde_json::json!([
        { "name": "cam",
          "input": { "type": "custom", "type_tag": "instant" },
          "outputs": [ { "whep": { "listen": new_whep.to_string() } } ] },
    ]);
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&cfg).expect("serialize"),
    )
    .expect("rewrite config");

    let resp = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/reload",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(resp.status(), reqwest::StatusCode::OK);

    // The new port binds ...
    wait_for_port(new_whep).await;
    // ... and the OLD one is released (the displaced runtime was drained).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::net::TcpListener::bind(old_whep).await {
            Ok(l) => {
                drop(l);
                break;
            }
            Err(e) => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the displaced runtime's old WHEP port must be released: {e}"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }

    server.abort();
    let _ = std::fs::remove_file(&config_path);
}

/// #5243: a reload whose file has an unknown key, or is not JSON, is a `400`
/// with the reason, and the running routes are left as they were.
#[tokio::test]
async fn a_reload_of_a_bad_file_is_bad_request_and_keeps_the_running_configuration() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let scratch = test_fixtures::process::scratch_dir(&format!(
        "multimux-admin-api-test-bad-reload-{}",
        admin_addr.port()
    ));
    let config_path = scratch.join("file.json");
    let good = initial_as_json(&admin_config(
        media_addr,
        admin_addr,
        vec![instant_route("keep")],
    ));
    std::fs::write(&config_path, good.to_string()).expect("write config");
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::from_json_file(config_path.clone())
                .unwrap()
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    wait_for_port(admin_addr).await;
    let client = crate::support::http::client();
    wait_until_live(&client, media_addr, "keep").await;
    let status = |client: reqwest::Client| async move {
        admin_get(&client, admin_addr, "/admin/routes")
            .await
            .json::<serde_json::Value>()
            .await
            .expect("the routes")
    };
    let before = status(client.clone()).await;

    let mut unknown_key = good.clone();
    unknown_key["routes"]
        .as_array_mut()
        .expect("routes")
        .push(serde_json::json!({
            "name": "srt",
            "input": { "type": "srt", "listen": "127.0.0.1:0", "passphrase": "S3CRET" },
        }));
    for (file, reason) in [
        (
            unknown_key.to_string(),
            "unknown key `routes[1].input.passphrase`: multimux has no SRT encryption",
        ),
        ("{".to_string(), "EOF while parsing an object"),
    ] {
        std::fs::write(&config_path, file).expect("rewrite config");
        let response = admin_json(
            &client,
            admin_addr,
            reqwest::Method::POST,
            "/admin/reload",
            Some(ADMIN_TOKEN),
            None,
        )
        .await;
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
        let body: serde_json::Value = response.json().await.expect("an error body");
        let error = body["error"].as_str().expect("an error text");
        assert!(error.contains(reason), "{error}");
        assert!(!error.contains("S3CRET"), "{error}");
        assert_eq!(status(client.clone()).await, before);
    }

    server.abort();
}
