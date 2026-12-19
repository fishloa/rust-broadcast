use broadcast_client::{Action, Config, ConnId, Error, Event, Session};
use broadcast_core::ids::TrackId;
use std::time::Duration;

use broadcast_core::stage::Instant;
use buffering_runtime::instant_micros;
use url::Url;

/// The harness's microsecond clock as the session's `now`.
fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

const CHUNK: usize = 65_536;
const STEP_US: u64 = 20_000;
const TS_PACKET: usize = 188;
const PID_MASK: u16 = 0x1fff;
const LAST_FRANCE2_PID: u16 = 142;
/// Chunks fed before the wall deadline is checked: 4 (80 ms, 256 KiB) is short
/// of the chunk where PID 0x8C resolves (its first bounded PES closes at its
/// stated `PES_packet_length`, and the track resolves in the sixth chunk), so
/// the hold is still waiting on that stream and only the wall limit releases
/// it.
const HOLD_START_CHUNKS: usize = 4;
const SHORT_WALL: Duration = Duration::from_millis(500);

fn without_pid(bytes: &[u8], pid: u16) -> Vec<u8> {
    bytes
        .chunks(TS_PACKET)
        .filter(|p| (u16::from(p[1]) << 8 | u16::from(p[2])) & PID_MASK != pid)
        .flatten()
        .copied()
        .collect()
}

fn open_live(config: Config) -> (Session, ConnId) {
    let mut s = Session::open(Url::parse("http://h/live.ts").unwrap(), config, ts(0)).unwrap();
    let mut conn = None;
    while let Some(a) = s.poll(ts(0)) {
        if let Action::HttpRequest { conn: c, .. } = a {
            conn = Some(c);
        }
    }
    let c = conn.expect("request");
    s.on_response(
        c,
        http::StatusCode::OK,
        &crate::support::ts_content_type(),
        ts(0),
    );
    (s, c)
}

fn drain(s: &mut Session) -> Vec<Event> {
    let mut out = Vec::new();
    while let Some(e) = s.next_event() {
        out.push(e);
    }
    out
}

fn tracks_sets(events: &[Event]) -> Vec<Vec<TrackId>> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Tracks(v) => Some(v.iter().map(|t| t.track_id).collect()),
            _ => None,
        })
        .collect()
}

fn feed_chunks(s: &mut Session, c: ConnId, bytes: &[u8], chunks: usize) -> (u64, Vec<Event>) {
    let (now, events, _) = feed_chunks_waking(s, c, bytes, chunks);
    (now, events)
}

fn feed_chunks_waking(
    s: &mut Session,
    c: ConnId,
    bytes: &[u8],
    chunks: usize,
) -> (u64, Vec<Event>, Option<u64>) {
    let mut now = 0;
    let mut wake = None;
    let mut events = Vec::new();
    for chunk in bytes.chunks(CHUNK).take(chunks) {
        now += STEP_US;
        s.on_data(c, chunk, ts(now));
        while let Some(a) = s.poll(ts(now)) {
            if let Action::WakeAt(t) = a {
                wake = wake.max(Some(t.as_nanos().div_ceil(1_000)));
            }
        }
        events.extend(drain(s));
    }
    (now, events, wake)
}

#[test]
fn a_zero_wall_limit_announces_tracks_as_each_stream_resolves() {
    let bytes = test_fixtures::read("ts/france2.ts");
    let config = {
        let mut new_config = test_harness::client::config();
        new_config.tracks_hold = broadcast_client::TracksHold::Off;
        new_config
    };
    let (mut s, c) = open_live(config);
    let (_, events) = feed_chunks(&mut s, c, &bytes, usize::MAX);
    let sets = tracks_sets(&events);
    assert!(sets.len() >= 2, "{sets:?}");
    assert_eq!(sets[0].len(), 1, "video-only first: {sets:?}");
    assert!(matches!(
        events
            .iter()
            .find(|e| matches!(e, Event::Tracks(_) | Event::Sample { .. })),
        Some(Event::Tracks(_))
    ));
}

#[test]
fn a_zero_media_limit_announces_tracks_as_each_stream_resolves() {
    let bytes = test_fixtures::read("ts/france2.ts");
    let config = {
        let mut new_config = test_harness::client::config();
        new_config.tracks_hold = broadcast_client::TracksHold::Off;
        new_config
    };
    let (mut s, c) = open_live(config);
    let (_, events) = feed_chunks(&mut s, c, &bytes, usize::MAX);
    let sets = tracks_sets(&events);
    assert_eq!(sets[0].len(), 1, "{sets:?}");
}

/// `france2.ts`'s subtitle PID 0x8E carries only `padding_stream` PES, dropped
/// at demux and never resolved (issue #5037): the default 1 s wall limit
/// releases the other four tracks at the deadline, and 0x8C's track is
/// announced as an update once its first bounded PES completes (its first
/// payload packet comes after the first sample, before its first completed
/// PES). The video track is first and the announcement is exactly one
/// coalesced set plus that one late PES.
#[test]
fn the_default_config_holds_until_every_stream_resolves() {
    let bytes = test_fixtures::read("ts/france2.ts");
    let (mut s, c) = open_live(test_harness::client::config());
    let (_, events) = feed_chunks(&mut s, c, &bytes, usize::MAX);
    let sets = tracks_sets(&events);
    assert!(
        sets.len() <= 2,
        "the streams that resolve are announced in one held set (the padding-only \
         PID 0x8E never resolves and no track is fabricated): {sets:?}"
    );
    assert!(
        sets.iter().any(|set| set.len() > 1),
        "the held set coalesces the tracks that resolved: {sets:?}"
    );
    let union: std::collections::BTreeSet<_> = sets.iter().flatten().copied().collect();
    assert_eq!(
        union.len(),
        5,
        "every delivered stream is announced: {sets:?}"
    );
}

#[test]
fn a_short_wall_limit_releases_a_stream_whose_declared_pid_never_sends() {
    let bytes = without_pid(&test_fixtures::read("ts/france2.ts"), LAST_FRANCE2_PID);
    let fed_until = HOLD_START_CHUNKS as u64 * STEP_US;
    let due = fed_until + instant_micros(SHORT_WALL);

    let config = {
        let mut new_config = test_harness::client::config();
        new_config.tracks_hold = match new_config.tracks_hold {
            broadcast_client::TracksHold::Bounded { max_media, .. } => {
                broadcast_client::TracksHold::Bounded {
                    max_media,
                    max_wall: SHORT_WALL,
                }
            }
            other => other,
        };
        new_config
    };
    let (mut s, c) = open_live(config);
    let (now, mut events, wake) = feed_chunks_waking(&mut s, c, &bytes, HOLD_START_CHUNKS);
    assert_eq!(now, fed_until);
    assert!(tracks_sets(&events).is_empty(), "held while unresolved");
    assert!(
        wake.is_some_and(|t| t <= due),
        "wake-up at the deadline: {wake:?}"
    );
    while s.poll(ts(due)).is_some() {}
    events.extend(drain(&mut s));
    assert_eq!(tracks_sets(&events).len(), 1, "released by {due} us");

    let (mut d, dc) = open_live(test_harness::client::config());
    let (_, mut default_events) = feed_chunks(&mut d, dc, &bytes, HOLD_START_CHUNKS);
    while d.poll(ts(due)).is_some() {}
    default_events.extend(drain(&mut d));
    assert!(
        tracks_sets(&default_events).is_empty(),
        "the 1 s default is still holding at {due} us"
    );
}

fn rejected(config: Config) -> &'static str {
    match Session::open(Url::parse("http://h/live.ts").unwrap(), config, ts(0)) {
        Err(Error::InvalidConfig(field)) => field.name(),
        other => panic!("expected InvalidConfig, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn an_inconsistent_hold_input_limit_is_rejected_by_name() {
    let mut zero_quiet = test_harness::client::config();
    zero_quiet.tracks_hold_quiet_input_bytes = 0;
    let mut max_below_quiet = test_harness::client::config();
    max_below_quiet.tracks_hold_max_input_bytes = 1024;
    max_below_quiet.tracks_hold_quiet_input_bytes = 2048;
    let mut zero_settle = test_harness::client::config();
    zero_settle.tracks_hold_settle = Duration::ZERO;
    let cases = [
        (zero_settle, "tracks_hold_settle"),
        (zero_quiet, "tracks_hold_quiet_input_bytes"),
        (max_below_quiet, "tracks_hold_max_input_bytes"),
    ];
    for (config, want) in cases {
        assert_eq!(rejected(config), want);
    }
}

#[test]
fn the_documented_hold_defaults_are_unchanged_and_valid() {
    let c = test_harness::client::config();
    assert_eq!(c.tracks_hold_max_input_bytes, 4 * 1024 * 1024);
    assert_eq!(c.tracks_hold_quiet_input_bytes, 512 * 1024);
    assert_eq!(
        c.tracks_hold,
        broadcast_client::TracksHold::Bounded {
            max_media: Duration::from_secs(1),
            max_wall: Duration::from_secs(1),
        }
    );
    assert!(Session::open(Url::parse("http://h/live.ts").unwrap(), c, ts(0)).is_ok());
}

#[test]
fn zero_wall_and_media_limits_are_valid() {
    let c = {
        let mut new_config = test_harness::client::config();
        new_config.tracks_hold = broadcast_client::TracksHold::Off;
        new_config
    };
    assert!(Session::open(Url::parse("http://h/live.ts").unwrap(), c, ts(0)).is_ok());
}

#[test]
fn a_disabled_hold_does_not_start_while_a_stream_is_still_unresolved() {
    let bytes = without_pid(&test_fixtures::read("ts/france2.ts"), LAST_FRANCE2_PID);
    let config = {
        let mut new_config = test_harness::client::config();
        new_config.tracks_hold = broadcast_client::TracksHold::Off;
        new_config
    };
    let (mut s, c) = open_live(config);
    let (now, events) = feed_chunks(&mut s, c, &bytes, 4);
    let sets = tracks_sets(&events);
    assert_eq!(
        sets.len(),
        1,
        "a disabled hold announces the first resolved stream at once: {sets:?} at {now}"
    );
}

#[test]
fn the_first_sample_does_not_restart_a_hold_a_display_change_started() {
    const PACKET_STEP_US: u64 = 1_000;
    let bytes = test_fixtures::read("ts/france2.ts");
    let (mut s, c) = open_live(test_harness::client::config());
    let mut now = 0;
    let mut display_at = None;
    let mut first_sample_at = None;
    let mut tracks_at = None;
    for packet in bytes.chunks(TS_PACKET) {
        now += PACKET_STEP_US;
        s.on_data(c, packet, ts(now));
        while s.poll(ts(now)).is_some() {}
        for e in drain(&mut s) {
            match e {
                Event::DisplayChanged { .. } => {
                    display_at.get_or_insert(now);
                }
                Event::Sample { .. } => {
                    first_sample_at.get_or_insert(now);
                }
                Event::Tracks(_) => {
                    tracks_at.get_or_insert(now);
                }
                _ => {}
            }
        }
        if tracks_at.is_some() {
            break;
        }
    }
    assert_eq!(tracks_at, Some(1_589_000));
    assert_eq!(display_at, Some(1_589_000));
    assert_eq!(first_sample_at, Some(1_589_000));
}
