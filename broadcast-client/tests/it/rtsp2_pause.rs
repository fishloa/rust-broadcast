//! A host that stops reading the connection for hours keeps its session on a healthy server, over 2.0
//! as over 1.0, and finds out what became of the server when it reads again.

use std::cell::RefCell;
use std::time::Duration;

use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};
use broadcast_client::{Config, Event, ReadAhead};
use broadcast_core::Profile;
use support::rtsp_host::quiet_config;
use support::rtsp_script::{Player, Reply, Request, SEC, URL, V1, V2, fixture, ok, status};

use crate::support;

const HOUR: u64 = 3600;
const SECOND_27MHZ: u64 = 27_000_000;

#[derive(Clone, Copy)]
enum Mode {
    Healthy,
    /// Answers 454 to every request of a session that began before this many seconds.
    Ends(u64),
    /// Answers nothing from this many seconds on, and keeps the connection open.
    Dies(u64),
    /// Closes the connection at the first request from this many seconds on, once.
    Closes(u64),
}

/// A server that keeps a session for `timeout` seconds after each request that names it.
struct Origin {
    sdp: String,
    version: &'static str,
    timeout: u64,
    mode: Mode,
    born: u64,
    last: u64,
    /// A request named a session that had been silent for longer than its timeout.
    expired: bool,
    closed: bool,
}

impl Origin {
    fn new(version: &'static str, timeout: u64, mode: Mode) -> Self {
        let (sdp, _) = fixture();
        Self {
            sdp,
            version,
            timeout,
            mode,
            born: 0,
            last: 0,
            expired: false,
            closed: false,
        }
    }

    fn reply(&mut self, r: &Request) -> Reply {
        let at = r.at;
        if matches!(self.mode, Mode::Dies(from) if at >= from * SEC) {
            return Reply::default();
        }
        if matches!(self.mode, Mode::Closes(from) if at >= from * SEC) && !self.closed {
            self.closed = true;
            return Reply {
                bytes: Vec::new(),
                close: true,
            };
        }
        if r.header("Session").is_some() {
            let silent_for = at.saturating_sub(self.last);
            let ends =
                matches!(self.mode, Mode::Ends(from) if self.born < from * SEC && at >= from * SEC);
            if silent_for > self.timeout * SEC || ends {
                self.expired |= silent_for > self.timeout * SEC;
                return status(self.version, 454, r, "").into();
            }
        } else if r.is("SETUP") {
            self.born = at;
        }
        self.last = at;
        let bytes = ok(self.version, r, &self.sdp);
        let text = String::from_utf8_lossy(&bytes);
        let timeout = format!("timeout={}", self.timeout);
        text.replace("timeout=60", &timeout).into_bytes().into()
    }
}

fn config(version: &str) -> Config {
    let config = if version == V2 {
        let settings = Rtsp2Settings::preset(Profile::Device);
        quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp2Only(settings))
    } else {
        quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp1Only)
    };
    let mut config = config;
    config.ts_http = config
        .ts_http
        .with_read_ahead(ReadAhead::time(Duration::from_millis(500)));
    config
}

struct Outcome {
    player: Player,
    origin: Origin,
    before: usize,
    resumed_at: u64,
}

fn pause_for(
    version: &'static str,
    timeout: u64,
    mode: Mode,
    pause: u64,
    after: u64,
    feed: bool,
) -> Outcome {
    let (_, frames) = fixture();
    let origin = RefCell::new(Origin::new(version, timeout, mode));
    let mut server = |r: &Request| origin.borrow_mut().reply(r);
    let mut player = Player::new(config(version), URL);
    player.drain(&mut server);
    let mut next = frames.len();
    for (index, frame) in frames.iter().enumerate() {
        player.give(frame);
        player.drain(&mut server);
        if player.paused {
            next = index + 1;
            break;
        }
    }
    assert!(player.paused, "the read-ahead bound was never reached");
    let before = player.samples();
    player.run(pause * SEC, &mut server);
    let resumed_at = player.now;
    read_again(&mut player, &mut server, &format!("{version}, {timeout} s"));
    if feed {
        player.play(&frames[next..], &mut server);
    }
    player.run(after * SEC, &mut server);
    Outcome {
        player,
        origin: origin.into_inner(),
        before,
        resumed_at,
    }
}

fn read_again(player: &mut Player, server: &mut dyn FnMut(&Request) -> Reply, what: &str) {
    for second in 0..1000_u64 {
        if !player.paused {
            break;
        }
        let ahead = (player.now / SEC + 60 + second) * SECOND_27MHZ;
        let position = broadcast_common::clock33::Clock27::from_27mhz_wrapping(ahead);
        player
            .session
            .on_playback_position(Some(position), support::rtsp_script::ts(player.now));
        player.drain(server);
    }
    assert!(!player.paused, "the host reads again ({what})");
}

fn damage_what(player: &Player) -> Vec<String> {
    let whats = player.events.iter().filter_map(|e| match e {
        Event::Damage(d) => Some(d.what().to_string()),
        _ => None,
    });
    let mut whats: Vec<String> = whats.collect();
    whats.sort();
    whats.dedup();
    whats
}

/// Damage about the answers of the server: what the late answers of a pause must not be.
fn about_answers(player: &Player) -> Vec<String> {
    let mut whats = damage_what(player);
    whats.retain(|what| what.starts_with("RTSP response"));
    whats
}

fn reconnects_after(outcome: &Outcome) -> Vec<u64> {
    let after = outcome.resumed_at / SEC;
    let times = outcome.player.connects.iter().skip(1);
    times
        .map(|(_, at)| at / SEC)
        .filter(|at| *at >= after)
        .collect()
}

#[test]
fn a_pause_of_hours_keeps_the_session_of_a_healthy_server() {
    for timeout in [60, 10] {
        for version in [V1, V2] {
            let o = pause_for(version, timeout, Mode::Healthy, 2 * HOUR, 120, true);
            let what = format!("{version}, timeout {timeout} s");
            assert!(!o.origin.expired, "{what}: the server's timeout passed");
            assert_eq!(
                o.player.connects.len(),
                1,
                "{what}: {:?}",
                o.player.connects
            );
            assert!(
                o.player.samples() > o.before,
                "{what}: samples after the pause"
            );
            assert!(
                o.player.errors().is_empty(),
                "{what}: {:?}",
                o.player.errors()
            );
            if version == V2 {
                assert_eq!(about_answers(&o.player), Vec::<String>::new(), "{what}");
            }
        }
    }
}

#[test]
fn a_session_the_server_ended_during_the_pause_is_given_up_when_reading_resumes() {
    let o = pause_for(V2, 60, Mode::Ends(1800), HOUR, 120, false);
    let found = reconnects_after(&o);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0] <= o.resumed_at / SEC + 1, "{found:?}");
    assert_eq!(about_answers(&o.player), Vec::<String>::new());
    assert!(o.player.errors().is_empty(), "{:?}", o.player.errors());
    assert_eq!(o.player.count("PLAY"), 2, "the new connection plays");
    let one = pause_for(V1, 60, Mode::Ends(1800), HOUR, 120, false);
    assert!(
        reconnects_after(&one).is_empty(),
        "1.0 does not act on a 454 to its OPTIONS: {:?}",
        reconnects_after(&one)
    );
}

#[test]
fn a_server_that_died_during_the_pause_is_found_within_one_response_time() {
    let response = Rtsp2Settings::preset(Profile::Device)
        .timings
        .response_timeout;
    let o = pause_for(V2, 60, Mode::Dies(1800), HOUR, 120, false);
    let found = reconnects_after(&o);
    let limit = o.resumed_at / SEC + response.as_secs() + 1;
    assert!(
        found.first().is_some_and(|at| *at <= limit),
        "{found:?} within {limit}"
    );
    assert!(
        o.player
            .errors()
            .iter()
            .all(|(kind, fatal)| !fatal && !kind.starts_with("connect")),
        "{:?}",
        o.player.errors()
    );
    let one = pause_for(V1, 60, Mode::Dies(1800), HOUR, 120, false);
    assert!(
        reconnects_after(&one).is_empty(),
        "1.0 finds nobody missing after the pause: {:?}",
        reconnects_after(&one)
    );
}

#[test]
fn a_connection_replaced_during_a_pause_goes_on_keeping_the_session_alive() {
    let (_, frames) = fixture();
    let origin = RefCell::new(Origin::new(V2, 60, Mode::Closes(300)));
    let mut server = |r: &Request| origin.borrow_mut().reply(r);
    let mut player = Player::new(config(V2), URL);
    player.drain(&mut server);
    let mut next = 0;
    let mut fill = |player: &mut Player, server: &mut dyn FnMut(&Request) -> Reply| {
        for frame in &frames[next..] {
            next += 1;
            player.give(frame);
            player.drain(server);
            if player.paused {
                return;
            }
        }
        panic!("the read-ahead bound was never reached");
    };
    fill(&mut player, &mut server);
    player.run(600 * SEC, &mut server);
    assert_eq!(player.connects.len(), 2, "{:?}", player.connects);
    fill(&mut player, &mut server);
    let before = player.samples();
    player.run(2 * HOUR * SEC, &mut server);
    read_again(&mut player, &mut server, "after the new connection");
    player.run(120 * SEC, &mut server);
    assert_eq!(player.connects.len(), 2, "{:?}", player.connects);
    assert!(!origin.borrow().expired, "the server's timeout passed");
    assert!(player.samples() >= before);
    assert!(player.errors().is_empty(), "{:?}", player.errors());
}
