//! A live Media Playlist whose Media Sequence Number goes back: an older copy
//! from a cache for a few reloads, or an origin that restarted.

use broadcast_hls::MediaSequence;
use hls_runtime::client::{Action, HlsClient, HlsClientConfig, Output, ResourceId};
use url::Url;

const SEGMENT_MS: i64 = 2_000;
const WINDOW: u64 = 4;
/// An empty `moof` and an empty `mdat` (ISO/IEC 14496-12:2026 §8.8.4, §8.1.1).
const EMPTY_FRAGMENT: &[u8] = b"\0\0\0\x08moof\0\0\0\x08mdat";
/// 2026-10-02T10:00:00Z.
const START_MS: i64 = 1_790_935_200_000;

fn client() -> HlsClient {
    HlsClient::new(
        HlsClientConfig::new(
            Url::parse("http://h/media.m3u8").expect("URL"),
            test_harness::collect::ts_limits(),
            crate::client_bounds::limits(),
            crate::client_bounds::bounds(),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    )
}

/// A window of `WINDOW` segments from `first`, timed from `epoch_ms` when dated.
fn window(first: u64, prefix: &str, epoch_ms: Option<i64>) -> String {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:{first}\n"
    );
    for msn in first..first + WINDOW {
        if let Some(epoch) = epoch_ms {
            let at = jiff::Timestamp::from_millisecond(epoch + msn as i64 * SEGMENT_MS)
                .expect("a timestamp");
            text.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{at}\n"));
        }
        text.push_str(&format!("#EXTINF:2.0,\n{prefix}{msn}.ts\n"));
    }
    text
}

/// The segments asked for and the discontinuities after each playlist.
fn play(playlists: &[String]) -> Vec<(Vec<u64>, usize)> {
    let mut client = client();
    while client.poll().is_some() {}
    playlists
        .iter()
        .map(|text| {
            client.on_playlist(text.as_bytes()).expect("a playlist");
            let mut asked = Vec::new();
            while let Some(action) = client.poll() {
                if let Action::FetchResource {
                    id: ResourceId::Segment { msn },
                    ..
                } = action
                {
                    asked.push(msn);
                }
            }
            for msn in &asked {
                let id = ResourceId::Segment { msn: *msn };
                client.on_resource(id, EMPTY_FRAGMENT).expect("a segment");
            }
            let mut discontinuities = 0;
            while let Some(output) = client.next_output() {
                discontinuities += usize::from(matches!(output, Output::Discontinuity));
            }
            (
                asked.into_iter().map(MediaSequence::value).collect(),
                discontinuities,
            )
        })
        .collect()
}

#[test]
fn an_older_copy_a_window_behind_for_several_reloads_is_never_played() {
    let dated = |first| window(first, "seg", Some(START_MS));
    let mut playlists = vec![dated(100), dated(101)];
    playlists.extend([90, 90, 91, 92].map(dated));
    playlists.extend([102, 103].map(dated));
    let steps = play(&playlists);
    for (asked, discontinuities) in &steps[2..6] {
        assert!(asked.is_empty(), "{steps:?}");
        assert_eq!(*discontinuities, 0, "{steps:?}");
    }
    assert_eq!(steps[6].0, [105], "{steps:?}");
    assert_eq!(steps[7].0, [106], "{steps:?}");
    assert_eq!(steps[6].1 + steps[7].1, 0, "{steps:?}");
}

#[test]
fn an_older_copy_that_keeps_moving_is_never_played() {
    let dated = |first| window(first, "seg", Some(START_MS));
    for lag in 1..=30 {
        let mut firsts: Vec<u64> = (100..140).collect();
        firsts.extend(140 - lag..160 - lag);
        firsts.extend(160..166);
        let steps = play(&firsts.iter().copied().map(dated).collect::<Vec<_>>());
        let asked: Vec<u64> = steps.iter().flat_map(|s| s.0.clone()).collect();
        assert!(
            asked.windows(2).all(|w| w[1] > w[0]),
            "lag {lag}: {asked:?}"
        );
        assert_eq!(asked.last(), Some(&168));
        assert_eq!(steps.iter().map(|s| s.1).sum::<usize>(), 0, "lag {lag}");
    }
}

/// An encoder that pauses leaves the playlist as it is: nothing is asked for again.
#[test]
fn a_pause_of_the_encoder_replays_nothing() {
    let mut firsts: Vec<u64> = (100..105).collect();
    firsts.extend([104; 30]);
    firsts.extend(105..110);
    for epoch in [Some(START_MS), None] {
        let playlists: Vec<String> = firsts.iter().map(|f| window(*f, "seg", epoch)).collect();
        let asked: Vec<u64> = play(&playlists).into_iter().flat_map(|s| s.0).collect();
        assert_eq!(asked, (101..113).collect::<Vec<_>>());
    }
}

/// An origin that restarts its numbers and marks the first segment of the new timeline with
/// `EXT-X-DISCONTINUITY`.
#[test]
fn a_sequence_reset_with_a_discontinuity_tag_is_one_restart() {
    for epoch in [Some(START_MS), None] {
        let mut playlists: Vec<String> = (100..104).map(|f| window(f, "seg", epoch)).collect();
        let tagged = window(0, "new", epoch.map(|e| e + 400_000)).replacen(
            "#EXTINF",
            "#EXT-X-DISCONTINUITY\n#EXTINF",
            1,
        );
        playlists.push(tagged);
        playlists.extend((1..5).map(|f| window(f, "new", epoch.map(|e| e + 400_000))));
        let steps = play(&playlists);
        println!("dated {}: {steps:?}", epoch.is_some());
        assert!(!steps[4].0.is_empty());
        assert!((1..=2).contains(&steps[4].1), "{steps:?}");
        assert!(
            steps[5..].iter().all(|s| s.0.len() == 1 && s.1 == 0),
            "{steps:?}"
        );
    }
}

#[test]
fn an_origin_that_restarts_with_an_earlier_date_is_joined_again() {
    let mut playlists: Vec<String> = [100, 101]
        .map(|first| window(first, "seg", Some(START_MS)))
        .to_vec();
    playlists.extend((0..12).map(|first| window(first, "seg", Some(START_MS - 3_600_000))));
    let steps = play(&playlists);
    let restarted = &steps[2..];
    let discontinuities: usize = restarted.iter().map(|s| s.1).sum();
    assert_eq!(discontinuities, 1, "{steps:?}");
    let first = restarted
        .iter()
        .position(|s| !s.0.is_empty())
        .expect("segments of the restarted timeline");
    assert_eq!(restarted[first].1, 1, "{steps:?}");
    assert!(restarted[first + 1..].iter().all(|s| s.0.len() == 1));
}

#[test]
fn an_origin_that_restarts_without_dates_is_joined_again() {
    let mut playlists: Vec<String> = [100, 101].map(|first| window(first, "seg", None)).to_vec();
    playlists.extend((0..4).map(|first| window(first, "seg", None)));
    let steps = play(&playlists);
    assert_eq!(steps[2].1, 1, "{steps:?}");
    assert!(!steps[2].0.is_empty(), "{steps:?}");
    assert!(steps[3..].iter().all(|s| s.0.len() == 1 && s.1 == 0));
}

/// A window like [`window`] with `EXTINF` durations and dates of its own.
fn timed(
    first: u64,
    count: u64,
    extinf_ms: i64,
    target: u64,
    date_of: impl Fn(u64) -> Option<i64>,
) -> String {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-MEDIA-SEQUENCE:{first}\n"
    );
    for msn in first..first + count {
        if let Some(ms) = date_of(msn) {
            let at = jiff::Timestamp::from_millisecond(ms).expect("a timestamp");
            text.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{at}\n"));
        }
        let secs = extinf_ms as f64 / 1_000.0;
        text.push_str(&format!("#EXTINF:{secs:.3},\nseg{msn}.ts\n"));
    }
    text
}

/// The numbers start again after a long uptime and the clock of the origin was set back by any
/// amount: media goes on once the new playlist has moved on by three segments.
#[test]
fn a_reset_after_a_long_uptime_is_joined_whatever_the_clock_did() {
    for back_s in [0, 1, 10, 60, 600, 3_600, 9_990, 10_000, 10_010, 86_400] {
        let mut playlists: Vec<String> = (4_997..5_000)
            .map(|first| window(first, "seg", Some(START_MS)))
            .collect();
        let restarted_at = START_MS + 5_004 * SEGMENT_MS - back_s * 1_000;
        playlists.extend((0..200).map(|first| window(first, "seg", Some(restarted_at))));
        let steps = play(&playlists);
        let reloads = steps[3..]
            .iter()
            .position(|s| !s.0.is_empty())
            .expect("media of the new timeline")
            + 1;
        println!("clock back {back_s} s: {reloads} reloads");
        assert!(reloads <= 5, "clock back {back_s} s: {reloads} reloads");
        assert_eq!(steps[3..].iter().map(|s| s.1).sum::<usize>(), 1);
    }
}

#[test]
fn a_copy_is_recognised_by_its_durations_and_its_nearest_date() {
    for (extinf_ms, target) in [(6_006, 6), (2_400, 2), (1_920, 2), (10_000, 10)] {
        for first_only in [false, true] {
            let date = |msn: u64| START_MS + msn as i64 * extinf_ms;
            let list = |first: u64| {
                timed(first, WINDOW, extinf_ms, target, |msn| {
                    (!first_only || msn == first).then(|| date(msn))
                })
            };
            let mut firsts: Vec<u64> = (100..120).collect();
            firsts.extend(110..118);
            firsts.extend(120..125);
            let steps = play(&firsts.iter().copied().map(list).collect::<Vec<_>>());
            let asked: Vec<u64> = steps.iter().flat_map(|s| s.0.clone()).collect();
            let label = format!("{extinf_ms} ms, first only {first_only}: {asked:?}");
            assert!(asked.windows(2).all(|w| w[1] > w[0]), "{label}");
            assert_eq!(asked.last(), Some(&127), "{label}");
            assert_eq!(steps.iter().map(|s| s.1).sum::<usize>(), 0, "{label}");
        }
    }
}

/// Where the list of the `k`th answer is.
type Position = fn(u64) -> u64;

/// Playlists that look like an older copy for ever: a frozen one, one that slides further
/// back, one that overlaps the window. Each is joined within the caller's bound.
#[test]
fn a_playlist_that_always_looks_like_a_copy_is_joined_within_the_bound() {
    let bound = crate::client_bounds::bounds().max_copy_lag;
    let wait = core::time::Duration::from_secs(1);
    let most = usize::try_from(bound.as_secs() / wait.as_secs()).expect("small") + 2;
    let dated = |first| window(first, "seg", Some(START_MS));
    let hostile: [(&str, Position); 4] = [
        ("frozen", |_| 980),
        ("sliding back", |k| 980 - k),
        ("overlapping", |_| 998),
        ("overlapping and sliding back", |k| 998 - k),
    ];
    for (name, first) in hostile {
        let mut playlists = vec![dated(999), dated(1_000)];
        playlists.extend((0..400).map(|k| dated(first(k))));
        let steps = play(&playlists);
        let joined = steps[2..]
            .iter()
            .position(|s| s.1 > 0)
            .expect("a discontinuity")
            + 1;
        println!("{name}: joined after {joined} reloads of 1 s, bound {bound:?}");
        assert!(joined <= most, "{name}: {joined}");
        assert!(!steps[2 + joined - 1].0.is_empty(), "{name}");
    }
}
