use broadcast_core::stage::Instant;
use dash_runtime::client::{Action, DashClient, DashClientConfig};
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

fn run(refreshes: u64, events: u64) -> (usize, usize) {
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
        if client.on_mpd(&mpd(refresh, events), now).is_ok() {
            accepted += 1;
        }
        while client.next_output().is_some() {}
    }
    assert_eq!(accepted, refreshes, "every refresh was accepted");
    let held = PEAK.live().saturating_sub(before);
    let tracked = client.state_size().alt_events;
    drop(client);
    (held, tracked)
}

#[test]
fn alternative_event_state_does_not_grow_with_refresh_count() {
    let (small, small_events) = run(100, 20);
    let (large, large_events) = run(400, 20);
    eprintln!(
        "retained_heap_bytes: refreshes=100 {small}, refreshes=400 {large}; events={small_events}/{large_events}"
    );
    assert!(
        large <= small.saturating_mul(2),
        "heap grew from {small} to {large}"
    );
    assert!(small_events <= 32, "small run held {small_events} events");
    assert!(large_events <= 32, "large run held {large_events} events");
}
