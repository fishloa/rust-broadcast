//! An undated playlist that goes back, and a delta that cannot be applied, through a whole
//! session with a host's timing (issue #5222).

use crate::support;

use std::collections::BTreeSet;

use broadcast_client::{Action, Config, ConnId, ErrorKind, Event, Session, TransportError};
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
    /// Segments the session reported as not decrypted.
    undecrypted: usize,
    /// When each segment or part was asked for, and the number it was asked by.
    media: Vec<(u64, u64)>,
    /// The numbers of the segments and parts that came whole.
    delivered: Vec<u64>,
    samples: usize,
    last_sample_s: u64,
    end: u64,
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
    let part = name.replace(".enc.ts", ".ts").matches('.').count() - 1;
    digits[..digits.len() - part].parse().expect("a number")
}

fn play(config: Config, secs: u64, playlist: &mut dyn FnMut(u64, &Url) -> Answer) -> Run {
    play_over([0, 0], config, secs, playlist)
}

/// [`play`] where a playlist and a segment take so many milliseconds, and a key twice as long as
/// a segment.
fn play_over(
    latency_ms: [u64; 2],
    config: Config,
    secs: u64,
    playlist: &mut dyn FnMut(u64, &Url) -> Answer,
) -> Run {
    let ts = |us| Instant::from_micros(us);
    let start = Url::parse(TS_PLAYLIST_URL).expect("a URL");
    let mut session = Session::open(start, config, ts(0)).expect("a session");
    let segment = ts_segment(1);
    let mut run = Run {
        end: secs,
        ..Run::default()
    };
    let mut wakes = BTreeSet::new();
    let mut waiting: Vec<(u64, ConnId, Url)> = Vec::new();
    let mut now = 0;
    while now < secs * SEC {
        while let Some(action) = session.poll(ts(now)) {
            match action {
                Action::HttpRequest { conn, url, .. } => {
                    if url.path().ends_with(".ts") {
                        run.media.push((now, number_of(&url)));
                    } else if url.path().ends_with(".m3u8") {
                        run.playlists.push(now);
                    }
                    let latency_ms = match url.path().rsplit('.').next() {
                        Some("m3u8") => latency_ms[0],
                        Some("key") => 2 * latency_ms[1],
                        _ => latency_ms[1],
                    };
                    waiting.push((now + latency_ms * 1_000, conn, url));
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
            if matches!(event, Event::Sample { .. }) {
                run.samples += 1;
                run.last_sample_s = now / SEC;
            }
            let undecrypted = matches!(
                event,
                Event::Error {
                    kind: ErrorKind::DecryptFailed,
                    ..
                }
            );
            run.undecrypted += usize::from(undecrypted);
            run.fatal |= matches!(event, Event::Error { fatal: true, .. });
        }
        if let Some(at) = waiting.iter().position(|w| w.0 <= now) {
            let (_, conn, url) = waiting.remove(at);
            let ok = http::StatusCode::OK;
            let headers = http::HeaderMap::new();
            let body = if url.path().ends_with(".key") {
                key_of(&url).to_vec()
            } else if url.path().ends_with(".enc.ts") {
                run.delivered.push(number_of(&url));
                encrypted(
                    &url,
                    run.delivered
                        .iter()
                        .filter(|n| **n == number_of(&url))
                        .count(),
                    &segment,
                )
            } else if url.path().ends_with(".ts") {
                run.delivered.push(number_of(&url));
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

/// The key behind a URI: that of the encoder its name begins with.
fn key_of(url: &Url) -> [u8; 16] {
    [u8::from(url.path().contains("/n")); 16]
}

/// A segment under the key of its encoder, asked for `times`; `bad*` never decrypts, `once*` not
/// the first time.
fn encrypted(url: &Url, times: usize, plain: &[u8]) -> Vec<u8> {
    let damaged = url.path().contains("bad") || url.path().contains("once") && times == 1;
    let key = if damaged { [7; 16] } else { key_of(url) };
    transmux::sample_aes::aes128_encrypt_segment(&key, &[0; 16], plain)
}

/// [`plain`] encrypted, by a new key every ten segments, named after the encoder.
fn keyed(newest: u64, encoder: &str) -> String {
    let mut text = plain(newest);
    let first = newest.saturating_sub(WINDOW - 1);
    for n in first..=newest {
        let tag = format!(
            "#EXT-X-KEY:METHOD=AES-128,URI=\"{encoder}k{}.key\",IV=0x{}\n",
            n / 10,
            "0".repeat(32)
        );
        let tag = if n == first || n % 10 == 0 {
            tag
        } else {
            String::new()
        };
        text = text.replace(
            &format!("#EXTINF:2.0,\ns{n}.ts"),
            &format!("{tag}#EXTINF:2.0,\n{encoder}{n}.enc.ts"),
        );
    }
    text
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
    for (lag, most) in [(7, 8), (12, 33), (30, 130)] {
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
        assert!(after.stall_s() <= before.stall_s() + SEG_S, "{outage} s");
        assert_eq!(after.discontinuities, before.discontinuities);
        let media_of = |at, n| if at < 100 * SEC { n } else { RESTARTED + n };
        assert_eq!(after.repeated(media_of), 0);
    }
}

/// The longest time without a new segment, by its number and the time it was asked for.
fn stall_of(run: &Run) -> u64 {
    run.stall_s()
        .max(run.end - run.media.last().map_or(0, |m| m.0) / SEC)
}

/// Origins that restart, fail over or stand still: a session asks for media no more than one
/// Target Duration and one reload later than without the memory.
#[test]
fn a_session_stalls_no_longer_for_what_it_remembers() {
    type List = fn(u64, u64) -> String;
    let cases: [(&str, List); 8] = [
        (
            "restart at 60 s, hidden by a stale list for 14 s",
            |t, _| plain(if t < 74 { t.min(60) } else { t - 60 } / SEG_S),
        ),
        (
            "restart at 110 s, hidden by a stale list for 14 s",
            |t, _| plain(if t < 124 { t.min(110) } else { t - 110 } / SEG_S),
        ),
        ("a crash every 90 s, each hidden for 14 s", |t, _| {
            plain(if t >= 90 && t % 90 < 14 { 90 } else { t % 90 } / SEG_S)
        }),
        ("a restart 20 back with a whole window", |t, _| {
            plain(if t < 100 { t / SEG_S } else { t / SEG_S - 20 })
        }),
        ("a failover 7 back", |t, _| {
            plain(if t < 100 { t / SEG_S } else { t / SEG_S - 7 })
        }),
        ("a primary for 10 s, then the backup for good", |t, _| {
            let primary = if (100..110).contains(&t) { 50_000 } else { 0 };
            plain(primary + 50 + t / SEG_S)
        }),
        ("a frozen primary, a live backup far below", |t, n| {
            if n.is_multiple_of(2) {
                plain(50 + t / SEG_S)
            } else {
                plain(50_000 + t.min(100) / SEG_S)
            }
        }),
        (
            "a newer edge that stands still, an older that goes on",
            |t, n| {
                let newer = n.is_multiple_of(2);
                plain(
                    50 + if newer {
                        t.min(100) / SEG_S
                    } else {
                        t / SEG_S - t.min(16) / SEG_S
                    },
                )
            },
        ),
    ];
    for (name, list) in cases {
        let run = |config| {
            let mut answers = 0;
            play_over([50, 100], config, 300, &mut |now, _| {
                answers += 1;
                Answer::Body(list(now / SEC, answers))
            })
        };
        let (before, after) = (run(without_memory()), run(hls_config()));
        println!(
            "{name}: stall {} s without the memory, {} s with it",
            stall_of(&before),
            stall_of(&after)
        );
        assert!(stall_of(&after) <= stall_of(&before) + SEG_S + 1, "{name}");
        assert!(!after.fatal, "{name}");
    }
}

/// A token in the path, or two edges in step with URIs of their own: every list reads as a
/// restart, and what is on its way for the same numbers is still wanted.
#[test]
fn a_session_plays_when_every_list_names_other_uris() {
    for segment_s in [2, 6, 10] {
        for latency_ms in [[50, 100], [50, 300], [200, 1_500]] {
            let mut n = 0;
            let run = play_over(latency_ms, hls_config(), 200, &mut |now, _| {
                n += 1;
                let newest = 100 + now / SEC / segment_s;
                let list = plain(newest).replace(",\ns", &format!(",\nt{n}/s"));
                let list = list.replace("DURATION:2", &format!("DURATION:{segment_s}"));
                Answer::Body(list.replace("INF:2.0", &format!("INF:{segment_s}.0")))
            });
            println!(
                "{segment_s} s, latency {latency_ms:?} ms: {} samples, {} requests",
                run.samples,
                run.media.len()
            );
            let played: BTreeSet<u64> = run.delivered.iter().copied().collect();
            let newest = 100 + 199 / segment_s;
            assert!((101..newest).all(|n| played.contains(&n)), "{played:?}");
            assert!(run.samples >= played.len());
            assert!(run.media.len() <= run.delivered.len() + 8);
        }
    }
}

/// A token in the path that changes every few segments, sooner than a segment arrives: what is
/// on its way for the same numbers is still wanted, or nothing would ever be played (#5254).
#[test]
fn a_session_plays_when_names_change_faster_than_segments_arrive() {
    for (names_ms, latency_ms) in [(4_200, 5_000), (5_000, 5_000), (5_000, 6_000)] {
        let run = play_over([50, latency_ms], hls_config(), 200, &mut |now, _| {
            let token = now / 1_000 / names_ms;
            let list = plain(100 + now / SEC / SEG_S);
            Answer::Body(list.replace(",\ns", &format!(",\nt{token}/s")))
        });
        let played: BTreeSet<u64> = run.delivered.iter().copied().collect();
        println!(
            "names {names_ms} ms, latency {latency_ms} ms: {} segments, {} samples, {} requests",
            played.len(),
            run.samples,
            run.media.len()
        );
        assert!(played.len() >= 75, "{names_ms} {latency_ms}: {played:?}");
        assert!(run.last_sample_s >= 190, "{} s", run.last_sample_s);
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

/// Deltas that never apply, or that come as an error page: after two the session asks for full
/// lists only, as often as a healthy one, and plays on.
#[test]
fn deltas_that_never_work_cost_neither_requests_nor_media() {
    let run = |broken: Option<&str>| {
        let mut deltas = 0;
        let run = play(hls_config(), 300, &mut |now, url| {
            let skip = query(url, "_HLS_skip").is_some();
            match ready_at(url) {
                Some(at) if at > now => Answer::Later(at),
                _ => {
                    deltas += u32::from(skip);
                    let list = low_latency(now, skip);
                    Answer::Body(match broken {
                        Some("html") if skip => "<html>busy</html>".into(),
                        Some(_) if skip => list.replace("SEGMENTS=14", "SEGMENTS=400"),
                        _ => list,
                    })
                }
            }
        });
        (run, deltas)
    };
    let (healthy, _) = run(None);
    for broken in ["unmergeable", "html"] {
        let (run, deltas) = run(Some(broken));
        println!(
            "{broken}: {} playlist requests, {} healthy; stall {} s",
            run.playlists.len(),
            healthy.playlists.len(),
            stall_of(&run)
        );
        assert_eq!(deltas, 2, "{broken}");
        assert!(
            run.playlists.len() <= healthy.playlists.len() + 4,
            "{broken}"
        );
        assert!(stall_of(&run) <= 4, "{broken}: {} s", stall_of(&run));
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

/// An encoder that restarts with the numbers on their way, under other names and keys: what is
/// on its way is fetched again, and never decrypted by the new key.
#[test]
fn a_restart_with_new_keys_fetches_again_what_is_on_its_way() {
    for latency_ms in [100, 2_000, 3_500, 4_500] {
        let run = play_over([50, latency_ms], hls_config(), 200, &mut |now, _| {
            let t = now / SEC;
            let encoder = if t < 100 { "s" } else { "n" };
            Answer::Body(keyed(50 + t / SEG_S, encoder))
        });
        println!(
            "latency {latency_ms} ms: {} samples, last at {} s, {} requests",
            run.samples,
            run.last_sample_s,
            run.media.len()
        );
        assert!(run.last_sample_s >= 190, "{} s", run.last_sample_s);
        assert_eq!(run.undecrypted, 0);
        assert!(!run.fatal);
    }
}

/// The same when the encoder restarts again and again before a segment has come.
#[test]
fn restarts_with_new_keys_in_a_row_never_decrypt_by_the_wrong_one() {
    for latency_ms in [4_000, 4_500, 4_900] {
        let run = play_over([50, latency_ms], hls_config(), 200, &mut |now, _| {
            let t = now / SEC;
            let restarts = (t.clamp(100, 140) - 100) / 5;
            let encoder = if restarts.is_multiple_of(2) { "s" } else { "n" };
            Answer::Body(keyed(50 + t / SEG_S, encoder))
        });
        println!(
            "latency {latency_ms} ms: {} samples, last at {} s",
            run.samples, run.last_sample_s
        );
        assert!(run.last_sample_s >= 190, "{} s", run.last_sample_s);
        assert_eq!(run.undecrypted, 0);
        assert!(!run.fatal);
    }
}

/// A segment that never decrypts costs itself: those behind it, for the same slow key or in the
/// request window, are played.
#[test]
fn a_segment_that_never_decrypts_does_not_block_the_next() {
    const BAD: [(&str, u64); 3] = [("once", 48), ("bad", 49), ("bad", 80)];
    for latency_ms in [100, 1_500, 4_500] {
        let run = |bad: &[(&str, u64)]| {
            play_over([50, latency_ms], hls_config(), 200, &mut |now, _| {
                let list = keyed(50 + now / SEC / SEG_S, "s");
                Answer::Body(bad.iter().fold(list, |list, (name, n)| {
                    list.replace(&format!("s{n}.enc"), &format!("{name}{n}.enc"))
                }))
            })
        };
        let (healthy, run) = (run(&[]), run(&BAD));
        println!(
            "latency {latency_ms} ms: {} samples of {}, last at {} s",
            run.samples, healthy.samples, run.last_sample_s
        );
        let segment = healthy.samples / healthy.delivered.len();
        assert!(run.samples >= healthy.samples - (BAD.len() + 3) * (segment + 1));
        assert!(run.undecrypted > 0);
        assert!(run.last_sample_s >= 190, "{} s", run.last_sample_s);
        assert!(!run.fatal);
    }
}

/// Two Low-Latency edges that answer a blocking reload at once: a list that is not further than
/// the last is followed by a wait, with deltas or without.
#[test]
fn edges_that_do_not_hold_requests_are_not_asked_in_a_loop() {
    for lag_s in [2, 4, 14] {
        for deltas in [true, false] {
            let mut answers = 0;
            let run = play_over([5, 60], hls_config(), 60, &mut |now, url| {
                answers += 1;
                let old = if answers % 2 == 1 { lag_s } else { 0 };
                let skip = deltas && query(url, "_HLS_skip").is_some();
                let list = low_latency(now + (20 - old) * SEC, skip);
                Answer::Body(if deltas {
                    list
                } else {
                    list.replace("CAN-SKIP-UNTIL=12.0,", "")
                })
            });
            println!(
                "{lag_s} s apart, deltas {deltas}: {} requests in 60 s, stall {} s",
                run.playlists.len(),
                stall_of(&run)
            );
            assert!(run.playlists.len() <= 200, "{}", run.playlists.len());
            assert!(stall_of(&run) <= 4, "{} s", stall_of(&run));
        }
    }
}

/// Nothing asks for a segment of a finished playlist again but the session itself.
#[test]
fn segments_that_waited_for_a_key_and_failed_once_are_all_played() {
    let run = |failing: &[u64]| {
        play_over([50, 100], hls_config(), 100, &mut |_, _| {
            let list = keyed(50, "s") + "#EXT-X-ENDLIST\n";
            Answer::Body(failing.iter().fold(list, |list, n| {
                list.replace(&format!("s{n}.enc"), &format!("once{n}.enc"))
            }))
        })
    };
    let (healthy, run) = (run(&[]), run(&[45, 46, 47]));
    println!("{} samples of {}", run.samples, healthy.samples);
    assert!(healthy.samples > 0);
    assert_eq!(run.samples, healthy.samples);
}
