//! The bytes a session sends and the events it gives in every RTSP scenario it has, pinned to what
//! `origin/main` did before RTSP 2.0 existed. A change to the 1.0 path, or a cargo feature that moves a byte of it, shows here.
//! `REGENERATE_RTSP_WIRE_GOLDEN=1` rewrites the file (never in CI).

use crate::support;

use std::fmt::Write as _;
use std::sync::OnceLock;

use broadcast_auth::{Credentials, Verifier};
use broadcast_client::{Action, Event};
use broadcast_core::stage::Instant;
use support::rtsp_host::{BASE_URL, Host, MediaFixture, SEC, Server, quiet_config};

const GOLDEN: &str = "golden/rtsp/broadcast-client-wire.txt";
const REGENERATE_ENV: &str = "REGENERATE_RTSP_WIRE_GOLDEN";
const USER: &str = "admin";
const PASSWORD: &str = "s3cret";
const REALM: &str = "cam";
const SOME_FRAMES: usize = 40;

fn fixture() -> &'static MediaFixture {
    static FIXTURE: OnceLock<MediaFixture> = OnceLock::new();
    FIXTURE.get_or_init(MediaFixture::load)
}

fn server() -> Server {
    Server::new(&fixture().sdp)
}

fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn frames() -> Vec<Vec<u8>> {
    fixture().frames().into_iter().take(SOME_FRAMES).collect()
}

/// The parts of a Digest header that are random.
const RANDOM: [&str; 4] = [" nonce=\"", "cnonce=\"", "response=\"", "opaque=\""];

fn masked(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = RANDOM
        .iter()
        .filter_map(|name| Some(rest.find(name)? + name.len()))
        .min()
    {
        out.push_str(&rest[..at]);
        out.push('*');
        rest = &rest[at..];
        rest = &rest[rest.find('"').expect("a closing quote")..];
    }
    out + rest
}

fn render_event(out: &mut String, event: &Event) {
    let Event::Sample { track, sample, .. } = event else {
        let _ = writeln!(out, "event {event:?}");
        return;
    };
    let _ = writeln!(
        out,
        "sample {} dts {:?} pts {:?} {} bytes, sync {}",
        track.value(),
        sample.timing.and_then(|t| t.dts()),
        sample.timing.and_then(|t| t.pts()),
        sample.data.len(),
        sample.flags.is_sync
    );
}

fn render(out: &mut String, name: &str, host: &mut Host) {
    let _ = writeln!(out, "## {name}");
    for action in &host.actions {
        match action {
            Action::Send { conn, bytes } => {
                let text = masked(&String::from_utf8_lossy(bytes))
                    .replace('\r', "\\r")
                    .replace('\n', "\\n");
                let _ = writeln!(out, "send {conn:?} {text}");
            }
            other => {
                let _ = writeln!(out, "{other:?}");
            }
        }
    }
    host.events();
    for event in &host.history {
        render_event(out, event);
    }
}

fn basic_server() -> Server {
    let mut s = server();
    s.auth = Some(
        Verifier::new(
            Credentials::Basic {
                username: USER.to_owned(),
                password: PASSWORD.to_owned(),
            },
            REALM,
        )
        .expect("OS random source"),
    );
    s
}

fn play_with_keepalives(out: &mut String) {
    let mut s = server();
    s.session_timeout = Some(40);
    s.options_public = Some("OPTIONS, GET_PARAMETER".to_owned());
    let mut host = Host::new(BASE_URL, quiet_config(), s);
    host.connect();
    host.deliver_all(&frames());
    host.advance_to(20 * SEC);
    host.advance_to(40 * SEC);
    host.session.close(ts(host.now));
    host.drain();
    render(
        out,
        "play, keep-alives with GET_PARAMETER, close",
        &mut host,
    );
}

fn options_keepalive(out: &mut String) {
    let mut s = server();
    s.session_timeout = Some(40);
    s.options_status = 405;
    let mut host = Host::new(BASE_URL, quiet_config(), s);
    host.connect();
    host.advance_to(20 * SEC);
    host.advance_to(40 * SEC);
    render(out, "play, keep-alives with OPTIONS refused", &mut host);
}

fn basic_auth(out: &mut String) {
    let mut host = Host::new(BASE_URL, quiet_config(), basic_server());
    host.connect();
    host.session
        .set_credentials(Credentials::new(USER, PASSWORD), ts(host.now))
        .expect("credentials");
    host.drain();
    host.deliver_all(&frames());
    render(out, "basic authentication", &mut host);
}

fn digest_auth(out: &mut String) {
    let verifier = Verifier::digest(
        USER,
        PASSWORD,
        REALM,
        broadcast_auth::DigestLimits::for_profile(broadcast_core::Profile::Headend),
        jiff::Timestamp::now,
    );
    let mut s = server();
    s.auth = Some(verifier.expect("OS random source"));
    s.session_timeout = Some(40);
    let mut host = Host::new(BASE_URL, quiet_config(), s);
    host.connect();
    host.session
        .set_credentials(Credentials::new(USER, PASSWORD), ts(host.now))
        .expect("credentials");
    host.drain();
    host.deliver_all(&frames());
    host.advance_to(20 * SEC);
    host.advance_to(40 * SEC);
    let conn = host.conn.expect("live");
    host.session.on_closed(conn, None, ts(host.now));
    host.drain();
    host.advance(10 * SEC);
    let conn = host.conn.expect("reconnected");
    host.session.on_connected(conn, ts(host.now));
    host.drain();
    host.session.close(ts(host.now));
    host.drain();
    render(out, "Digest, keep-alives, reconnect, close", &mut host);
}

fn a_401_that_closes(out: &mut String) {
    let mut host = Host::new(BASE_URL, quiet_config(), basic_server());
    host.connect();
    let conn = host.conn.expect("live");
    host.session.on_closed(conn, None, ts(host.now));
    host.drain();
    host.advance(60 * SEC);
    host.session
        .set_credentials(Credentials::new(USER, PASSWORD), ts(host.now))
        .expect("credentials");
    host.drain();
    let conn = host.conn.expect("connects with the credentials");
    host.session.on_connected(conn, ts(host.now));
    host.drain();
    render(out, "a 401 that closes the connection", &mut host);
}

fn wrong_credentials(out: &mut String) {
    let mut host = Host::new(BASE_URL, quiet_config(), basic_server());
    host.connect();
    host.session
        .set_credentials(Credentials::new(USER, "wrong"), ts(host.now))
        .expect("credentials");
    host.drain();
    render(out, "wrong credentials", &mut host);
}

fn redirect(out: &mut String) {
    let mut s = server();
    s.describe_status = Some(301);
    s.describe_location = Some("rtsp://other.test:8554/live2/".to_owned());
    let mut host = Host::new(BASE_URL, quiet_config(), s);
    host.drain();
    let conn = host.conn.expect("a connection");
    host.session.on_connected(conn, ts(host.now));
    host.drain();
    host.server.describe_status = None;
    let conn = host.conn.expect("the redirect's connection");
    host.session.on_connected(conn, ts(host.now));
    host.drain();
    render(out, "301 redirect", &mut host);
}

fn refused_setup(out: &mut String) {
    let mut s = server();
    s.setup_refuse.push((1, 461));
    let mut host = Host::new(BASE_URL, test_harness::client::config(), s);
    host.connect();
    host.deliver_all(&frames());
    render(out, "one SETUP refused", &mut host);
}

fn server_closes_then_reconnects(out: &mut String) {
    let mut host = Host::new(BASE_URL, test_harness::client::config(), server());
    host.connect();
    host.deliver_all(&frames());
    let conn = host.conn.expect("live");
    host.session.on_closed(conn, None, ts(host.now));
    host.drain();
    host.advance(10 * SEC);
    let conn = host.conn.expect("reconnected");
    host.session.on_connected(conn, ts(host.now));
    host.drain();
    host.deliver_all(&frames());
    render(out, "server closes, reconnect, play again", &mut host);
}

fn describe_not_found(out: &mut String) {
    let mut s = server();
    s.describe_status = Some(404);
    let mut host = Host::new(BASE_URL, test_harness::client::config(), s);
    host.connect();
    for step in 1..=4 {
        host.advance(10 * SEC * step);
        if let Some(conn) = host.conn {
            host.session.on_connected(conn, ts(host.now));
            host.drain();
        }
    }
    render(out, "404 on DESCRIBE, backoff", &mut host);
}

fn stall(out: &mut String) {
    let mut host = Host::new(BASE_URL, test_harness::client::config(), server());
    host.connect();
    host.deliver_all(&frames());
    for step in 1..=8 {
        host.advance_to(host.now + 5 * SEC * step);
    }
    render(out, "stall, TEARDOWN and reconnect", &mut host);
}

fn silent_server(out: &mut String) {
    let mut host = Host::new(BASE_URL, test_harness::client::config(), server());
    host.silent = true;
    host.connect();
    for _ in 0..6 {
        host.advance(10 * SEC);
    }
    render(out, "silent server, start timeout", &mut host);
}

fn tls_scheme(out: &mut String) {
    let mut host = Host::new(
        "rtsps://cam.test/live/",
        test_harness::client::config(),
        server(),
    );
    host.connect();
    host.deliver_all(&frames());
    render(out, "rtsps", &mut host);
}

fn chunked(out: &mut String) {
    let mut host = Host::new(BASE_URL, test_harness::client::config(), server());
    host.chunking = support::rtsp_host::Chunking::Cycle(vec![1, 7, 3]);
    host.connect();
    host.deliver_all(&frames());
    render(out, "answers cut into pieces", &mut host);
}

fn transcript() -> String {
    let mut out = String::new();
    play_with_keepalives(&mut out);
    options_keepalive(&mut out);
    basic_auth(&mut out);
    digest_auth(&mut out);
    a_401_that_closes(&mut out);
    wrong_credentials(&mut out);
    redirect(&mut out);
    refused_setup(&mut out);
    server_closes_then_reconnects(&mut out);
    describe_not_found(&mut out);
    stall(&mut out);
    silent_server(&mut out);
    tls_scheme(&mut out);
    chunked(&mut out);
    out
}

#[test]
fn what_rtsp_1_0_sends_and_tells_is_what_origin_main_did() {
    let rendered = transcript();
    let path = test_fixtures::path(GOLDEN);
    if std::env::var(REGENERATE_ENV).ok().as_deref() == Some("1") {
        assert!(
            std::env::var("CI").is_err(),
            "refuse to regenerate a golden in CI"
        );
        std::fs::write(&path, &rendered).expect("write the golden");
        return;
    }
    let expected = std::fs::read_to_string(&path).expect("read the golden");
    assert_eq!(rendered, expected, "{GOLDEN} differs");
}
