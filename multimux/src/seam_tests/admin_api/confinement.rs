use super::*;

/// A `POST /admin/routes` whose name contains an encoded path-traversal
/// component must be rejected (`400`) and must NEVER create a route whose
/// archive/dvr writes land outside `archive_root`. The name is the DVR's
/// on-disk directory component, so `..` would escape the archive root.
#[tokio::test]
async fn admin_add_rejects_a_traversal_route_name() {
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

    for bad in ["..", ".", "a*b", "a/b"] {
        let resp = admin_json(
            &client,
            admin_addr,
            reqwest::Method::POST,
            "/admin/routes",
            Some(ADMIN_TOKEN),
            Some(serde_json::json!({
                "name": bad,
                "input": { "type": "rtsp", "url": "rtsp://127.0.0.1:1/x" },
                "outputs": ["llhls"],
            })),
        )
        .await;
        assert_eq!(
            resp.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "route name {bad:?} must be rejected with 400"
        );
    }

    // The registry is untouched: only the seed route remains.
    let resp = admin_get(&client, admin_addr, "/admin/routes").await;
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let routes: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        routes.as_array().map(Vec::len),
        Some(1),
        "no traversal route may have been registered: {routes}"
    );

    server.abort();
}
/// Raw-socket traversal test (issue #1083, G): `reqwest`/`url` normalise
/// `..` client-side, so the existing test never sent a real traversal. This
/// writes literal request lines — including encoded `..`, `%2f`, a backslash
/// and a NUL — straight to the socket, so the origin's own decoding is what is
/// under test. None may read outside the stream root.
#[tokio::test]
async fn raw_traversal_requests_never_read_outside_the_root() {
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
    wait_for_port(media_addr).await;
    let playlist = wait_until_live(&crate::support::http::client(), media_addr, "cam1").await;
    assert!(playlist.contains("#EXTINF:"));

    const RAW_PATHS: [&str; 6] = [
        "/cam1/../../etc/passwd",
        "/cam1/%2e%2e/%2e%2e/etc/passwd",
        "/cam1/..%2f..%2fetc%2fpasswd",
        "/cam1/..%5c..%5cetc%5cpasswd",
        "/cam1/%2e%2e%2f%2e%2e%2fetc%2fpasswd",
        "/cam1/seg-1-1.m4s%00/../../etc/passwd",
    ];

    for path in RAW_PATHS {
        let raw = raw_get(media_addr, path).await;
        // The status line's code and whether any file content leaked.
        assert!(
            !raw.contains("\r\n\r\nroot:"),
            "raw path {path:?} must never return /etc/passwd contents: {raw:?}"
        );
        let status_line = raw.lines().next().unwrap_or_default();
        let code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .unwrap_or_else(|| panic!("no status code in {status_line:?} for {path:?}"));
        assert!(
            (400..500).contains(&code),
            "raw path {path:?} must be a 4xx, got {code} ({status_line:?})"
        );
    }

    server.abort();
}
