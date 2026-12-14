use super::*;

/// Test 8: an unauthenticated admin request -> `401`, and the mutation did
/// not happen.
#[tokio::test]
async fn unauthenticated_admin_request_is_unauthorized_and_no_mutation() {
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

    // No `Authorization` header at all.
    let unauth = admin_json(
        &client,
        admin_addr,
        reqwest::Method::POST,
        "/admin/routes",
        None,
        Some(route_json(&instant_route("sneaky"))),
    )
    .await;
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    // A GET (with valid auth) proves the sneaky route was never added.
    let list = admin_get(&client, admin_addr, "/admin/routes")
        .await
        .json::<serde_json::Value>()
        .await
        .expect("route list");
    let names: Vec<&str> = list
        .as_array()
        .expect("route list is an array")
        .iter()
        .map(|r| r["name"].as_str().expect("route name"))
        .collect();
    assert_eq!(
        names,
        vec!["cam1"],
        "the unauthenticated POST must not have mutated the route set"
    );

    // Wrong (but present) token also 401s.
    let wrong_token = admin_json(
        &client,
        admin_addr,
        reqwest::Method::GET,
        "/admin/routes",
        Some("wrong-token"),
        None,
    )
    .await;
    assert_eq!(wrong_token.status(), reqwest::StatusCode::UNAUTHORIZED);

    server.abort();
}
/// A malformed `Authorization` header is a bad request (the challenge cannot
/// answer it), not merely unauthorized: answering 401 would tell a broken
/// client to retry credentials that were never parseable.
#[tokio::test]
async fn malformed_basic_authorization_is_bad_request() {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let mut config = admin_config(media_addr, admin_addr, vec![instant_route("keep")]);
    config.admin = Some(AdminSpec::new(
        admin_addr.to_string(),
        OutputAuthSpec::Basic {
            username: "admin".to_string(),
            password: "secret".to_string(),
        },
    ));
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
    let url = format!("http://{admin_addr}/admin/routes");

    let malformed = client
        .get(&url)
        .header(reqwest::header::AUTHORIZATION, "Basic YWRtaW46c2VjcmV0")
        .header(reqwest::header::AUTHORIZATION, "Basic YWRtaW46c2VjcmV0")
        .send()
        .await
        .expect("admin request");
    assert_eq!(malformed.status(), reqwest::StatusCode::BAD_REQUEST);

    let missing = client.get(&url).send().await.expect("admin request");
    assert_eq!(missing.status(), reqwest::StatusCode::UNAUTHORIZED);

    server.abort();
}
