//! Media Playlists without dates that go back (issue #5222): an older copy of the list is
//! left alone while newer media comes, and an origin that restarted is joined no more than a
//! Target Duration later than by a client that remembers nothing.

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

    /// The longest time without a segment never played before.
    fn fresh_stall(&self, secs: u64) -> u64 {
        let mut seen = BTreeSet::new();
        let mut last = 0;
        let mut longest = 0;
        for (at, media) in &self.played {
            if seen.insert(*media) {
                longest = longest.max(at - last);
                last = *at;
            }
        }
        longest.max(secs - last)
    }

    fn stall(&self) -> u64 {
        let gaps = self.played.windows(2).map(|w| w[1].0 - w[0].0);
        gaps.max().unwrap_or(0)
    }
}

#[derive(Clone, Copy)]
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

/// Without a clock nothing is waited for.
fn assert_unchanged(name: &str, none: &Tally, without: &Tally) {
    assert_eq!(none.played, without.played, "{name}");
    assert_eq!(none.discontinuities, without.discontinuities, "{name}");
}

#[test]
fn edges_of_different_age_repeat_little() {
    for (lag, most) in [(1, 0), (5, 0), (6, 0), (7, 3), (12, 18), (30, 63)] {
        let view = |t: u64| {
            let behind = if t % 4 == 2 { lag } else { 0 };
            Some(window(0, live(t) - behind, "s", 0))
        };
        let name = format!("alternating edges, lag {lag}");
        let [given, none, without] = both(&name, 240, 2, &view);
        assert!(given.repeated() <= most, "{name}: {}", given.repeated());
        assert!(given.stall() <= 4, "{name}: {} s", given.stall());
        assert_unchanged(&name, &none, &without);
    }
}

/// The list that shows the end of the pause may be the older one: that is one window again.
#[test]
fn a_paused_encoder_behind_edges_of_different_age_repeats_one_window_at_most() {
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
            let [given, none, without] = both(&name, 400, 2, &view);
            assert!(given.repeated() <= WINDOW as usize + 1, "{name}");
            assert!(given.discontinuities <= 1, "{name}");
            assert!(given.stall() <= len + 4, "{name}: {} s", given.stall());
            assert_unchanged(&name, &none, &without);
        }
    }
}

/// An edge that stays behind is played once nothing newer came for two Target Durations.
#[test]
fn an_edge_far_behind_for_good_is_joined_soon() {
    for (behind, until) in [(7, 240), (12, 120), (12, 240), (30, 240)] {
        let view = |t: u64| {
            let old = (100..until).contains(&t);
            Some(window(0, live(t) - if old { behind } else { 0 }, "s", 0))
        };
        let name = format!("{behind} behind from 100 s to {until} s");
        let [given, none, without] = both(&name, 240, 2, &view);
        assert!(given.stall() <= without.stall() + SEG_S, "{name}");
        assert!(given.repeated() <= without.repeated(), "{name}");
        assert_unchanged(&name, &none, &without);
    }
}

/// Every restart is joined once, at most one Target Duration after a client that remembers
/// nothing, and no segment is played twice.
fn assert_joined(name: &str, secs: u64, every: u64, view: &dyn Fn(u64) -> Option<View>) {
    let [given, none, without] = both(name, secs, every, view);
    assert!(
        given.stall() <= without.stall() + SEG_S,
        "{name}: {} s, {} s without the memory",
        given.stall(),
        without.stall()
    );
    assert_eq!(given.discontinuities, without.discontinuities, "{name}");
    assert_eq!(given.repeated(), 0, "{name}");
    assert!(given.played.len() + 1 >= without.played.len(), "{name}");
    assert_unchanged(name, &none, &without);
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
    let view = |t: u64| {
        Some(if t < 60 {
            window(0, 5 + t / SEG_S, "s", 0)
        } else {
            window(0, 5 + (t - 60) / SEG_S, "s", RESTARTED)
        })
    };
    let [given, _, without] = both("restart from 0, whole window", 300, 2, &view);
    assert_eq!(given.played, without.played);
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
        let [given, _, _] = both(&format!("{name}, lag {lag}"), 240, 2, &view);
        assert!(given.repeated() <= 18, "{name}: {}", given.repeated());
        assert!(given.stall() <= 4, "{name}: {} s", given.stall());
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

/// An old list that stands still holds nothing new; one that moves on is played.
#[test]
fn an_old_list_is_played_only_once_it_moves() {
    let view = |t: u64| {
        let newest = match t {
            0..100 => live(t),
            100..200 => 80,
            _ => 80 + (t - 200) / SEG_S,
        };
        Some(window(0, newest, "s", 0))
    };
    let t = run(300, 1, REMEMBERED, Clock::Given, &view);
    assert_eq!(t.discontinuities, 1);
    let joined = t.played.iter().find(|p| p.0 >= 104).expect("joined").0;
    assert_eq!(joined, 202);
}

/// A cache answers with the last list of the old timeline while the new one is under way.
#[test]
fn a_restart_hidden_by_a_stale_list_is_joined_when_it_shows() {
    for at in [60, 90, 110] {
        for stale in [6, 14, 20, 40] {
            let name = format!("restart at {at} s, hidden for {stale} s");
            assert_joined(&name, 300, 2, &|t| {
                Some(if t < at + stale {
                    window(0, t.min(at) / SEG_S, "s", 0)
                } else {
                    window(0, (t - at) / SEG_S, "s", RESTARTED)
                })
            });
        }
    }
}

/// A backup with low numbers of its own, played before, is no old copy of the primary.
#[test]
fn a_backup_far_below_is_taken_at_once() {
    for stint in [4, 10, 20, 60] {
        let view = |t: u64| {
            Some(if (100..100 + stint).contains(&t) {
                window(0, 50_000 + t / SEG_S, "a", RESTARTED)
            } else {
                window(0, 50 + t / SEG_S, "b", 0)
            })
        };
        let [given, _, without] = both(&format!("primary for {stint} s"), 300, 2, &view);
        assert_eq!(given.played, without.played, "{stint}");
    }
}

/// The newer edge stands still for good: the older one goes on and is all there is.
#[test]
fn a_frozen_newer_edge_does_not_hold_the_older_one_up() {
    let view = |t: u64| {
        Some(if t % 4 == 2 {
            window(0, live(t) - 20, "s", 0)
        } else {
            window(0, live(t.min(100)), "s", 0)
        })
    };
    let t = run(400, 2, REMEMBERED, Clock::Given, &view);
    assert!(t.fresh_stall(400) <= 46, "{} s", t.fresh_stall(400));
}

/// An encoder that restarts a little back while a cache still serves its old timeline: what the
/// cache shows was seen before, so it is no reason to leave the new timeline waiting.
#[test]
fn a_restart_beside_a_slow_cache_is_joined() {
    for back in [10, 20, 30] {
        for lag in [20, 40] {
            let view = |t: u64| {
                Some(if t % 4 == 2 {
                    window(0, live(t.min(100 + 2 * lag)) - lag, "s", 0)
                } else if t < 100 {
                    window(0, live(t), "s", 0)
                } else {
                    window(0, live(t) - back, "s", RESTARTED)
                })
            };
            let given = run(300, 2, REMEMBERED, Clock::Given, &view);
            let without = run(300, 2, 0, Clock::Given, &view);
            println!(
                "restart {back} back, cache {lag} behind: {} s, {} s without the memory",
                given.fresh_stall(300),
                without.fresh_stall(300)
            );
            assert!(given.fresh_stall(300) <= without.fresh_stall(300) + 2 * SEG_S);
        }
    }
}

/// Each restart is judged for itself, also when its first list ends like the last one's.
#[test]
fn a_crash_loop_behind_a_stale_list_is_joined_each_time_at_once() {
    let view = |t: u64| {
        let (crash, since) = (t / 90, t % 90);
        Some(if crash > 0 && since < 14 {
            window(0, 44, "s", (crash - 1) * RESTARTED)
        } else {
            window(0, since / SEG_S, "s", crash * RESTARTED)
        })
    };
    let [given, _, without] = both("a crash every 90 s", 720, 2, &view);
    assert_eq!(given.played, without.played);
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
    for n in (first + skipped).min(first + 9)..first + 10 {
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
    let _ = client.on_playlist_at(body.as_bytes(), Instant::from_millis(0));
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
    let (media, next) = answered(&mut client, &low_latency(130, 6));
    assert!(next.expect("a reload").skip, "one refusal is an outage");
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

#[test]
fn an_origin_whose_deltas_never_apply_is_asked_for_full_lists_only() {
    let mut client = client(REMEMBERED);
    let mut skips = 0;
    let mut body = low_latency(100, 0);
    for first in 101..160 {
        let (_, next) = answered(&mut client, &body);
        let skip = next.expect("a reload").skip;
        skips += u32::from(skip);
        body = low_latency(first, if skip { 400 } else { 0 });
        if skip {
            body = body.replace("#EXTM3U", if first % 2 == 0 { "#EXTM3U" } else { "<html>" });
        }
    }
    assert_eq!(skips, 2);
}

/// One refused delta is what an outage costs, however often there is one.
#[test]
fn deltas_are_asked_for_again_after_every_outage() {
    let mut client = client(REMEMBERED);
    let mut first = 100;
    answered(&mut client, &low_latency(first, 0));
    for _ in 0..5 {
        let (_, next) = answered(&mut client, &low_latency(first + 50, 4));
        assert!(!next.expect("a full reload").skip);
        first += 50;
        for skipped in [0, 5, 5] {
            first += 1;
            let (_, next) = answered(&mut client, &low_latency(first, skipped));
            assert!(next.expect("a reload").skip);
        }
    }
}

/// Two restarts while a cache 76 s behind goes on showing the old timelines, seed 2505 of the
/// review of #5222: what the cache shows a second time is no new media and earns no patience.
#[test]
fn a_cache_that_shows_old_timelines_again_does_not_keep_the_new_one_waiting() {
    let origin = |t: u64| {
        let (from, since, names, media) = match t {
            0..209 => (18, t, "s", 0),
            209..318 => (15, t - 209 + 3 * SEG_S, "n", RESTARTED),
            _ => (18, t - 318, "n", 2 * RESTARTED),
        };
        let newest = from + (since / SEG_S).saturating_sub(1);
        list(newest.saturating_sub(2).max(from)..=newest, names, media)
    };
    let view = |t: u64| Some(origin(150 + t - if t % 2 == 1 { 76 } else { 0 }));
    let t = run(360, 1, REMEMBERED, Clock::Given, &view);
    println!("fresh {} s, any {} s", t.fresh_stall(360), t.stall());
    assert!(t.stall() <= 4, "{} s", t.stall());
    assert!(t.fresh_stall(360) <= 36, "{} s", t.fresh_stall(360));
}
