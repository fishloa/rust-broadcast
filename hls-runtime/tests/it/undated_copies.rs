//! Media Playlists without dates that go back (issue #5222): an older copy of the
//! list is waited out, an origin that restarted is joined as fast as without the memory.

use broadcast_core::stage::Instant;
use broadcast_hls::MediaSequence;
use broadcast_net::failures::Failure;
use hls_runtime::client::{
    Action, FailedFetch, HlsClient, HlsClientConfig, Output, PlaylistRequest, ResourceId,
};
use std::collections::BTreeSet;
use url::Url;

/// An empty `moof` and an empty `mdat` (ISO/IEC 14496-12:2026 §8.8.4, §8.1.1).
const EMPTY_FRAGMENT: &[u8] = b"\0\0\0\x08moof\0\0\0\x08mdat";
const WINDOW: u64 = 6;
const SEG_S: u64 = 2;
const REMEMBERED: usize = 256;
/// Media of a restarted encoder, apart from what came before.
const RESTARTED: u64 = 1_000_000;

#[derive(Clone)]
struct Listed {
    number: u64,
    uri: String,
    tag: String,
    media: u64,
}

type View = Vec<Listed>;

fn list(numbers: impl Iterator<Item = u64>, prefix: &str, media: u64) -> View {
    numbers
        .map(|number| Listed {
            number,
            uri: format!("{prefix}{number}.ts"),
            tag: String::new(),
            media: media + number,
        })
        .collect()
}

/// The window ending at `newest` of a timeline that began at number `from`.
fn window(from: u64, newest: u64, prefix: &str, media: u64) -> View {
    list(
        newest.saturating_sub(WINDOW - 1).max(from)..=newest,
        prefix,
        media,
    )
}

fn text(view: &View) -> String {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:4\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:{}\n",
        view[0].number
    );
    for s in view {
        text.push_str(&format!("#EXTINF:2.0,\n{}{}\n", s.tag, s.uri));
    }
    text
}

fn client(remembered: usize) -> HlsClient {
    let mut client = HlsClient::new(
        HlsClientConfig::new(
            Url::parse("http://h/media.m3u8").expect("URL"),
            test_harness::collect::ts_limits(),
            crate::client_bounds::limits(),
            crate::client_bounds::bounds().with_max_remembered_segments(remembered),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    );
    while client.poll().is_some() {}
    client
}

#[derive(Debug, Default)]
struct Tally {
    played: Vec<(u64, u64)>,
    discontinuities: usize,
}

impl Tally {
    fn repeated(&self) -> usize {
        let distinct: BTreeSet<u64> = self.played.iter().map(|p| p.1).collect();
        self.played.len() - distinct.len()
    }

    fn stall(&self) -> u64 {
        let gaps = self.played.windows(2).map(|w| w[1].0 - w[0].0);
        gaps.max().unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Clock {
    Given,
    None,
}

/// Reload every `every` seconds for `secs`; `None` is a reload that fails.
fn run(
    secs: u64,
    every: u64,
    remembered: usize,
    clock: Clock,
    view: &dyn Fn(u64) -> Option<View>,
) -> Tally {
    let mut client = client(remembered);
    let mut tally = Tally::default();
    for t in (0..secs).step_by(every as usize) {
        let Some(v) = view(t) else {
            client
                .on_failure(FailedFetch::Playlist, Failure::Transport)
                .expect("a verdict");
            continue;
        };
        let body = text(&v);
        match clock {
            Clock::Given => client.on_playlist_at(body.as_bytes(), Instant::from_millis(t * 1_000)),
            Clock::None => client.on_playlist(body.as_bytes()),
        }
        .expect("a playlist");
        for msn in asked(&mut client) {
            if let Some(s) = v.iter().find(|s| MediaSequence::new(s.number) == msn) {
                tally.played.push((t, s.media));
            }
            client
                .on_resource(ResourceId::Segment { msn }, EMPTY_FRAGMENT)
                .expect("a segment");
        }
        while let Some(output) = client.next_output() {
            tally.discontinuities += usize::from(matches!(output, Output::Discontinuity));
        }
    }
    tally
}

fn asked(client: &mut HlsClient) -> Vec<MediaSequence> {
    std::iter::from_fn(|| client.poll())
        .filter_map(|action| match action {
            Action::FetchResource {
                id: ResourceId::Segment { msn },
                ..
            } => Some(msn),
            _ => None,
        })
        .collect()
}

/// [`run`] with and without a clock, printed beside what the client does without the memory.
fn both(name: &str, secs: u64, every: u64, view: &dyn Fn(u64) -> Option<View>) -> [Tally; 3] {
    let without = run(secs, every, 0, Clock::Given, view);
    let tallies = [Clock::Given, Clock::None].map(|c| run(secs, every, REMEMBERED, c, view));
    for (label, t) in [
        ("no memory", &without),
        ("clock", &tallies[0]),
        ("no clock", &tallies[1]),
    ] {
        println!(
            "{name:46} {label:9} asked={:4} repeated={:4} disc={:3} stall={:3}s",
            t.played.len(),
            t.repeated(),
            t.discontinuities,
            t.stall()
        );
    }
    let [given, none] = tallies;
    [given, none, without]
}

fn live(t: u64) -> u64 {
    50 + t / SEG_S
}

fn paused(t: u64, from: u64, len: u64) -> u64 {
    live(if t < from {
        t
    } else {
        from.max(t.saturating_sub(len))
    })
}

#[test]
fn edges_of_different_age_repeat_little() {
    for (lag, most, most_without) in [
        (1, 0, 0),
        (5, 0, 0),
        (6, 0, 0),
        (7, 3, 3),
        (12, 3, 18),
        (30, 15, 63),
    ] {
        let view = |t: u64| {
            let behind = if t % 4 == 2 { lag } else { 0 };
            Some(window(0, live(t) - behind, "s", 0))
        };
        let [given, none, _] = both(&format!("alternating edges, lag {lag}"), 240, 2, &view);
        for (t, most) in [(given, most), (none, most_without)] {
            assert!(t.repeated() <= most, "lag {lag}: {}", t.repeated());
            assert!(t.stall() <= 4, "lag {lag}: {} s", t.stall());
        }
    }
}

#[test]
fn a_paused_encoder_behind_edges_of_different_age_repeats_nothing() {
    for len in [60, 200] {
        for alternating in [true, false] {
            let view = |t: u64| {
                let old = if alternating {
                    t % 4 == 2
                } else {
                    (100..100 + len).contains(&t)
                };
                let behind = if old { 6 } else { 0 };
                Some(window(0, paused(t, 100, len) - behind, "s", 0))
            };
            let name = format!("encoder pause {len} s, alternating {alternating}");
            let [given, none, _] = both(&name, 400, 2, &view);
            for t in [given, none] {
                assert_eq!(t.repeated(), 0, "{name}");
                assert_eq!(t.discontinuities, 0, "{name}");
                assert!(t.stall() <= len + 4, "{name}: {} s", t.stall());
            }
        }
    }
}

#[test]
fn an_edge_far_behind_for_good_is_waited_for() {
    for (behind, until, stall) in [(6, 120, 14), (6, 240, 14), (12, 120, 26), (30, 240, 62)] {
        let view = |t: u64| {
            let old = (100..until).contains(&t);
            Some(window(0, live(t) - if old { behind } else { 0 }, "s", 0))
        };
        let name = format!("{behind} behind from 100 s to {until} s");
        let [given, none, _] = both(&name, 240, 2, &view);
        for t in [given, none] {
            assert_eq!(t.repeated(), 0, "{name}");
            assert!(t.stall() <= stall, "{name}: {} s", t.stall());
        }
    }
}

/// Every restart is joined once, as fast as by a client that remembers nothing.
fn assert_joined(name: &str, secs: u64, every: u64, view: &dyn Fn(u64) -> Option<View>) {
    let [given, none, without] = both(name, secs, every, view);
    for t in [given, none] {
        assert!(
            t.stall() <= without.stall(),
            "{name}: {} s, {} s without the memory",
            t.stall(),
            without.stall()
        );
        assert_eq!(t.discontinuities, without.discontinuities, "{name}");
        assert_eq!(t.repeated(), 0, "{name}");
        assert_eq!(t.played.len(), without.played.len(), "{name}");
    }
}

#[test]
fn a_restarted_encoder_is_joined_at_once() {
    let restart = |t: u64, at: u64, from: u64, names: &str| {
        Some(if t < at {
            window(from, from + t / SEG_S, "s", 0)
        } else {
            window(from, from + (t - at) / SEG_S, names, RESTARTED)
        })
    };
    for from in [0, 1, 1_000] {
        for at in [30, 60, 110, 130, 300, 600] {
            let name = format!("restart from {from} after {at} s, same names");
            assert_joined(&name, at + 240, 2, &|t| restart(t, at, from, "s"));
        }
    }
    for at in [60, 110, 300] {
        let name = format!("restart after {at} s, joined 30 s in");
        assert_joined(&name, at + 240, 2, &|t| restart(t + 30, at, 0, "s"));
    }
    assert_joined("restart after 60 s, new names", 300, 2, &|t| {
        restart(t, 60, 0, "n")
    });
    assert_joined("two restarts", 400, 2, &|t| {
        if t < 200 {
            restart(t, 100, 0, "s")
        } else {
            let mut second = restart(t - 100, 100, 0, "s")?;
            second.iter_mut().for_each(|s| s.media += RESTARTED);
            Some(second)
        }
    });
}

/// A restarted packager that publishes a whole window at once.
#[test]
fn a_restart_with_a_whole_window_at_once_is_joined_at_once() {
    assert_joined("restart from 0, whole window", 300, 2, &|t| {
        Some(if t < 60 {
            window(0, 5 + t / SEG_S, "s", 0)
        } else {
            window(0, 5 + (t - 60) / SEG_S, "s", RESTARTED)
        })
    });
}

/// A restart among the numbers still remembered, with the same names.
#[test]
fn a_restart_that_goes_back_a_little_is_joined_at_once() {
    for back in [8, 20, 40] {
        let name = format!("restart {back} segments back");
        assert_joined(&name, 300, 2, &|t| {
            let begins = live(100) - back;
            Some(if t < 100 {
                window(0, live(t), "s", 0)
            } else {
                window(begins, begins + (t - 100) / SEG_S, "s", RESTARTED)
            })
        });
    }
}

/// The restart happens while nothing is heard of the origin, and what is first heard of it
/// is a whole window in the middle of the numbers remembered.
#[test]
fn a_restart_during_an_outage_is_joined_at_once() {
    for outage in [14, 20, 40, 60] {
        assert_joined(
            &format!("restart in an outage of {outage} s"),
            300,
            2,
            &|t| {
                if t < 100 {
                    Some(window(0, t / SEG_S, "s", 0))
                } else if t < 100 + outage {
                    None
                } else {
                    Some(window(0, (t - 100) / SEG_S, "s", RESTARTED))
                }
            },
        );
    }
}

#[test]
fn a_host_that_polls_rarely_joins_a_restart_as_fast() {
    for every in [6, 10, 12, 14, 30, 60] {
        for at in [60, 100, 130, 300] {
            assert_joined(&format!("reload every {every} s, {at}"), 900, every, &|t| {
                Some(if t < at {
                    window(0, t / SEG_S, "s", 0)
                } else {
                    window(0, (t - at) / SEG_S, "s", RESTARTED)
                })
            });
        }
    }
}

/// Once a host that was suspended goes on, the clock tells what no failed reload did.
#[test]
fn a_restart_while_the_host_was_suspended_is_joined_at_once() {
    let view = |t: u64| {
        let t = if t < 100 { t } else { t + 40 };
        Some(if t < 100 {
            window(0, t / SEG_S, "s", 0)
        } else {
            window(0, (t - 100) / SEG_S, "s", RESTARTED)
        })
    };
    let mut client = client(REMEMBERED);
    let mut first = None;
    for t in (0..200).step_by(2) {
        let wall = if t < 100 { t } else { t + 40 };
        let body = text(&view(t).expect("a view"));
        client
            .on_playlist_at(body.as_bytes(), Instant::from_millis(wall * 1_000))
            .expect("a playlist");
        let new = !asked(&mut client).is_empty();
        while client.next_output().is_some() {}
        if t >= 100 && new {
            first.get_or_insert(t);
        }
    }
    assert_eq!(first, Some(100));
}

fn alternating(name: &str, dress: &dyn Fn(u64, &mut Listed)) {
    for lag in [7, 12] {
        let view = |t: u64| {
            let mut v = window(0, live(t) - if t % 4 == 2 { lag } else { 0 }, "s", 0);
            v.iter_mut().for_each(|s| dress(t, s));
            Some(v)
        };
        let [given, none, _] = both(&format!("{name}, lag {lag}"), 240, 2, &view);
        for t in [given, none] {
            assert!(t.repeated() <= 18, "{name}: {}", t.repeated());
            assert!(t.stall() <= 4, "{name}: {} s", t.stall());
        }
    }
}

#[test]
fn an_old_list_is_known_whatever_its_uris_look_like() {
    alternating("a token of its own in each request", &|t, s| {
        s.uri = format!("{}?token={t}", s.uri);
    });
    alternating("names in a ring of ten", &|_, s| {
        s.uri = format!("seg{}.ts", s.number % 10);
    });
    alternating("byte ranges of one file", &|_, s| {
        s.uri = "all.ts".into();
        s.tag = format!("#EXT-X-BYTERANGE:1000@{}\n", s.number * 1_000);
    });
}

/// Names that never match leave the client as it was.
#[test]
fn a_token_in_the_path_is_no_worse_than_before() {
    let view = |t: u64| {
        let mut v = window(0, live(t) - if t % 4 == 2 { 12 } else { 0 }, "s", 0);
        v.iter_mut().for_each(|s| s.uri = format!("{t}/{}", s.uri));
        Some(v)
    };
    let [given, none, without] = both("a token in the path", 240, 2, &view);
    for t in [given, none] {
        assert_eq!(t.played, without.played);
    }
}

#[test]
fn a_ring_of_names_does_not_hide_a_restart() {
    assert_joined("ring of ten, restart from 0", 300, 2, &|t| {
        let mut v = if t < 100 {
            window(0, t / SEG_S, "s", 0)
        } else {
            window(0, (t - 100) / SEG_S, "s", RESTARTED)
        };
        for s in &mut v {
            s.uri = format!("seg{}.ts", s.number % 10);
        }
        Some(v)
    });
}

/// A list that keeps every segment never leaves the window: the memory changes nothing.
#[test]
fn an_event_playlist_plays_as_before() {
    for restart_at in [None, Some(100)] {
        let view = |t: u64| {
            Some(match restart_at {
                Some(at) if t >= at => list(0..=(t - at) / SEG_S, "n", RESTARTED),
                _ => list(0..=(t / SEG_S).saturating_sub(t % 4), "s", 0),
            })
        };
        let [given, none, without] = both(&format!("EVENT, {restart_at:?}"), 240, 2, &view);
        for t in [given, none] {
            assert_eq!(t.played, without.played);
            assert_eq!(t.discontinuities, without.discontinuities);
        }
    }
}

/// An old list that never catches up is joined once the caller's bound is over.
#[test]
fn an_old_list_for_ever_is_joined_within_the_bound() {
    let bound = crate::client_bounds::bounds().max_copy_lag.as_secs();
    let view = |t: u64| Some(window(0, if t < 100 { live(t) } else { 80 }, "s", 0));
    for clock in [Clock::Given, Clock::None] {
        let t = run(300, 1, REMEMBERED, clock, &view);
        assert_eq!(t.discontinuities, 1);
        let joined = t.played.iter().find(|p| p.0 >= 100).expect("joined").0 - 100;
        println!("{clock:?}: joined after {joined} s, bound {bound} s");
        assert!((bound - 4..=bound + 4).contains(&joined), "{joined}");
    }
}

fn low_latency(first: u64, skipped: u64) -> String {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:{first}\n\
         #EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=12.0,PART-HOLD-BACK=3.0\n\
         #EXT-X-PART-INF:PART-TARGET=1.0\n"
    );
    if skipped > 0 {
        text.push_str(&format!("#EXT-X-SKIP:SKIPPED-SEGMENTS={skipped}\n"));
    }
    for n in first + skipped..first + 10 {
        text.push_str(&format!("#EXTINF:2.0,\ns{n}.m4s\n"));
    }
    let open = first + 10;
    text.push_str(&format!("#EXT-X-PART:DURATION=1.0,URI=\"s{open}.0.m4s\"\n"));
    text.push_str(&format!(
        "#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"s{open}.1.m4s\"\n"
    ));
    text
}

/// What one Low-Latency answer makes the client ask for: media, and the next playlist.
fn answered(client: &mut HlsClient, body: &str) -> (Vec<u64>, Option<PlaylistRequest>) {
    let _ = client.on_playlist(body.as_bytes());
    let mut media = Vec::new();
    let mut next = None;
    while let Some(action) = client.poll() {
        match action {
            Action::FetchResource { id, .. } => {
                if let ResourceId::Segment { msn } | ResourceId::Part { msn, .. } = id {
                    media.push(msn.value());
                }
                client.on_resource(id, EMPTY_FRAGMENT).expect("a resource");
            }
            Action::FetchPlaylist(request) => next = Some(request),
            _ => {}
        }
    }
    while client.next_output().is_some() {}
    (media, next)
}

#[test]
fn an_old_low_latency_list_with_parts_is_neither_played_nor_merged() {
    let mut client = client(REMEMBERED);
    for first in 100..130 {
        answered(&mut client, &low_latency(first, 0));
    }
    let (media, next) = answered(&mut client, &low_latency(110, 0));
    assert!(media.is_empty(), "an old full list");
    assert!(!next.expect("a reload").skip);
    let (media, next) = answered(&mut client, &low_latency(111, 4));
    assert!(media.is_empty(), "an old delta");
    assert!(!next.expect("a full reload").skip);
    let (media, _) = answered(&mut client, &low_latency(111, 0));
    assert!(media.is_empty(), "the old list in full");
    let (media, _) = answered(&mut client, &low_latency(130, 6));
    assert!(!media.is_empty());
    assert!(media.iter().all(|msn| *msn >= 139), "{media:?}");
}

/// Another variant names other media with the same numbers, often by the same names.
#[test]
fn a_variant_switch_forgets_the_segments_of_the_other() {
    let mut client = client(REMEMBERED);
    client
        .on_playlist(
            b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\na/m.m3u8\n\
              #EXT-X-STREAM-INF:BANDWIDTH=2\nb/m.m3u8\n",
        )
        .expect("a master");
    while client.poll().is_some() {}
    let view = |newest| text(&window(0, newest, "s", 0));
    for newest in 50..80 {
        answered(&mut client, &view(newest));
    }
    client.select_variant(0).expect("a variant");
    while client.poll().is_some() {}
    assert!(!answered(&mut client, &view(80)).0.is_empty());
    let (media, _) = answered(&mut client, &view(70));
    assert!(!media.is_empty(), "a list this variant never had");
}
