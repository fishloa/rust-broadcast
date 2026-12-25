//! `Config::with_damage_policy` is the one policy of every source (#5163): a report a strict
//! policy fails on ends the session with `DamageRefused`, and a report a per-kind override lets
//! through keeps it playing, whichever kind of source produced the report.

use std::collections::BTreeMap;

use broadcast_client::{Action, ErrorKind, Event, Session};
use broadcast_core::damage::{Damage, DamageKind, DamagePolicy, Disposition, Severity};
use broadcast_core::stage::Instant;
use url::Url;

use crate::support;
use crate::support::rtsp_host::{BASE_URL, Host, MediaFixture, Server, quiet_config};

const TS_PACKET: usize = 188;
const CHUNK: usize = 1316;
const SYNC: u8 = 0x47;
const NULL_PID: u16 = 0x1FFF;
const PID_MASK: u8 = 0x1F;
const PID_SHIFT: u32 = 8;
const FRAMES_BEFORE_JUNK: usize = 50;
const FRAMES_AFTER_JUNK: usize = 100;
const JUNK: &[u8] = b"junk in between";

fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

struct Outcome {
    damage: Vec<Damage>,
    refused: bool,
}

impl Outcome {
    fn of(events: &[Event]) -> Self {
        Self {
            damage: events
                .iter()
                .filter_map(|e| match e {
                    Event::Damage(d) => Some(d.clone()),
                    _ => None,
                })
                .collect(),
            refused: events.iter().any(|e| {
                matches!(
                    e,
                    Event::Error {
                        kind: ErrorKind::DamageRefused,
                        fatal: true
                    }
                )
            }),
        }
    }
}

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

fn ts_http(policy: &DamagePolicy) -> Outcome {
    let mut config = test_harness::client::config();
    config = config.with_damage_policy(policy.clone());
    let mut session = Session::open(
        Url::parse("http://example.invalid/record.ts").unwrap(),
        config,
        ts(0),
    )
    .unwrap();
    let mut events = Vec::new();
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
    for chunk in damaged_ts().chunks(CHUNK) {
        session.on_data(conn, chunk, ts(0));
        while session.poll(ts(0)).is_some() {}
        while let Some(event) = session.next_event() {
            events.push(event);
        }
    }
    Outcome::of(&events)
}

fn rtsp_1_0(policy: &DamagePolicy) -> Outcome {
    let fixture = MediaFixture::load();
    let mut host = Host::new(
        BASE_URL,
        quiet_config().with_damage_policy(policy.clone()),
        Server::new(&fixture.sdp),
    );
    host.connect();
    let frames = fixture.frames();
    host.deliver_all(&frames[..FRAMES_BEFORE_JUNK]);
    host.deliver(
        &[
            JUNK.to_vec(),
            frames[FRAMES_BEFORE_JUNK..FRAMES_AFTER_JUNK].concat(),
        ]
        .concat(),
    );
    host.drain();
    host.events();
    Outcome::of(&host.history)
}

#[cfg(feature = "rtsp2")]
fn rtsp_2_0(policy: &DamagePolicy) -> Outcome {
    use crate::support::rtsp_script::{Player, Reply, Request, SEC, URL, V2, fixture, ok};
    use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};
    use broadcast_core::Profile;

    let (sdp, frames) = fixture();
    let config = quiet_config()
        .with_rtsp_version(RtspVersionPolicy::Rtsp2Only(Rtsp2Settings::preset(
            Profile::Device,
        )))
        .with_damage_policy(policy.clone());
    let mut server = |r: &Request| Reply::from(ok(V2, r, &sdp));
    let mut player = Player::new(config, URL);
    player.drain(&mut server);
    player.play(&frames[..FRAMES_BEFORE_JUNK], &mut server);
    player.give(
        &[
            JUNK.to_vec(),
            frames[FRAMES_BEFORE_JUNK..FRAMES_AFTER_JUNK].concat(),
        ]
        .concat(),
    );
    player.run(10 * SEC, &mut server);
    Outcome::of(&player.events)
}

type Kind = (&'static str, fn(&DamagePolicy) -> Outcome);

fn kinds() -> Vec<Kind> {
    Vec::from([
        ("ts over http", ts_http as fn(&DamagePolicy) -> Outcome),
        ("rtsp 1.0", rtsp_1_0),
        #[cfg(feature = "rtsp2")]
        ("rtsp 2.0", rtsp_2_0),
    ])
}

#[test]
fn the_policy_of_the_config_ends_every_kind_of_source_at_a_report() {
    let strict = DamagePolicy::default().fail_on(Severity::Degraded);
    for (name, run) in kinds() {
        let lenient = run(&DamagePolicy::default());
        assert!(
            !lenient.damage.is_empty() && !lenient.refused,
            "{name}: the damaged run reports and plays on under the default policy"
        );
        let refused = run(&strict);
        assert!(
            refused.refused,
            "{name}: a policy that fails on degraded damage did not end the session"
        );
        assert!(!refused.damage.is_empty(), "{name}: the report comes first");
    }
}

#[test]
fn a_per_kind_override_of_the_config_lets_that_report_through_in_every_kind_of_source() {
    for (name, run) in kinds() {
        let baseline = run(&DamagePolicy::default());
        let mut policy = DamagePolicy::default().fail_on(Severity::Degraded);
        let kinds: Vec<DamageKind> = baseline.damage.iter().map(Damage::kind).collect();
        for kind in kinds {
            policy = policy.with_kind(kind, Disposition::Report);
        }
        let outcome = run(&policy);
        assert!(
            !outcome.refused,
            "{name}: an override that reports every kind seen still refused"
        );
    }
}
