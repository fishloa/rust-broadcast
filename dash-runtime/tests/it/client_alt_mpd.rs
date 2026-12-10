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
use dash_runtime::client::Output;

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
    assert_eq!(resumed(&run), [Duration::from_micros(1_023_000)]);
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

/// Table 57: clip true, no `@returnOffset`: RT = PRT + APDA with APDA =
/// min(APD, APDmax - (PRTA - PRT)) = min(3, 2 - 0.023) = 1.977 s.
#[test]
fn a_clipped_replacement_resumes_at_prt_plus_apda() {
    let run = play(with_events(&replace("maxDuration=\"2000\"")), None);
    assert_eq!(
        started(&run),
        [(
            7,
            AltKind::Replace,
            Duration::ZERO,
            Some(Duration::from_micros(1_977_000))
        )]
    );
    assert_eq!(resumed(&run), [Duration::from_micros(2_977_000)]);
}

/// Table 57: `@returnOffset` 1.5 s: RT = PRT + RO = 2.5 s.
#[test]
fn a_return_offset_sets_the_resumption_time() {
    let run = play(
        with_events(&replace("maxDuration=\"2000\" returnOffset=\"1500\"")),
        None,
    );
    assert_eq!(resumed(&run), [Duration::from_millis(2500)]);
}

/// Table 57: clip false: APDA = min(APD, APDmax) = 1.5 s and RT = PRTA +
/// APDA = 1.023 + 1.5 s.
#[test]
fn an_unclipped_replacement_resumes_after_prta_plus_apda() {
    let run = play(
        with_events(&replace("maxDuration=\"1500\" clip=\"false\"")),
        None,
    );
    assert_eq!(resumed(&run), [Duration::from_micros(2_523_000)]);
}

/// `@startWithOffset`: ASO = PRTA - PRT = 23 ms into the ad.
#[test]
fn start_with_offset_starts_the_ad_late() {
    let run = play(
        with_events(&replace("maxDuration=\"2000\" startWithOffset=\"true\"")),
        None,
    );
    assert_eq!(started(&run)[0].2, Duration::from_millis(23));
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
/// there with APDE = 3.041813 s, and with clip true RT = PRT + APDE =
/// 45.041813 s (Table 57, `min(APDE, APDA)`).
#[test]
fn iso_g29_executes_the_list_mpd_and_returns_per_table_57() {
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
        [Duration::from_micros(45_041_813)],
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
/// (empty) MPD query after the delta. Joined 40 s in, the event executes late
/// at the join point; clip true, APD 3 s: APDA = min(3, 15 - late) = 3 s and
/// RT = PRT + 3 s = 33 s, inside the time-shift window. (Joined at 32 s, RT
/// would be in the future and is clipped to the live edge, 5.16.4.)
#[test]
fn livesim2_replace_requests_with_its_template_and_returns_at_prt_plus_apda() {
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
        [Duration::from_secs(33)],
        "{starts:?} {:?} {:?}",
        files(&run),
        run.outputs
            .iter()
            .filter(|o| !matches!(o, Output::Samples { .. }))
            .map(|o| format!("{o:?}").chars().take(100).collect::<String>())
            .collect::<Vec<_>>()
    );
}
