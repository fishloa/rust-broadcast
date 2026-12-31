//! One damage policy for every source (#5163): the session applies `Config::damage_policy` in one
//! place to every report, whichever engine made it, and a refused report always reads the same:
//! the events before it, the report, one fatal `DamageRefused`, and nothing after.
//! It takes both RTSP versions.

use std::collections::BTreeMap;

use broadcast_client::{Action, Config, ErrorKind, Event, Session, SourceKind};
use broadcast_core::damage::{Damage, DamagePolicy, Disposition, Severity};
use broadcast_core::stage::Instant;
use url::Url;

use crate::support;
use crate::support::hls_host::{Host as HttpHost, Reply};
use crate::support::rtmp_host::{self, RtmpHost};
use crate::support::rtsp_host::quiet_config;
use crate::support::rtsp_script::{self, Player, Request, SEC, V1};
use crate::support::srt_peer::{Cipher, SrtPeer};
use crate::support::srt_sim::{SrtSim, config_with_seed};
use crate::support::udp_host::{UdpHost, rtp_datagrams, ts_datagrams};

const TS_PACKET: usize = 188;
const CHUNK: usize = 1316;
const SYNC: u8 = 0x47;
const NULL_PID: u16 = 0x1FFF;
const PID_MASK: u8 = 0x1F;
const PID_SHIFT: u32 = 8;
const FRAMES_BEFORE_JUNK: usize = 50;
const FRAMES_AFTER_JUNK: usize = 100;
const JUNK: &[u8] = b"junk in between";
const PACKETS_PER_DATAGRAM: usize = 7;
const HTTP_STEPS: usize = 2_000;
const H264_SDP: &str = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
    m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
    a=fmtp:96 packetization-mode=1;sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==\r\n";
const H264_PAYLOAD_TYPE: u8 = 96;

fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

type Policy<'a> = &'a dyn Fn(Config) -> Config;

fn pid_at(bytes: &[u8], offset: usize) -> u16 {
    (u16::from(bytes[offset + 1] & PID_MASK) << PID_SHIFT) | u16::from(bytes[offset + 2])
}

fn damaged_ts() -> Vec<u8> {
    let bytes = test_fixtures::read("ts/h264-aac-40s.ts");
    let offsets: Vec<usize> = (0..bytes.len() / TS_PACKET)
        .map(|i| i * TS_PACKET)
        .filter(|&offset| bytes[offset] == SYNC)
        .collect();
    let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
    for &offset in &offsets {
        let pid = pid_at(&bytes, offset);
        if pid != NULL_PID {
            *counts.entry(pid).or_default() += 1;
        }
    }
    let (&busiest, _) = counts.iter().max_by_key(|(_, n)| **n).expect("a PID");
    let of_pid: Vec<usize> = offsets
        .into_iter()
        .filter(|&offset| pid_at(&bytes, offset) == busiest)
        .collect();
    let victim = of_pid[of_pid.len() / 2];
    let mut damaged = bytes;
    damaged.drain(victim..victim + 2 * TS_PACKET);
    damaged
}

fn ts_http(policy: Policy) -> Vec<Event> {
    let mut session = Session::open(
        Url::parse("http://example.invalid/record.ts").unwrap(),
        policy(test_harness::client::config()),
        ts(0),
    )
    .unwrap();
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
            None => panic!("the TS-over-HTTP session issues a request"),
        }
    };
    let mut events = Vec::new();
    for chunk in damaged_ts().chunks(CHUNK) {
        session.on_data(conn, chunk, ts(0));
        while session.poll(ts(0)).is_some() {}
        while let Some(event) = session.next_event() {
            events.push(event);
        }
    }
    events
}

fn rtsp_config(version: &str) -> Config {
    if version == rtsp_script::V2 {
        use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};
        return quiet_config().with_rtsp_version(RtspVersionPolicy::Rtsp2Only(
            Rtsp2Settings::preset(broadcast_core::Profile::Device),
        ));
    }
    assert_eq!(version, V1);
    quiet_config()
}

/// One RTSP pull: `sdp` and `frames` as `change` leaves them, `refuse` the ordinal of a SETUP the
/// server refuses.
fn rtsp(
    version: &str,
    policy: Policy,
    refuse: Option<usize>,
    change: impl Fn(&mut String, &mut Vec<Vec<u8>>),
) -> Vec<Event> {
    let (mut sdp, mut frames) = rtsp_script::fixture();
    change(&mut sdp, &mut frames);
    let mut setups = 0;
    let mut server = |r: &Request| {
        if r.is("SETUP") {
            setups += 1;
            if Some(setups) == refuse {
                return rtsp_script::status(version, 461, r, "").into();
            }
        }
        rtsp_script::ok(version, r, &sdp).into()
    };
    let mut player = Player::new(policy(rtsp_config(version)), rtsp_script::URL);
    player.drain(&mut server);
    player.play(&frames, &mut server);
    player.run(SEC, &mut server);
    player.events
}

fn rtsp_junk(version: &str, policy: Policy) -> Vec<Event> {
    rtsp(version, policy, None, |_, frames| {
        let after = frames[FRAMES_BEFORE_JUNK..FRAMES_AFTER_JUNK].concat();
        frames.truncate(FRAMES_BEFORE_JUNK);
        frames.push([JUNK.to_vec(), after].concat());
    })
}

fn rtsp_refused_section(version: &str, policy: Policy) -> Vec<Event> {
    rtsp(version, policy, Some(2), |_, _| {})
}

fn rtsp_unplayable_section(version: &str, policy: Policy) -> Vec<Event> {
    rtsp(version, policy, None, |sdp, _| {
        sdp.push_str("m=video 0 RTP/AVP 99\r\na=rtpmap:99 WEIRD/90000\r\na=control:trackID=9\r\n");
    })
}

fn rtsp_without_parameter_sets(version: &str, policy: Policy) -> Vec<Event> {
    rtsp(version, policy, None, |sdp, frames| {
        let lines: Vec<&str> = sdp
            .lines()
            .filter(|line| !line.contains("sprop-parameter-sets="))
            .collect();
        *sdp = lines.join("\r\n") + "\r\n";
        frames.drain(..3);
    })
}

fn rtsp_lost_packets(version: &str, policy: Policy) -> Vec<Event> {
    rtsp(version, policy, None, |_, frames| {
        frames.drain(20..24);
    })
}

fn datagrams(url: &str, config: Config, datagrams: &[Vec<u8>]) -> Vec<Event> {
    let mut host = UdpHost::open(url, config);
    for datagram in datagrams {
        host.datagram(datagram);
    }
    host.advance_to(host.now + SEC);
    host.events.into_iter().map(|e| e.event).collect()
}

fn udp(policy: Policy) -> Vec<Event> {
    datagrams(
        "udp://239.1.1.1:5000",
        policy(test_harness::client::config()),
        &ts_datagrams(&damaged_ts(), PACKETS_PER_DATAGRAM),
    )
}

fn rtp_of_ts(policy: Policy) -> Vec<Event> {
    let media = test_fixtures::read("ts/h264-aac-40s.ts");
    let mut sent = rtp_datagrams(&media, PACKETS_PER_DATAGRAM, 10, 7);
    sent.remove(sent.len() / 2);
    datagrams(
        "rtp://239.1.1.1:5000",
        policy(test_harness::client::config()),
        &sent,
    )
}

fn rtp_with_sdp(policy: Policy, sdp: &str, payload_type: impl Fn(u16) -> Option<u8>) -> Vec<Event> {
    let mut config = test_harness::client::config();
    config.kind = SourceKind::Rtp;
    config.udp.sdp = Some(sdp.to_string());
    let sent: Vec<Vec<u8>> = (1..200u16)
        .filter_map(|seq| {
            let mut packet = vec![0x80, 0x80 | payload_type(seq)?];
            packet.extend(seq.to_be_bytes());
            packet.extend((u32::from(seq) * 3000).to_be_bytes());
            packet.extend(7u32.to_be_bytes());
            packet.extend([if seq == 1 { 0x65 } else { 0x41 }, 0xAA, 0xBB]);
            Some(packet)
        })
        .collect();
    datagrams("rtp://127.0.0.1:5004", policy(config), &sent)
}

fn rtp_sdp_loss(policy: Policy) -> Vec<Event> {
    rtp_with_sdp(policy, H264_SDP, |seq| {
        (seq != 5).then_some(H264_PAYLOAD_TYPE)
    })
}

fn rtp_sdp_undeclared_payload(policy: Policy) -> Vec<Event> {
    rtp_with_sdp(policy, H264_SDP, |seq| {
        Some(if seq == 5 { 77 } else { H264_PAYLOAD_TYPE })
    })
}

fn rtp_sdp_skipped_section(policy: Policy) -> Vec<Event> {
    let sdp = format!("{H264_SDP}m=video 6000 RTP/AVP 99\r\na=rtpmap:99 H264/90000\r\n");
    rtp_with_sdp(policy, &sdp, |_| Some(H264_PAYLOAD_TYPE))
}

fn rtp_sdp_without_parameter_sets(policy: Policy) -> Vec<Event> {
    let sdp = H264_SDP.replace(
        ";sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==",
        "",
    );
    rtp_with_sdp(policy, &sdp, |_| Some(H264_PAYLOAD_TYPE))
}

fn srt(policy: Policy) -> Vec<Event> {
    let mut sim = SrtSim::open(
        "srt://127.0.0.1:9000",
        policy(config_with_seed(test_harness::client::config())),
        SrtPeer::new(Cipher::Clear, None, 120),
    );
    sim.connect();
    for datagram in ts_datagrams(&damaged_ts(), PACKETS_PER_DATAGRAM) {
        sim.send_data(&datagram);
        sim.advance_by(1_000);
    }
    sim.advance_by(SEC);
    sim.replay().events.into_iter().map(|e| e.event).collect()
}

fn rtmp(policy: Policy) -> Vec<Event> {
    let mut host = RtmpHost::new(
        rtmp_host::URL,
        policy(rtmp_host::rtmp_config()),
        rtmp_host::peer_config(),
    );
    rtmp_host::connect_and_play(&mut host);
    let tags = rtmp_host::fixture_tags();
    let half = tags.len() / 2;
    for (n, (tag_type, at, body)) in tags.into_iter().enumerate() {
        let body = if n == half { vec![0x17] } else { body };
        if let Some(peer) = host.peer.as_mut() {
            let bytes = peer.media(tag_type.into(), at, &body).expect("media");
            host.send_to_session(&bytes);
        }
    }
    host.events
}

fn http(kind: SourceKind, url: &str, policy: Policy, routes: Vec<(String, Vec<u8>)>) -> Vec<Event> {
    let mut config = test_harness::client::config();
    config.kind = kind;
    let mut host = HttpHost::new(url, policy(config));
    for (route, body) in routes {
        host.route(&route, vec![Reply::Ok(body)]);
    }
    for _ in 0..HTTP_STEPS {
        if !host.step() {
            break;
        }
    }
    host.collect();
    host.events
}

fn hls(policy: Policy) -> Vec<Event> {
    http(
        SourceKind::Hls,
        "http://o.test/i.m3u8",
        policy,
        vec![
            (
                "http://o.test/i.m3u8".to_string(),
                b"#EXTM3U\n#EXT-X-TARGETDURATION:40\n#EXT-X-PLAYLIST-TYPE:VOD\n\
                  #EXTINF:40,\ns.ts\n#EXT-X-ENDLIST\n"
                    .to_vec(),
            ),
            ("http://o.test/s.ts".to_string(), damaged_ts()),
        ],
    )
}

/// The committed two-Period presentation names one segment per Representation that its origin does
/// not publish.
fn dash(policy: Policy) -> Vec<Event> {
    let dir = test_fixtures::path("dash/multiperiod-restart");
    let routes = std::fs::read_dir(dir)
        .expect("the fixture directory")
        .map(|entry| entry.expect("a file").path())
        .filter(|path| path.is_file())
        .map(|path| {
            let name = path.file_name().expect("a name").to_string_lossy();
            (
                format!("http://dash.test/multiperiod-restart/{name}"),
                std::fs::read(&path).expect("a readable fixture"),
            )
        })
        .collect();
    http(
        SourceKind::Dash,
        "http://dash.test/multiperiod-restart/multiperiod.mpd",
        policy,
        routes,
    )
}

/// A manifest that names a second audio stream without any quality level to play.
fn smooth(policy: Policy) -> Vec<Event> {
    let names = [
        "Manifest",
        "QualityLevels(64528)/Fragments(video=0)",
        "QualityLevels(64528)/Fragments(video=10000000)",
        "QualityLevels(64528)/Fragments(video=20000000)",
        "QualityLevels(98429)/Fragments(audio=0)",
        "QualityLevels(98429)/Fragments(audio=10214580)",
        "QualityLevels(98429)/Fragments(audio=20199161)",
    ];
    let routes = names
        .into_iter()
        .map(|name| {
            let mut body = test_fixtures::read(&format!("smooth/av/{name}"));
            if name == "Manifest" {
                body = String::from_utf8(body)
                    .expect("a manifest is text")
                    .replace(
                        "</SmoothStreamingMedia>",
                        "<StreamIndex Type=\"audio\" Name=\"empty\" QualityLevels=\"0\" Chunks=\"0\" \
                         Url=\"QualityLevels({bitrate})/Fragments(empty={start time})\"/>\
                         </SmoothStreamingMedia>",
                    )
                    .into_bytes();
            }
            (format!("http://origin.test/{name}"), body)
        })
        .collect();
    http(
        SourceKind::Smooth,
        "http://origin.test/Manifest",
        policy,
        routes,
    )
}

type Run = Box<dyn Fn(Policy) -> Vec<Event>>;

/// Every kind of source, and every place of this crate that makes a report of its own.
fn sources() -> Vec<(String, Run)> {
    let mut sources: Vec<(String, Run)> = vec![
        ("ts over http".into(), Box::new(ts_http)),
        ("udp".into(), Box::new(udp)),
        ("rtp of ts, a lost packet".into(), Box::new(rtp_of_ts)),
        ("rtp with sdp, a lost packet".into(), Box::new(rtp_sdp_loss)),
        (
            "rtp with sdp, an undeclared payload type".into(),
            Box::new(rtp_sdp_undeclared_payload),
        ),
        (
            "rtp with sdp, a skipped section".into(),
            Box::new(rtp_sdp_skipped_section),
        ),
        (
            "rtp with sdp, no parameter sets".into(),
            Box::new(rtp_sdp_without_parameter_sets),
        ),
        ("srt".into(), Box::new(srt)),
        ("rtmp".into(), Box::new(rtmp)),
        ("hls".into(), Box::new(hls)),
        ("dash".into(), Box::new(dash)),
        ("smooth".into(), Box::new(smooth)),
    ];
    let versions = [V1, rtsp_script::V2];
    type Rtsp = fn(&str, Policy) -> Vec<Event>;
    let cases: [(&str, Rtsp); 5] = [
        ("junk", rtsp_junk),
        ("a refused section", rtsp_refused_section),
        ("an unplayable section", rtsp_unplayable_section),
        ("no parameter sets", rtsp_without_parameter_sets),
        ("lost packets", rtsp_lost_packets),
    ];
    for version in versions {
        for (name, run) in cases {
            sources.push((
                format!("{version}, {name}"),
                Box::new(move |policy| run(version, policy)),
            ));
        }
    }
    sources
}

fn reports(events: &[Event]) -> Vec<&Damage> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Damage(d) => Some(d),
            _ => None,
        })
        .collect()
}

fn refusals(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| {
            matches!(
                e,
                Event::Error {
                    kind: ErrorKind::DamageRefused,
                    ..
                }
            )
        })
        .count()
}

fn samples(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, Event::Sample { .. }))
        .count()
}

fn strict() -> DamagePolicy {
    DamagePolicy::default().fail_on(Severity::Degraded)
}

fn on_the_session(config: Config) -> Config {
    config.with_damage_policy(strict())
}

#[test]
fn a_refused_report_ends_every_kind_of_source_the_same_way() {
    for (name, run) in sources() {
        let lenient = run(&|config| config);
        let first = reports(&lenient)
            .into_iter()
            .find(|d| d.severity() == Severity::Degraded)
            .unwrap_or_else(|| {
                let told: Vec<&Event> = lenient
                    .iter()
                    .filter(|e| !matches!(e, Event::Sample { .. } | Event::Tracks(_)))
                    .collect();
                panic!("{name}: the damaged run makes no degraded report: {told:?}")
            })
            .clone();
        assert_eq!(refusals(&lenient), 0, "{name}: the default policy refused");
        {
            let events = run(&on_the_session);
            let tail = events.len().saturating_sub(2);
            assert!(
                matches!(
                    &events[tail..],
                    [
                        Event::Damage(report),
                        Event::Error {
                            kind: ErrorKind::DamageRefused,
                            fatal: true
                        }
                    ] if *report == first
                ),
                "{name}: the run does not end at the first degraded report \
                 {first:?}, it ends with {:?}",
                events.iter().skip(tail).collect::<Vec<_>>()
            );
            assert_eq!(refusals(&events), 1, "{name}");
            let before = lenient
                .iter()
                .position(|e| matches!(e, Event::Damage(d) if *d == first))
                .unwrap_or(0);
            assert_eq!(
                samples(&events),
                samples(&lenient[..before]),
                "{name}: samples before the report were lost or added"
            );
        }
    }
}

#[test]
fn a_per_kind_override_lets_that_report_through_in_every_kind_of_source() {
    for (name, run) in sources() {
        let lenient = run(&|config| config);
        let mut policy = strict();
        for report in reports(&lenient) {
            policy = policy.with_kind(report.kind(), Disposition::Report);
        }
        let events = run(&|config| config.with_damage_policy(policy.clone()));
        assert_eq!(refusals(&events), 0, "{name}: an overridden kind refused");
        assert_eq!(samples(&events), samples(&lenient), "{name}");
    }
}

/// The session is over at the refusal: every connection is closed once, nothing else is asked for,
/// and what still arrives is not read.
#[test]
fn a_refused_report_closes_the_connections_and_takes_no_more_input() {
    let config = |kind| {
        let mut config = on_the_session(test_harness::client::config());
        config.kind = kind;
        config
    };
    let cases = [
        ("http://example.invalid/record.ts", SourceKind::TsHttp),
        ("udp://239.1.1.1:5000", SourceKind::Udp),
    ];
    for (url, kind) in cases {
        let mut session = Session::open(Url::parse(url).unwrap(), config(kind), ts(0)).unwrap();
        let mut conn = None;
        while let Some(action) = session.poll(ts(0)) {
            match action {
                Action::HttpRequest { conn: c, .. } => {
                    session.on_response(
                        c,
                        support::status(200),
                        &support::ts_content_type(),
                        ts(0),
                    );
                    conn = Some(c);
                }
                Action::UdpBind { conn: c, .. } => {
                    session.on_connected(c, ts(0));
                    conn = Some(c);
                }
                _ => {}
            }
        }
        let conn = conn.expect("a connection");
        let mut after = Vec::new();
        let mut refused = false;
        let mut read = 0;
        for chunk in damaged_ts().chunks(CHUNK) {
            session.on_data(conn, chunk, ts(0));
            while let Some(event) = session.next_event() {
                refused |= refusals(&[event]) == 1;
            }
            if refused && read == 0 {
                read = session.payload_bytes();
            }
            while let Some(action) = session.poll(ts(0)) {
                if refused {
                    after.push(action);
                }
            }
        }
        assert!(refused, "{kind:?}");
        assert!(
            matches!(after[..], [Action::Close { conn: closed }] if closed == conn),
            "{kind:?}: {after:?}"
        );
        assert_eq!(session.payload_bytes(), read, "{kind:?}: input was read");
    }
}

#[test]
fn payload_released_with_a_refused_report_is_not_counted() {
    let media = test_fixtures::read("ts/h264-aac-40s.ts");
    let mut sent = rtp_datagrams(&media, PACKETS_PER_DATAGRAM, 10, 7);
    let lost = sent.len() / 2;
    let before: u64 = ts_datagrams(&media, PACKETS_PER_DATAGRAM)[..lost]
        .iter()
        .map(|datagram| datagram.len() as u64)
        .sum();
    sent.remove(lost);
    let mut host = UdpHost::open(
        "rtp://239.1.1.1:5000",
        on_the_session(test_harness::client::config()),
    );
    for datagram in &sent {
        host.datagram(datagram);
    }
    host.advance_to(host.now + SEC);
    assert_eq!(
        refusals(
            &host
                .events
                .iter()
                .map(|e| e.event.clone())
                .collect::<Vec<_>>()
        ),
        1
    );
    assert_eq!(host.session.payload_bytes(), before);
}
