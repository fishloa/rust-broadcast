//! User information a server puts in a redirect `Location` (or an RTSP `Content-Base`) is not the
//! caller's credentials: it never reaches a request URI, an action or a log line (#5164).

use broadcast_client::{Action, Event, SourceKind};

use crate::support::hls_host::{Host as HttpHost, Reply};
use crate::support::rtsp_host::{
    BASE_URL, Host, MediaFixture, SETUP, Server, quiet_config, samples_of,
};

const LEAKED_USER: &str = "leaked";
const LEAKED_PASSWORD: &str = "pw0rd";
const RTSP_LOCATION: &str = "rtsp://leaked:pw0rd@other.test:8554/live2/";
const RTSP_CLEAN: &str = "rtsp://other.test:8554/live2/";
const CONTENT_BASE: &str = "rtsp://leaked:pw0rd@cam.test/live/";

const SPELLINGS: [&str; 3] = ["leaked:pw0rd@", ":pw0rd@", "leaked@"];

thread_local! {
    static SPELLING: std::cell::Cell<&'static str> = const { std::cell::Cell::new(SPELLINGS[0]) };
}

fn every_spelling(test: fn()) {
    for spelling in SPELLINGS {
        SPELLING.with(|s| s.set(spelling));
        test();
    }
}

fn u(text: &str) -> &'static str {
    let spelling = SPELLING.with(std::cell::Cell::get);
    Box::leak(text.replace("leaked:pw0rd@", spelling).into_boxed_str())
}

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
fn user_information_in_an_rtsp_redirect_stays_out_of_every_request_every_spelling() {
    every_spelling(user_information_in_an_rtsp_redirect_stays_out_of_every_request);
}

fn user_information_in_an_rtsp_redirect_stays_out_of_every_request() {
    let fixture = MediaFixture::load();
    let mut server = Server::new(&fixture.sdp);
    server.describe_status = Some(302);
    server.describe_location = Some(u(RTSP_LOCATION).to_string());
    let mut host = Host::new(BASE_URL, quiet_config(), server);
    host.connect();
    host.server.describe_status = None;
    host.server.describe_location = None;
    let conn = host.conn.expect("the redirect opens a connection");
    host.session
        .on_connected(conn, broadcast_core::stage::Instant::from_micros(host.now));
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
fn user_information_in_an_rtsp_content_base_stays_out_of_setup_every_spelling() {
    every_spelling(user_information_in_an_rtsp_content_base_stays_out_of_setup);
}

fn user_information_in_an_rtsp_content_base_stays_out_of_setup() {
    let fixture = MediaFixture::load();
    let mut server = Server::new(&fixture.sdp);
    server.content_base = Some(u(CONTENT_BASE).to_string());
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
        seen.contains(&clean),
        "{kind:?}: the redirect was not followed to {clean}: {seen:?}"
    );
    assert!(
        seen.iter().all(|u| !leaks(u)),
        "{kind:?}: user information reached a request: {seen:?}"
    );
}

#[test]
fn user_information_in_an_http_redirect_stays_out_of_every_request_every_spelling() {
    every_spelling(user_information_in_an_http_redirect_stays_out_of_every_request);
}

fn user_information_in_an_http_redirect_stays_out_of_every_request() {
    let cases = [
        (
            SourceKind::TsHttp,
            "http://example.test/live.ts",
            u("http://leaked:pw0rd@other.test/live.ts"),
            "http://other.test/live.ts",
        ),
        (
            SourceKind::Hls,
            "http://example.test/index.m3u8",
            u("http://leaked:pw0rd@other.test/index.m3u8"),
            "http://other.test/index.m3u8",
        ),
        (
            SourceKind::Dash,
            "http://example.test/manifest.mpd",
            u("http://leaked:pw0rd@other.test/manifest.mpd"),
            "http://other.test/manifest.mpd",
        ),
        (
            SourceKind::Smooth,
            "http://example.test/Manifest",
            u("http://leaked:pw0rd@other.test/Manifest"),
            "http://other.test/Manifest",
        ),
    ];
    for (kind, url, location, clean) in cases {
        http_redirect(kind, url, location, clean);
    }
}

const HLS_URL: &str = "http://o.test/i.m3u8";
const MASTER_URL: &str = "http://o.test/master.m3u8";
const MPD_URL: &str = "http://dash.test/segmentlist/list.mpd";
const RUN_STEPS: usize = 400;

fn media_playlist(lines: &str) -> Vec<u8> {
    format!("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:4\n{lines}").into_bytes()
}

/// The bodies the origin serves, by URL.
type Routes = Vec<(String, Vec<u8>)>;

/// Everything a session asked for and told the host while the origin answers from `routes`.
fn asked_and_told(kind: SourceKind, url: &str, routes: Routes) -> Vec<String> {
    let mut config = test_harness::client::config();
    config.kind = kind;
    config.auto_select_audio = true;
    let mut host = HttpHost::new(url, config);
    for (route, body) in routes {
        host.ok(&route, body);
    }
    for _ in 0..RUN_STEPS {
        if !host.step() {
            break;
        }
    }
    host.collect();
    host.seen
        .iter()
        .map(|s| s.url.clone())
        .chain(
            host.events
                .iter()
                .filter(|e| matches!(e, Event::Variants(_)))
                .map(|e| format!("{e:?}")),
        )
        .collect()
}

#[test]
fn user_information_in_a_playlist_or_manifest_stays_out_of_every_request_every_spelling() {
    every_spelling(user_information_in_a_playlist_or_manifest_stays_out_of_every_request);
}

fn user_information_in_a_playlist_or_manifest_stays_out_of_every_request() {
    let segment = test_fixtures::read("ts/h264-aac.ts");
    let dash = |name: &str| test_fixtures::read(&format!("dash/segmentlist/{name}"));
    let mpd = String::from_utf8(dash("list.mpd")).expect("an MPD is text");
    let period = mpd.find("<Period").expect("the MPD has a Period");
    let mpd_with_base = format!(
        "{}<BaseURL>{}dash.test/segmentlist/</BaseURL>{}",
        &mpd[..period],
        u("http://leaked:pw0rd@"),
        &mpd[period..]
    );
    let hls = |lines: &str| vec![(HLS_URL.to_string(), media_playlist(lines))];
    let cases: Vec<(&str, SourceKind, &str, Routes, &str)> = vec![
        (
            "HLS segment",
            SourceKind::Hls,
            HLS_URL,
            [
                hls(u(
                    "#EXTINF:4,\nhttp://leaked:pw0rd@o.test/s.ts\n#EXT-X-ENDLIST\n",
                )),
                vec![("http://o.test/s.ts".to_string(), segment)],
            ]
            .concat(),
            "http://o.test/s.ts",
        ),
        (
            "HLS key",
            SourceKind::Hls,
            HLS_URL,
            hls(u(
                "#EXT-X-KEY:METHOD=AES-128,URI=\"http://leaked:pw0rd@o.test/k.bin\"\n\
                 #EXTINF:4,\ns.ts\n#EXT-X-ENDLIST\n",
            )),
            "http://o.test/k.bin",
        ),
        (
            "HLS map",
            SourceKind::Hls,
            HLS_URL,
            hls(u(
                "#EXT-X-MAP:URI=\"http://leaked:pw0rd@o.test/init.mp4\"\n\
                 #EXTINF:4,\ns.m4s\n#EXT-X-ENDLIST\n",
            )),
            "http://o.test/init.mp4",
        ),
        (
            "HLS part",
            SourceKind::Hls,
            HLS_URL,
            hls(u(
                "#EXT-X-PART-INF:PART-TARGET=1.0\n#EXT-X-SERVER-CONTROL:PART-HOLD-BACK=3.0\n\
                 #EXT-X-PART:DURATION=1.0,URI=\"http://leaked:pw0rd@o.test/p.ts\",INDEPENDENT=YES\n",
            )),
            "http://o.test/p.ts",
        ),
        (
            "HLS variant and rendition",
            SourceKind::Hls,
            MASTER_URL,
            vec![(
                MASTER_URL.to_string(),
                u(
                    "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"en\",DEFAULT=YES,\
                  AUTOSELECT=YES,URI=\"http://leaked:pw0rd@o.test/a.m3u8\"\n\
                  #EXT-X-STREAM-INF:BANDWIDTH=1000,AUDIO=\"a\"\n\
                  http://leaked:pw0rd@o.test/v.m3u8\n",
                )
                .as_bytes()
                .to_vec(),
            )],
            "http://o.test/a.m3u8",
        ),
        (
            "DASH BaseURL",
            SourceKind::Dash,
            MPD_URL,
            ["init-0.m4s", "init-1.m4s", "seg-0-001.m4s", "seg-1-001.m4s"]
                .map(|name| (format!("http://dash.test/segmentlist/{name}"), dash(name)))
                .into_iter()
                .chain([(MPD_URL.to_string(), mpd_with_base.into_bytes())])
                .collect(),
            "http://dash.test/segmentlist/init-0.m4s",
        ),
    ];
    for (name, kind, url, routes, wanted) in cases {
        let seen = asked_and_told(kind, url, routes);
        assert!(
            seen.iter().any(|u| u == wanted),
            "{name}: {wanted} was not requested: {seen:?}"
        );
        if kind == SourceKind::Dash || url == MASTER_URL {
            assert!(
                seen.iter().any(|told| told.starts_with("Variants")),
                "{name}: no variants were announced"
            );
        }
        assert!(
            seen.iter().all(|u| !leaks(u)),
            "{name}: user information got out: {seen:?}"
        );
    }
}

#[test]
fn user_information_in_an_absolute_control_url_stays_out_of_setup_and_play_every_spelling() {
    every_spelling(user_information_in_an_absolute_control_url_stays_out_of_setup_and_play);
}

fn user_information_in_an_absolute_control_url_stays_out_of_setup_and_play() {
    let fixture = MediaFixture::load();
    let sdp = fixture
        .sdp
        .replace(
            "a=control:trackID=",
            u("a=control:rtsp://leaked:pw0rd@cam.test/live/trackID="),
        )
        .replacen(
            "m=",
            u("a=control:rtsp://leaked:pw0rd@cam.test/live/\r\nm="),
            1,
        );
    let mut host = Host::new(BASE_URL, quiet_config(), Server::new(&sdp));
    host.connect();
    host.deliver_all(&fixture.frames()[..60]);
    assert!(!samples_of(&host.events()).is_empty());
    host.session
        .close(broadcast_core::stage::Instant::from_micros(host.now));
    host.drain();
    let uris: Vec<&str> = host.server.log.iter().map(|r| r.uri.as_str()).collect();
    for wanted in [
        "rtsp://cam.test/live/trackID=1",
        "rtsp://cam.test/live/trackID=2",
        "rtsp://cam.test/live/",
    ] {
        assert!(uris.contains(&wanted), "{wanted} is missing: {uris:?}");
    }
    assert_eq!(rtsp_leaks(&host), Vec::<String>::new());
}
#[test]
fn user_information_in_an_rtsp_2_0_redirect_stays_out_of_every_request_every_spelling() {
    every_spelling(user_information_in_an_rtsp_2_0_redirect_stays_out_of_every_request);
}
fn user_information_in_an_rtsp_2_0_redirect_stays_out_of_every_request() {
    use crate::support::rtsp_script::{Player, Reply, Request, SEC, URL, V2, fixture, ok, status};
    use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};

    let (sdp, _) = fixture();
    let sdp = sdp.replace(
        "a=control:trackID=",
        u("a=control:rtsp://leaked:pw0rd@b.test:8554/live2/trackID="),
    );
    let config = quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp2Only(
        Rtsp2Settings::preset(broadcast_core::Profile::Device),
    ));
    let mut server = |r: &Request| {
        Reply::from(if r.is("DESCRIBE") && r.host == "a.test" {
            status(
                V2,
                302,
                r,
                u("Location: rtsp://leaked:pw0rd@b.test:8554/live2\r\n"),
            )
        } else {
            ok(V2, r, &sdp)
        })
    };
    let mut player = Player::new(config, URL);
    player.drain(&mut server);
    player.run(SEC, &mut server);
    assert!(
        player
            .log
            .iter()
            .any(|r| r.host == "b.test" && r.is("SETUP")),
        "the redirect was not followed"
    );
    let leaked: Vec<&str> = player
        .log
        .iter()
        .map(|r| r.head.as_str())
        .filter(|head| leaks(head))
        .collect();
    assert_eq!(leaked, Vec::<&str>::new());
    assert!(!leaks(&format!("{:?}", player.events)));
}
