//! The RTSP 2.0 path of the session against a scripted server: every step of a play, and every way a
//! connection or a server can fail it.

use crate::support;

use broadcast_client::rtsp_version::{
    Rtsp2Settings, RtspNotice, RtspVersion, RtspVersionPolicy, RtspVersionReason,
};
use broadcast_client::{Config, ErrorKind, Event, Status};
use broadcast_core::Profile;
use support::rtsp_host::{MediaFixture, quiet_config};
use support::rtsp2_peer::{Act, BASE, Host2};

const SEC: u64 = 1_000_000;

fn settings() -> Rtsp2Settings {
    Rtsp2Settings::for_profile(Profile::Device)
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
    assert_eq!(versions(&host), [(RtspVersion::V2, RtspVersionReason::Answered2)]);
    assert!(samples(&host) > 0, "{:?}", host.names());
    assert!(host.names().is_empty(), "{:?}", host.names());
    let _ = (SEC, BASE, Act::Answer, ErrorKind::RtspRedirected, RtspNotice::TornDown, Status::Live);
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
    assert_eq!(host.peer.methods(), ["OPTIONS", "DESCRIBE", "SETUP", "SETUP", "PLAY"]);
    assert_eq!(host.connects, 1);
    play_frames(&mut host, &fixture);
    assert_eq!(versions(&host), [(RtspVersion::V1, RtspVersionReason::Answered1)]);
    assert!(samples(&host) > 0);
    assert!(host.peer.log[1].head.starts_with("DESCRIBE") && host.peer.log[1].head.contains("RTSP/1.0"));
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
fn a_probe_met_by_a_closed_connection_downgrades_on_a_new_one_and_remembers() {
    let (mut host, fixture) = started(preferred());
    host.peer.script.insert("OPTIONS".into(), Act::Close);
    host.drain();
    host.peer.script.clear();
    host.run_for(10 * SEC);
    assert_eq!(host.connects, 2);
    play_frames(&mut host, &fixture);
    let seen = versions(&host);
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(matches!(seen[0], (RtspVersion::V1, RtspVersionReason::NoAnswer(_))));
    assert_eq!(seen[1], (RtspVersion::V1, RtspVersionReason::Remembered));
    assert_eq!(host.peer.count("OPTIONS"), 1, "the second connection does not probe");
    assert!(samples(&host) > 0);
}

#[test]
fn a_silent_probe_times_out_and_downgrades() {
    let (mut host, fixture) = started(short_start(preferred()));
    host.peer.script.insert("OPTIONS".into(), Act::Silent);
    host.run_for(4 * SEC);
    assert_eq!(host.connects, 1);
    host.peer.script.clear();
    host.run_for(2 * SEC);
    assert_eq!(host.connects, 2, "the timed out probe is closed and 1.0 tried");
    play_frames(&mut host, &fixture);
    assert!(samples(&host) > 0);
    assert!(matches!(versions(&host)[0].1, RtspVersionReason::NoAnswer(_)));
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
    assert!(seen.iter().all(|e| *e == ("rtsp_version_unavailable", false)));
    assert!(host.connects >= 2);
    assert!(reconnects(&host) >= 1);
}

#[test]
fn nothing_is_sent_before_the_version_is_known_that_carries_credentials() {
    let (mut host, _) = started(preferred());
    host.session
        .set_credentials(broadcast_auth::Credentials::new("u", "p"), support::rtsp2_peer::ts(0))
        .expect("credentials");
    host.peer.challenge = Some("Digest realm=\"peer\", nonce=\"n0nce\", qop=\"auth\"".into());
    host.drain();
    let probe = &host.peer.log[0];
    assert_eq!(probe.method, "OPTIONS");
    assert!(!probe.head.to_ascii_lowercase().contains("authorization"), "{}", probe.head);
}

#[test]
fn digest_is_answered_in_2_0() {
    let (mut host, fixture) = started(only());
    host.peer.challenge = Some("Digest realm=\"peer\", nonce=\"n0nce\", qop=\"auth\"".into());
    host.session
        .set_credentials(broadcast_auth::Credentials::new("u", "p"), support::rtsp2_peer::ts(0))
        .expect("credentials");
    host.drain();
    assert_eq!(host.peer.count("DESCRIBE"), 2);
    assert!(host.peer.log[2].head.contains("Authorization: Digest"), "{}", host.peer.log[2].head);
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
            .set_credentials(broadcast_auth::Credentials::new("u", "bad"), support::rtsp2_peer::ts(0))
            .expect("credentials");
        host.run_for(5 * SEC);
        let rest: Vec<String> = host
            .events
            .iter()
            .filter(|e| matches!(e, Event::AuthRejected { .. } | Event::AuthRequired { .. } | Event::Status(Status::WaitingForCredentials)))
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
        .set_credentials(broadcast_auth::Credentials::new("u", "p"), support::rtsp2_peer::ts(0))
        .expect("credentials");
    host.run_for(5 * SEC);
    assert_eq!(errors(&host), [("rtsp_credentials_withheld", true)]);
    assert!(host.peer.log.iter().all(|r| !r.head.contains("Authorization")));
}
