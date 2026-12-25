//! The same source from GStreamer's RTSP server, played over RTSP 1.0 and over RTSP 2.0, gives the same
//! samples. GStreamer is the one independent peer of both versions (see `support::gstreamer`).

use crate::support;

use std::collections::BTreeMap;
use std::time::Duration;

use broadcast_client::rtsp_version::{
    Rtsp2Settings, RtspNotice, RtspVersion, RtspVersionPolicy, RtspVersionReason,
};
use broadcast_client::{Config, ErrorKind, Event, Status};
use broadcast_core::Profile;
use support::gstreamer::{Server, python};
use support::rtsp_tcp::TcpHost;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;
const LIMIT: Duration = Duration::from_secs(40);
const MIN_SAMPLES: usize = 30;
/// Ticks. The A/V aligner places a track by the arrival time of its RTCP sender reports, so a few
/// ticks differ between any two runs, over the same version too.
const STAMP_JITTER: i64 = 16;

#[derive(Debug, PartialEq)]
struct Played {
    config: Vec<String>,
    samples: BTreeMap<u32, Vec<(i64, i64, usize, bool, u64)>>,
}

fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(FNV_OFFSET, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(FNV_PRIME)
    })
}

fn policy_config(policy: RtspVersionPolicy) -> Config {
    test_harness::client::config().with_rtsp_version(policy)
}

fn settings() -> Rtsp2Settings {
    Rtsp2Settings::for_profile(Profile::Device)
}

fn ended(events: &[Event]) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            Event::Status(Status::Reconnecting { .. } | Status::Ended)
                | Event::Error { fatal: true, .. }
        )
    })
}

fn play(url: &str, policy: RtspVersionPolicy) -> (Played, Vec<Event>) {
    let mut host = TcpHost::open(url, policy_config(policy));
    host.run_until(LIMIT, ended);
    let events = std::mem::take(&mut host.events);
    let first_end = events
        .iter()
        .position(|e| {
            matches!(
                e,
                Event::Status(Status::Reconnecting { .. } | Status::Ended)
            )
        })
        .unwrap_or(events.len());
    let played = &events[..first_end];
    let config = played
        .iter()
        .filter_map(|e| match e {
            Event::Tracks(specs) => Some(format!(
                "{:?}",
                specs.iter().map(|s| &s.config).collect::<Vec<_>>()
            )),
            _ => None,
        })
        .last()
        .into_iter()
        .collect();
    let mut samples: BTreeMap<u32, Vec<(i64, i64, usize, bool, u64)>> = BTreeMap::new();
    let mut base: BTreeMap<u32, (i64, i64)> = BTreeMap::new();
    for event in played {
        let Event::Sample { track, sample, .. } = event else {
            continue;
        };
        let dts = sample.timing.and_then(|t| t.dts()).unwrap_or(0);
        let pts = sample.timing.and_then(|t| t.pts()).unwrap_or(0);
        let (base_dts, base_pts) = *base.entry(track.value()).or_insert((dts, pts));
        samples.entry(track.value()).or_default().push((
            dts - base_dts,
            pts - base_pts,
            sample.data.len(),
            sample.flags.is_sync,
            digest(&sample.data),
        ));
    }
    let kept = events[..first_end].to_vec();
    (Played { config, samples }, kept)
}

fn same_over_both_versions(mount: &str) {
    let Some(python) = python() else { return };
    let server = Server::start(&python, None);
    let url = server.url(mount);
    let (one, _) = play(&url, RtspVersionPolicy::Rtsp1Only);
    let (two, events) = play(&url, RtspVersionPolicy::Rtsp2Only(settings()));
    let chosen: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::RtspVersion(chosen) => Some(*chosen),
            _ => None,
        })
        .collect();
    assert_eq!(chosen.len(), 1, "{chosen:?}");
    assert_eq!(chosen[0].version, RtspVersion::V2);
    assert_eq!(chosen[0].reason, RtspVersionReason::Answered2);
    assert!(!chosen[0].downgrade);
    let _ = &server.version;
    let count: usize = one.samples.values().map(Vec::len).sum();
    assert!(count >= MIN_SAMPLES, "only {count} samples over 1.0");
    assert_eq!(one.samples.len(), 2, "video and audio");
    assert_eq!(one.config, two.config, "codec configuration");
    for (track, one_track) in &one.samples {
        let two_track = two.samples.get(track).expect("the same tracks");
        assert_eq!(
            one_track.len(),
            two_track.len(),
            "track {track}: sample count"
        );
        for (n, (a, b)) in one_track.iter().zip(two_track).enumerate() {
            assert_eq!(
                (a.2, a.3, a.4),
                (b.2, b.3, b.4),
                "track {track} sample {n}: size, key flag and payload hash"
            );
            assert!(
                (a.0 - b.0).abs() <= STAMP_JITTER && (a.1 - b.1).abs() <= STAMP_JITTER,
                "track {track} sample {n}: stamps {a:?} and {b:?} differ by more than the wall-clock jitter"
            );
        }
    }
    let _ = RtspNotice::EndOfStream;
    let _ = ErrorKind::RtspRedirected;
}

#[test]
fn rtsp2_gstreamer_h264_with_aac_is_the_same_over_1_0_and_2_0() {
    same_over_both_versions("/h264");
}

#[test]
fn rtsp2_gstreamer_h265_with_aac_is_the_same_over_1_0_and_2_0() {
    same_over_both_versions("/hevc");
}

const USER: &str = "viewer";
const PASSWORD: &str = "open-sesame";

fn digest_run(policy: RtspVersionPolicy, password: &str) -> Vec<Event> {
    let Some(python) = python() else {
        return Vec::new();
    };
    let server = Server::start(&python, Some((USER, PASSWORD)));
    let mut host = TcpHost::open(&server.url("/h264"), policy_config(policy));
    host.credentials(broadcast_auth::Credentials::new(USER, password));
    host.run_until(Duration::from_secs(20), |events| {
        !outcome(events).is_empty()
            || events
                .iter()
                .filter(|e| matches!(e, Event::Sample { .. }))
                .count()
                >= MIN_SAMPLES
    });
    host.events
}

fn samples(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, Event::Sample { .. }))
        .count()
}

fn outcome(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter(|e| {
            matches!(
                e,
                Event::Error { .. } | Event::AuthRejected { .. } | Event::AuthRequired { .. }
            ) || matches!(e, Event::Status(Status::WaitingForCredentials))
        })
        .map(|e| format!("{e:?}"))
        .collect()
}

fn errors(events: &[Event]) -> Vec<String> {
    outcome(events)
}

#[test]
fn rtsp2_gstreamer_digest_with_the_right_credentials_plays_over_2_0() {
    let events = digest_run(RtspVersionPolicy::Rtsp2Only(settings()), PASSWORD);
    if events.is_empty() {
        return;
    }
    assert!(errors(&events).is_empty(), "{:?}", errors(&events));
    assert!(samples(&events) >= MIN_SAMPLES);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::RtspVersion(chosen) if chosen.version == RtspVersion::V2
    )));
}

#[test]
fn rtsp2_gstreamer_digest_with_wrong_credentials_ends_as_it_does_over_1_0() {
    let one = digest_run(RtspVersionPolicy::Rtsp1Only, "wrong");
    if one.is_empty() {
        return;
    }
    let two = digest_run(RtspVersionPolicy::Rtsp2Only(settings()), "wrong");
    assert_eq!(samples(&one), 0);
    assert_eq!(samples(&two), 0);
    eprintln!("1.0: {:?}\n2.0: {:?}", errors(&one), errors(&two));
    assert!(!errors(&one).is_empty(), "1.0 reports a refusal");
    assert_eq!(errors(&one), errors(&two));
}
