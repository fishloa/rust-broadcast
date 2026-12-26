//! An undated playlist that goes back, and a delta that cannot be applied, through a whole
//! session with a host's timing (issue #5222).

use crate::support;

use std::collections::BTreeSet;

use broadcast_client::{Action, Config, ConnId, Event, Session, TransportError};
use broadcast_core::stage::Instant;
use support::hls_host::{SEC, TS_PLAYLIST_URL, hls_config, ts_segment};
use url::Url;

const SEG_S: u64 = 2;
const WINDOW: u64 = 6;
/// Media of a restarted encoder, apart from what came before.
const RESTARTED: u64 = 1_000_000;

enum Answer {
    Body(String),
    /// Held back until this time, then asked for again.
    Later(u64),
    Failed,
}

#[derive(Debug, Default)]
struct Run {
    playlists: Vec<u64>,
    /// When each segment or part was asked for, and the number it was asked by.
    media: Vec<(u64, u64)>,
    discontinuities: usize,
    fatal: bool,
}

impl Run {
    fn stall_s(&self) -> u64 {
        let gaps = self.media.windows(2).map(|w| w[1].0 - w[0].0);
        gaps.max().unwrap_or(0).div_ceil(SEC)
    }

    fn repeated(&self, media_of: impl Fn(u64, u64) -> u64) -> usize {
        let played = self.media.iter().map(|(at, n)| media_of(*at, *n));
        self.media.len() - played.collect::<BTreeSet<_>>().len()
    }
}

/// The number in `s123.ts` or `s123.0.ts`.
fn number_of(url: &Url) -> u64 {
    let name = url.path().rsplit('/').next().expect("a name");
    let digits: String = name.chars().filter(char::is_ascii_digit).collect();
    let part = name.matches('.').count() - 1;
    digits[..digits.len() - part].parse().expect("a number")
}

fn play(config: Config, secs: u64, playlist: &mut dyn FnMut(u64, &Url) -> Answer) -> Run {
    play_over(0, config, secs, playlist)
}

/// [`play`] where every answer takes `latency` microseconds.
fn play_over(
    latency: u64,
    config: Config,
    secs: u64,
    playlist: &mut dyn FnMut(u64, &Url) -> Answer,
) -> Run {
    let ts = |us| Instant::from_micros(us);
    let start = Url::parse(TS_PLAYLIST_URL).expect("a URL");
    let mut session = Session::open(start, config, ts(0)).expect("a session");
    let segment = ts_segment(1);
    let mut run = Run::default();
    let mut wakes = BTreeSet::new();
    let mut waiting: Vec<(u64, ConnId, Url)> = Vec::new();
    let mut now = 0;
    while now < secs * SEC {
        while let Some(action) = session.poll(ts(now)) {
            match action {
                Action::HttpRequest { conn, url, .. } => {
                    if url.path().ends_with(".ts") {
                        run.media.push((now, number_of(&url)));
                    } else {
                        run.playlists.push(now);
                    }
                    waiting.push((now + latency, conn, url));
                }
                Action::Close { conn } => waiting.retain(|w| w.1 != conn),
                Action::WakeAt(at) => {
                    wakes.insert(at.as_nanos().div_ceil(1_000));
                }
                _ => {}
            }
        }
        while let Some(event) = session.next_event() {
            run.discontinuities += usize::from(matches!(event, Event::Discontinuity));
            run.fatal |= matches!(event, Event::Error { fatal: true, .. });
        }
        if let Some(at) = waiting.iter().position(|w| w.0 <= now) {
            let (_, conn, url) = waiting.remove(at);
            let ok = http::StatusCode::OK;
            let headers = http::HeaderMap::new();
            let body = if url.path().ends_with(".ts") {
                segment.clone()
            } else {
                match playlist(now, &url) {
                    Answer::Body(text) => text.into_bytes(),
                    Answer::Later(at) => {
                        waiting.push((at, conn, url));
                        continue;
                    }
                    Answer::Failed => {
                        let error = TransportError::other("reset".to_string());
                        session.on_closed(conn, Some(error), ts(now));
                        continue;
                    }
                }
            };
            session.on_response(conn, ok, &headers, ts(now));
            session.on_data(conn, &body, ts(now));
            session.on_closed(conn, None, ts(now));
            continue;
        }
        wakes.retain(|at| *at > now);
        let next = wakes.iter().copied().chain(waiting.iter().map(|w| w.0));
        match next.min() {
            Some(at) => now = at,
            None => break,
        }
    }
    run
}

fn plain(newest: u64) -> String {
    let first = newest.saturating_sub(WINDOW - 1);
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:{first}\n"
    );
    for n in first..=newest {
        text.push_str(&format!("#EXTINF:2.0,\ns{n}.ts\n"));
    }
    text
}

fn without_memory() -> Config {
    let mut config = hls_config();
    config.hls_bounds.max_remembered_segments = 0;
    config
}

#[test]
fn a_session_between_edges_of_different_age_repeats_little() {
    for (lag, most) in [(7, 3), (12, 8), (30, 23)] {
        let run = |config| {
            let mut answers = 0u64;
            play(config, 240, &mut |now, _| {
                answers += 1;
                let old = if answers.is_multiple_of(2) { lag } else { 0 };
                Answer::Body(plain(50 + now / SEC / SEG_S - old))
            })
        };
        let (before, after) = (run(without_memory()), run(hls_config()));
        let repeated = |r: &Run| r.repeated(|_, n| n);
        println!(
            "lag {lag}: repeated {} before, {} now; stall {} s before, {} s now",
            repeated(&before),
            repeated(&after),
            before.stall_s(),
            after.stall_s()
        );
        println!(
            "before {:?}\nafter {:?}",
            &before.media[..60.min(before.media.len())],
            &after.media[..60.min(after.media.len())]
        );
        println!(
            "before {:?}\nafter {:?}",
            &before.playlists[..30],
            &after.playlists[..30]
        );
        println!(
            "{} {} fatal {}",
            before.media.len(),
            after.media.len(),
            before.fatal
        );
        assert!(repeated(&before) > 300, "the old rule repeats");
        for r in [&before, &after] {
            let last = r.media.last().expect("media").0;
            assert!(last >= 236 * SEC, "the last segment asked for at {last} us");
        }
        assert!(repeated(&after) <= most, "{}", repeated(&after));
        assert!(after.stall_s() <= 4, "{} s", after.stall_s());
        assert!(!after.fatal);
    }
}

/// The encoder starts again from 0 with the same names, seen at once or after an outage of the
/// origin that lets its list grow to a whole window in the middle of the numbers remembered.
#[test]
fn a_session_joins_a_restart_as_fast_as_before() {
    for outage in [0, 5, 20, 40] {
        let run = |config| {
            play(config, 240, &mut |now, _| {
                let t = now / SEC;
                if t < 100 {
                    Answer::Body(plain(t / SEG_S))
                } else if t < 100 + outage {
                    Answer::Failed
                } else {
                    Answer::Body(plain((t - 100) / SEG_S))
                }
            })
        };
        let (before, after) = (run(without_memory()), run(hls_config()));
        println!(
            "outage {outage} s: stall {} s before, {} s now",
            before.stall_s(),
            after.stall_s()
        );
        assert_eq!(after.media, before.media, "outage {outage} s");
        assert_eq!(after.discontinuities, before.discontinuities);
        let media_of = |at, n| if at < 100 * SEC { n } else { RESTARTED + n };
        assert_eq!(after.repeated(media_of), 0);
    }
}

/// Segments of the old timeline are on their way when the new one comes: they are dropped and
/// their places in the request window are free for the new ones, whatever their numbers.
#[test]
fn a_restart_with_fetches_on_their_way_plays_on() {
    for (latency_ms, restart) in [(1_500, 0), (1_500, 44), (2_500, 0), (2_500, 47)] {
        let run = play_over(latency_ms * 1_000, hls_config(), 200, &mut |now, _| {
            let t = now / SEC;
            Answer::Body(if t < 100 {
                plain(t / SEG_S)
            } else {
                plain(restart + (t - 100) / SEG_S).replace(",\ns", ",\nn")
            })
        });
        let last = run.media.last().expect("media").0 / SEC;
        println!(
            "latency {latency_ms} ms, restart at {restart}: stall {} s, last at {last} s",
            run.stall_s()
        );
        assert!(last >= 190);
        assert!(run.stall_s() <= 8, "{} s", run.stall_s());
    }
}

/// A Low-Latency list at `now`: segments of 2 s with parts of 1 s, a window of 20.
fn low_latency(now: u64, skip: bool) -> String {
    const LISTED: u64 = 20;
    const KEPT: u64 = 6;
    let open = 100 + now / SEC / SEG_S;
    let first = open - LISTED;
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n\
         #EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=12.0,PART-HOLD-BACK=3.0\n\
         #EXT-X-PART-INF:PART-TARGET=1.0\n#EXT-X-MEDIA-SEQUENCE:{first}\n"
    );
    let mut from = first;
    if skip {
        from = open - KEPT;
        let skipped = from - first;
        text.push_str(&format!("#EXT-X-SKIP:SKIPPED-SEGMENTS={skipped}\n"));
    }
    for n in from..open {
        text.push_str(&format!("#EXTINF:2.0,\ns{n}.ts\n"));
    }
    for part in 0..now / SEC % SEG_S {
        text.push_str(&format!(
            "#EXT-X-PART:DURATION=1.0,URI=\"s{open}.{part}.ts\"\n"
        ));
    }
    text
}

fn query(url: &Url, name: &str) -> Option<String> {
    let mut pairs = url.query_pairs();
    pairs.find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
}

/// When the origin has what a blocking reload names.
fn ready_at(url: &Url) -> Option<u64> {
    let msn: u64 = query(url, "_HLS_msn")?.parse().ok()?;
    let part = query(url, "_HLS_part").map_or(1, |p| p.parse().expect("a part"));
    Some((msn.saturating_sub(100) * SEG_S + part + 1) * SEC)
}

#[test]
fn a_delta_that_no_longer_fits_after_an_outage_costs_no_backoff() {
    for outage in [10, 20, 40, 60] {
        let mut deltas_after = 0;
        let run = play(hls_config(), 300, &mut |now, url| {
            let skip = query(url, "_HLS_skip").is_some();
            if (100 * SEC..(100 + outage) * SEC).contains(&now) {
                return Answer::Failed;
            }
            match ready_at(url) {
                Some(at) if at > now => Answer::Later(at),
                _ => {
                    deltas_after += u64::from(skip && now >= 100 * SEC);
                    Answer::Body(low_latency(now, skip))
                }
            }
        });
        let back = (100 + outage) * SEC;
        let first = run.playlists.iter().find(|at| **at >= back);
        let media = run.media.iter().find(|m| m.0 >= back).expect("media again");
        let first = *first.expect("a reload");
        println!(
            "outage {outage} s: stall {} s, media {} ms after the first reload",
            run.stall_s(),
            (media.0 - first) / 1_000
        );
        assert!(deltas_after > 0, "the reload after the outage is a delta");
        assert_eq!(
            media.0, first,
            "no wait between the delta and the full list"
        );
        assert!(!run.fatal);
    }
}

/// An origin that answers every request with a delta that cannot be applied is asked no more
/// often than one that fails, and is given up on at the caller's limit.
#[test]
fn an_origin_that_sends_only_deltas_is_not_asked_in_a_loop() {
    const LIMIT: u32 = 4;
    let mut config = hls_config();
    config.hls_bounds.max_playlist_failures =
        broadcast_net::backoff::RetryLimit::AtMost(core::num::NonZeroU32::new(LIMIT).unwrap());
    let mut deltas = 0;
    let run = play(config, 600, &mut |now, _| {
        deltas += u32::from(now > 0);
        let list = low_latency(now, now > 0);
        Answer::Body(list.replace("SEGMENTS=14", "SEGMENTS=400"))
    });
    println!("asked at {:?}", run.playlists);
    assert!(run.fatal);
    assert_eq!(deltas, 1 + LIMIT, "one free, the others are failures");
}
