//! Measurement harness for the RTSP version choice against a real server: time to the first sample for
//! `Rtsp1Only` against the `Config::for_profile` default (~Rtsp2Preferred), 5 runs each, first connect and
//! reconnect. Run with `cargo test -p broadcast-client --all-features --test it rtsp_auto_measure -- --ignored --nocapture`.

use crate::support;

use std::time::{Duration, Instant};

use broadcast_client::rtsp_version::{RtspVersion, RtspVersionPolicy};
use broadcast_client::{Config, Event, SourceKind};
use support::rtsp_tcp::TcpHost;

const RUNS: usize = 5;
const WAIT: Duration = Duration::from_secs(30);

fn config(policy: RtspVersionPolicy) -> Config {
    test_harness::client::config().with_rtsp_version(policy)
}

fn policy_of(name: &str) -> Config {
    match name {
        "1.0" => config(RtspVersionPolicy::Rtsp1Only),
        _ => Config::for_profile(broadcast_core::Profile::Server, SourceKind::Rtsp),
    }
}

fn run(url: &str, config: Config) -> (Duration, u32, Vec<(RtspVersion, &'static str)>) {
    let start = Instant::now();
    let mut host = TcpHost::open(url, config);
    let mut first_sample = None;
    while start.elapsed() < WAIT {
        host.step();
        if first_sample.is_none()
            && host
                .events
                .iter()
                .any(|e| matches!(e, Event::Sample { .. }))
        {
            first_sample = Some(start.elapsed());
            break;
        }
    }
    let t = first_sample.unwrap_or(WAIT);
    let _ = &mut host;
    let versions = host
        .events
        .iter()
        .filter_map(|e| match e {
            Event::RtspVersion(c) => Some((c.version, c.reason.name())),
            _ => None,
        })
        .collect();
    (t, host.connects as u32, versions)
}

fn measure_reconnect(
    url: &str,
    config: Config,
) -> (Duration, u32, Vec<(RtspVersion, &'static str)>) {
    let start = Instant::now();
    let mut host = TcpHost::open(url, config);
    let mut first = false;
    while start.elapsed() < WAIT {
        host.step();
        if host
            .events
            .iter()
            .any(|e| matches!(e, Event::Sample { .. }))
        {
            first = true;
            break;
        }
    }
    if !first {
        return (WAIT, host.connects as u32, Vec::new());
    }
    let connects_before = host.connects;
    let reconnect_start = Instant::now();
    host.session
        .reconnect(broadcast_core::stage::Instant::after_epoch(host.elapsed()));
    host.events.clear();
    let mut got = None;
    while reconnect_start.elapsed() < WAIT {
        host.step();
        if host.connects > connects_before
            && host
                .events
                .iter()
                .any(|e| matches!(e, Event::Sample { .. }))
        {
            got = Some(reconnect_start.elapsed());
            break;
        }
    }
    let v = host
        .events
        .iter()
        .filter_map(|e| match e {
            Event::RtspVersion(c) => Some((c.version, c.reason.name())),
            _ => None,
        })
        .collect();
    (
        got.unwrap_or(WAIT),
        (host.connects - connects_before) as u32,
        v,
    )
}

#[test]
#[ignore]
fn measure_first_sample_time() {
    let url = std::env::var("RTSP_AUTO_URL").expect("RTSP_AUTO_URL");
    for name in ["1.0", "auto"] {
        let mut first = Vec::new();
        let mut again = Vec::new();
        let mut info = None;
        let mut first_connects = Vec::new();
        for _ in 0..RUNS {
            let (t, c, v) = run(&url, policy_of(name));
            first.push(t);
            first_connects.push(c);
            if info.is_none() {
                info = Some((c, v));
            }
        }
        let mut again_info = None;
        for _ in 0..RUNS {
            let cfg = policy_of(name);
            let (t, _, v) = measure_reconnect(&url, cfg);
            again.push(t);
            if again_info.is_none() {
                again_info = Some(v);
            }
        }
        let mean = |v: &[Duration]| v.iter().map(|d| d.as_secs_f64()).sum::<f64>() / v.len() as f64;
        eprintln!(
            "RESULT {name}: first mean {:.3}s {:?} connects {:?} info {:?}; again mean {:.3}s {:?} againinfo {:?}",
            mean(&first),
            first
                .iter()
                .map(|d| format!("{:.3}", d.as_secs_f64()))
                .collect::<Vec<_>>(),
            first_connects,
            info,
            mean(&again),
            again
                .iter()
                .map(|d| format!("{:.3}", d.as_secs_f64()))
                .collect::<Vec<_>>(),
            again_info,
        );
    }
}
