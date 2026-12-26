//! A Smooth session whose origin serves no fragment for a while, on injected time.

use broadcast_client::{Event, SourceKind};
use test_harness::smooth_live::{self, AUDIO, TICKS_PER_SECOND, VIDEO};

use crate::support::hls_host::{Host, Reply, SEC, status_only};

const URL: &str = "http://origin.test/Manifest";
const CHUNK_S: u64 = 2;
const CHUNK_TICKS: u64 = CHUNK_S * TICKS_PER_SECOND;
const FIRST_EDGE: u64 = 100;
const DOWN: u64 = 20;

/// Serve what a live origin keeping `window` chunks has at the host's time.
fn route(host: &mut Host, window: u64, outage: u64) {
    let second = host.now / SEC;
    let edge = FIRST_EDGE + second / CHUNK_S;
    let held = edge - window..edge;
    let manifest = smooth_live::manifest(&[held.clone(), held.clone()], [CHUNK_S; 2], true);
    host.ok(URL, manifest);
    let down = (DOWN..DOWN + outage).contains(&second);
    let paths = ["64528)/Fragments(video", "98429)/Fragments(audio"];
    for (stream, path) in paths.into_iter().enumerate() {
        for chunk in edge - window - 1..edge {
            let start = chunk * CHUNK_TICKS;
            let reply = if down || !held.contains(&chunk) {
                status_only(404)
            } else {
                Reply::Ok(smooth_live::fragment(stream, start))
            };
            let url = format!("http://origin.test/QualityLevels({path}={start})");
            host.route(&url, vec![reply]);
        }
    }
}

#[test]
fn a_smooth_session_plays_again_after_an_outage_of_the_fragments() {
    for (window, outage) in [(8, 20), (30, 70)] {
        let label = format!("window {window}, outage {outage} s");
        let mut config = test_harness::client::config();
        config.kind = SourceKind::Smooth;
        let mut host = Host::new(URL, config);
        let end = DOWN + outage;
        let mut before = 0;
        while host.now < (end + 40) * SEC {
            route(&mut host, window, outage);
            if host.now < DOWN * SEC {
                before = host.events.len();
            }
            assert!(host.step(), "{label}: nothing left to do");
        }
        let edge = FIRST_EDGE + host.now / SEC / CHUNK_S;
        let mut chunks = [Vec::new(), Vec::new()];
        for event in &host.events {
            if let Event::Sample { track, sample, .. } = event {
                let dts = sample.timing.and_then(|t| t.dts()).expect("a time");
                let dts = u64::try_from(dts).expect("positive");
                if dts % CHUNK_TICKS == 0 {
                    chunks[track.value() as usize - 1].push(dts / CHUNK_TICKS);
                }
            }
        }
        for stream in [VIDEO, AUDIO] {
            let played = &chunks[stream];
            assert!(
                played.windows(2).all(|w| w[1] > w[0]),
                "{label}: {played:?}"
            );
            assert!(
                edge - played.last().expect("plays") <= 2,
                "{label}: {played:?}"
            );
        }
        assert_eq!(chunks[VIDEO], chunks[AUDIO], "{label}");
        let cuts = host.events.iter().enumerate();
        let cuts: Vec<usize> = cuts
            .filter(|(_, e)| matches!(e, Event::Discontinuity))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(cuts.len(), 1, "{label}");
        assert!(cuts[0] >= before, "{label}");
        let first = host.seen.iter().find(|s| {
            let asked = smooth_live::requested(&s.url);
            s.at_us >= end * SEC && asked.is_some_and(|(stream, _)| stream == VIDEO)
        });
        let wait = first.expect("asks again").at_us / SEC - end;
        println!("{label}: asks again {wait} s after its end");
        assert!(wait <= 15, "{label}: asks again after {wait} s");
    }
}
