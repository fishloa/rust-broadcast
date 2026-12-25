//! A paused reader with nothing left to play is never paused (#5167): bytes that arrive without
//! ever giving a sample (answers, RTCP, null packets, tables, damaged data) do not hold the
//! read-ahead gate shut, for each kind of source that uses it.

use broadcast_client::{Action, Config, ConnId, ReadAhead, Session};
use broadcast_core::stage::Instant;
use url::Url;

use crate::support;
use crate::support::read_ahead_pace::{Media, clock};

const CAP: u64 = 20 * 1024;
const CHUNK: usize = 4 * 1024;
const TS_PACKET: usize = 188;
const SYNC: u8 = 0x47;
const NULL_PID_HIGH: u8 = 0x1F;
const NULL_PID_LOW: u8 = 0xFF;
const PAYLOAD_ONLY: u8 = 0x10;
const LEADING_TABLE_PACKETS: usize = 2;
const GARBAGE: u8 = 0xA5;
const OVER_THE_CAP: usize = 4;
const TRACKS_HOLD_US: u64 = 10_000_000;
/// A player reports the frame on screen: 40 ms short of the end of what it has.
const FRAME_TICKS: u64 = 27_000 * 40;

fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn limited() -> Config {
    let mut config = test_harness::client::config();
    config.ts_http = config.ts_http.with_read_ahead(ReadAhead::bytes(CAP));
    config
}

fn null_packets() -> Vec<u8> {
    let mut packet = [0xFFu8; TS_PACKET];
    packet[0] = SYNC;
    packet[1] = NULL_PID_HIGH;
    packet[2] = NULL_PID_LOW;
    packet[3] = PAYLOAD_ONLY;
    packet.repeat(CHUNK / TS_PACKET)
}

fn damaged_data() -> Vec<u8> {
    vec![GARBAGE; CHUNK]
}

fn tables_only() -> Vec<u8> {
    let fixture = test_fixtures::read("ts/h264-aac-40s.ts");
    let tables = &fixture[..LEADING_TABLE_PACKETS * TS_PACKET];
    tables.repeat(CHUNK / tables.len())
}

fn pump(session: &mut Session, media: &mut Media) -> Vec<Action> {
    pump_at(session, media, ts(0))
}

fn pump_at(session: &mut Session, media: &mut Media, now: Instant) -> Vec<Action> {
    let mut actions = Vec::new();
    while let Some(action) = session.poll(now) {
        actions.push(action);
    }
    while let Some(event) = session.next_event() {
        media.observe(&event);
    }
    actions
}

fn paused(actions: &[Action]) -> bool {
    actions
        .iter()
        .any(|a| matches!(a, Action::PauseRead { .. }))
}

fn connect(session: &mut Session, media: &mut Media) -> ConnId {
    loop {
        match session.poll(ts(0)) {
            Some(Action::HttpRequest { conn, .. }) => {
                session.on_response(
                    conn,
                    support::status(200),
                    &support::ts_content_type(),
                    ts(0),
                );
                pump(session, media);
                return conn;
            }
            Some(_) => {}
            None => panic!("the TS-over-HTTP session issues a request"),
        }
    }
}

fn ts_http(junk: &[u8]) {
    let url = Url::parse("http://example.invalid/record.ts").unwrap();
    let mut session = Session::open(url, limited(), ts(0)).unwrap();
    let mut media = Media::default();
    let conn = connect(&mut session, &mut media);
    session.on_playback_position(Some(clock(0)), ts(0));

    for _ in 0..OVER_THE_CAP * usize::try_from(CAP).unwrap() / junk.len() {
        session.on_data(conn, junk, ts(0));
        assert!(
            !paused(&pump(&mut session, &mut media)) && !session.read_paused(conn),
            "bytes without a sample paused a reader with nothing to play"
        );
    }

    let fixture = test_fixtures::read("ts/h264-aac-40s.ts");
    let mut chunks = fixture.chunks(CHUNK);
    let mut pauses = false;
    for chunk in chunks.by_ref() {
        session.on_data(conn, chunk, ts(0));
        if paused(&pump(&mut session, &mut media)) {
            pauses = true;
            break;
        }
    }
    assert!(pauses, "the byte cap never paused the media");

    for _ in 0..OVER_THE_CAP * usize::try_from(CAP).unwrap() / junk.len() {
        session.on_data(conn, junk, ts(0));
        pump(&mut session, &mut media);
    }
    // The samples of the first tracks wait for the other tracks to be known, at most so long.
    pump_at(&mut session, &mut media, ts(TRACKS_HOLD_US));
    assert!(media.samples > 0);
    session.on_playback_position(
        Some(clock(media.position_behind(FRAME_TICKS))),
        ts(TRACKS_HOLD_US),
    );
    pump_at(&mut session, &mut media, ts(TRACKS_HOLD_US));
    assert!(
        !session.read_paused(conn),
        "everything delivered was played, and the reader stayed paused"
    );
}

fn datagrams(junk: &[u8]) {
    let url = Url::parse("udp://239.1.1.1:5000").unwrap();
    let mut session = Session::open(url, limited(), ts(0)).unwrap();
    let mut conn = None;
    while let Some(action) = session.poll(ts(0)) {
        if let Action::UdpBind { conn: c, .. } = action {
            session.on_connected(c);
            conn = Some(c);
        }
    }
    let conn = conn.expect("the UDP source binds");
    session.on_playback_position(Some(clock(0)), ts(0));
    for _ in 0..OVER_THE_CAP * usize::try_from(CAP).unwrap() / junk.len() {
        session.on_data(conn, junk, ts(0));
        while let Some(action) = session.poll(ts(0)) {
            assert!(
                !matches!(action, Action::PauseRead { .. }),
                "a datagram source never pauses reading"
            );
        }
        while session.next_event().is_some() {}
    }
    assert!(!session.read_paused(conn));
}

#[test]
fn bytes_without_a_sample_never_hold_a_ts_http_reader() {
    let cases: [(&str, Vec<u8>); 3] = [
        ("null packets", null_packets()),
        ("damaged data", damaged_data()),
        ("tables only", tables_only()),
    ];
    for (name, junk) in &cases {
        eprintln!("ts over http: {name}");
        ts_http(junk);
    }
}

#[test]
fn a_datagram_source_never_pauses_on_bytes_without_a_sample() {
    let cases: [(&str, Vec<u8>); 3] = [
        ("null packets", null_packets()),
        ("damaged data", damaged_data()),
        ("tables only", tables_only()),
    ];
    for (name, junk) in &cases {
        eprintln!("udp: {name}");
        datagrams(junk);
    }
}

#[cfg(feature = "rtsp2")]
mod rtsp {
    use super::*;
    use crate::support::rtsp_script::{
        Player, Reply, Request, SEC, URL, V1, V2, fixture, ok, ts as script_ts,
    };
    use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};
    use broadcast_core::Profile;
    use support::rtsp_host::quiet_config;

    const SECOND_27MHZ: u64 = 27_000_000;
    const PAUSE_SECONDS: u64 = 8 * 3_600;
    const READ_STEPS: u64 = 1_000;

    fn config(version: &str) -> Config {
        let config = if version == V2 {
            quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp2Only(Rtsp2Settings::preset(
                Profile::Device,
            )))
        } else {
            quiet_config()
        };
        let mut config = config;
        config.ts_http = config.ts_http.with_read_ahead(ReadAhead::bytes(CAP));
        config
    }

    #[test]
    fn answers_of_a_long_pause_never_hold_an_rtsp_reader() {
        for version in [V1, V2] {
            let (sdp, frames) = fixture();
            let mut server = |r: &Request| Reply::from(ok(version, r, &sdp));
            let mut player = Player::new(config(version), URL);
            player.drain(&mut server);
            let mut media = Media::default();
            for frame in &frames {
                player.give(frame);
                player.drain(&mut server);
                for event in &player.events {
                    media.observe(event);
                }
                if player.paused {
                    break;
                }
            }
            assert!(player.paused, "{version}: the byte cap never paused");
            player.run(PAUSE_SECONDS * SEC, &mut server);
            for event in &player.events {
                media.observe(event);
            }
            for second in 0..READ_STEPS {
                if !player.paused {
                    break;
                }
                let ahead = media.end_ticks() + (second + 1) * SECOND_27MHZ;
                let position = broadcast_common::clock33::Clock27::from_27mhz_wrapping(ahead);
                player
                    .session
                    .on_playback_position(Some(position), script_ts(player.now));
                player.drain(&mut server);
            }
            assert!(
                !player.paused,
                "{version}: the reader stayed paused with nothing left to play"
            );
        }
    }
}
