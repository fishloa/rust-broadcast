use broadcast_core::stage::Instant;
use dash_runtime::client::{Action, DashClient, DashClientConfig};
use test_harness::growth::assert_linear;
use url::Url;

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

const ALTERNATIVE_EVENT_CAP: usize = 32;
const EVENTS_PER_REFRESH: u64 = 20;
const FIRST_GROWTH_REFRESHES: usize = 50;

fn new_client() -> DashClient {
    let mut dash = test_harness::dash::dash_config();
    dash.max_alternative_events = ALTERNATIVE_EVENT_CAP;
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
    client
}

fn refresh_all(client: &mut DashClient, mpds: &[Vec<u8>]) {
    let mut now_us = 0u64;
    for body in mpds {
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
        client
            .on_mpd(body, Instant::from_micros(now_us))
            .expect("mpd accepted");
        while client.next_output().is_some() {}
    }
}

#[test]
fn alternative_event_work_is_linear_in_refresh_count() {
    assert_linear(
        "n refreshes of a live MPD with alternative events",
        FIRST_GROWTH_REFRESHES,
        |refreshes| {
            let mpds: Vec<Vec<u8>> = (0..refreshes as u64)
                .map(|refresh| mpd(refresh, EVENTS_PER_REFRESH))
                .collect();
            (new_client(), mpds)
        },
        |(mut client, mpds)| refresh_all(&mut client, &mpds),
    );
}

