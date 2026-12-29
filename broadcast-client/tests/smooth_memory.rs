//! A Smooth pull refuses a response over the caller's limit on the way in (#5343): a manifest or
//! fragment that announces a huge `Content-Length`, or one that never ends, is refused at its head
//! or as soon as the limit is passed, reports `BodyTooLarge` once, and is retried; memory stays
//! within the limit plus one read.

#![cfg(target_pointer_width = "64")]

use std::sync::Mutex;

use broadcast_client::{Action, Config, ConnId, ErrorKind, Event, Session, SourceKind};
use broadcast_core::stage::Instant;
use url::Url;

#[global_allocator]
static ALLOCATOR: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();
static WINDOW: Mutex<()> = Mutex::new(());

const MANIFEST: &str = "http://origin.test/Manifest";
const VIDEO0: &str = "http://origin.test/QualityLevels(64528)/Fragments(video=0)";
const INPUT: usize = 64 * 1024;
const ROUNDS: usize = 64;
const BUDGET: usize = 4 << 20;

fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn config() -> Config {
    let mut config = test_harness::client::config();
    config.kind = SourceKind::Smooth;
    config.smooth = config.smooth.with_max_fragment_bytes(64 * 1024);
    config.backoff = broadcast_net::backoff::BackoffSteps {
        steps: vec![std::time::Duration::from_secs(1)],
        cap: std::time::Duration::from_secs(1),
    };
    config
}

fn body(rel: &str) -> Vec<u8> {
    test_fixtures::read(rel)
}

fn manifest_body() -> Vec<u8> {
    body("smooth/av/Manifest")
}

struct Driver {
    session: Session,
    now: u64,
    actions: Vec<Action>,
    events: Vec<Event>,
}

impl Driver {
    fn new(config: Config) -> Self {
        let session = Session::open(Url::parse(MANIFEST).unwrap(), config, ts(0)).expect("open");
        Self {
            session,
            now: 0,
            actions: Vec::new(),
            events: Vec::new(),
        }
    }

    fn pump(&mut self) {
        while let Some(action) = self.session.poll(ts(self.now)) {
            self.actions.push(action);
        }
        while let Some(event) = self.session.next_event() {
            self.events.push(event);
        }
    }

    fn conns(&self) -> Vec<ConnId> {
        self.actions
            .iter()
            .filter_map(|a| match a {
                Action::HttpRequest { conn, .. } => Some(*conn),
                _ => None,
            })
            .collect()
    }
}

/// Answers the manifest, then every fragment with `reply` (a `Connection` closure).
fn serve_manifest(driver: &mut Driver) {
    let conns = driver.conns();
    for conn in conns {
        let url = driver
            .actions
            .iter()
            .find_map(|a| match a {
                Action::HttpRequest { conn: c, url, .. } if *c == conn => Some(url.clone()),
                _ => None,
            })
            .expect("a request");
        if url.as_str() == MANIFEST {
            let manifest = manifest_body();
            driver.session.on_response(
                conn,
                http::StatusCode::OK,
                &headers(manifest.len()),
                ts(driver.now),
            );
            driver.session.on_data(conn, &manifest, ts(driver.now));
            driver.session.on_closed(conn, None, ts(driver.now));
        }
    }
    driver.pump();
}

fn headers(len: usize) -> http::HeaderMap {
    let mut h = http::HeaderMap::new();
    h.insert(
        http::header::CONTENT_LENGTH,
        http::HeaderValue::from_str(&len.to_string()).unwrap(),
    );
    h
}

#[test]
fn a_fragment_that_announces_more_than_max_fragment_bytes_is_refused_at_its_head_and_retried() {
    let _guard = WINDOW.lock().unwrap();
    let mut driver = Driver::new(config());
    driver.pump();
    serve_manifest(&mut driver);
    let fragment = driver
        .actions
        .iter()
        .find_map(|a| match a {
            Action::HttpRequest { conn, url, .. } if url.as_str() == VIDEO0 => Some(*conn),
            _ => None,
        })
        .expect("a fragment request");
    ALLOCATOR.reset();
    let (peak, ()) = ALLOCATOR.peak_during(|| {
        driver.session.on_response(
            fragment,
            http::StatusCode::OK,
            &headers(1 << 20),
            ts(driver.now),
        );
        driver.pump();
    });
    assert!(
        peak < BUDGET,
        "an announced Content-Length past max_fragment_bytes must be refused at its head, peak {peak}"
    );
    assert!(
        driver
            .actions
            .iter()
            .any(|a| matches!(a, Action::Close { conn } if *conn == fragment)),
        "the refused connection is closed at once"
    );
    let too_large = driver
        .events
        .iter()
        .filter(|e| {
            matches!(
                e,
                Event::Error {
                    kind: ErrorKind::BodyTooLarge { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(too_large, 1, "BodyTooLarge reported once");
    // The refusal follows the retry rules: the fragment is asked again after the backoff, not
    // before.
    driver.actions.clear();
    driver.pump();
    assert!(
        !driver
            .actions
            .iter()
            .any(|a| matches!(a, Action::HttpRequest { url, .. } if url.as_str() == VIDEO0)),
        "no question before the backoff"
    );
    driver.now = 1_000_000;
    driver.actions.clear();
    driver.pump();
    assert!(
        driver
            .actions
            .iter()
            .any(|a| matches!(a, Action::HttpRequest { url, .. } if url.as_str() == VIDEO0)),
        "the retried fragment is requested again"
    );
}

#[test]
fn a_fragment_that_never_ends_is_refused_at_the_limit_and_memory_stays_bounded() {
    let _guard = WINDOW.lock().unwrap();
    let mut driver = Driver::new(config());
    driver.pump();
    serve_manifest(&mut driver);
    let fragment = driver
        .actions
        .iter()
        .find_map(|a| match a {
            Action::HttpRequest { conn, url, .. } if url.as_str() == VIDEO0 => Some(*conn),
            _ => None,
        })
        .expect("a fragment request");
    driver.session.on_response(
        fragment,
        http::StatusCode::OK,
        &http::HeaderMap::new(),
        ts(driver.now),
    );
    let chunk = vec![0u8; INPUT];
    ALLOCATOR.reset();
    let (peak, ()) = ALLOCATOR.peak_during(|| {
        for _ in 0..ROUNDS {
            driver.session.on_data(fragment, &chunk, ts(driver.now));
        }
        driver.pump();
    });
    assert!(
        peak < BUDGET,
        "a body past the limit stops at the limit, peak {peak}"
    );
    assert!(
        driver
            .actions
            .iter()
            .any(|a| matches!(a, Action::Close { conn } if *conn == fragment)),
        "the connection is closed as soon as the limit is passed"
    );
    let too_large = driver
        .events
        .iter()
        .filter(|e| {
            matches!(
                e,
                Event::Error {
                    kind: ErrorKind::BodyTooLarge { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(too_large, 1, "BodyTooLarge reported once");
}
