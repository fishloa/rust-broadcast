//! What an RTSP source with a version policy does when servers fail it, over more than one host: how
//! often it connects, what it remembers and for whom, what it still delivers, and where credentials go.

use crate::support;

use broadcast_auth::Credentials;
use broadcast_client::rtsp_version::{
    Rtsp2Settings, RtspNotice, RtspVersion, RtspVersionPolicy, RtspVersionReason,
};
use broadcast_client::{Config, Event, ReadAhead, Status};
use broadcast_core::Profile;
use broadcast_core::damage::{DamagePolicy, Disposition, Severity};
use support::rtsp_host::quiet_config;
use support::rtsp_script::{
    Player, Reply, Request, SEC, URL, V1, V2, closing, fixture, ok, setup_headers, status, ts,
};

const DIGEST: &str = "WWW-Authenticate: Digest realm=\"x\", nonce=\"n\", qop=\"auth\"\r\n";
const BASIC: &str = "WWW-Authenticate: Basic realm=\"x\"\r\n";
const WITH_USER: &str = "rtsp://me:secret@a.test:8554/live";
const TO_B: &str = "Location: rtsp://b.test:8554/live\r\n";

fn preferred() -> Config {
    quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp2Preferred(settings()))
}

fn only_1_0() -> Config {
    quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp1Only)
}

fn only() -> Config {
    quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp2Only(settings()))
}

fn only_long_probe() -> Config {
    quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp2Only(
        settings().with_probe_timeout(std::time::Duration::from_secs(3600)),
    ))
}

fn settings() -> Rtsp2Settings {
    Rtsp2Settings::preset(Profile::Device)
}

/// The two versions side by side: what 1.0 does is what 2.0 is held to.
fn both() -> [(&'static str, Config); 2] {
    [(V1, only_1_0()), (V2, only())]
}

fn versions(player: &Player) -> Vec<(RtspVersion, RtspVersionReason)> {
    let chosen = player.events.iter().filter_map(|e| match e {
        Event::RtspVersion(chosen) => Some((chosen.version, chosen.reason)),
        _ => None,
    });
    chosen.collect()
}

fn lost(reply: Vec<u8>, is_lost: bool) -> Reply {
    if is_lost {
        closing(Vec::new())
    } else {
        reply.into()
    }
}

type Named = (&'static str, fn(&Request, &str) -> Reply);

/// Servers that never let a pull play, or play it only in the end.
const SERVERS: &[Named] = &[
    ("closes at once", |_, _| closing(Vec::new())),
    ("closes on 2.0, and on 1.0 after DESCRIBE", |r, sdp| {
        lost(ok(V1, r, sdp), r.is_2_0() || r.is("SETUP"))
    }),
    ("OPTIONS in 2.0, everything else in 1.0", |r, sdp| {
        ok(if r.is("OPTIONS") { V2 } else { V1 }, r, sdp).into()
    }),
    ("OPTIONS in 2.0, DESCRIBE in 1.0, then closes", |r, sdp| {
        let version = if r.is("OPTIONS") { V2 } else { V1 };
        lost(ok(version, r, sdp), r.is("SETUP"))
    }),
    ("OPTIONS in 2.0, SETUP in 1.0", |r, sdp| {
        let version = if r.is("SETUP") || !r.is_2_0() { V1 } else { V2 };
        lost(ok(version, r, sdp), r.is("PLAY"))
    }),
    ("junk", |_, _| {
        b"\x00\x01\x02 not rtsp\r\n\r\n".to_vec().into()
    }),
    ("junk without end", |_, _| vec![b'x'; 4 << 20].into()),
    ("PLAY, then end of stream", |r, sdp| {
        let mut bytes = ok(V2, r, sdp);
        if r.is("PLAY") {
            bytes.extend(from_server(
                "PLAY_NOTIFY",
                "Notify-Reason: end-of-stream\r\n",
            ));
        }
        bytes.into()
    }),
    ("PLAY, then TEARDOWN", |r, sdp| {
        let mut bytes = ok(V2, r, sdp);
        if r.is("PLAY") {
            bytes.extend(from_server(
                "TEARDOWN",
                "Terminate-Reason: Server-Admin\r\n",
            ));
        }
        bytes.into()
    }),
    ("404", |r, _| status(V2, 404, r, "").into()),
    ("503", |r, _| status(V2, 503, r, "").into()),
    ("505 to DESCRIBE", |r, sdp| {
        if r.is("DESCRIBE") {
            status(V2, 505, r, "").into()
        } else {
            ok(V2, r, sdp).into()
        }
    }),
    ("2.0 here, 1.0 where it redirects to", |r, sdp| {
        if r.host == "b.test" {
            ok(V1, r, sdp).into()
        } else if r.is("DESCRIBE") {
            status(V2, 302, r, TO_B).into()
        } else {
            ok(V2, r, sdp).into()
        }
    }),
    (
        "two hosts that close on 2.0 and redirect to each other",
        |r, _| {
            let to = if r.host == "a.test" { "b" } else { "a" };
            let location = format!("Location: rtsp://{to}.test:8554/live\r\n");
            lost(status(V1, 302, r, &location), r.is_2_0())
        },
    ),
    ("two 2.0 hosts that redirect to each other", |r, sdp| {
        if r.is("OPTIONS") {
            return ok(V2, r, sdp).into();
        }
        let to = if r.host == "a.test" { "b" } else { "a" };
        let location = format!("Location: rtsp://{to}.test:8554/live\r\n");
        status(V2, 302, r, &location).into()
    }),
    ("OPTIONS and close", |r, sdp| {
        status(
            V2,
            200,
            r,
            if sdp.is_empty() {
                ""
            } else {
                "Connection: close\r\n"
            },
        )
        .into()
    }),
];

fn from_server(method: &str, headers: &str) -> Vec<u8> {
    format!(
        "{method} {URL}/ RTSP/2.0\r\nCSeq: 7\r\nDate: Fri, 25 Dec 2026 12:00:00 GMT\r\n\
         Session: abcdefgh12\r\n{headers}\r\n"
    )
    .into_bytes()
}

#[test]
fn no_server_makes_the_source_connect_without_the_backoff() {
    const WINDOW: u64 = 60 * SEC;
    const BACKOFFS: usize = 10;
    let (sdp, _) = fixture();
    for (name, server) in SERVERS {
        for (policy, mut config) in [
            ("1.0", only_1_0()),
            ("preferred", preferred()),
            ("only", only()),
        ] {
            config.ts_http.start_timeout = std::time::Duration::from_secs(5);
            let chain = usize::try_from(config.max_redirects).expect("a small number") + 1;
            let mut player = Player::new(config, URL);
            player.run(WINDOW, &mut |r: &Request| server(r, &sdp));
            let what = format!("{name}, {policy}: {:?}", player.connects);
            // Each host of a redirect chain may be connected to twice, for the change to 1.0.
            let at_most = 2 * chain;
            let mut times: Vec<u64> = player.connects.iter().map(|(_, at)| *at).collect();
            times.dedup();
            for time in &times {
                let at_once = player.connects.iter().filter(|(_, at)| at == time);
                assert!(at_once.count() <= at_most, "at {time}: {what}");
            }
            assert!(times.len() <= BACKOFFS + 1, "{what}");
            let told = player.reconnects() + player.log.iter().filter(|r| r.is("DESCRIBE")).count();
            assert!(told + 1 >= player.connects.len(), "untold: {what}");
        }
    }
}

#[test]
fn an_answer_in_1_0_to_a_2_0_request_is_followed_by_one_connection_that_plays() {
    let (sdp, frames) = fixture();
    let mut server = |r: &Request| Reply::from(ok(if r.is("OPTIONS") { V2 } else { V1 }, r, &sdp));
    let mut player = Player::new(preferred(), URL);
    player.run(SEC, &mut server);
    player.play(&frames[..100], &mut server);
    assert_eq!(player.connects.len(), 2);
    assert!(player.samples() > 0);
    assert_eq!(player.reconnects(), 1);
    assert_eq!(
        versions(&player),
        [
            (RtspVersion::V2, RtspVersionReason::Answered2),
            (RtspVersion::V1, RtspVersionReason::Answered1)
        ]
    );
    player.server_closes();
    player.run(10 * SEC, &mut server);
    assert_eq!(player.connects.len(), 3, "it is not asked in 2.0 again");
    assert_eq!(
        versions(&player).last(),
        Some(&(RtspVersion::V1, RtspVersionReason::Remembered))
    );
}

#[test]
fn a_server_that_failed_before_a_sample_is_asked_again() {
    let (sdp, frames) = fixture();
    // It speaks 1.0 and fails, and is replaced by one that speaks 2.0.
    let mut server = |r: &Request| match r.connection {
        1 => lost(ok(V1, r, &sdp), r.is("PLAY")),
        _ => ok(V2, r, &sdp).into(),
    };
    let mut player = Player::new(preferred(), URL);
    player.run(10 * SEC, &mut server);
    player.play(&frames[..100], &mut server);
    assert!(player.samples() > 0);
    assert_eq!(player.connects.len(), 2);
    assert_eq!(
        versions(&player).last(),
        Some(&(RtspVersion::V2, RtspVersionReason::Answered2))
    );
}

#[test]
fn how_a_sign_of_life_is_answered_after_a_pause_changes_nothing() {
    let (sdp, _) = fixture();
    for (version, headers) in [(V1, ""), (V2, BASIC), (V2, TO_B)] {
        let mut server = |r: &Request| {
            if r.is("OPTIONS") && r.header("Session").is_some() {
                let code = if headers == BASIC { 401 } else { 302 };
                return status(version, code, r, headers).into();
            }
            ok(V2, r, &sdp).into()
        };
        let mut player = paused(only(), &mut server);
        player
            .session
            .set_credentials(Credentials::new("u", "p"), ts(player.now))
            .expect("credentials");
        player.run(35 * SEC, &mut server);
        read_again(&mut player, &mut server);
        player.run(5 * SEC, &mut server);
        assert!(
            player.errors().is_empty(),
            "{version}: {:?}",
            player.errors()
        );
        if headers != TO_B {
            assert_eq!(player.connects.len(), 1, "{version} {headers}");
        }
    }
}

fn read_again(player: &mut Player, server: &mut dyn FnMut(&Request) -> Reply) {
    let far = broadcast_common::clock33::Clock27::from_27mhz_wrapping(u64::MAX >> 32);
    player
        .session
        .on_playback_position(Some(far), ts(player.now));
    player.drain(server);
    assert!(!player.paused, "the host reads again");
}

#[test]
fn the_version_is_remembered_for_the_server_that_answered_and_no_other() {
    let (sdp, frames) = fixture();
    for closes in [false, true] {
        let mut server = |r: &Request| {
            if r.host == "b.test" {
                return lost(ok(V1, r, &sdp), closes && r.is_2_0());
            }
            if r.is("DESCRIBE") {
                return status(V2, 302, r, TO_B).into();
            }
            ok(V2, r, &sdp).into()
        };
        let mut player = Player::new(preferred(), URL);
        player.run(SEC, &mut server);
        player.play(&frames[..100], &mut server);
        assert!(player.samples() > 0, "{:?}", player.connects);
        let to_b = player.log.iter().find(|r| r.host == "b.test");
        let to_b = to_b.expect("b was asked");
        assert!(
            to_b.is("OPTIONS") && to_b.is_2_0(),
            "b is probed: {}",
            to_b.head
        );
        let asked = player.count("OPTIONS");
        player.server_closes();
        player.run(20 * SEC, &mut server);
        assert!(player.count("PLAY") >= 2);
        let probes = player.count("OPTIONS") - asked;
        assert_eq!(
            probes, 0,
            "once the 1.0 connection has played, the server is remembered: {closes}"
        );
    }
}

#[test]
fn the_scheme_and_the_port_are_part_of_the_server() {
    let (sdp, _) = fixture();
    for target in ["rtsp://a.test:9554/live", "rtsps://a.test:8554/live"] {
        let mut server = |r: &Request| {
            if r.is("DESCRIBE") && r.connection == 1 {
                return status(V2, 302, r, &format!("Location: {target}\r\n")).into();
            }
            ok(V2, r, &sdp).into()
        };
        let mut player = Player::new(preferred(), URL);
        player.run(SEC, &mut server);
        assert_eq!(player.connects.len(), 2);
        assert_eq!(player.count("OPTIONS"), 2, "{target} is another server");
    }
}

#[test]
fn silence_allows_1_0_once_and_once_it_plays_the_server_is_remembered() {
    let (sdp, frames) = fixture();
    let mut server = |r: &Request| {
        let version = if r.is_2_0() { V2 } else { V1 };
        lost(ok(version, r, &sdp), r.connection == 1)
    };
    let mut player = Player::new(preferred(), URL);
    player.run(SEC, &mut server);
    player.play(&frames[..100], &mut server);
    player.server_closes();
    player.run(10 * SEC, &mut server);
    let seen = versions(&player);
    assert!(
        matches!(seen[0], (RtspVersion::V1, RtspVersionReason::NoAnswer(_))),
        "{seen:?}"
    );
    assert_eq!(seen[1], (RtspVersion::V1, RtspVersionReason::Remembered));
    assert_eq!(seen.len(), 2);
    assert_eq!(
        player.count("OPTIONS"),
        1,
        "the 1.0 connection that played remembers its server"
    );
}

/// The probe never waits past the start timeout, whatever bound of its own it is given: a server
/// that says nothing to 2.0 plays in 1.0.
#[test]
fn a_probe_longer_than_the_start_timeout_ends_with_it() {
    let (sdp, frames) = fixture();
    let mut server = |r: &Request| {
        let version = if r.is_2_0() { V2 } else { V1 };
        let answer = ok(version, r, &sdp);
        Reply::from(if r.is_2_0() { Vec::new() } else { answer })
    };
    let mut config = quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp2Preferred(
        settings().with_probe_timeout(std::time::Duration::from_secs(60)),
    ));
    config.ts_http.start_timeout = std::time::Duration::from_secs(5);
    let mut player = Player::new(config, URL);
    player.run(8 * SEC, &mut server);
    player.play(&frames[..10], &mut server);
    let seen = versions(&player);
    assert!(
        matches!(
            seen[..],
            [(RtspVersion::V1, RtspVersionReason::NoAnswer(_))]
        ),
        "{seen:?}"
    );
}

fn paused(config: Config, server: &mut dyn FnMut(&Request) -> Reply) -> Player {
    let (_, frames) = fixture();
    let mut config = config;
    config.ts_http = config.ts_http.with_read_ahead(ReadAhead::bytes(20 * 1024));
    let mut player = Player::new(config, URL);
    player.drain(server);
    for frame in &frames {
        player.give(frame);
        player.drain(server);
        if player.paused {
            return player;
        }
    }
    panic!("the read-ahead bound was never reached");
}

fn signs_of_life(player: &Player) -> usize {
    let after = player.log.iter().skip_while(|r| !r.is("PLAY")).skip(1);
    after.filter(|r| !r.is("TEARDOWN")).count()
}

#[test]
fn a_host_that_stopped_reading_keeps_its_session() {
    let (sdp, _) = fixture();
    let mut signs = Vec::new();
    for (version, config) in both() {
        let mut server = |r: &Request| Reply::from(ok(version, r, &sdp));
        let mut player = paused(config, &mut server);
        player.run(175 * SEC, &mut server);
        assert_eq!(player.connects.len(), 1, "{version}");
        signs.push(signs_of_life(&player));
        read_again(&mut player, &mut server);
        player.run(100 * SEC, &mut server);
        assert_eq!(player.connects.len(), 1, "{version}, reading again");
    }
    // Half of the 60 seconds; the first of 2.0 may be one more, sent when an answer was due.
    assert_eq!(signs[0], 5);
    assert!((5..=6).contains(&signs[1]), "{signs:?}");
}

#[test]
fn a_server_that_is_silent_after_the_host_reads_again_is_given_up() {
    let (sdp, _) = fixture();
    let mut server = |r: &Request| Reply::from(ok(V2, r, &sdp));
    let mut player = paused(only(), &mut server);
    player.run(60 * SEC, &mut |_: &Request| Reply::default());
    assert_eq!(player.connects.len(), 1);
    player.session.on_playback_position(
        Some(broadcast_common::clock33::Clock27::from_27mhz_wrapping(
            u64::MAX >> 32,
        )),
        ts(player.now),
    );
    player.drain(&mut |_: &Request| Reply::default());
    assert!(!player.paused, "the host reads again");
    player.run(9 * SEC, &mut |_: &Request| Reply::default());
    assert_eq!(
        player.connects.len(),
        1,
        "one response time after reading again"
    );
    player.run(5 * SEC, &mut server);
    assert_eq!(player.connects.len(), 2, "the server did not answer");
}

#[test]
fn a_401_that_closes_the_connection_waits_for_credentials() {
    let (sdp, _) = fixture();
    for header in ["Connection: close\r\n", ""] {
        for closes in [true, false] {
            for (version, config) in both() {
                let what = format!("{version} {header:?} {closes}");
                let mut server = |r: &Request| {
                    if r.is("DESCRIBE") && r.header("Authorization").is_none() {
                        let headers = format!("{header}{DIGEST}");
                        return Reply {
                            bytes: status(version, 401, r, &headers),
                            close: closes,
                        };
                    }
                    ok(version, r, &sdp).into()
                };
                let mut player = Player::new(config, URL);
                player.run(60 * SEC, &mut server);
                assert_eq!(player.connects.len(), 1, "{what}");
                let asked = |e: &&Event| matches!(e, Event::AuthRequired { .. });
                assert_eq!(player.events.iter().filter(asked).count(), 1, "{what}");
                let waits = Event::Status(Status::WaitingForCredentials);
                assert_eq!(
                    format!("{:?}", player.events.last().expect("events")),
                    format!("{waits:?}"),
                    "{what}"
                );
                player
                    .session
                    .set_credentials(Credentials::new("u", "p"), ts(player.now))
                    .expect("credentials");
                player.run(5 * SEC, &mut server);
                assert_eq!(player.count("PLAY"), 1, "{what}: {:?}", player.errors());
            }
        }
    }
}

#[test]
fn what_was_read_before_a_connection_error_is_delivered() {
    let (sdp, frames) = fixture();
    let mut seen = Vec::new();
    for (version, config) in both() {
        let mut server = |r: &Request| Reply::from(ok(version, r, &sdp));
        let mut player = Player::new(config, URL);
        player.drain(&mut server);
        let mut read: Vec<u8> = frames[..200].concat();
        read.extend(format!("{version} 200 OK\r\nCSeq: 99\r\nX-Pad: ").bytes());
        read.extend(vec![b'q'; 40 << 20]);
        player.give(&read);
        player.run(5 * SEC, &mut server);
        assert_eq!(player.connects.len(), 2, "{version}: the error is one");
        seen.push(player.stamps());
    }
    assert!(!seen[0].is_empty());
    assert_eq!(seen[0], seen[1]);
}

#[test]
fn a_redirect_ends_the_pull_however_the_connection_ends_before_it_is_due() {
    type End = fn(&mut Player);
    let ends: [(&str, End); 4] = [
        ("closed", Player::server_closes),
        ("reset by an error", |player| {
            player.give(&vec![b'q'; 40 << 20]);
        }),
        ("torn down", |player| {
            player.give(&from_server(
                "TEARDOWN",
                "Terminate-Reason: Server-Admin\r\n",
            ));
        }),
        ("left to come", |_| {}),
    ];
    let (sdp, frames) = fixture();
    for (name, end) in ends {
        let mut server = |r: &Request| Reply::from(ok(V2, r, &sdp));
        let mut player = Player::new(preferred(), URL);
        player.drain(&mut server);
        player.play(&frames[..100], &mut server);
        player.give(&from_server(
            "REDIRECT",
            "Location: rtsp://b.test/x\r\nTerminate-Reason: Server-Admin;time=20261225T120010Z\r\n",
        ));
        player.run(3 * SEC, &mut server);
        let after = player.events.iter().find_map(|e| match e {
            Event::RtspNotice(RtspNotice::Redirect { after, .. }) => *after,
            _ => None,
        });
        assert_eq!(after, Some(std::time::Duration::from_secs(10)), "{name}");
        assert!(player.errors().is_empty(), "{name}: it is not due yet");
        end(&mut player);
        player.run(20 * SEC, &mut server);
        assert_eq!(player.errors(), [("rtsp_redirected", true)], "{name}");
        assert_eq!(player.connects.len(), 1, "{name}");
    }
}

#[test]
fn a_redirect_that_falls_due_while_the_host_does_not_read_ends_the_pull() {
    let (sdp, _) = fixture();
    let mut server = |r: &Request| Reply::from(ok(V2, r, &sdp));
    let mut player = paused(preferred(), &mut server);
    // What was in flight when the host stopped reading is still taken.
    player.paused = false;
    player.give(&from_server(
        "REDIRECT",
        "Location: rtsp://b.test/x\r\nTerminate-Reason: Server-Admin;time=20261225T120050Z\r\n",
    ));
    player.paused = true;
    player.run(45 * SEC, &mut server);
    assert!(player.errors().is_empty());
    player.run(10 * SEC, &mut server);
    assert_eq!(player.errors(), [("rtsp_redirected", true)]);
}

#[test]
fn the_bytes_behind_the_1_0_answer_are_read_first() {
    let (sdp, _) = fixture();
    let fake = b"RTSP/1.0 404 Not Found\r\nCSeq: 1\r\n\r\n";
    let length = u8::try_from(fake.len()).expect("short");
    let mut server = |r: &Request| {
        let answer = ok(V1, r, &sdp);
        if r.is("OPTIONS") {
            // A frame begins behind the answer; the rest of it reads like an answer to DESCRIBE.
            return [answer, vec![b'$', 9, 0, length]].concat().into();
        }
        if r.is("DESCRIBE") {
            return [fake.to_vec(), answer].concat().into();
        }
        answer.into()
    };
    let mut player = Player::new(preferred(), URL);
    player.run(SEC, &mut server);
    assert_eq!(player.count("PLAY"), 1, "{:?}", player.events);
    assert_eq!(player.connects.len(), 1);
}

#[test]
fn bytes_behind_the_1_0_answer_that_end_the_connection_are_a_reconnect() {
    let (sdp, _) = fixture();
    let mut server = |r: &Request| {
        let mut answer = ok(V1, r, &sdp);
        if r.is("OPTIONS") && r.connection == 1 {
            answer.extend(b"RTSP/1.0 200 OK\r\nCSeq: 9\r\nX-Pad: ");
            answer.extend(vec![b'q'; 40 << 20]);
        }
        answer.into()
    };
    let mut player = Player::new(preferred(), URL);
    player.run(SEC, &mut server);
    assert_eq!(player.connects.len(), 1);
    assert_eq!(
        player.count("DESCRIBE"),
        0,
        "nothing goes to a broken connection"
    );
    assert_eq!(player.reconnects(), 1);
    player.run(10 * SEC, &mut server);
    assert_eq!(player.count("PLAY"), 1);
}

fn authorized_hosts(player: &Player) -> Vec<&str> {
    let sent = player
        .log
        .iter()
        .filter(|r| r.header("Authorization").is_some());
    let mut hosts: Vec<&str> = sent.map(|r| r.host.as_str()).collect();
    hosts.dedup();
    hosts
}

#[test]
fn credentials_do_not_follow_a_redirect_to_another_server() {
    let (sdp, _) = fixture();
    // What a speaks, and what b does with the probe.
    for (a, b) in [(V2, V2), (V1, V1), (V2, V1), (V1, V2)] {
        let mut server = |r: &Request| {
            let version = if r.host == "a.test" { a } else { b };
            if r.is("OPTIONS") {
                return ok(version, r, &sdp).into();
            }
            if r.header("Authorization").is_none() {
                return status(version, 401, r, DIGEST).into();
            }
            if r.host == "a.test" && r.is("DESCRIBE") {
                return status(version, 302, r, TO_B).into();
            }
            ok(version, r, &sdp).into()
        };
        let mut player = Player::new(preferred(), WITH_USER);
        player.run(SEC, &mut server);
        assert_eq!(authorized_hosts(&player), ["a.test"], "{a} then {b}");
        assert!(player.connects.iter().any(|(host, _)| host == "b.test"));
        assert!(player.log.iter().all(|r| !r.head.contains("secret")));
    }
}

#[test]
fn credentials_of_a_location_are_not_sent() {
    let (sdp, _) = fixture();
    let mut server = |r: &Request| {
        if r.host == "a.test" && r.is("DESCRIBE") {
            let location = "Location: rtsp://user:pw@b.test:8554/live\r\n";
            return status(V2, 302, r, location).into();
        }
        ok(V2, r, &sdp).into()
    };
    let mut player = Player::new(only(), URL);
    player.run(SEC, &mut server);
    assert_eq!(player.count("PLAY"), 1);
    assert!(player.log.iter().all(|r| !r.head.contains("pw")));
}

#[test]
fn a_downgraded_connection_answers_a_challenge_with_the_credentials_it_was_given() {
    let (sdp, _) = fixture();
    let mut server = |r: &Request| {
        if !r.is("OPTIONS") && r.header("Authorization").is_none() {
            return status(V1, 401, r, DIGEST).into();
        }
        ok(V1, r, &sdp).into()
    };
    let mut player = Player::new(preferred(), WITH_USER);
    player.run(SEC, &mut server);
    assert_eq!(player.count("PLAY"), 1);
    let asked = |e: &Event| matches!(e, Event::AuthRequired { .. });
    assert!(!player.events.iter().any(asked), "they were given already");
}

#[test]
fn basic_goes_over_tls_and_not_over_a_plain_connection() {
    let (sdp, _) = fixture();
    let mut server = |r: &Request| {
        if !r.is("OPTIONS") && r.header("Authorization").is_none() {
            return status(V2, 401, r, BASIC).into();
        }
        ok(V2, r, &sdp).into()
    };
    let mut plain = Player::new(only(), WITH_USER);
    plain.run(SEC, &mut server);
    assert_eq!(plain.errors(), [("rtsp_credentials_withheld", true)]);
    assert!(authorized_hosts(&plain).is_empty());
    let mut tls = Player::new(only(), "rtsps://me:secret@a.test/live");
    tls.run(SEC, &mut server);
    assert_eq!(tls.count("PLAY"), 1, "{:?}", tls.errors());
    assert_eq!(authorized_hosts(&tls), ["a.test"]);
}

fn rtptime(frames: &[Vec<u8>], channel: u8) -> u32 {
    let first = frames.iter().find(|f| f[1] == channel).expect("a packet");
    u32::from_be_bytes([first[8], first[9], first[10], first[11]])
}

#[test]
fn the_samples_are_those_of_1_0_with_and_without_rtp_info_and_loss() {
    let (sdp, frames) = fixture();
    let video = rtptime(&frames, 0).wrapping_sub(9_000);
    let audio = rtptime(&frames, 2).wrapping_add(4_800);
    let mut plain = Vec::new();
    // GStreamer's server writes the form of 1.0 in its answers in 2.0 too.
    for (has_info, is_1_0_form) in [(false, false), (true, false), (true, true)] {
        for every in [0, 7] {
            let mut seen = Vec::new();
            for (version, config) in both() {
                let mut server = |r: &Request| {
                    let mut answer = ok(version, r, &sdp);
                    if has_info && r.is("PLAY") {
                        let info = if r.is_2_0() && !is_1_0_form {
                            format!(
                                "RTP-Info: url=\"{URL}/trackID=1\" ssrc=0A13C760:seq=1;rtptime={video},\
                                 url=\"{URL}/trackID=2\" ssrc=0A13C761:seq=1;rtptime={audio}\r\n\r\n"
                            )
                        } else {
                            format!(
                                "RTP-Info: url={URL}/trackID=1;seq=1;rtptime={video},\
                                 url={URL}/trackID=2;seq=1;rtptime={audio}\r\n\r\n"
                            )
                        };
                        answer.truncate(answer.len() - 2);
                        answer.extend(info.bytes());
                    }
                    answer.into()
                };
                let mut player = Player::new(config, URL);
                player.drain(&mut server);
                for (n, frame) in frames.iter().enumerate() {
                    if every == 0 || n % every != 3 {
                        player.give(frame);
                        player.drain(&mut server);
                    }
                }
                player.server_closes();
                player.drain(&mut server);
                seen.push(player.stamps());
            }
            assert!(seen[0].len() > 100);
            assert_eq!(seen[0], seen[1], "info {has_info}, one lost in {every}");
            if every == 0 {
                plain.push(seen.remove(1));
            }
        }
    }
    assert_ne!(plain[0], plain[1], "the RTP-Info of 2.0 moves a track");
    assert_eq!(plain[1], plain[2], "and does in the form of 1.0");
}

#[test]
fn the_channels_the_server_chose_are_the_ones_read() {
    let (sdp, frames) = fixture();
    let mut server = |r: &Request| {
        if !r.is("SETUP") {
            return ok(V2, r, &sdp).into();
        }
        let channels = if r.uri().ends_with("trackID=1") {
            "10-11"
        } else {
            "20-21"
        };
        status(V2, 200, r, &setup_headers(channels)).into()
    };
    let mut player = Player::new(only(), URL);
    player.drain(&mut server);
    player.play(&frames[..100], &mut server);
    assert_eq!(
        player.samples(),
        0,
        "nothing comes on the channels that were offered"
    );
    let moved: Vec<Vec<u8>> = frames[..100]
        .iter()
        .map(|frame| {
            let mut frame = frame.clone();
            frame[1] = if frame[1] < 2 { 10 } else { 20 } + frame[1] % 2;
            frame
        })
        .collect();
    player.play(&moved, &mut server);
    let tracks: std::collections::BTreeSet<u32> = player.stamps().iter().map(|s| s.0).collect();
    assert_eq!(tracks.len(), 2);
}

#[test]
fn rtcp_comes_on_the_next_channel_when_the_server_names_one() {
    let (sdp, _) = fixture();
    let mut server = |r: &Request| {
        if !r.is("SETUP") {
            return ok(V2, r, &sdp).into();
        }
        let channel = if r.uri().ends_with("trackID=1") {
            "10"
        } else {
            "20"
        };
        status(V2, 200, r, &setup_headers(channel)).into()
    };
    let mut player = Player::new(only(), URL);
    player.drain(&mut server);
    for (channel, count) in [(12, 0), (11, 1), (21, 2)] {
        player.give(&support::rtsp_host::sender_report_frame(channel, 1, 0));
        player.drain(&mut server);
        assert_eq!(player.session.rtcp_packet_count(), count, "{channel}");
    }
}

#[test]
fn a_damage_policy_that_refuses_ends_the_pull() {
    let (sdp, frames) = fixture();
    for refuses in [true, false] {
        let mut config = only();
        if refuses {
            let policy =
                DamagePolicy::default().with_severity(Severity::Degraded, Disposition::Fail);
            config = config.with_damage_policy(policy);
        }
        let mut server = |r: &Request| Reply::from(ok(V2, r, &sdp));
        let mut player = Player::new(config, URL);
        player.drain(&mut server);
        player.play(&frames[..50], &mut server);
        let before = player.samples();
        player.give(&[b"junk in between".to_vec(), frames[50..100].concat()].concat());
        player.run(10 * SEC, &mut server);
        assert_eq!(player.connects.len(), 1);
        if refuses {
            assert_eq!(player.errors(), [("damage_refused", true)]);
        } else {
            assert!(player.errors().is_empty());
            assert!(player.samples() > before, "junk costs nothing else");
        }
    }
}

#[test]
fn answers_out_of_order_twice_or_to_nothing_do_not_disturb_the_pull() {
    let (sdp, frames) = fixture();
    let mut last = Vec::new();
    let mut server = |r: &Request| {
        let answer = ok(V2, r, &sdp);
        let to_nothing = b"RTSP/2.0 454 Session Not Found\r\nCSeq: 4242\r\n\r\n".to_vec();
        let twice = [to_nothing, last.clone(), answer.clone(), answer.clone()].concat();
        last = answer;
        twice.into()
    };
    let mut player = Player::new(only(), URL);
    player.drain(&mut server);
    player.play(&frames[..100], &mut server);
    player.run(100 * SEC, &mut server);
    assert_eq!(player.connects.len(), 1);
    assert_eq!(player.count("PLAY"), 1);
    assert_eq!(player.count("SETUP"), 2);
    assert!(player.samples() > 0);
    assert!(player.errors().is_empty(), "{:?}", player.errors());
}

/// What a player's actions and events come to, with the payloads of the sends reduced to the
/// method and the samples and the version notices left out: the same for RTSP 1.0 and 2.0.
fn shape(player: &Player) -> (Vec<String>, Vec<String>) {
    let actions = player
        .actions
        .iter()
        .map(|action| match action {
            broadcast_client::Action::Send { bytes, .. } => {
                let text = String::from_utf8_lossy(bytes);
                format!("Send {}", text.split_whitespace().next().unwrap_or(""))
            }
            broadcast_client::Action::Close { .. } => "Close".to_owned(),
            broadcast_client::Action::TcpConnect { .. } => "TcpConnect".to_owned(),
            other => format!("{other:?}"),
        })
        .collect();
    let events = player
        .events
        .iter()
        .filter_map(|event| match event {
            Event::Sample { .. } | Event::RtspVersion(_) => None,
            other => Some(format!("{other:?}")),
        })
        .collect();
    (actions, events)
}

/// The host says the connection ended: the source answers as it does on main (the 1.0 source,
/// unchanged): no `Close` is asked for the connection the host closed, and the phase of the
/// source is as it was. The same exact actions and events for both versions, playing, waiting
/// for credentials and part way through a setup.
#[test]
fn a_connection_ended_by_the_host_is_handled_as_on_main() {
    let (sdp, frames) = fixture();
    type Scenario = fn(&mut Player, &mut dyn FnMut(&Request) -> Reply, &str, &[Vec<u8>]);
    let scenarios: [(&str, Scenario); 3] = [
        ("playing", |player, server, _, frames| {
            player.play(&frames[..100], server);
            assert!(player.samples() > 0, "playing");
        }),
        ("waiting for credentials", |player, server, _, _| {
            player.run(2 * SEC, server);
            assert!(matches!(
                player.events.last(),
                Some(Event::Status(Status::WaitingForCredentials))
            ));
        }),
        ("during a setup", |player, server, _, _| {
            player.run(2 * SEC, server);
            assert_eq!(player.count("SETUP"), 1, "{:?}", player.log.len());
        }),
    ];
    for (name, scenario) in scenarios {
        let mut shapes = Vec::new();
        for config in [only_1_0(), only_long_probe()] {
            let mut server = |r: &Request| -> Reply {
                let version = if r.is_2_0() { V2 } else { V1 };
                match name {
                    "waiting for credentials" => {
                        if r.header("Authorization").is_none()
                            && (r.is("DESCRIBE") || r.is("OPTIONS"))
                        {
                            return status(version, 401, r, DIGEST).into();
                        }
                        Reply::default()
                    }
                    "during a setup" => {
                        if r.is("SETUP") {
                            Reply::default()
                        } else {
                            ok(version, r, &sdp).into()
                        }
                    }
                    _ => Reply::from(ok(version, r, &sdp)),
                }
            };
            let mut player = Player::new(config, URL);
            scenario(&mut player, &mut server, &sdp, &frames);
            player.actions.clear();
            player.events.clear();
            player.server_closes();
            player.drain(&mut server);
            shapes.push(shape(&player));
        }
        assert_eq!(shapes[1], shapes[0], "{name}: 2.0 as 1.0");
        let (actions, _) = &shapes[1];
        assert!(
            actions.iter().all(|action| action != "Close"),
            "{name}: no Close for the connection the host closed: {actions:?}"
        );
    }
}

/// A failure in `on_data` (bytes the client cannot parse) ends the connection as on main: it is
/// closed and the backoff starts, also while the source waits for credentials (where an end of
/// the connection otherwise waits for them). The same actions and events for both versions.
#[test]
fn a_failure_in_on_data_ends_the_connection_as_on_main() {
    let (sdp, frames) = fixture();
    for waiting_credentials in [false, true] {
        let mut shapes = Vec::new();
        for config in [only_1_0(), only_long_probe()] {
            let mut server = |r: &Request| -> Reply {
                let version = if r.is_2_0() { V2 } else { V1 };
                if waiting_credentials && r.header("Authorization").is_none() {
                    return status(version, 401, r, DIGEST).into();
                }
                Reply::from(ok(version, r, &sdp))
            };
            let mut player = Player::new(config, URL);
            if waiting_credentials {
                player.run(2 * SEC, &mut server);
                assert!(matches!(
                    player.events.last(),
                    Some(Event::Status(Status::WaitingForCredentials))
                ));
            } else {
                player.play(&frames[..100], &mut server);
                assert!(player.samples() > 0);
            }
            player.actions.clear();
            player.events.clear();
            player.give(b"RTSP/9.9 OK\r\n\r\nzzzzzz\r\n\r\n");
            player.drain(&mut server);
            shapes.push(shape(&player));
        }
        let what = if waiting_credentials {
            "waiting for credentials"
        } else {
            "playing"
        };
        assert_eq!(shapes[1], shapes[0], "{what}: 2.0 as 1.0");
        let (actions, events) = &shapes[1];
        assert!(
            actions.iter().any(|action| action == "Close"),
            "{what}: the connection is closed: {actions:?}"
        );
        assert!(
            events
                .last()
                .is_some_and(|event| event.starts_with("Status(Reconnecting")),
            "{what}: the backoff starts: {events:?}"
        );
    }
}

/// A response time that runs out on a keep-alive ends the connection as on main: the connection
/// is dropped, the backoff starts and a new connection is made.
#[test]
fn a_response_time_that_runs_out_drops_the_connection_as_on_main() {
    let (sdp, frames) = fixture();
    let mut short = settings();
    short.timings = short
        .timings
        .with_response_timeout(std::time::Duration::from_secs(1));
    let config = quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp2Only(short));
    let mut server = |r: &Request| Reply::from(ok(V2, r, &sdp));
    let mut player = Player::new(config, URL);
    player.play(&frames[..100], &mut server);
    assert!(player.samples() > 0);
    player.actions.clear();
    player.events.clear();
    // The keep-alive goes out at half the session timeout, 30 s, and is not answered; one second
    // later the response time is over.
    player.run(32 * SEC, &mut |_: &Request| Reply::default());
    let (actions, events) = shape(&player);
    assert!(
        actions.iter().any(|action| action == "Close"),
        "the connection is closed: {actions:?}"
    );
    assert!(
        events
            .last()
            .is_some_and(|event| event.starts_with("Status(Reconnecting")),
        "the backoff starts: {events:?}"
    );
    let after_timeout = player.connects.len();
    player.run(10 * SEC, &mut server);
    assert!(
        player.connects.len() > after_timeout,
        "a new connection is made: {:?}",
        player.connects
    );
}

#[test]
fn a_redirected_1_0_connection_without_a_sample_does_not_confirm_any_server() {
    let (sdp, frames) = fixture();
    let origin = std::cell::Cell::new(true);
    let mut server = |r: &Request| {
        if origin.get() {
            if r.is("OPTIONS") {
                return closing(Vec::new());
            }
            if r.is("DESCRIBE") {
                return status(V1, 302, r, TO_B).into();
            }
        }
        if r.is("PLAY") && r.host == "b.test" {
            return closing(Vec::new());
        }
        ok(if r.is_2_0() { V2 } else { V1 }, r, &sdp).into()
    };
    let mut player = Player::new(preferred(), URL);
    player.run(SEC, &mut server);
    origin.set(false);
    player.run(60 * SEC, &mut server);
    let before = player.samples();
    player.play(&frames[..100], &mut server);
    assert!(player.samples() > before, "{:?}", player.connects);
    player.server_closes();
    player.run(10 * SEC, &mut server);
    let seen = versions(&player);
    let wrong = seen.iter().enumerate().any(|(i, (v, r))| {
        *v == RtspVersion::V1
            && matches!(r, RtspVersionReason::Remembered)
            && seen[..i].iter().any(|(v2, r2)| {
                *v2 == RtspVersion::V2 && matches!(r2, RtspVersionReason::Answered2)
            })
    });
    assert!(!wrong, "{seen:?}");
    assert_eq!(
        seen.last(),
        Some(&(RtspVersion::V2, RtspVersionReason::Remembered)),
        "{seen:?}"
    );
}
