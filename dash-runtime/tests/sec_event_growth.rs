use broadcast_core::stage::Instant;
use dash_runtime::client::{Action, DashClient, DashClientConfig, Notice, Output};
use url::Url;

#[global_allocator]
static PEAK: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

const SET: &str = "<AdaptationSet mimeType=\"video/mp4\" contentType=\"video\"><SegmentTemplate timescale=\"1\" duration=\"2\" startNumber=\"0\" initialization=\"init.mp4\" media=\"$Number$.m4s\"/><Representation id=\"v\" bandwidth=\"1000\" codecs=\"avc1.4d400d\"/></AdaptationSet>";

fn mpd(refresh: u64, events: u64) -> Vec<u8> {
    let mut ev = String::new();
    for index in 0..events {
        let id = refresh * events + index;
        ev.push_str(&format!(
            "<Event presentationTime=\"{}\" duration=\"10\" id=\"{id}\"><ReplacePresentation uri=\"http://ads.test/{id}.mpd\"/></Event>",
            1_000_000 + id
        ));
    }
    format!(
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"dynamic\" availabilityStartTime=\"1970-01-01T00:00:00Z\" publishTime=\"1970-01-01T{:02}:{:02}:{:02}Z\" minimumUpdatePeriod=\"PT1S\" timeShiftBufferDepth=\"PT60S\" minBufferTime=\"PT1S\"><Period id=\"p\" start=\"PT0S\"><EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\">{ev}</EventStream>{SET}</Period></MPD>",
        refresh / 3600, (refresh / 60) % 60, refresh % 60
    )
    .into_bytes()
}

struct Measured {
    held: usize,
    tracked: usize,
    refused: usize,
    early_ns: u128,
    late_ns: u128,
}

/// Calls timed per phase; the fastest of them is compared, so one scheduler
/// pause on a loaded machine cannot fail the test.
const TIMING_SAMPLES: u64 = 10;

fn run(refreshes: u64, events: u64) -> Measured {
    let mut dash = test_harness::dash::dash_config();
    dash.max_alternative_events = 32;
    let mut client = DashClient::new(DashClientConfig::new(
        Url::parse("http://dash.test/live.mpd").unwrap(),
        dash,
        test_harness::dash::pull_limits(),
    ));
    let wall: jiff::Timestamp = "1970-01-01T00:00:40Z".parse().unwrap();
    client.set_wall_clock(wall, Instant::from_micros(0));
    while let Some(action) = client.poll(Instant::from_micros(0)) {
        assert!(matches!(action, Action::FetchMpd { .. }));
    }
    let before = PEAK.live();
    let mut now_us = 0u64;
    let mut accepted = 0u64;
    let mut refused = 0usize;
    let mut early_ns = u128::MAX;
    let mut late_ns = u128::MAX;
    for refresh in 0..refreshes {
        let mut awaited = false;
        for _ in 0..30 {
            while let Some(action) = client.poll(Instant::from_micros(now_us)) {
                if matches!(action, Action::FetchMpd { .. }) {
                    awaited = true;
                }
            }
            if awaited {
                break;
            }
            now_us += 500_000;
        }
        let now = Instant::from_micros(now_us);
        let started = std::time::Instant::now();
        if client.on_mpd(&mpd(refresh, events), now).is_ok() {
            accepted += 1;
        }
        let elapsed = started.elapsed().as_nanos();
        if (refreshes / 2..refreshes / 2 + TIMING_SAMPLES).contains(&refresh) {
            early_ns = early_ns.min(elapsed);
        }
        if refresh + TIMING_SAMPLES >= refreshes {
            late_ns = late_ns.min(elapsed);
        }
        while let Some(output) = client.next_output() {
            refused += usize::from(matches!(
                output,
                Output::Notice(Notice::AlternativeMpdFailed)
            ));
        }
    }
    assert_eq!(accepted, refreshes, "every refresh was accepted");
    let held = PEAK.live().saturating_sub(before);
    let tracked = client.state_size().alt_events;
    drop(client);
    Measured {
        held,
        tracked,
        refused,
        early_ns,
        late_ns,
    }
}

#[test]
fn alternative_event_state_does_not_grow_with_refresh_count() {
    let small = run(100, 20);
    let large = run(400, 20);
    eprintln!(
        "retained_heap_bytes: refreshes=100 {}, refreshes=400 {}; events={}/{}; refused={}/{}; on_mpd early/late ns={}/{}",
        small.held,
        large.held,
        small.tracked,
        large.tracked,
        small.refused,
        large.refused,
        small.early_ns,
        large.late_ns
    );
    assert!(
        large.held <= small.held.saturating_mul(2),
        "heap grew from {} to {}",
        small.held,
        large.held
    );
    assert!(
        small.tracked <= 32,
        "small run held {} events",
        small.tracked
    );
    assert!(
        large.tracked <= 32,
        "large run held {} events",
        large.tracked
    );
    assert_eq!(
        small.refused, 0,
        "fresh events were refused in the short run"
    );
    assert_eq!(
        large.refused, 0,
        "fresh events were refused in the long run"
    );
    assert!(
        large.late_ns <= small.early_ns.saturating_mul(4) + 100_000,
        "on_mpd slowed from {} ns to {} ns",
        small.early_ns,
        large.late_ns
    );
}
