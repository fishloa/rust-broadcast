use crate::support::replay::{SampleRec, replay_paced};
use crate::support::udp_host::{
    MP2T_PAYLOAD_TYPE, TS_PACKET, UdpHost, rtp_datagram, rtp_datagrams, ts_datagrams,
};
use broadcast_client::udp::{MAX_REORDER_PACKETS, SSRC_PROBATION};
use broadcast_client::{
    Action, Config, ConnId, Error, Event, Session, SourceKind, Status, TransportError, UdpConfig,
    UdpMode,
};
use broadcast_core::stage::Instant;
use broadcast_net::net::{MulticastInterface, MulticastJoin, UdpOptions};
use buffering_runtime::instant_micros;
use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroU32;
use std::time::Duration;
use url::Url;

/// The harness's microsecond clock as the session's `now`.
fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

const SMALL: &str = "ts/h264-aac.ts";
const LIVE_CAPTURE: &str = "ts/live-channels/tf-1-8-mb.ts";
const GROUP: &str = "udp://239.1.1.1:5000";
const SSRC_A: u32 = 0xA1A1_A1A1;
const SSRC_B: u32 = 0xB2B2_B2B2;
const LONG_WAIT: Duration = Duration::from_secs(60);
const FAST_BPS: u64 = 100_000_000;
const STALL_NOTICE_US: u64 = 5_000_000;
const STALL_RECONNECT_US: u64 = 30_000_000;
const START_TIMEOUT_US: u64 = 15_000_000;
const FIRST_BACKOFF_US: u64 = 2_000_000;

fn udp_cfg(f: impl FnOnce(&mut UdpConfig)) -> UdpConfig {
    let mut c = test_harness::client::udp_config();
    f(&mut c);
    c
}

fn join_on(interface: MulticastInterface) -> MulticastJoin {
    MulticastJoin::new(std::net::IpAddr::V4(Ipv4Addr::UNSPECIFIED)).with_interface(interface)
}

fn config_with(f: impl FnOnce(&mut Config)) -> Config {
    let mut c = test_harness::client::config();
    f(&mut c);
    c
}

fn small() -> Vec<u8> {
    test_fixtures::read(SMALL)
}

fn baseline(ts: &[u8]) -> Vec<SampleRec> {
    replay_paced(ts, test_harness::client::config(), 7 * TS_PACKET, FAST_BPS).samples()
}

fn play(url: &str, datagrams: &[Vec<u8>]) -> UdpHost {
    let mut host = UdpHost::open(url, test_harness::client::config());
    for d in datagrams {
        host.datagram(d);
    }
    let flush = host.now + 1_000_000;
    host.advance_to(flush);
    host.close_socket();
    host
}

fn bind_of(session: &mut Session) -> Action {
    let mut found = None;
    while let Some(a) = session.poll(ts(0)) {
        if matches!(a, Action::UdpBind { .. }) {
            found = Some(a);
        }
    }
    found.expect("a UdpBind")
}

#[test]
fn a_multicast_url_asks_the_host_to_bind_and_join_the_group() {
    let config = config_with(|cfg| {
        cfg.udp.options = UdpOptions::new()
            .with_recv_buffer_bytes(NonZeroU32::new(4 << 20).unwrap())
            .with_join(
                join_on(MulticastInterface::V4(Ipv4Addr::new(192, 168, 1, 10)))
                    .with_source(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 7))),
            );
    });
    let mut s = Session::open(Url::parse(GROUP).unwrap(), config, ts(0)).unwrap();
    let Action::UdpBind { addr, options, .. } = bind_of(&mut s) else {
        unreachable!()
    };
    assert_eq!(
        (addr.ip().to_string().as_str(), addr.port()),
        ("239.1.1.1", 5000)
    );
    assert!(addr.is_ipv4());
    assert_eq!(options.recv_buffer_bytes, NonZeroU32::new(4 << 20));
    let join: MulticastJoin = options.join.expect("a multicast join");
    assert_eq!(join.group, "239.1.1.1".parse::<IpAddr>().unwrap());
    assert_eq!(
        join.interface,
        MulticastInterface::V4(Ipv4Addr::new(192, 168, 1, 10))
    );
    assert_eq!(join.source, Some(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 7))));
}

#[test]
fn an_ipv6_group_carries_the_interface_index_to_the_host() {
    let config = config_with(|cfg| {
        cfg.udp.options = UdpOptions::new().with_join(join_on(MulticastInterface::V6Index(7)));
    });
    let mut s = Session::open(Url::parse("udp://[ff02::1]:5000").unwrap(), config, ts(0)).unwrap();
    let Action::UdpBind { options, .. } = bind_of(&mut s) else {
        unreachable!()
    };
    let join = options.join.expect("a multicast join");
    assert_eq!(join.interface, MulticastInterface::V6Index(7));
}

#[test]
fn a_unicast_or_at_prefixed_url_binds_without_a_join() {
    for url in [
        "udp://127.0.0.1:5000",
        "udp://@127.0.0.1:5000",
        "rtp://[::1]:5000",
    ] {
        let mut s = Session::open(
            Url::parse(url).unwrap(),
            test_harness::client::config(),
            ts(0),
        )
        .unwrap();
        let Action::UdpBind { addr, options, .. } = bind_of(&mut s) else {
            unreachable!()
        };
        assert_eq!(options.join, None, "{url}");
        assert_eq!(addr.port(), 5000, "{url}");
    }
    let mut s = Session::open(
        Url::parse("rtp://[ff02::1]:5000").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let Action::UdpBind { addr, options, .. } = bind_of(&mut s) else {
        unreachable!()
    };
    assert_eq!(addr.ip().to_string(), "ff02::1");
    assert!(options.join.is_some());
}

/// A UDP/RTP receive URL must name a literal IP: a host name is a typed error at
/// open (the session never resolves a name, only the host does, for `UdpConnect`).
#[test]
fn a_host_name_in_a_receive_url_is_a_typed_error_not_a_guess() {
    for (url, scheme) in [
        ("udp://camera.example.test:5000", "udp"),
        ("rtp://camera.example.test:5000", "rtp"),
    ] {
        match Session::open(
            Url::parse(url).unwrap(),
            test_harness::client::config(),
            ts(0),
        ) {
            Err(Error::DatagramHostNotIp {
                scheme: got, host, ..
            }) => {
                assert_eq!(got, scheme, "{url}");
                assert_eq!(host, "camera.example.test", "{url}");
            }
            other => panic!("{url}: expected DatagramHostNotIp, got {other:?}"),
        }
    }
    // A literal IP (unicast or multicast) is accepted as a bind.
    for url in ["udp://127.0.0.1:5000", "udp://239.1.1.1:5000"] {
        let mut s = Session::open(
            Url::parse(url).unwrap(),
            test_harness::client::config(),
            ts(0),
        )
        .unwrap();
        assert!(matches!(bind_of(&mut s), Action::UdpBind { .. }), "{url}");
    }
}

#[test]
fn bad_udp_urls_and_configs_are_typed_errors() {
    let open = |url: &str, config: Config| {
        Session::open(Url::parse(url).unwrap(), config, ts(0)).unwrap_err()
    };
    assert!(matches!(
        open("udp://example.com:5000", test_harness::client::config()),
        Error::DatagramHostNotIp { scheme: "udp", .. }
    ));
    assert!(matches!(
        open("udp://239.1.1.1", test_harness::client::config()),
        Error::InvalidUrl(_)
    ));
    assert!(matches!(
        open("udp://239.1.1.1:0", test_harness::client::config()),
        Error::InvalidUrl(_)
    ));
    let with = |udp: UdpConfig| config_with(|c| c.udp = udp);
    let v4 = |a, b, c, d| Some(IpAddr::V4(Ipv4Addr::new(a, b, c, d)));
    let joined = |join: MulticastJoin| udp_cfg(|c| c.options = c.options.clone().with_join(join));
    for (url, udp, field) in [
        (
            "udp://127.0.0.1:5000",
            joined(
                MulticastJoin::new(v4(239, 1, 1, 1).unwrap()).with_source(v4(10, 0, 0, 1).unwrap()),
            ),
            "udp.options.join",
        ),
        (
            GROUP,
            joined(
                MulticastJoin::new(v4(239, 1, 1, 1).unwrap()).with_source("::1".parse().unwrap()),
            ),
            "udp.options.join.source",
        ),
        (
            GROUP,
            joined(
                MulticastJoin::new(v4(239, 1, 1, 1).unwrap())
                    .with_source(v4(239, 1, 1, 2).unwrap()),
            ),
            "udp.options.join.source",
        ),
        (
            GROUP,
            joined(join_on(MulticastInterface::V6Index(2))),
            "udp.options.join.interface",
        ),
        (
            GROUP,
            udp_cfg(|c| c.reorder_packets = 0),
            "udp.reorder_packets",
        ),
        (
            GROUP,
            udp_cfg(|c| c.reorder_packets = MAX_REORDER_PACKETS + 1),
            "udp.reorder_packets",
        ),
        (GROUP, udp_cfg(|c| c.reorder_bytes = 0), "udp.reorder_bytes"),
        (
            GROUP,
            udp_cfg(|c| c.reorder_wait = Duration::ZERO),
            "udp.reorder_wait",
        ),
    ] {
        match open(url, with(udp)) {
            Error::InvalidConfig(f) => assert_eq!(f.name(), field, "{url}"),
            other => panic!("{url}: {other:?}"),
        }
    }
}

#[test]
fn the_default_reorder_budget_and_the_largest_window_are_pinned() {
    assert_eq!(
        test_harness::client::udp_config().reorder_bytes,
        4 * 1024 * 1024
    );
    let with = |udp: UdpConfig| config_with(|c| c.udp = udp);
    assert!(
        Session::open(
            Url::parse(GROUP).unwrap(),
            with(udp_cfg(|c| c.reorder_packets = MAX_REORDER_PACKETS)),
            ts(0)
        )
        .is_ok(),
        "the largest allowed window is accepted"
    );
    assert!(matches!(
        Session::open(
            Url::parse(GROUP).unwrap(),
            with(udp_cfg(|c| c.reorder_packets = MAX_REORDER_PACKETS + 1)),
            ts(0)
        )
        .unwrap_err(),
        Error::InvalidConfig(f) if f.name() == "udp.reorder_packets"
    ));
}

#[test]
fn a_stray_http_response_on_a_datagram_session_is_ignored() {
    let mut s = Session::open(
        Url::parse(GROUP).unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let mut conn = None;
    while let Some(a) = s.poll(ts(0)) {
        if let Action::UdpBind { conn: c, .. } = a {
            conn = Some(c);
        }
    }
    let conn = conn.expect("a UdpBind");
    while s.next_event().is_some() {}
    s.on_response(
        conn,
        crate::support::status(200),
        &http::HeaderMap::new(),
        ts(1),
    );
    let mut events = Vec::new();
    while let Some(e) = s.next_event() {
        events.push(e);
    }
    assert!(events.is_empty(), "{events:?}");
    let mut actions = Vec::new();
    while let Some(a) = s.poll(ts(1)) {
        actions.push(a);
    }
    assert!(actions.is_empty(), "{actions:?}");
}

#[test]
fn on_connected_for_an_unknown_conn_on_a_datagram_session_does_nothing() {
    let mut s = Session::open(
        Url::parse(GROUP).unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let mut conn = None;
    while let Some(a) = s.poll(ts(0)) {
        if let Action::UdpBind { conn: c, .. } = a {
            conn = Some(c);
        }
    }
    let conn = conn.expect("a UdpBind");
    while s.next_event().is_some() {}
    s.on_connected(ConnId::new(conn.get() + 99), ts(0));
    let mut events = Vec::new();
    while let Some(e) = s.next_event() {
        events.push(e);
    }
    assert!(events.is_empty(), "{events:?}");
    let mut actions = Vec::new();
    while let Some(a) = s.poll(ts(1)) {
        actions.push(a);
    }
    assert!(
        actions
            .iter()
            .all(|a| matches!(a, Action::WakeAt(_) | Action::Close { .. })),
        "{actions:?}"
    );
}

#[test]
fn the_udp_kinds_and_schemes_must_agree() {
    let kind = |kind| config_with(|c| c.kind = kind);
    assert!(Session::open(Url::parse(GROUP).unwrap(), kind(SourceKind::Udp), ts(0)).is_ok());
    assert!(Session::open(Url::parse(GROUP).unwrap(), kind(SourceKind::Auto), ts(0)).is_ok());
    assert!(matches!(
        Session::open(Url::parse(GROUP).unwrap(), kind(SourceKind::Rtp), ts(0)).unwrap_err(),
        Error::UnsupportedScheme { .. }
    ));
    assert!(matches!(
        Session::open(
            Url::parse("rtp://239.1.1.1:5000").unwrap(),
            kind(SourceKind::Udp),
            ts(0)
        )
        .unwrap_err(),
        Error::UnsupportedScheme { .. }
    ));
    assert!(matches!(
        Session::open(
            Url::parse("http://h/live.ts").unwrap(),
            kind(SourceKind::Udp),
            ts(0)
        )
        .unwrap_err(),
        Error::UnsupportedScheme { .. }
    ));
    assert!(matches!(
        Session::open(Url::parse(GROUP).unwrap(), kind(SourceKind::TsHttp), ts(0)).unwrap_err(),
        Error::UnsupportedScheme { .. }
    ));
}

#[test]
fn udp_plays_exactly_what_ts_over_http_plays_whatever_the_datagram_size() {
    let media = small();
    let want = baseline(&media);
    assert!(want.len() > 50, "the fixture must carry real media");
    for per in [1, 7] {
        let got = play(GROUP, &ts_datagrams(&media, per)).replay().samples();
        assert_eq!(got, want, "{per} TS packets per datagram");
    }
}

#[test]
fn a_real_live_capture_plays_the_same_over_udp_and_rtp() {
    let Some(media) = test_fixtures::require_bytes(LIVE_CAPTURE, "udp") else {
        return;
    };
    let media = &media[..4_000_000 / TS_PACKET * TS_PACKET];
    let want = baseline(media);
    assert!(want.len() > 100, "{} samples", want.len());
    assert_eq!(
        play(GROUP, &ts_datagrams(media, 7)).replay().samples(),
        want
    );
    let rtp = rtp_datagrams(media, 7, 40_000, SSRC_A);
    assert_eq!(play("rtp://239.1.1.1:5000", &rtp).replay().samples(), want);
}

#[test]
fn rtp_plays_the_same_as_udp_and_survives_sequence_wrap() {
    let media = small();
    let want = baseline(&media);
    for first in [0u16, 65_500] {
        let host = play(
            "rtp://239.1.1.1:5000",
            &rtp_datagrams(&media, 7, first, SSRC_A),
        );
        assert_eq!(host.replay().samples(), want, "first seq {first}");
        let stats = host.session.datagram_stats();
        assert_eq!(
            (stats.lost, stats.late, stats.duplicates, stats.malformed),
            (0, 0, 0, 0)
        );
    }
}

#[test]
fn rtp_neighbours_swapped_inside_the_window_are_put_back() {
    let media = small();
    let want = baseline(&media);
    let mut rtp = rtp_datagrams(&media, 7, 65_530, SSRC_A);
    let mut swaps = 0;
    for i in (3..rtp.len() - 1).step_by(9) {
        rtp.swap(i, i + 1);
        swaps += 1;
    }
    assert!(swaps > 3);
    let host = play("rtp://239.1.1.1:5000", &rtp);
    assert_eq!(host.replay().samples(), want);
    let stats = host.session.datagram_stats();
    assert_eq!(stats.reordered, swaps);
    assert_eq!(stats.lost, 0);
}

#[test]
fn rtp_neighbours_swapped_across_the_sequence_wrap_are_put_back() {
    let media = small();
    let want = baseline(&media);
    let mut rtp = rtp_datagrams(&media, 7, 65_530, SSRC_A);
    rtp.swap(5, 6);
    let host = play("rtp://239.1.1.1:5000", &rtp);
    assert_eq!(host.replay().samples(), want);
    let stats = host.session.datagram_stats();
    assert_eq!(
        (stats.reordered, stats.lost, stats.late, stats.duplicates),
        (1, 0, 0, 0)
    );
}

#[test]
fn rtp_duplicates_are_dropped_and_counted() {
    let media = small();
    let want = baseline(&media);
    let rtp = rtp_datagrams(&media, 7, 100, SSRC_A);
    let mut with_dups = Vec::new();
    let mut dups = 0;
    for (i, d) in rtp.iter().enumerate() {
        with_dups.push(d.clone());
        if i % 10 == 5 {
            with_dups.push(d.clone());
            dups += 1;
        }
    }
    let swapped: Vec<Vec<u8>> = {
        let mut v = with_dups.clone();
        let i = v.iter().position(|d| d == &rtp[20]).unwrap();
        v.swap(i, i + 1);
        v
    };
    let host = play("rtp://239.1.1.1:5000", &with_dups);
    assert_eq!(host.replay().samples(), want);
    let stats = host.session.datagram_stats();
    assert_eq!(
        stats.late, dups,
        "a duplicate of a delivered packet is behind the delivery point"
    );
    let host = play("rtp://239.1.1.1:5000", &swapped);
    assert_eq!(host.replay().samples(), want);
    let held_dup = host.session.datagram_stats();
    assert!(held_dup.duplicates + held_dup.late >= dups);
}

#[test]
fn rtp_loss_is_counted_once_the_gap_is_given_up_and_the_stream_continues() {
    let media = small();
    let want = baseline(&media);
    let rtp = rtp_datagrams(&media, 7, 1_000, SSRC_A);
    let kept: Vec<Vec<u8>> = rtp
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 40 != 17)
        .map(|(_, d)| d.clone())
        .collect();
    let dropped = (rtp.len() - kept.len()) as u64;
    assert!(dropped >= 2);
    let host = play("rtp://239.1.1.1:5000", &kept);
    let stats = host.session.datagram_stats();
    assert_eq!(stats.lost, dropped);
    let got = host.replay().samples();
    assert!(!got.is_empty() && got.len() <= want.len());
    assert!(
        got.len() * 10 >= want.len() * 8,
        "{} of {} samples survived {dropped} lost packets",
        got.len(),
        want.len()
    );
}

#[test]
fn a_gap_is_held_for_the_reorder_wait_and_the_wake_is_announced() {
    let media = small();
    let rtp = rtp_datagrams(&media, 7, 10, SSRC_A);
    let mut host = UdpHost::open("rtp://239.1.1.1:5000", test_harness::client::config());
    host.datagram(&rtp[0]);
    host.datagram(&rtp[2]);
    let held_at = host.now;
    assert_eq!(host.session.datagram_stats().lost, 0);
    let wait = instant_micros(test_harness::client::udp_config().reorder_wait);
    assert!(
        host.wake.is_some_and(|w| w <= held_at + wait),
        "a host sleeping on WakeAt must wake when the held packet is due: {:?}",
        host.wake
    );
    host.advance_to(held_at + wait - 1);
    assert_eq!(host.session.datagram_stats().lost, 0, "not due yet");
    host.advance_to(held_at + wait);
    assert_eq!(host.session.datagram_stats().lost, 1);
    host.datagram(&rtp[1]);
    assert_eq!(
        host.session.datagram_stats().late,
        1,
        "the packet that came after its slot"
    );
}

/// A run the reorder buffer gives up on reaches the player as one report, in
/// order with the samples around it, and playback continues past it.
#[test]
fn a_skipped_rtp_run_reaches_the_player_as_one_report_and_playback_continues() {
    let media = small();
    let rtp = rtp_datagrams(&media, 7, 10, SSRC_A);
    let mut host = UdpHost::open("rtp://239.1.1.1:5000", test_harness::client::config());
    host.datagram(&rtp[0]);
    host.datagram(&rtp[2]); // seq 1 lost
    let wait = instant_micros(test_harness::client::udp_config().reorder_wait);
    let now = host.now;
    host.advance_to(now + wait);
    host.datagram(&rtp[1]); // too late to be used
    for datagram in &rtp[3..] {
        host.datagram(datagram);
    }
    host.advance_to(host.now + 5_000_000);
    host.settle();

    let damage: Vec<broadcast_core::damage::Damage> = host
        .events
        .iter()
        .filter_map(|e| match &e.event {
            Event::Damage(damage) => Some(damage.clone()),
            _ => None,
        })
        .collect();
    // Two causes for one loss, and that is the point: the reorder buffer
    // skipped a run, and the TS demuxer saw the continuity gap it caused.
    assert!(!damage.is_empty(), "the skipped run must be reported");
    let run = damage
        .iter()
        .find(|d| d.what() == "RTP packet run (reorder buffer skipped)")
        .expect("the reorder buffer's own report");
    assert_eq!(
        run.kind(),
        broadcast_core::damage::DamageKind::MediaUnitDropped
    );
    assert_eq!(run.severity(), broadcast_core::damage::Severity::Degraded);
    assert_eq!(
        run.location().ordinal(),
        Some(1),
        "the report names where the run began"
    );
    assert!(
        damage
            .iter()
            .all(|d| { d.severity() == broadcast_core::damage::Severity::Degraded })
    );
    assert!(
        host.events
            .iter()
            .any(|e| matches!(e.event, Event::Sample { .. })),
        "playback continued past the skipped run"
    );

    // ... and the report comes before the media that follows the gap.
    let report_at = host
        .events
        .iter()
        .position(|e| matches!(&e.event, Event::Damage(d) if d.what() == "RTP packet run (reorder buffer skipped)"))
        .expect("the reorder buffer's own report");
    let after_at = host
        .events
        .iter()
        .skip(report_at)
        .position(|e| matches!(e.event, Event::Sample { .. }))
        .map(|offset| report_at.saturating_add(offset))
        .expect("the samples after the skipped run");
    assert!(
        report_at < after_at,
        "the report precedes the samples after the gap ({report_at} < {after_at})"
    );
}

/// The same run with `Fail`: the session publishes the report and stops.
#[test]
fn the_fail_policy_ends_the_rtp_session_at_the_same_report() {
    let media = small();
    let rtp = rtp_datagrams(&media, 7, 10, SSRC_A);
    let config = config_with(|cfg| {
        cfg.damage_policy = broadcast_core::damage::DamagePolicy::default()
            .fail_on(broadcast_core::damage::Severity::Degraded);
    });
    let mut host = UdpHost::open("rtp://239.1.1.1:5000", config);
    host.datagram(&rtp[0]);
    host.datagram(&rtp[2]);
    let wait = instant_micros(test_harness::client::udp_config().reorder_wait);
    let now = host.now;
    host.advance_to(now + wait);
    host.settle();

    let reports = host
        .events
        .iter()
        .filter(|e| matches!(e.event, Event::Damage(_)))
        .count();
    assert!(reports >= 1, "the report is published before the stop");
    assert!(host.events.iter().any(|e| matches!(
        e.event,
        Event::Error {
            kind: broadcast_client::ErrorKind::DamageRefused,
            fatal: true,
        }
    )));
}

#[test]
fn a_packet_beyond_the_window_gives_up_everything_held() {
    let media = small();
    let window = test_harness::client::udp_config().reorder_packets;
    let rtp = rtp_datagrams(&media, 1, 0, SSRC_A);
    assert!(rtp.len() > window + 5);
    let mut host = UdpHost::open(
        "rtp://239.1.1.1:5000",
        config_with(|c| c.udp.reorder_wait = LONG_WAIT),
    );
    host.datagram(&rtp[0]);
    for d in &rtp[2..window + 2] {
        host.datagram(d);
    }
    assert_eq!(
        host.session.datagram_stats().lost,
        0,
        "a full window is still waiting for the missing packet"
    );
    host.datagram(&rtp[window + 2]);
    assert_eq!(host.session.datagram_stats().lost, 1);
    host.datagram(&rtp[window]);
    assert_eq!(host.session.datagram_stats().late, 1);
}

#[test]
fn a_reorder_buffer_that_would_outgrow_its_byte_budget_gives_up_what_it_holds() {
    const PAYLOAD: usize = 7 * TS_PACKET;
    let media = small();
    let rtp = rtp_datagrams(&media, 7, 0, SSRC_A);
    let mut host = UdpHost::open(
        "rtp://239.1.1.1:5000",
        config_with(|c| {
            c.udp.reorder_wait = LONG_WAIT;
            c.udp.reorder_bytes = 2 * PAYLOAD;
        }),
    );
    host.datagram(&rtp[0]);
    host.datagram(&rtp[2]);
    host.datagram(&rtp[3]);
    assert_eq!(
        host.session.datagram_stats().lost,
        0,
        "a full byte budget is still waiting for the missing packet"
    );
    host.datagram(&rtp[4]);
    let stats = host.session.datagram_stats();
    assert_eq!(
        stats.lost, 1,
        "the held payloads would have overrun the budget, so they were given up"
    );
    assert_eq!(
        host.session.payload_bytes(),
        (4 * PAYLOAD) as u64,
        "every payload was delivered in order, none dropped"
    );
}

#[test]
fn a_duplicate_of_a_held_packet_is_counted_and_not_delivered_twice() {
    let media = small();
    let want = baseline(&media);
    let rtp = rtp_datagrams(&media, 7, 7, SSRC_A);
    let mut host = UdpHost::open("rtp://239.1.1.1:5000", test_harness::client::config());
    host.datagram(&rtp[0]);
    host.datagram(&rtp[2]);
    host.datagram(&rtp[2]);
    assert_eq!(host.session.datagram_stats().duplicates, 1);
    host.datagram(&rtp[1]);
    for d in &rtp[3..] {
        host.datagram(d);
    }
    let end = host.now + 1_000_000;
    host.advance_to(end);
    host.close_socket();
    assert_eq!(host.replay().samples(), want);
    let stats = host.session.datagram_stats();
    assert_eq!((stats.duplicates, stats.lost, stats.reordered), (1, 0, 1));
}

#[test]
fn a_new_ssrc_restarts_the_sequence_space_with_a_discontinuity() {
    let media = small();
    let half = media.len() / TS_PACKET / 2 * TS_PACKET;
    let mut dgrams = rtp_datagrams(&media[..half], 7, 500, SSRC_A);
    let next_seq = 500 + dgrams.len() as u16;
    dgrams.extend(rtp_datagrams(&media[half..], 7, next_seq, SSRC_B));
    let host = play("rtp://239.1.1.1:5000", &dgrams);
    let stats = host.session.datagram_stats();
    assert_eq!((stats.resyncs, stats.lost), (1, 0));
    assert!(host.count(|e| matches!(e, Event::Discontinuity)) >= 1);
}

#[test]
fn a_single_datagram_from_another_ssrc_is_not_adopted() {
    let media = small();
    let rtp = rtp_datagrams(&media, 7, 0, SSRC_A);
    let mut host = UdpHost::open("rtp://239.1.1.1:5000", test_harness::client::config());
    host.datagram(&rtp[0]);
    host.datagram(&rtp[1]);
    let spoof = rtp_datagrams(&media, 7, 0, SSRC_B);
    host.datagram(&spoof[0]);
    let stats = host.session.datagram_stats();
    assert_eq!(stats.resyncs, 0, "one datagram is not a new source");
    assert_eq!(stats.late, 1);
    assert_eq!(host.count(|e| matches!(e, Event::Discontinuity)), 0);
    host.datagram(&rtp[2]);
    let stats = host.session.datagram_stats();
    assert_eq!(
        (stats.resyncs, stats.late),
        (0, 1),
        "the real source's packets clear the candidate and keep playing"
    );
}

#[test]
fn a_new_ssrc_is_adopted_after_its_probation_worth_of_consecutive_packets() {
    let media = small();
    let rtp = rtp_datagrams(&media, 7, 0, SSRC_A);
    let next = rtp_datagrams(&media, 7, 0, SSRC_B);
    let mut host = UdpHost::open("rtp://239.1.1.1:5000", test_harness::client::config());
    host.datagram(&rtp[0]);
    for d in &next[..usize::from(SSRC_PROBATION) - 1] {
        host.datagram(d);
    }
    let stats = host.session.datagram_stats();
    assert_eq!(stats.resyncs, 0, "probation is not served yet");
    assert_eq!(stats.late, u64::from(SSRC_PROBATION) - 1);
    assert_eq!(host.count(|e| matches!(e, Event::Discontinuity)), 0);
    host.datagram(&next[usize::from(SSRC_PROBATION) - 1]);
    let stats = host.session.datagram_stats();
    assert_eq!(
        stats.resyncs, 1,
        "the last probation packet adopts the source"
    );
    assert_eq!(host.count(|e| matches!(e, Event::Discontinuity)), 1);
}

#[test]
fn a_backward_jump_beyond_the_window_is_a_restart_and_a_forward_jump_is_loss() {
    let media = small();
    let rtp = rtp_datagrams(&media, 7, 0, SSRC_A);
    let mut host = UdpHost::open("rtp://239.1.1.1:5000", test_harness::client::config());
    host.datagram(&rtp[0]);
    host.datagram(&rtp[1]);
    let window = test_harness::client::udp_config().reorder_packets as u16;
    let ahead = rtp_datagram(
        2 + window + 100,
        SSRC_A,
        MP2T_PAYLOAD_TYPE,
        &media[..7 * TS_PACKET],
    );
    host.datagram(&ahead);
    let stats = host.session.datagram_stats();
    assert_eq!(stats.lost, u64::from(window) + 100);
    assert_eq!(stats.resyncs, 0);
    let mut run = rtp_datagrams(&media, 7, 10, SSRC_A);
    run.truncate(4);
    for d in &run {
        host.datagram(d);
    }
    let stats = host.session.datagram_stats();
    assert_eq!(stats.resyncs, 1);
    assert!(host.count(|e| matches!(e, Event::Discontinuity)) >= 1);
}

/// The input the pre-unification handlers disagreed on: one duplicate
/// arriving far behind the delivery point, with no run after it. RFC 3550
/// §A.1 makes that a wild jump — the packet is discarded and `bad_seq` armed
/// for confirmation — so it must not move the sequence space; the
/// pre-unification heuristic resynced onto it and reported a discontinuity.
#[test]
fn a_single_far_behind_duplicate_is_not_a_restart() {
    let media = small();
    let rtp = rtp_datagrams(&media, 7, 0, SSRC_A);
    let mut host = UdpHost::open("rtp://239.1.1.1:5000", test_harness::client::config());
    host.datagram(&rtp[0]);
    host.datagram(&rtp[1]);
    host.datagram(&rtp[2]);
    host.advance_to(2 * instant_micros(test_harness::client::udp_config().reorder_wait));
    let behind = u16::MAX - 200;
    let misordered = rtp_datagram(
        behind,
        SSRC_A,
        MP2T_PAYLOAD_TYPE,
        &media[7 * TS_PACKET..14 * TS_PACKET],
    );
    host.datagram(&misordered);
    let stats = host.session.datagram_stats();
    assert_eq!(stats.resyncs, 0, "a stray packet is not a restart");
    assert_eq!(host.count(|e| matches!(e, Event::Discontinuity)), 0);
}

#[test]
fn payload_bytes_counts_delivered_ts_and_not_dropped_datagrams() {
    let media = small();
    let good = ts_datagrams(&media, 7);
    let mut host = UdpHost::open(GROUP, test_harness::client::config());
    host.datagram(&good[0][..TS_PACKET - 1]);
    assert_eq!(host.session.payload_bytes(), 0);
    host.datagram(&good[0]);
    host.datagram(&good[1]);
    assert_eq!(
        host.session.payload_bytes(),
        (good[0].len() + good[1].len()) as u64
    );
}

#[test]
fn datagrams_that_are_not_whole_ts_packets_are_dropped_whole_and_counted() {
    let media = small();
    let good = ts_datagrams(&media, 7);
    let mut host = UdpHost::open(GROUP, test_harness::client::config());
    let mut broken_sync = good[3].clone();
    broken_sync[2 * TS_PACKET] = 0x00;
    let bad: Vec<Vec<u8>> = vec![
        Vec::new(),
        good[0][..TS_PACKET - 1].to_vec(),
        good[0][..TS_PACKET + 4].to_vec(),
        broken_sync,
    ];
    for d in &bad {
        host.datagram(d);
    }
    let stats = host.session.datagram_stats();
    assert_eq!((stats.datagrams, stats.malformed), (4, 4));
    assert_eq!(
        host.count(|e| matches!(e, Event::Sample { .. } | Event::Tracks(_))),
        0
    );

    let mut rtp = UdpHost::open("rtp://239.1.1.1:5000", test_harness::client::config());
    let payload = &good[0];
    for d in [
        rtp_datagram(1, SSRC_A, 96, payload),
        rtp_datagram(2, SSRC_A, MP2T_PAYLOAD_TYPE, &payload[..TS_PACKET - 1]),
        good[0].clone(),
        vec![0x80; 5],
    ] {
        rtp.datagram(&d);
    }
    assert_eq!(rtp.session.datagram_stats().malformed, 4);
}

fn warmed(ts: &[u8]) -> (UdpHost, u64) {
    let mut host = UdpHost::open(GROUP, test_harness::client::config());
    for d in ts_datagrams(ts, 7) {
        host.datagram(&d);
    }
    let samples = host.count(|e| matches!(e, Event::Sample { .. }));
    assert!(samples > 0);
    let last = host.now;
    (host, last)
}

#[test]
fn silence_is_a_stall_then_live_again_then_a_rebind() {
    let media = small();
    let (mut host, last) = warmed(&media);
    let datagrams = ts_datagrams(&media, 7);
    host.advance_to(last + STALL_NOTICE_US);
    assert!(host.count(|e| matches!(e, Event::Starved(_))) >= 1);
    assert!(host.count(|e| matches!(e, Event::Status(Status::Stalled { .. }))) >= 1);
    host.datagram(&datagrams[0]);
    assert!(
        matches!(
            host.events.iter().rev().find_map(|t| match &t.event {
                Event::Status(s) => Some(s.clone()),
                _ => None,
            }),
            Some(Status::Live)
        ),
        "the next datagram makes the stream live again"
    );
    let resumed = host.now;
    host.advance_to(resumed + STALL_RECONNECT_US);
    assert_eq!(host.closes.len(), 1, "a stalled socket is closed");
    assert_eq!(host.binds.len(), 2, "and bound again");
    assert_eq!(host.bind_modes(), vec![UdpMode::Receive; 2]);
    assert_ne!(
        host.closes[0],
        host.conn.unwrap(),
        "the new bind has a new conn id"
    );
}

#[test]
fn a_rebound_stream_starts_a_new_timeline_with_a_discontinuity() {
    let media = small();
    let (mut host, last) = warmed(&media);
    let before = host.events.len();
    host.advance_to(last + STALL_RECONNECT_US + 1_000_000);
    assert_eq!(host.binds.len(), 2);
    for d in ts_datagrams(&media, 7) {
        host.datagram(&d);
    }
    host.advance_to(host.now + 1_000_000);
    let after: Vec<&Event> = host.events[before..].iter().map(|t| &t.event).collect();
    let disc = after
        .iter()
        .position(|e| matches!(e, Event::Discontinuity))
        .expect("a discontinuity");
    assert!(
        after[disc..]
            .iter()
            .any(|e| matches!(e, Event::Sample { .. })),
        "media follows the announcement of the new timeline"
    );
}

#[test]
fn no_datagram_before_the_start_timeout_closes_and_rebinds_with_backoff() {
    let mut host = UdpHost::open(GROUP, test_harness::client::config());
    host.advance_to(START_TIMEOUT_US);
    assert_eq!(host.closes.len(), 1);
    assert_eq!(host.binds.len(), 1, "the retry waits for the backoff");
    assert!(host.count(|e| matches!(e, Event::Status(Status::Reconnecting { .. }))) >= 1);
    host.advance_to(START_TIMEOUT_US + FIRST_BACKOFF_US);
    assert_eq!(host.binds.len(), 2);
}

#[test]
fn a_bind_failure_backs_off_and_retries() {
    let mut host = UdpHost::open(GROUP, test_harness::client::config());
    host.auto_connect = false;
    let conn = host.conn.unwrap();
    host.session.on_closed(
        conn,
        Some(TransportError::other("address in use".to_string())),
        ts(host.now),
    );
    host.settle();
    assert!(host.count(|e| matches!(e, Event::Status(Status::Reconnecting { .. }))) >= 1);
    assert_eq!(host.binds.len(), 1);
    host.advance_to(host.now + FIRST_BACKOFF_US);
    assert_eq!(host.binds.len(), 2);
}

#[test]
fn caller_reconnect_and_close_each_end_the_socket_once() {
    let media = small();
    let (mut host, _) = warmed(&media);
    let first = host.conn.unwrap();
    host.session.reconnect(ts(host.now));
    host.settle();
    assert_eq!(host.closes, vec![first]);
    assert_eq!(host.binds.len(), 2);
    let second = host.conn.unwrap();
    host.session.close(ts(0));
    host.settle();
    assert_eq!(host.closes, vec![first, second]);
    host.session
        .on_data(second, &ts_datagrams(&media, 7)[0], ts(host.now + 1));
    assert!(host.session.poll(ts(host.now + 2)).is_none());
}

#[test]
fn datagrams_for_an_unknown_socket_are_ignored() {
    let media = small();
    let mut host = UdpHost::open(GROUP, test_harness::client::config());
    let conn = host.conn.unwrap();
    host.session.on_data(
        ConnId::new(conn.get() + 99),
        &ts_datagrams(&media, 7)[0],
        ts(1),
    );
    assert_eq!(host.session.datagram_stats().datagrams, 0);
}

#[test]
fn stats_are_zero_for_a_source_with_no_datagrams() {
    let s = Session::open(
        Url::parse("http://h/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    assert_eq!(
        s.datagram_stats(),
        broadcast_client::DatagramStats::default()
    );
}
