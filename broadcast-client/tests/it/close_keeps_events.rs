//! `Session::close` keeps what the host was already owed (#5172): every event a source had made
//! before the call is still returned by `next_event`, in order, and nothing new follows it.

use crate::support;
use crate::support::hls_host::{
    Host as HlsHost, Reply, TS_PLAYLIST_URL, TS_SEG0_URL, TS_SEG1_URL, hls_config, ts_playlist,
    ts_segment,
};
use crate::support::renditions::{AUDIO_PLAYLIST_URL, MASTER_URL, VIDEO_DIR, VIDEO_PLAYLIST_URL};
use crate::support::rtsp_host::{BASE_URL, Host as RtspHost, MediaFixture, Server};
use crate::support::udp_host::{UdpHost, ts_datagrams};
use broadcast_client::{Action, Config, ErrorKind, Event, Session};
use broadcast_core::damage::{DamagePolicy, Severity};
use broadcast_core::stage::Instant;
use url::Url;

const CHUNK: usize = 1316;
const SOME_FRAMES: usize = 60;
const HLS_STEPS: usize = 200;
const PACKETS_PER_DATAGRAM: usize = 7;
const TS_PACKET: usize = 188;
const SYNC: u8 = 0x47;
const SMOOTH_FRAGMENTS: [&str; 6] = [
    "QualityLevels(98429)/Fragments(audio=0)",
    "QualityLevels(98429)/Fragments(audio=10214580)",
    "QualityLevels(98429)/Fragments(audio=20199161)",
    "QualityLevels(64528)/Fragments(video=0)",
    "QualityLevels(64528)/Fragments(video=10000000)",
    "QualityLevels(64528)/Fragments(video=20000000)",
];
const DASH_HOST: &str = "http://dash.test";
const DASH_RUN_US: u64 = 20_000_000;
const SRT_URL: &str = "srt://127.0.0.1:9000";
const SRT_LATENCY_MS: u16 = 120;
const SRT_DATA_INTERVAL_US: u64 = 2_000;
const SRT_SETTLE_US: u64 = 1_000_000;
const NULL_PID: u16 = 0x1FFF;
const PID_MASK: u8 = 0x1F;
const PID_SHIFT: u32 = 8;

fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn drain(session: &mut Session) -> Vec<Event> {
    std::iter::from_fn(|| session.next_event()).collect()
}

/// What a host that never closes is told, against what one that closes first is told.
fn assert_kept(source: &str, scenario: impl Fn(bool) -> Vec<Event>) {
    let owed = scenario(false);
    assert!(
        owed.iter().any(|e| matches!(e, Event::Sample { .. })) || fatal_count(&owed) > 0,
        "{source}: the scenario owes the host nothing: {owed:?}"
    );
    let kept = scenario(true);
    assert!(
        support::same_events(&kept, &owed),
        "{source}: close dropped what was owed"
    );
}

fn fatal_count(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, Event::Error { fatal: true, .. }))
        .count()
}

fn finish(mut session: Session, now: u64, close: bool) -> Vec<Event> {
    if close {
        session.close(ts(now));
    }
    let events = drain(&mut session);
    assert!(session.next_event().is_none());
    events
}

fn pid_at(bytes: &[u8], offset: usize) -> u16 {
    (u16::from(bytes[offset + 1] & PID_MASK) << PID_SHIFT) | u16::from(bytes[offset + 2])
}

fn damaged_ts() -> Vec<u8> {
    let bytes = test_fixtures::read("ts/h264-aac-40s.ts");
    let mut counts = std::collections::BTreeMap::<u16, usize>::new();
    let offsets: Vec<usize> = (0..bytes.len() / TS_PACKET)
        .map(|i| i * TS_PACKET)
        .filter(|&o| bytes[o] == SYNC)
        .collect();
    for &o in &offsets {
        let pid = pid_at(&bytes, o);
        if pid != NULL_PID {
            *counts.entry(pid).or_default() += 1;
        }
    }
    let (&busiest, _) = counts.iter().max_by_key(|(_, n)| **n).expect("a PID");
    let of_pid: Vec<usize> = offsets
        .into_iter()
        .filter(|&o| pid_at(&bytes, o) == busiest)
        .collect();
    let victim = of_pid[of_pid.len() / 2];
    let mut damaged = bytes;
    damaged.drain(victim..victim + 2 * TS_PACKET);
    damaged
}

fn ts_http(config: Config, bytes: &[u8], close: bool) -> Vec<Event> {
    let mut session =
        Session::open(Url::parse("http://example/live.ts").unwrap(), config, ts(0)).unwrap();
    let conn = loop {
        match session.poll(ts(0)) {
            Some(Action::HttpRequest { conn, .. }) => {
                session.on_response(
                    conn,
                    support::status(200),
                    &support::ts_content_type(),
                    ts(0),
                );
                break conn;
            }
            Some(_) => {}
            None => panic!("no request"),
        }
    };
    for chunk in bytes.chunks(CHUNK) {
        session.on_data(conn, chunk, ts(0));
        while session.poll(ts(0)).is_some() {}
    }
    finish(session, 0, close)
}

#[test]
fn ts_over_http_keeps_what_the_source_made() {
    let bytes = test_fixtures::read("ts/h264-aac-40s.ts");
    assert_kept("ts-http", |close| {
        ts_http(
            test_harness::client::config(),
            &bytes[..bytes.len() / 8],
            close,
        )
    });
}

#[test]
fn a_refused_damage_report_keeps_its_events_in_order_and_ends_in_one_fatal_error() {
    let policy = DamagePolicy::default().fail_on(Severity::Degraded);
    let config = || test_harness::client::config().with_damage_policy(policy.clone());
    let damaged = damaged_ts();
    let owed = ts_http(config(), &damaged, false);
    let kept = ts_http(config(), &damaged, true);
    assert!(support::same_events(&kept, &owed));
    assert_eq!(fatal_count(&kept), 1, "{kept:?}");
    assert!(matches!(
        kept.last(),
        Some(Event::Error {
            kind: ErrorKind::DamageRefused,
            fatal: true
        })
    ));
    assert!(kept.iter().any(|e| matches!(e, Event::Sample { .. })));
}

#[test]
fn udp_keeps_what_the_source_made() {
    let media = test_fixtures::read("ts/h264-aac-40s.ts");
    let datagrams = ts_datagrams(&media[..media.len() / 8], PACKETS_PER_DATAGRAM);
    assert_kept("udp", |close| {
        let mut host = UdpHost::open("udp://239.1.1.1:5000", test_harness::client::config());
        host.hold_events = true;
        for d in &datagrams {
            host.datagram(d);
        }
        finish(host.session, host.now, close)
    });
}

#[test]
fn rtsp_keeps_what_the_source_made() {
    let fixture = MediaFixture::load();
    assert_kept("rtsp", |close| {
        let mut host = RtspHost::new(
            BASE_URL,
            test_harness::client::config(),
            Server::new(&fixture.sdp),
        );
        host.connect();
        host.deliver_all(&fixture.frames()[..SOME_FRAMES]);
        finish(host.session, host.now, close)
    });
}

#[test]
fn rtmp_keeps_what_the_source_made() {
    use crate::support::rtmp_host::{self, RtmpHost};
    assert_kept("rtmp", |close| {
        let mut host = RtmpHost::new(
            rtmp_host::URL,
            rtmp_host::rtmp_config(),
            rtmp_host::peer_config(),
        );
        host.hold_events = true;
        rtmp_host::connect_and_play(&mut host);
        host.play_all();
        assert!(host.events.is_empty());
        finish(host.session, host.now, close)
    });
}

#[test]
fn hls_keeps_what_the_source_made() {
    assert_kept("hls", |close| {
        let mut h = HlsHost::new(TS_PLAYLIST_URL, hls_config());
        h.hold_events = true;
        h.ok(TS_PLAYLIST_URL, ts_playlist());
        h.ok(TS_SEG0_URL, ts_segment(0));
        h.ok(TS_SEG1_URL, ts_segment(1));
        h.run_until(|_| false, HLS_STEPS);
        assert!(h.events.is_empty());
        finish(h.session, h.now, close)
    });
}

#[test]
fn smooth_keeps_what_the_source_made() {
    assert_kept("smooth", |close| {
        let mut config = test_harness::client::config();
        config.kind = broadcast_client::SourceKind::Smooth;
        let mut h = HlsHost::new("http://origin.test/Manifest", config);
        h.hold_events = true;
        h.ok(
            "http://origin.test/Manifest",
            test_fixtures::read("smooth/av/Manifest"),
        );
        for fragment in SMOOTH_FRAGMENTS {
            h.ok(
                &format!("http://origin.test/{fragment}"),
                test_fixtures::read(&format!("smooth/av/{fragment}")),
            );
        }
        h.run_until(|_| false, HLS_STEPS);
        assert!(h.events.is_empty());
        finish(h.session, h.now, close)
    });
}

#[test]
fn dash_keeps_what_the_source_made() {
    use crate::support::dash_sim::DashSim;
    assert_kept("dash", |close| {
        let mut sim = DashSim::static_origin(
            &format!("{DASH_HOST}/manifest.mpd"),
            test_harness::client::config(),
        );
        sim.hold_events = true;
        sim.run_for(DASH_RUN_US);
        assert!(sim.events.is_empty());
        let now = sim.world.mono();
        finish(sim.session, now, close)
    });
}

#[test]
fn srt_keeps_what_the_source_made() {
    use crate::support::srt_peer::{Cipher, SrtPeer};
    use crate::support::srt_sim::{SrtSim, config_with_seed};
    let media = test_fixtures::read("ts/h264-aac.ts");
    let datagrams = ts_datagrams(&media, PACKETS_PER_DATAGRAM);
    assert_kept("srt", |close| {
        let mut sim = SrtSim::open(
            SRT_URL,
            config_with_seed(test_harness::client::config()),
            SrtPeer::new(Cipher::Clear, None, SRT_LATENCY_MS),
        );
        sim.hold_events = true;
        sim.connect();
        for datagram in &datagrams {
            sim.send_data(datagram);
            sim.advance_by(SRT_DATA_INTERVAL_US);
        }
        sim.advance_by(SRT_SETTLE_US);
        finish(sim.session, sim.now, close)
    });
}

#[test]
fn a_fatal_error_stays_the_last_event_and_comes_once() {
    let scenario = |close: bool| {
        let mut config = hls_config();
        config.max_key_failures = 1;
        let master = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"a/index.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=800000,AUDIO=\"aud\"\nv/index.m3u8\n";
        let playlist = "#EXTM3U\n#EXT-X-VERSION:5\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
            #EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",IV=0x000102030405060708090A0B0C0D0E0F\n\
            #EXTINF:2.0,\nseg0.ts\n#EXT-X-ENDLIST\n";
        let mut h = HlsHost::new(MASTER_URL, config);
        h.hold_events = true;
        h.ok(MASTER_URL, master.as_bytes().to_vec());
        h.ok(VIDEO_PLAYLIST_URL, playlist.as_bytes().to_vec());
        h.route(&format!("{VIDEO_DIR}/key.bin"), vec![Reply::Hang]);
        h.route(&format!("{VIDEO_DIR}/seg0.ts"), vec![Reply::Hang]);
        h.route(AUDIO_PLAYLIST_URL, vec![Reply::Hang]);
        h.run_until(|_| false, HLS_STEPS);
        finish(h.session, h.now, close)
    };
    let owed = scenario(false);
    let kept = scenario(true);
    assert_eq!(fatal_count(&owed), 1, "{owed:?}");
    assert!(support::same_events(&kept, &owed));
    assert!(matches!(
        kept.last(),
        Some(Event::Error { fatal: true, .. })
    ));
}

#[test]
fn nothing_new_follows_a_close() {
    let bytes = test_fixtures::read("ts/h264-aac-40s.ts");
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let conn = loop {
        if let Some(Action::HttpRequest { conn, .. }) = session.poll(ts(0)) {
            session.on_response(
                conn,
                support::status(200),
                &support::ts_content_type(),
                ts(0),
            );
            break conn;
        }
    };
    let (head, tail) = bytes.split_at(bytes.len() / 16);
    for chunk in head.chunks(CHUNK) {
        session.on_data(conn, chunk, ts(0));
    }
    session.close(ts(0));
    for chunk in tail.chunks(CHUNK).take(64) {
        session.on_data(conn, chunk, ts(1));
    }
    let owed = drain(&mut session);
    let again = ts_http(test_harness::client::config(), &bytes[..head.len()], false);
    assert!(support::same_events(&owed, &again));
}
