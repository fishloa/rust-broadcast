//! `DashClient::seek_to`: re-plan to the Media Segment holding a
//! presentation time (static: the presentation duration bounds it; dynamic:
//! the time-shift window of 5.3.9.5, clipped by a typed error outside it).
//! Static data: the public ffmpeg fixture (video segments start at 2070/90000
//! s and last 1 s; audio at 0, 41984/44100 s, ...). Dynamic: a 2 s
//! `$Number$` template from `startNumber` 1, `timeShiftBufferDepth` 30 s,
//! joined 60 s after `availabilityStartTime`.

use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_core::stage::Instant;
use common::loopback::{Drive, Origin, drive};
use dash_runtime::client::{Action, DashClient, Error, Output};
use url::Url;

use crate::common;

fn now(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn client(doc: &str) -> DashClient {
    DashClient::new(dash_runtime::client::DashClientConfig::new(
        Url::parse(doc).unwrap(),
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits().with_max_queued_output_bytes(NonZeroUsize::MAX),
    ))
}

#[test]
fn a_static_seek_plays_from_the_segment_holding_the_time() {
    let mut origin = Origin::new();
    let mut opts = Drive {
        hook: Some(Box::new(|c, step| {
            if step == 1 {
                c.seek_to(Duration::from_millis(1500), now(0))
                    .expect("in range");
            }
        })),
        ..Drive::default()
    };
    let run = drive(
        "http://dash.test/manifest.mpd",
        test_harness::dash::pull_limits(),
        &mut origin,
        &mut opts,
    );
    assert!(run.fatal.is_none() && run.ended, "{:?}", run.fatal);
    let segs: Vec<&str> = run
        .requests
        .iter()
        .filter(|r| r.url.contains("chunk-"))
        .map(|r| r.url.rsplit('/').next().unwrap())
        .collect();
    assert!(!segs.iter().any(|s| s.ends_with("-00001.m4s")), "{segs:?}");
    assert!(segs.contains(&"chunk-stream0-00002.m4s"), "{segs:?}");
    assert!(segs.contains(&"chunk-stream1-00002.m4s"), "{segs:?}");
    assert!(
        run.outputs
            .iter()
            .any(|o| matches!(o, Output::Discontinuity))
    );
}

#[test]
fn a_static_seek_past_the_end_is_refused() {
    let mut c = client("http://dash.test/manifest.mpd");
    let Some(Action::FetchMpd { .. }) = c.poll(now(0)) else {
        panic!()
    };
    c.on_mpd(&test_fixtures::read("dash/manifest.mpd"), now(0))
        .unwrap();
    assert!(matches!(
        c.seek_to(Duration::from_secs(4), now(0)),
        Err(Error::SeekOutOfRange { .. })
    ));
    assert!(c.seek_to(Duration::from_secs(2), now(0)).is_ok());
}

#[test]
fn a_seek_before_the_mpd_is_refused() {
    let mut c = client("http://dash.test/manifest.mpd");
    assert!(matches!(
        c.seek_to(Duration::ZERO, now(0)),
        Err(Error::SeekOutOfRange { .. })
    ));
}

const AST_UNIX_S: i64 = 1_767_225_600;

fn live() -> DashClient {
    live_with("")
}

fn live_with(attrs: &str) -> DashClient {
    let mpd = format!(
        "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"dynamic\" \
         profiles=\"urn:mpeg:dash:profile:isoff-live:2011\" availabilityStartTime=\"2026-01-01T00:00:00Z\" \
         publishTime=\"2026-01-01T00:01:00Z\" minimumUpdatePeriod=\"PT2S\" minBufferTime=\"PT2S\" \
         timeShiftBufferDepth=\"PT30S\" {attrs}><Period id=\"0\" start=\"PT0S\">\
         <AdaptationSet mimeType=\"video/mp4\" contentType=\"video\">\
         <SegmentTemplate timescale=\"1000\" duration=\"2000\" startNumber=\"1\" \
         initialization=\"init.mp4\" media=\"seg$Number$.m4s\"/>\
         <Representation id=\"V\" bandwidth=\"1000\" codecs=\"avc1.4d400d\" width=\"320\" height=\"240\"/>\
         </AdaptationSet></Period></MPD>"
    );
    let mut c = client("http://dash.test/live/manifest.mpd");
    let wall = jiff::Timestamp::from_second(AST_UNIX_S + 60).unwrap();
    c.set_wall_clock(wall, now(0));
    let Some(Action::FetchMpd { .. }) = c.poll(now(0)) else {
        panic!()
    };
    c.on_mpd(mpd.as_bytes(), now(0)).unwrap();
    c
}

fn segment_urls(c: &mut DashClient) -> Vec<String> {
    std::iter::from_fn(|| c.poll(now(0)))
        .filter_map(|a| match a {
            Action::FetchSegment { url, .. } => Some(url.to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_live_seek_inside_the_window_requests_that_segment() {
    let mut c = live();
    c.seek_to(Duration::from_secs(45), now(0)).unwrap();
    let urls = segment_urls(&mut c);
    assert_eq!(
        urls.first().map(String::as_str),
        Some("http://dash.test/live/seg23.m4s"),
        "{urls:?}"
    );
}

#[test]
fn a_live_seek_outside_the_window_is_a_typed_error() {
    let mut c = live();
    for at in [10, 61] {
        match c.seek_to(Duration::from_secs(at), now(0)) {
            Err(Error::SeekOutOfRange {
                earliest, latest, ..
            }) => {
                assert_eq!(earliest, Some(Duration::from_secs(30)));
                assert_eq!(latest, Some(Duration::from_secs(60)));
            }
            other => panic!("{at}: {other:?}"),
        }
    }
}

/// The newest segment is available only at its end: with
/// `@maxSegmentDuration` 2 s the latest reachable time is the live edge
/// minus 2 s.
#[test]
fn a_live_seek_stops_a_segment_short_of_the_edge() {
    let mut c = live_with("maxSegmentDuration=\"PT2S\"");
    match c.seek_to(Duration::from_secs(59), now(0)) {
        Err(Error::SeekOutOfRange { latest, .. }) => {
            assert_eq!(latest, Some(Duration::from_secs(58)));
        }
        other => panic!("{other:?}"),
    }
    assert!(c.seek_to(Duration::from_secs(57), now(0)).is_ok());
}
