//! A live Smooth manifest whose timeline goes back, and one that lists many streams.

use crate::common::{Host, Reply, fixture};
use smooth_runtime::{Output, SmoothClientConfig, SmoothTuning};

const CHUNK: u64 = 20_000_000;
const SECOND_MICROS: u64 = 1_000_000;

fn config() -> SmoothClientConfig {
    let profile = broadcast_core::Profile::Server;
    SmoothClientConfig::new(
        "http://origin.test/Manifest",
        isobmff::Limits::for_profile(profile),
        SmoothTuning::for_profile(profile),
    )
}

/// The committed manifest's video stream, live, listing three chunks from `start`.
fn live_manifest(start: u64) -> Vec<u8> {
    let text = String::from_utf8(fixture("av/Manifest")).expect("utf8");
    let audio = text.find("<StreamIndex Type=\"audio\"").expect("audio");
    let video = text[..audio].replace("Duration=\"30415941\"", "Duration=\"0\" IsLive=\"TRUE\"");
    let chunks = video.find("<c n").expect("chunks");
    format!(
        "{}<c t=\"{start}\" d=\"{CHUNK}\"/><c d=\"{CHUNK}\"/><c d=\"{CHUNK}\"/></StreamIndex></SmoothStreamingMedia>",
        &video[..chunks]
    )
    .into_bytes()
}

#[test]
fn an_encoder_restart_at_an_earlier_time_keeps_playing() {
    let mut host = Host::new(config());
    let body = fixture("av/QualityLevels(64528)/Fragments(video=0)");
    let starts: Vec<u64> = (450..455).chain(0..100).map(|k| k * CHUNK).collect();
    for chunk in (0..110).chain(450..460) {
        host.route(
            &format!("QualityLevels(64528)/Fragments(video={})", chunk * CHUNK),
            vec![Reply::Body(body.clone())],
        );
    }
    host.route(
        "Manifest",
        starts
            .iter()
            .map(|start| Reply::Body(live_manifest(*start)))
            .collect(),
    );
    host.run_for(60 * SECOND_MICROS);
    let after = host
        .requested
        .iter()
        .filter(|url| (0..110).any(|c| url.ends_with(&format!("video={})", c * CHUNK))))
        .count();
    assert!(
        after > 0,
        "no fragment of the restarted timeline was asked for"
    );
    assert!(
        host.outputs
            .iter()
            .any(|o| matches!(o, Output::Discontinuity))
    );
}

const VIDEO: &str = "QualityLevels(64528)/Fragments(video=";
const AUDIO: &str = "QualityLevels(98429)/Fragments(audio=";
const WINDOW: u64 = 3;

/// The committed manifest live, its video and audio each listing `WINDOW`
/// chunks that end before chunk `edge`.
fn av_manifest(edge: u64) -> Vec<u8> {
    let start = (edge - WINDOW) * CHUNK;
    let list = format!("<c t=\"{start}\" d=\"{CHUNK}\"/><c d=\"{CHUNK}\"/><c d=\"{CHUNK}\"/>");
    let text = String::from_utf8(fixture("av/Manifest"))
        .expect("utf8")
        .replace("Duration=\"30415941\"", "Duration=\"0\" IsLive=\"TRUE\"");
    let mut out = String::new();
    for part in text.split_inclusive("</StreamIndex>") {
        match part.find("<c n") {
            Some(chunks) => out.push_str(&format!("{}{list}</StreamIndex>", &part[..chunks])),
            None => out.push_str(part),
        }
    }
    out.into_bytes()
}

/// A host whose manifest answers list the chunks up to each of `edges` in
/// turn, with every chunk of both streams below `chunks` on offer.
fn av_host(edges: &[u64], chunks: std::ops::Range<u64>) -> Host {
    let mut host = Host::new(config());
    let video = fixture("av/QualityLevels(64528)/Fragments(video=0)");
    let audio = fixture("av/QualityLevels(98429)/Fragments(audio=0)");
    for chunk in chunks {
        let start = chunk * CHUNK;
        host.route(
            &format!("{VIDEO}{start})"),
            vec![Reply::Body(video.clone())],
        );
        host.route(
            &format!("{AUDIO}{start})"),
            vec![Reply::Body(audio.clone())],
        );
    }
    let bodies = edges.iter().map(|e| Reply::Body(av_manifest(*e))).collect();
    host.route("Manifest", bodies);
    host
}

/// The chunk numbers asked for, in order.
fn asked(host: &Host, stream: &str) -> Vec<u64> {
    host.requested
        .iter()
        .filter_map(|url| url.split(stream).nth(1)?.trim_end_matches(')').parse().ok())
        .map(|start: u64| start / CHUNK)
        .collect()
}

fn discontinuities(host: &Host) -> usize {
    host.outputs
        .iter()
        .filter(|o| matches!(o, Output::Discontinuity))
        .count()
}

fn run(host: &mut Host, manifests: usize) {
    while host.count_requests("Manifest") < manifests {
        host.now = host.next_deadline().expect("a live client has a deadline");
        while host.step() {}
    }
}

fn contiguous(chunks: &[u64]) -> bool {
    chunks.windows(2).all(|w| w[1] == w[0] + 1)
}

#[test]
fn an_older_manifest_for_a_few_refreshes_is_waited_out() {
    let stale_runs: [&[u64]; 6] = [
        &[102],
        &[60, 61],
        &[60, 60, 61, 61],
        &[101, 102],
        &[60; 30],
        &[102, 103, 102, 103, 60, 103, 60, 103],
    ];
    for stale in stale_runs {
        let mut edges = vec![100, 101, 102, 103];
        edges.extend(stale);
        edges.extend(104..112);
        let mut host = av_host(&edges, 0..120);
        run(&mut host, edges.len());
        for stream in [VIDEO, AUDIO] {
            let chunks = asked(&host, stream);
            assert!(contiguous(&chunks), "{stale:?}: {stream} {chunks:?}");
            assert_eq!(chunks.last(), Some(&110), "{stale:?}");
        }
        assert_eq!(discontinuities(&host), 0, "{stale:?}");
    }
}

#[test]
fn a_restart_rejoins_both_streams_at_the_new_edge_once() {
    let refreshes = config().max_refresh_misses as usize;
    for restart in [10_u64, 95] {
        let mut edges: Vec<u64> = (100..104).collect();
        edges.extend(restart..restart + 12);
        let mut host = av_host(&edges, 0..120);
        run(&mut host, 4 + refreshes - 1);
        assert_eq!(discontinuities(&host), 0, "restart at {restart}");
        run(&mut host, edges.len());
        let joined = restart + refreshes as u64 - 1 - WINDOW;
        let mut expected: Vec<u64> = (97..103).collect();
        expected.extend(joined..restart + 11);
        for stream in [VIDEO, AUDIO] {
            assert_eq!(asked(&host, stream), expected, "restart at {restart}");
        }
        assert_eq!(discontinuities(&host), 1, "restart at {restart}");
    }
}

#[test]
fn a_copy_of_the_timeline_left_does_not_pull_playback_forward() {
    let mut edges: Vec<u64> = (100..104).collect();
    edges.extend(10..20);
    edges.extend([102, 103, 20, 103, 21, 22, 23]);
    let mut host = av_host(&edges, 0..120);
    run(&mut host, edges.len());
    let chunks = asked(&host, VIDEO);
    let after = chunks.iter().position(|c| *c < 90).expect("rejoined");
    assert!(contiguous(&chunks[..after]), "{chunks:?}");
    assert!(contiguous(&chunks[after..]), "{chunks:?}");
    assert_eq!(chunks.last(), Some(&22));
    assert_eq!(discontinuities(&host), 1);
}

#[test]
fn a_wrong_guess_replays_the_older_copy_and_goes_on_where_it_left() {
    let mut edges: Vec<u64> = (100..104).collect();
    edges.extend(60..70);
    edges.extend(104..110);
    let mut host = av_host(&edges, 0..120);
    run(&mut host, edges.len());
    let chunks = asked(&host, VIDEO);
    let fresh: Vec<u64> = chunks.iter().copied().filter(|c| *c >= 90).collect();
    assert_eq!(fresh, (97..109).collect::<Vec<_>>());
    assert_eq!(discontinuities(&host), 2);
}

#[test]
fn a_first_manifest_far_in_the_future_is_recovered_from() {
    for first in [i64::MAX as u64, u64::MAX - 1] {
        let mut host = Host::new(config());
        let body = fixture("av/QualityLevels(64528)/Fragments(video=0)");
        for chunk in 0..110 {
            let path = format!("{VIDEO}{})", chunk * CHUNK);
            host.route(&path, vec![Reply::Body(body.clone())]);
        }
        let mut replies = vec![Reply::Body(live_manifest(first))];
        replies.extend((50..90).map(|k| Reply::Body(live_manifest(k * CHUNK))));
        host.route("Manifest", replies);
        host.run_for(60 * SECOND_MICROS);
        assert!(!host.samples().is_empty(), "first at {first}");
    }
}

#[test]
fn timelines_that_keep_restarting_never_make_a_request_storm() {
    let mut edges: Vec<u64> = Vec::new();
    for round in 0..20 {
        let base = if round % 2 == 0 { 500 } else { 10 };
        edges.extend(base..base + 8);
    }
    let mut host = av_host(&edges, 0..520);
    run(&mut host, edges.len());
    let mut per_second = std::collections::BTreeMap::new();
    for at in &host.request_times {
        *per_second.entry(at / SECOND_MICROS).or_insert(0) += 1;
    }
    let busiest = per_second.into_values().max().unwrap_or(0);
    println!("at most {busiest} requests in a second, manifest included");
    assert!(busiest <= 10, "{busiest} requests in a second");
}
