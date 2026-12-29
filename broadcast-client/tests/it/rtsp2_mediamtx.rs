//! RTSP 2.0 policies against a real mediamtx, which speaks RTSP 1.0 only: with 2.0 preferred the
//! probe is met by a closed connection and 1.0 plays on a new one, on every reconnect again;
//! with 2.0 only the session ends in a typed error. Both tools are found on `PATH`; without them a
//! test skips, and fails under `REQUIRE_MEDIAMTX_E2E=1`.

use crate::support;

use std::fs;
use std::process::{Command, Stdio};
use std::time::Duration;

use broadcast_client::rtsp_version::{
    Rtsp2Settings, RtspVersion, RtspVersionPolicy, RtspVersionReason,
};
use broadcast_client::{Config, ErrorKind, Event};
use broadcast_core::Profile;
use support::rtsp_tcp::TcpHost;
use test_fixtures::process::{KillOnDrop, free_tcp_port, spawn_group};

const REQUIRE_ENV: &str = "REQUIRE_MEDIAMTX_E2E";
const WARMUP: Duration = Duration::from_secs(4);
const PLAY: Duration = Duration::from_secs(20);
const MIN_SAMPLES: usize = 20;

struct Rig {
    url: String,
    _server: KillOnDrop,
    _publisher: KillOnDrop,
    _dir: test_fixtures::process::Scratch,
}

fn rig() -> Option<Rig> {
    let (Some(mediamtx), Some(ffmpeg)) = (
        test_fixtures::process::tool_path("mediamtx"),
        test_fixtures::process::tool_path("ffmpeg"),
    ) else {
        assert!(
            !std::env::var(REQUIRE_ENV).is_ok_and(|v| v == "1"),
            "{REQUIRE_ENV}=1 and mediamtx or ffmpeg is missing"
        );
        eprintln!("SKIP rtsp2_mediamtx: mediamtx and ffmpeg must be on PATH");
        return None;
    };
    let dir = test_fixtures::process::scratch_dir("rtsp2-mediamtx");
    let port = free_tcp_port();
    let config = dir.join("mediamtx.yml");
    fs::write(
        &config,
        format!(
            "logLevel: error\napi: no\nmetrics: no\npprof: no\nplayback: no\nrtmp: no\nhls: no\n\
             webrtc: no\nsrt: no\nmoq: no\nrtspTransports: [tcp]\nrtspEncryption: \"no\"\n\
             rtspAddress: 127.0.0.1:{port}\npaths:\n  all_others:\n"
        ),
    )
    .expect("config");
    let quiet = |command: &mut Command| {
        command
            .current_dir(&*dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    };
    let mut server = Command::new(mediamtx);
    server.arg(&config);
    quiet(&mut server);
    let server = spawn_group(&mut server).expect("mediamtx");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(test_fixtures::process::wait_for_port(
            std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        ));
    let url = format!("rtsp://127.0.0.1:{port}/live");
    let mut publisher = Command::new(ffmpeg);
    publisher
        .args(["-v", "error", "-re", "-stream_loop", "-1", "-i"])
        .arg(test_fixtures::path("mkv/h264-aac.mkv"))
        .args(["-c", "copy", "-f", "rtsp", "-rtsp_transport", "tcp"])
        .arg(&url);
    quiet(&mut publisher);
    let publisher = spawn_group(&mut publisher).expect("ffmpeg");
    std::thread::sleep(WARMUP);
    Some(Rig {
        url,
        _server: server,
        _publisher: publisher,
        _dir: dir,
    })
}

fn config(policy: RtspVersionPolicy) -> Config {
    test_harness::client::config().with_rtsp_version(policy)
}

fn settings() -> Rtsp2Settings {
    Rtsp2Settings::preset(Profile::Device)
}

fn samples(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, Event::Sample { .. }))
        .count()
}

fn versions(events: &[Event]) -> Vec<(RtspVersion, RtspVersionReason, bool)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::RtspVersion(chosen) => Some((chosen.version, chosen.reason, chosen.downgrade)),
            _ => None,
        })
        .collect()
}

#[test]
fn rtsp2_mediamtx_preferred_downgrades_to_1_0_and_remembers_it_on_reconnect() {
    let Some(rig) = rig() else { return };
    let mut host = TcpHost::open(
        &rig.url,
        config(RtspVersionPolicy::Rtsp2Preferred(settings())),
    );
    assert!(
        host.run_until(PLAY, |events| samples(events) >= MIN_SAMPLES),
        "no samples: {:?}",
        versions(&host.events)
    );
    let first = versions(&host.events);
    assert!(first.len() <= 2, "{first:?}");
    assert!(
        first.iter().all(|v| v.0 == RtspVersion::V1 && v.2),
        "{first:?}"
    );
    let first = &first[..1];
    assert!(first[0].2, "a downgrade is reported as one");
    assert!(
        matches!(
            first[0].1,
            RtspVersionReason::Answered1
                | RtspVersionReason::VersionNotSupported
                | RtspVersionReason::NoAnswer(_)
        ),
        "{first:?}"
    );
    let seen = samples(&host.events);
    let connects = host.connects;
    let now = host.elapsed();
    host.session
        .reconnect(broadcast_core::stage::Instant::after_epoch(now));
    assert!(
        host.run_until(PLAY, |events| samples(events) >= seen + MIN_SAMPLES),
        "no samples after the reconnect"
    );
    assert_eq!(
        host.connects,
        connects + 1,
        "the server is remembered as 1.0 once it has played: the reconnect sends 1.0"
    );
    let all = versions(&host.events);
    assert!(
        matches!(
            all.last(),
            Some((RtspVersion::V1, RtspVersionReason::Remembered, true))
        ),
        "{all:?}"
    );
}

#[test]
fn rtsp2_mediamtx_only_ends_in_a_typed_error() {
    let Some(rig) = rig() else { return };
    let mut host = TcpHost::open(&rig.url, config(RtspVersionPolicy::Rtsp2Only(settings())));
    assert!(
        host.run_until(PLAY, |events| {
            events.iter().any(|e| {
                matches!(
                    e,
                    Event::Error {
                        kind: ErrorKind::RtspVersionUnavailable { .. },
                        ..
                    }
                )
            })
        }),
        "no typed error"
    );
    assert_eq!(samples(&host.events), 0);
    let retried = host.run_until(PLAY, |events| {
        events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Event::Error {
                        kind: ErrorKind::RtspVersionUnavailable { .. },
                        ..
                    }
                )
            })
            .count()
            >= 2
    });
    assert!(
        retried,
        "an unanswered probe is retried by the reconnect rules"
    );
    assert_eq!(samples(&host.events), 0);
}
