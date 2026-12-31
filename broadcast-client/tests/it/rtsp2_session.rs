//! The RTSP 2.0 path of the session against a scripted server: every step of a play, and every way a
//! connection or a server can fail it.

use crate::support;

use broadcast_client::rtsp_version::{
    Rtsp2Settings, RtspNotice, RtspVersion, RtspVersionPolicy, RtspVersionReason,
};
use broadcast_client::{Config, Event, Status};
use broadcast_core::Profile;
use support::rtsp_host::{MediaFixture, quiet_config};
use support::rtsp2_peer::{Act, BASE, Host2};

const SEC: u64 = 1_000_000;

fn settings() -> Rtsp2Settings {
    Rtsp2Settings::preset(Profile::Device)
}

fn config(policy: RtspVersionPolicy) -> Config {
    quiet_config().with_rtsp_version(policy)
}

fn preferred() -> Config {
    config(RtspVersionPolicy::Rtsp2Preferred(settings()))
}

fn only() -> Config {
    config(RtspVersionPolicy::Rtsp2Only(settings()))
}

fn versions(host: &Host2) -> Vec<(RtspVersion, RtspVersionReason)> {
    host.events
        .iter()
        .filter_map(|e| match e {
            Event::RtspVersion(c) => Some((c.version, c.reason)),
            _ => None,
        })
        .collect()
}

fn samples(host: &Host2) -> usize {
    host.events
        .iter()
        .filter(|e| matches!(e, Event::Sample { .. }))
        .count()
}

fn started(config: Config) -> (Host2, MediaFixture) {
    let fixture = MediaFixture::load();
    let host = Host2::new(config, &fixture);
    (host, fixture)
}

fn play_frames(host: &mut Host2, fixture: &MediaFixture) {
    for frame in fixture.frames() {
        host.send_to_session(&frame);
    }
}

#[test]
fn a_probe_answered_in_2_0_plays_in_2_0() {
    let (mut host, fixture) = started(preferred());
    host.drain();
    assert_eq!(
        host.peer.methods(),
        ["OPTIONS", "DESCRIBE", "SETUP", "SETUP", "PLAY"]
    );
    play_frames(&mut host, &fixture);
    assert_eq!(
        versions(&host),
        [(RtspVersion::V2, RtspVersionReason::Answered2)]
    );
    assert!(samples(&host) > 0, "{:?}", host.names());
    assert!(host.names().is_empty(), "{:?}", host.names());
}

fn short_start(mut config: Config) -> Config {
    config.ts_http.start_timeout = std::time::Duration::from_secs(5);
    config
}

fn errors(host: &Host2) -> Vec<(&'static str, bool)> {
    host.events
        .iter()
        .filter_map(|e| match e {
            Event::Error { kind, fatal } => Some((kind.name(), *fatal)),
            _ => None,
        })
        .collect()
}

fn reconnects(host: &Host2) -> usize {
    host.events
        .iter()
        .filter(|e| matches!(e, Event::Status(Status::Reconnecting { .. })))
        .count()
}

#[test]
fn a_probe_answered_in_1_0_downgrades_on_the_same_connection() {
    let (mut host, fixture) = started(preferred());
    host.peer.rtsp1 = true;
    host.drain();
    assert_eq!(
        host.peer.methods(),
        ["OPTIONS", "DESCRIBE", "SETUP", "SETUP", "PLAY"]
    );
    assert_eq!(host.connects, 1);
    play_frames(&mut host, &fixture);
    assert_eq!(
        versions(&host),
        [(RtspVersion::V1, RtspVersionReason::Answered1)]
    );
    let downgrade = host.events.iter().find_map(|e| match e {
        Event::RtspVersion(chosen) => Some(chosen.downgrade),
        _ => None,
    });
    assert_eq!(downgrade, Some(true));
    assert_eq!(
        host.peer.log[1].cseq,
        host.peer.log[0].cseq + 1,
        "CSeq goes on over the downgrade"
    );
    assert!(samples(&host) > 0);
    assert!(
        host.peer.log[1].head.starts_with("DESCRIBE") && host.peer.log[1].head.contains("RTSP/1.0")
    );
}

#[test]
fn a_505_to_the_probe_downgrades_and_says_why() {
    let (mut host, fixture) = started(preferred());
    host.peer.script.insert("OPTIONS".into(), Act::Status(505));
    host.drain();
    play_frames(&mut host, &fixture);
    assert_eq!(
        versions(&host),
        [(RtspVersion::V1, RtspVersionReason::VersionNotSupported)]
    );
    assert!(samples(&host) > 0);
}

#[test]
fn a_probe_met_by_a_closed_connection_downgrades_on_a_new_one() {
    let (mut host, fixture) = started(preferred());
    host.peer.script.insert("OPTIONS".into(), Act::Close);
    host.drain();
    host.peer.script.clear();
    host.run_for(10 * SEC);
    assert_eq!(host.connects, 2);
    play_frames(&mut host, &fixture);
    let seen = versions(&host);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(matches!(
        seen[0],
        (RtspVersion::V1, RtspVersionReason::NoAnswer(_))
    ));
    assert_eq!(
        host.peer.count("OPTIONS"),
        1,
        "the second connection does not probe"
    );
    assert!(samples(&host) > 0);
}

#[test]
fn a_silent_probe_times_out_and_downgrades() {
    let (mut host, fixture) = started(preferred());
    host.peer.script.insert("OPTIONS".into(), Act::Silent);
    host.run_for(19 * SEC / 10);
    assert_eq!(host.connects, 1, "the probe's own bound is 2 s");
    host.peer.script.clear();
    host.run_for(2 * SEC);
    assert_eq!(
        host.connects, 2,
        "the timed out probe is closed and 1.0 tried"
    );
    play_frames(&mut host, &fixture);
    assert!(samples(&host) > 0);
    assert!(matches!(
        versions(&host)[0].1,
        RtspVersionReason::NoAnswer(_)
    ));
}

#[test]
fn a_slow_connect_does_not_use_up_the_probes_time() {
    let (mut host, fixture) = started(preferred());
    host.connect_takes = 5 * SEC / 2;
    host.drain();
    assert_eq!(
        host.peer.methods(),
        ["OPTIONS", "DESCRIBE", "SETUP", "SETUP", "PLAY"],
        "the probe's 2 s run from when the connection stood"
    );
    play_frames(&mut host, &fixture);
    assert_eq!(
        versions(&host),
        [(RtspVersion::V2, RtspVersionReason::Answered2)]
    );
}

#[test]
fn a_slow_connect_does_not_break_the_1_0_connection_after_a_closed_probe() {
    let (mut host, fixture) = started(preferred());
    host.connect_takes = 5 * SEC / 2;
    host.peer.script.insert("OPTIONS".into(), Act::Close);
    host.drain();
    host.peer.script.clear();
    host.run_for(10 * SEC);
    assert_eq!(host.connects, 2);
    play_frames(&mut host, &fixture);
    assert!(samples(&host) > 0, "{:?}", host.names());
    assert_eq!(host.peer.count("OPTIONS"), 1);
}

#[test]
fn only_2_0_refuses_a_1_0_answer_for_good() {
    let (mut host, _) = started(only());
    host.peer.rtsp1 = true;
    host.drain();
    host.run_for(10 * SEC);
    assert_eq!(errors(&host), [("rtsp_version_unavailable", true)]);
    assert_eq!(host.connects, 1);
    assert_eq!(host.peer.methods(), ["OPTIONS"]);
    assert_eq!(samples(&host), 0);
}

#[test]
fn only_2_0_refuses_a_505_for_good() {
    let (mut host, _) = started(only());
    host.peer.script.insert("OPTIONS".into(), Act::Status(505));
    host.run_for(10 * SEC);
    assert_eq!(errors(&host), [("rtsp_version_unavailable", true)]);
}

#[test]
fn only_2_0_retries_a_probe_nobody_answered_by_the_reconnect_rules() {
    let (mut host, _) = started(only());
    host.peer.script.insert("OPTIONS".into(), Act::Close);
    host.run_for(60 * SEC);
    let seen = errors(&host);
    assert!(seen.len() >= 2, "{seen:?}");
    assert!(
        seen.iter()
            .all(|e| *e == ("rtsp_version_unavailable", false))
    );
    assert!(host.connects >= 2);
    assert!(reconnects(&host) >= 1);
}

#[test]
fn nothing_is_sent_before_the_version_is_known_that_carries_credentials() {
    let (mut host, _) = started(preferred());
    host.session
        .set_credentials(
            broadcast_auth::Credentials::new("u", "p"),
            support::rtsp2_peer::ts(0),
        )
        .expect("credentials");
    host.peer.challenge = Some("Digest realm=\"peer\", nonce=\"n0nce\", qop=\"auth\"".into());
    host.drain();
    let probe = &host.peer.log[0];
    assert_eq!(probe.method, "OPTIONS");
    assert!(
        !probe.head.to_ascii_lowercase().contains("authorization"),
        "{}",
        probe.head
    );
}

#[test]
fn digest_is_answered_in_2_0() {
    let (mut host, fixture) = started(only());
    host.peer.challenge = Some("Digest realm=\"peer\", nonce=\"n0nce\", qop=\"auth\"".into());
    host.session
        .set_credentials(
            broadcast_auth::Credentials::new("u", "p"),
            support::rtsp2_peer::ts(0),
        )
        .expect("credentials");
    host.drain();
    assert_eq!(host.peer.count("DESCRIBE"), 2);
    assert!(
        host.peer.log[2].head.contains("Authorization: Digest"),
        "{}",
        host.peer.log[2].head
    );
    play_frames(&mut host, &fixture);
    assert!(samples(&host) > 0);
    assert!(errors(&host).is_empty());
}

#[test]
fn wrong_credentials_in_2_0_end_as_they_do_in_1_0() {
    let ended = |config: Config, rtsp1: bool| {
        let (mut host, _) = started(config);
        host.peer.rtsp1 = rtsp1;
        host.peer.challenge = Some("Digest realm=\"peer\", nonce=\"n0nce\", qop=\"auth\"".into());
        host.peer.reject_auth = true;
        host.session
            .set_credentials(
                broadcast_auth::Credentials::new("u", "bad"),
                support::rtsp2_peer::ts(0),
            )
            .expect("credentials");
        host.run_for(5 * SEC);
        let rest: Vec<String> = host
            .events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Event::AuthRejected { .. }
                        | Event::AuthRequired { .. }
                        | Event::Status(Status::WaitingForCredentials)
                )
            })
            .map(|e| format!("{e:?}"))
            .collect();
        (rest, host.peer.count("DESCRIBE"))
    };
    let one = ended(config(RtspVersionPolicy::Rtsp1Only), true);
    let two = ended(only(), false);
    assert!(!one.0.is_empty());
    assert_eq!(one, two);
}

#[test]
fn basic_credentials_are_not_sent_over_a_plain_2_0_connection() {
    let (mut host, _) = started(only());
    host.peer.challenge = Some("Basic realm=\"peer\"".into());
    host.session
        .set_credentials(
            broadcast_auth::Credentials::new("u", "p"),
            support::rtsp2_peer::ts(0),
        )
        .expect("credentials");
    host.run_for(5 * SEC);
    assert_eq!(errors(&host), [("rtsp_credentials_withheld", true)]);
    assert!(
        host.peer
            .log
            .iter()
            .all(|r| !r.head.contains("Authorization"))
    );
}

fn server_request(method: &str, uri: &str, headers: &str) -> Vec<u8> {
    format!("{method} {uri} RTSP/2.0\r\nCSeq: 77\r\n{headers}\r\n\r\n").into_bytes()
}

fn playing(config: Config) -> (Host2, MediaFixture) {
    let (mut host, fixture) = started(config);
    host.drain();
    let frames = fixture.frames();
    for frame in frames.iter().take(frames.len() / 4) {
        host.send_to_session(frame);
    }
    assert!(samples(&host) > 0);
    (host, fixture)
}

fn session_header() -> String {
    format!("Session: {}", support::rtsp2_peer::SESSION)
}

#[test]
fn a_connection_lost_while_playing_reconnects_without_probing_again() {
    let (mut host, fixture) = playing(preferred());
    host.peer_closes();
    host.run_for(10 * SEC);
    assert_eq!(host.connects, 2);
    assert_eq!(host.peer.count("OPTIONS"), 1);
    assert!(reconnects(&host) >= 1);
    let before = samples(&host);
    play_frames(&mut host, &fixture);
    assert!(samples(&host) > before);
    assert_eq!(
        versions(&host).last(),
        Some(&(RtspVersion::V2, RtspVersionReason::Remembered))
    );
}

#[test]
fn a_connection_lost_while_setting_up_is_retried() {
    let (mut host, _) = started(preferred());
    host.peer.script.insert("SETUP".into(), Act::Close);
    host.drain();
    host.peer.script.clear();
    host.run_for(10 * SEC);
    assert!(host.connects >= 2);
    assert!(host.peer.count("PLAY") >= 1, "{:?}", host.peer.methods());
}

#[test]
fn a_server_silent_at_each_step_is_given_up_on_at_the_start_timeout() {
    for step in ["DESCRIBE", "SETUP", "PLAY"] {
        let (mut host, _) = started(short_start(preferred()));
        host.peer.script.insert(step.into(), Act::Silent);
        host.run_for(4 * SEC);
        assert_eq!(host.connects, 1, "{step}");
        host.run_for(4 * SEC);
        assert!(
            host.connects >= 2 || reconnects(&host) >= 1,
            "{step}: {:?}",
            host.names()
        );
        assert_eq!(samples(&host), 0);
        let steps = host.actions.len();
        assert!(steps < 200, "{step}: {steps} actions");
    }
}

#[test]
fn a_remembered_2_0_answered_in_1_0_plays_in_1_0() {
    let (mut host, fixture) = playing(preferred());
    host.peer_closes();
    host.peer.rtsp1 = true;
    host.run_for(10 * SEC);
    assert_eq!(host.peer.count("OPTIONS"), 1, "{:?}", host.peer.methods());
    assert_eq!(host.connects, 3);
    play_frames(&mut host, &fixture);
    assert_eq!(
        versions(&host).last(),
        Some(&(RtspVersion::V1, RtspVersionReason::Answered1))
    );
}

#[test]
fn only_2_0_ends_for_good_when_a_remembered_2_0_is_answered_in_1_0() {
    let (mut host, _) = playing(only());
    host.peer_closes();
    host.peer.rtsp1 = true;
    host.run_for(10 * SEC);
    assert!(
        errors(&host).contains(&("rtsp_version_unavailable", true)),
        "{:?}",
        errors(&host)
    );
}

#[test]
fn end_of_stream_is_told_and_the_source_reconnects() {
    let (mut host, _) = playing(preferred());
    host.send_to_session(&server_request(
        "PLAY_NOTIFY",
        BASE,
        &format!("{}\r\nNotify-Reason: end-of-stream", session_header()),
    ));
    assert!(
        host.events
            .iter()
            .any(|e| matches!(e, Event::RtspNotice(RtspNotice::EndOfStream)))
    );
    assert!(
        host.peer.replies.iter().any(|r| r.contains("200")),
        "{:?}",
        host.peer.replies
    );
    host.run_for(10 * SEC);
    assert!(host.connects >= 2);
    assert!(host.peer.count("TEARDOWN") >= 1);
}

#[test]
fn a_redirect_is_told_and_never_followed() {
    let (mut host, _) = playing(preferred());
    host.send_to_session(&server_request(
        "REDIRECT",
        BASE,
        &format!(
            "{}\r\nLocation: rtsp://user:pw@other.test:8554/moved\r\nTerminate-Reason: Server-Admin;user-msg=\"Moving\"",
            session_header()
        ),
    ));
    host.run_for(10 * SEC);
    let location = host.events.iter().find_map(|e| match e {
        Event::RtspNotice(RtspNotice::Redirect { location, .. }) => Some(location.clone()),
        _ => None,
    });
    let location = location.expect("a redirect notice").expect("a location");
    assert_eq!(location.as_str(), "rtsp://other.test:8554/moved");
    assert!(
        errors(&host).contains(&("rtsp_redirected", true)),
        "{:?}",
        errors(&host)
    );
    assert_eq!(host.connects, 1, "it was not followed");
}

#[test]
fn a_teardown_from_the_server_is_told_and_the_source_reconnects() {
    let (mut host, fixture) = playing(preferred());
    host.send_to_session(&server_request(
        "TEARDOWN",
        BASE,
        &format!("{}\r\nTerminate-Reason: Session-Timeout", session_header()),
    ));
    assert!(
        host.events
            .iter()
            .any(|e| matches!(e, Event::RtspNotice(RtspNotice::TornDown)))
    );
    host.run_for(10 * SEC);
    assert!(host.connects >= 2, "{:?}", host.names());
    let before = samples(&host);
    play_frames(&mut host, &fixture);
    assert!(samples(&host) > before);
}

#[test]
fn the_session_is_kept_alive_and_torn_down_on_close() {
    let (mut host, _) = playing(preferred());
    host.run_for(100 * SEC);
    let keep = host
        .peer
        .log
        .iter()
        .filter(|r| {
            r.method == "GET_PARAMETER" || r.method == "SET_PARAMETER" || r.method == "OPTIONS"
        })
        .count();
    assert!(keep >= 2, "{:?}", host.peer.methods());
    host.session.close(support::rtsp2_peer::ts(host.now));
    host.drain();
    assert_eq!(host.peer.methods().last().copied(), Some("TEARDOWN"));
}

#[test]
fn media_properties_changes_are_told() {
    let (mut host, _) = playing(preferred());
    host.send_to_session(&server_request(
        "PLAY_NOTIFY",
        BASE,
        &format!(
            "{}\r\nNotify-Reason: media-properties-update\r\nMedia-Properties: No-Seeking\r\nMedia-Range: npt=0-\r\nRange: npt=0-\r\nDate: Tue, 15 Nov 1994 08:12:31 GMT",
            session_header()
        ),
    ));
    assert!(
        host.events
            .iter()
            .any(|e| matches!(e, Event::RtspNotice(RtspNotice::MediaPropertiesChanged)))
    );
}

#[test]
fn a_server_that_gives_two_streams_the_same_channels_fails_the_connection() {
    let (mut host, _) = started(preferred());
    host.peer.fixed_channels = Some((0, 1));
    host.run_for(10 * SEC);
    assert!(host.connects >= 2, "{:?}", host.peer.methods());
    assert_eq!(samples(&host), 0);
}

#[test]
fn a_stream_controlled_from_another_host_is_dropped_and_the_rest_plays() {
    let (mut host, _) = started(preferred());
    host.peer.sdp = host
        .peer
        .sdp
        .replacen("trackID=1", "rtsp://elsewhere.test/x", 1);
    host.drain();
    assert_eq!(host.peer.count("SETUP"), 1);
    assert!(
        host.peer.log[2].uri.ends_with("trackID=2"),
        "{}",
        host.peer.log[2].uri
    );
    assert_eq!(host.peer.count("PLAY"), 1);
    assert!(
        errors(&host).contains(&("track_dropped", false)),
        "{:?}",
        errors(&host)
    );
}

#[test]
fn a_connection_that_fails_before_a_sample_forgets_the_version_and_probes_again() {
    let (mut host, _) = playing(preferred());
    host.peer_closes();
    host.peer.script.insert("SETUP".into(), Act::Close);
    host.run_for(10 * SEC);
    host.peer.script.clear();
    host.run_for(30 * SEC);
    assert!(host.peer.count("OPTIONS") >= 2, "{:?}", host.peer.methods());
    assert!(host.connects >= 3);
}

#[test]
fn a_1_0_connection_after_an_unanswered_probe_remembers_its_server_once_it_has_a_sample() {
    let (mut host, fixture) = started(preferred());
    host.peer.script.insert("OPTIONS".into(), Act::Close);
    host.peer.script.insert("PLAY".into(), Act::Close);
    host.drain();
    host.peer.script.clear();
    host.run_for(SEC / 2);
    host.drain();
    host.run_for(SEC);
    assert_eq!(host.peer.count("OPTIONS"), 1, "{:?}", host.peer.methods());
    assert_eq!(host.peer.count("PLAY"), 1, "{:?}", host.peer.methods());
    assert_eq!(samples(&host), 0);
    assert!(matches!(
        versions(&host).last(),
        Some((RtspVersion::V1, RtspVersionReason::NoAnswer(_)))
    ));
    host.peer_closes();
    host.peer.script.insert("OPTIONS".into(), Act::Close);
    host.run_for(10 * SEC);
    assert_eq!(host.peer.count("OPTIONS"), 2, "{:?}", host.peer.methods());
    assert_eq!(samples(&host), 0);
    assert!(matches!(
        versions(&host).last(),
        Some((RtspVersion::V1, RtspVersionReason::NoAnswer(_)))
    ));
    host.peer_closes();
    host.peer.script.clear();
    host.run_for(10 * SEC);
    assert_eq!(host.peer.count("OPTIONS"), 3, "{:?}", host.peer.methods());
    play_frames(&mut host, &fixture);
    assert!(samples(&host) > 0);
    assert_eq!(
        versions(&host).last(),
        Some(&(RtspVersion::V2, RtspVersionReason::Answered2))
    );
    let probes = host.peer.count("OPTIONS");
    host.peer_closes();
    host.run_for(10 * SEC);
    assert_eq!(
        versions(&host).last(),
        Some(&(RtspVersion::V2, RtspVersionReason::Remembered))
    );
    assert_eq!(host.peer.count("OPTIONS"), probes);
}

#[test]
fn a_1_0_connection_that_never_reached_a_sample_does_not_confirm_its_server() {
    let (mut host, fixture) = started(preferred());
    host.peer.script.insert("OPTIONS".into(), Act::Close);
    host.peer.script.insert("PLAY".into(), Act::Close);
    host.drain();
    host.peer.script.clear();
    host.run_for(SEC / 2);
    host.drain();
    host.run_for(SEC);
    assert_eq!(host.peer.count("PLAY"), 1, "{:?}", host.peer.methods());
    assert_eq!(samples(&host), 0);
    host.peer_closes();
    host.peer.script.clear();
    host.drain();
    host.run_for(20 * SEC);
    let seen = versions(&host);
    assert!(
        seen.last() == Some(&(RtspVersion::V2, RtspVersionReason::Answered2)),
        "{seen:?} {:?}",
        host.peer.methods()
    );
    let before = samples(&host);
    play_frames(&mut host, &fixture);
    assert!(samples(&host) > before);
    host.peer_closes();
    host.run_for(10 * SEC);
    assert_eq!(
        versions(&host).last(),
        Some(&(RtspVersion::V2, RtspVersionReason::Remembered)),
        "{:?}",
        versions(&host)
    );
    assert!(
        !versions(&host)
            .iter()
            .any(|(v, r)| *v == RtspVersion::V1 && matches!(r, RtspVersionReason::Remembered)),
        "the 2.0 connection must not remember the server as 1.0: {:?}",
        versions(&host)
    );
}
