//! `DashClient` executes Alternative MPD events itself (ISO/IEC 23009-1:2026
//! 5.16): it fetches the alternative MPD, plays it, and returns to the main
//! presentation at Table 57's RT. Main media is the public ffmpeg fixture
//! (video segments start at 0.023 s, 1.023 s, 2.023 s; audio at 0,
//! 41984/44100 = 0.952 s, 1.95 s, 2.97 s); the alternative presentation is
//! the same fixture (3 s, `@mediaPresentationDuration`), so APD = 3 s.
//!
//! The playhead is the start of the next segment the main presentation would
//! request; segments at or past PRT are held back, so an event at PRT 1 s
//! executes at PRTA = 1.023 s (the next video segment).

use std::time::Duration;

use broadcast_core::stage::Instant;
use common::loopback::{Drive, Origin, Run, drive, mpd_text};
use dash_runtime::alt_mpd::AltKind;
use dash_runtime::client::{Action, DashClient, DashClientConfig, Notice, Output};
use url::Url;

use crate::common;

const MAIN: &str = "http://dash.test/main.mpd";
const AD: &str = "http://ads.test/ad.mpd";

fn with_events(stream: &str) -> Vec<u8> {
    mpd_text("manifest.mpd")
        .replacen(
            "<Period id=\"0\" start=\"PT0.0S\">",
            &format!("<Period id=\"0\" start=\"PT0.0S\">{stream}"),
            1,
        )
        .into_bytes()
}

fn ad_mpd() -> Vec<u8> {
    ad_mpd_at("http://ads.test/")
}

fn ad_mpd_at(base: &str) -> Vec<u8> {
    let text = mpd_text("manifest.mpd");
    let at = text.find("<ProgramInformation>").unwrap();
    format!("{}<BaseURL>{base}</BaseURL>{}", &text[..at], &text[at..]).into_bytes()
}

fn origin(main_url: &str, main: Vec<u8>) -> Origin {
    Origin::new()
        .doc(main_url, main)
        .doc(AD, ad_mpd())
        .mount("ads.test", "")
}

fn play(main: Vec<u8>, hook: Option<common::loopback::Hook>) -> Run {
    let mut origin = origin(MAIN, main);
    let mut opts = Drive {
        hook,
        ..Drive::default()
    };
    drive(
        MAIN,
        test_harness::dash::pull_limits(),
        &mut origin,
        &mut opts,
    )
}

fn started(run: &Run) -> Vec<(u64, AltKind, Duration, Option<Duration>)> {
    run.outputs
        .iter()
        .filter_map(|o| match o {
            Output::AlternativeStarted {
                id,
                kind,
                start_offset,
                duration,
                ..
            } => Some((*id, *kind, *start_offset, *duration)),
            _ => None,
        })
        .collect()
}

fn resumed(run: &Run) -> Vec<Duration> {
    run.outputs
        .iter()
        .filter_map(|o| match o {
            Output::AlternativeEnded { resume_at, .. } => Some(*resume_at),
            _ => None,
        })
        .collect()
}

fn files(run: &Run) -> Vec<String> {
    run.requests.iter().map(|r| r.url.clone()).collect()
}

fn replace(attrs: &str) -> String {
    format!(
        "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"2000\" id=\"7\"><ReplacePresentation uri=\"{AD}\" {attrs}/></Event></EventStream>"
    )
}

/// Hand-built from 5.16.3: no public MPD carries an InsertPresentation.
#[test]
fn hand_built_insertion_plays_the_ad_and_resumes_where_it_left() {
    let run = play(
        with_events(&format!(
            "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:insert:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"2000\" id=\"7\"><InsertPresentation uri=\"{AD}\" maxDuration=\"2000\"/></Event></EventStream>"
        )),
        None,
    );
    assert!(
        run.fatal.is_none() && run.ended,
        "{:?} {:?}",
        run.fatal,
        run.errors
    );
    assert_eq!(
        started(&run),
        [(
            7,
            AltKind::Insert,
            Duration::ZERO,
            Some(Duration::from_secs(2))
        )]
    );
    assert_eq!(resumed(&run), [Duration::from_secs(1)]);
    let urls = files(&run);
    assert!(urls.iter().any(|u| u == AD), "ad MPD fetched");
    let ad_at = urls
        .iter()
        .position(|u| u.starts_with("http://ads.test/chunk-"))
        .expect("ad played");
    let before: Vec<&String> = urls[..ad_at]
        .iter()
        .filter(|u| u.contains("chunk-"))
        .collect();
    assert_eq!(
        before,
        [
            "http://dash.test/chunk-stream1-00001.m4s",
            "http://dash.test/chunk-stream0-00001.m4s",
            "http://dash.test/chunk-stream1-00002.m4s",
        ],
        "main segments at or past PRT are held back"
    );
    assert!(
        urls.iter()
            .any(|u| u == "http://ads.test/chunk-stream0-00002.m4s")
    );
    assert!(
        !urls
            .iter()
            .any(|u| u == "http://ads.test/chunk-stream0-00003.m4s"),
        "the ad stops at APDA = 2 s"
    );
    let resume = urls
        .iter()
        .rposition(|u| u.starts_with("http://ads.test/"))
        .unwrap();
    assert!(
        urls[resume..]
            .iter()
            .any(|u| u == "http://dash.test/chunk-stream0-00002.m4s"),
        "{urls:?}"
    );
    let discontinuities = run
        .outputs
        .iter()
        .filter(|o| matches!(o, Output::Discontinuity))
        .count();
    assert!(discontinuities >= 2, "one at each switch");
}

/// Table 62: no `@returnOffset`: RT = PRTA + APDA; on time PRTA = PRT =
/// 1 s and APDA = min(APD, APDmax) = min(3, 1.5) = 1.5 s.
#[test]
fn a_clipped_replacement_resumes_at_prta_plus_apda() {
    let run = play(with_events(&replace("maxDuration=\"1500\"")), None);
    assert_eq!(
        started(&run),
        [(
            7,
            AltKind::Replace,
            Duration::ZERO,
            Some(Duration::from_millis(1500))
        )]
    );
    assert_eq!(resumed(&run), [Duration::from_millis(2500)]);
}

/// Table 62: `@returnOffset` 1.5 s: RT = PRT + RO = 2.5 s.
#[test]
fn a_return_offset_sets_the_resumption_time() {
    let run = play(
        with_events(&replace("maxDuration=\"2000\" returnOffset=\"1500\"")),
        None,
    );
    assert_eq!(resumed(&run), [Duration::from_millis(2500)]);
}

/// Table 62: clip false: APDA = min(APD, APDmax) = 1.2 s and RT = PRTA +
/// APDA = 1 + 1.2 s.
#[test]
fn an_unclipped_replacement_resumes_after_prta_plus_apda() {
    let run = play(
        with_events(&replace("maxDuration=\"1200\" clip=\"false\"")),
        None,
    );
    assert_eq!(resumed(&run), [Duration::from_millis(2200)]);
}

/// A seek to 1.5 s enters the active interval late: PRTA = 1.5 s and
/// `@startWithOffset` gives ASO = PRTA - PRT = 0.5 s; clip true makes APDA
/// = min(APD - ASO, APDmax - 0.5) = 1.5 s. On time (no seek) ASO is 0.
#[test]
fn start_with_offset_starts_the_ad_late() {
    let hook: common::loopback::Hook = Box::new(|c, step| {
        if step == 1 {
            c.seek_to(Duration::from_millis(1500), Instant::from_micros(0))
                .unwrap();
        }
    });
    let run = play(
        with_events(&replace("maxDuration=\"2000\" startWithOffset=\"true\"")),
        Some(hook),
    );
    assert_eq!(
        started(&run),
        [(
            7,
            AltKind::Replace,
            Duration::from_millis(500),
            Some(Duration::from_millis(1500))
        )]
    );
    let on_time = play(
        with_events(&replace("maxDuration=\"2000\" startWithOffset=\"true\"")),
        None,
    );
    assert_eq!(started(&on_time)[0].2, Duration::ZERO);
}

#[test]
fn an_unresolvable_ad_leaves_the_main_presentation_playing() {
    let main =
        with_events(&replace("maxDuration=\"2000\"").replace(AD, "http://ads.test/missing.mpd"));
    let run = play(main, None);
    assert!(run.fatal.is_none() && run.ended);
    assert!(started(&run).is_empty());
    assert!(
        files(&run)
            .iter()
            .any(|u| u == "http://ads.test/missing.mpd")
    );
    assert!(
        files(&run)
            .iter()
            .any(|u| u == "http://dash.test/chunk-stream0-00003.m4s")
    );
}

/// `@executeOnce`: after a seek back over the event it does not run again;
/// without it, it does.
#[test]
fn execute_once_is_honoured_across_a_seek_back() {
    for (attrs, runs) in [("executeOnce=\"true\"", 1), ("", 2)] {
        let seeked = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = seeked.clone();
        let hook: common::loopback::Hook = Box::new(move |c, _| {
            if !flag.get()
                && !c.alternative_playing()
                && c.playhead() >= Duration::from_millis(2500)
            {
                flag.set(true);
                c.seek_to(Duration::ZERO, Instant::from_micros(0)).unwrap();
            }
        });
        let run = play(
            with_events(&replace(&format!("maxDuration=\"500\" {attrs}"))),
            Some(hook),
        );
        assert!(seeked.get(), "{attrs}");
        assert_eq!(started(&run).len(), runs, "{attrs}");
    }
}

/// `@noJump` 1: a seek past the event's active interval executes it.
#[test]
fn a_no_jump_event_skipped_by_a_seek_executes() {
    for (no_jump, runs) in [("1", 1), ("0", 0)] {
        let hook: common::loopback::Hook = Box::new(|c, step| {
            if step == 3 {
                c.seek_to(Duration::from_millis(2900), Instant::from_micros(0))
                    .unwrap();
            }
        });
        let run = play(
            with_events(&format!(
                "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"1000\" id=\"7\"><ReplacePresentation uri=\"{AD}\" maxDuration=\"500\" clip=\"false\" noJump=\"{no_jump}\"/></Event></EventStream>"
            )),
            Some(hook),
        );
        let kinds: Vec<String> = run
            .outputs
            .iter()
            .filter(|o| !matches!(o, Output::Samples { .. }))
            .map(|o| format!("{o:?}").chars().take(60).collect())
            .collect();
        assert_eq!(
            started(&run).len(),
            runs,
            "noJump={no_jump} {kinds:#?} {:?}",
            files(&run)
        );
    }
}

struct LiveCase {
    main_url: &'static str,
    main: Vec<u8>,
    wall: jiff::Timestamp,
    origin: Origin,
}

fn play_live(case: LiveCase) -> Run {
    let LiveCase {
        main_url,
        main,
        wall,
        origin,
    } = case;
    let mut origin = origin.doc(main_url, main).mount("ads.test", "");
    let mut opts = Drive {
        hook: Some(Box::new(move |c, step| {
            if step == 0 {
                c.set_wall_clock(wall, Instant::from_micros(0));
            }
        })),
        max_steps: 2000,
        ..Drive::default()
    };
    drive(
        main_url,
        test_harness::dash::pull_limits(),
        &mut origin,
        &mut opts,
    )
}

fn alt_starts(run: &Run) -> Vec<(u64, Duration, Option<Duration>)> {
    run.outputs
        .iter()
        .filter_map(|o| match o {
            Output::AlternativeStarted {
                id, at, duration, ..
            } => Some((*id, *at, *duration)),
            _ => None,
        })
        .collect()
}

fn private(rel: &str) -> Option<Vec<u8>> {
    test_fixtures::require_bytes(rel, "client_alt_mpd")
}

fn init(stream: u8) -> Vec<u8> {
    test_fixtures::read(&format!("dash/init-stream{stream}.m4s"))
}

fn wall(rfc3339: &str) -> jiff::Timestamp {
    rfc3339.parse().unwrap()
}

/// G.23: a preroll replacement active from 0 with `@clip` false; joined
/// 100 s into the presentation it executes at the join point and, Table 57,
/// resumes at PRTA + APDA with APDA = min(APD, APDmax) = min(3, 15) = 3 s.
#[test]
fn iso_g23_preroll_executes_at_join_and_resumes_after_the_ad() {
    let Some(main) = private("dash/iso-23009-1-ed6-examples/example_G23.mpd") else {
        return;
    };
    let run = play_live(LiveCase {
        main_url: "http://liveserver.com/live/main.mpd",
        main,
        wall: wall("1970-01-01T00:01:40Z"),
        origin: Origin::new()
            .doc("http://cdn1.example.com/preroll.mpd", ad_mpd())
            .doc("http://liveserver.com/live/live1/V300/init.mp4", init(0))
            .doc("http://liveserver.com/live/live1/V600/init.mp4", init(0)),
    });
    let urls = files(&run);
    assert!(
        urls.iter()
            .any(|u| u == "http://cdn1.example.com/preroll.mpd"),
        "{urls:?}"
    );
    let starts = alt_starts(&run);
    assert_eq!(starts.len(), 1, "executeOnce: {starts:?}");
    let (id, prta, apda) = starts[0];
    assert_eq!((id, apda), (42, Some(Duration::from_secs(3))));
    assert_eq!(resumed(&run), [prta + Duration::from_secs(3)]);
}

/// G.29.1 with G.29.2 as the alternative presentation. The example's only
/// Period has no `@start` in a dynamic MPD, which 5.3.2.1 makes an Early
/// Available Period that is never played; the test gives it `start="PT0S"`. the request carries
/// `prta=<PRTA - PRT>` (Annex I.4.2) after the URI's own query. The list's
/// first Linked Period imports the 3 s fixture, whose last audio segment
/// ends at 134144/44100 = 3.041813 s; the second Linked Period starts at
/// 15 s, past APDA = 15 - 0.042 s, so the alternative presentation ends
/// there with APDE = 3.041813 s, and RT = PRTA + min(APDE, APDA) = 42.042 +
/// 3.041813 = 45.083813 s (Table 62).
#[test]
fn iso_g29_executes_the_list_mpd_and_returns_per_table_62() {
    let (Some(main), Some(list)) = (
        private("dash/iso-23009-1-ed6-examples/example_G29-1.mpd"),
        private("dash/iso-23009-1-ed6-examples/example_G29-2.mpd"),
    ) else {
        return;
    };
    let main = String::from_utf8(main)
        .unwrap()
        .replacen("<Period id=\"1\">", "<Period id=\"1\" start=\"PT0S\">", 1)
        .into_bytes();
    let mut origin = Origin::new().doc_prefix("http://cdn1.example.com/ad1.mpd?", list);
    let linked = String::from_utf8(ad_mpd())
        .unwrap()
        .replacen(" start=\"PT0.0S\"", "", 1)
        .into_bytes();
    for ad in ["ad0", "ad1", "ad2"] {
        origin = origin.doc(&format!("http://cdn1.example.com/{ad}.mpd"), linked.clone());
    }
    for bw in ["250000", "500000", "1000000"] {
        origin = origin.doc(&format!("http://cdn1.example.com/{bw}/init.mp4v"), init(0));
    }
    let run = play_live(LiveCase {
        main_url: "http://cdn1.example.com/main.mpd",
        main,
        wall: wall("2023-12-25T12:30:50Z"),
        origin,
    });
    let starts = alt_starts(&run);
    assert_eq!(
        starts.len(),
        1,
        "{starts:?} {:?} {:?} {:?} {:?}",
        files(&run),
        run.errors,
        run.fatal,
        run.outputs
            .iter()
            .filter(|o| !matches!(o, Output::Samples { .. }))
            .map(|o| format!("{o:?}").chars().take(120).collect::<String>())
            .collect::<Vec<_>>()
    );
    let (id, prta, _) = starts[0];
    assert_eq!(id, 42);
    let delta = prta - Duration::from_secs(42);
    let want = format!(
        "http://cdn1.example.com/ad1.mpd?dur=15&prta={}",
        format!("{}.{:06}", delta.as_secs(), delta.subsec_micros())
            .trim_end_matches('0')
            .trim_end_matches('.')
    );
    assert!(
        files(&run).contains(&want),
        "{want} not in {:?}",
        files(&run)
    );
    assert!(
        files(&run)
            .iter()
            .any(|u| u == "http://cdn1.example.com/ad0.mpd")
    );
    assert_eq!(
        resumed(&run),
        [Duration::from_micros(45_083_813)],
        "{starts:?} {:?} {:?} stuck={}",
        files(&run),
        run.outputs
            .iter()
            .filter(|o| !matches!(o, Output::Samples { .. }))
            .map(|o| format!("{o:?}").chars().take(100).collect::<String>())
            .collect::<Vec<_>>(),
        run.stuck
    );
}

/// livesim2 `sgai_30:15`: `useMPDUrlQuery` with `$querypart$` appends the
/// (empty) MPD query after the delta. Joined 40 s in, the event executes
/// late at the join point PRTA = 32 s (`prta=2`); APD 3 s: APDA = min(3,
/// 15 - 2) = 3 s and RT = PRTA + APDA = 35 s (Table 62), inside the
/// time-shift window.
#[test]
fn livesim2_replace_requests_with_its_template_and_returns_at_prta_plus_apda() {
    let Some(main) = private("dash/alt-mpd/livesim2-sgai_30_15-replace.mpd") else {
        return;
    };
    let main = String::from_utf8(main).unwrap();
    let main = main
        .lines()
        .filter(|l| !l.contains("<UTCTiming"))
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes();
    let base = "https://livesim2.dashif.org/livesim2/sgai_30:15/testpic_2s";
    let run = play_live(LiveCase {
        main_url: "https://livesim2.dashif.org/livesim2/sgai_30:15/testpic_2s/Manifest.mpd",
        main,
        wall: wall("1970-01-01T00:00:40Z"),
        origin: Origin::new()
            .doc_prefix(
                "https://livesim2.dashif.org/sgai/ads?",
                ad_mpd_at("https://ads.test/"),
            )
            .doc(&format!("{base}/A48/init.mp4"), init(1))
            .doc(&format!("{base}/V300/init.mp4"), init(0)),
    });
    let starts = alt_starts(&run);
    assert_eq!(starts.len(), 1, "{:?}", files(&run));
    let (id, prta, apda) = starts[0];
    assert_eq!((id, apda), (1, Some(Duration::from_secs(3))));
    let delta = prta - Duration::from_secs(30);
    let want = format!(
        "https://livesim2.dashif.org/sgai/ads?break=1&dur=15&prta={}&",
        format!("{}.{:06}", delta.as_secs(), delta.subsec_micros())
            .trim_end_matches('0')
            .trim_end_matches('.')
    );
    assert!(
        files(&run).contains(&want),
        "{want} not in {:?}",
        files(&run)
    );
    assert_eq!(
        resumed(&run),
        [Duration::from_secs(35)],
        "{starts:?} {:?} {:?}",
        files(&run),
        run.outputs
            .iter()
            .filter(|o| !matches!(o, Output::Samples { .. }))
            .map(|o| format!("{o:?}").chars().take(100).collect::<String>())
            .collect::<Vec<_>>()
    );
}

fn dts_of(o: &Output) -> Vec<(u32, i64, i64)> {
    match o {
        Output::Samples { track_id, samples } => samples
            .iter()
            .filter_map(|s| {
                let t = s.timing?;
                Some((track_id.value(), t.dts()?, t.pts()?))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The main presentation's samples around an insertion: none at or after
/// PRT before the ad, none before RT after it, and no sample twice.
#[test]
fn main_samples_around_an_ad_are_cut_at_prt_and_rt_without_repeats() {
    let run = play(
        with_events(&format!(
            "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:insert:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"2000\" id=\"7\"><InsertPresentation uri=\"{AD}\" maxDuration=\"2000\"/></Event></EventStream>"
        )),
        None,
    );
    let mut main: Vec<(u32, i64, i64)> = Vec::new();
    let mut in_ad = false;
    let mut before_end = 0;
    let mut shown_from: Vec<(u32, i64)> = Vec::new();
    for o in &run.outputs {
        match o {
            Output::AlternativeStarted { .. } => {
                in_ad = true;
                before_end = main.len();
            }
            Output::AlternativeEnded { .. } => in_ad = false,
            Output::PresentFrom { track_id, pts } if !in_ad && before_end > 0 => {
                shown_from.push((track_id.value(), *pts));
            }
            _ if !in_ad => main.extend(dts_of(o)),
            _ => {}
        }
    }
    assert!(before_end > 0 && main.len() > before_end);
    let secs = |track: u32, pts: i64| {
        let timescale = if track == 1 { 90_000 } else { 44_100 };
        pts as f64 / f64::from(timescale)
    };
    for &(track, _, pts) in &main[..before_end] {
        assert!(
            secs(track, pts) < 1.0,
            "track {track} pts {pts} at or past PRT before the ad"
        );
    }
    for &(track, _, pts) in &main[before_end..] {
        let hidden = shown_from
            .iter()
            .any(|&(t, from)| t == track && pts < from && secs(track, from) >= 1.0 - 0.0001);
        assert!(
            secs(track, pts) >= 1.0 - 0.0001 || hidden,
            "track {track} pts {pts} shown before RT after the ad"
        );
    }
    for side in [&main[..before_end], &main[before_end..]] {
        for track in [1u32, 2] {
            let dts: Vec<i64> = side.iter().filter(|m| m.0 == track).map(|m| m.1).collect();
            assert!(
                dts.windows(2).all(|w| w[0] < w[1]),
                "track {track}: decode times repeat or go back: {dts:?}"
            );
        }
    }
}

/// A forward seek over a no-jump event whose ERT was never reached: its
/// alternative MPD is requested after the seek and the event executes.
#[test]
fn a_seek_over_an_unresolved_no_jump_event_still_plays_it() {
    let hook: common::loopback::Hook = Box::new(|c, step| {
        if step == 1 {
            c.seek_to(Duration::from_millis(2900), Instant::from_micros(0))
                .unwrap();
        }
    });
    let run = play(
        with_events(&format!(
            "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"1000\" id=\"7\"><ReplacePresentation uri=\"{AD}\" maxDuration=\"500\" clip=\"false\" noJump=\"1\" earliestResolutionTimeOffset=\"0\"/></Event></EventStream>"
        )),
        Some(hook),
    );
    assert!(files(&run).iter().any(|u| u == AD), "{:?}", files(&run));
    assert_eq!(started(&run).len(), 1);
}

/// A seek during an alternative presentation abandons it; a later event of
/// the same Period still plays.
#[test]
fn a_seek_during_an_ad_does_not_block_later_events() {
    let seeked = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = seeked.clone();
    let hook: common::loopback::Hook = Box::new(move |c, _| {
        if !flag.get() && c.alternative_playing() {
            flag.set(true);
            c.seek_to(Duration::from_millis(2000), Instant::from_micros(0))
                .unwrap();
        }
    });
    let run = play(
        with_events(&format!(
            "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:insert:2025\" timescale=\"1000\"><Event presentationTime=\"500\" duration=\"500\" id=\"1\"><InsertPresentation uri=\"{AD}\" maxDuration=\"1000\"/></Event><Event presentationTime=\"2500\" duration=\"400\" id=\"2\"><InsertPresentation uri=\"{AD}\" maxDuration=\"1000\"/></Event></EventStream>"
        )),
        Some(hook),
    );
    assert!(seeked.get());
    let ids: Vec<u64> = started(&run).iter().map(|s| s.0).collect();
    assert_eq!(ids, [1, 2], "{:?}", files(&run));
}

/// 5.16.2.2.4 NOTE 1: an MPD update during the replacement that shortens
/// `@maxDuration` ends it early. G.23 with `@minimumUpdatePeriod` cut from
/// 5 min to 1 s so a refresh lands inside the ad (the clock advances 300 ms
/// per request).
#[test]
fn an_update_during_the_ad_ends_it_early() {
    let Some(main) = private("dash/iso-23009-1-ed6-examples/example_G23.mpd") else {
        return;
    };
    let text = String::from_utf8(main).unwrap().replace(
        "minimumUpdatePeriod=\"PT5M\"",
        "minimumUpdatePeriod=\"PT1S\"",
    );
    let main = text.clone().into_bytes();
    let updated = text
        .replace(
            "<Event presentationTime=\"0\"",
            "<Event status=\"update\" presentationTime=\"0\"",
        )
        .replace("maxDuration=\"1350000\"", "maxDuration=\"45000\"")
        .replace(
            "publishTime=\"2019-03-12T01:17:30Z\"",
            "publishTime=\"2019-03-12T01:17:31Z\"",
        );
    let main_url = "http://liveserver.com/live/main.mpd";
    let mut origin = Origin::new()
        .doc(main_url, updated.into_bytes())
        .fault(common::loopback::Fault {
            needle: main_url.to_owned(),
            kind: common::loopback::FaultKind::Replace(main),
            times: Some(1),
            offset: None,
        })
        .doc("http://cdn1.example.com/preroll.mpd", ad_mpd())
        .doc("http://liveserver.com/live/live1/V300/init.mp4", init(0))
        .doc("http://liveserver.com/live/live1/V600/init.mp4", init(0))
        .mount("ads.test", "");
    let w = wall("1970-01-01T00:01:40Z");
    let mut opts = Drive {
        hook: Some(Box::new(move |c, step| {
            if step == 0 {
                c.set_wall_clock(w, Instant::from_micros(0));
            }
        })),
        max_steps: 400,
        step_us: 300_000,
        ..Drive::default()
    };
    let run = drive(
        main_url,
        test_harness::dash::pull_limits(),
        &mut origin,
        &mut opts,
    );
    let starts = alt_starts(&run);
    assert_eq!(starts.len(), 1, "{:?}", files(&run));
    let (_, prta, apda) = starts[0];
    assert_eq!(apda, Some(Duration::from_secs(3)));
    let back = resumed(&run);
    assert_eq!(back.len(), 1);
    assert!(
        back[0] < prta + Duration::from_secs(3),
        "the update to a 0.5 s maximum ended the ad early: {back:?} {prta:?}"
    );
    assert_eq!(
        back[0],
        prta + Duration::from_millis(500),
        "clip=\"false\": RT = PRTA + the updated APDA (0.5 s)"
    );
    let mut in_ad = false;
    let mut ad_latest = 0f64;
    for o in &run.outputs {
        match o {
            Output::AlternativeStarted { .. } => in_ad = true,
            Output::AlternativeEnded { .. } => in_ad = false,
            _ if in_ad => {
                for (track, _, pts) in dts_of(o) {
                    let ts = if track == 1 { 90_000.0 } else { 44_100.0 };
                    ad_latest = ad_latest.max(pts as f64 / ts);
                }
            }
            _ => {}
        }
    }
    assert!(
        ad_latest < 2.1,
        "the ad ended when the update arrived, not at its old end: {ad_latest}"
    );
}

/// Schedulers follow the Period, not its index: after a live update drops
/// the first Period, the second becomes index 0 and must not take the
/// first Period's events.
#[test]
fn a_period_renumbered_by_an_update_keeps_its_own_events() {
    let mpd = |periods: &str| {
        format!(
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"dynamic\" availabilityStartTime=\"1970-01-01T00:00:00Z\" publishTime=\"1970-01-01T00:00:00Z\" minimumUpdatePeriod=\"PT1S\" timeShiftBufferDepth=\"PT60S\" minBufferTime=\"PT1S\">{periods}</MPD>"
        )
    };
    let set = "<AdaptationSet mimeType=\"video/mp4\" contentType=\"video\"><SegmentTemplate timescale=\"1\" duration=\"2\" startNumber=\"0\" initialization=\"init.mp4\" media=\"$Number$.m4s\"/><Representation id=\"v\" bandwidth=\"1000\" codecs=\"avc1.4d400d\"/></AdaptationSet>";
    let a = format!(
        "<Period id=\"a\" start=\"PT0S\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\"><Event presentationTime=\"50\" duration=\"10\" id=\"1\"><ReplacePresentation uri=\"http://ads.test/x.mpd\"/></Event></EventStream>{set}</Period>"
    );
    let b = format!(
        "<Period id=\"b\" start=\"PT30S\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\"><Event presentationTime=\"20\" duration=\"10\" id=\"2\"><ReplacePresentation uri=\"http://ads.test/y.mpd\" earliestResolutionTimeOffset=\"0\"/></Event></EventStream>{set}</Period>"
    );
    let c = format!("<Period id=\"c\" start=\"PT300S\">{set}</Period>");
    let v1 = mpd(&format!("{a}{b}"));
    let v2 = mpd(&format!("{b}{c}"));
    let main_url = "http://dash.test/live.mpd";
    let mut origin = Origin::new()
        .doc(main_url, v2.into_bytes())
        .doc("http://ads.test/y.mpd", ad_mpd())
        .mount("ads.test", "")
        .fault(common::loopback::Fault {
            needle: main_url.to_owned(),
            kind: common::loopback::FaultKind::Replace(v1.into_bytes()),
            times: Some(1),
            offset: None,
        })
        .doc("http://dash.test/init.mp4", init(0));
    let w = wall("1970-01-01T00:00:40Z");
    let mut opts = Drive {
        hook: Some(Box::new(move |c, step| {
            if step == 0 {
                c.set_wall_clock(w, Instant::from_micros(0));
            }
        })),
        max_steps: 400,
        step_us: 300_000,
        ..Drive::default()
    };
    let run = drive(
        main_url,
        test_harness::dash::pull_limits(),
        &mut origin,
        &mut opts,
    );
    assert!(
        files(&run)
            .iter()
            .filter(|u| u.as_str() == main_url)
            .count()
            >= 2,
        "the update was fetched: {:?}",
        files(&run)
    );
    assert!(
        !files(&run).iter().any(|u| u.contains("x.mpd")),
        "Period a's event fired in Period b: {:?}",
        files(&run)
    );
    assert!(
        files(&run).iter().any(|u| u.contains("y.mpd")),
        "Period b's own event fired after the update: {:?}",
        files(&run)
    );
    assert!(alt_starts(&run).iter().any(|s| s.0 == 2));
}

/// An `@uri` that does not form a URL is reported and the main presentation
/// plays on (the event is dropped, not left blocking).
#[test]
fn an_unusable_uri_is_reported_and_skipped() {
    let run = play(
        with_events(&replace("maxDuration=\"1000\"").replace(AD, "http://[::1")),
        None,
    );
    assert!(run.fatal.is_none() && run.ended, "{:?}", run.errors);
    assert!(started(&run).is_empty());
    assert!(run.outputs.iter().any(|o| matches!(
        o,
        Output::Notice(dash_runtime::client::Notice::AlternativeMpdFailed)
    )));
}

/// Decode the main video from the first sample after `marker` with ffmpeg
/// (the oracle): the parameter sets of the track's `avcC`, then every video
/// sample as Annex B. `None` when ffmpeg is absent (a hard failure under
/// `REQUIRE_EXTERNAL_TOOLS`); otherwise ffmpeg's error output.
fn decode_errors_after(run: &Run, marker: fn(&Output) -> bool) -> Option<String> {
    use test_fixtures::process::{REQUIRE_EXTERNAL_TOOLS, output_bounded, require_tool};
    if !require_tool("ffmpeg", "-version", REQUIRE_EXTERNAL_TOOLS) {
        return None;
    }
    let mut stream = Vec::new();
    let mut seen = false;
    for o in &run.outputs {
        match o {
            Output::Tracks(specs) if stream.is_empty() => {
                if let Some(transmux::CodecConfig::Avc { config, .. }) = specs
                    .iter()
                    .find(|t| t.track_id.value() == 1)
                    .map(|t| &t.config)
                {
                    stream = broadcast_bitstream::annexb::annexb_from_nals(
                        config
                            .config
                            .sps
                            .iter()
                            .map(|s| s.get())
                            .chain(config.config.pps.iter().map(|p| p.get())),
                    );
                }
            }
            _ if marker(o) => seen = true,
            Output::Samples { track_id, samples } if seen && track_id.value() == 1 => {
                for s in samples {
                    stream.extend(
                        broadcast_bitstream::annexb::length_prefixed_to_annexb(&s.data).unwrap(),
                    );
                }
            }
            _ => {}
        }
    }
    assert!(seen && !stream.is_empty());
    let dir = test_fixtures::scratch::scratch_dir("alt-decode");
    let file = dir.path().join("main.h264");
    std::fs::write(&file, &stream).unwrap();
    let out = output_bounded(
        std::process::Command::new(test_fixtures::process::tool("ffmpeg"))
            .args(["-v", "error", "-f", "h264", "-i"])
            .arg(&file)
            .args(["-f", "null", "-"]),
        Duration::from_secs(60),
    )
    .unwrap();
    assert!(out.status.success());
    Some(String::from_utf8_lossy(&out.stderr).into_owned())
}

fn first_video_after(run: &Run, marker: fn(&Output) -> bool) -> Option<(bool, i64)> {
    let mut seen = false;
    for o in &run.outputs {
        if marker(o) {
            seen = true;
            continue;
        }
        if let (true, Output::Samples { track_id, samples }) = (seen, o)
            && track_id.value() == 1
            && let Some(s) = samples.first()
        {
            return Some((s.flags.is_sync, s.timing.and_then(|t| t.pts()).unwrap_or(0)));
        }
    }
    None
}

/// The cut at RT keeps decoding whole: main video after the ad starts at a
/// sync sample, and a `PresentFrom` tells the host which samples before RT
/// are decoded but not shown.
#[test]
fn main_video_after_the_ad_starts_at_a_sync_sample() {
    let run = play(
        with_events(&format!(
            "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:insert:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"2000\" id=\"7\"><InsertPresentation uri=\"{AD}\" maxDuration=\"2000\"/></Event></EventStream>"
        )),
        None,
    );
    let (sync, _) = first_video_after(&run, |o| matches!(o, Output::AlternativeEnded { .. }))
        .expect("main video after the ad");
    assert!(sync, "a headless GOP after the return");
    if let Some(errors) =
        decode_errors_after(&run, |o| matches!(o, Output::AlternativeEnded { .. }))
    {
        assert!(errors.is_empty(), "ffmpeg: {errors}");
    }
    assert!(run.outputs.iter().any(|o| matches!(
        o,
        Output::PresentFrom { track_id, pts } if track_id.value() == 1 && *pts == 90_000
    )));
}

/// A plain seek inside a segment also starts video at a sync sample.
#[test]
fn a_seek_inside_a_segment_starts_video_at_a_sync_sample() {
    let hook: common::loopback::Hook = Box::new(|c, step| {
        if step == 1 {
            c.seek_to(Duration::from_millis(1500), Instant::from_micros(0))
                .unwrap();
        }
    });
    let run = play(with_events(""), Some(hook));
    let (sync, _) = first_video_after(&run, |o| matches!(o, Output::Discontinuity))
        .expect("video after the seek");
    assert!(sync, "a headless GOP after the seek");
    if let Some(errors) = decode_errors_after(&run, |o| matches!(o, Output::Discontinuity)) {
        assert!(errors.is_empty(), "ffmpeg: {errors}");
    }
}

/// A PRT in the middle of a GOP: the main video before the ad is a
/// decode-order prefix (no hole), every kept sample presented before PRT.
#[test]
fn the_cut_at_prt_mid_gop_is_a_decode_order_prefix() {
    let run = play(
        with_events(&format!(
            "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:insert:2025\" timescale=\"1000\"><Event presentationTime=\"500\" duration=\"2000\" id=\"7\"><InsertPresentation uri=\"{AD}\" maxDuration=\"1000\"/></Event></EventStream>"
        )),
        None,
    );
    let mut before = Vec::new();
    for o in &run.outputs {
        if matches!(o, Output::AlternativeStarted { .. }) {
            break;
        }
        before.extend(dts_of(o).into_iter().filter(|s| s.0 == 1));
    }
    assert!(!before.is_empty());
    let deltas: Vec<i64> = before.windows(2).map(|w| w[1].1 - w[0].1).collect();
    assert!(
        deltas.windows(2).all(|d| d[0] == d[1]),
        "decode-order hole: {deltas:?}"
    );
    assert!(
        before.iter().all(|s| s.2 < 45_000),
        "a sample at or past PRT: {before:?}"
    );
}

/// An event that does not execute leaves main output running: here a late
/// entry with clip true makes APDA 0.
#[test]
fn main_output_continues_when_the_event_does_not_execute() {
    let hook: common::loopback::Hook = Box::new(|c, step| {
        if step == 1 {
            c.seek_to(Duration::from_millis(1800), Instant::from_micros(0))
                .unwrap();
        }
    });
    let run = play(
        with_events(&replace(
            "maxDuration=\"500\" earliestResolutionTimeOffset=\"0\"",
        )),
        Some(hook),
    );
    assert!(started(&run).is_empty());
    let latest = run
        .outputs
        .iter()
        .flat_map(dts_of)
        .filter(|s| s.0 == 1)
        .map(|s| s.2)
        .max()
        .unwrap_or(0);
    assert!(latest > 2 * 90_000 + 45_000, "main video stopped: {latest}");
}

/// Owner decision 2026-12-11 (N6): a default-clip no-jump event sought past
/// by more than its maximum duration still plays its content, in full, and
/// the main presentation resumes at the seek target.
#[test]
fn a_no_jump_event_sought_far_past_still_plays_and_returns_to_the_target() {
    let hook: common::loopback::Hook = Box::new(|c, step| {
        if step == 3 {
            c.seek_to(Duration::from_millis(2100), Instant::from_micros(0))
                .unwrap();
        }
    });
    let run = play(
        with_events(&format!(
            "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"1000\" id=\"7\"><ReplacePresentation uri=\"{AD}\" maxDuration=\"500\" noJump=\"1\"/></Event></EventStream>"
        )),
        Some(hook),
    );
    assert_eq!(
        started(&run),
        [(
            7,
            AltKind::Replace,
            Duration::ZERO,
            Some(Duration::from_millis(500))
        )]
    );
    assert_eq!(resumed(&run), [Duration::from_millis(2100)]);
}

/// Table 62 on a public fixture: entering the interval late (a seek to
/// 1.2 s) with clip true and no `@returnOffset` resumes at PRTA + APDA =
/// 1.2 + min(3, 1.5 - 0.2) = 2.5 s, not PRT + APDA = 2.3 s.
#[test]
fn a_late_clipped_replacement_resumes_at_prta_plus_apda() {
    let hook: common::loopback::Hook = Box::new(|c, step| {
        if step == 1 {
            c.seek_to(Duration::from_millis(1200), Instant::from_micros(0))
                .unwrap();
        }
    });
    let run = play(with_events(&replace("maxDuration=\"1500\"")), Some(hook));
    assert_eq!(resumed(&run), [Duration::from_millis(2500)]);
}

/// Two Periods of the fixture; a no-jump event of the first is skipped by a
/// seek into the second and still plays (5.16.2.2.7 covers every event the
/// seek passes).
#[test]
fn a_seek_into_the_next_period_plays_the_skipped_no_jump_event() {
    let text = mpd_text("manifest.mpd");
    let start = text.find("<Period id=\"0\" start=\"PT0.0S\">").unwrap();
    let end = text.find("</Period>").unwrap() + "</Period>".len();
    let period = &text[start..end];
    let first = period.replacen(
        "<Period id=\"0\" start=\"PT0.0S\">",
        &format!(
            "<Period id=\"0\" start=\"PT0.0S\" duration=\"PT3S\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"1000\" id=\"7\"><ReplacePresentation uri=\"{AD}\" maxDuration=\"500\" clip=\"false\" noJump=\"1\"/></Event></EventStream>"
        ),
        1,
    );
    let second = period.replacen(
        "<Period id=\"0\" start=\"PT0.0S\">",
        "<Period id=\"1\" start=\"PT3S\">",
        1,
    );
    let main = format!("{}{first}{second}{}", &text[..start], &text[end..]).replace(
        "mediaPresentationDuration=\"PT3.0S\"",
        "mediaPresentationDuration=\"PT6.0S\"",
    );
    let hook: common::loopback::Hook = Box::new(|c, step| {
        if step == 3 {
            c.seek_to(Duration::from_millis(4000), Instant::from_micros(0))
                .unwrap();
        }
    });
    let run = play(main.into_bytes(), Some(hook));
    assert_eq!(started(&run).len(), 1, "{:?}", files(&run));
}

struct G23 {
    main: String,
    updated: Option<String>,
    origin: Origin,
}

fn g23(edit: impl Fn(&str) -> String) -> Option<G23> {
    let main = private("dash/iso-23009-1-ed6-examples/example_G23.mpd")?;
    let text = edit(&String::from_utf8(main).unwrap().replace(
        "minimumUpdatePeriod=\"PT5M\"",
        "minimumUpdatePeriod=\"PT1S\"",
    ));
    Some(G23 {
        main: text,
        updated: None,
        origin: Origin::new()
            .doc("http://cdn1.example.com/preroll.mpd", ad_mpd())
            .doc("http://liveserver.com/live/live1/V300/init.mp4", init(0))
            .doc("http://liveserver.com/live/live1/V600/init.mp4", init(0))
            .mount("ads.test", ""),
    })
}

fn run_g23(case: G23, wall_at: &str) -> Run {
    let main_url = "http://liveserver.com/live/main.mpd";
    let mut origin = case.origin;
    origin = match case.updated {
        Some(updated) => {
            origin
                .doc(main_url, updated.into_bytes())
                .fault(common::loopback::Fault {
                    needle: main_url.to_owned(),
                    kind: common::loopback::FaultKind::Replace(case.main.into_bytes()),
                    times: Some(1),
                    offset: None,
                })
        }
        None => origin.doc(main_url, case.main.into_bytes()),
    };
    let w = wall(wall_at);
    let mut opts = Drive {
        hook: Some(Box::new(move |c, step| {
            if step == 0 {
                c.set_wall_clock(w, Instant::from_micros(0));
            }
        })),
        max_steps: 400,
        step_us: 300_000,
        ..Drive::default()
    };
    drive(
        main_url,
        test_harness::dash::pull_limits(),
        &mut origin,
        &mut opts,
    )
}

/// A return time beyond the latest seekable position (the edge less
/// `@maxSegmentDuration`, 6 s in G.23) is clamped there, so the main
/// presentation resumes instead of stalling.
#[test]
fn a_live_return_past_the_seekable_edge_is_clamped_and_resumes() {
    let Some(case) =
        g23(|t| t.replace("clip=\"false\"", "clip=\"false\" returnOffset=\"90000000\""))
    else {
        return;
    };
    let run = run_g23(case, "1970-01-01T00:01:40Z");
    let back = resumed(&run);
    assert_eq!(back.len(), 1, "{:?}", files(&run));
    let urls = files(&run);
    let last_ad = urls
        .iter()
        .rposition(|u| u.starts_with("http://ads.test/"))
        .unwrap();
    assert!(
        urls[last_ad..]
            .iter()
            .any(|u| u.starts_with("http://liveserver.com/live/live1/") && u.ends_with(".m4s")),
        "main resumed after the clamped return: {urls:?}"
    );
    assert!(
        !run.outputs.iter().any(|o| matches!(
            o,
            Output::Notice(dash_runtime::client::Notice::AlternativeMpdFailed)
        )),
        "the return was refused"
    );
}

/// A `status="update"` that gives the event a new `@uri` fetches the new
/// alternative MPD, also after the old one failed.
#[test]
fn an_update_with_a_new_uri_fetches_and_plays_it() {
    let Some(mut case) = g23(|t| {
        t.replace(
            "<Event presentationTime=\"0\" duration=\"2838240000000000\"",
            "<Event presentationTime=\"9450000\" duration=\"1350000\"",
        )
        .replace(
            "http://cdn1.example.com/preroll.mpd",
            "http://cdn1.example.com/missing.mpd",
        )
    }) else {
        return;
    };
    case.updated = Some(
        case.main
            .replace(
                "<Event presentationTime",
                "<Event status=\"update\" presentationTime",
            )
            .replace(
                "http://cdn1.example.com/missing.mpd",
                "http://cdn1.example.com/preroll.mpd",
            )
            .replace(
                "publishTime=\"2019-03-12T01:17:30Z\"",
                "publishTime=\"2019-03-12T01:17:31Z\"",
            ),
    );
    let run = run_g23(case, "1970-01-01T00:01:40Z");
    let urls = files(&run);
    assert!(
        urls.iter()
            .any(|u| u == "http://cdn1.example.com/missing.mpd"),
        "{urls:?}"
    );
    assert!(
        urls.iter()
            .any(|u| u == "http://cdn1.example.com/preroll.mpd"),
        "{urls:?}"
    );
    assert_eq!(alt_starts(&run).len(), 1, "{urls:?}");
}

/// A failed alternative MPD request is retried up to
/// `DashConfig::alternative_mpd_attempts` (the caller's policy).
#[test]
fn a_failed_alternative_mpd_is_retried_per_the_callers_policy() {
    let Some(mut case) = g23(|t| t.to_owned()) else {
        return;
    };
    case.origin = case.origin.fault(common::loopback::Fault {
        needle: "preroll.mpd".to_owned(),
        kind: common::loopback::FaultKind::Status(503),
        times: Some(1),
        offset: None,
    });
    let run = run_g23(case, "1970-01-01T00:01:40Z");
    let fetches = files(&run)
        .iter()
        .filter(|u| u.ends_with("preroll.mpd"))
        .count();
    assert_eq!(fetches, 2, "{:?}", files(&run));
    assert_eq!(alt_starts(&run).len(), 1);
}

fn capped_mpd(first: u64, last: u64, publish: &str) -> Vec<u8> {
    let mut events = String::new();
    for id in first..=last {
        events.push_str(&format!(
            "<Event presentationTime=\"{}\" duration=\"10\" id=\"{id}\"><ReplacePresentation uri=\"http://ads.test/{id}.mpd\"/></Event>",
            1_000_000 + id
        ));
    }
    format!(
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"dynamic\" availabilityStartTime=\"1970-01-01T00:00:00Z\" publishTime=\"{publish}\" minimumUpdatePeriod=\"PT1S\" timeShiftBufferDepth=\"PT60S\" minBufferTime=\"PT1S\"><Period id=\"p\" start=\"PT0S\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\">{events}</EventStream><AdaptationSet mimeType=\"video/mp4\" contentType=\"video\"><SegmentTemplate timescale=\"1\" duration=\"2\" startNumber=\"0\" initialization=\"init.mp4\" media=\"$Number$.m4s\"/><Representation id=\"v\" bandwidth=\"1000\" codecs=\"avc1.4d400d\"/></AdaptationSet></Period></MPD>"
    )
    .into_bytes()
}

#[test]
fn the_event_cap_counts_only_events_of_the_current_mpd() {
    let mut now_us = 0u64;
    let mut dash = test_harness::dash::dash_config();
    dash.max_alternative_events = 8;
    let mut client = DashClient::new(DashClientConfig::new(
        Url::parse("http://dash.test/live.mpd").unwrap(),
        dash,
        test_harness::dash::pull_limits(),
    ));
    let wall: jiff::Timestamp = "1970-01-01T00:00:40Z".parse().unwrap();
    let now = Instant::from_micros(now_us);
    client.set_wall_clock(wall, now);
    assert!(matches!(client.poll(now), Some(Action::FetchMpd { .. })));
    client
        .on_mpd(&capped_mpd(1, 8, "1970-01-01T00:00:40Z"), now)
        .unwrap();
    let mut failed = false;
    while let Some(output) = client.next_output() {
        failed |= matches!(output, Output::Notice(Notice::AlternativeMpdFailed));
    }
    assert!(!failed, "the first eight events were refused");
    let mut awaited = false;
    for _ in 0..30 {
        while let Some(action) = client.poll(Instant::from_micros(now_us)) {
            awaited |= matches!(action, Action::FetchMpd { .. });
        }
        if awaited {
            break;
        }
        now_us += 500_000;
    }
    assert!(awaited, "the next refresh was not requested");
    let now = Instant::from_micros(now_us);
    client
        .on_mpd(&capped_mpd(5, 12, "1970-01-01T00:00:41Z"), now)
        .unwrap();
    while let Some(output) = client.next_output() {
        failed |= matches!(output, Output::Notice(Notice::AlternativeMpdFailed));
    }
    assert!(!failed, "stale events counted against the cap");
    assert_eq!(client.state_size().alt_events, 8);
}
