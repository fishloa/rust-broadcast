//! User information a server puts in a redirect `Location` (or an RTSP `Content-Base`) is not the
//! caller's credentials: it never reaches a request URI, an action or a log line (#5164).

use broadcast_client::{Action, SourceKind};

use crate::support::hls_host::{Host as HttpHost, Reply};
use crate::support::rtsp_host::{BASE_URL, Host, MediaFixture, SETUP, Server, quiet_config};

const LEAKED_USER: &str = "leaked";
const LEAKED_PASSWORD: &str = "pw0rd";
const RTSP_LOCATION: &str = "rtsp://leaked:pw0rd@other.test:8554/live2/";
const RTSP_CLEAN: &str = "rtsp://other.test:8554/live2/";
const CONTENT_BASE: &str = "rtsp://leaked:pw0rd@cam.test/live/";

fn leaks(text: &str) -> bool {
    text.contains(LEAKED_USER) || text.contains(LEAKED_PASSWORD) || text.contains('@')
}

fn rtsp_leaks(host: &Host) -> Vec<String> {
    let mut found: Vec<String> = host
        .server
        .log
        .iter()
        .filter(|r| leaks(&r.uri))
        .map(|r| r.uri.clone())
        .collect();
    for action in &host.actions {
        if let Action::Send { bytes, .. } = action
            && leaks(&String::from_utf8_lossy(bytes))
        {
            found.push(format!("{action:?}"));
        }
    }
    found
}

#[test]
fn user_information_in_an_rtsp_redirect_stays_out_of_every_request() {
    let fixture = MediaFixture::load();
    let mut server = Server::new(&fixture.sdp);
    server.describe_status = Some(302);
    server.describe_location = Some(RTSP_LOCATION.to_string());
    let mut host = Host::new(BASE_URL, quiet_config(), server);
    host.connect();
    host.server.describe_status = None;
    host.server.describe_location = None;
    let conn = host.conn.expect("the redirect opens a connection");
    host.session.on_connected(conn);
    host.drain();
    assert!(
        host.server
            .log
            .iter()
            .any(|r| r.uri.starts_with(RTSP_CLEAN)),
        "the redirect was not followed: {:?}",
        host.server.log.iter().map(|r| &r.uri).collect::<Vec<_>>()
    );
    assert_eq!(rtsp_leaks(&host), Vec::<String>::new());
    assert!(host.server.count(SETUP) > 0);
}

#[test]
fn user_information_in_an_rtsp_content_base_stays_out_of_setup() {
    let fixture = MediaFixture::load();
    let mut server = Server::new(&fixture.sdp);
    server.content_base = Some(CONTENT_BASE.to_string());
    let mut host = Host::new(BASE_URL, quiet_config(), server);
    host.connect();
    assert!(
        host.server.count(SETUP) > 0,
        "no SETUP followed the DESCRIBE"
    );
    assert_eq!(rtsp_leaks(&host), Vec::<String>::new());
}

fn http_redirect(kind: SourceKind, url: &str, location: &str, clean: &str) {
    let mut config = test_harness::client::config();
    config.kind = kind;
    let mut host = HttpHost::new(url, config);
    host.route(url, vec![Reply::Redirect(location.to_string())]);
    host.route(clean, vec![Reply::Ok(Vec::new())]);
    host.collect();
    host.step();
    host.collect();
    let seen: Vec<&str> = host.seen.iter().map(|s| s.url.as_str()).collect();
    assert!(
        seen.iter().any(|u| *u == clean),
        "{kind:?}: the redirect was not followed to {clean}: {seen:?}"
    );
    assert!(
        seen.iter().all(|u| !leaks(u)),
        "{kind:?}: user information reached a request: {seen:?}"
    );
}

#[test]
fn user_information_in_an_http_redirect_stays_out_of_every_request() {
    let cases = [
        (
            SourceKind::TsHttp,
            "http://example.test/live.ts",
            "http://leaked:pw0rd@other.test/live.ts",
            "http://other.test/live.ts",
        ),
        (
            SourceKind::Hls,
            "http://example.test/index.m3u8",
            "http://leaked:pw0rd@other.test/index.m3u8",
            "http://other.test/index.m3u8",
        ),
        (
            SourceKind::Dash,
            "http://example.test/manifest.mpd",
            "http://leaked:pw0rd@other.test/manifest.mpd",
            "http://other.test/manifest.mpd",
        ),
        (
            SourceKind::Smooth,
            "http://example.test/Manifest",
            "http://leaked:pw0rd@other.test/Manifest",
            "http://other.test/Manifest",
        ),
    ];
    for (kind, url, location, clean) in cases {
        http_redirect(kind, url, location, clean);
    }
}
