//! The HTTP layer of a DASH `Session`: credentials, cookies and extra headers on every request
//! class (MPD, `UTCTiming`, init, index, segment) scoped to the session origin, redirects, `Range`,
//! `Retry-After`, timeouts and the credential wait.

use crate::support::dash_common;
use crate::support::dash_sim;

use broadcast_auth::Credentials;
use broadcast_client::{Config, ConnId, ErrorKind, Event, Status};
use broadcast_core::stage::Instant;
use dash_common::loopback::{Origin, Sig, oracle};
use dash_common::synth::{Addressing, MPD_URL, Synth};
use dash_common::world::{MICROS, World};
use dash_sim::{Answer, Backend, DashSim, Logged, SEC, StaticBackend, WorldBackend};

/// The harness's microsecond clock as the session's `now`.
fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

const HOST: &str = "http://dash.test";
const MANIFEST: &str = "manifest.mpd";
const SIDX: &str = "ondemand-sidx/ondemand.mpd";
const AST_US: i64 = 1_700_000_000 * MICROS;
const UTC_URL: &str = "http://utc.test/xsdate";

fn url_of(rel: &str) -> String {
    format!("{HOST}/{rel}")
}

fn cdn_origin() -> Origin {
    Origin::new().mount("cdn.test", "")
}

fn with_cdn(rel: &str, config: Config) -> DashSim {
    let text = test_fixtures::read_to_string(&format!("dash/{rel}")).replacen(
        "<Period",
        "<BaseURL>http://cdn.test/</BaseURL><Period",
        1,
    );
    let url = url_of(rel);
    DashSim::new(
        &url,
        config,
        World::new(AST_US),
        Box::new(StaticBackend(cdn_origin().doc(&url, text.into_bytes()))),
    )
}

fn secured() -> Config {
    let mut config = test_harness::client::config();
    config.extra_headers = vec![("X-Probe".into(), "1".into())];
    config.initial_cookies = vec![("sid".into(), "7".into())];
    config
}

fn carries_all(l: &Logged) -> bool {
    l.header("authorization") == Some("Bearer tok")
        && l.header("cookie").is_some_and(|c| c.contains("sid=7"))
        && l.header("x-probe") == Some("1")
}

fn carries_none(l: &Logged) -> bool {
    l.header("authorization").is_none()
        && l.header("cookie").is_none()
        && l.header("x-probe").is_none()
}

fn live_with_utc(url: &'static str, config: Config) -> DashSim {
    let synth = Synth::new(AST_US, Addressing::Number).with_utc("http-xsdate", url);
    DashSim::new(
        MPD_URL,
        config,
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(WorldBackend(synth)),
    )
}

struct Rewrite<B: Backend> {
    inner: B,
    from: &'static str,
    to: &'static str,
}

impl<B: Backend> Backend for Rewrite<B> {
    fn serve(&mut self, at: i64, req: &Logged) -> Answer {
        let mut r = req.clone();
        if let Some(rest) = req.url.strip_prefix(self.from) {
            r.url = format!("{}{rest}", self.to);
        }
        self.inner.serve(at, &r)
    }
}

fn whole(rel: &str) -> Vec<Sig> {
    oracle(&[rel]).remove(0)
}

#[test]
fn credentials_cookies_and_headers_reach_every_request_class_on_the_session_origin() {
    let mut sim = DashSim::static_origin(&url_of(SIDX), secured());
    sim.session
        .set_credentials(Credentials::bearer("tok"), ts(0))
        .unwrap();
    sim.run_to_terminal(120 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    let mpd = sim.log.iter().filter(|l| l.is_mpd()).count();
    let ranged = sim.log.iter().filter(|l| l.byte_range.is_some()).count();
    assert_eq!(
        (mpd, ranged),
        (1, 16),
        "one MPD; init + sidx + 6 subsegments for each of two Representations"
    );
    assert!(
        sim.log.iter().all(carries_all),
        "{:?}",
        sim.log.iter().find(|l| !carries_all(l))
    );
}

#[test]
fn a_utc_server_and_a_cdn_on_other_origins_receive_nothing_the_session_origin_does() {
    let mut sim = live_with_utc(UTC_URL, secured());
    sim.session
        .set_credentials(Credentials::bearer("tok"), ts(0))
        .unwrap();
    sim.run_for(15 * SEC);
    let utc: Vec<&Logged> = sim
        .log
        .iter()
        .filter(|l| l.url.starts_with("http://utc.test/"))
        .collect();
    let own: Vec<&Logged> = sim
        .log
        .iter()
        .filter(|l| l.url.starts_with("http://dash.test/"))
        .collect();
    assert!(!utc.is_empty() && !own.is_empty());
    assert!(utc.iter().all(|l| carries_none(l)), "{utc:?}");
    assert!(own.iter().all(|l| carries_all(l)));
    assert!(sim.fatal().is_none());

    let mut sim = with_cdn(MANIFEST, secured());
    sim.session
        .set_credentials(Credentials::bearer("tok"), ts(0))
        .unwrap();
    sim.run_to_terminal(60 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    let cdn: Vec<&Logged> = sim
        .log
        .iter()
        .filter(|l| l.url.starts_with("http://cdn.test/"))
        .collect();
    assert!(cdn.len() >= 9);
    assert!(cdn.iter().all(|l| carries_none(l)));
    assert!(sim.log.iter().filter(|l| l.is_mpd()).all(carries_all));
}

#[test]
fn a_utc_server_on_the_session_origin_gets_the_credentials_too() {
    let synth = Synth::new(AST_US, Addressing::Number)
        .with_utc("http-xsdate", "http://dash.test/live/utc/xsdate");
    let backend = Rewrite {
        inner: WorldBackend(synth),
        from: "http://dash.test/live/utc/",
        to: "http://utc.test/",
    };
    let mut sim = DashSim::new(
        MPD_URL,
        secured(),
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(backend),
    );
    sim.session
        .set_credentials(Credentials::bearer("tok"), ts(0))
        .unwrap();
    sim.run_for(15 * SEC);
    let utc: Vec<&Logged> = sim
        .log
        .iter()
        .filter(|l| l.url.contains("/live/utc/"))
        .collect();
    assert!(!utc.is_empty());
    assert!(utc.iter().all(|l| carries_all(l)), "{utc:?}");
}

#[test]
fn a_utc_server_on_the_session_origin_gets_no_credentials_when_the_session_is_told_not_to() {
    let synth = Synth::new(AST_US, Addressing::Number)
        .with_utc("http-xsdate", "http://dash.test/live/utc/xsdate");
    let backend = Rewrite {
        inner: WorldBackend(synth),
        from: "http://dash.test/live/utc/",
        to: "http://dash.test/live/utc/",
    };
    let mut config = secured();
    config.utc_timing_credentials = false;
    let mut sim = DashSim::new(
        MPD_URL,
        config,
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(backend),
    );
    sim.session
        .set_credentials(Credentials::bearer("tok"), ts(0))
        .unwrap();
    sim.run_for(15 * SEC);
    let utc: Vec<&Logged> = sim
        .log
        .iter()
        .filter(|l| l.url.contains("/live/utc/"))
        .collect();
    assert!(!utc.is_empty());
    assert!(
        utc.iter().all(|l| l.header("authorization").is_none()
            && l.header("cookie").is_none()
            && l.header("x-probe") == Some("1")),
        "only the credential headers are stripped: {utc:?}"
    );
    let media: Vec<&Logged> = sim
        .log
        .iter()
        .filter(|l| !l.url.contains("/live/utc/"))
        .collect();
    assert!(media.iter().any(|l| l.header("authorization").is_some()));
}

#[test]
fn a_401_waits_for_credentials_and_replays_the_parked_request() {
    struct Gate(StaticBackend);
    impl Backend for Gate {
        fn serve(&mut self, at: i64, req: &Logged) -> Answer {
            if req.header("authorization").is_none() {
                return Answer::status_with(
                    401,
                    crate::support::headers(&[("WWW-Authenticate", "Basic realm=\"r\"")]),
                );
            }
            self.0.serve(at, req)
        }
    }
    let mut sim = DashSim::new(
        &url_of(MANIFEST),
        test_harness::client::config(),
        World::new(AST_US),
        Box::new(Gate(StaticBackend(Origin::new()))),
    );
    sim.run_for(30 * SEC);
    assert!(
        sim.events
            .iter()
            .any(|e| matches!(e, Event::AuthRequired { .. })),
        "{:?}",
        sim.events
    );
    assert!(sim.statuses().contains(&Status::WaitingForCredentials));
    let waiting = sim.log.len();
    sim.run_for(60 * SEC);
    assert_eq!(sim.log.len(), waiting, "no request is made while waiting");
    sim.session
        .set_credentials(Credentials::new("u", "p"), ts(0))
        .unwrap();
    sim.run_to_terminal(120 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    let mpd = sim.log.iter().filter(|l| l.is_mpd()).collect::<Vec<_>>();
    assert!(
        mpd.last()
            .unwrap()
            .header("authorization")
            .unwrap()
            .starts_with("Basic ")
    );
}

#[test]
fn a_403_is_reported_and_the_request_is_retried() {
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), test_harness::client::config());
    let mut first = true;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if req.url.ends_with("chunk-stream0-00002.m4s") && first {
            first = false;
            return Some(Answer::status(403));
        }
        None
    }));
    sim.run_to_terminal(120 * SEC);
    assert!(sim.ended());
    assert_eq!(
        sim.count(|e| matches!(e, Event::Forbidden { status } if status.as_u16() == 403)),
        1
    );
    assert_eq!(sim.requests_to("chunk-stream0-00002").len(), 2);
}

#[test]
fn an_mpd_redirect_moves_the_base_for_every_relative_reference() {
    let old = url_of("old/manifest.mpd");
    let mut sim = DashSim::new(
        &old,
        test_harness::client::config(),
        World::new(AST_US),
        Box::new(StaticBackend(Origin::new())),
    );
    sim.fault = Some(Box::new(|req: &Logged, _| {
        (req.url == "http://dash.test/old/manifest.mpd")
            .then(|| Answer::Redirect("http://dash.test/manifest.mpd".into()))
    }));
    sim.run_to_terminal(60 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    assert!(
        sim.log
            .iter()
            .all(|l| !l.url.contains("/old/chunk") && !l.url.contains("/old/init")),
        "segments resolve against the redirect target"
    );
    assert_eq!(sim.log.iter().filter(|l| l.is_mpd()).count(), 2);
    let first = sim.log.iter().find(|l| l.is_mpd()).unwrap().conn;
    assert!(
        sim.closes.contains(&first),
        "the redirected connection is closed"
    );
}

#[test]
fn a_segment_redirect_to_a_cdn_is_followed_without_credentials() {
    let mut config = secured();
    config.max_redirects = 3;
    let origin = cdn_origin();
    let mut sim = DashSim::new(
        &url_of(MANIFEST),
        config,
        World::new(AST_US),
        Box::new(StaticBackend(origin)),
    );
    sim.session
        .set_credentials(Credentials::bearer("tok"), ts(0))
        .unwrap();
    sim.fault = Some(Box::new(|req: &Logged, _| {
        (req.url == "http://dash.test/chunk-stream0-00002.m4s")
            .then(|| Answer::Redirect("http://cdn.test/chunk-stream0-00002.m4s".into()))
    }));
    sim.run_to_terminal(60 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    let hop = sim.requests_to("http://cdn.test/chunk-stream0-00002.m4s");
    assert_eq!(hop.len(), 1);
    assert!(carries_none(hop[0]));
    let origin_leg = sim.requests_to("http://dash.test/chunk-stream0-00002.m4s");
    assert!(carries_all(origin_leg[0]));
}

#[test]
fn a_redirect_loop_is_bounded_per_attempt_and_ends_as_a_failed_segment() {
    let mut config = test_harness::client::config();
    config.max_redirects = 2;
    config.max_segment_failures = 2;
    let mut sim = DashSim::new(
        &url_of(MANIFEST),
        config,
        World::new(AST_US),
        Box::new(StaticBackend(Origin::new())),
    );
    sim.fault = Some(Box::new(|req: &Logged, _| {
        req.url
            .ends_with("chunk-stream0-00001.m4s")
            .then(|| Answer::Redirect(req.url.clone()))
    }));
    sim.run_to_terminal(120 * SEC);
    assert_eq!(
        sim.fatal(),
        Some(ErrorKind::SegmentFetchFailed { status: None })
    );
    let hops = sim.requests_to("chunk-stream0-00001").len();
    assert_eq!(
        hops,
        2 * (1 + 2),
        "two attempts of one request and two redirects each"
    );
}

#[test]
fn no_redirects_allowed_fails_an_mpd_redirect_and_retries_it() {
    let mut config = test_harness::client::config();
    config.max_redirects = 0;
    let mut sim = DashSim::new(
        &url_of("old/manifest.mpd"),
        config,
        World::new(AST_US),
        Box::new(StaticBackend(Origin::new())),
    );
    sim.fault = Some(Box::new(|req: &Logged, _| {
        req.is_mpd()
            .then(|| Answer::Redirect("http://dash.test/manifest.mpd".into()))
    }));
    sim.run_for(30 * SEC);
    assert_eq!(sim.count(|e| matches!(e, Event::Sample { .. })), 0);
    assert!(sim.log.iter().filter(|l| l.is_mpd()).count() >= 3);
    assert!(sim.fatal().is_none());
}

#[test]
fn a_hung_segment_is_closed_at_the_segment_timeout_and_requested_again() {
    let mut config = test_harness::client::config();
    config.segment_timeout = std::time::Duration::from_secs(3);
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), config);
    let mut hung = false;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if req.url.ends_with("chunk-stream1-00002.m4s") && !hung {
            hung = true;
            return Some(Answer::Hang);
        }
        None
    }));
    sim.run_to_terminal(120 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    let reqs = sim.requests_to("chunk-stream1-00002");
    assert_eq!(reqs.len(), 2);
    assert!(
        sim.closes.contains(&reqs[0].conn),
        "the hung connection was closed"
    );
    let gap = reqs[1].send_elapsed_us - reqs[0].send_elapsed_us;
    assert!(
        (3 * SEC..=7 * SEC).contains(&gap),
        "retried after the 3 s segment timeout and one backoff step, not the 20 s manifest timeout: {gap} us"
    );
}

#[test]
fn a_whole_file_answer_to_a_ranged_request_is_sliced_and_a_wrong_range_is_a_failure() {
    let mut sim = DashSim::static_origin(&url_of(SIDX), test_harness::client::config());
    sim.fault = Some(Box::new(|req: &Logged, _| {
        req.byte_range.map(|_| {
            let file = if req.url.contains("/a_") {
                "a_dashinit.mp4"
            } else {
                "v_dashinit.mp4"
            };
            Answer::ok(test_fixtures::read(&format!("dash/ondemand-sidx/{file}")))
        })
    }));
    sim.run_to_terminal(120 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    dash_sim::assert_samples_equal_oracle(
        &sim,
        &[
            whole("ondemand-sidx/v_dashinit.mp4"),
            whole("ondemand-sidx/a_dashinit.mp4"),
        ],
    );

    let mut sim = DashSim::static_origin(&url_of(SIDX), test_harness::client::config());
    let mut once = true;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if req.byte_range.is_some() && once {
            once = false;
            return Some(Answer::Full {
                status: http::StatusCode::PARTIAL_CONTENT,
                headers: crate::support::headers(&[("Content-Range", "bytes 0-1/*")]),
                body: vec![0, 1],
            });
        }
        None
    }));
    sim.run_to_terminal(120 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    assert!(
        sim.statuses()
            .iter()
            .any(|s| matches!(s, Status::Reconnecting { attempt: 1 }))
    );
}

#[test]
fn retry_after_sets_the_wait_for_a_429_and_cookies_from_the_mpd_are_kept() {
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), test_harness::client::config());
    let mut hits = 0;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if req.is_mpd() {
            let text = test_fixtures::read(&format!("dash/{MANIFEST}"));
            return Some(Answer::ok(text).with_header("Set-Cookie", "sid=abc; Path=/"));
        }
        if req.url.ends_with("chunk-stream0-00003.m4s") {
            hits += 1;
            return match hits {
                1 => Some(Answer::status_with(
                    429,
                    crate::support::headers(&[("Retry-After", "9")]),
                )),
                2 => Some(Answer::ok(vec![0x5a; 3000])),
                _ => None,
            };
        }
        None
    }));
    sim.run_to_terminal(120 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    let reqs = sim.requests_to("chunk-stream0-00003");
    assert_eq!(reqs.len(), 3);
    let gaps: Vec<u64> = reqs
        .windows(2)
        .map(|w| (w[1].send_elapsed_us - w[0].send_elapsed_us) / SEC)
        .collect();
    assert_eq!(gaps[0], 9, "Retry-After 9 s for the 429");
    assert!(
        (3..=4).contains(&gaps[1]),
        "the junk body that follows carries no Retry-After, so the second backoff step (4 s, jittered below it) applies: {gaps:?}"
    );
    assert!(
        sim.log
            .iter()
            .skip(1)
            .all(|l| l.header("cookie") == Some("sid=abc")),
        "the MPD's cookie rides on every later request"
    );
    assert!(
        sim.session
            .cookies()
            .iter()
            .any(|(k, v)| k == "sid" && v == "abc")
    );
}

#[test]
fn a_whole_file_answer_too_short_for_the_range_is_a_failure_and_data_before_the_head_is_ignored() {
    let mut sim = DashSim::static_origin(&url_of(SIDX), test_harness::client::config());
    let mut once = true;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if req.byte_range.is_some() && once {
            once = false;
            return Some(Answer::ok(vec![0u8; 10]));
        }
        None
    }));
    sim.run_to_terminal(120 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    assert!(
        sim.statuses()
            .iter()
            .any(|s| matches!(s, Status::Reconnecting { attempt: 1 }))
    );
    dash_sim::assert_samples_equal_oracle(
        &sim,
        &[
            whole("ondemand-sidx/v_dashinit.mp4"),
            whole("ondemand-sidx/a_dashinit.mp4"),
        ],
    );

    let mut session = broadcast_client::Session::open(
        url_of(MANIFEST).parse().unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let conn = loop {
        match session.poll(ts(0)) {
            Some(broadcast_client::Action::HttpRequest { conn, .. }) => break conn,
            Some(_) => {}
            None => panic!("no request"),
        }
    };
    session.on_data(conn, b"<MPD junk before any response head", ts(0));
    let text = test_fixtures::read(&format!("dash/{MANIFEST}"));
    session.on_response(
        conn,
        http::StatusCode::OK,
        &crate::support::headers(&[]),
        ts(0),
    );
    session.on_data(conn, &text, ts(0));
    session.on_closed(conn, None, ts(0));
    while let Some(e) = session.next_event() {
        assert!(!matches!(e, Event::Error { .. }), "{e:?}");
    }
    let asked: Vec<String> = std::iter::from_fn(|| session.poll(ts(0)))
        .filter_map(|a| match a {
            broadcast_client::Action::HttpRequest { url, .. } => Some(url.to_string()),
            _ => None,
        })
        .collect();
    assert!(
        asked.iter().any(|u| u.ends_with("init-stream0.m4s")),
        "the MPD parsed, so the junk before the head did not enter the body: {asked:?}"
    );
}

#[test]
fn a_utc_request_is_abandoned_at_the_utc_timeout_and_an_init_at_the_request_timeout() {
    let synth = Synth::new(AST_US, Addressing::Number).with_utc("http-xsdate", UTC_URL);
    let mut config = test_harness::client::config();
    config.request_timeout = std::time::Duration::from_secs(4);
    config.segment_timeout = std::time::Duration::from_secs(30);
    config.dash.utc_timeout = std::time::Duration::from_micros(2 * SEC);
    config.dash.utc_wait = std::time::Duration::from_micros(5 * SEC);
    let mut sim = DashSim::new(
        MPD_URL,
        config,
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(WorldBackend(synth)),
    );
    let mut utc_hung = false;
    let mut init_hung = false;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if req.url.starts_with("http://utc.test/") && !utc_hung {
            utc_hung = true;
            return Some(Answer::Hang);
        }
        if req.url.ends_with("/V/init.mp4") && !init_hung {
            init_hung = true;
            return Some(Answer::Hang);
        }
        None
    }));
    sim.give_host_clock();
    sim.run_for(20 * SEC);
    let first_utc = sim.requests_to("utc.test")[0].clone();
    let closed_at = sim
        .close_log
        .iter()
        .find(|(c, _)| *c == first_utc.conn)
        .map(|(_, at)| *at)
        .expect("the hung UTC request was closed");
    assert_eq!(
        closed_at - first_utc.send_elapsed_us,
        2 * SEC,
        "closed at dash.utc_timeout_us, not at the 4 s request timeout"
    );
    let init = sim.requests_to("/V/init.mp4");
    assert!(init.len() >= 2, "{} init requests", init.len());
    let gap = (init[1].send_elapsed_us - init[0].send_elapsed_us) / SEC;
    assert!(
        (4..=8).contains(&gap),
        "the init is retried after the 4 s request timeout plus a backoff, not after the 30 s segment timeout: {gap} s"
    );
}

#[test]
fn a_401_from_another_origin_is_a_failed_request_not_a_credential_prompt() {
    let text = test_fixtures::read_to_string(&format!("dash/{MANIFEST}")).replacen(
        "<Period",
        "<BaseURL>http://cdn.test/</BaseURL><Period",
        1,
    );
    let url = url_of(MANIFEST);
    let origin = cdn_origin().doc(&url, text.into_bytes());
    let mut sim = DashSim::new(
        &url,
        test_harness::client::config(),
        World::new(AST_US),
        Box::new(StaticBackend(origin)),
    );
    let mut once = true;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if req.url.starts_with("http://cdn.test/chunk-stream0-00002") && once {
            once = false;
            return Some(Answer::status_with(
                401,
                crate::support::headers(&[("WWW-Authenticate", "Basic realm=\"r\"")]),
            ));
        }
        None
    }));
    sim.run_to_terminal(120 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    assert!(
        !sim.events
            .iter()
            .any(|e| matches!(e, Event::AuthRequired { .. })),
        "a CDN's challenge is not the session's"
    );
    assert!(!sim.statuses().contains(&Status::WaitingForCredentials));
}

#[test]
fn an_endless_body_is_cut_at_the_cap_and_the_connection_closed_at_once() {
    let mut config = test_harness::client::config();
    config.max_manifest_bytes = 100;
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), config);
    sim.fault = Some(Box::new(|req: &Logged, _| {
        req.is_mpd().then(|| Answer::Stall(vec![b' '; 400]))
    }));
    sim.run_for(3 * SEC);
    let mpd = sim.requests_to("manifest.mpd")[0].clone();
    let closed_at = sim
        .close_log
        .iter()
        .find(|(c, _)| *c == mpd.conn)
        .map(|(_, at)| *at)
        .expect("the oversize MPD connection was closed");
    assert!(
        closed_at - mpd.send_elapsed_us <= SEC,
        "closed on arrival of the bytes past the cap, not at the 20 s request timeout"
    );

    let mut config = test_harness::client::config();
    config.max_segment_bytes = 5_000;
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), config);
    sim.fault = Some(Box::new(|req: &Logged, _| {
        req.url
            .ends_with("chunk-stream0-00001.m4s")
            .then(|| Answer::Stall(vec![0u8; 6_000]))
    }));
    sim.run_for(3 * SEC);
    let seg = sim.requests_to("chunk-stream0-00001")[0].clone();
    let closed_at = sim
        .close_log
        .iter()
        .find(|(c, _)| *c == seg.conn)
        .map(|(_, at)| *at)
        .expect("the oversize segment connection was closed");
    assert!(
        closed_at - seg.send_elapsed_us <= SEC,
        "closed on arrival, not at the 60 s segment timeout"
    );
}

#[test]
fn an_mpd_retry_waits_for_retry_after() {
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), test_harness::client::config());
    let mut first = true;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if req.is_mpd() && first {
            first = false;
            return Some(Answer::status_with(
                503,
                crate::support::headers(&[("Retry-After", "7")]),
            ));
        }
        None
    }));
    sim.run_to_terminal(120 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    let mpd: Vec<&Logged> = sim.log.iter().filter(|l| l.is_mpd()).collect();
    assert_eq!(mpd.len(), 2);
    assert_eq!((mpd[1].send_elapsed_us - mpd[0].send_elapsed_us) / SEC, 7);
}

#[test]
fn basic_credentials_replay_a_401_at_once() {
    struct Gate(StaticBackend);
    impl Backend for Gate {
        fn serve(&mut self, at: i64, req: &Logged) -> Answer {
            if req.header("authorization").is_none() {
                return Answer::status_with(
                    401,
                    crate::support::headers(&[("WWW-Authenticate", "Basic realm=\"r\"")]),
                );
            }
            self.0.serve(at, req)
        }
    }
    let mut sim = DashSim::new(
        &url_of(MANIFEST),
        test_harness::client::config(),
        World::new(AST_US),
        Box::new(Gate(StaticBackend(Origin::new()))),
    );
    sim.session
        .set_credentials(Credentials::new("u", "p"), ts(0))
        .unwrap();
    sim.run_for(SEC);
    let mpd: Vec<&Logged> = sim.log.iter().filter(|l| l.is_mpd()).collect();
    assert_eq!(mpd.len(), 2, "the 401 is replayed without a backoff wait");
    assert!(
        mpd[1].send_elapsed_us - mpd[0].send_elapsed_us < SEC,
        "the replay follows at once ({} us), not after the first backoff step",
        mpd[1].send_elapsed_us - mpd[0].send_elapsed_us
    );
    assert!(
        mpd[1]
            .header("authorization")
            .is_some_and(|v| v.starts_with("Basic ")),
        "{:?}",
        mpd[1].headers
    );
    assert!(sim.errors().is_empty(), "{:?}", sim.errors());
}

struct SegmentsNeedAuth {
    inner: StaticBackend,
    seen: usize,
}

impl Backend for SegmentsNeedAuth {
    fn serve(&mut self, at: i64, req: &Logged) -> Answer {
        if !req.is_mpd() {
            self.seen += 1;
            if self.seen >= 3 && req.header("authorization").is_none() {
                return Answer::status_with(
                    401,
                    crate::support::headers(&[("WWW-Authenticate", "Bearer realm=\"r\"")]),
                );
            }
        }
        self.inner.serve(at, req)
    }
}

fn waiting_sim(backend: Box<dyn Backend>) -> DashSim {
    let mut sim = DashSim::new(
        &url_of(MANIFEST),
        test_harness::client::config(),
        World::new(AST_US),
        backend,
    );
    for _ in 0..40 {
        sim.run_for(SEC);
        if sim
            .statuses()
            .iter()
            .any(|s| matches!(s, Status::WaitingForCredentials))
        {
            break;
        }
    }
    assert!(
        sim.statuses()
            .iter()
            .any(|s| matches!(s, Status::WaitingForCredentials)),
        "the 401 parks the source: {:?}",
        sim.statuses()
    );
    sim
}

#[test]
fn nothing_is_requested_while_a_dash_session_waits_for_credentials() {
    let mut sim = waiting_sim(Box::new(SegmentsNeedAuth {
        inner: StaticBackend(Origin::new()),
        seen: 0,
    }));
    assert!(
        sim.events.iter().any(|e| matches!(e, Event::Variants(_))),
        "the manifest was reported before the 401: {:?}",
        sim.events
    );
    let before = sim.log.len();
    let now = ts(sim.world.mono());
    sim.session
        .select_variant(0, now)
        .expect("the MPD already named a variant");
    sim.session.reconnect(now);
    let stray = ConnId::new(9_999);
    sim.session
        .on_response(stray, http::StatusCode::OK, &http::HeaderMap::new(), now);
    sim.session.on_data(stray, b"xx", now);
    sim.session.on_closed(stray, None, now);
    sim.poll_all();
    assert_eq!(
        sim.log.len(),
        before,
        "no request is issued while waiting for credentials"
    );
    sim.session
        .set_credentials(Credentials::bearer("tok"), ts(sim.world.mono()))
        .unwrap();
    sim.poll_all();
    assert_eq!(
        sim.log.len(),
        before + 1,
        "one request goes out when the credentials arrive"
    );
}

struct HangSegments(StaticBackend);

impl Backend for HangSegments {
    fn serve(&mut self, at: i64, req: &Logged) -> Answer {
        if !req.is_mpd() {
            Answer::Hang
        } else {
            self.0.serve(at, req)
        }
    }
}

#[test]
fn reconnect_closes_an_in_flight_request_and_its_late_body_is_ignored() {
    let mut sim = DashSim::new(
        &url_of(SIDX),
        test_harness::client::config(),
        World::new(AST_US),
        Box::new(HangSegments(StaticBackend(Origin::new()))),
    );
    sim.run_for(5 * SEC);
    let segment = sim
        .log
        .iter()
        .find(|l| !l.is_mpd())
        .expect("a segment request was issued")
        .conn;
    sim.session.reconnect(ts(sim.world.mono()));
    sim.poll_all();
    assert!(
        sim.closes.contains(&segment),
        "reconnect closes every in-flight request: {:?}",
        sim.closes
    );
    let now = ts(sim.world.mono());
    sim.session.on_response(
        segment,
        http::StatusCode::OK,
        &crate::support::headers(&[("Content-Length", "4")]),
        now,
    );
    sim.session.on_data(segment, b"moof", now);
    sim.session.on_closed(segment, None, now);
    sim.poll_all();
    assert!(
        sim.samples().is_empty(),
        "a body from the replaced connection is ignored"
    );
}

struct RefuseSegments(StaticBackend);

impl Backend for RefuseSegments {
    fn serve(&mut self, at: i64, req: &Logged) -> Answer {
        if !req.is_mpd() {
            return Answer::StallWith {
                status: http::StatusCode::TOO_MANY_REQUESTS,
                headers: crate::support::headers(&[
                    ("Content-Type", "text/plain; charset=utf-8"),
                    ("Content-Length", "5"),
                ]),
                body: b"later".to_vec(),
            };
        }
        self.0.serve(at, req)
    }
}

#[test]
fn a_captured_refusal_is_flushed_when_the_next_request_is_sent() {
    let mut sim = DashSim::new(
        &url_of(SIDX),
        test_harness::client::config(),
        World::new(AST_US),
        Box::new(RefuseSegments(StaticBackend(Origin::new()))),
    );
    sim.run_for(20 * SEC);
    let refused = sim.log.iter().filter(|l| !l.is_mpd()).count();
    assert!(refused > 0, "{:?}", sim.log);
    assert!(
        sim.events.iter().any(|e| matches!(
            e,
            Event::ServerRefused {
                status,
                ..
            } if *status == http::StatusCode::TOO_MANY_REQUESTS
        )),
        "the captured 429 is flushed with the next request: {:?}",
        sim.events
    );
    let captured: Vec<ConnId> = sim
        .log
        .iter()
        .filter(|l| !l.is_mpd())
        .map(|l| l.conn)
        .collect();
    assert!(
        sim.closes.iter().any(|c| captured.contains(c)),
        "the captured connection is closed when the refusal is flushed"
    );
}
