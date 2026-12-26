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

/// The committed manifest live, its video and audio each listing `window` chunks that end before
/// chunk `video_edge` and `audio_edge`.
fn av_manifest_listing(video_edge: u64, audio_edge: u64, window: u64) -> Vec<u8> {
    let list = |edge: u64| {
        let start = edge.saturating_sub(window);
        let mut out = format!("<c t=\"{}\" d=\"{CHUNK}\"/>", start * CHUNK);
        for _ in start + 1..edge {
            out.push_str(&format!("<c d=\"{CHUNK}\"/>"));
        }
        out
    };
    let text = String::from_utf8(fixture("av/Manifest"))
        .expect("utf8")
        .replace("Duration=\"30415941\"", "Duration=\"0\" IsLive=\"TRUE\"");
    let mut out = String::new();
    for part in text.split_inclusive("</StreamIndex>") {
        let edge = if part.contains("Type=\"video\"") {
            video_edge
        } else {
            audio_edge
        };
        match part.find("<c n") {
            Some(chunks) => {
                out.push_str(&format!("{}{}</StreamIndex>", &part[..chunks], list(edge)));
            }
            None => out.push_str(part),
        }
    }
    out.into_bytes()
}

fn av_manifest(edge: u64) -> Vec<u8> {
    av_manifest_listing(edge, edge, WINDOW)
}

/// A host whose manifest answers list `window` chunks up to each of `edges` in turn, with every
/// chunk of both streams in `chunks` on offer.
fn av_host_listing(edges: &[u64], chunks: std::ops::Range<u64>, window: u64) -> Host {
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
    let bodies = edges
        .iter()
        .map(|e| Reply::Body(av_manifest_listing(*e, *e, window)))
        .collect();
    host.route("Manifest", bodies);
    host
}

fn av_host(edges: &[u64], chunks: std::ops::Range<u64>) -> Host {
    av_host_listing(edges, chunks, WINDOW)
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

/// Each manifest answer twice, as a client that refreshes at half a chunk sees them.
fn twice(edges: impl IntoIterator<Item = u64>) -> Vec<u64> {
    edges.into_iter().flat_map(|edge| [edge, edge]).collect()
}

fn assert_played_through(edges: &[u64], window: u64, label: &str) {
    let mut host = av_host_listing(edges, 0..260, window);
    run(&mut host, edges.len());
    for stream in [VIDEO, AUDIO] {
        let chunks = asked(&host, stream);
        assert!(contiguous(&chunks), "{label}: {stream} {chunks:?}");
        assert_eq!(chunks.last(), edges.iter().max().map(|e| e - 1).as_ref());
    }
    assert_eq!(discontinuities(&host), 0, "{label}");
}

/// Playback never goes back and reaches the newest edge. A copy behind by more than the window
/// loses what left the window meanwhile, which no client could ask for.
fn assert_never_back(edges: &[u64], window: u64, label: &str) {
    let mut host = av_host_listing(edges, 0..260, window);
    run(&mut host, edges.len());
    for stream in [VIDEO, AUDIO] {
        let chunks = asked(&host, stream);
        let forward = chunks.windows(2).all(|w| w[1] > w[0]);
        assert!(forward, "{label}: {stream} {chunks:?}");
        assert_eq!(chunks.last(), edges.iter().max().map(|e| e - 1).as_ref());
    }
}

#[test]
fn an_older_copy_of_any_age_is_waited_out() {
    for lag in 1..=30 {
        for window in [3, 30] {
            let mut edges = twice(100..140);
            edges.extend(twice(140 - lag..160 - lag));
            edges.extend(twice(160..165));
            let label = format!("lag {lag} window {window}");
            if window > lag {
                assert_played_through(&edges, window, &label);
            } else {
                assert_never_back(&edges, window, &label);
            }
        }
    }
}

#[test]
fn an_older_copy_seen_right_after_the_join_is_waited_out() {
    for lag in 1..=30 {
        let mut edges = vec![100];
        edges.extend(twice(101 - lag..115 - lag));
        edges.extend(twice(115..120));
        assert_never_back(&edges, 3, &format!("lag {lag}"));
    }
}

#[test]
fn edges_of_different_ages_in_turn_are_waited_out() {
    for ages in [&[0, 4][..], &[0, 9, 25], &[0, 1, 30, 12], &[30, 0, 30, 30]] {
        let edges: Vec<u64> = (0..160)
            .map(|k| 100 + k / 2 - ages[k as usize % ages.len()])
            .chain([200])
            .collect();
        assert_never_back(&edges, 3, &format!("{ages:?}"));
    }
}

#[test]
fn a_copy_that_does_not_move_is_waited_out() {
    let mut edges: Vec<u64> = (100..104).collect();
    edges.extend([60; 30]);
    edges.extend(104..112);
    assert_played_through(&edges, 3, "frozen");
}

#[test]
fn an_encoder_pause_replays_nothing() {
    let mut edges = twice(100..110);
    edges.extend([109; 60]);
    edges.extend(twice(110..120));
    assert_played_through(&edges, 3, "pause");
}

const RESTART: u64 = 300;

#[test]
fn a_restart_rejoins_both_streams_at_the_new_edge_once() {
    let gained = u64::from(config().max_refresh_misses);
    let mut edges = twice(RESTART..RESTART + 4);
    edges.extend(twice(10..30));
    let mut host = av_host(&edges, 0..320);
    run(&mut host, 8 + 2 * gained as usize);
    assert_eq!(discontinuities(&host), 0);
    run(&mut host, edges.len());
    let mut expected: Vec<u64> = (RESTART - WINDOW..RESTART + 3).collect();
    expected.extend(10 + gained - WINDOW..29);
    for stream in [VIDEO, AUDIO] {
        assert_eq!(asked(&host, stream), expected);
    }
    assert_eq!(discontinuities(&host), 1);
}

/// Restarted times that fall on chunks already listed cannot be told from an older copy: they
/// are played once they pass what was planned, with no jump.
#[test]
fn a_restart_onto_times_already_listed_plays_on_from_the_end() {
    let mut edges = twice(100..140);
    edges.extend(twice(120..150));
    let mut host = av_host(&edges, 0..260);
    run(&mut host, edges.len());
    let chunks = asked(&host, VIDEO);
    assert!(contiguous(&chunks), "{chunks:?}");
    assert_eq!(chunks.last(), Some(&148));
}

/// Restarted times off the old grid are told at once from a copy, however near they are.
#[test]
fn a_restart_between_times_already_listed_is_rejoined() {
    let mut host = av_host(&twice(100..140), 0..260);
    let shifted = |edge: u64| {
        let text = String::from_utf8(av_manifest_listing(edge, edge, WINDOW)).expect("utf8");
        let start = (edge - WINDOW) * CHUNK;
        let moved = format!("t=\"{}\"", start + CHUNK / 4);
        Reply::Body(text.replace(&format!("t=\"{start}\""), &moved).into_bytes())
    };
    let mut replies: Vec<Reply> = twice(100..140)
        .into_iter()
        .map(|e| Reply::Body(av_manifest(e)))
        .collect();
    replies.extend((120..135).map(shifted));
    let count = replies.len();
    host.route("Manifest", replies);
    for chunk in 100..140 {
        let start = chunk * CHUNK + CHUNK / 4;
        for (stem, name) in [(VIDEO, "video=0"), (AUDIO, "audio=0")] {
            let level = stem.split("Fragments").next().expect("a level");
            let body = fixture(&format!("av/{level}Fragments({name})"));
            host.route(&format!("{stem}{start})"), vec![Reply::Body(body)]);
        }
    }
    run(&mut host, count);
    assert_eq!(discontinuities(&host), 1);
    assert_eq!(asked(&host, VIDEO).last(), Some(&133));
}

#[test]
fn audio_and_video_that_restart_out_of_step_both_rejoin() {
    for (video_late, audio_late) in [(0, 6), (6, 0), (0, 14)] {
        let edge = |k: u64, late: u64| {
            if k < 4 {
                RESTART + k
            } else if k < 4 + late {
                RESTART + 3
            } else {
                10 + k - 4
            }
        };
        let mut host = av_host(&[], 0..320);
        let replies: Vec<Reply> = (0..40)
            .flat_map(|k| [k, k])
            .map(|k| {
                let body = av_manifest_listing(edge(k, video_late), edge(k, audio_late), WINDOW);
                Reply::Body(body)
            })
            .collect();
        host.route("Manifest", replies);
        run(&mut host, 80);
        for stream in [VIDEO, AUDIO] {
            let chunks = asked(&host, stream);
            let at = chunks.iter().position(|c| *c < 100).expect("rejoined");
            assert!(contiguous(&chunks[..at]), "{chunks:?}");
            assert!(contiguous(&chunks[at..]), "{chunks:?}");
            assert_eq!(chunks.last(), Some(&44), "{stream}");
        }
        assert!((1..=2).contains(&discontinuities(&host)));
    }
}

#[test]
fn a_copy_of_the_timeline_left_does_not_pull_playback_forward() {
    let mut edges: Vec<u64> = (300..304).collect();
    edges.extend(10..20);
    edges.extend([302, 303, 20, 303, 21, 22, 23]);
    let mut host = av_host(&edges, 0..320);
    run(&mut host, edges.len());
    let chunks = asked(&host, VIDEO);
    let after = chunks.iter().position(|c| *c < 90).expect("rejoined");
    assert!(contiguous(&chunks[..after]), "{chunks:?}");
    assert!(contiguous(&chunks[after..]), "{chunks:?}");
    assert_eq!(chunks.last(), Some(&22));
    assert_eq!(discontinuities(&host), 1);
}

/// A copy older than `max_copy_lag` that keeps moving reads as a restart: it is played, and
/// when the newest list returns playback goes on after the last chunk planned before.
#[test]
fn a_copy_older_than_the_limit_is_replayed_and_left_again() {
    let mut edges: Vec<u64> = (300..304).collect();
    edges.extend(200..210);
    edges.extend(304..310);
    let mut host = av_host(&edges, 0..320);
    run(&mut host, edges.len());
    let chunks = asked(&host, VIDEO);
    let fresh: Vec<u64> = chunks.iter().copied().filter(|c| *c >= 290).collect();
    assert_eq!(fresh, (297..309).collect::<Vec<_>>());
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

/// Where the list of the `k`th answer is.
type Position = fn(u64) -> u64;

/// Lists that look like an older copy for ever: a frozen one, one that slides back, one just
/// behind what was seen. Each is joined within the caller's bound.
#[test]
fn a_list_that_always_looks_like_a_copy_is_joined_within_the_bound() {
    let bound = u64::try_from(config().max_copy_lag.as_micros()).expect("small");
    let hostile: [(&str, Position); 4] = [
        ("frozen", |_| 180),
        ("sliding back", |k| 202 - k.min(190)),
        ("one chunk behind", |_| 202),
        ("in turn", |k| 180 + k % 7),
    ];
    for (name, edge) in hostile {
        let mut edges = vec![200, 201, 202, 203];
        edges.extend((0..400).map(edge));
        let mut host = av_host(&edges, 0..260);
        run(&mut host, 5);
        let from = host.now;
        while discontinuities(&host) == 0 {
            host.now = host.next_deadline().expect("a deadline");
            while host.step() {}
            assert!(host.now - from <= bound + 5 * SECOND_MICROS, "{name}");
        }
        println!(
            "{name}: joined after {} s",
            (host.now - from) / SECOND_MICROS
        );
    }
}

/// The lists of an encoder that goes back by `back` chunks after the edge has been at 140, as
/// first chunk and edge: the times are listed ones, the list begins anew.
fn gone_back(back: u64, window: u64) -> Vec<(u64, u64)> {
    let from = 140 - back;
    let before = (130..=140).map(|edge| (edge - window, edge));
    let after = (from + 1..160).map(|edge| (from.max(edge.saturating_sub(window)), edge));
    before.chain(after).flat_map(|list| [list, list]).collect()
}

fn listing((first, edge): (u64, u64)) -> Vec<u8> {
    av_manifest_listing(edge, edge, edge - first)
}

/// Each chunk once and in order, whatever the lists do.
fn play(lists: impl IntoIterator<Item = Vec<u8>>, label: &str) -> Host {
    let replies: Vec<Reply> = lists.into_iter().map(Reply::Body).collect();
    let manifests = replies.len();
    let mut host = Host::new(config());
    for start in (100..161).map(|chunk| chunk * CHUNK) {
        for (stream, path) in [VIDEO, AUDIO].into_iter().enumerate() {
            let body = test_harness::smooth_live::fragment(stream, start);
            host.route(&format!("{path}{start})"), vec![Reply::Body(body)]);
        }
    }
    host.route("Manifest", replies);
    run(&mut host, manifests);
    for stream in [VIDEO, AUDIO] {
        let chunks = asked(&host, stream);
        assert!(contiguous(&chunks), "{label}: {stream} {chunks:?}");
        assert_eq!(chunks.last(), Some(&158), "{label}");
    }
    host
}

/// A restart that is waited out because its times are listed ones is a jump all the same: it is
/// marked before the first chunk played of it.
#[test]
fn a_restart_onto_times_already_listed_is_marked_once() {
    for window in [3, 8, 30] {
        for back in [2, 3, 4, 8, 20] {
            let label = format!("back {back} window {window}");
            let host = play(gone_back(back, window).into_iter().map(listing), &label);
            assert_eq!(discontinuities(&host), 1, "{label}");
            let at = host.outputs.iter().position(is_mark).expect("one");
            let (before, after) = host.outputs.split_at(at);
            let last = before.iter().filter_map(chunk_start).max();
            let first = after.iter().filter_map(chunk_start).min();
            assert_eq!((last, first), (Some(139), Some(140)), "{label}");
        }
    }
}

fn is_mark(output: &Output) -> bool {
    matches!(output, Output::Discontinuity)
}

/// The chunk a sample is the first of.
fn chunk_start(output: &Output) -> Option<u64> {
    let Output::Sample { sample, .. } = output else {
        return None;
    };
    let dts = u64::try_from(sample.timing?.dts()?).ok()?;
    (dts % CHUNK == 0).then_some(dts / CHUNK)
}

/// The streams of one restart need not be back at the same refresh.
#[test]
fn a_restart_whose_streams_come_back_apart_is_marked_once() {
    for late in [1, 2, 3] {
        let video = gone_back(6, 8);
        let audio: Vec<(u64, u64)> = std::iter::repeat_n(video[21], late)
            .chain(video[22..].iter().copied())
            .collect();
        let audio = [&video[..22], &audio[..]].concat();
        let merged = video.iter().zip(&audio).map(|(v, a)| {
            let [v, a] = [*v, *a].map(|list| String::from_utf8(listing(list)).expect("utf8"));
            let end = "</StreamIndex>";
            let video_end = v.find(end).expect("video") + end.len();
            let audio_from = a.find(end).expect("video") + end.len();
            format!("{}{}", &v[..video_end], &a[audio_from..]).into_bytes()
        });
        let replies: Vec<Reply> = merged.map(Reply::Body).collect();
        let manifests = replies.len();
        let mut host = av_host(&[], 0..260);
        host.route("Manifest", replies);
        run(&mut host, manifests);
        assert_eq!(discontinuities(&host), 1, "late by {late}");
    }
}

/// The list, as first chunk and edge, of a server whose newest chunk is before this edge.
type Listing = fn(u64) -> (u64, u64);

/// Copies of whole, cut and growing lists are no restart.
#[test]
fn an_old_copy_is_not_marked_as_a_restart() {
    let growing = |edge: u64| (100, edge);
    let whole = |edge: u64| (edge - 8, edge);
    let shorter_window = |edge: u64| (edge - 3, edge);
    let cut_at_the_end = |edge: u64| (edge - 8, edge - 3);
    let cases: [(&str, [Listing; 2]); 4] = [
        ("whole", [whole, whole]),
        ("growing since the start", [growing, growing]),
        ("an edge with a shorter window", [whole, shorter_window]),
        ("cut at the end", [whole, cut_at_the_end]),
    ];
    for (name, [normal, copy]) in cases {
        for lag in [0, 1, 4] {
            let before = (110..140).map(normal);
            let behind = (140 - lag..150 - lag).map(copy);
            let lists = before.chain(behind).chain((150..160).map(normal));
            let lists = lists.flat_map(|list| [list, list]).map(listing);
            let label = format!("{name}, lag {lag}");
            assert_eq!(discontinuities(&play(lists, &label)), 0, "{label}");
        }
    }
}
